use std::io;
use std::path::PathBuf;

use super::state::Locked;
use super::{OutputId, Store};
use crate::files;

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
        copied?;
        self.counters.ram_bytes_written += size;
        self.set_in_ram(id, true);
        Ok(self.store.ram_path(id))
    }

    /// Fills a temporary file without holding the mutex and renames it into
    /// place under it.
    fn copy_to_ram(&mut self, id: OutputId, size: i64) -> io::Result<()> {
        let store = self.store;
        let tmp = self.unlocked(|| store.temporary_ram_copy(id, size))?;
        std::fs::rename(tmp, store.ram_path(id))
    }
}

impl Store {
    /// A disk file that does not hold `size` bytes is damaged.
    fn temporary_ram_copy(&self, id: OutputId, size: i64) -> io::Result<PathBuf> {
        let src = self.disk_path(id);
        let (tmp, written) = self.ram.pack(&src)?;
        if written != size {
            files::remove(&tmp);
            return Err(io::Error::other(format!("{} holds {written} bytes, want {size}", src.display())));
        }
        Ok(tmp)
    }
}
