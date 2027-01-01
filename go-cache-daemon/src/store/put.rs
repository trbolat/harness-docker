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
        let path = self.plain_file(id, false)?;
        if self.output(id).on_disk && self.is_indexed(action, serial) {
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
        if self.outputs.contains_key(&id) {
            self.counters.dedup_puts += 1;
            return Ok(());
        }
        if !self.make_ram_room(size) {
            return self.spill(id, size, tmp_path);
        }
        // Making room may release the mutex, and another connection may have
        // put the same body since.
        if self.outputs.contains_key(&id) {
            self.counters.dedup_puts += 1;
            return Ok(());
        }
        std::fs::rename(tmp_path, self.store.ram_path(id))?;
        self.outputs.insert(id, Output { size, ..Output::default() });
        self.set_in_ram(id, true);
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
        self.entries.entry(action).or_insert_with(|| Entry {
            serial,
            output: id,
            put_time: 0,
            hits: 0,
            worktrees: Default::default(),
            demoted: false,
            recorded: false,
        });
        let entry = self.entries.get_mut(&action).expect("the entry was just inserted");
        entry.put_time = now_unix_nanos();
        entry.demoted = false;
        self.join_worktree(action, &lease.worktree);
        let serial = self.entries[&action].serial;
        self.output(id).entries.insert(action);
        self.dropped_by_hint.remove(&action);
        serial
    }
}
