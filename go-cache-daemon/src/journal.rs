//! Appends JSON lines to a log file.

use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::Mutex;

/// The path that asks for no file.
const DISCARDED: &str = "none";

/// Safe for concurrent use. A line it cannot write is logged once and returned
/// by close, so an incomplete file is never taken for a complete one.
pub struct Journal {
    state: Mutex<State>,
}

struct State {
    /// None once closed.
    lines: Option<BufWriter<Box<dyn Write + Send>>>,
    failure: Option<String>,
}

impl Journal {
    pub fn open(path: &str) -> io::Result<Journal> {
        let file: Box<dyn Write + Send> = if path == DISCARDED {
            Box::new(io::sink())
        } else {
            if let Some(dir) = Path::new(path).parent().filter(|dir| !dir.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            Box::new(OpenOptions::new().append(true).create(true).open(path)?)
        };
        let lines = Some(BufWriter::with_capacity(64 << 10, file));
        Ok(Journal { state: Mutex::new(State { lines, failure: None }) })
    }

    /// `line` gets the time of the append, so the lines of a file are in the
    /// order of their times. A record that arrives after close is dropped.
    pub fn append(&self, line: impl FnOnce(i64) -> String) {
        let mut state = self.state.lock().unwrap();
        let Some(lines) = state.lines.as_mut() else { return };
        let written = lines.write_all(line(crate::timestamp::now_unix_nanos()).as_bytes());
        state.remember_failure(written);
    }

    pub fn flush(&self) {
        let mut state = self.state.lock().unwrap();
        let flushed = state.lines.as_mut().map_or(Ok(()), |lines| lines.flush());
        state.remember_failure(flushed);
    }

    pub fn close(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let flushed = state.lines.take().map_or(Ok(()), |mut lines| lines.flush());
        state.remember_failure(flushed);
        state.failure.clone().map_or(Ok(()), Err)
    }
}

impl State {
    fn remember_failure(&mut self, result: io::Result<()>) {
        let Err(error) = result else { return };
        if self.failure.is_none() {
            let failure = format!("journal: {error}");
            eprintln!("{failure}");
            self.failure = Some(failure);
        }
    }
}
