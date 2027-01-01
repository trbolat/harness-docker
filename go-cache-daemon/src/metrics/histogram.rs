use std::time::Duration;

use crate::json::{Error, Object, Value};

const BOUNDS_MICROS: [u64; 11] = [50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000];

const LABELS: [&str; 12] =
    ["50us", "100us", "250us", "500us", "1ms", "2.5ms", "5ms", "10ms", "25ms", "50ms", "100ms", "+inf"];

/// Counts latencies in fixed buckets, not cumulative.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Histogram {
    counts: [i64; LABELS.len()],
}

impl Histogram {
    pub fn observe(&mut self, latency: Duration) {
        let above = |bound: &&u64| latency > Duration::from_micros(**bound);
        self.counts[BOUNDS_MICROS.iter().take_while(above).count()] += 1;
    }

    pub fn add(&mut self, other: &Histogram) {
        for (count, n) in self.counts.iter_mut().zip(other.counts) {
            *count += n;
        }
    }

    pub fn to_json(&self) -> String {
        let buckets: Vec<String> = LABELS
            .iter()
            .zip(self.counts)
            .map(|(label, n)| {
                let mut bucket = Object::new();
                bucket.string("le", label);
                bucket.int("n", n);
                bucket.finish()
            })
            .collect();
        format!("[{}]", buckets.join(","))
    }

    pub fn from_value(value: &Value) -> Result<Histogram, Error> {
        let Value::Array(buckets) = value else { return Err(Error("histogram: want an array".into())) };
        if buckets.len() != LABELS.len() {
            return Err(Error(format!("histogram of {} buckets, want {}", buckets.len(), LABELS.len())));
        }
        let mut histogram = Histogram::default();
        for (count, bucket) in histogram.counts.iter_mut().zip(buckets) {
            *count = bucket.int("n")?;
        }
        Ok(histogram)
    }
}
