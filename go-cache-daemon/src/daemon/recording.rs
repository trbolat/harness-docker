//! Samples the stats into the log file.

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use super::Daemon;
use super::background::Background;
use crate::json::Object;
use crate::metrics::kernel_write_bytes;
use crate::timestamp::now_unix_nanos;

pub(super) fn start(daemon: Arc<Daemon>, sample_every: Duration) -> Background {
    Background::start(move |stopped| {
        while stopped.recv_timeout(sample_every) == Err(RecvTimeoutError::Timeout) {
            daemon.record_stats();
        }
    })
}

impl Daemon {
    pub fn record_stats(&self) {
        if let Err(error) = self.append_stats_line() {
            eprintln!("stats log: {error}");
        }
    }

    fn append_stats_line(&self) -> Result<(), String> {
        let line = self.stats_line()?;
        self.stats_log.append(&line).map_err(|error| error.to_string())
    }

    fn stats_line(&self) -> Result<String, String> {
        let kernel_write_bytes = kernel_write_bytes().map_err(|error| format!("process: {error}"))?;
        let store = self.store.snapshot();
        // The sessions mutex is held only to read the activity, never while
        // the line is appended.
        let (connections, connections_total, rpc_errors) = {
            let sessions = self.sessions.lock().unwrap();
            let activity = &sessions.activity;
            (activity.clients_live, activity.clients_total, activity.rpc_errors)
        };
        let mut object = Object::new();
        object.int("t", now_unix_nanos());
        object.int("run_started", self.run_started);
        object.int("ram_bytes", store.ram_bytes);
        object.int("ram_peak_bytes", store.counters.ram_peak_bytes);
        object.int("ram_soft_max", store.ram_soft_max);
        object.int("ram_hard_max", store.ram_hard_max);
        object.float("ram_over_soft_seconds", store.ram_over_soft_seconds);
        object.int("ram_hard_peak_bytes", store.ram_hard_peak_bytes);
        object.int("spill_count", store.counters.spill_count);
        object.int("spill_bytes", store.counters.spill_bytes);
        object.int("disk_bytes", store.disk_bytes);
        object.int("disk_bytes_written", store.counters.disk_bytes_written);
        object.int("kernel_write_bytes", kernel_write_bytes);
        object.int("hits_ram", store.counters.hits_ram);
        object.int("hits_disk", store.counters.hits_disk);
        object.int("misses", store.counters.misses);
        object.int("pinned_bytes", store.pinned_bytes);
        object.int("connections", connections);
        object.int("connections_total", connections_total);
        object.int("rpc_errors", rpc_errors);
        Ok(object.line())
    }
}
