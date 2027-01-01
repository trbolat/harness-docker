//! The supervisor: restart policy, stops and its event log.

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use go_cache_daemon::json::Value;
use go_cache_daemon::wire::{Conn, Hello, Op, Request, Response};
use support::{
    BINARY, SIGINT, SIGKILL, SIGTERM, Scratch, Supervisor, command_line, daemon_flags_with, log_events, log_stats,
    send_signal,
};

fn events(log_dir: &str, src: &str, name: &str) -> Vec<Value> {
    log_events(Path::new(log_dir))
        .into_iter()
        .filter(|event| event.string("src").unwrap() == src && event.string("event").unwrap() == name)
        .collect()
}

fn daemon_pid(log_dir: &str) -> i64 {
    events(log_dir, "daemon", "start").last().expect("a daemon start event").int("pid").unwrap()
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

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

fn get(connection: &(Conn, String), name: u8) -> Response {
    connection.0.ask(Request { op: Op::Get, action_id: vec![name; 32], ..Default::default() }).unwrap()
}

fn close(connection: &(Conn, String)) {
    connection.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();
}

#[test]
fn every_exit_of_the_daemon_is_logged_and_restarted() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let supervisor = Supervisor::start(&scratch, &[]);

    let first = daemon_pid(&log);
    send_signal(first, SIGKILL).unwrap();
    wait_until("daemon_exit after SIGKILL", || events(&log, "supervisor", "daemon_exit").len() == 1);
    let exits = events(&log, "supervisor", "daemon_exit");
    assert_eq!(exits[0].int("daemon_pid").unwrap(), first);
    assert_eq!(exits[0].int("signal").unwrap(), 9);
    assert_eq!(exits[0].field("code"), None);
    assert!(exits[0].float("uptime_seconds").unwrap() >= 0.0);

    wait_until("first restart", || events(&log, "supervisor", "daemon_restart").len() == 1);
    let restarts = events(&log, "supervisor", "daemon_restart");
    assert_eq!((restarts[0].int("attempt").unwrap(), restarts[0].int("delay_seconds").unwrap()), (1, 1));
    supervisor.wait_for_daemon();
    let second = daemon_pid(&log);
    assert_ne!(second, first);
    assert_eq!(restarts[0].int("daemon_pid").unwrap(), second);

    let out = supervisor.control("shutdown");
    assert!(out.status.success(), "shutdown: {out:?}\n{}", supervisor.log());
    wait_until("daemon_exit after shutdown", || events(&log, "supervisor", "daemon_exit").len() == 2);
    let exits = events(&log, "supervisor", "daemon_exit");
    assert_eq!(exits[1].int("daemon_pid").unwrap(), second);
    assert_eq!(exits[1].int("code").unwrap(), 0);
    assert_eq!(exits[1].field("signal"), None);

    wait_until("second restart", || events(&log, "supervisor", "daemon_restart").len() == 2);
    let restarts = events(&log, "supervisor", "daemon_restart");
    assert_eq!((restarts[1].int("attempt").unwrap(), restarts[1].int("delay_seconds").unwrap()), (2, 2));
    supervisor.wait_for_daemon();
    let third = daemon_pid(&log);
    assert_ne!(third, second);
    assert_eq!(restarts[1].int("daemon_pid").unwrap(), third);

    supervisor.send_signal(SIGTERM);
    let status = supervisor.wait();
    assert!(status.success(), "supervisor exit {status}");
}

#[test]
fn a_stop_reaches_the_daemon_and_ends_the_supervisor() {
    for (signum, name) in [(SIGTERM, "SIGTERM"), (SIGINT, "SIGINT")] {
        let scratch = Scratch::new();
        let log = scratch.path("log");
        let supervisor = Supervisor::start(&scratch, &[("flush-on-shutdown", "true")]);
        let session = connect(&scratch);
        put(&session, 1, b"hello");
        close(&session);

        supervisor.send_signal(signum);
        let status = supervisor.wait();
        assert!(status.success(), "{name}: supervisor exit {status}");

        let daemon_exit = events(&log, "daemon", "exit");
        assert_eq!(daemon_exit.len(), 1, "{name}");
        assert_eq!(daemon_exit[0].int("flushed_entries").unwrap(), 1, "{name}");
        let exits = events(&log, "supervisor", "daemon_exit");
        assert_eq!(exits.len(), 1, "{name}");
        assert_eq!(exits[0].int("code").unwrap(), 0, "{name}");
        assert_eq!(exits[0].field("signal"), None, "{name}");
        let supervisor_exit = events(&log, "supervisor", "exit");
        assert_eq!(supervisor_exit.len(), 1, "{name}");
        assert_eq!(supervisor_exit[0].int("signal").unwrap(), i64::from(signum), "{name}");
        assert!(events(&log, "supervisor", "daemon_restart").is_empty(), "{name}");
    }
}

