use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::fallback::FallbackNotice;
use crate::files;
use crate::wire::Op;

/// The body of one put: in the daemon's RAM directory, or in the fallback
/// directory when there is no daemon or its tmpfs is full. Dropping it removes
/// the file if nothing moved it away.
pub(super) struct Spool {
    fallback_dir: PathBuf,
    /// The handle stays open, so the body is still readable after the daemon
    /// has moved or removed it; None for an empty body.
    file: Option<(File, PathBuf)>,
    /// None when the body belongs to the fallback directory.
    tmp_dir: Option<PathBuf>,
    written_bytes: u64,
    failure: Option<io::Error>,
    fallback_notice: Arc<FallbackNotice>,
}

impl Spool {
    pub fn new(fallback_dir: PathBuf, tmp_dir: Option<PathBuf>, fallback_notice: Arc<FallbackNotice>) -> Spool {
        Spool { fallback_dir, file: None, tmp_dir, written_bytes: 0, failure: None, fallback_notice }
    }

    pub fn error(&self) -> Option<String> {
        self.failure.as_ref().map(io::Error::to_string)
    }

    pub fn in_fallback(&self) -> bool {
        self.tmp_dir.is_none()
    }

    /// Empty for an empty body.
    pub fn path_text(&self) -> Result<String, String> {
        match &self.file {
            None => Ok(String::new()),
            Some((_, path)) => files::path_text(path),
        }
    }

    /// Places the body under its output ID and a name unique to this client
    /// process, so the daemon's cleanup cannot delete a name this process is
    /// publishing.
    pub fn publish(mut self, output_name: &str) -> Result<String, String> {
        static PROCESS_TAG: OnceLock<String> = OnceLock::new();
        let tag = PROCESS_TAG.get_or_init(|| format!("{}-{}", std::process::id(), crate::timestamp::now_unix_nanos()));
        let path = self.fallback_dir.join(format!("{tag}-{output_name}"));
        self.place(&path).map_err(|e| format!("fallback directory: {e}"))?;
        files::path_text(&path)
    }

    fn place(&mut self, path: &Path) -> io::Result<()> {
        if self.file.is_none() {
            std::fs::create_dir_all(&self.fallback_dir)?;
            return std::fs::write(path, []);
        }
        if !self.in_fallback() {
            self.move_to_fallback()?;
        }
        match &self.file {
            Some((_, from)) => std::fs::rename(from, path),
            None => Ok(()),
        }
    }

    fn create(&mut self) -> io::Result<()> {
        if let Some(tmp_dir) = &self.tmp_dir {
            match files::create_temp(tmp_dir, &format!("{}-", std::process::id())) {
                Ok(file) => {
                    self.file = Some(file);
                    return Ok(());
                }
                Err(error) => {
                    self.fallback_notice.warn_and_record_ram_dir_write_failed(&Op::Put, &error);
                    self.tmp_dir = None;
                }
            }
        }
        self.file = Some(self.create_fallback()?);
        Ok(())
    }

    fn create_fallback(&self) -> io::Result<(File, PathBuf)> {
        std::fs::create_dir_all(&self.fallback_dir)?;
        files::create_temp(&self.fallback_dir, "tmp-")
    }

    fn move_to_fallback(&mut self) -> io::Result<()> {
        let (mut copied, path) = self.create_fallback()?;
        // The daemon may have moved the file, so it is read through the open
        // handle.
        if let Some((file, _)) = &mut self.file {
            let copy = file.rewind().and_then(|()| io::copy(&mut file.take(self.written_bytes), &mut copied));
            if let Err(error) = copy {
                files::remove(&path);
                return Err(error);
            }
        }
        self.discard();
        self.file = Some((copied, path));
        self.tmp_dir = None;
        Ok(())
    }

    fn append(&mut self, mut data: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            self.create()?;
        }
        while !data.is_empty() {
            let Some((file, _)) = &mut self.file else { return Ok(()) };
            match file.write(data) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.written_bytes += n as u64;
                    data = &data[n..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if !self.in_fallback() => {
                    self.fallback_notice.warn_and_record_ram_dir_write_failed(&Op::Put, &error);
                    self.move_to_fallback()?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn discard(&mut self) {
        if let Some((_, path)) = self.file.take() {
            files::remove(&path);
        }
    }
}

/// Writing never fails: the rest of the body must be read off the go command's
/// stream either way, so the first error is kept for the response.
impl Write for Spool {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.failure.is_none() {
            self.failure = self.append(data).err();
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        self.discard();
    }
}
