//! Fallback bodies clients wrote when no daemon answered. A running go command
//! may still read them, so they stay until the clients that could have written
//! them have ended.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::older_clients::OlderClients;

pub(super) struct FallbackFiles {
    dir: PathBuf,
    run_started: i64,
    older: OlderClients,
}

impl FallbackFiles {
    pub fn new(dir: PathBuf, run_started: i64) -> io::Result<FallbackFiles> {
        Ok(FallbackFiles { dir, run_started, older: OlderClients::for_current_process()? })
    }

    /// Removes the fallback files no client can still read. Files that predate
    /// this daemon run need no client older than the run; files written during
    /// it need no client at all, since any live one may hold their paths.
    pub fn remove_finished(&self) {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => return eprintln!("read fallback directory {}: {error}", self.dir.display()),
        };
        let mut old = Vec::new();
        let mut current = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    eprintln!("read fallback directory {}: {error}", self.dir.display());
                    continue;
                }
            };
            let path = entry.path();
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    eprintln!("fallback file {}: {error}", path.display());
                    continue;
                }
            };
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| i64::try_from(since.as_nanos()).unwrap_or(i64::MAX));
            let entry = (path, metadata.is_dir());
            if modified < self.run_started {
                old.push(entry);
            } else {
                current.push(entry);
            }
        }
        let older_alive = !old.is_empty() && self.alive(OlderClients::any_alive);
        let any_alive = if older_alive {
            true
        } else if current.is_empty() {
            false
        } else {
            self.alive(OlderClients::any_client_alive)
        };
        if !older_alive {
            for (path, is_dir) in old {
                remove(&path, is_dir);
            }
        }
        if !any_alive {
            for (path, is_dir) in current {
                remove(&path, is_dir);
            }
        }
    }

    fn alive(&self, check: fn(&OlderClients) -> io::Result<bool>) -> bool {
        match check(&self.older) {
            Ok(alive) => alive,
            Err(error) => {
                eprintln!("fallback files kept: scan processes: {error}");
                true
            }
        }
    }
}

fn remove(path: &Path, is_dir: bool) {
    let removed = if is_dir { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    if let Err(error) = removed
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("remove fallback file {}: {error}", path.display());
    }
}
