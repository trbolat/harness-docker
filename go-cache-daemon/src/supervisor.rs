//! Runs the daemon as a child and restarts it after every exit.

use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use crate::logs::{EventLog, LogDir, Source};
use crate::timestamp::now_unix_nanos;

const LONG_RUN: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Restarts {
    attempt: u32,
}

impl Restarts {
    fn pause_after(&mut self, uptime: Duration) -> Duration {
        self.attempt = if uptime < LONG_RUN { self.attempt.saturating_add(1) } else { 1 };
        Duration::from_secs(1 << (self.attempt - 1).min(6)).min(LONGEST_PAUSE)
    }
}

enum RunEnd {
    Exited(ExitStatus),
    Stopped { status: ExitStatus, signum: u8 },
}

/// Runs `args` as `daemon` until a termination signal arrives, restarting it
/// after every other exit.
pub fn run(args: &[String], log_dir: &Path, mut signals: UnixStream) -> Result<(), String> {
    let program = std::env::current_exe().map_err(|error| format!("current executable: {error}"))?;
    let log_dir = LogDir::open(log_dir).map_err(|error| format!("log directory: {error}"))?;
    let events = log_dir.events(Source::Supervisor).map_err(|error| format!("events log: {error}"))?;
    events.record("start", now_unix_nanos(), |_| {});
    let mut restarts = Restarts::default();
    let mut pending_restart: Option<(u32, Duration)> = None;
    loop {
        let started = Instant::now();
        let uptime = match Command::new(&program).arg("daemon").args(args).spawn() {
            Ok(mut child) => {
                if let Some((attempt, delay)) = pending_restart.take() {
                    events.record("daemon_restart", now_unix_nanos(), |object| {
                        object.int("daemon_pid", i64::from(child.id()));
                        object.int("attempt", i64::from(attempt));
                        object.int("delay_seconds", i64::try_from(delay.as_secs()).expect("a pause fits in i64"));
                    });
                }
                let ended = wait(&mut child, &mut signals).map_err(|error| error.to_string())?;
                let uptime = started.elapsed();
                record_daemon_exit(&events, child.id(), &ended, uptime);
                match ended {
                    RunEnd::Stopped { signum, .. } => {
                        record_exit(&events, signum);
                        return Ok(());
                    }
                    RunEnd::Exited(_) => uptime,
                }
            }
            Err(error) => {
                events.record("daemon_start_failed", now_unix_nanos(), |object| {
                    object.string("error", &error.to_string());
                });
                Duration::ZERO
            }
        };
        let pause = restarts.pause_after(uptime);
        match termination_within(&mut signals, pause).map_err(|error| error.to_string())? {
            Some(signum) => {
                record_exit(&events, signum);
                return Ok(());
            }
            None => pending_restart = Some((restarts.attempt, pause)),
        }
    }
}

fn wait(child: &mut Child, signals: &mut UnixStream) -> io::Result<RunEnd> {
    signals.set_read_timeout(None)?;
    loop {
        let signum = next_signal(signals)?;
        if crate::os::is_termination(signum) {
            crate::os::send_signal(child.id(), signum)?;
            return Ok(RunEnd::Stopped { status: child.wait()?, signum });
        }
        // A stopped or continued child raises SIGCHLD too.
        if let Some(status) = child.try_wait()? {
            return Ok(RunEnd::Exited(status));
        }
    }
}

fn next_signal(signals: &mut UnixStream) -> io::Result<u8> {
    let mut signum = [0];
    signals.read_exact(&mut signum)?;
    Ok(signum[0])
}

/// None once the pause is over; a termination signal ends it early.
fn termination_within(signals: &mut UnixStream, pause: Duration) -> io::Result<Option<u8>> {
    let end = Instant::now() + pause;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        signals.set_read_timeout(Some(left))?;
        match next_signal(signals) {
            Ok(signum) if crate::os::is_termination(signum) => return Ok(Some(signum)),
            Ok(_) => {}
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
}

fn record_daemon_exit(events: &EventLog, pid: u32, ended: &RunEnd, uptime: Duration) {
    let status = match ended {
        RunEnd::Exited(status) | RunEnd::Stopped { status, .. } => status,
    };
    events.record("daemon_exit", now_unix_nanos(), |object| {
        object.int("daemon_pid", i64::from(pid));
        if let Some(signal) = status.signal() {
            object.int("signal", i64::from(signal));
        } else {
            let code = status.code().expect("a wait status has a code or a signal");
            object.int("code", i64::from(code));
        }
        object.float("uptime_seconds", uptime.as_secs_f64());
    });
}

fn record_exit(events: &EventLog, signum: u8) {
    events.record("exit", now_unix_nanos(), |object| {
        object.int("signal", i64::from(signum));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_doubles_to_a_minute_and_a_long_run_resets_it() {
        let mut restarts = Restarts::default();
        let short = Duration::from_millis(59_999);
        let pauses: Vec<u64> = (0..9).map(|_| restarts.pause_after(short).as_secs()).collect();
        assert_eq!(pauses, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(restarts.pause_after(LONG_RUN).as_secs(), 1);
        assert_eq!(restarts.pause_after(short).as_secs(), 2);
    }
}
