use std::io;
use std::path::Path;

use super::state::{Entry, Locked, Output};
use super::{ActionId, Lease, OutputId, Store};
use crate::files;
use crate::timestamp::now_unix_nanos;

impl Store {
    /// Stores the body at `tmp_path`, a file in ram_tmp_dir that put consumes.
    /// None is an empty body. Returns what the go command may read until the
    /// lease is released.
    pub fn put(
        &self,
        lease: &Lease,
        action: ActionId,
        id: OutputId,
        size: i64,
        tmp_path: Option<&Path>,
    ) -> io::Result<String> {
        let tmp_path = match tmp_path {
            Some(path) => path.to_path_buf(),
            None => self.ram.temp_file()?,
        };
        let stored = self.lock().put(lease, action, id, size, &tmp_path);
        files::remove(&tmp_path);
        stored
    }
}

impl Locked<'_> {
    fn put(&mut self, lease: &Lease, action: ActionId, id: OutputId, size: i64, tmp_path: &Path) -> io::Result<String> {
        self.counters.puts += 1;
        self.counters.put_bytes += size;
        self.counters.ram_bytes_written += size;

        self.store_body(id, size, tmp_path)?;
        let serial = self.attach(lease, action, id);
        self.pin(lease, id);
        self.touch(id);
        let path = self.readable_output_path(id, false)?;
        let on_disk = self.output(id).on_disk;
        if on_disk && self.is_indexed(action, serial) && self.admits(action) {
            self.write_meta(action);
        }
        self.admit_empty(action, serial);
        self.requeue(id);
        self.trim_disk();
        files::path_text(&path).map_err(io::Error::other)
    }

    /// Makes the store hold the body, in RAM or, when pinned files leave no
    /// room, on disk. The caller pins it before the mutex is released again.
    fn store_body(&mut self, id: OutputId, size: i64, tmp_path: &Path) -> io::Result<()> {
        if self.dedup_existing(id, tmp_path)? {
            return Ok(());
        }
        if !self.make_ram_room(size) {
            return self.spill(id, size, tmp_path);
        }
        // Making room may release the mutex, and another connection may have
        // put the same body since.
        if self.dedup_existing(id, tmp_path)? {
            return Ok(());
        }
        std::fs::rename(tmp_path, self.store.ram_path(id))?;
        self.outputs.insert(id, Output { size, ..Output::default() });
        self.set_in_ram(id, true);
        Ok(())
    }

    /// True when the body is already indexed and whole; a stored copy that is
    /// missing or short is replaced from `tmp_path` first.
    fn dedup_existing(&mut self, id: OutputId, tmp_path: &Path) -> io::Result<bool> {
        let Some(expected) = self.outputs.get(&id).map(|output| output.size) else { return Ok(false) };
        if self.body_is_whole(id, expected)? {
            self.counters.dedup_puts += 1;
            return Ok(true);
        }
        self.repair_body(id, expected, tmp_path)?;
        if !self.outputs.contains_key(&id) {
            return Ok(false);
        }
        self.counters.dedup_puts += 1;
        Ok(true)
    }

    fn body_is_whole(&self, id: OutputId, size: i64) -> io::Result<bool> {
        let output = &self.outputs[&id];
        if output.on_disk && !files::has_length(&self.store.disk_path(id), size)? {
            return Ok(false);
        }
        if output.in_ram && !files::has_length(&self.store.ram_path(id), size)? {
            return Ok(false);
        }
        Ok(true)
    }

    fn repair_body(&mut self, id: OutputId, size: i64, tmp_path: &Path) -> io::Result<()> {
        let (in_ram, on_disk) = {
            let output = self.output(id);
            (output.in_ram, output.on_disk)
        };
        if on_disk && !files::has_length(&self.store.disk_path(id), size)? {
            let store = self.store;
            let (packed, written) = self.unlocked(|| store.disk.pack(tmp_path))?;
            if !self.outputs.contains_key(&id) {
                files::remove(&packed);
                return Ok(());
            }
            self.count_disk_write(written);
            if let Err(error) = std::fs::rename(&packed, store.disk_path(id)) {
                files::remove(&packed);
                return Err(error);
            }
            self.set_on_disk(id, Some(written));
        }
        if in_ram
            && self.outputs.get(&id).is_some_and(|output| output.in_ram)
            && !files::has_length(&self.store.ram_path(id), size)?
        {
            std::fs::rename(tmp_path, self.store.ram_path(id))?;
        }
        Ok(())
    }

    fn spill(&mut self, id: OutputId, size: i64, tmp_path: &Path) -> io::Result<()> {
        let store = self.store;
        let (spilled, written) = self.unlocked(|| store.disk.pack(tmp_path))?;
        self.count_disk_write(written);
        self.count_spill(written);
        if self.outputs.contains_key(&id) {
            files::remove(&spilled);
            self.counters.dedup_puts += 1;
            return Ok(());
        }
        std::fs::rename(&spilled, store.disk_path(id))?;
        self.outputs.insert(id, Output { size, ..Output::default() });
        self.set_on_disk(id, Some(written));
        Ok(())
    }

    /// Points the action at the output and returns the entry's serial.
    fn attach(&mut self, lease: &Lease, action: ActionId, id: OutputId) -> u64 {
        if self.entries.get(&action).is_some_and(|entry| entry.output != id) {
            self.detach(action);
        }
        self.serials += 1;
        let serial = self.serials;
        let entry = self.entries.entry(action).or_insert_with(|| Entry {
            serial,
            output: id,
            put_time: 0,
            hits: 0,
            worktrees: Default::default(),
            demoted: false,
            recorded: false,
        });
        entry.put_time = now_unix_nanos();
        entry.demoted = false;
        let serial = entry.serial;
        self.join_worktree(action, &lease.worktree);
        self.output(id).entries.insert(action);
        self.dropped_by_hint.remove(&action);
        serial
    }
}
