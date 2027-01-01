//! The log files: line integrity across processes, stats lines and event lines.

mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use go_cache_daemon::json::Value;
use go_cache_daemon::logs::{LogDir, Source};
use go_cache_daemon::wire::{Conn, Hello, Op, Request};
use support::{Daemon, Scratch, log_events, log_stats};

const LINES_PER_WRITER: i64 = 500;
const WRITERS: usize = 8;

fn hello() -> Request {
    let hello = Hello { pid: 7, cwd: "/w".into(), worktree: "/w".into(), session: "session".into() };
    Request { op: Op::Hello, hello: Some(hello), ..Default::default() }
}

fn connect(scratch: &Scratch) -> (Conn, String) {
    let conn = Conn::dial(Path::new(&scratch.socket()), None).unwrap();
    let tmp_dir = conn.ask(hello()).unwrap().tmp_dir;
    (conn, tmp_dir)
}

fn put(connection: &(Conn, String), name: u8, body: &[u8]) {
    let (conn, tmp_dir) = connection;
    let tmp_path = format!("{tmp_dir}/7-{name}");
    std::fs::write(&tmp_path, body).unwrap();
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

fn close(connection: &(Conn, String)) {
    connection.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn write_child_events() {
    let dir = PathBuf::from(std::env::var_os("GO_CACHE_DAEMON_LOG_WRITER").unwrap());
    let log_dir = LogDir::open(&dir).unwrap();
    let events = log_dir.events(Source::Client).unwrap();
    for sequence in 0..LINES_PER_WRITER {
        events.record("test_line", go_cache_daemon::timestamp::now_unix_nanos(), |object| {
            object.int("sequence", sequence);
        });
    }
}

#[test]
fn lines_of_several_processes_never_mix() {
    if std::env::var_os("GO_CACHE_DAEMON_LOG_WRITER").is_some() {
        write_child_events();
        return;
    }
    for scratch in [Scratch::new(), Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")))] {
        check_lines_never_mix(&scratch);
    }
}

fn check_lines_never_mix(scratch: &Scratch) {
    let dir = scratch.path("log");
    let mut children = Vec::new();
    for _ in 0..WRITERS {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lines_of_several_processes_never_mix"])
            .env("GO_CACHE_DAEMON_LOG_WRITER", &dir)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        children.push(child);
    }

    let log_dir = LogDir::open(Path::new(&dir)).unwrap();
    let events = log_dir.events(Source::Daemon).unwrap();
    for sequence in 0..LINES_PER_WRITER {
        if sequence % 25 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        events.record("test_line", go_cache_daemon::timestamp::now_unix_nanos(), |object| {
            object.int("sequence", sequence);
        });
    }

    let mut expected = BTreeSet::new();
    for sequence in 0..LINES_PER_WRITER {
        expected.insert((i64::from(std::process::id()), sequence));
    }
    for child in children {
        let pid = i64::from(child.id());
        for sequence in 0..LINES_PER_WRITER {
            expected.insert((pid, sequence));
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "writer {pid}: {}", String::from_utf8_lossy(&output.stderr));
    }

    let lines = log_events(Path::new(&dir));
    assert_eq!(lines.len(), expected.len());
    let mut seen = BTreeSet::new();
    for line in &lines {
        assert_eq!(line.string("event").unwrap(), "test_line");
        let pid = line.int("pid").unwrap();
        let sequence = line.int("sequence").unwrap();
        let src = line.string("src").unwrap();
        if pid == i64::from(std::process::id()) {
            assert_eq!(src, "daemon");
        } else {
            assert_eq!(src, "client");
        }
        assert!(seen.insert((pid, sequence)), "duplicate ({pid}, {sequence})");
    }
    assert_eq!(seen, expected);
}

#[test]
fn the_daemon_logs_its_settings_its_stats_and_its_exit() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let daemon =
        Daemon::start(&scratch, &[("stats-interval", "50ms"), ("flush-on-shutdown", "true"), ("inject-delay", "0s")]);
    let session = connect(&scratch);
    put(&session, 1, b"hello");
    close(&session);
    wait_until("no stats line", || !log_stats(Path::new(&log)).is_empty());
    daemon.shutdown();

    let events = log_events(Path::new(&log));
    let start = events.first().expect("a start event");
    assert_eq!(start.string("event").unwrap(), "start");
    let settings = start.field("settings").expect("settings");
    assert_eq!(settings.string("ram-max").unwrap(), "200MB");
    assert_eq!(settings.field("inject-delay"), None);
    let exit = events.last().expect("an exit event");
    assert_eq!(exit.string("event").unwrap(), "exit");
    assert_eq!(exit.int("flushed_entries").unwrap(), 1);

    let stats = log_stats(Path::new(&log));
    assert!(stats.len() >= 2, "one sampled line and the shutdown line: {}", stats.len());
    let keys = [
        "t",
        "run_started",
        "ram_bytes",
        "ram_peak_bytes",
        "ram_soft_max",
        "ram_hard_max",
        "ram_over_soft_seconds",
        "ram_hard_peak_bytes",
        "spill_count",
        "spill_bytes",
        "disk_bytes",
        "disk_bytes_written",
        "hits_ram",
        "hits_disk",
        "misses",
        "pinned_bytes",
        "connections",
        "connections_total",
        "rpc_errors",
    ];
    for line in &stats {
        let Value::Object(fields) = line else { panic!("stats line is not an object: {line:?}") };
        let names: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, keys);
        assert_eq!(line.int("run_started").unwrap(), start.int("t").unwrap());
    }
}

#[test]
fn a_spill_episode_is_logged_from_its_first_spill_to_the_trim() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let daemon = Daemon::start(&scratch, &[("ram-max", "100"), ("ram-hard-max", "150")]);
    let events = |name: &str| -> Vec<Value> {
        log_events(Path::new(&log)).into_iter().filter(|event| event.string("event").unwrap() == name).collect()
    };

    for (round, base) in [(1u8, 1u8), (2, 11)] {
        let session = connect(&scratch);
        for offset in 0..4 {
            put(&session, base + offset, &[b'x'; 60]);
        }
        close(&session);
        wait_until("no spill_end", || events("spill_end").len() == round as usize);
        assert_eq!(events("hard_cap_reached").len(), round as usize);
        assert_eq!(events("spill_start").len(), round as usize);
        let ends = events("spill_end");
        let last = ends.last().unwrap();
        assert_eq!((last.int("count").unwrap(), last.int("bytes").unwrap()), (2, 120));
    }
    let reached = events("hard_cap_reached");
    assert_eq!(
        (
            reached[0].int("bytes").unwrap(),
            reached[0].int("ram_bytes").unwrap(),
            reached[0].int("pinned_bytes").unwrap()
        ),
        (60, 120, 120)
    );
    daemon.shutdown();
}
