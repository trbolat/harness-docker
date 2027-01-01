use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};

use super::Window;
use super::container::ContainerLog;
use super::lines::{Event, ExitCause, StatsLine};
use crate::{bytesize, duration};

const NANOS_PER_SECOND: f64 = 1e9;

#[derive(Default)]
pub struct Summary {
    uptime_nanos: i64,
    restarts: i64,
    exits: BTreeMap<ExitCause, i64>,
    failed_starts: i64,
    ram: Option<RamPeak>,
    over_soft_seconds: f64,
    hard_cap_reached: i64,
    spill_episodes: i64,
    spill_count: i64,
    spill_bytes: i64,
    idle_shrinks: i64,
    worktree_drops: i64,
    stale_ram_removals: i64,
    stale_ram_bytes: i64,
    fallbacks: BTreeMap<String, i64>,
    disk_bytes_written: i64,
    kernel_write_bytes: Option<i64>,
    hits_ram: i64,
    hits_disk: i64,
    misses: i64,
    malformed: i64,
}

struct RamPeak {
    bytes: i64,
    soft_max: i64,
    hard_max: i64,
}

impl Summary {
    pub fn of(log: &ContainerLog, window: &Window) -> Summary {
        let mut summary =
            Summary { uptime_nanos: uptime_nanos(log, window), malformed: log.malformed, ..Summary::default() };
        for line in log.events.iter().filter(|line| window.contains(line.t)) {
            summary.count(&line.event);
        }
        for run in runs(&log.stats).values() {
            summary.add_run(run, window);
        }
        summary
    }

    fn count(&mut self, event: &Event) {
        match event {
            Event::DaemonExit { cause, .. } => *self.exits.entry(*cause).or_default() += 1,
            Event::DaemonRestart => self.restarts += 1,
            Event::DaemonStartFailed => self.failed_starts += 1,
            Event::HardCapReached => self.hard_cap_reached += 1,
            Event::SpillStart => self.spill_episodes += 1,
            Event::IdleShrink => self.idle_shrinks += 1,
            Event::WorktreeDrop => self.worktree_drops += 1,
            Event::StaleRamRemoved { bytes } => {
                self.stale_ram_removals += 1;
                self.stale_ram_bytes += bytes;
            }
            Event::Fallback { reason } => *self.fallbacks.entry(reason.clone()).or_default() += 1,
            Event::Other => {}
        }
    }

    /// The counters start at zero with every run, so a run adds what they grew
    /// by since its last line before the window.
    fn add_run(&mut self, run: &[&StatsLine], window: &Window) {
        let before = run.iter().rfind(|line| line.t < window.since).copied();
        let inside: Vec<&&StatsLine> = run.iter().filter(|line| window.contains(line.t)).collect();
        let Some(last) = inside.last() else { return };
        let growth = |counter: fn(&StatsLine) -> i64| counter(last) - before.map_or(0, counter);
        self.spill_count += growth(|line| line.spill_count);
        self.spill_bytes += growth(|line| line.spill_bytes);
        self.disk_bytes_written += growth(|line| line.disk_bytes_written);
        if let Some(kernel_write_bytes) = kernel_write_growth(last, before) {
            *self.kernel_write_bytes.get_or_insert(0) += kernel_write_bytes;
        }
        self.hits_ram += growth(|line| line.hits_ram);
        self.hits_disk += growth(|line| line.hits_disk);
        self.misses += growth(|line| line.misses);
        self.over_soft_seconds += last.ram_over_soft_seconds - before.map_or(0.0, |line| line.ram_over_soft_seconds);

        // A peak that has not grown inside the window may be older than it; what
        // the lines inside show is then all that is known.
        let peak = if growth(|line| line.ram_peak_bytes) > 0 {
            last.ram_peak_bytes
        } else {
            inside.iter().map(|line| line.ram_bytes).max().unwrap_or(0)
        };
        let bytes = self.ram.as_ref().map_or(peak, |ram| ram.bytes.max(peak));
        self.ram = Some(RamPeak { bytes, soft_max: last.ram_soft_max, hard_max: last.ram_hard_max });
    }
}

fn kernel_write_growth(last: &StatsLine, before: Option<&StatsLine>) -> Option<i64> {
    let last = last.kernel_write_bytes?;
    match before {
        None => Some(last),
        Some(line) => line.kernel_write_bytes.map(|before| last - before),
    }
}

