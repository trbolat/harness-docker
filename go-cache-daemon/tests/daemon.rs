//! The daemon's threads and its disk tier, through the wire protocol.

mod support;

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use go_cache_daemon::store::OutputId;
use go_cache_daemon::wire::{CallError, Conn, Op, Request};
use support::{
    BINARY, Daemon, Scratch, close, command_line, connect, connect_from, daemon_flags_with, events_named, get, hello,
    log_events, older_client_turn, put, wait_until,
};

#[test]
fn the_stats_answer_carries_the_kernel_write_bytes() {
    let scratch = Scratch::new();
    // The kernel charges storage writes, so the disk tier must not sit on the tmpfs /tmp.
    let disk = Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")));
    let disk_dir = disk.path("disk");
    let daemon = Daemon::start(&scratch, &[("ram-max", "1"), ("ram-hard-max", "1"), ("disk-dir", &disk_dir)]);
    let before = daemon.stats().int("kernel_write_bytes").expect("kernel_write_bytes in the stats answer");
    let session = connect(&scratch);
    put(&session, 1, b"kernel write bytes");
    close(&session);
    let after = daemon.stats().int("kernel_write_bytes").expect("kernel_write_bytes in the stats answer");
    assert!(after > before, "{after} bytes written after {before}");
    daemon.shutdown();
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
    let watched =
        || ["watch_removed_worktrees", "worktree_dropped", "worktree_kept_shared"].map(|name| daemon.counter(name));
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

#[test]
fn an_idle_daemon_empties_its_ram_once_per_idle_period() {
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let daemon = Daemon::start(&scratch, &[("admit", "size_lt:100"), ("idle-shrink", "200ms")]);
    let session = connect(&scratch);
    put(&session, 1, &[b's'; 50]);
    put(&session, 2, &[b'l'; 500]);

    std::thread::sleep(Duration::from_millis(700));
    assert!(events_named(Path::new(&log), "idle_shrink").is_empty(), "an idle shrink while a client is connected");

    close(&session);
    let deadline = Instant::now() + Duration::from_secs(5);
    while events_named(Path::new(&log), "idle_shrink").is_empty() {
        assert!(Instant::now() < deadline, "no idle shrink: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(daemon.counter("ram_bytes"), 0);
    let shrinks = events_named(Path::new(&log), "idle_shrink");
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
    assert_eq!(events_named(Path::new(&log), "idle_shrink").len(), 1, "more than one shrink in one idle period");

    let next = connect(&scratch);
    assert!(!get(&next, 1).miss, "the admitted entry was not kept on disk");
    assert!(get(&next, 2).miss, "the unadmitted entry was not dropped");
    close(&next);
    let deadline = Instant::now() + Duration::from_secs(5);
    while events_named(Path::new(&log), "idle_shrink").len() < 2 {
        assert!(Instant::now() < deadline, "no second idle shrink: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(events_named(Path::new(&log), "idle_shrink").len(), 2);
    daemon.shutdown();
}

// A go command keeps the RAM paths of its run until it ends, so a restarted
// daemon must leave the earlier run's directories alone while such a client is
// alive.
#[test]
fn a_stale_run_directory_is_removed_once_no_older_client_is_alive() {
    let _turn = older_client_turn();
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
    assert!(events_named(Path::new(&log), "stale_ram_removed").is_empty());

    // A whole scan period passes with the client alive.
    std::thread::sleep(Duration::from_secs(12));
    assert!(ram.join("run-1").exists() && ram.join("o").exists());
    assert!(events_named(Path::new(&log), "stale_ram_removed").is_empty());

    client.kill().unwrap();
    client.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while events_named(Path::new(&log), "stale_ram_removed").len() < 2 {
        assert!(Instant::now() < deadline, "the stale directories were not removed: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(20));
    }

    let removed: BTreeSet<(String, i64)> = events_named(Path::new(&log), "stale_ram_removed")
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
fn stale_run_bytes_count_against_the_caps_until_the_directory_is_removed() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let ram = scratch.0.join("ram");
    std::fs::create_dir_all(ram.join("run-1/o")).unwrap();
    std::fs::write(ram.join("run-1/o/body"), [b'x'; 60]).unwrap();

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
    std::thread::sleep(Duration::from_millis(50));

    let daemon = Daemon::start(&scratch, &[("ram-max", "100"), ("ram-hard-max", "100")]);
    assert_eq!(daemon.counter("ram_bytes"), 60, "stale run bytes are not counted: {}", daemon.log());
    let session = connect(&scratch);
    put(&session, 1, &[b'a'; 60]);
    let spilled = get(&session, 1);
    assert!(!spilled.miss);
    assert!(
        Path::new(&spilled.disk_path).starts_with(scratch.0.join("disk")),
        "a body stayed in RAM beside the stale run: {}",
        spilled.disk_path
    );
    close(&session);

    client.kill().unwrap();
    client.wait().unwrap();
    wait_until("the stale run directory", Duration::from_secs(15), || {
        !ram.join("run-1").exists() && daemon.counter("ram_bytes") == 0
    });
    let session = connect(&scratch);
    put(&session, 2, &[b'b'; 60]);
    let after = get(&session, 2);
    assert!(!after.miss);
    assert!(
        Path::new(&after.disk_path).starts_with(scratch.0.join("ram")),
        "a body spilled after the stale run was gone: {}",
        after.disk_path
    );
    close(&session);
    daemon.shutdown();
}

#[test]
fn a_stale_file_directly_under_the_ram_directory_is_removed() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let ram = scratch.0.join("ram");
    std::fs::create_dir_all(&ram).unwrap();
    std::fs::write(ram.join("stray"), [b'x'; 40]).unwrap();

    let daemon = Daemon::start(&scratch, &[]);

    let removed: Vec<_> = events_named(Path::new(&log), "stale_ram_removed");
    assert_eq!(removed.len(), 1, "{}", daemon.log());
    assert_eq!(removed[0].string("dir").unwrap(), "stray");
    assert_eq!(removed[0].int("bytes").unwrap(), 40);
    assert!(!ram.join("stray").exists());
    assert!(!daemon.log().contains("remove stale RAM directory"), "{}", daemon.log());
    daemon.shutdown();
}

#[test]
fn a_restart_holds_disk_cleanup_while_an_older_client_is_alive() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let first = Daemon::start(&scratch, &[("flush-on-shutdown", "true")]);
    let session = connect(&scratch);
    put(&session, 1, b"abcd");
    put(&session, 2, b"efgh");
    close(&session);
    first.shutdown();
    let orphan = scratch.0.join("disk/o").join("03".repeat(32));
    std::fs::write(&orphan, b"orphan").unwrap();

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
    std::thread::sleep(Duration::from_millis(50));

    let daemon = Daemon::start(&scratch, &[("disk-max", "1")]);
    assert_eq!(daemon.counter("disk_entries"), 2, "restored bodies trimmed: {}", daemon.log());
    assert!(orphan.exists(), "orphan body removed while an older client is alive");

    let session = connect(&scratch);
    assert!(!get(&session, 1).miss, "restored entry missing: {}", daemon.log());
    close(&session);
    assert_eq!(daemon.counter("disk_entries"), 2, "a request trimmed the disk tier: {}", daemon.log());
    assert!(orphan.exists());

    client.kill().unwrap();
    client.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while daemon.counter("disk_entries") != 0 || orphan.exists() {
        assert!(Instant::now() < deadline, "disk cleanup did not resume: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon.shutdown();
}

#[test]
fn a_released_body_stays_on_disk_while_the_cleanup_is_held() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let log = scratch.path("log");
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
    std::thread::sleep(Duration::from_millis(50));

    let daemon = Daemon::start(&scratch, &[("ram-max", "1"), ("ram-hard-max", "1"), ("admit", "size_lt:1")]);
    let session = connect(&scratch);
    put(&session, 1, b"abcd");
    close(&session);
    let body = scratch.0.join("disk/o").join(OutputId([1; 32]).to_string());
    assert!(body.exists(), "the released body was deleted while cleanup was held: {}", daemon.log());

    client.kill().unwrap();
    client.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while body.exists() {
        assert!(Instant::now() < deadline, "the orphan body stayed after the hold ended: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon.shutdown();
}

#[test]
fn a_failed_orphan_scan_keeps_disk_cleanup_held_until_it_succeeds() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let log = scratch.path("log");
    let first = Daemon::start(&scratch, &[("flush-on-shutdown", "true")]);
    let session = connect(&scratch);
    put(&session, 1, b"abcd");
    close(&session);
    first.shutdown();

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
    std::thread::sleep(Duration::from_millis(50));

    let daemon = Daemon::start(&scratch, &[("disk-max", "1")]);
    assert_eq!(daemon.counter("disk_entries"), 1, "{}", daemon.log());
    let body_dir = scratch.0.join("disk/o");
    let saved = scratch.0.join("disk/o-saved");
    std::fs::rename(&body_dir, &saved).unwrap();
    std::fs::write(&body_dir, b"not a directory").unwrap();
    client.kill().unwrap();
    client.wait().unwrap();
    wait_until("the failed orphan scan", Duration::from_secs(15), || {
        daemon.log().contains("remove unreferenced disk bodies")
    });
    assert_eq!(daemon.counter("disk_entries"), 1, "cleanup hold cleared before the scan succeeded: {}", daemon.log());

    std::fs::remove_file(&body_dir).unwrap();
    std::fs::rename(&saved, &body_dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while daemon.counter("disk_entries") != 0 {
        assert!(Instant::now() < deadline, "the retry did not finish disk cleanup: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon.shutdown();
}

#[test]
fn an_accept_error_flushes_before_the_daemon_exits() {
    let scratch = Scratch::new();
    let flags = daemon_flags_with(&scratch, &[("flush-on-shutdown", "true")]);
    let log = scratch.path("daemon.log");
    let mut child = Command::new("bash")
        .args(["-c", "ulimit -n 30; exec \"$0\" \"$@\"", BINARY])
        .args(command_line("daemon", &flags))
        .stderr(Stdio::from(std::fs::File::create(&log).unwrap()))
        .spawn()
        .unwrap();
    wait_until("the socket", Duration::from_secs(5), || Path::new(&scratch.socket()).exists());
    let session = connect(&scratch);
    put(&session, 1, b"abcd");
    close(&session);

    let mut held = Vec::new();
    for _ in 0..40 {
        if let Ok(mut stream) = UnixStream::connect(scratch.socket()) {
            let _ = stream.write_all(hello().encode().as_bytes());
            held.push(stream);
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    drop(held);

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("daemon still running: {}", std::fs::read_to_string(&log).unwrap());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(1), "{}", std::fs::read_to_string(&log).unwrap());
    let body = scratch.0.join("disk/o").join(OutputId([1; 32]).to_string());
    assert_eq!(std::fs::read(&body).unwrap(), b"abcd", "the daemon exited without flushing");
    let exits: Vec<_> = events_named(Path::new(&scratch.path("log")), "exit")
        .into_iter()
        .filter(|e| e.string("src").unwrap() == "daemon")
        .collect();
    assert_eq!(exits.len(), 1, "{}", std::fs::read_to_string(&log).unwrap());
    assert_eq!(exits[0].int("flushed_entries").unwrap(), 1);
    assert!(exits[0].int("flushed_bytes").unwrap() >= 4);
}

#[test]
fn a_client_falls_back_when_connecting_exceeds_the_deadline() {
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn listen(fd: i32, backlog: i32) -> i32;
    }

    let scratch = Scratch::new();
    let listener = UnixListener::bind(scratch.socket()).unwrap();
    assert_eq!(unsafe { listen(listener.as_raw_fd(), 1) }, 0);
    let mut fillers = Vec::new();
    for _ in 0..16 {
        let socket = scratch.socket();
        fillers.push(std::thread::spawn(move || UnixStream::connect(socket)));
    }
    std::thread::sleep(Duration::from_millis(50));

    let start = Instant::now();
    let mut child = Command::new(BINARY)
        .args([
            "client",
            "--socket",
            &scratch.socket(),
            "--fallback-dir",
            &scratch.path("fallback"),
            "--rpc-timeout",
            "300ms",
            "--log-dir",
            &scratch.path("log"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the client hung on connect for {:?}", start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let output = child.wait_with_output().unwrap();
    assert!(status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    let fallbacks = events_named(Path::new(&scratch.path("log")), "fallback");
    assert_eq!(fallbacks.len(), 1);
    assert_eq!(fallbacks[0].string("reason").unwrap(), "rpc_timeout");
    assert_eq!(fallbacks[0].string("op").unwrap(), "hello");
    drop(listener);
    for filler in fillers {
        let _ = filler.join();
    }
}

#[test]
fn a_refused_hello_logs_no_fallback_event() {
    let scratch = Scratch::new();
    let listener = UnixListener::bind(scratch.socket()).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let request = go_cache_daemon::json::parse(line.trim_end()).unwrap();
        let mut response = go_cache_daemon::json::Object::new();
        response.int("ID", request.int("ID").unwrap());
        response.string("Err", "busy");
        writeln!(writer, "{}", response.finish()).unwrap();
        writer.flush().unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
    });
    let mut child = Command::new(BINARY)
        .args([
            "client",
            "--socket",
            &scratch.socket(),
            "--fallback-dir",
            &scratch.path("fallback"),
            "--rpc-timeout",
            "5s",
            "--log-dir",
            &scratch.path("log"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    let output_id = [7u8; 32];
    let id_text = go_cache_daemon::base64::encode(&output_id);
    writeln!(
        input,
        "{{\"ID\":1,\"Command\":\"put\",\"ActionID\":\"{id_text}\",\"OutputID\":\"{id_text}\",\"BodySize\":5}}"
    )
    .unwrap();
    writeln!(input, "\"aGVsbG8=\"").unwrap();
    input.flush().unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    let reply = go_cache_daemon::json::parse(line.trim_end()).unwrap();
    writeln!(input, "{{\"ID\":2,\"Command\":\"close\"}}").unwrap();
    input.flush().unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    drop(input);
    let finished = child.wait_with_output().unwrap();
    server.join().unwrap();

    assert!(finished.status.success(), "{}", String::from_utf8_lossy(&finished.stderr));
    let stored = PathBuf::from(reply.string("DiskPath").unwrap());
    assert_eq!(std::fs::read(stored).unwrap(), b"hello");
    let log_dir = scratch.path("log");
    let log = Path::new(&log_dir);
    let fallbacks = if log.exists() { events_named(log, "fallback") } else { Vec::new() };
    assert!(fallbacks.is_empty(), "{fallbacks:?}");
}

#[test]
fn worktree_drop_reports_a_failed_worktree_log_removal_and_exits_non_zero() {
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("ram-max", "1"), ("ram-hard-max", "1")]);
    let root = scratch.path("dead");
    std::fs::create_dir(&root).unwrap();
    let session = connect_from(&scratch, &root);
    put(&session, 1, b"abcd");
    close(&session);
    let log_dir = scratch.0.join("disk/w");
    assert_eq!(std::fs::read_dir(&log_dir).unwrap().count(), 1);
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

    let out = Command::new(BINARY)
        .args(["worktree-drop", "--socket", &scratch.socket(), "forget-worktree", &root])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("remove worktree log"), "{out:?}");
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(BINARY)
        .args(["worktree-drop", "--socket", &scratch.socket(), "forget-worktree", &root])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"dropped\":1"), "{out:?}");
    assert_eq!(std::fs::read_dir(&log_dir).unwrap().count(), 0);
    daemon.shutdown();
}

#[test]
fn the_watcher_logs_a_failed_worktree_forget_and_retries() {
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("ram-max", "1"), ("ram-hard-max", "1"), ("watch-worktrees", "5ms")]);
    let root = scratch.path("dead");
    std::fs::create_dir(&root).unwrap();
    let session = connect_from(&scratch, &root);
    put(&session, 1, b"abcd");
    close(&session);
    let log_dir = scratch.0.join("disk/w");
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::remove_dir(&root).unwrap();

    wait_until("a logged forget error", Duration::from_secs(5), || daemon.log().contains("forget worktree"));
    assert_eq!(daemon.counter("worktree_dropped"), 0);
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    wait_until("the retried forget", Duration::from_secs(5), || {
        daemon.counter("worktree_dropped") == 1 && daemon.counter("disk_entries") == 0
    });
    daemon.shutdown();
}

#[test]
fn fallback_files_are_removed_at_start_and_on_the_ten_second_pass() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let fallback = scratch.0.join("fallback");
    std::fs::create_dir_all(&fallback).unwrap();
    std::fs::write(fallback.join("old"), b"old").unwrap();
    std::thread::sleep(Duration::from_millis(20));

    let daemon = Daemon::start(&scratch, &[]);
    assert!(!fallback.join("old").exists(), "a fallback file survived the daemon start");

    std::fs::write(fallback.join("fresh"), b"fresh").unwrap();
    wait_until("the fallback file from this run", Duration::from_secs(12), || !fallback.join("fresh").exists());
    daemon.shutdown();
}

#[test]
fn fallback_files_stay_while_an_older_client_is_alive() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let fallback = scratch.0.join("fallback");
    std::fs::create_dir_all(&fallback).unwrap();
    std::fs::write(fallback.join("old"), b"old").unwrap();
    std::thread::sleep(Duration::from_millis(20));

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
            &scratch.path("log"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _stdin = client.stdin.take().unwrap();
    let (_held, _) = holding.accept().unwrap();
    std::thread::sleep(Duration::from_millis(50));

    let daemon = Daemon::start(&scratch, &[]);
    assert!(fallback.join("old").exists(), "removed while an older client is alive");

    client.kill().unwrap();
    client.wait().unwrap();
    wait_until("the old fallback file after the client ended", Duration::from_secs(12), || {
        !fallback.join("old").exists()
    });
    daemon.shutdown();
}

fn publish_fallback(scratch: &Scratch, output_id: [u8; 32], body: &[u8]) -> String {
    let mut child = Command::new(BINARY)
        .args([
            "client",
            "--socket",
            &scratch.path("missing.sock"),
            "--fallback-dir",
            &scratch.path("fallback"),
            "--rpc-timeout",
            "500ms",
            "--log-dir",
            &scratch.path("log"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    let id_text = go_cache_daemon::base64::encode(&output_id);
    writeln!(
        input,
        "{{\"ID\":1,\"Command\":\"put\",\"ActionID\":\"{id_text}\",\"OutputID\":\"{id_text}\",\"BodySize\":{}}}",
        body.len()
    )
    .unwrap();
    writeln!(input, "\"{}\"", go_cache_daemon::base64::encode(body)).unwrap();
    input.flush().unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    let reply = go_cache_daemon::json::parse(line.trim_end()).unwrap();
    writeln!(input, "{{\"ID\":2,\"Command\":\"close\"}}").unwrap();
    input.flush().unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    reply.string("DiskPath").unwrap()
}

#[test]
fn fallback_bodies_of_two_clients_use_different_names() {
    let scratch = Scratch::new();
    let output_id = [7u8; 32];
    let first = publish_fallback(&scratch, output_id, b"hello");
    let second = publish_fallback(&scratch, output_id, b"hello");

    assert_ne!(first, second, "two client processes published under the same fallback name");
    assert_eq!(std::fs::read(&first).unwrap(), b"hello");
    assert_eq!(std::fs::read(&second).unwrap(), b"hello");
}

#[test]
fn fallback_files_of_this_run_stay_while_a_client_is_alive() {
    let _turn = older_client_turn();
    let scratch = Scratch::new();
    let fallback = scratch.0.join("fallback");
    std::fs::create_dir_all(&fallback).unwrap();
    let daemon = Daemon::start(&scratch, &[]);
    std::thread::sleep(Duration::from_millis(20));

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
            &scratch.path("log"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _stdin = client.stdin.take().unwrap();
    let (_held, _) = holding.accept().unwrap();
    std::fs::write(fallback.join("fresh"), b"fresh").unwrap();

    std::thread::sleep(Duration::from_secs(12));
    assert!(fallback.join("fresh").exists(), "removed while a client of this run is alive: {}", daemon.log());

    client.kill().unwrap();
    client.wait().unwrap();
    wait_until("the fallback file after the client ended", Duration::from_secs(12), || {
        !fallback.join("fresh").exists()
    });
    daemon.shutdown();
}

#[test]
fn a_call_deadline_earlier_than_the_rpc_timeout_wakes_the_watcher() {
    let scratch = Scratch::new();
    let listener = UnixListener::bind(scratch.socket()).unwrap();
    let conn = Conn::dial(Path::new(&scratch.socket()), Some(Duration::from_secs(2))).unwrap();
    // Let the watcher fall asleep with nothing pending, as it does right after a dial.
    std::thread::sleep(Duration::from_millis(50));
    let deadline = Instant::now() + Duration::from_millis(200);
    let start = Instant::now();
    let failure = conn.ask_before(Request { op: Op::Hello, ..Default::default() }, Some(deadline)).unwrap_err();
    assert!(matches!(failure, CallError::TimedOut(_)), "{failure:?}");
    assert!(start.elapsed() < Duration::from_secs(1), "the earlier deadline took {:?}", start.elapsed());
    drop(listener);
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

#[test]
fn the_watcher_forgets_a_restored_worktree_without_a_hello() {
    let scratch = Scratch::new();
    let root = scratch.path("worktree");
    std::fs::create_dir(&root).unwrap();
    let first = Daemon::start(&scratch, &[("flush-on-shutdown", "true")]);
    let session = connect_from(&scratch, &root);
    put(&session, 1, b"abcd");
    close(&session);
    first.shutdown();

    let daemon = Daemon::start(&scratch, &[("watch-worktrees", "5ms")]);
    assert_eq!(daemon.counter("disk_entries"), 1, "{}", daemon.log());
    std::fs::remove_dir(&root).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.counter("worktree_dropped") != 1 || daemon.counter("disk_entries") != 0 {
        assert!(Instant::now() < deadline, "the restored worktree was not forgotten: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    daemon.shutdown();
}
