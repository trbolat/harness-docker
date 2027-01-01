//! RAM directories of earlier daemon runs. A go command keeps the paths the
//! old daemon handed it until the command ends, so those directories are
//! removed only once every client that started before this run is gone.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::Daemon;
use crate::store::run_dir_name;
use crate::timestamp::now_unix_nanos;

pub(super) struct StaleRuns {
    ram_dir: PathBuf,
    /// The start time of this daemon process, in clock ticks since boot, from
    /// `/proc/self/stat`.
    started: u64,
    exe: PathBuf,
    pending: Mutex<Vec<String>>,
}

pub(super) struct Removed {
    pub dir: String,
    pub bytes: i64,
}

impl StaleRuns {
    /// Lists every entry under `ram_dir` that is not this run's directory.
    pub fn discover(ram_dir: &Path, run_started: i64) -> io::Result<StaleRuns> {
        let own = run_dir_name(run_started);
        let mut pending = Vec::new();
        for entry in std::fs::read_dir(ram_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|&name| name != own) else { continue };
            pending.push(name.to_owned());
        }
        Ok(StaleRuns {
            ram_dir: ram_dir.to_path_buf(),
            started: process_start_ticks("self")?,
            exe: std::fs::read_link("/proc/self/exe")?,
            pending: Mutex::new(pending),
        })
    }

    /// Removes every stale entry once no client of an earlier run is alive.
    pub fn remove_finished(&self) -> Vec<Removed> {
        let mut pending = self.pending.lock().unwrap();
        if pending.is_empty() {
            return Vec::new();
        }
        match self.an_older_client_is_alive() {
            Ok(true) => return Vec::new(),
            Ok(false) => {}
            Err(error) => {
                eprintln!("stale RAM directories kept: scan processes: {error}");
                return Vec::new();
            }
        }
        let mut removed = Vec::new();
        let mut kept = Vec::new();
        for name in pending.drain(..) {
            let path = self.ram_dir.join(&name);
            match remove_entry(&path) {
                Ok(Some(bytes)) => removed.push(Removed { dir: name, bytes }),
                Ok(None) => {}
                Err(error) => {
                    eprintln!("remove stale RAM directory {}: {error}", path.display());
                    kept.push(name);
                }
            }
        }
        *pending = kept;
        removed
    }

    fn an_older_client_is_alive(&self) -> io::Result<bool> {
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            match is_older_client(pid, &self.exe, self.started) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                // The process ended while it was being read, or it belongs to
                // another user and cannot be this daemon's client.
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {}
                Err(error) => eprintln!("read process {pid}: {error}"),
            }
        }
        Ok(false)
    }
}

impl Daemon {
    pub(super) fn remove_stale_runs(&self) {
        for removed in self.stale.remove_finished() {
            self.events.record("stale_ram_removed", now_unix_nanos(), |object| {
                object.string("dir", &removed.dir);
                object.int("bytes", removed.bytes);
            });
        }
    }
}

fn is_older_client(pid: u32, own_exe: &Path, daemon_started: u64) -> io::Result<bool> {
    if std::fs::read_link(format!("/proc/{pid}/exe"))? != own_exe {
        return Ok(false);
    }
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))?;
    let mut args = cmdline.split(|&byte| byte == 0);
    args.next();
    if args.next() != Some(b"client".as_slice()) {
        return Ok(false);
    }
    Ok(process_start_ticks(pid)? < daemon_started)
}

fn process_start_ticks(pid: impl std::fmt::Display) -> io::Result<u64> {
    parse_start_ticks(&std::fs::read_to_string(format!("/proc/{pid}/stat"))?)
}

/// The 22nd field of a process's stat line, counted after the parenthesized
/// command name, which may itself contain spaces and parentheses.
fn parse_start_ticks(stat: &str) -> io::Result<u64> {
    let (_, rest) = stat.rsplit_once(')').ok_or_else(|| io::Error::other("no command name in stat"))?;
    let field = rest.split_whitespace().nth(19).ok_or_else(|| io::Error::other("no start time in stat"))?;
    field.parse::<u64>().map_err(|error| io::Error::other(format!("start time {field:?}: {error}")))
}

/// None when the entry is already gone.
fn remove_entry(path: &Path) -> io::Result<Option<i64>> {
    let bytes = match entry_bytes(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn entry_bytes(path: &Path) -> io::Result<i64> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return i64::try_from(metadata.len()).map_err(io::Error::other);
    }
    let mut total = 0;
    for entry in std::fs::read_dir(path)? {
        total += entry_bytes(&entry?.path())?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_time_is_field_22_after_the_command_name() {
        let stat = "1234 (a) b) R 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654321 20";
        assert_eq!(parse_start_ticks(stat).unwrap(), 987_654_321);
        assert!(parse_start_ticks("1234 no-command").is_err());
        assert!(parse_start_ticks("1234 (comm) R 1 2").is_err());
    }
}
