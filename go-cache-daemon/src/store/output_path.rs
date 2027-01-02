use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use super::OutputId;
use super::state::Locked;
use super::tier::Tier;
use crate::files;

/// Which side of a promotion failed: a disk source that is missing, short or
/// unreadable, or the RAM tier that could not take a copy.
enum PromotionError {
    Source(io::Error),
    Ram(io::Error),
}

impl Locked<'_> {
    /// A path the go command can open: the RAM file or the disk file, which
    /// `promote` copies into RAM first. The output must be pinned. It may
    /// release the mutex.
    pub(super) fn readable_output_path(&mut self, id: OutputId, promote: bool) -> io::Result<PathBuf> {
        let store = self.store;
        while self.output(id).promoting {
            self.wait(&store.promotion_done);
        }
        if self.output(id).in_ram {
            if !self.ram_body_is_whole(id)? {
                return Err(io::Error::other(format!("{} is not a whole body", store.ram_path(id).display())));
            }
            return Ok(store.ram_path(id));
        }
        if !self.disk_body_is_whole(id)? {
            return Err(io::Error::other(format!("{} is not a whole body", store.disk_path(id).display())));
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

    fn ram_body_is_whole(&self, id: OutputId) -> io::Result<bool> {
        let size = self.outputs[&id].size;
        files::has_length(&self.store.ram_path(id), size)
    }

    fn disk_body_is_whole(&self, id: OutputId) -> io::Result<bool> {
        let size = self.outputs[&id].size;
        files::has_length(&self.store.disk_path(id), size)
    }

    fn promote(&mut self, id: OutputId) -> io::Result<PathBuf> {
        let size = self.output(id).size;
        if !self.make_ram_room(size) {
            return Ok(self.store.disk_path(id));
        }
        // Counted against the caps while the copy runs outside the mutex.
        self.ram_reserved += size;
        let copied = self.copy_to_ram(id, size);
        self.ram_reserved -= size;
        match copied {
            Ok(()) => {
                self.counters.ram_bytes_written += size;
                self.set_in_ram(id, true);
                Ok(self.store.ram_path(id))
            }
            // The disk body is whole, so it remains a valid answer.
            Err(PromotionError::Ram(error)) => {
                eprintln!("promote {id} into RAM: {error}");
                Ok(self.store.disk_path(id))
            }
            Err(PromotionError::Source(error)) => Err(error),
        }
    }

    /// Fills a temporary file without holding the mutex and renames it into
    /// place under it.
    fn copy_to_ram(&mut self, id: OutputId, size: i64) -> Result<(), PromotionError> {
        let store = self.store;
        let tmp = self.unlocked(|| copy_disk_body(&store.disk_path(id), &store.ram, size))?;
        if let Err(error) = std::fs::rename(&tmp, store.ram_path(id)) {
            files::remove(&tmp);
            return Err(PromotionError::Ram(error));
        }
        Ok(())
    }
}

/// Copies a disk body into a temporary file of the RAM tier, saying which side
/// failed so a damaged source is told from a full or unwritable RAM directory.
fn copy_disk_body(src: &Path, ram: &Tier, size: i64) -> Result<PathBuf, PromotionError> {
    let mut input = File::open(src).map_err(PromotionError::Source)?;
    let (mut output, tmp) = files::create_temp(&ram.tmp_dir(), "d-").map_err(PromotionError::Ram)?;
    let mut buffer = [0u8; 64 << 10];
    let mut written = 0i64;
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                files::remove(&tmp);
                return Err(PromotionError::Source(error));
            }
        };
        if let Err(error) = output.write_all(&buffer[..read]) {
            files::remove(&tmp);
            return Err(PromotionError::Ram(error));
        }
        written += read as i64;
    }
    if written != size {
        files::remove(&tmp);
        return Err(PromotionError::Source(io::Error::other(format!(
            "{} holds {written} bytes, want {size}",
            src.display()
        ))));
    }
    Ok(tmp)
}
