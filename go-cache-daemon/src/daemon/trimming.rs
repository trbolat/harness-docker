//! A release can leave the RAM tier over its soft cap. Bringing it back writes
//! files to disk, which a go command waiting for its close to be answered must
//! not pay for, so one thread does it after the reply. The same thread every
//! 10 s releases the files held for callers of `go list -export` that have
//! exited and scans for stale RAM directories, since it runs whether or not
//! the worktree watcher is on.

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::Daemon;

const PROCESS_SCAN_INTERVAL: Duration = Duration::from_secs(10);

pub(super) enum Trim {
    Pass,
    Stop,
}

/// The channel holds one message, so a request made during a pass asks for
/// another one.
pub(super) fn channel() -> (mpsc::SyncSender<Trim>, mpsc::Receiver<Trim>) {
    mpsc::sync_channel(1)
}

pub(super) struct Trimming(JoinHandle<()>);

impl Trimming {
    pub fn start(daemon: Arc<Daemon>, requests: mpsc::Receiver<Trim>) -> Trimming {
        Trimming(thread::spawn(move || {
            let mut next_process_scan = Instant::now() + PROCESS_SCAN_INTERVAL;
            loop {
                let wait = next_process_scan.saturating_duration_since(Instant::now());
                match requests.recv_timeout(wait) {
                    Ok(Trim::Pass) => daemon.trim_ram(),
                    Ok(Trim::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                if Instant::now() >= next_process_scan {
                    daemon.remove_stale_runs();
                    daemon.release_exited_export_callers();
                    next_process_scan = Instant::now() + PROCESS_SCAN_INTERVAL;
                }
            }
        }))
    }

    /// Returns once no pass is under way.
    pub fn stop(self, daemon: &Daemon) {
        // Nobody receives only after the thread panicked, which join reports.
        let _ = daemon.trim_requests.send(Trim::Stop);
        if self.0.join().is_err() {
            eprintln!("the trimming thread panicked");
        }
    }
}

impl Daemon {
    pub(super) fn request_trim(&self) {
        // A full channel already asks for another pass, and once the trimming
        // has stopped the daemon trims itself.
        let _ = self.trim_requests.try_send(Trim::Pass);
    }
}
