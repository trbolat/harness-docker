use std::io;

use super::state::Locked;
use super::{ActionId, Lease, OutputId, Store};
use crate::files;

pub struct Hit {
    pub output: OutputId,
    pub size: i64,
    pub put_time: i64,
    pub path: String,
}

impl Store {
    /// None on a miss. A hit stays readable until the lease is released.
    pub fn get(&self, lease: &Lease, action: ActionId) -> io::Result<Option<Hit>> {
        self.lock().get(lease, action)
    }
}

impl Locked<'_> {
    fn get(&mut self, lease: &Lease, action: ActionId) -> io::Result<Option<Hit>> {
        self.counters.gets += 1;
        let Some(entry) = self.entries.get_mut(&action) else {
            self.count_miss(action);
            return Ok(None);
        };
        entry.hits += 1;
        entry.demoted = false;
        let (id, serial, put_time) = (entry.output, entry.serial, entry.put_time);
        self.join_worktree(action, &lease.worktree);
        let output = self.output(id);
        let (size, in_ram) = (output.size, output.in_ram);
        self.pin(lease, id);
        self.touch(id);
        if in_ram {
            self.counters.hits_ram += 1;
        } else {
            self.counters.hits_disk += 1;
        }
        let path = match self.readable_output_path(id, self.store.promote_on_disk_hit) {
            Ok(path) => path,
            Err(error) => {
                // An unreadable disk file must not fail every later get as well.
                if self.is_indexed(action, serial) {
                    self.detach(action);
                }
                return Err(error);
            }
        };
        self.admit_empty(action, serial);
        self.requeue(id);
        self.trim_disk();
        Ok(Some(Hit { output: id, size, put_time, path: files::path_text(&path).map_err(io::Error::other)? }))
    }

    /// Keeps the recorded worktrees current, so the hint still knows who uses
    /// the entry after a restart.
    pub(super) fn join_worktree(&mut self, action: ActionId, worktree: &str) {
        let Some(entry) = self.entries.get_mut(&action) else { return };
        if !entry.worktrees.insert(worktree.to_owned()) {
            return;
        }
        if entry.recorded {
            self.append_worktree_action(worktree, action);
        }
    }

    pub(super) fn append_worktree_action(&mut self, worktree: &str, action: ActionId) {
        if let Some(path) = self.worktree_logs.get(worktree).cloned() {
            match self.store.disk.append_log(&path, action) {
                Ok(written) => self.count_disk_append(written),
                Err(error) => eprintln!("write the log of {worktree}: {error}"),
            }
            return;
        }
        match self.store.disk.create_log(worktree, action) {
            Ok((path, written)) => {
                self.worktree_logs.insert(worktree.to_owned(), path);
                self.count_disk_write(written);
            }
            Err(error) => eprintln!("write the log of {worktree}: {error}"),
        }
    }

    fn count_miss(&mut self, action: ActionId) {
        self.counters.misses += 1;
        if let Some(&size) = self.dropped_by_hint.get(&action) {
            self.counters.dropped_by_hint_gets += 1;
            self.counters.dropped_by_hint_bytes += size;
        }
    }
}
