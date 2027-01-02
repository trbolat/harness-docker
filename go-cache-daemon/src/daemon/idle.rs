//! Empties the RAM tier once the daemon has had no client for a while. The
//! release of the files held for an exited `go list -export` caller starts a
//! new idle period while no client is connected.

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use super::Daemon;
use super::background::Background;

pub(super) fn start(daemon: Arc<Daemon>, every: Duration) -> Background {
    Background::start(move |stopped| {
        loop {
            let wait = daemon.idle_wait(every);
            if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                return;
            }
            if daemon.take_expired_idle_period(every) {
                daemon.shrink_idle_ram();
            }
        }
    })
}

impl Daemon {
    /// Until the idle period would expire, or one whole period while nobody has
    /// used the daemon: no period can end earlier.
    fn idle_wait(&self, every: Duration) -> Duration {
        let sessions = self.sessions.lock().unwrap();
        match sessions.idle_since {
            Some(since) => (since + every).saturating_duration_since(Instant::now()),
            None => every,
        }
    }

    fn take_expired_idle_period(&self, every: Duration) -> bool {
        let mut sessions = self.sessions.lock().unwrap();
        let Some(since) = sessions.idle_since else { return false };
        if since.elapsed() < every {
            return false;
        }
        sessions.idle_since = None;
        true
    }

    fn shrink_idle_ram(&self) {
        let moves = self.store.empty_ram();
        self.record_store_events();
        self.record_idle_shrink(moves);
    }
}
