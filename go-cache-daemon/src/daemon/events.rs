use super::Daemon;
use crate::json::Object;
use crate::store::{HintResult, StoreEventKind, TierMoves};
use crate::timestamp::now_unix_nanos;

impl Daemon {
    pub fn record_start(&self) {
        self.events.record("start", now_unix_nanos(), |object| {
            let mut settings = Object::new();
            for (name, value) in &self.flags {
                settings.string(name, value);
            }
            object.raw("settings", &settings.finish());
        });
    }

    pub fn record_exit(&self, flushed: TierMoves) {
        self.events.record("exit", now_unix_nanos(), |object| {
            object.int("flushed_entries", flushed.entries_written);
            object.int("flushed_bytes", flushed.bytes_written);
        });
    }

    pub fn record_worktree_drop(&self, root: &str, result: &HintResult) {
        self.events.record("worktree_drop", now_unix_nanos(), |object| {
            object.string("root", root);
            object.int("entries", result.dropped + result.demoted);
            object.int("bytes", result.bytes);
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

    /// Trims the RAM tier and writes the store events the trim produced.
    pub fn trim_ram(&self) {
        self.store.trim_ram();
        self.record_store_events();
    }
}
