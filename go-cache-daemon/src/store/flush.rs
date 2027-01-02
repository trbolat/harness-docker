use super::state::Locked;
use super::{OutputId, Store};

/// What a store operation wrote to disk and dropped from the cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TierMoves {
    pub entries_written: i64,
    pub bytes_written: i64,
    pub entries_dropped: i64,
    pub bytes_dropped: i64,
}

impl Store {
    /// Writes every entry that lives only in RAM and that admission accepts to
    /// disk, so the next daemon starts with it.
    pub fn flush(&self) -> TierMoves {
        let mut locked = self.lock();
        let before = locked.tier_moves();
        // Collected first: writing one releases the mutex and changes the index.
        let ids: Vec<OutputId> = locked.outputs.keys().copied().collect();
        for id in ids {
            locked.flush_output(id);
        }
        locked.moves_since(before)
    }

    /// Empties the RAM tier, writing the admitted entries back to disk and
    /// dropping the rest; pinned files stay.
    pub fn empty_ram(&self) -> TierMoves {
        let mut locked = self.lock();
        let before = locked.tier_moves();
        // Collecting first bounds the work: a build that starts meanwhile loses
        // only what it has not pinned, never its own new files.
        let ids = locked.ram_queue.ids();
        for id in ids {
            if locked.outputs.get(&id).is_some_and(|output| output.ram_rank.is_some()) {
                locked.evict_from_ram(id);
            }
        }
        if locked.ram_used() + locked.ram_reserved <= locked.store.config.ram_max {
            locked.end_hard_cap_episode();
        }
        locked.moves_since(before)
    }
}

impl Locked<'_> {
    fn tier_moves(&self) -> TierMoves {
        TierMoves {
            entries_written: self.counters.admitted_to_disk,
            bytes_written: self.counters.disk_bytes_written,
            entries_dropped: self.counters.dropped_on_evict,
            bytes_dropped: self.counters.dropped_on_evict_bytes,
        }
    }

    fn moves_since(&self, before: TierMoves) -> TierMoves {
        let after = self.tier_moves();
        TierMoves {
            entries_written: after.entries_written - before.entries_written,
            bytes_written: after.bytes_written - before.bytes_written,
            entries_dropped: after.entries_dropped - before.entries_dropped,
            bytes_dropped: after.bytes_dropped - before.bytes_dropped,
        }
    }

    fn flush_output(&mut self, id: OutputId) {
        let Some(output) = self.outputs.get(&id) else { return };
        if output.writing_back {
            return;
        }
        if output.on_disk {
            self.record_unrecorded(id);
            return;
        }
        if !output.in_ram {
            return;
        }
        // An empty body goes the way it does during a build, which keeps it out
        // of the disk eviction queue.
        if output.size == 0 {
            for action in self.actions_of(id) {
                let serial = self.entries[&action].serial;
                self.admit_empty(action, serial);
            }
            return;
        }
        if self.any_admitted(id) {
            self.write_back(id);
        }
    }

    fn record_unrecorded(&mut self, id: OutputId) {
        if !self.any_admitted(id) {
            return;
        }
        for action in self.actions_of(id) {
            let unrecorded = self.entries.get(&action).is_some_and(|entry| !entry.recorded);
            if unrecorded && self.write_meta(action) {
                self.counters.admitted_to_disk += 1;
            }
        }
    }
}
