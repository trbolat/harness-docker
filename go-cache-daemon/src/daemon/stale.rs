//! RAM directories of earlier daemon runs. A go command keeps the paths the
//! old daemon handed it until the command ends, so those directories are
//! removed only once every client that started before this run is gone.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::Daemon;
use crate::older_clients::OlderClients;
use crate::store::run_dir_name;
use crate::timestamp::now_unix_nanos;

pub(super) struct StaleRuns {
    ram_dir: PathBuf,
    older: OlderClients,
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
            older: OlderClients::for_current_process()?,
            pending: Mutex::new(pending),
        })
    }

    pub fn pending_bytes(&self) -> i64 {
        let pending = self.pending.lock().unwrap();
        let mut total = 0;
        for name in pending.iter() {
            let path = self.ram_dir.join(name);
            match measure_entry(&path) {
                Ok(Some(bytes)) => total += bytes,
                Ok(None) => {}
                Err(error) => eprintln!("measure stale RAM entry {}: {error}", path.display()),
            }
        }
        total
    }

    /// Removes every stale entry once no client of an earlier run is alive.
    pub fn remove_finished(&self) -> Vec<Removed> {
        let mut pending = self.pending.lock().unwrap();
        if pending.is_empty() {
            return Vec::new();
        }
        match self.older.any_alive() {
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
}

impl Daemon {
    pub(super) fn remove_stale_runs(&self) {
        self.fallback.remove_finished();
        for removed in self.stale.remove_finished() {
            self.events.record("stale_ram_removed", now_unix_nanos(), |object| {
                object.string("dir", &removed.dir);
                object.int("bytes", removed.bytes);
            });
        }
        self.store.set_stale_ram_bytes(self.stale.pending_bytes());
        self.store.resume_disk_cleanup();
    }
}

fn measure_entry(path: &Path) -> io::Result<Option<i64>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        directory_bytes(path).map(Some)
    } else {
        i64::try_from(metadata.len()).map(Some).map_err(io::Error::other)
    }
}

/// None when the entry is already gone.
fn remove_entry(path: &Path) -> io::Result<Option<i64>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        let bytes = directory_bytes(path)?;
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    } else {
        let bytes = i64::try_from(metadata.len()).map_err(io::Error::other)?;
        match std::fs::remove_file(path) {
            Ok(()) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn directory_bytes(path: &Path) -> io::Result<i64> {
    let mut total = 0;
    for entry in std::fs::read_dir(path)? {
        let child = entry?.path();
        let metadata = std::fs::symlink_metadata(&child)?;
        if metadata.is_dir() {
            total += directory_bytes(&child)?;
        } else {
            total += i64::try_from(metadata.len()).map_err(io::Error::other)?;
        }
    }
    Ok(total)
}
