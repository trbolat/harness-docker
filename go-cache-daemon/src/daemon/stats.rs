//! What the stats command prints.

use super::Daemon;
use crate::json::Object;
use crate::metrics::{Histogram, Process};
use crate::wire::ClientReport;

/// What the daemon knows about its clients.
#[derive(Default)]
pub(super) struct Activity {
    pub clients_total: i64,
    pub clients_live: i64,
    pub service_get: Histogram,
    pub service_put: Histogram,
    rtt_get: Histogram,
    rtt_put: Histogram,
    client_cpu_seconds: f64,
    pub watch_removed_worktrees: i64,
    pub rpc_errors: i64,
}

impl Activity {
    fn write_fields(&self, object: &mut Object) {
        object.int("clients_total", self.clients_total);
        object.int("clients_live", self.clients_live);
        object.raw("daemon_get_us", &self.service_get.to_json());
        object.raw("daemon_put_us", &self.service_put.to_json());
        object.raw("client_rtt_get", &self.rtt_get.to_json());
        object.raw("client_rtt_put", &self.rtt_put.to_json());
        object.float("client_cpu_seconds", self.client_cpu_seconds);
        object.int("watch_removed_worktrees", self.watch_removed_worktrees);
        object.int("rpc_errors", self.rpc_errors);
    }
}

impl Daemon {
    pub fn add_report(&self, report: Option<&ClientReport>) {
        let Some(report) = report else { return };
        let mut sessions = self.sessions.lock().unwrap();
        sessions.activity.rtt_get.add(&report.rtt_get);
        sessions.activity.rtt_put.add(&report.rtt_put);
        sessions.activity.client_cpu_seconds += report.cpu_seconds;
    }

    pub(super) fn write_stats(&self, object: &mut Object) -> Result<(), String> {
        let process = Process::read().map_err(|e| format!("process: {e}"))?;
        self.store.snapshot().write_fields(object);
        self.sessions.lock().unwrap().activity.write_fields(object);
        process.write_fields(object);
        object.raw("config", &self.settings_json());
        Ok(())
    }

    pub(super) fn record_rpc_error(&self) {
        self.sessions.lock().unwrap().activity.rpc_errors += 1;
    }
}
