//! A release can leave the RAM tier over its soft cap. Bringing it back writes
//! files to disk, which a go command waiting for its close to be answered must
//! not pay for, so one thread does it after the reply.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use super::Daemon;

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
            while let Ok(Trim::Pass) = requests.recv() {
                daemon.store.trim_ram();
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
