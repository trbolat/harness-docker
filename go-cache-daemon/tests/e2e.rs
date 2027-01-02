//! The real go command against the daemon through the client. The tests take
//! turns, so their caches never add up in /tmp.

mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use support::{
    BINARY, Daemon, SIGKILL, SIGTERM, Scratch, Supervisor, command_line, daemon_flags, events_named, log_events,
    scratch_root, send_signal, wait_until,
};

/// The warning a client prints once when it builds without the daemon.
const DEGRADED: &str = "without the daemon's cache";

const MODULE: [(&str, &str); 3] = [
    ("go.mod", "module scratch\n\ngo 1.24\n"),
    (
        "main.go",
        "package main\n\nimport (\n\t\"fmt\"\n\n\t\"scratch/lib\"\n)\n\nfunc main() {\n\tfmt.Println(lib.Render(\"example\"))\n}\n",
    ),
    (
        "lib/lib.go",
        "package lib\n\nimport (\n\t\"encoding/json\"\n\t\"net/url\"\n)\n\nfunc Render(host string) (string, error) {\n\tdata, err := json.Marshal(url.URL{Scheme: \"http\", Host: host})\n\treturn string(data), err\n}\n",
    ),
];

struct Fixture {
    module: PathBuf,
    /// The module built with the default cache.
    reference: Vec<u8>,
}

/// The module is a few small files, which stay under /tmp after the run.
fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let root = scratch_root().join("module");
        // The go command does not index a file modified within the last two
        // seconds, so a fresh one makes a later build ask for keys the first
        // build never put.
        let old = SystemTime::now() - Duration::from_secs(60);
        for (name, text) in MODULE {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
        }
        let scratch = Scratch::new();
        let out = go_build(&root, &scratch.path("reference"), &scratch.path("default-cache"), "");
        assert!(out.status.success(), "{out:?}");
        let reference = std::fs::read(scratch.path("reference")).unwrap();
        Fixture { module: root, reference }
    })
}

fn go_build(module: &PathBuf, binary: &str, cache: &str, program: &str) -> Output {
    Command::new("go")
        .args(["build", "-o", binary, "."])
        .current_dir(module)
        .env("PWD", module)
        .envs([("GOCACHE", cache), ("GOCACHEPROG", program), ("GOFLAGS", ""), ("GOPROXY", "off")])
        .output()
        .unwrap()
}

fn client_program(client: &str, scratch: &Scratch) -> String {
    format!(
        "{client} client --socket {} --fallback-dir {} --rpc-timeout 30s --log-dir {}",
        scratch.socket(),
        scratch.path("fallback"),
        scratch.path("log")
    )
}

/// Builds the module through a client and returns what the go command printed.
fn build(client: &str, scratch: &Scratch, binary: &str, extra: &str) -> (bool, String) {
    let program = format!("{} {extra}", client_program(client, scratch));
    let out = go_build(&fixture().module, &scratch.path(binary), &scratch.path("gocache"), &program);
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), text)
}

fn assert_reference(scratch: &Scratch, binary: &str) {
    let built = std::fs::read(scratch.path(binary)).unwrap();
    assert!(built == fixture().reference, "{binary} differs from the default-cache build");
}

fn must_build(client: &str, scratch: &Scratch, binary: &str) -> String {
    let (ok, out) = build(client, scratch, binary, "");
    assert!(ok, "go build: {out}");
    assert_reference(scratch, binary);
    out
}

fn histogram_total(value: &go_cache_daemon::json::Value) -> i64 {
    let go_cache_daemon::json::Value::Array(buckets) = value else {
        panic!("not a histogram: {value:?}");
    };
    buckets.iter().map(|bucket| bucket.int("n").unwrap()).sum()
}

fn take_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    fixture();
    turn
}

