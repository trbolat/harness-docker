//! Reads the log directory of every container and sums a window into one block
//! per container.

mod container;
mod lines;
mod summary;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::timestamp::rfc3339_nano;
use container::ContainerLog;
use summary::Summary;

pub struct Window {
    pub since: i64,
    pub until: i64,
}

impl Window {
    pub fn validate(&self) -> Result<(), String> {
        if self.since >= self.until {
            return Err("--since is not before --until".into());
        }
        Ok(())
    }

    fn contains(&self, unix_nanos: i64) -> bool {
        (self.since..self.until).contains(&unix_nanos)
    }
}

pub fn report(log_dir: &Path, window: &Window) -> Result<String, String> {
    let containers = container_dirs(log_dir).map_err(|e| format!("read {}: {e}", log_dir.display()))?;
    if containers.is_empty() {
        return Err(format!("no container directory in {}", log_dir.display()));
    }
    let mut text = format!("{} to {}\n", rfc3339_nano(window.since), rfc3339_nano(window.until));
    for dir in containers {
        let log = ContainerLog::read(&dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        // Writing to a String cannot fail.
        let _ = write!(text, "\n{name}\n{}", Summary::of(&log, window));
    }
    Ok(text)
}

fn container_dirs(log_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(log_dir)? {
        let path = entry?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}
