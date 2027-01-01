//! The daemon's threads and its disk tier, through the wire protocol.

mod support;

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use go_cache_daemon::store::OutputId;
use go_cache_daemon::wire::{CallError, Conn, Hello, Op, Request, Response};
use support::{BINARY, Daemon, Scratch, log_events};

fn hello_from(worktree: &str) -> Request {
    let hello = Hello { pid: 7, cwd: worktree.into(), worktree: worktree.into(), session: "session".into() };
    Request { op: Op::Hello, hello: Some(hello), ..Default::default() }
}

fn hello() -> Request {
    hello_from("/w")
}

fn connect(scratch: &Scratch) -> (Conn, String) {
    connect_from(scratch, "/w")
}

fn connect_from(scratch: &Scratch, worktree: &str) -> (Conn, String) {
    let conn = Conn::dial(Path::new(&scratch.socket()), None).unwrap();
    let tmp_dir = conn.ask(hello_from(worktree)).unwrap().tmp_dir;
    (conn, tmp_dir)
}

fn close(connection: &(Conn, String)) {
    connection.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();
}

fn put(connection: &(Conn, String), name: u8, body: &[u8]) {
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

fn get(connection: &(Conn, String), name: u8) -> Response {
    connection.0.ask(Request { op: Op::Get, action_id: vec![name; 32], ..Default::default() }).unwrap()
}

#[test]
fn a_slow_request_does_not_delay_the_others_of_its_connection() {
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("inject-delay", "200ms")]);
    let session = connect(&scratch);
    let (sender, receiver) = std::sync::mpsc::channel();

    let start = Instant::now();
    for name in 0..100 {
        let sender = sender.clone();
        let request = Request { op: Op::Get, action_id: vec![name; 32], ..Default::default() };
        session.0.call(request, move |reply| sender.send(reply.map(|r| r.miss)).unwrap());
    }
    for _ in 0..100 {
        assert_eq!(receiver.recv().unwrap(), Ok(true));
    }
    session.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();

    assert!(start.elapsed() < Duration::from_secs(2), "{:?} for 100 gets of 200ms", start.elapsed());
    daemon.shutdown();
}

#[test]
fn a_close_is_answered_after_the_requests_before_it() {
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("inject-delay", "100ms")]);
    let session = connect(&scratch);
    let (sender, receiver) = std::sync::mpsc::channel();

    let (answered, close) = (sender.clone(), sender);
    let get = Request { op: Op::Get, action_id: vec![1; 32], ..Default::default() };
    session.0.call(get, move |_| answered.send("get").unwrap());
    session.0.call(Request { op: Op::Close, ..Default::default() }, move |_| close.send("close").unwrap());

    assert_eq!([receiver.recv().unwrap(), receiver.recv().unwrap()], ["get", "close"]);
    daemon.shutdown();
}