#[test]
fn the_second_build_is_served_from_the_cache() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let running = Daemon::start(&scratch, &[]);
    assert_eq!(must_build(BINARY, &scratch, "first"), "");
    let before = [running.counter("gets"), running.counter("hits_ram"), running.counter("misses")];
    assert_eq!(must_build(BINARY, &scratch, "second"), "");
    let [gets, hits, misses] = ["gets", "hits_ram", "misses"].map(|name| running.counter(name));
    let (gets, hits, misses) = (gets - before[0], hits - before[1], misses - before[2]);

    // The relink may look up the linker's output under keys nothing is ever
    // put under; no package is a miss.
    assert!(gets > 0 && misses <= 2 && hits == gets - misses);
    // The client reported its round trips, which the daemon could read.
    let stats = running.stats();
    let rtt_get = histogram_total(stats.field("client_rtt_get").unwrap());
    assert!(rtt_get > 0, "the client reported no get round trips");
    assert!(stats.float("client_cpu_seconds").unwrap() > 0.0);
    assert_eq!(running.counter("clients_live"), 0);
    running.shutdown();
}

// The build pins far more than the soft cap until the go command ends.
#[test]
fn a_soft_cap_below_the_working_set_spills_nothing() {
    let _turn = take_turn();
    const SOFT_CAP: i64 = 1 << 20;
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("ram-max", "1MB"), ("ram-hard-max", "150MB")]);

    must_build(BINARY, &scratch, "cold");
    must_build(BINARY, &scratch, "warm");

    // The trim after the last close runs behind its reply.
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.counter("ram_bytes") > SOFT_CAP {
        assert!(Instant::now() < deadline, "not trimmed: {}", daemon.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    let (spilled, peak) = (daemon.counter("spill_bytes"), daemon.counter("ram_hard_peak_bytes"));
    assert!(spilled == 0 && peak > SOFT_CAP && peak <= 150 << 20);
    assert!(daemon.stats().float("ram_over_soft_seconds").unwrap() > 0.0);
    daemon.shutdown();
}

#[test]
fn without_a_daemon_the_build_uses_the_fallback_directory() {
    let _turn = take_turn();
    let scratch = Scratch::new();

    let out = must_build(BINARY, &scratch, "binary");

    assert_eq!(out.matches(DEGRADED).count(), 1, "{out}");
    assert!(std::fs::read_dir(scratch.path("fallback")).unwrap().count() > 0);
    let fallbacks = fallback_events(&scratch);
    assert_eq!(fallbacks.len(), 1);
    assert_eq!(fallbacks[0].string("reason").unwrap(), "daemon_gone");
    assert_eq!(fallbacks[0].string("op").unwrap(), "hello");
    let report = Command::new(BINARY)
        .args(["report", "--log-dir", &scratch.path("log"), "--since", "1h", "--until", "now"])
        .output()
        .unwrap();
    assert!(report.status.success(), "{report:?}");
    let text = String::from_utf8_lossy(&report.stdout);
    assert!(text.contains("client fallbacks  1 (daemon_gone: 1)\n"), "{text}");
}

#[test]
fn a_build_survives_the_daemon_being_killed() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let mut daemon = Daemon::start(&scratch, &[("inject-delay", "20ms")]);

    std::thread::scope(|scope| {
        let building = scope.spawn(|| build(BINARY, &scratch, "binary", ""));
        while daemon.counter("puts") < 20 {
            std::thread::sleep(Duration::from_millis(10));
        }
        daemon.kill();

        let (ok, out) = building.join().unwrap();

        assert!(ok && out.matches(DEGRADED).count() == 1, "{out}");
    });
    assert_reference(&scratch, "binary");
    let fallbacks = fallback_events(&scratch);
    assert_eq!(fallbacks.len(), 1);
    assert_eq!(fallbacks[0].string("reason").unwrap(), "connection_lost");
    let op = fallbacks[0].string("op").unwrap();
    assert!(["get", "put", "close"].contains(&op.as_str()), "{op}");
}

#[test]
fn a_build_survives_a_daemon_slower_than_the_timeout() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("inject-delay", "3s")]);

    let (ok, out) = build(BINARY, &scratch, "binary", "--rpc-timeout 1s");

    assert!(ok && out.matches(DEGRADED).count() == 1 && out.contains("no reply within 1s"), "{out}");
    assert_reference(&scratch, "binary");
    let fallbacks = fallback_events(&scratch);
    assert_eq!(fallbacks.len(), 1);
    assert_eq!(fallbacks[0].string("reason").unwrap(), "rpc_timeout");
    assert_eq!(fallbacks[0].string("op").unwrap(), "get");
    daemon.shutdown();
}

