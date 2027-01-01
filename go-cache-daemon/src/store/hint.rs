use std::collections::HashMap;
use std::io;
use std::path::Path;

use super::state::Locked;
use super::{ActionId, OutputId, Store};
use crate::json::Object;

#[derive(Default, Debug, PartialEq)]
pub struct HintResult {
    pub dropped: i64,
    pub bytes: i64,
    pub kept_shared: i64,
}

impl HintResult {
    pub fn to_json(&self) -> String {
        let mut object = Object::new();
        object.int("dropped", self.dropped);
        object.int("bytes", self.bytes);
        object.int("kept_shared", self.kept_shared);
        object.finish()
    }
}

impl Store {
    /// Acts on the entries that root used and no live worktree did.
    pub fn forget_worktree(&self, root: &str) -> io::Result<HintResult> {
        self.lock().forget_worktree(root)
    }
}

impl Locked<'_> {
    fn forget_worktree(&mut self, root: &str) -> io::Result<HintResult> {
        let Some(root_id) = self.roots.lookup(root) else { return Ok(HintResult::default()) };
        if let Some(path) = self.roots.log(root_id).map(Path::to_path_buf) {
            remove_worktree_log(&path)?;
        }
        let mut hint_result = HintResult::default();
        let mut affected: HashMap<OutputId, i64> = HashMap::new();
        let used_here: Vec<ActionId> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.worktrees.contains(&root_id))
            .map(|(action, _)| *action)
            .collect();
        for action in used_here {
            let Some(entry) = self.entries.get_mut(&action) else { continue };
            entry.worktrees.remove(&root_id);
            entry.logged.remove(&root_id);
            if !entry.worktrees.is_empty() {
                hint_result.kept_shared += 1;
                continue;
            }
            let id = entry.output;
            let size = self.output(id).size;
            affected.insert(id, size);
            hint_result.dropped += 1;
            self.detach(action);
        }
        self.roots.forget(root_id);
        // Bytes counts the outputs that no other entry keeps alive.
        for (id, size) in affected {
            let alive = self.outputs.get(&id).is_some_and(|o| !o.entries.is_empty());
            if !alive {
                hint_result.bytes += size;
            }
        }
        self.counters.hint_dropped += hint_result.dropped;
        self.counters.hint_kept_shared += hint_result.kept_shared;
        Ok(hint_result)
    }
}

fn remove_worktree_log(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io::Error::new(error.kind(), format!("remove worktree log {}: {error}", path.display()))),
    }
}
