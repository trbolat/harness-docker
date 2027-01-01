use std::io;
use std::path::{Path, PathBuf};

use super::state::Entry;
use super::{ActionId, OutputId};
use crate::files;
use crate::json::{self, Object, Value};

/// The file layout of one cache directory: o/ holds the bodies, tmp/ what is
/// still being written, and a/ (disk only) the action metadata.
pub(super) struct Tier {
    root: PathBuf,
}

/// The content of an action's metadata file.
pub(super) struct Meta {
    pub action: ActionId,
    pub output: OutputId,
    pub size: i64,
    pub put_time: i64,
    pub worktrees: Vec<String>,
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
        let mut worktrees = String::new();
        Value::Array(entry.worktrees.iter().cloned().map(Value::String).collect()).write(&mut worktrees);
        let mut record = Object::new();
        record.string("output", &entry.output.to_string());
        record.int("size", size);
        record.int("put_time", entry.put_time);
        record.raw("worktrees", &worktrees);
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
        let worktrees = match record.field("worktrees") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Value::String(worktree) => Ok(worktree.clone()),
                    _ => Err(io::Error::other("worktrees: want strings")),
                })
                .collect::<io::Result<_>>()?,
            Some(_) => return Err(io::Error::other("worktrees: want an array")),
        };
        Ok(Meta {
            action: ActionId::from_hex(name).map_err(io::Error::other)?,
            output: OutputId::from_hex(&record.string("output")?).map_err(io::Error::other)?,
            size: record.int("size")?,
            put_time: record.int("put_time")?,
            worktrees,
        })
    }
}