#[test]
fn the_requests_of_one_build_overlap() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let delay = Duration::from_millis(100);
    let daemon = Daemon::start(&scratch, &[("inject-delay", "100ms")]);
    must_build(BINARY, &scratch, "cold");
    let before = daemon.counter("gets");

    let start = Instant::now();
    must_build(BINARY, &scratch, "warm");

    let (warm, gets) = (start.elapsed(), daemon.counter("gets") - before);
    println!("warm build: {warm:?} with {delay:?} per request over {gets} gets");
    assert!(warm < delay * gets as u32 / 2);
    daemon.shutdown();
}

#[test]
fn eight_parallel_builds_share_one_daemon() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[]);

    std::thread::scope(|scope| {
        for i in 0..8 {
            let scratch = &scratch;
            scope.spawn(move || assert_eq!(must_build(BINARY, scratch, &format!("b{i}")), ""));
        }
    });

    assert_eq!((daemon.counter("clients_live"), daemon.counter("clients_total") >= 8), (0, true));
    daemon.shutdown();
}

// A failed put breaks the build, which is why the client answers a daemon's
// failure with its fallback and never with an error.
#[test]
fn the_go_command_tolerates_a_get_error_and_not_a_put_error() {
    let _turn = take_turn();
    for (flag, fails) in [("--inject-get-err", false), ("--inject-put-err", true)] {
        let scratch = Scratch::new();
        let daemon = Daemon::start(&scratch, &[]);

        let (ok, out) = build(BINARY, &scratch, "binary", flag);

        assert_eq!((ok, out.contains("injected put error")), (!fails, fails), "{out}");
        daemon.shutdown();
    }
}

#[test]
fn a_flush_on_shutdown_starts_the_next_daemon_warm() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let first = Daemon::start(&scratch, &[("flush-on-shutdown", "true")]);
    must_build(BINARY, &scratch, "cold");
    first.shutdown();
    let second = Daemon::start(&scratch, &[]);

    let warm = must_build(BINARY, &scratch, "warm");

    assert!(warm.is_empty(), "the warm build warned: {warm}");
    let hits = second.counter("hits_ram") + second.counter("hits_disk");
    assert!(hits >= 100, "only {hits} hits in the warm build: {}", second.log());
    assert!(second.counter("gets") > 0 && second.counter("misses") <= 2);
    second.shutdown();
}

const HEAVY_MODULE_MAIN: &str = "package main\n\nimport (\n\t_ \"archive/zip\"\n\t_ \"crypto/tls\"\n\t_ \"database/sql\"\n\t_ \"encoding/json\"\n\t_ \"net/http\"\n\t_ \"text/template\"\n)\n\nfunc main() {}\n";

fn heavy_module(root: &Path, name: &str) {
    std::fs::create_dir_all(root).unwrap();
    let old = SystemTime::now() - Duration::from_secs(60);
    for (file, text) in [("go.mod", format!("module {name}\n\ngo 1.24\n")), ("main.go", HEAVY_MODULE_MAIN.to_owned())] {
        let path = root.join(file);
        std::fs::write(&path, text).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    }
}

