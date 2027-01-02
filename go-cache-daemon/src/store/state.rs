use std::collections::BTreeSet;
use std::ops::{Deref, DerefMut};
use std::sync::{Condvar, MutexGuard};

use super::hardcap::{HardCapEpisode, StoreEvent};
use super::queue::Queue;
use super::softcap::SoftCapExcess;
use super::types::{IdMap, IdSet};
use super::worktrees::{RootId, WorktreeRoots};
use super::{ActionId, Counters, OutputId, Store};

/// One action: what the go command asks for by key.
pub(super) struct Entry {
    /// Tells this entry from a later one of the same action, for a request
    /// that released the mutex meanwhile.
    pub serial: u64,
    pub output: OutputId,
    pub put_time: i64,
    pub worktrees: BTreeSet<RootId>,
    /// The worktrees whose logs already name this action, whether or not the
    /// action's metadata is currently on disk.
    pub logged: BTreeSet<RootId>,
    /// The action's metadata is on disk.
    pub recorded: bool,
}

/// One body, shared by every action that produced the same bytes.
#[derive(Default)]
pub(super) struct Output {
    pub size: i64,
    pub entries: IdSet<ActionId>,
    pub in_ram: bool,
    pub on_disk: bool,
    pub disk_size: i64,
    /// The open connections that were handed this output; the go command may
    /// read its file until the connection ends.
    pub pins: u32,
    pub last_use: u64,
    pub writing_back: bool,
    /// One request is copying the disk file into RAM.
    pub promoting: bool,
    pub ram_rank: Option<u64>,
    pub disk_rank: Option<u64>,
}

impl Output {
    pub fn evictable(&self) -> bool {
        self.pins == 0 && !self.writing_back
    }
}

pub(super) struct State {
    pub entries: IdMap<ActionId, Entry>,
    pub outputs: IdMap<OutputId, Output>,
    pub ram_queue: Queue,
    pub disk_queue: Queue,
    pub uses: u64,
    pub serials: u64,
    pub ram_bytes: i64,
    pub stale_ram_bytes: i64,
    pub ram_reserved: i64,
    pub disk_bytes: i64,
    pub pinned_bytes: i64,
    pub over_soft: SoftCapExcess,
    pub write_backs: u32,
    pub disk_cleanup_held: bool,
    pub roots: WorktreeRoots,
    pub hard_cap_episode: Option<HardCapEpisode>,
    pub events: Vec<StoreEvent>,
    pub counters: Counters,
}

impl State {
    pub fn new(ram_soft_cap: i64) -> State {
        State {
            entries: IdMap::default(),
            outputs: IdMap::default(),
            ram_queue: Queue::default(),
            disk_queue: Queue::default(),
            uses: 0,
            serials: 0,
            ram_bytes: 0,
            stale_ram_bytes: 0,
            ram_reserved: 0,
            disk_bytes: 0,
            pinned_bytes: 0,
            over_soft: SoftCapExcess::new(ram_soft_cap),
            write_backs: 0,
            disk_cleanup_held: false,
            roots: WorktreeRoots::default(),
            hard_cap_episode: None,
            events: Vec::new(),
            counters: Counters::default(),
        }
    }

    /// For an output the caller knows to be held: pinned, being written back or
    /// looked up since the mutex was taken.
    pub fn output(&mut self, id: OutputId) -> &mut Output {
        self.outputs.get_mut(&id).expect("a held output stays indexed")
    }

    pub fn is_indexed(&self, action: ActionId, serial: u64) -> bool {
        self.entries.get(&action).is_some_and(|entry| entry.serial == serial)
    }

    pub fn actions_of(&self, id: OutputId) -> Vec<ActionId> {
        self.outputs.get(&id).map(|output| output.entries.iter().copied().collect()).unwrap_or_default()
    }

    pub fn touch(&mut self, id: OutputId) {
        self.uses += 1;
        if let Some(output) = self.outputs.get_mut(&id) {
            output.last_use = self.uses;
        }
    }

    /// The one place that decides what each tier may evict.
    pub fn requeue(&mut self, id: OutputId) {
        let Some(output) = self.outputs.get_mut(&id) else { return };
        let last_use = output.last_use;
        let in_ram = output.in_ram && output.size > 0 && output.evictable();
        self.ram_queue.place(id, &mut output.ram_rank, in_ram.then_some(last_use));
        // An empty body frees nothing, and evicting the one empty output would
        // drop every entry that shares it.
        let on_disk = output.on_disk && output.disk_size > 0 && output.evictable();
        self.disk_queue.place(id, &mut output.disk_rank, on_disk.then_some(last_use));
    }

    pub fn ram_used(&self) -> i64 {
        self.ram_bytes + self.stale_ram_bytes
    }

    pub fn set_stale_ram_bytes(&mut self, bytes: i64) {
        self.stale_ram_bytes = bytes;
        let used = self.ram_used();
        self.counters.ram_peak_bytes = self.counters.ram_peak_bytes.max(used);
        self.over_soft.observe(used);
    }

    pub fn set_in_ram(&mut self, id: OutputId, in_ram: bool) {
        let output = self.output(id);
        if output.in_ram == in_ram {
            return;
        }
        output.in_ram = in_ram;
        let delta = if in_ram { output.size } else { -output.size };
        let pinned = output.pins > 0;
        self.ram_bytes += delta;
        let used = self.ram_used();
        self.counters.ram_peak_bytes = self.counters.ram_peak_bytes.max(used);
        self.over_soft.observe(used);
        if pinned {
            self.add_pinned(delta);
        }
    }

    pub fn add_pinned(&mut self, delta: i64) {
        self.pinned_bytes += delta;
        self.counters.pinned_peak_bytes = self.counters.pinned_peak_bytes.max(self.pinned_bytes);
    }

    /// `disk_size` is None when the disk tier no longer holds the body.
    pub fn set_on_disk(&mut self, id: OutputId, disk_size: Option<i64>) {
        let output = self.output(id);
        let size = disk_size.unwrap_or(0);
        let delta = size - output.disk_size;
        output.on_disk = disk_size.is_some();
        output.disk_size = size;
        self.disk_bytes += delta;
        self.counters.disk_peak_bytes = self.counters.disk_peak_bytes.max(self.disk_bytes);
    }

    pub fn count_disk_write(&mut self, bytes: i64) {
        self.counters.disk_bytes_written += bytes;
        self.counters.disk_files_written += 1;
    }

    pub fn count_disk_append(&mut self, bytes: i64) {
        self.counters.disk_bytes_written += bytes;
    }
}

/// The locked state of a store. Work that copies a body releases the mutex for
/// the copy and takes it again.
pub(super) struct Locked<'a> {
    pub store: &'a Store,
    /// None only while `unlocked` or `wait` runs.
    guard: Option<MutexGuard<'a, State>>,
}

impl<'a> Locked<'a> {
    pub fn new(store: &'a Store) -> Self {
        Locked { store, guard: Some(store.state.lock().unwrap()) }
    }

    pub fn unlocked<R>(&mut self, work: impl FnOnce() -> R) -> R {
        self.guard = None;
        let returned = work();
        self.guard = Some(self.store.state.lock().unwrap());
        returned
    }

    pub fn wait(&mut self, condition: &Condvar) {
        let guard = self.guard.take().expect("the state is locked");
        self.guard = Some(condition.wait(guard).unwrap());
    }
}

impl Deref for Locked<'_> {
    type Target = State;

    fn deref(&self) -> &State {
        self.guard.as_ref().expect("the state is locked")
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.guard.as_mut().expect("the state is locked")
    }
}
