use super::state::Locked;
use super::{ActionId, OutputId};
use crate::files;

impl Locked<'_> {
    /// Deletes an output that no action refers to and no connection still
    /// reads.
    pub(super) fn release_if_unused(&mut self, id: OutputId) {
        let unused = self.outputs.get(&id).is_some_and(|o| o.entries.is_empty() && o.evictable());
        if !unused {
            return;
        }
        self.drop_ram_copy(id);
        self.drop_disk_copy(id);
        self.requeue(id);
        self.outputs.remove(&id);
    }

    /// Forgets one action.
    pub(super) fn detach(&mut self, action: ActionId) {
        let Some(entry) = self.entries.remove(&action) else { return };
        let id = entry.output;
        let output = self.output(id);
        output.entries.remove(&action);
        if output.on_disk {
            files::remove(&self.store.meta_path(action));
        }
        self.requeue(id);
        self.release_if_unused(id);
    }
}
