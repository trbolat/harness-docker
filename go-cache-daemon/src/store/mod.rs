//! The daemon's two-tier content-addressed cache: output files in RAM and on
//! disk, and the index of the actions that produced them.

mod evict;
mod flush;
mod get;
mod hardcap;
mod hint;
mod lease;
mod output_path;
mod put;
mod queue;
mod remove;
mod restore;
mod snapshot;
mod softcap;
mod state;
mod tier;
mod types;

use std::io;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

pub use flush::TierMoves;
pub use get::Hit;
pub use hardcap::{StoreEvent, StoreEventKind};
pub use hint::HintResult;
pub use lease::Lease;
pub use snapshot::{Counters, Snapshot};
pub use types::{ActionId, HintMode, OutputId};

use crate::older_clients::OlderClients;
use crate::policy::AdmissionLimit;
use state::{Locked, State};
use tier::Tier;

/// The directory of one daemon run under the RAM directory.
pub(crate) fn run_dir_name(run_started: i64) -> String {
    format!("run-{run_started}")
}

pub struct Config {
    pub ram_dir: PathBuf,
    pub disk_dir: PathBuf,
    /// The soft cap of the RAM tier: what it holds once no pin asks for more.
    pub ram_max: i64,
    /// What pinned files may fill the tier to before a body goes to disk
    /// instead.
    pub ram_hard_max: i64,
    pub disk_max: i64,
    pub admission: AdmissionLimit,
    pub hint_mode: HintMode,
    pub promote_on_disk_hit: bool,
    /// For tests only: makes every write-back slow.
    pub inject_write_back_delay: Duration,
}

impl Config {
    /// The hard cap is how far pinned files may take the tier past the soft
    /// cap, so it cannot lie below it.
    pub fn validate_ram_caps(&self) -> Result<(), String> {
        if self.ram_hard_max < self.ram_max {
            return Err(format!(
                "RAM hard cap of {} bytes is below the soft cap of {}",
                self.ram_hard_max, self.ram_max
            ));
        }
        Ok(())
    }
}

/// Safe for concurrent use. Its mutex guards the index, renames, unlinks and
/// metadata writes; bodies are copied outside it.
pub struct Store {
    ram: Tier,
    disk: Tier,
    ram_max: i64,
    ram_hard_max: i64,
    disk_max: i64,
    admission: AdmissionLimit,
    hint_mode: HintMode,
    promote_on_disk_hit: bool,
    inject_write_back_delay: Duration,
    older_clients: OlderClients,

    state: Mutex<State>,
    write_back_done: Condvar,
    promotion_done: Condvar,
}

impl Store {
    /// Creates the RAM tier directory of the run `run_started` names and
    /// rebuilds the index of the disk tier.
    pub fn open(config: Config, run_started: i64) -> io::Result<Store> {
        let older_clients = OlderClients::for_current_process()?;
        let store = Store {
            ram: Tier::new(config.ram_dir.join(run_dir_name(run_started))),
            disk: Tier::new(config.disk_dir),
            ram_max: config.ram_max,
            ram_hard_max: config.ram_hard_max,
            disk_max: config.disk_max,
            admission: config.admission,
            hint_mode: config.hint_mode,
            promote_on_disk_hit: config.promote_on_disk_hit,
            inject_write_back_delay: config.inject_write_back_delay,
            older_clients,
            state: Mutex::new(State::new(config.ram_max)),
            write_back_done: Condvar::new(),
            promotion_done: Condvar::new(),
        };
        store.prepare_directories()?;
        store.lock().restore()?;
        Ok(store)
    }

    fn prepare_directories(&self) -> io::Result<()> {
        // The RAM tier of an earlier run may still be read by go commands that
        // were running when that daemon died, so only this run's new directory
        // is created here; the daemon removes the older ones once those
        // commands have ended.
        match std::fs::remove_dir_all(self.disk.tmp_dir()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        for dir in [
            self.ram.body_dir(),
            self.ram.tmp_dir(),
            self.disk.body_dir(),
            self.disk.meta_dir(),
            self.disk.log_dir(),
            self.disk.tmp_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// The store activities recorded since the last call.
    pub fn take_events(&self) -> Vec<StoreEvent> {
        std::mem::take(&mut self.lock().events)
    }

    /// Where clients write the bodies they put.
    pub fn ram_tmp_dir(&self) -> PathBuf {
        self.ram.tmp_dir()
    }

    fn lock(&self) -> Locked<'_> {
        Locked::new(self)
    }

    fn ram_path(&self, id: OutputId) -> PathBuf {
        self.ram.body_path(id)
    }

    fn disk_path(&self, id: OutputId) -> PathBuf {
        self.disk.body_path(id)
    }

    fn meta_path(&self, action: ActionId) -> PathBuf {
        self.disk.meta_path(action)
    }
}
