use std::cmp::Reverse;
use std::collections::BTreeSet;

use super::OutputId;

/// Eviction order: demoted files first, then least recently used.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Rank {
    pub demoted: Reverse<bool>,
    pub last_use: u64,
}

/// The files one tier may evict now.
#[derive(Default)]
pub(super) struct Queue(BTreeSet<(Rank, OutputId)>);

impl Queue {
    /// Makes the output's membership and position match `rank`; `queued` is
    /// where it stands now.
    pub fn place(&mut self, id: OutputId, queued: &mut Option<Rank>, rank: Option<Rank>) {
        if *queued == rank {
            return;
        }
        if let Some(old) = queued.take() {
            self.0.remove(&(old, id));
        }
        if let Some(new) = rank {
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
