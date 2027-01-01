use super::Daemon;
use crate::json::Object;
use crate::store::{HintResult, StoreEventKind, TierMoves};
use crate::timestamp::now_unix_nanos;

impl Daemon {
    pub fn record_start(&self) {
        self.events.record("start", self.run_started, |object| {
            object.raw("settings", &self.settings_json());
        });
    }

    pub(super) fn settings_json(&self) -> String {
        let mut settings = Object::new();
        for (name, value) in &self.flags {
            settings.string(name, value);
        }
        settings.finish()
    }

    pub fn record_exit(&self, flushed: TierMoves) {
        self.events.record("exit", now_unix_nanos(), |object| {
            object.int("flushed_entries", flushed.entries_written);
            object.int("flushed_bytes", flushed.bytes_written);
        });
    }

    pub fn record_idle_shrink(&self, moves: TierMoves) {
        self.events.record("idle_shrink", now_unix_nanos(), |object| {
            object.int("entries_written", moves.entries_written);
            object.int("bytes_written", moves.bytes_written);
            object.int("entries_dropped", moves.entries_dropped);
            object.int("bytes_dropped", moves.bytes_dropped);
        });
    }

    pub fn record_worktree_drop(&self, root: &str, hint_result: &HintResult) {
        self.events.record("worktree_drop", now_unix_nanos(), |object| {
            object.string("root", root);
            object.int("entries", hint_result.dropped + hint_result.demoted);
            object.int("bytes", hint_result.bytes);
        });
    }

    pub fn record_store_events(&self) {
        for event in self.store.take_events() {
            let nanos = event.unix_nanos;
            match event.kind {
                StoreEventKind::HardCapReached { bytes, ram_bytes, pinned_bytes } => {
                    self.events.record("hard_cap_reached", nanos, |object| {
                        object.int("bytes", bytes);
                        object.int("ram_bytes", ram_bytes);
                        object.int("pinned_bytes", pinned_bytes);
                    });
                }
                StoreEventKind::SpillStart { bytes } => {
                    self.events.record("spill_start", nanos, |object| {
                        object.int("bytes", bytes);
                    });
                }
                StoreEventKind::SpillEnd { count, bytes } => {
                    self.events.record("spill_end", nanos, |object| {
                        object.int("count", count);
                        object.int("bytes", bytes);
                    });
                }
            }
        }
    }

    pub fn trim_ram(&self) {
        self.store.trim_ram();
        self.record_store_events();
    }
}
