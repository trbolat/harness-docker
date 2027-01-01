//! The report command: its flags, the per-container summary and malformed lines.

mod support;

use std::path::Path;
use std::process::{Command, Output};

use go_cache_daemon::json::Object;
use go_cache_daemon::timestamp::parse_rfc3339;
use support::{BINARY, Scratch, command_line};

const GIB: i64 = 1 << 30;
const MIB: i64 = 1 << 20;

fn at(base: i64, seconds: i64) -> i64 {
    base + seconds * 1_000_000_000
}

#[allow(clippy::too_many_arguments)]
fn stats_line(
    t: i64,
    run_started: i64,
    ram: i64,
    peak: i64,
    over_soft: f64,
    spill_files: i64,
    spill_bytes: i64,
    disk_written: i64,
    kernel_written: Option<i64>,
    hits_ram: i64,
    hits_disk: i64,
    misses: i64,
) -> String {
    let mut object = Object::new();
    object.int("t", t);
    object.int("run_started", run_started);
    object.int("ram_bytes", ram);
    object.int("ram_peak_bytes", peak);
    object.int("ram_soft_max", 4 * GIB);
    object.int("ram_hard_max", 6 * GIB);
    object.float("ram_over_soft_seconds", over_soft);
    object.int("ram_hard_peak_bytes", peak);
    object.int("spill_count", spill_files);
    object.int("spill_bytes", spill_bytes);
    object.int("disk_bytes", disk_written);
    object.int("disk_bytes_written", disk_written);
    if let Some(bytes) = kernel_written {
        object.int("kernel_write_bytes", bytes);
    }
    object.int("hits_ram", hits_ram);
    object.int("hits_disk", hits_disk);
    object.int("misses", misses);
    object.int("pinned_bytes", 0);
    object.int("connections", 0);
    object.int("connections_total", 0);
    object.int("rpc_errors", 0);
    object.line()
}

fn event(t: i64, src: &str, pid: i64, name: &str, fields: impl FnOnce(&mut Object)) -> String {
    let mut object = Object::new();
    object.int("t", t);
    object.string("src", src);
    object.int("pid", pid);
    object.string("event", name);
    fields(&mut object);
    object.line()
}

fn report(log_dir: &str, since: &str, until: &str) -> Output {
    Command::new(BINARY).args(["report", "--log-dir", log_dir, "--since", since, "--until", until]).output().unwrap()
}

