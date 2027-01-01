use std::io;
use std::path::Path;

use super::lines::{EventLine, StatsLine};
use crate::json::Error;

/// Everything one container's log directory holds, in no particular order.
#[derive(Default)]
pub struct ContainerLog {
    pub stats: Vec<StatsLine>,
    pub events: Vec<EventLine>,
    pub malformed: i64,
}

impl ContainerLog {
    pub fn read(dir: &Path) -> io::Result<ContainerLog> {
        let mut log = ContainerLog::default();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "stats.jsonl" {
                let content = read_file(&entry.path())?;
                log.malformed += parse_lines(&content, StatsLine::parse, &mut log.stats);
            } else if name.starts_with("events") && name.ends_with(".jsonl") {
                let content = read_file(&entry.path())?;
                log.malformed += parse_lines(&content, EventLine::parse, &mut log.events);
            }
        }
        Ok(log)
    }
}

fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    std::fs::read(path).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

/// Returns how many lines are malformed.
fn parse_lines<T>(content: &[u8], parse: fn(&[u8]) -> Result<T, Error>, parsed: &mut Vec<T>) -> i64 {
    let mut malformed = 0;
    for line in content.split_inclusive(|&byte| byte == b'\n') {
        match parse(line) {
            Ok(line) => parsed.push(line),
            Err(_) => malformed += 1,
        }
    }
    malformed
}
