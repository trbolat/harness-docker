use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::state::Entry;
use super::{ActionId, OutputId};
use crate::files;
use crate::json::{self, Object, Value};

/// The file layout of one cache directory: o/ holds the bodies, tmp/ what is
/// still being written, a/ (disk only) the action metadata and w/ (disk only)
/// one append-only membership log per worktree.
pub(super) struct Tier {
    root: PathBuf,
}

/// The content of an action's metadata file.
pub(super) struct Meta {
    pub action: ActionId,
    pub output: OutputId,
    pub size: i64,
    pub put_time: i64,
}

impl Tier {
    pub fn new(root: PathBuf) -> Tier {
        Tier { root }
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn body_dir(&self) -> PathBuf {
        self.root.join("o")
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.root.join("a")
    }

    pub fn meta_path(&self, action: ActionId) -> PathBuf {
        self.meta_dir().join(action.to_string())
    }

    pub fn log_dir(&self) -> PathBuf {
        self.root.join("w")
    }

    pub fn body_path(&self, id: OutputId) -> PathBuf {
        self.body_dir().join(id.to_string())
    }

    pub fn temp_file(&self) -> io::Result<PathBuf> {
        files::create_temp(&self.tmp_dir(), "d-").map(|(_, path)| path)
    }

    /// Copies the file at src to a temporary file of this tier, which the
    /// caller renames into place.
    pub fn pack(&self, src: &Path) -> io::Result<(PathBuf, i64)> {
        let dst = self.temp_file()?;
        match files::transfer(&dst, src) {
            Ok(written) => Ok((dst, written)),
            Err(error) => {
                files::remove(&dst);
                Err(error)
            }
        }
    }

    /// Returns the bytes written.
    pub fn write_meta(&self, action: ActionId, entry: &Entry, size: i64) -> io::Result<i64> {
        let mut record = Object::new();
        record.string("output", &entry.output.to_string());
        record.int("size", size);
        record.int("put_time", entry.put_time);
        let data = record.finish();

        let tmp = self.temp_file()?;
        if let Err(error) = std::fs::write(&tmp, &data) {
            files::remove(&tmp);
            return Err(error);
        }
        std::fs::rename(tmp, self.meta_path(action))?;
        Ok(data.len() as i64)
    }

    pub fn read_meta(&self, path: &Path) -> io::Result<Meta> {
        let record = json::parse(&std::fs::read_to_string(path)?)?;
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        Ok(Meta {
            action: ActionId::from_hex(name).map_err(io::Error::other)?,
            output: OutputId::from_hex(&record.string("output")?).map_err(io::Error::other)?,
            size: record.int("size")?,
            put_time: record.int("put_time")?,
        })
    }

    /// Creates a worktree's log with its root header and the first action.
    /// Returns the path and the bytes written.
    pub fn create_log(&self, root: &str, action: ActionId) -> io::Result<(PathBuf, i64)> {
        let (mut file, path) = files::create_temp(&self.log_dir(), "w-")?;
        let mut data = String::new();
        Value::String(root.to_owned()).write(&mut data);
        data.push('\n');
        data.push_str(&action.to_string());
        data.push('\n');
        if let Err(error) = file.write_all(data.as_bytes()) {
            files::remove(&path);
            return Err(error);
        }
        Ok((path, data.len() as i64))
    }

    /// Appends one action line with one write, ending a partial line left by a
    /// failed append first. Returns the bytes written.
    pub fn append_log(&self, path: &Path, action: ActionId) -> io::Result<i64> {
        let mut file = OpenOptions::new().read(true).append(true).open(path)?;
        let len = file.metadata()?.len();
        let partial_line = if len == 0 {
            false
        } else {
            file.seek(SeekFrom::Start(len - 1))?;
            let mut last = [0u8; 1];
            file.read_exact(&mut last)?;
            last[0] != b'\n'
        };
        let line = if partial_line { format!("\n{action}\n") } else { format!("{action}\n") };
        let bytes = line.as_bytes();
        loop {
            match file.write(bytes) {
                Ok(written) if written == bytes.len() => return Ok(bytes.len() as i64),
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => return Err(io::Error::other(format!("wrote {written} of {} bytes", bytes.len()))),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Reads the root header and the valid action IDs of a log.
    pub fn read_log(&self, path: &Path) -> io::Result<(String, Vec<ActionId>)> {
        let data = std::fs::read(path)?;
        let mut lines = data.split(|&byte| byte == b'\n');
        let header = std::str::from_utf8(lines.next().unwrap_or_default())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let root = match json::parse(header)? {
            Value::String(root) => root,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "header is not a string")),
        };
        let actions = lines
            .filter_map(|line| std::str::from_utf8(line).ok())
            .filter_map(|line| ActionId::from_hex(line.trim()).ok())
            .collect();
        Ok((root, actions))
    }
}