fn exit_and_stderr(args: &[String]) -> (i32, String) {
    let out = Command::new(BINARY).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn a_wrong_report_command_line_is_refused() {
    let scratch = Scratch::new();
    let flags = [("log-dir", scratch.path("log")), ("since", "24h".to_owned()), ("until", "now".to_owned())];
    for missing in 0..flags.len() {
        let given: Vec<(&str, String)> =
            flags.iter().enumerate().filter(|(i, _)| *i != missing).map(|(_, f)| f.clone()).collect();
        let args = command_line("report", &given);
        let (code, out) = exit_and_stderr(&args);
        assert_eq!(code, 2, "{args:?}: {out}");
        assert!(out.contains(&format!("--{} is required", flags[missing].0)), "{out}");
    }
    let cases = [
        ("7d", "now", "--since"),
        ("0s", "now", "--since"),
        ("24h", "later", "--until"),
        ("2027-01-01T02:00:00Z", "2027-01-01T01:00:00Z", "before"),
    ];
    for (since, until, named) in cases {
        let (code, out) = exit_and_stderr(&[
            "report".into(),
            "--log-dir".into(),
            scratch.path("log"),
            "--since".into(),
            since.into(),
            "--until".into(),
            until.into(),
        ]);
        assert_eq!(code, 1, "{since} {until}: {out}");
        assert!(out.contains(named), "{since} {until}: {out}");
    }
}

#[test]
fn a_window_is_summed_up_per_container() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let container_a = Path::new(&log).join("container-a");
    std::fs::create_dir_all(&container_a).unwrap();
    std::fs::create_dir_all(Path::new(&log).join("container-b")).unwrap();
    std::fs::write(Path::new(&log).join("stray.txt"), "x").unwrap();
    let base = parse_rfc3339("2027-01-01T00:00:00Z").unwrap();

    let mut stats = String::new();
    stats.push_str(&stats_line(
        at(base, -60),
        at(base, -600),
        2 * GIB,
        5 * GIB,
        100.0,
        10,
        10 * MIB,
        GIB,
        None,
        1000,
        100,
        100,
    ));
    stats.push_str(&stats_line(
        at(base, 1200),
        at(base, -600),
        3 * GIB,
        5 * GIB,
        130.0,
        12,
        30 * MIB,
        GIB + GIB / 2,
        None,
        1400,
        120,
        180,
    ));
    stats.push_str("{\"t\":broken\n");
    stats.push_str(&stats_line(at(base, 1900), at(base, 1801), GIB, GIB, 0.0, 0, 0, 10 * MIB, None, 100, 0, 10));
    stats.push_str(&stats_line(
        at(base, 3590),
        at(base, 1801),
        4 * GIB + GIB / 2,
        4 * GIB + GIB / 2,
        15.0,
        1,
        5 * MIB,
        50 * MIB,
        None,
        500,
        30,
        20,
    ));
    stats.push_str(&stats_line(
        at(base, 3600),
        at(base, 1801),
        6 * GIB,
        6 * GIB,
        25.0,
        9,
        9 * MIB,
        90 * MIB,
        None,
        900,
        90,
        90,
    ));
    stats.push_str("{\"t\":1,\"run_started\":1}\n");
    std::fs::write(container_a.join("stats.jsonl"), stats).unwrap();

    let mut supervisor = String::new();
    supervisor.push_str(&event(at(base, -700), "supervisor", 7, "start", |_| {}));
    supervisor.push_str(&event(at(base, 1800), "supervisor", 7, "daemon_exit", |object| {
        object.int("daemon_pid", 100);
        object.int("signal", 9);
        object.float("uptime_seconds", 2400.5);
    }));
    supervisor.push_str(&event(at(base, 1801), "supervisor", 7, "daemon_restart", |object| {
        object.int("daemon_pid", 101);
        object.int("attempt", 1);
        object.int("delay_seconds", 1);
    }));
    supervisor.push_str(&event(at(base, 1802), "supervisor", 7, "daemon_exit", |object| {
        object.int("daemon_pid", 101);
        object.int("code", 1);
        object.float("uptime_seconds", 0.5);
    }));
    supervisor.push_str(&event(at(base, 3600), "supervisor", 7, "daemon_restart", |object| {
        object.int("daemon_pid", 102);
        object.int("attempt", 1);
        object.int("delay_seconds", 1);
    }));
    std::fs::write(container_a.join("events-supervisor-7.jsonl"), supervisor).unwrap();

    let mut events = Vec::new();
    let mut push = |line: String| events.extend_from_slice(line.as_bytes());
    push(event(at(base, -1), "client", 8, "fallback", |object| {
        object.string("reason", "rpc_timeout");
        object.string("op", "get");
    }));
    push(event(at(base, 0), "daemon", 100, "hard_cap_reached", |_| {}));
    push(event(at(base, 1), "daemon", 100, "spill_start", |_| {}));
    push(event(at(base, 2), "daemon", 100, "spill_end", |_| {}));
    push(event(at(base, 3), "daemon", 100, "idle_shrink", |_| {}));
    push(event(at(base, 4), "daemon", 100, "worktree_drop", |_| {}));
    push(event(at(base, 5), "daemon", 100, "worktree_drop", |_| {}));
    push(event(at(base, 10), "daemon", 100, "stale_ram_removed", |object| {
        object.string("dir", "run-1");
        object.int("bytes", 2 * MIB);
    }));
    push(event(at(base, 11), "daemon", 100, "stale_ram_removed", |object| {
        object.string("dir", "o");
        object.int("bytes", 4 * MIB);
    }));
    push(event(at(base, 6), "client", 9, "fallback", |object| {
        object.string("reason", "daemon_gone");
        object.string("op", "hello");
    }));
    push(event(at(base, 7), "client", 10, "fallback", |object| {
        object.string("reason", "daemon_gone");
        object.string("op", "close");
    }));
    push(event(at(base, 8), "client", 11, "fallback", |object| {
        object.string("reason", "ram_dir_write_failed");
        object.string("op", "put");
    }));
    push(event(at(base, 9), "daemon", 100, "mystery", |_| {}));
    events.extend_from_slice(&[0xff, 0xfe, b'\n']);
    events.extend_from_slice(b"{\"t\":5");
    std::fs::write(container_a.join("events.jsonl"), events).unwrap();

    let out = report(&log, "2027-01-01T00:00:00Z", "2027-01-01T01:00:00Z");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let expected = "\
2027-01-01T00:00:00Z to 2027-01-01T01:00:00Z

container-a
  uptime            59m59s
  restarts          1
  daemon exits      2 (code 1: 1, signal 9: 1)
  failed starts     0
  peak RAM          4.5GB (soft cap 4.0GB, hard cap 6.0GB)
  over soft cap     45s
  hard cap reached  1
  spill             25.0MB (episodes: 1, files: 3)
  idle shrinks      1
  worktree drops    2
  stale RAM removed 2 (6.0MB)
  client fallbacks  3 (daemon_gone: 2, ram_dir_write_failed: 1)
  disk written      562.0MB
  kernel written    not recorded
  hit rate          90.5% of 1050 gets (RAM 900, disk 50, misses 100)
  malformed lines   4

container-b
  uptime            0s
  restarts          0
  daemon exits      0
  failed starts     0
  peak RAM          no stats
  over soft cap     0s
  hard cap reached  0
  spill             0 bytes (episodes: 0, files: 0)
  idle shrinks      0
  worktree drops    0
  stale RAM removed 0 (0 bytes)
  client fallbacks  0
  disk written      0 bytes
  kernel written    not recorded
  hit rate          no gets
  malformed lines   0
";
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn kernel_writes_are_summed_across_runs() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let container = Path::new(&log).join("container-a");
    std::fs::create_dir_all(&container).unwrap();
    let base = parse_rfc3339("2027-01-01T00:00:00Z").unwrap();

    let mut stats = String::new();
    stats.push_str(&stats_line(at(base, -60), at(base, -600), GIB, GIB, 0.0, 0, 0, 10 * MIB, Some(2 * GIB), 0, 0, 0));
    stats.push_str(&stats_line(at(base, 60), at(base, -600), GIB, GIB, 0.0, 0, 0, 20 * MIB, Some(4 * GIB), 0, 0, 0));
    stats.push_str(&stats_line(at(base, 120), at(base, 100), GIB, GIB, 0.0, 0, 0, MIB, Some(512 * MIB), 0, 0, 0));
    stats.push_str(&stats_line(at(base, 180), at(base, 100), GIB, GIB, 0.0, 0, 0, 2 * MIB, Some(2 * GIB), 0, 0, 0));
    std::fs::write(container.join("stats.jsonl"), stats).unwrap();

    let out = report(&log, "2027-01-01T00:00:00Z", "2027-01-01T01:00:00Z");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    // The first run grew by 2GB inside the window and the second wrote 2GB.
    assert!(stdout.contains("  kernel written    4.0GB\n"), "{stdout}");
}

#[test]
fn a_directory_without_containers_is_refused() {
    let scratch = Scratch::new();
    let missing = scratch.path("missing");
    let out = report(&missing, "24h", "now");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains(&missing));

    let log = scratch.path("log");
    let container = Path::new(&log).join("container-a");
    std::fs::create_dir_all(&container).unwrap();
    std::fs::write(container.join("stats.jsonl"), "").unwrap();
    let out = report(&container.to_string_lossy(), "24h", "now");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&format!("no container directory in {}", container.display())),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
