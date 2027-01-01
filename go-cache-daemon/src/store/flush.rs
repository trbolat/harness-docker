use super::state::Locked;
use super::{OutputId, Store};

impl Store {
    /// Writes every entry that lives only in RAM and that admission accepts to
    /// disk, so the next daemon starts with it.
    pub fn flush(&self) {
        let mut locked = self.lock();
        // Collected first: writing one releases the mutex and changes the index.
        let ids: Vec<OutputId> = locked.outputs.keys().copied().collect();
        for id in ids {
            locked.flush_output(id);
        }
    }
}

impl Locked<'_> {
    fn flush_output(&mut self, id: OutputId) {
        let Some(output) = self.outputs.get(&id) else { return };
        if !output.in_ram || output.on_disk || output.writing_back {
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
}