// A client that vanishes with a request still being answered must not leave that
// request's pin behind.
#[test]
fn a_dropped_client_ends_only_after_its_requests() {
    let scratch = Scratch::new();
    let changed = [("inject-delay", "100ms"), ("ram-max", "100"), ("ram-hard-max", "100")];
    let daemon = Daemon::start(&scratch, &changed);
    let first = connect(&scratch);
    put(&first, 1, &[b'x'; 60]);
    first.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();

    let mut vanishing = UnixStream::connect(scratch.socket()).unwrap();
    vanishing.write_all(hello().encode().as_bytes()).unwrap();
    // Read first: a reply the daemon cannot write would end the connection
    // before it read the get.
    let mut greeting = String::new();
    BufReader::new(vanishing.try_clone().unwrap()).read_line(&mut greeting).unwrap();
    let get = Request { id: 1, op: Op::Get, action_id: vec![1; 32], ..Default::default() };
    vanishing.write_all(get.encode().as_bytes()).unwrap();
    drop(vanishing);
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.counter("clients_total") < 2 || daemon.counter("clients_live") > 0 {
        assert!(Instant::now() < deadline, "the session did not end: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }

    let next = connect(&scratch);
    put(&next, 2, &[b'y'; 60]);
    next.0.ask(Request { op: Op::Close, ..Default::default() }).unwrap();

    assert_eq!(daemon.counter("spill_bytes"), 0, "the first body is still pinned");
    assert!(daemon.log().contains("client dropped without close"));
    daemon.shutdown();
}

// A go command waits for the answer to its close, so that answer must not wait
// for the trim's write-back, which a stopping daemon must still finish.
#[test]
fn a_close_is_answered_before_the_write_back_finishes() {
    let scratch = Scratch::new();
    let changed = [("ram-max", "100"), ("ram-hard-max", "1000"), ("inject-write-back-delay", "1s")];
    let daemon = Daemon::start(&scratch, &changed);
    let session = connect(&scratch);
    put(&session, 1, &[b'x'; 60]);
    put(&session, 2, &[b'y'; 60]);

    close(&session);

    assert_eq!(
        (daemon.counter("ram_bytes"), daemon.counter("disk_bytes")),
        (120, 0),
        "the close waited for the write-back"
    );
    daemon.shutdown();
    let evicted = scratch.0.join("disk/o").join(OutputId([1; 32]).to_string());
    assert_eq!(std::fs::read(evicted).unwrap(), [b'x'; 60], "the write-back did not finish before the daemon stopped");
}

#[test]
fn the_watcher_forgets_a_removed_worktree_once_nobody_is_in_it() {
    let interval = Duration::from_millis(5);
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("watch-worktrees", "5ms")]);
    let (dead, live) = (scratch.path("dead"), scratch.path("live"));
    std::fs::create_dir(&dead).unwrap();
    std::fs::create_dir(&live).unwrap();
    let watched = || ["watch_removed_worktrees", "hint_dropped", "hint_kept_shared"].map(|name| daemon.counter(name));
    let first = connect_from(&scratch, &dead);
    put(&first, 1, b"dead only");
    put(&first, 2, b"shared");
    let other = connect_from(&scratch, &live);
    get(&other, 2);
    close(&other);

    std::fs::remove_dir(&dead).unwrap();
    std::thread::sleep(20 * interval);
    assert_eq!(watched(), [0, 0, 0], "with a connection from the removed root");
    close(&first);

    let deadline = Instant::now() + Duration::from_secs(5);
    while watched() != [1, 1, 1] {
        assert!(Instant::now() < deadline, "after the last connection: {:?}", watched());
        std::thread::sleep(interval);
    }
    // The root that stayed is looked at on every tick and left alone.
    std::thread::sleep(20 * interval);
    assert_eq!(watched(), [1, 1, 1]);
    let next = connect_from(&scratch, &live);
    assert!(get(&next, 1).miss && !get(&next, 2).miss);
    close(&next);
    daemon.shutdown();
    let dropped: Vec<_> = log_events(Path::new(&scratch.path("log")))
        .into_iter()
        .filter(|event| event.string("event").unwrap() == "worktree_drop")
        .collect();
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].string("root").unwrap(), dead);
    assert_eq!((dropped[0].int("entries").unwrap(), dropped[0].int("bytes").unwrap()), (1, 9));
}

fn idle_shrinks(log: &Path) -> Vec<go_cache_daemon::json::Value> {
    log_events(log).into_iter().filter(|event| event.string("event").unwrap() == "idle_shrink").collect()
}