#[test]
fn a_stop_of_the_whole_process_group_restarts_nothing() {
    for _ in 0..10 {
        let scratch = Scratch::new();
        let log = scratch.path("log");
        let supervisor = Supervisor::start(&scratch, &[]);
        supervisor.signal_group(SIGTERM);
        let status = supervisor.wait();
        assert!(status.success(), "supervisor exit {status}");
        assert!(events(&log, "supervisor", "daemon_restart").is_empty());
    }
}

#[test]
fn a_stop_during_the_pause_starts_no_daemon() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let supervisor = Supervisor::start(&scratch, &[]);
    let pid = daemon_pid(&log);
    send_signal(pid, SIGKILL).unwrap();
    wait_until("daemon_exit", || events(&log, "supervisor", "daemon_exit").len() == 1);

    supervisor.send_signal(SIGTERM);
    let status = supervisor.wait();
    assert!(status.success(), "supervisor exit {status}");
    assert_eq!(events(&log, "daemon", "start").len(), 1);
    assert!(events(&log, "supervisor", "daemon_restart").is_empty());
}

#[test]
fn a_daemon_that_cannot_start_is_tried_again() {
    let holder = Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")));
    let link = holder.0.join("go-cache-daemon");
    std::fs::hard_link(BINARY, &link).unwrap();
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let supervisor = Supervisor::start_at(&scratch, &link, &[]);
    let pid = daemon_pid(&log);

    std::fs::remove_file(&link).unwrap();
    send_signal(pid, SIGKILL).unwrap();
    wait_until("daemon_start_failed", || events(&log, "supervisor", "daemon_start_failed").len() == 1);
    let failures = events(&log, "supervisor", "daemon_start_failed");
    assert!(!failures[0].string("error").unwrap().is_empty());

    std::fs::hard_link(BINARY, &link).unwrap();
    supervisor.wait_for_daemon();
    supervisor.send_signal(SIGTERM);
    let status = supervisor.wait();
    assert!(status.success(), "supervisor exit {status}");
}

#[test]
fn an_unusable_log_directory_stops_the_supervisor() {
    let scratch = Scratch::new();
    let file = scratch.path("file");
    std::fs::write(&file, "x").unwrap();
    let log_dir = format!("{file}/log");
    let flags = daemon_flags_with(&scratch, &[("log-dir", log_dir.as_str())]);
    let out = Command::new(BINARY).args(command_line("supervise", &flags)).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("log directory:"), "{stderr}");
    assert!(!PathBuf::from(scratch.socket()).exists());
}

#[test]
fn the_report_reads_what_a_supervised_daemon_wrote() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let supervisor =
        Supervisor::start(&scratch, &[("ram-max", "100"), ("ram-hard-max", "150"), ("stats-interval", "100ms")]);
    let session = connect(&scratch);
    for name in 1..=4u8 {
        put(&session, name, &[b'x'; 60]);
    }
    assert!(!get(&session, 1).miss);
    assert!(get(&session, 99).miss);
    close(&session);
    wait_until("stats line with the gets", || {
        log_stats(Path::new(&log)).last().is_some_and(|line| line.int("misses").unwrap() >= 1)
    });

    let pid = daemon_pid(&log);
    send_signal(pid, SIGKILL).unwrap();
    wait_until("daemon_exit", || events(&log, "supervisor", "daemon_exit").len() == 1);
    wait_until("restart", || events(&log, "supervisor", "daemon_restart").len() == 1);
    supervisor.wait_for_daemon();
    supervisor.send_signal(SIGTERM);
    let status = supervisor.wait();
    assert!(status.success(), "supervisor exit {status}");

    let out =
        Command::new(BINARY).args(["report", "--log-dir", &log, "--since", "1h", "--until", "now"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(report.contains("  restarts          1\n"), "{report}");
    assert!(report.contains("  daemon exits      2 (code 0: 1, signal 9: 1)\n"), "{report}");
    assert!(report.contains("  hard cap reached  1\n"), "{report}");
    assert!(report.contains("  stale RAM removed 1 ("), "{report}");
    assert!(report.contains("(episodes: 1,"), "{report}");
    assert!(report.contains("2 gets"), "{report}");
    assert!(report.contains("  malformed lines   0\n"), "{report}");
}
