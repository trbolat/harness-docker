use std::collections::HashSet;
use std::sync::Mutex;

use super::state::Locked;
use super::{OutputId, Store};

/// The pins of one client connection, or of the program that ran its
/// `go list -export`.
pub struct Lease {
    pub(super) worktree: String,
    /// Only touched while the store's mutex is held.
    held: Mutex<HashSet<OutputId>>,
}

impl Store {
    pub fn new_lease(&self, worktree: &str) -> Lease {
        Lease { worktree: worktree.to_owned(), held: Mutex::default() }
    }

    /// Drops the lease's pins. The RAM tier may stay over its soft cap until the
    /// next trim_ram.
    pub fn release(&self, lease: &Lease) {
        let mut locked = self.lock();
        let held = std::mem::take(&mut *lease.held.lock().unwrap());
        for id in held {
            locked.unpin(id);
        }
        locked.trim_disk();
    }

    /// Hands the pins of `from` over to `to`, with no moment in between at which
    /// an output could be evicted.
    pub fn move_pins(&self, from: &Lease, to: &Lease) {
        let mut locked = self.lock();
        let moved = std::mem::take(&mut *from.held.lock().unwrap());
        for id in moved {
            if !to.held.lock().unwrap().insert(id) {
                locked.unpin(id);
            }
        }
    }
}

impl Locked<'_> {
    pub(super) fn pin(&mut self, lease: &Lease, id: OutputId) {
        if !lease.held.lock().unwrap().insert(id) {
            return;
        }
        let output = self.output(id);
        output.pins += 1;
        if output.pins == 1 && output.in_ram {
            let size = output.size;
            self.add_pinned(size);
        }
        // Out of both eviction queues before the mutex can be released.
        self.requeue(id);
    }

    fn unpin(&mut self, id: OutputId) {
        let output = self.output(id);
        output.pins -= 1;
        if output.pins > 0 {
            return;
        }
        if output.in_ram {
            let size = output.size;
            self.add_pinned(-size);
        }
        self.requeue(id);
        self.settle_unpinned_disk_body(id);
        self.release_if_unused(id);
    }
}