fn wait_for_stats(supervisor: &Supervisor, what: &str, mut ready: impl FnMut(&go_cache_daemon::json::Value) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let out = supervisor.control("stats");
        if out.status.success()
            && let Ok(stats) = go_cache_daemon::json::parse(String::from_utf8_lossy(&out.stdout).trim_end())
            && ready(&stats)
        {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {}", supervisor.log());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_event(supervisor: &Supervisor, scratch: &Scratch, source: &str, event: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !log_events(Path::new(&scratch.path("log")))
        .iter()
        .any(|line| line.string("event").unwrap() == event && line.string("src").unwrap() == source)
    {
        assert!(Instant::now() < deadline, "no {event} event: {}", supervisor.log());
        std::thread::sleep(Duration::from_millis(10));
    }
}

// A go command keeps the RAM paths the daemon handed it until the command
// ends; the RAM directory of the run that died must stay until then.
#[test]
fn a_restart_keeps_the_ram_files_of_running_builds_until_they_end() {
    let _turn = take_turn();
    const BUILDS: usize = 6;
    let scratch = Scratch::new();
    let supervisor = Supervisor::start(&scratch, &[("inject-delay", "5ms")]);
    for i in 0..BUILDS {
        heavy_module(&scratch.0.join(format!("m{i}")), &format!("m{i}"));
    }
    let program = client_program(BINARY, &scratch);
    let cache = scratch.path("gocache");
    let build = |i: usize| {
        let module = scratch.0.join(format!("m{i}"));
        let output = scratch.path(&format!("out{i}"));
        let (program, cache) = (program.clone(), cache.clone());
        move || {
            let out = go_build(&module, &output, &cache, &program);
            (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
        }
    };

    std::thread::scope(|scope| {
        // The first build fills the RAM tier, so the others get hits whose RAM
        // paths they still use when the daemon dies.
        let first = scope.spawn(build(0));
        wait_for_stats(&supervisor, "the first build", |stats| stats.int("puts").unwrap() >= 120);
        let rest: Vec<_> = (1..BUILDS).map(|i| scope.spawn(build(i))).collect();
        wait_for_stats(&supervisor, "hits of the concurrent builds", |stats| stats.int("hits_ram").unwrap() >= 40);
        let out = supervisor.control("stats");
        assert!(out.status.success(), "stats: {out:?}");
        let puts_at_hits =
            go_cache_daemon::json::parse(String::from_utf8_lossy(&out.stdout).trim_end()).unwrap().int("puts").unwrap();
        wait_for_stats(&supervisor, "the builds after the hits", |stats| {
            stats.int("puts").unwrap() >= puts_at_hits + 50
        });

        let events = log_events(Path::new(&scratch.path("log")));
        let started = events
            .iter()
            .rfind(|line| line.string("src").unwrap() == "daemon" && line.string("event").unwrap() == "start")
            .expect("a daemon start event");
        let old_run_started = started.int("t").unwrap();
        send_signal(started.int("pid").unwrap(), SIGKILL).unwrap();
        wait_for_event(&supervisor, &scratch, "supervisor", "daemon_restart");
        supervisor.wait_for_daemon();

        let build_results: Vec<(bool, String)> =
            std::iter::once(first).chain(rest).map(|handle| handle.join().unwrap()).collect();
        for (i, (ok, stderr)) in build_results.iter().enumerate() {
            assert!(*ok, "build {i} failed: {stderr}");
        }

        let stale_dir = format!("run-{old_run_started}");
        let deadline = Instant::now() + Duration::from_secs(15);
        let removed = loop {
            let removed = events_named(Path::new(&scratch.path("log")), "stale_ram_removed");
            if !removed.is_empty() {
                break removed;
            }
            assert!(Instant::now() < deadline, "no stale_ram_removed event: {}", supervisor.log());
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].string("dir").unwrap(), stale_dir);
        assert!(removed[0].int("bytes").unwrap() > 0);
        assert!(!scratch.0.join("ram").join(&stale_dir).exists());
    });

    supervisor.send_signal(SIGTERM);
    let status = supervisor.wait();
    assert!(status.success(), "supervisor exit {status}");
}

fn exit_and_stderr(binary: &str, args: &[String]) -> (i32, String) {
    let out = Command::new(binary).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn a_missing_flag_exits_two_and_names_it() {
    let scratch = Scratch::new();
    let client = vec![
        ("socket", scratch.socket()),
        ("fallback-dir", scratch.path("f")),
        ("rpc-timeout", "1s".into()),
        ("log-dir", scratch.path("l")),
    ];
    for (subcommand, flags) in [("daemon", daemon_flags(&scratch)), ("client", client)] {
        for missing in 0..flags.len() {
            let mut given = flags.clone();
            let (name, _) = given.remove(missing);

            let refusal = exit_and_stderr(BINARY, &command_line(subcommand, &given));

            assert_eq!(refusal, (2, format!("go-cache-daemon: --{name} is required\n")));
        }
    }
}

fn refused_daemon_command_lines(scratch: &Scratch) -> Vec<(i32, Vec<String>)> {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let full = command_line("daemon", &daemon_flags(scratch));
    let with = |extra: &str| full.iter().cloned().chain(words(extra)).collect::<Vec<_>>();
    [
        (1, with("--ram-max=0")),
        (1, with("--ram-hard-max=100MB")),
        (1, with("--watch-worktrees=0s")),
        (1, with("--watch-worktrees=often")),
        (1, with("--admit=all")),
        (1, with("--admit=all_of:any:hits:1")),
        (1, with("--admit=sometimes")),
        (1, with("--disk-max=2TB")),
        (1, with("--evict=lru")),
        (1, with("--idle-shrink=0s")),
        (1, with("--idle-shrink=none")),
        (1, with("--stats-interval=0s")),
        (1, with("--flush-on-shutdown false")),
    ]
    .into()
}

#[test]
fn a_wrong_command_line_is_refused_with_its_exit_code() {
    let scratch = Scratch::new();
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let cases = refused_daemon_command_lines(&scratch).into_iter().chain([
        (2, words("stats")),
        (1, words("purge")),
        (1, words("client --socket s --fallback-dir f --log-dir l --rpc-timeout -1s")),
    ]);
    for (exit, args) in cases {
        let (code, out) = exit_and_stderr(BINARY, &args);

        assert_eq!(code, exit, "{args:?}: {out}");
    }
}

#[test]
fn supervise_check_refuses_what_the_daemon_refuses() {
    let scratch = Scratch::new();
    for (exit, daemon_args) in refused_daemon_command_lines(&scratch) {
        let check_args: Vec<String> = ["supervise".to_owned(), "--check".to_owned()]
            .into_iter()
            .chain(daemon_args.iter().skip(1).cloned())
            .collect();

        let daemon_result = exit_and_stderr(BINARY, &daemon_args);
        let check_result = exit_and_stderr(BINARY, &check_args);

        assert_eq!(check_result, daemon_result, "{daemon_args:?}");
        assert_eq!(check_result.0, exit, "{daemon_args:?}: {}", check_result.1);
    }

    let fresh = Scratch::new();
    let daemon_args = command_line("daemon", &daemon_flags(&fresh));
    let check_args: Vec<String> =
        ["supervise".to_owned(), "--check".to_owned()].into_iter().chain(daemon_args.into_iter().skip(1)).collect();
    let (code, out) = exit_and_stderr(BINARY, &check_args);
    assert_eq!((code, out.as_str()), (0, ""));
    assert!(!Path::new(&fresh.socket()).exists());
    assert!(!fresh.0.join("log").exists());

    let (code, out) = exit_and_stderr(BINARY, &["supervise".to_owned(), "--check".to_owned()]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("--socket is required"), "{out}");
    let (code, _) = exit_and_stderr(BINARY, &["supervise".to_owned()]);
    assert_eq!(code, 2);
}

#[test]
fn client_check_refuses_what_the_client_refuses() {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    for client_args in [
        words("client --socket s --fallback-dir f --log-dir l --rpc-timeout -1s"),
        words("client --socket s --fallback-dir f --log-dir l --rpc-timeout 10"),
    ] {
        let check_args: Vec<String> = ["client".to_owned(), "--check".to_owned()]
            .into_iter()
            .chain(client_args.iter().skip(1).cloned())
            .collect();
        let client_result = exit_and_stderr(BINARY, &client_args);
        let check_result = exit_and_stderr(BINARY, &check_args);

        assert_eq!(check_result, client_result, "{client_args:?}");
    }

    let fresh = Scratch::new();
    let flags = [
        ("socket", fresh.socket()),
        ("fallback-dir", fresh.path("fallback")),
        ("rpc-timeout", "2s".into()),
        ("log-dir", fresh.path("log")),
    ];
    let valid_args: Vec<String> = ["client".to_owned(), "--check".to_owned()]
        .into_iter()
        .chain(command_line("client", &flags).into_iter().skip(1))
        .collect();
    assert_eq!(exit_and_stderr(BINARY, &valid_args), (0, String::new()));
    assert!(!fresh.0.join("log").exists());

    let (code, out) = exit_and_stderr(BINARY, &["client".to_owned(), "--check".to_owned()]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("--socket is required"), "{out}");
}

fn fallback_events(scratch: &Scratch) -> Vec<go_cache_daemon::json::Value> {
    events_named(Path::new(&scratch.path("log")), "fallback")
}

// The client's RAM spool cannot hold a body, so the body goes to the fallback
// directory and the process logs the fourth fallback reason.
#[test]
fn a_full_ram_directory_logs_a_ram_dir_write_failed_fallback() {
    let scratch = Scratch::new();
    let listener = UnixListener::bind(scratch.socket()).unwrap();
    let missing = scratch.path("missing-tmp");
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let request = go_cache_daemon::json::parse(line.trim_end()).unwrap();
        let mut response = go_cache_daemon::json::Object::new();
        response.int("ID", request.int("ID").unwrap());
        response.string("TmpDir", &missing);
        writeln!(writer, "{}", response.finish()).unwrap();
        writer.flush().unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        let request = go_cache_daemon::json::parse(line.trim_end()).unwrap();
        let mut response = go_cache_daemon::json::Object::new();
        response.int("ID", request.int("ID").unwrap());
        writeln!(writer, "{}", response.finish()).unwrap();
        writer.flush().unwrap();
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
    let fallbacks = fallback_events(&scratch);
    assert_eq!(fallbacks.len(), 1);
    assert_eq!(fallbacks[0].string("reason").unwrap(), "ram_dir_write_failed");
    assert_eq!(fallbacks[0].string("op").unwrap(), "put");
    let stored = PathBuf::from(reply.string("DiskPath").unwrap());
    assert_eq!(std::fs::read(stored).unwrap(), b"hello");
}

/// A program that runs `go list -export` twice, prints the files and then
/// stays until it is told to exit. The first run puts them, the second one gets
/// them.
struct ExportReader {
    program: std::process::Child,
    files: Vec<PathBuf>,
}

impl ExportReader {
    fn start(scratch: &Scratch) -> ExportReader {
        const LIST: &str = "go list -export -deps -f '{{.Export}}' encoding/json";
        let mut program = Command::new("sh")
            .args(["-c", &format!("{LIST}; {LIST}; echo listed; read -r _")])
            .current_dir(&fixture().module)
            .env("PWD", &fixture().module)
            .env("GOCACHE", scratch.path("gocache"))
            .env("GOCACHEPROG", client_program(BINARY, scratch))
            .env("GOFLAGS", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let printed = BufReader::new(program.stdout.take().unwrap()).lines().map(Result::unwrap);
        let files = printed.take_while(|line| line != "listed").filter(|line| !line.is_empty()).map(PathBuf::from);
        let files = files.collect();
        ExportReader { program, files }
    }

    fn missing_files(&self) -> usize {
        self.files.iter().filter(|file| !file.exists()).count()
    }

    fn exit(mut self) {
        drop(self.program.stdin.take());
        self.program.wait().unwrap();
    }
}

#[test]
fn the_files_of_go_list_export_stay_until_its_caller_exits() {
    let _turn = take_turn();
    const SOFT_CAP: i64 = 1 << 20;
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("ram-max", "1MB"), ("ram-hard-max", "150MB")]);

    let reader = ExportReader::start(&scratch);

    wait_until("the go list commands ended", Duration::from_secs(30), || daemon.counter("clients_live") == 0);
    wait_until("the unpinned files were trimmed under the soft cap", Duration::from_secs(30), || {
        let stats = daemon.stats();
        stats.int("ram_bytes").unwrap() - stats.int("pinned_bytes").unwrap() <= SOFT_CAP
    });
    assert!(reader.files.len() > 20, "{:?}", reader.files);
    assert_eq!(reader.missing_files(), 0, "of {}", reader.files.len());

    reader.exit();

    wait_until("the released files were trimmed", Duration::from_secs(30), || {
        daemon.counter("pinned_bytes") == 0 && daemon.counter("ram_bytes") <= SOFT_CAP
    });
    daemon.shutdown();
}

#[test]
fn a_new_idle_period_starts_when_the_caller_of_go_list_export_exits() {
    let _turn = take_turn();
    let scratch = Scratch::new();
    let daemon = Daemon::start(&scratch, &[("idle-shrink", "1s")]);
    let reader = ExportReader::start(&scratch);
    wait_until("an idle shrink", Duration::from_secs(30), || {
        !events_named(Path::new(&scratch.path("log")), "idle_shrink").is_empty()
    });
    assert_eq!(reader.missing_files(), 0, "of {}", reader.files.len());

    reader.exit();

    wait_until("the released files are emptied from RAM", Duration::from_secs(30), || daemon.counter("ram_bytes") == 0);
    daemon.shutdown();
}
