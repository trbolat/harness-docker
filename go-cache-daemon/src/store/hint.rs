use std::collections::HashMap;

use super::state::Locked;
use super::{ActionId, HintMode, OutputId, Store};
use crate::files;
use crate::json::Object;

#[derive(Default, Debug, PartialEq)]
pub struct HintResult {
    pub dropped: i64,
    pub demoted: i64,
    pub bytes: i64,
    pub kept_shared: i64,
}

impl HintResult {
    pub fn to_json(&self) -> String {
        let mut object = Object::new();
        object.int("dropped", self.dropped);
        object.int("demoted", self.demoted);
        object.int("bytes", self.bytes);
        object.int("kept_shared", self.kept_shared);
        object.finish()
    }
}

impl Store {
    /// Acts on the entries that root used and no live worktree did.
    pub fn forget_worktree(&self, root: &str) -> HintResult {
        self.lock().forget_worktree(root)
    }
}

impl Locked<'_> {
    fn forget_worktree(&mut self, root: &str) -> HintResult {
        let mut hint_result = HintResult::default();
        let mut affected: HashMap<OutputId, i64> = HashMap::new();
        let used_here: Vec<ActionId> =
            self.entries.iter().filter(|(_, e)| e.worktrees.contains(root)).map(|(action, _)| *action).collect();
        for action in used_here {
            let Some(entry) = self.entries.get_mut(&action) else { continue };
            entry.worktrees.remove(root);
            if !entry.worktrees.is_empty() {
                hint_result.kept_shared += 1;
                continue;
            }
            let id = entry.output;
            let size = self.output(id).size;
            affected.insert(id, size);
            match self.store.hint_mode {
                HintMode::Drop => {
                    hint_result.dropped += 1;
                    self.dropped_by_hint.insert(action, size);
                    self.detach(action);
                }
                HintMode::Demote => {
                    hint_result.demoted += 1;
                    if let Some(entry) = self.entries.get_mut(&action) {
                        entry.demoted = true;
                    }
                    self.requeue(id);
                }
            }
        }
        if let Some(path) = self.worktree_logs.remove(root) {
            files::remove(&path);
        }
        // Bytes counts the outputs that no other entry keeps alive.
        for (id, size) in affected {
            let alive = self.outputs.get(&id).is_some_and(|o| !o.entries.is_empty()) && !self.is_demoted(id);
            if !alive {
                hint_result.bytes += size;
            }
        }
        self.counters.hint_dropped += hint_result.dropped;
        self.counters.hint_demoted += hint_result.demoted;
        self.counters.hint_kept_shared += hint_result.kept_shared;
        hint_result
    }
}
