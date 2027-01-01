use std::collections::HashSet;
use std::io;

use super::Store;
use super::state::{Entry, Locked, Output};
use super::tier::Meta;
use crate::files;

impl Store {
    /// Runs the disk cleanup a restart held back while a client of an earlier
    /// run was alive.
    pub fn resume_disk_cleanup(&self) {
        self.lock().resume_disk_cleanup();
    }
}

impl Locked<'_> {
    /// Rebuilds the disk index from the action metadata and worktree logs.
    /// Hits and demotions are not persisted and start empty; recency follows
    /// the put time.
    pub(super) fn restore(&mut self) -> io::Result<()> {
        for meta in self.read_metas()? {
            self.restore_entry(meta)?;
        }
        self.restore_worktrees()?;
        if self.hold_for_older_clients() {
            return Ok(());
        }
        self.remove_unreferenced_bodies()?;
        self.trim_disk();
        Ok(())
    }

    /// Sets the hold and reports whether a client of an earlier run keeps the
    /// disk tier from being trimmed or losing orphan bodies.
    fn hold_for_older_clients(&mut self) -> bool {
        match self.store.older_clients.any_alive() {
            Ok(true) => {
                self.disk_cleanup_held = true;
                true
            }
            Ok(false) => false,
            Err(error) => {
                eprintln!("disk tier cleanup held: scan processes: {error}");
                self.disk_cleanup_held = true;
                true
            }
        }
    }

    /// The readable metadata, oldest put first; the rest is deleted.
    fn read_metas(&self) -> io::Result<Vec<Meta>> {
        let disk = &self.store.disk;
        let mut names =
            std::fs::read_dir(disk.meta_dir())?.map(|file| file.map(|f| f.path())).collect::<io::Result<Vec<_>>>()?;
        names.sort();
        let mut metas = Vec::new();
        for path in names {
            match disk.read_meta(&path) {
                Ok(meta) => metas.push(meta),
                Err(error) => {
                    eprintln!("metadata {} is unreadable and removed: {error}", path.display());
                    files::remove(&path);
                }
            }
        }
        metas.sort_by_key(|meta| meta.put_time);
        Ok(metas)
    }

    fn restore_entry(&mut self, meta: Meta) -> io::Result<()> {
        let id = meta.output;
        if !self.outputs.contains_key(&id) {
            let Some(disk_size) = self.find_body(&meta)? else {
                files::remove(&self.store.meta_path(meta.action));
                return Ok(());
            };
            self.outputs.insert(id, Output { size: meta.size, ..Output::default() });
            self.set_on_disk(id, Some(disk_size));
        }
        self.serials += 1;
        let entry = Entry {
            serial: self.serials,
            output: id,
            put_time: meta.put_time,
            hits: 0,
            worktrees: Default::default(),
            demoted: false,
            recorded: true,
        };
        self.entries.insert(meta.action, entry);
        self.output(id).entries.insert(meta.action);
        self.touch(id);
        self.requeue(id);
        Ok(())
    }

    fn restore_worktrees(&mut self) -> io::Result<()> {
        let disk = &self.store.disk;
        let paths =
            std::fs::read_dir(disk.log_dir())?.map(|file| file.map(|f| f.path())).collect::<io::Result<Vec<_>>>()?;
        for path in paths {
            let (root, actions) = match disk.read_log(&path) {
                Ok(log) => log,
                Err(error) => {
                    eprintln!("worktree log {} is unreadable and removed: {error}", path.display());
                    files::remove(&path);
                    continue;
                }
            };
            let mut named_restored = false;
            for action in actions {
                if let Some(entry) = self.entries.get_mut(&action) {
                    entry.worktrees.insert(root.clone());
                    named_restored = true;
                }
            }
            if named_restored {
                self.worktree_logs.insert(root, path);
            } else {
                files::remove(&path);
            }
        }
        Ok(())
    }

    /// Runs the disk cleanup a restart held back, once no client of an earlier
    /// run is alive.
    pub(super) fn resume_disk_cleanup(&mut self) {
        if !self.disk_cleanup_held {
            return;
        }
        match self.store.older_clients.any_alive() {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                eprintln!("disk tier cleanup held: scan processes: {error}");
                return;
            }
        }
        self.disk_cleanup_held = false;
        if let Err(error) = self.remove_unreferenced_bodies() {
            eprintln!("remove unreferenced disk bodies: {error}");
        }
        self.trim_disk();
    }

    /// The size of the body's file, None when it is missing or damaged.
    fn find_body(&self, meta: &Meta) -> io::Result<Option<i64>> {
        let path = self.store.disk_path(meta.output);
        if files::has_length(&path, meta.size)? { Ok(Some(meta.size)) } else { Ok(None) }
    }

    fn remove_unreferenced_bodies(&self) -> io::Result<()> {
        let referenced: HashSet<_> = self.outputs.keys().map(|&id| self.store.disk_path(id)).collect();
        for file in std::fs::read_dir(self.store.disk.body_dir())? {
            let path = file?.path();
            if !referenced.contains(&path) {
                files::remove(&path);
            }
        }
        Ok(())
    }
}
