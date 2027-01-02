//! The program that runs `go list -export` reads the files only after that go
//! command, and with it the client, has ended. So their pins move to a lease of
//! that program, released once it has exited.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use super::Daemon;
use super::caller::Caller;
use super::session::Session;
use crate::store::{Lease, Store};

/// One lease per caller, so a long-lived one that lists again and again pins
/// every file once.
#[derive(Default)]
pub(super) struct ExportLeases(Mutex<HashMap<Caller, Lease>>);

impl ExportLeases {
    pub fn keep(&self, store: &Store, caller: Caller, session: &Session) {
        let mut leases = self.0.lock().unwrap();
        let lease = leases.entry(caller).or_insert_with(|| store.new_lease(&session.hello.worktree));
        store.move_pins(&session.lease, lease);
    }

    fn take_exited(&self) -> Vec<Lease> {
        let mut leases = self.0.lock().unwrap();
        leases.extract_if(|caller, _| caller.has_exited(Path::new("/proc"))).map(|(_, lease)| lease).collect()
    }
}

impl Daemon {
    pub(super) fn release_exited_export_callers(&self) {
        let exited = self.export_leases.take_exited();
        if exited.is_empty() {
            return;
        }
        for lease in &exited {
            self.store.release(lease);
        }
        self.trim_ram();
        // The idle period may have passed while the files were held.
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.activity.clients_live == 0 {
            sessions.idle_since = Some(Instant::now());
        }
    }
}
