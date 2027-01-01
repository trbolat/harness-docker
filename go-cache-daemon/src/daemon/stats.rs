//! What the stats command prints.

use super::Daemon;
use crate::json::{self, Object};
use crate::metrics::{Histogram, Process};
use crate::wire::{ClientReport, Op, Request, Response};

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

    /// Answers the requests that are not about an entry or a session.
    pub fn control(&self, request: &Request) -> Result<Response, String> {
        let result = match &request.op {
            Op::Stats => {
                let mut report = Object::new();
                self.write_stats(&mut report)?;
                report.finish()
            }
            Op::ForgetWorktree => self.store.forget_worktree(&request.root).to_json(),
            Op::Shutdown => return Ok(Response::default()),
            other => return Err(format!("unknown operation {:?}", other.name())),
        };
        let result = json::parse(&result).map_err(|e| e.to_string())?;
        Ok(Response { result: Some(result), ..Default::default() })
    }

    fn write_stats(&self, object: &mut Object) -> Result<(), String> {
        let process = Process::read().map_err(|e| format!("process: {e}"))?;
        self.store.snapshot().write_fields(object);
        self.sessions.lock().unwrap().activity.write_fields(object);
        process.write_fields(object);
        let mut config = Object::new();
        for (name, value) in &self.flags {
            config.string(name, value);
        }
        object.raw("config", &config.finish());
        Ok(())
    }

    pub fn sample_stats(&self) {
        let mut fields = Object::new();
        if let Err(error) = self.write_stats(&mut fields) {
            return eprintln!("sample the stats: {error}");
        }
        let fields = fields.line();
        self.stats_log.append(|unix_nanos| format!("{{\"t\":{unix_nanos},{}", &fields[1..]));
        self.stats_log.flush();
    }
}
