//! A removed worktree is the one sign that its entries are done with which needs
//! nobody to send a hint: the daemon knows every root from the clients' hellos.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use super::Daemon;
use super::background::Background;

/// Looks for removed worktrees every `every`.
pub(super) fn start(daemon: Arc<Daemon>, every: Duration) -> Background {
    Background::start(move |stopped| {
        while stopped.recv_timeout(every) == Err(RecvTimeoutError::Timeout) {
            for root in daemon.idle_roots() {
                daemon.forget_if_removed(&root);
            }
        }
    })
}

impl Daemon {
    /// The roots no live connection is from.
    fn idle_roots(&self) -> Vec<String> {
        let sessions = self.sessions.lock().unwrap();
        sessions.roots.iter().filter(|&(_, &live)| live == 0).map(|(root, _)| root.clone()).collect()
    }

    /// Holds the sessions' mutex throughout, so no connection from the root can
    /// begin between the check and the forgetting. The log line is written
    /// after the mutex is released so it cannot hold up a hello.
    fn forget_if_removed(&self, root: &str) {
        let result = {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions.roots.get(root).is_some_and(|&live| live > 0) {
                return;
            }
            match std::fs::metadata(root) {
                Ok(_) => return,
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return eprintln!("watch worktree {root}: {error}");
                }
                Err(_) => {}
            }
            let result = self.store.forget_worktree(root);
            sessions.roots.remove(root);
            sessions.activity.watch_removed_worktrees += 1;
            result
        };
        self.record_worktree_drop(root, &result);
    }
}
