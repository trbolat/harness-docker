use super::state::State;
use crate::timestamp::now_unix_nanos;

/// A store activity worth a log line, with the time it happened.
pub struct StoreEvent {
    pub unix_nanos: i64,
    pub kind: StoreEventKind,
}

pub enum StoreEventKind {
    HardCapReached { bytes: i64, ram_bytes: i64, pinned_bytes: i64 },
    SpillStart { bytes: i64 },
    SpillEnd { count: i64, bytes: i64 },
}

/// A hard-cap episode runs from the first body the hard cap refuses until a
/// trim leaves the tier within the soft cap; pins release only in a trim, so
/// nothing can end it earlier.
#[derive(Default)]
pub(super) struct HardCapEpisode {
    spill_count: i64,
    spill_bytes: i64,
}

impl State {
    pub fn note_hard_cap(&mut self, bytes: i64) {
        if self.hard_cap_episode.is_some() {
            return;
        }
        self.hard_cap_episode = Some(HardCapEpisode::default());
        self.events.push(StoreEvent {
            unix_nanos: now_unix_nanos(),
            kind: StoreEventKind::HardCapReached { bytes, ram_bytes: self.ram_bytes, pinned_bytes: self.pinned_bytes },
        });
    }

    pub fn count_spill(&mut self, written: i64) {
        self.counters.spill_bytes += written;
        self.counters.spill_count += 1;
        let first = self.hard_cap_episode.get_or_insert_with(HardCapEpisode::default).spill_count == 0;
        if first {
            self.events
                .push(StoreEvent { unix_nanos: now_unix_nanos(), kind: StoreEventKind::SpillStart { bytes: written } });
        }
        let episode = self.hard_cap_episode.get_or_insert_with(HardCapEpisode::default);
        episode.spill_count += 1;
        episode.spill_bytes += written;
    }

    pub fn end_hard_cap_episode(&mut self) {
        let Some(episode) = self.hard_cap_episode.take() else { return };
        if episode.spill_count > 0 {
            self.events.push(StoreEvent {
                unix_nanos: now_unix_nanos(),
                kind: StoreEventKind::SpillEnd { count: episode.spill_count, bytes: episode.spill_bytes },
            });
        }
    }
}
