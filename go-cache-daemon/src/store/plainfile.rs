use std::io;
use std::path::{Path, PathBuf};

use super::state::Locked;
use super::{OutputId, path_text};
use crate::files;

impl Locked<'_> {
    /// A path the go command can open: the RAM file or the disk file, which
    /// `promote` copies into RAM first. The output must be pinned. It may
    /// release the mutex.
    pub(super) fn plain_file(&mut self, id: OutputId, promote: bool) -> io::Result<PathBuf> {
        let store = self.store;
        while self.output(id).promoting {
            self.wait(&store.promotion_done);
        }
        if self.output(id).in_ram {
            return Ok(store.ram_path(id));
        }
        if !promote {
            return Ok(store.disk_path(id));
        }
        self.output(id).promoting = true;
        let path = self.promote(id);
        self.output(id).promoting = false;
        store.promotion_done.notify_all();
        self.requeue(id);
        path
    }

    fn promote(&mut self, id: OutputId) -> io::Result<PathBuf> {
        let size = self.output(id).size;
        if !self.reserve_ram(size) {
            return Ok(self.store.disk_path(id));
        }
        let copied = self.copy_to_ram(id, size);
        self.ram_reserved -= size;
        copied?;
        self.counters.ram_bytes_written += size;
        self.set_in_ram(id, true);
        Ok(self.store.ram_path(id))
    }

    /// Fills a temporary file without holding the mutex and renames it into
    /// place under it.
    fn copy_to_ram(&mut self, id: OutputId, size: i64) -> io::Result<()> {
        let store = self.store;
        let tmp = self.unlocked(|| {
            let tmp = store.ram.temp_file()?;
            copy_whole(&tmp, &store.disk_path(id), size)?;
            Ok::<_, io::Error>(tmp)
        })?;
        std::fs::rename(tmp, store.ram_path(id))
    }
}

/// Copies a body of a known size; a file holding another one is damaged.
fn copy_whole(dst: &Path, src: &Path, size: i64) -> io::Result<()> {
    let copied = files::transfer(dst, src).and_then(|written| {
        if written == size {
            return Ok(());
        }
        Err(io::Error::other(format!("{} holds {written} bytes, want {size}", path_text(src)?)))
    });
    if copied.is_err() {
        files::remove(dst);
    }
    copied
}
