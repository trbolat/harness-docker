use std::thread;

use super::state::Locked;
use super::{ActionId, OutputId, Store};
use crate::files;

impl Store {
    /// Brings the RAM tier back under its soft cap, as far as the pins allow. A
    /// release leaves that to its caller, and this waits for the write-backs,
    /// so nothing a go command waits on may call it.
    pub fn trim_ram(&self) {
        self.lock().trim_ram();
    }
}

impl Locked<'_> {
    /// Makes room for size bytes and reports false when the pinned files leave
    /// too little under the hard cap. It evicts towards the soft cap and goes
    /// over it only once nothing unpinned is left. It may release the mutex.
    pub(super) fn make_ram_room(&mut self, size: i64) -> bool {
        if self.evict_for(size) {
            return true;
        }
        self.note_hard_cap(size);
        false
    }

    fn evict_for(&mut self, size: i64) -> bool {
        let (soft_cap, hard_cap) = (self.store.config.ram_max, self.store.config.ram_hard_max);
        while self.ram_used() + self.ram_reserved + size > soft_cap {
            // Evicting cannot help a body that does not fit beside the pinned
            // files, the copies in flight to pinned ones and the stale runs.
            if size > hard_cap - self.pinned_bytes - self.ram_reserved - self.stale_ram_bytes {
                return false;
            }
            if !self.evict_next() {
                break;
            }
        }
        self.ram_used() + self.ram_reserved + size <= hard_cap
    }

    fn trim_ram(&mut self) {
        while self.ram_used() + self.ram_reserved > self.store.config.ram_max {
            let Some(victim) = self.ram_queue.next() else { break };
            self.evict_from_ram(victim);
        }
        if self.ram_used() + self.ram_reserved <= self.store.config.ram_max {
            self.end_hard_cap_episode();
        }
    }

    /// Makes progress towards more room by evicting one file, or by waiting for
    /// a write-back under way, and reports false when there is neither.
    fn evict_next(&mut self) -> bool {
        match self.ram_queue.next() {
            Some(victim) => self.evict_from_ram(victim),
            None if self.write_backs > 0 => {
                let store = self.store;
                self.wait(&store.write_back_done);
            }
            None => return false,
        }
        true
    }

    pub(super) fn evict_from_ram(&mut self, id: OutputId) {
        let on_disk = self.output(id).on_disk;
        self.counters.evictions_ram += 1;
        if on_disk {
            self.drop_ram_copy(id);
        } else if self.any_admitted(id) {
            self.write_back(id);
        } else {
            self.drop_evicted(id);
        }
    }

    pub(super) fn admits(&self, id: OutputId) -> bool {
        self.outputs.get(&id).is_some_and(|output| self.store.config.admission.admits(output.size))
    }

    pub(super) fn any_admitted(&self, id: OutputId) -> bool {
        self.outputs.get(&id).is_some_and(|output| !output.entries.is_empty()) && self.admits(id)
    }

    fn drop_evicted(&mut self, id: OutputId) {
        if let Some(size) = self.outputs.get(&id).map(|output| output.size) {
            self.counters.dropped_on_evict_bytes += size;
        }
        for action in self.actions_of(id) {
            self.drop_evicted_entry(action);
        }
    }

    fn drop_evicted_entry(&mut self, action: ActionId) {
        self.counters.dropped_on_evict += 1;
        self.detach(action);
    }

    /// Decides an unpinned disk body: one admission does not accept is dropped,
    /// and one it accepts gets the metadata of its unrecorded actions.
    pub(super) fn settle_unpinned_disk_body(&mut self, id: OutputId) {
        if !self.outputs.get(&id).is_some_and(|output| output.on_disk) {
            return;
        }
        if !self.any_admitted(id) {
            self.drop_evicted(id);
            return;
        }
        for action in self.actions_of(id) {
            let unrecorded = self.entries.get(&action).is_some_and(|entry| !entry.recorded);
            if unrecorded {
                self.write_meta(action);
            }
        }
    }

    /// Moves an admitted output to disk. The copy runs outside the mutex, so
    /// the output may be handed out meanwhile and then stays in RAM as well.
    pub(super) fn write_back(&mut self, id: OutputId) {
        self.output(id).writing_back = true;
        self.write_backs += 1;
        self.requeue(id);

        let store = self.store;
        let packed = self.unlocked(|| {
            thread::sleep(store.config.inject_write_back_delay);
            store.disk.pack(&store.ram_path(id))
        });

        self.output(id).writing_back = false;
        self.write_backs -= 1;
        store.write_back_done.notify_all();
        let moved = packed.and_then(|(tmp, written)| {
            std::fs::rename(tmp, store.disk_path(id))?;
            Ok(written)
        });
        match moved {
            Ok(written) => self.keep_written_back(id, written),
            Err(error) => {
                eprintln!("write {id} to disk: {error}");
                if self.output(id).pins == 0 {
                    self.drop_evicted(id);
                }
                self.requeue(id);
                self.release_if_unused(id);
            }
        }
    }

    fn keep_written_back(&mut self, id: OutputId, written: i64) {
        self.count_disk_write(written);
        self.set_on_disk(id, Some(written));
        let pinned = self.output(id).pins > 0;
        for action in self.actions_of(id) {
            if self.write_meta(action) {
                self.counters.admitted_to_disk += 1;
            }
        }
        if !pinned && self.outputs.contains_key(&id) {
            self.drop_ram_copy(id);
        }
        self.requeue(id);
        self.release_if_unused(id);
        self.trim_disk();
    }

    /// Records an action whose output is on disk, which makes it survive a
    /// restart. Reports whether the metadata was written.
    pub(super) fn write_meta(&mut self, action: ActionId) -> bool {
        let entry = &self.entries[&action];
        let size = self.outputs[&entry.output].size;
        match self.store.disk.write_meta(action, entry, size) {
            Ok(written) => {
                if let Some(entry) = self.entries.get_mut(&action) {
                    entry.recorded = true;
                }
                self.count_disk_write(written);
                self.append_missing_worktree_logs(action);
                true
            }
            Err(error) => {
                eprintln!("write metadata of {action}: {error}");
                false
            }
        }
    }

    fn append_missing_worktree_logs(&mut self, action: ActionId) {
        let missing: Vec<_> = match self.entries.get(&action) {
            Some(entry) => entry.worktrees.difference(&entry.logged).copied().collect(),
            None => return,
        };
        for root in missing {
            let worktree = self.roots.path(root).to_owned();
            if self.append_worktree_action(Some(root), &worktree, action)
                && let Some(entry) = self.entries.get_mut(&action)
            {
                entry.logged.insert(root);
            }
        }
    }

    /// Stores the entry of an empty body on disk once admission accepts it.
    /// Such a body takes no room in RAM, so no eviction would ever ask; and
    /// without it the go command recompiles the package after a restart.
    pub(super) fn admit_empty(&mut self, action: ActionId, serial: u64) {
        if !self.is_indexed(action, serial) {
            return;
        }
        let entry = &self.entries[&action];
        let id = entry.output;
        let output = &self.outputs[&id];
        if output.size > 0 || entry.recorded || !self.admits(id) {
            return;
        }
        if !output.on_disk {
            if let Err(error) = std::fs::write(self.store.disk_path(id), []) {
                eprintln!("write the empty body to disk: {error}");
                return;
            }
            self.count_disk_write(0);
            self.set_on_disk(id, Some(0));
        }
        if self.write_meta(action) {
            self.counters.admitted_to_disk += 1;
        }
    }

    pub(super) fn trim_disk(&mut self) {
        if self.disk_cleanup_held {
            return;
        }
        while self.disk_bytes > self.store.config.disk_max {
            let Some(id) = self.disk_queue.next() else { return };
            self.counters.evictions_disk += 1;
            self.drop_disk_copy(id);
            if self.output(id).in_ram {
                continue;
            }
            for action in self.actions_of(id) {
                self.detach(action);
            }
            self.release_if_unused(id);
        }
    }

    pub(super) fn drop_ram_copy(&mut self, id: OutputId) {
        if !self.output(id).in_ram {
            return;
        }
        files::remove(&self.store.ram_path(id));
        self.set_in_ram(id, false);
        self.requeue(id);
    }

    pub(super) fn drop_disk_copy(&mut self, id: OutputId) {
        if !self.output(id).on_disk {
            return;
        }
        for action in self.actions_of(id) {
            files::remove(&self.store.meta_path(action));
            if let Some(entry) = self.entries.get_mut(&action) {
                entry.recorded = false;
            }
        }
        if !self.disk_cleanup_held {
            files::remove(&self.store.disk_path(id));
        }
        self.set_on_disk(id, None);
        self.requeue(id);
    }
}
