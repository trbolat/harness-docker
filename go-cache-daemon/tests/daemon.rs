//! The daemon's threads and its disk tier, through the wire protocol.

mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use go_cache_daemon::store::OutputId;
use go_cache_daemon::wire::{Conn, Hello, Op, Request, Response};
use support::{Daemon, Scratch, log_events};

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
