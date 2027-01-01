//! Samples the stats and flushes the stats log.

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use super::Daemon;
use super::background::Background;

const FLUSH_EVERY: Duration = Duration::from_secs(1);

pub(super) fn start(daemon: Arc<Daemon>, sample_every: Duration) -> Background {
    Background::start(move |stopped| {
        let mut flush = Instant::now() + FLUSH_EVERY;
        let mut sample = Instant::now() + sample_every;
        loop {
            let wait = flush.min(sample).saturating_duration_since(Instant::now());
            if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                return;
            }
            let now = Instant::now();
            if now >= flush {
                daemon.stats_log.flush();
                flush = now + FLUSH_EVERY;
            }
            if now >= sample {
                daemon.sample_stats();
                sample = now + sample_every;
            }
        }
    })
}
