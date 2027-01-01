use std::collections::BTreeSet;

use super::OutputId;

/// The files one tier may evict now, least recently used first.
#[derive(Default)]
pub(super) struct Queue(BTreeSet<(u64, OutputId)>);

impl Queue {
    /// Makes the output's membership and position match `last_use`; `queued` is
    /// where it stands now.
    pub fn place(&mut self, id: OutputId, queued: &mut Option<u64>, last_use: Option<u64>) {
        if *queued == last_use {
            return;
        }
        if let Some(old) = queued.take() {
            self.0.remove(&(old, id));
        }
        if let Some(new) = last_use {
            self.0.insert((new, id));
            *queued = Some(new);
        }
    }

    pub fn next(&self) -> Option<OutputId> {
        self.0.first().map(|(_, id)| *id)
    }

    /// Every queued output, in eviction order.
    pub fn ids(&self) -> Vec<OutputId> {
        self.0.iter().map(|(_, id)| *id).collect()
    }
}