#[test]
fn an_idle_daemon_empties_its_ram_once_per_idle_period() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let daemon = Daemon::start(&scratch, &[("admit", "size_lt:100"), ("idle-shrink", "200ms")]);
    let session = connect(&scratch);
    put(&session, 1, &[b's'; 50]);
    put(&session, 2, &[b'l'; 500]);

    std::thread::sleep(Duration::from_millis(700));
    assert!(idle_shrinks(Path::new(&log)).is_empty(), "an idle shrink while a client is connected");

    close(&session);
    let deadline = Instant::now() + Duration::from_secs(5);
    while idle_shrinks(Path::new(&log)).is_empty() {
        assert!(Instant::now() < deadline, "no idle shrink: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(daemon.counter("ram_bytes"), 0);
    let shrinks = idle_shrinks(Path::new(&log));
    assert_eq!(shrinks.len(), 1);
    assert_eq!(
        (
            shrinks[0].int("entries_written").unwrap(),
            shrinks[0].int("entries_dropped").unwrap(),
            shrinks[0].int("bytes_dropped").unwrap(),
        ),
        (1, 1, 500)
    );
    assert!(shrinks[0].int("bytes_written").unwrap() > 0);

    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(idle_shrinks(Path::new(&log)).len(), 1, "more than one shrink in one idle period");

    let next = connect(&scratch);
    assert!(!get(&next, 1).miss, "the admitted entry was not kept on disk");
    assert!(get(&next, 2).miss, "the unadmitted entry was not dropped");
    close(&next);
    let deadline = Instant::now() + Duration::from_secs(5);
    while idle_shrinks(Path::new(&log)).len() < 2 {
        assert!(Instant::now() < deadline, "no second idle shrink: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(idle_shrinks(Path::new(&log)).len(), 2);
    daemon.shutdown();
}

fn stale_removals(log: &Path) -> Vec<go_cache_daemon::json::Value> {
    log_events(log).into_iter().filter(|event| event.string("event").unwrap() == "stale_ram_removed").collect()
}

// A go command keeps the RAM paths of its run until it ends, so a restarted
// daemon must leave the earlier run's directories alone while such a client is
// alive.
#[test]
fn a_stale_run_directory_is_removed_once_no_older_client_is_alive() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let ram = scratch.0.join("ram");
    std::fs::create_dir_all(ram.join("run-1/o")).unwrap();
    std::fs::write(ram.join("run-1/o/body"), [b'x'; 100]).unwrap();
    std::fs::create_dir_all(ram.join("o")).unwrap();
    std::fs::write(ram.join("o/body"), [b'y'; 40]).unwrap();

    let holding = UnixListener::bind(scratch.path("hold.sock")).unwrap();
    let mut client = Command::new(BINARY)
        .args([
            "client",
            "--socket",
            &scratch.path("hold.sock"),
            "--fallback-dir",
            &scratch.path("fallback"),
            "--rpc-timeout",
            "5s",
            "--log-dir",
            &log,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _stdin = client.stdin.take().unwrap();
    let (_held, _) = holding.accept().unwrap();
    // The daemon counts a client whose start tick is not later than its own as
    // older; ticks are coarse, so let the clock move on before it starts.
    std::thread::sleep(Duration::from_millis(50));

    let daemon = Daemon::start(&scratch, &[]);
    assert!(ram.join("run-1").exists() && ram.join("o").exists());
    assert!(stale_removals(Path::new(&log)).is_empty());

    // A whole scan period passes with the client alive.
    std::thread::sleep(Duration::from_secs(12));
    assert!(ram.join("run-1").exists() && ram.join("o").exists());
    assert!(stale_removals(Path::new(&log)).is_empty());

    client.kill().unwrap();
    client.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while stale_removals(Path::new(&log)).len() < 2 {
        assert!(Instant::now() < deadline, "the stale directories were not removed: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(20));
    }

    let removed: BTreeSet<(String, i64)> = stale_removals(Path::new(&log))
        .into_iter()
        .map(|event| (event.string("dir").unwrap(), event.int("bytes").unwrap()))
        .collect();
    assert_eq!(removed, BTreeSet::from([("run-1".to_owned(), 100), ("o".to_owned(), 40)]));
    assert!(!ram.join("run-1").exists() && !ram.join("o").exists());
    let left: Vec<_> =
        std::fs::read_dir(&ram).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].starts_with("run-"), "{left:?}");
    daemon.shutdown();
}

#[test]
fn a_silent_daemon_times_out_and_a_closed_one_is_lost() {
    let scratch = Scratch::new();
    let listener = UnixListener::bind(scratch.socket()).unwrap();
    let conn = Conn::dial(Path::new(&scratch.socket()), Some(Duration::from_millis(200))).unwrap();
    let huge = Request { op: Op::Put, tmp_path: "x".repeat(4 << 20), ..Default::default() };
    let failure = conn.ask(huge).unwrap_err();
    assert!(matches!(failure, CallError::TimedOut(_)), "{failure:?}");
    drop(listener);
    drop(conn);

    let scratch = Scratch::new();
    let listener = UnixListener::bind(scratch.socket()).unwrap();
    let conn = Conn::dial(Path::new(&scratch.socket()), None).unwrap();
    let (stream, _) = listener.accept().unwrap();
    drop(stream);
    let request = Request { op: Op::Get, action_id: vec![1; 32], ..Default::default() };
    let failure = conn.ask(request).unwrap_err();
    assert!(matches!(failure, CallError::Lost(_)), "{failure:?}");
}