/// The lines of every run by its start, each in the order of time.
fn runs(stats: &[StatsLine]) -> BTreeMap<i64, Vec<&StatsLine>> {
    let mut runs: BTreeMap<i64, Vec<&StatsLine>> = BTreeMap::new();
    for line in stats {
        runs.entry(line.run_started).or_default().push(line);
    }
    for run in runs.values_mut() {
        run.sort_by_key(|line| line.t);
    }
    runs
}

/// A run is known from its exit, its stats lines, or both. One daemon runs at a
/// time, so the time covered by either is the uptime.
fn uptime_nanos(log: &ContainerLog, window: &Window) -> i64 {
    let exited = log.events.iter().filter_map(|line| match line.event {
        Event::DaemonExit { uptime_seconds, .. } => Some((line.t - (uptime_seconds * NANOS_PER_SECOND) as i64, line.t)),
        _ => None,
    });
    let sampled = log.stats.iter().map(|line| (line.run_started, line.t));
    let mut periods: Vec<(i64, i64)> = exited.chain(sampled).collect();
    periods.sort_unstable();
    let mut covered_to = window.since;
    let mut total = 0;
    for (start, end) in periods {
        let start = start.max(covered_to);
        let end = end.min(window.until);
        if end > start {
            total += end - start;
            covered_to = end;
        }
    }
    total
}

impl Display for Summary {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let ram = match &self.ram {
            Some(ram) => format!(
                "{} (soft cap {}, hard cap {})",
                bytesize::format(ram.bytes),
                bytesize::format(ram.soft_max),
                bytesize::format(ram.hard_max)
            ),
            None => "no stats".into(),
        };
        let spill = format!(
            "{} (episodes: {}, files: {})",
            bytesize::format(self.spill_bytes),
            self.spill_episodes,
            self.spill_count
        );
        let exits = self.exits.iter().map(|(cause, count)| match cause {
            ExitCause::Code(code) => (format!("code {code}"), *count),
            ExitCause::Signal(signal) => (format!("signal {signal}"), *count),
        });
        let fallbacks = self.fallbacks.iter().map(|(reason, count)| (reason.clone(), *count));
        for (label, value) in [
            ("uptime", whole_seconds(self.uptime_nanos as f64 / NANOS_PER_SECOND)),
            ("restarts", self.restarts.to_string()),
            ("daemon exits", total_by_cause(exits)),
            ("failed starts", self.failed_starts.to_string()),
            ("peak RAM", ram),
            ("over soft cap", whole_seconds(self.over_soft_seconds)),
            ("hard cap reached", self.hard_cap_reached.to_string()),
            ("spill", spill),
            ("idle shrinks", self.idle_shrinks.to_string()),
            ("worktree drops", self.worktree_drops.to_string()),
            ("stale RAM removed", format!("{} ({})", self.stale_ram_removals, bytesize::format(self.stale_ram_bytes))),
            ("client fallbacks", total_by_cause(fallbacks)),
            ("disk written", bytesize::format(self.disk_bytes_written)),
            (
                "kernel written",
                match self.kernel_write_bytes {
                    Some(bytes) => bytesize::format(bytes),
                    None => "not recorded".into(),
                },
            ),
            ("hit rate", self.hit_rate()),
            ("malformed lines", self.malformed.to_string()),
        ] {
            writeln!(f, "  {label:<18}{value}")?;
        }
        Ok(())
    }
}

impl Summary {
    fn hit_rate(&self) -> String {
        let hits = self.hits_ram + self.hits_disk;
        let gets = hits + self.misses;
        if gets == 0 {
            return "no gets".into();
        }
        let percent = hits as f64 * 100.0 / gets as f64;
        format!("{percent:.1}% of {gets} gets (RAM {}, disk {}, misses {})", self.hits_ram, self.hits_disk, self.misses)
    }
}

/// "3 (code 0: 2, signal 9: 1)", or "0".
fn total_by_cause(counts: impl Iterator<Item = (String, i64)>) -> String {
    let counts: Vec<(String, i64)> = counts.collect();
    let total: i64 = counts.iter().map(|(_, count)| count).sum();
    let parts: Vec<String> = counts.iter().map(|(cause, count)| format!("{cause}: {count}")).collect();
    if parts.is_empty() { total.to_string() } else { format!("{total} ({})", parts.join(", ")) }
}

fn whole_seconds(seconds: f64) -> String {
    duration::format(seconds.round() as i64 * NANOS_PER_SECOND as i64)
}
