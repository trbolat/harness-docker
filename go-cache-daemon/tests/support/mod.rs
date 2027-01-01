//! Scratch directories, a running daemon and a client of its wire protocol.

#![allow(dead_code)]

use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use go_cache_daemon::wire::{Conn, Hello, Op, Request, Response};

const SCRATCH_DIR: &str = "go-cache-daemon-tests";

pub const BINARY: &str = env!("CARGO_BIN_EXE_go-cache-daemon");

pub fn scratch_root() -> PathBuf {
    std::env::temp_dir().join(SCRATCH_DIR)
}

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Scratch {
        Scratch::under(&scratch_root())
    }

    pub fn under(root: &Path) -> Scratch {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let name = format!("{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed));
        let dir = root.join(name);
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

pub fn daemon_flags(scratch: &Scratch) -> Vec<(&'static str, String)> {
    [
        ("socket", scratch.socket()),
        ("ram-dir", scratch.path("ram")),
        ("ram-max", "200MB".into()),
        ("ram-hard-max", "200MB".into()),
        ("disk-dir", scratch.path("disk")),
        ("fallback-dir", scratch.path("fallback")),
        ("disk-max", "300MB".into()),
        ("admit", "size_lt:1GB".into()),
        ("promote-on-disk-hit", "true".into()),
        ("watch-worktrees", "none".into()),
        ("idle-shrink", "1h".into()),
        ("stats-interval", "1s".into()),
        ("flush-on-shutdown", "false".into()),
        ("log-dir", scratch.path("log")),
    ]
    .into()
}

pub fn command_line(subcommand: &str, flags: &[(&str, String)]) -> Vec<String> {
    std::iter::once(subcommand.to_owned())
        .chain(flags.iter().map(|(name, value)| format!("--{name}={value}")))
        .collect()
}

/// The daemon flags with `changed` applied; a changed name not in daemon_flags
/// is added, which is how the hidden test-only flags get in.
pub fn daemon_flags_with(scratch: &Scratch, changed: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    let mut flags = daemon_flags(scratch);
    for &(name, value) in changed {
        match flags.iter_mut().find(|(known, _)| *known == name) {
            Some(flag) => flag.1 = value.to_owned(),
            None => flags.push((name, value.to_owned())),
        }
    }
    flags
}

fn control_at(socket: &str, subcommand: &str) -> Output {
    Command::new(BINARY).args([subcommand, "--socket", socket]).output().unwrap()
}

fn wait_until_answering(socket: &str, child: &mut Child, log: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !control_at(socket, "stats").status.success() {
        let exited = child.try_wait().unwrap();
        let output = std::fs::read_to_string(log).unwrap_or_default();
        assert!(exited.is_none() && Instant::now() < deadline, "daemon not answering: {output}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub const SIGINT: i32 = 2;
pub const SIGKILL: i32 = 9;
pub const SIGTERM: i32 = 15;

unsafe extern "C" {
    fn kill(pid: i32, signum: i32) -> i32;
}

pub fn send_signal(pid: i64, signum: i32) -> io::Result<()> {
    if unsafe { kill(pid as i32, signum) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
        let flags = daemon_flags_with(scratch, changed);
        let log = scratch.path("daemon.log");
        let mut child = Command::new(BINARY)
            .args(command_line("daemon", &flags))
            .stderr(Stdio::from(std::fs::File::create(&log).unwrap()))
            .spawn()
            .unwrap();
        let socket = scratch.socket();
        wait_until_answering(&socket, &mut child, &log);
        Daemon { socket, child, log }
    }

    fn control(&self, subcommand: &str) -> std::process::Output {
        control_at(&self.socket, subcommand)
    }

    pub fn stats(&self) -> go_cache_daemon::json::Value {
        let out = self.control("stats");
        assert!(out.status.success(), "stats: {out:?}");
        go_cache_daemon::json::parse(std::str::from_utf8(&out.stdout).unwrap().trim_end()).unwrap()
    }

    pub fn counter(&self, name: &str) -> i64 {
        self.stats().int(name).unwrap()
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }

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

pub struct Supervisor {
    socket: String,
    child: Option<Child>,
    log: String,
}

impl Supervisor {
    /// Returns once its daemon answers. `changed` replaces flags of
    /// daemon_flags and may add hidden ones.
    pub fn start(scratch: &Scratch, changed: &[(&'static str, &str)]) -> Supervisor {
        Supervisor::start_at(scratch, Path::new(BINARY), changed)
    }

    /// Like `start`, from another path to the same binary, for a test that
    /// removes the executable the supervisor respawns.
    pub fn start_at(scratch: &Scratch, binary: &Path, changed: &[(&'static str, &str)]) -> Supervisor {
        let flags = daemon_flags_with(scratch, changed);
        let log = scratch.path("supervisor.log");
        let socket = scratch.socket();
        let mut child = Command::new(binary)
            .args(command_line("supervise", &flags))
            .stderr(Stdio::from(std::fs::File::create(&log).unwrap()))
            .process_group(0)
            .spawn()
            .unwrap();
        wait_until_answering(&socket, &mut child, &log);
        Supervisor { socket, child: Some(child), log }
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    pub fn control(&self, subcommand: &str) -> Output {
        control_at(&self.socket, subcommand)
    }

    pub fn wait_for_daemon(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.control("stats").status.success() {
            assert!(Instant::now() < deadline, "daemon not answering: {}", self.log());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn send_signal(&self, signum: i32) {
        send_signal(i64::from(self.pid()), signum).unwrap();
    }

    pub fn signal_group(&self, signum: i32) {
        send_signal(-i64::from(self.pid()), signum).unwrap();
    }

    pub fn wait(mut self) -> ExitStatus {
        self.child.take().unwrap().wait().unwrap()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = send_signal(-i64::from(child.id()), SIGKILL);
            let _ = child.wait();
        }
    }
}

fn log_lines(log_dir: &Path, prefix: &str) -> Vec<go_cache_daemon::json::Value> {
    let dir = log_dir.join(go_cache_daemon::os::hostname().unwrap());
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if !(name.starts_with(prefix) && name.ends_with(".jsonl")) {
            continue;
        }
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            lines.push(go_cache_daemon::json::parse(line).unwrap());
        }
    }
    lines.sort_by_key(|line| line.int("t").unwrap());
    lines
}

pub fn log_events(log_dir: &Path) -> Vec<go_cache_daemon::json::Value> {
    log_lines(log_dir, "events")
}

pub fn events_named(log_dir: &Path, name: &str) -> Vec<go_cache_daemon::json::Value> {
    log_events(log_dir).into_iter().filter(|event| event.string("event").unwrap() == name).collect()
}

pub fn log_stats(log_dir: &Path) -> Vec<go_cache_daemon::json::Value> {
    log_lines(log_dir, "stats")
}

/// Tests that keep a client process alive across a daemon start see each
/// other's client in `/proc`, so they take turns.
pub fn older_client_turn() -> MutexGuard<'static, ()> {
    static TURN: OnceLock<Mutex<()>> = OnceLock::new();
    TURN.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn wait_until(what: &str, timeout: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn hello_from(worktree: &str) -> Request {
    let hello = Hello { pid: 7, cwd: worktree.into(), worktree: worktree.into(), session: "session".into() };
    Request { op: Op::Hello, hello: Some(hello), ..Default::default() }
}

pub fn hello() -> Request {
    hello_from("/w")
}

/// A connection that has said hello, and where it writes the bodies it puts.
pub fn connect(scratch: &Scratch) -> (Conn, String) {
    connect_from(scratch, "/w")
}

pub fn connect_from(scratch: &Scratch, worktree: &str) -> (Conn, String) {
    let conn = Conn::dial(Path::new(&scratch.socket()), None).unwrap();
    let tmp_dir = conn.ask(hello_from(worktree)).unwrap().tmp_dir;
    (conn, tmp_dir)
}

pub fn close(connection: &(Conn, String)) {
    connection.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();
}

/// Puts under action and output IDs made of `name`.
pub fn put(connection: &(Conn, String), name: u8, body: &[u8]) {
    let (conn, tmp_dir) = connection;
    let tmp_path = if body.is_empty() { String::new() } else { format!("{tmp_dir}/7-{name}") };
    if !body.is_empty() {
        std::fs::write(&tmp_path, body).unwrap();
    }
    let request = Request {
        op: Op::Put,
        action_id: vec![name; 32],
        output_id: vec![name; 32],
        size: body.len() as i64,
        tmp_path,
        ..Default::default()
    };
    conn.ask(request).unwrap();
}

pub fn get(connection: &(Conn, String), name: u8) -> Response {
    connection.0.ask(Request { op: Op::Get, action_id: vec![name; 32], ..Default::default() }).unwrap()
}
