//! The log directory: one directory per container hostname holding a stats file
//! and the event files of every writer.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::json::Object;

/// `<log-dir>/<hostname>`.
pub struct LogDir(PathBuf);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Daemon,
    Client,
    Supervisor,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Daemon => "daemon",
            Source::Client => "client",
            Source::Supervisor => "supervisor",
        }
    }
}

/// A file every line is appended to with one write, so processes sharing it do
/// not interleave the middle of a line.
pub struct LineFile(File);

impl LineFile {
    fn open(path: &Path) -> io::Result<LineFile> {
        let file = OpenOptions::new().append(true).create(true).open(path)?;
        Ok(LineFile(file))
    }

    pub fn append(&self, line: &str) -> io::Result<()> {
        let bytes = line.as_bytes();
        let mut written = 0;
        while written < bytes.len() {
            match (&self.0).write(&bytes[written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    written += count;
                    if written < bytes.len() {
                        return Err(io::Error::other(format!("wrote {written} of {} bytes", bytes.len())));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted && written == 0 => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

pub struct EventLog {
    file: LineFile,
    source: Source,
}

impl EventLog {
    pub fn record(&self, event: &str, unix_nanos: i64, fields: impl FnOnce(&mut Object)) {
        let mut object = Object::new();
        object.int("t", unix_nanos);
        object.string("src", self.source.name());
        object.int("pid", i64::from(std::process::id()));
        object.string("event", event);
        fields(&mut object);
        let line = object.line();
        if let Err(error) = self.file.append(&line) {
            eprintln!("log {event}: {error}");
        }
    }
}

impl LogDir {
    pub fn open(log_dir: &Path) -> io::Result<LogDir> {
        let dir = log_dir.join(crate::os::hostname()?);
        std::fs::create_dir_all(&dir)?;
        Ok(LogDir(dir))
    }

    pub fn stats(&self) -> io::Result<LineFile> {
        LineFile::open(&self.0.join("stats.jsonl"))
    }

    /// The one place that names the events file; readers merge `events*.jsonl`.
    pub fn events(&self, source: Source) -> io::Result<EventLog> {
        let file = LineFile::open(&self.0.join("events.jsonl"))?;
        Ok(EventLog { file, source })
    }
}
