//! Scratch directories and a running daemon.

#![allow(dead_code)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const SCRATCH_DIR: &str = "go-cache-daemon-tests";

pub const BINARY: &str = env!("CARGO_BIN_EXE_go-cache-daemon");

pub fn scratch_root() -> PathBuf {
    std::env::temp_dir().join(SCRATCH_DIR)
}

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Scratch {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let name = format!("{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed));
        let dir = scratch_root().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    pub fn socket(&self) -> String {
        self.path("d.sock")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("remove {}: {error}", self.0.display());
        }
    }
}

/// Every flag the daemon requires, as name and value.
pub fn daemon_flags(scratch: &Scratch) -> Vec<(&'static str, String)> {
    [
        ("socket", scratch.socket()),
        ("ram-dir", scratch.path("ram")),
        ("ram-max", "200MB".into()),
        ("ram-hard-max", "200MB".into()),
        ("disk-dir", scratch.path("disk")),
        ("disk-max", "300MB".into()),
        ("admit", "all".into()),
        ("hint-mode", "drop".into()),
        ("promote-on-disk-hit", "true".into()),
        ("watch-worktrees", "none".into()),
        ("stats-log", "none".into()),
        ("stats-interval", "1s".into()),
        ("flush-on-shutdown", "false".into()),
    ]
    .into()
}

pub fn command_line(subcommand: &str, flags: &[(&str, String)]) -> Vec<String> {
    std::iter::once(subcommand.to_owned())
        .chain(flags.iter().map(|(name, value)| format!("--{name}={value}")))
        .collect()
}

pub struct Daemon {
    socket: String,
    child: Child,
    log: String,
}

impl Daemon {
    /// Returns once the daemon answers. `changed` replaces flags of
    /// daemon_flags and may add hidden ones.
    pub fn start(scratch: &Scratch, changed: &[(&'static str, &str)]) -> Daemon {
        let mut flags = daemon_flags(scratch);
        for &(name, value) in changed {
            match flags.iter_mut().find(|(known, _)| *known == name) {
                Some(flag) => flag.1 = value.to_owned(),
                None => flags.push((name, value.to_owned())),
            }
        }
        let log = scratch.path("daemon.log");
        let child = Command::new(BINARY)
            .args(command_line("daemon", &flags))
            .stderr(Stdio::from(std::fs::File::create(&log).unwrap()))
            .spawn()
            .unwrap();
        let mut daemon = Daemon { socket: scratch.socket(), child, log };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !daemon.control("stats").status.success() {
            let exited = daemon.child.try_wait().unwrap();
            assert!(exited.is_none() && Instant::now() < deadline, "daemon not answering: {}", daemon.log());
            std::thread::sleep(Duration::from_millis(10));
        }
        daemon
    }

    fn control(&self, subcommand: &str) -> std::process::Output {
        Command::new(BINARY).args([subcommand, "--socket", &self.socket]).output().unwrap()
    }

    pub fn stats(&self) -> go_cache_daemon::json::Value {
        let out = self.control("stats");
        assert!(out.status.success(), "stats: {out:?}");
        go_cache_daemon::json::parse(std::str::from_utf8(&out.stdout).unwrap().trim_end()).unwrap()
    }

    pub fn counter(&self, name: &str) -> i64 {
        self.stats().int(name).unwrap()
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }

    /// A clean stop, which must exit 0.
    pub fn shutdown(mut self) {
        let out = self.control("shutdown");
        assert!(out.status.success(), "shutdown: {out:?}\n{}", self.log());
        let status = self.child.wait().unwrap();
        assert!(status.success(), "daemon exit {status}: {}", self.log());
    }

    pub fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
