use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::logs::{LogDir, Source};
use crate::timestamp::now_unix_nanos;
use crate::wire::{CallError, Op};

/// Warns once and records one fallback event per client process.
pub(super) struct FallbackNotice {
    log_dir: PathBuf,
    warned: AtomicBool,
    recorded: AtomicBool,
}

impl FallbackNotice {
    pub fn new(log_dir: PathBuf) -> FallbackNotice {
        FallbackNotice { log_dir, warned: AtomicBool::new(false), recorded: AtomicBool::new(false) }
    }

    pub fn warn_and_record_failure(&self, op: &Op, cause: &CallError) {
        self.warn(&cause.to_string());
        let reason = match cause {
            CallError::Unreachable(_) => "daemon_gone",
            CallError::Lost(_) => "connection_lost",
            CallError::TimedOut(_) => "rpc_timeout",
            CallError::Refused(_) => return,
        };
        self.record(op, reason);
    }

    pub fn warn_and_record_ram_dir_write_failed(&self, op: &Op, error: &io::Error) {
        self.warn(&format!("writing to the fallback directory instead: {error}"));
        self.record(op, "ram_dir_write_failed");
    }

    fn warn(&self, cause: &str) {
        if self.warned.swap(true, Ordering::Relaxed) {
            return;
        }
        eprintln!("go-cache-daemon: building without the daemon's cache after an error: {cause}");
    }

    fn record(&self, op: &Op, reason: &str) {
        if self.recorded.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Err(error) = self.write_event(op, reason) {
            eprintln!("go-cache-daemon: fallback log: {error}");
        }
    }

    /// The log file is opened only now: a build that never falls back opens
    /// none, and a log directory that cannot be opened must not end the build.
    fn write_event(&self, op: &Op, reason: &str) -> io::Result<()> {
        let log_dir = LogDir::open(&self.log_dir)?;
        let events = log_dir.events(Source::Client)?;
        events.record("fallback", now_unix_nanos(), |object| {
            object.string("reason", reason);
            object.string("op", op.name());
        });
        Ok(())
    }
}
