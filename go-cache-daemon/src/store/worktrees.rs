use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A worktree root's number in the store's root table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RootId(u32);

struct RootSlot {
    path: String,
    log: Option<PathBuf>,
}

/// Every worktree root the store knows, holding each path once however many
/// entries were used in it, and the log file that names those entries.
#[derive(Default)]
pub(super) struct WorktreeRoots {
    by_path: HashMap<String, RootId>,
    slots: Vec<Option<RootSlot>>,
    free: Vec<u32>,
}

impl WorktreeRoots {
    pub fn lookup(&self, path: &str) -> Option<RootId> {
        self.by_path.get(path).copied()
    }

    pub fn intern(&mut self, path: &str) -> RootId {
        if let Some(id) = self.lookup(path) {
            return id;
        }
        let slot = RootSlot { path: path.to_owned(), log: None };
        let id = match self.free.pop() {
            Some(index) => {
                self.slots[index as usize] = Some(slot);
                RootId(index)
            }
            None => {
                let index = u32::try_from(self.slots.len()).expect("the root table has fewer than 2^32 roots");
                self.slots.push(Some(slot));
                RootId(index)
            }
        };
        self.by_path.insert(path.to_owned(), id);
        id
    }

    pub fn path(&self, id: RootId) -> &str {
        &self.slot(id).path
    }

    pub fn log(&self, id: RootId) -> Option<&Path> {
        self.slot(id).log.as_deref()
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().flatten().map(|slot| slot.path.as_str())
    }

    pub fn set_log(&mut self, id: RootId, log: PathBuf) {
        self.slot_mut(id).log = Some(log);
    }

    /// Removes the root from the table and returns its log path, if it had one.
    pub fn forget(&mut self, id: RootId) -> Option<PathBuf> {
        let slot = self.slots.get_mut(id.0 as usize)?.take()?;
        self.by_path.remove(&slot.path);
        self.free.push(id.0);
        slot.log
    }

    fn slot(&self, id: RootId) -> &RootSlot {
        self.slots[id.0 as usize].as_ref().expect("a known root has a slot")
    }

    fn slot_mut(&mut self, id: RootId) -> &mut RootSlot {
        self.slots[id.0 as usize].as_mut().expect("a known root has a slot")
    }
}
