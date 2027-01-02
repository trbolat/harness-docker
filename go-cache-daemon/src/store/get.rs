use std::io;
use std::path::Path;

use super::state::Locked;
use super::worktrees::RootId;
use super::{ActionId, Lease, OutputId, Store};
use crate::files;

pub struct Hit {
    pub output: OutputId,
    pub size: i64,
    pub put_time: i64,
    pub path: String,
}

impl Store {
    /// None on a miss. A hit stays readable until the lease is released.
    pub fn get(&self, lease: &Lease, action: ActionId) -> io::Result<Option<Hit>> {
        self.lock().get(lease, action)
    }
}

impl Locked<'_> {
    fn get(&mut self, lease: &Lease, action: ActionId) -> io::Result<Option<Hit>> {
        self.counters.gets += 1;
        let Some(entry) = self.entries.get_mut(&action) else {
            self.counters.misses += 1;
            return Ok(None);
        };
        let (id, serial, put_time) = (entry.output, entry.serial, entry.put_time);
        self.join_worktree(action, &lease.worktree);
        let output = self.output(id);
        let (size, in_ram) = (output.size, output.in_ram);
        self.pin(lease, id);
        self.touch(id);
        let path = match self.readable_output_path(id, self.store.config.promote_on_disk_hit) {
            Ok(path) => path,
            Err(error) => {
                // An unreadable file must not fail every later get as well.
                if self.is_indexed(action, serial) {
                    self.detach(action);
                }
                return Err(error);
            }
        };
        if in_ram {
            self.counters.hits_ram += 1;
        } else {
            self.counters.hits_disk += 1;
        }
        self.admit_empty(action, serial);
        self.requeue(id);
        self.trim_disk();
        Ok(Some(Hit { output: id, size, put_time, path: files::path_text(&path).map_err(io::Error::other)? }))
    }

    /// Keeps the recorded worktrees current, so a worktree drop still knows who uses
    /// the entry after a restart.
    pub(super) fn join_worktree(&mut self, action: ActionId, worktree: &str) {
        let Some(entry) = self.entries.get(&action) else { return };
        let recorded = entry.recorded;
        let root = self.roots.lookup(worktree);
        let used = root.is_some_and(|root| entry.worktrees.contains(&root));
        let logged = root.is_some_and(|root| entry.logged.contains(&root));
        if !recorded {
            let root = root.unwrap_or_else(|| self.roots.intern(worktree));
            let entry = self.entries.get_mut(&action).expect("the entry stays indexed");
            entry.worktrees.insert(root);
            return;
        }
        if used && logged {
            return;
        }
        if !self.append_worktree_action(root, worktree, action) {
            return;
        }
        let root = root.unwrap_or_else(|| self.roots.lookup(worktree).expect("an appended log has a root"));
        let entry = self.entries.get_mut(&action).expect("the entry stays indexed");
        entry.worktrees.insert(root);
        entry.logged.insert(root);
    }

    pub(super) fn append_worktree_action(&mut self, root: Option<RootId>, worktree: &str, action: ActionId) -> bool {
        if let Some(path) = root.and_then(|id| self.roots.log(id).map(Path::to_path_buf)) {
            return match self.store.disk.append_log(&path, action) {
                Ok(written) => {
                    self.count_disk_append(written);
                    true
                }
                Err(error) => {
                    eprintln!("write the log of {worktree}: {error}");
                    false
                }
            };
        }
        match self.store.disk.create_log(worktree, action) {
            Ok((path, written)) => {
                self.count_disk_write(written);
                let root = root.unwrap_or_else(|| self.roots.intern(worktree));
                self.roots.set_log(root, path);
                true
            }
            Err(error) => {
                eprintln!("write the log of {worktree}: {error}");
                false
            }
        }
    }
}
