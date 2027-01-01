//! The few file operations the cache tiers and the client share.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A new file `<dir>/<prefix><number>`, readable and writable by the owner.
pub fn create_temp(dir: &Path, prefix: &str) -> io::Result<(File, PathBuf)> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    loop {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let unique = (crate::timestamp::now_unix_nanos() as u64).wrapping_add(sequence << 40);
        let path = dir.join(format!("{prefix}{unique}"));
        match OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

pub fn path_text(path: &Path) -> Result<String, String> {
    path.to_str().map(str::to_owned).ok_or_else(|| format!("{path:?} is not UTF-8"))
}

/// Deletes a cache file. A failure only leaves garbage behind, so it is
/// reported and the work goes on.
pub fn remove(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("remove {}: {error}", path.display());
    }
}

/// Whether a stored body is still the whole body: the file exists and is
/// exactly `size` bytes long.
pub fn has_length(path: &Path, size: i64) -> io::Result<bool> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(i64::try_from(metadata.len()).ok() == Some(size)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Copies src into dst and returns the size of dst.
pub fn transfer(dst: &Path, src: &Path) -> io::Result<i64> {
    let mut input = File::open(src)?;
    let mut output = File::create(dst)?;
    io::copy(&mut input, &mut output)?;
    i64::try_from(output.metadata()?.len()).map_err(io::Error::other)
}
