use std::time::{Duration, Instant};

/// How long and how far the RAM tier went over its soft cap, which pinned files
/// may do up to the hard cap.
pub(super) struct SoftCapExcess {
    soft_cap: i64,
    /// None while the tier is within the soft cap.
    since: Option<Instant>,
    total: Duration,
    /// The most the tier held while over the soft cap.
    pub peak: i64,
}

impl SoftCapExcess {
    pub fn new(soft_cap: i64) -> SoftCapExcess {
        SoftCapExcess { soft_cap, since: None, total: Duration::ZERO, peak: 0 }
    }

    pub fn observe(&mut self, ram_bytes: i64) {
        if ram_bytes > self.soft_cap {
            self.peak = self.peak.max(ram_bytes);
            self.since.get_or_insert_with(Instant::now);
        } else if let Some(since) = self.since.take() {
            self.total += since.elapsed();
        }
    }

    pub fn duration(&self) -> Duration {
        self.total + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}
