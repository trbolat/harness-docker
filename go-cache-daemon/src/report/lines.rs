use crate::json::{self, Error, Value};

pub struct StatsLine {
    pub t: i64,
    pub run_started: i64,
    pub ram_bytes: i64,
    pub ram_peak_bytes: i64,
    pub ram_soft_max: i64,
    pub ram_hard_max: i64,
    pub ram_over_soft_seconds: f64,
    pub spill_count: i64,
    pub spill_bytes: i64,
    pub disk_bytes_written: i64,
    pub kernel_write_bytes: Option<i64>,
    pub hits_ram: i64,
    pub hits_disk: i64,
    pub misses: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExitCause {
    Code(i64),
    Signal(i64),
}

pub enum Event {
    DaemonExit {
        cause: ExitCause,
        uptime_seconds: f64,
    },
    DaemonRestart,
    DaemonStartFailed,
    HardCapReached,
    SpillStart,
    IdleShrink,
    WorktreeDrop,
    StaleRamRemoved {
        bytes: i64,
    },
    Fallback {
        reason: String,
    },
    /// Nothing the report counts.
    Other,
}

pub struct EventLine {
    pub t: i64,
    pub event: Event,
}

impl StatsLine {
    pub fn parse(line: &[u8]) -> Result<StatsLine, Error> {
        let line = object(line)?;
        Ok(StatsLine {
            t: int(&line, "t")?,
            run_started: int(&line, "run_started")?,
            ram_bytes: int(&line, "ram_bytes")?,
            ram_peak_bytes: int(&line, "ram_peak_bytes")?,
            ram_soft_max: int(&line, "ram_soft_max")?,
            ram_hard_max: int(&line, "ram_hard_max")?,
            ram_over_soft_seconds: float(&line, "ram_over_soft_seconds")?,
            spill_count: int(&line, "spill_count")?,
            spill_bytes: int(&line, "spill_bytes")?,
            disk_bytes_written: int(&line, "disk_bytes_written")?,
            kernel_write_bytes: optional_int(&line, "kernel_write_bytes")?,
            hits_ram: int(&line, "hits_ram")?,
            hits_disk: int(&line, "hits_disk")?,
            misses: int(&line, "misses")?,
        })
    }
}

impl EventLine {
    pub fn parse(line: &[u8]) -> Result<EventLine, Error> {
        let line = object(line)?;
        let event = match string(&line, "event")?.as_str() {
            "daemon_exit" => {
                Event::DaemonExit { cause: exit_cause(&line)?, uptime_seconds: float(&line, "uptime_seconds")? }
            }
            "daemon_restart" => Event::DaemonRestart,
            "daemon_start_failed" => Event::DaemonStartFailed,
            "hard_cap_reached" => Event::HardCapReached,
            "spill_start" => Event::SpillStart,
            "idle_shrink" => Event::IdleShrink,
            "worktree_drop" => Event::WorktreeDrop,
            "stale_ram_removed" => Event::StaleRamRemoved { bytes: int(&line, "bytes")? },
            "fallback" => Event::Fallback { reason: string(&line, "reason")? },
            _ => Event::Other,
        };
        Ok(EventLine { t: int(&line, "t")?, event })
    }
}

fn exit_cause(line: &Value) -> Result<ExitCause, Error> {
    match line.field("code") {
        Some(_) => Ok(ExitCause::Code(int(line, "code")?)),
        None => Ok(ExitCause::Signal(int(line, "signal")?)),
    }
}

fn object(line: &[u8]) -> Result<Value, Error> {
    let text = std::str::from_utf8(line).map_err(|error| Error(error.to_string()))?;
    let value = json::parse(text)?;
    value.field("t").ok_or_else(|| Error("not an object".into()))?;
    Ok(value)
}

// The writer always writes every field, so an absent one is a broken line and
// not a zero.
fn present<T>(line: &Value, key: &str, read: fn(&Value, &str) -> Result<T, Error>) -> Result<T, Error> {
    line.field(key).ok_or_else(|| Error(format!("{key} is missing")))?;
    read(line, key)
}

fn int(line: &Value, key: &str) -> Result<i64, Error> {
    present(line, key, Value::int)
}

fn optional_int(line: &Value, key: &str) -> Result<Option<i64>, Error> {
    match line.field(key) {
        None => Ok(None),
        Some(_) => Value::int(line, key).map(Some),
    }
}

fn float(line: &Value, key: &str) -> Result<f64, Error> {
    present(line, key, Value::float)
}

fn string(line: &Value, key: &str) -> Result<String, Error> {
    present(line, key, Value::string)
}
