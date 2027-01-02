mod support;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::Duration;

use go_cache_daemon::policy::AdmissionLimit;
use go_cache_daemon::store::{ActionId, Config, Lease, OutputId, Store, StoreEventKind, WorktreeDrop};
use support::Scratch;

#[derive(Clone)]
struct Settings {
    ram_max: i64,
    /// How far the hard cap lies above ram_max.
    ram_headroom: i64,
    disk_max: i64,
    admit: &'static str,
    promote: bool,
    write_back_delay: Duration,
}

const DEFAULTS: Settings = Settings {
    ram_max: 100,
    ram_headroom: 0,
    disk_max: 1 << 20,
    admit: "size_lt:1GB",
    promote: true,
    write_back_delay: Duration::ZERO,
};

/// A soft cap of 100 bytes and a hard cap of 150.
const SOFT_CAPPED: Settings = Settings { ram_headroom: 50, ..DEFAULTS };

fn open(scratch: &Scratch, settings: Settings) -> Store {
    static NEXT_RUN: AtomicI64 = AtomicI64::new(1);
    open_at(scratch, settings, NEXT_RUN.fetch_add(1, Ordering::Relaxed))
}

fn open_at(scratch: &Scratch, settings: Settings, run_started: i64) -> Store {
    Store::open(
        Config {
            ram_dir: scratch.0.join("ram"),
            disk_dir: scratch.0.join("disk"),
            ram_max: settings.ram_max,
            ram_hard_max: settings.ram_max + settings.ram_headroom,
            disk_max: settings.disk_max,
            admission: AdmissionLimit::parse(settings.admit).unwrap(),
            promote_on_disk_hit: settings.promote,
            inject_write_back_delay: settings.write_back_delay,
        },
        run_started,
    )
    .unwrap()
}

/// A stand-in for a SHA-256: distinct for distinct short texts.
fn digest(text: &str) -> [u8; 32] {
    let mut sum = [0u8; 32];
    for (i, byte) in text.bytes().enumerate() {
        sum[i % 32] = sum[i % 32].wrapping_mul(31).wrapping_add(byte);
    }
    sum[31] ^= text.len() as u8;
    sum
}

fn action(name: &str) -> ActionId {
    ActionId(digest(name))
}

fn body(fill: &str, size: usize) -> String {
    fill.repeat(size)
}

fn put(store: &Store, lease: &Lease, name: &str, content: &str) -> String {
    let tmp = store.ram_tmp_dir().join(format!("test-{name}"));
    std::fs::write(&tmp, content).unwrap();
    let output = OutputId(digest(content));
    store.put(lease, action(name), output, content.len() as i64, Some(&tmp)).unwrap()
}

/// Stores an entry no connection pins anymore.
fn put_released(store: &Store, name: &str, content: &str) {
    let lease = store.new_lease("/w");
    put(store, &lease, name, content);
    store.release(&lease);
}

/// The content of a hit, released again.
fn get_from(store: &Store, worktree: &str, name: &str) -> Option<String> {
    let lease = store.new_lease(worktree);
    let content = store.get(&lease, action(name)).unwrap().map(|hit| std::fs::read_to_string(hit.path).unwrap());
    store.release(&lease);
    content
}

fn get(store: &Store, name: &str) -> Option<String> {
    get_from(store, "/w", name)
}

#[test]
fn pinned_files_survive_and_the_new_body_spills() {
    let scratch = Scratch::new();
    let store = open(&scratch, DEFAULTS);
    let (holder, writer) = (store.new_lease("/w"), store.new_lease("/w"));

    let pinned = put(&store, &holder, "pinned", &body("a", 60));
    let spilled = put(&store, &writer, "spilled", &body("b", 60));

    assert!(Path::new(&spilled).starts_with(scratch.0.join("disk")), "{spilled}");
    assert_eq!(std::fs::read_to_string(&pinned).unwrap(), body("a", 60));
    assert_eq!(std::fs::read_to_string(&spilled).unwrap(), body("b", 60));
    let snapshot = store.snapshot();
    assert_eq!((snapshot.counters.spill_bytes, snapshot.counters.evictions_ram), (60, 0));

    store.release(&holder);
    put_released(&store, "next", &body("c", 60));

    let snapshot = store.snapshot();
    assert_eq!(snapshot.counters.evictions_ram, 1);
    assert!(snapshot.counters.ram_peak_bytes <= 100);
    assert!(!Path::new(&pinned).exists(), "the released file is still in RAM");
    assert_eq!(get(&store, "pinned"), Some(body("a", 60)), "served from disk");
}

#[test]
fn held_files_go_over_the_soft_cap_and_spill_only_over_the_hard_cap() {
    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    put_released(&store, "unpinned", &body("u", 30));
    let (first, second) = (store.new_lease("/w"), store.new_lease("/w"));

    put(&store, &first, "a", &body("a", 60));
    let over = put(&store, &second, "b", &body("b", 60));
    let beyond = put(&store, &second, "c", &body("c", 60));

    assert!(Path::new(&over).starts_with(scratch.0.join("ram")), "{over}");
    assert!(Path::new(&beyond).starts_with(scratch.0.join("disk")), "{beyond}");
    let held = store.snapshot();
    assert_eq!((held.ram_bytes, held.ram_hard_peak_bytes), (120, 120));
    assert_eq!((held.counters.evictions_ram, held.counters.spill_bytes), (1, 60));

    thread::sleep(Duration::from_millis(20));
    store.release(&first);
    store.trim_ram();

    let released = store.snapshot();
    assert_eq!(released.ram_bytes, 60);
    assert!(released.ram_over_soft_seconds >= 0.02, "{released:?}");
    thread::sleep(Duration::from_millis(20));
    let later = store.snapshot().ram_over_soft_seconds;
    assert_eq!(later, released.ram_over_soft_seconds, "the time over the soft cap ran on within it");
    assert_eq!(get(&store, "a"), Some(body("a", 60)), "the file trimmed after the release");
}

#[test]
fn moved_pins_hold_the_files_until_the_lease_they_went_to_is_released() {
    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    let (first, second, caller) = (store.new_lease("/w"), store.new_lease("/w"), store.new_lease("/w"));
    let a = put(&store, &first, "a", &body("a", 60));
    let b = put(&store, &first, "b", &body("b", 60));
    store.get(&second, action("a")).unwrap().unwrap();

    store.move_pins(&first, &caller);
    store.move_pins(&second, &caller);
    store.release(&first);
    store.release(&second);
    store.trim_ram();

    assert!(Path::new(&a).exists() && Path::new(&b).exists());
    assert_eq!(store.snapshot().pinned_bytes, 120);

    store.release(&caller);
    store.trim_ram();

    let released = store.snapshot();
    assert_eq!((released.pinned_bytes, released.ram_bytes), (0, 60));
}

// A body larger than the soft cap may stay only as long as it is held.
#[test]
fn a_trim_removes_a_released_body_larger_than_the_soft_cap() {
    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    let lease = store.new_lease("/w");

    let path = put(&store, &lease, "large", &body("l", 150));

    assert!(Path::new(&path).starts_with(scratch.0.join("ram")), "{path}");
    store.release(&lease);
    store.trim_ram();
    let snapshot = store.snapshot();
    assert_eq!((snapshot.ram_bytes, snapshot.disk_bytes, snapshot.counters.spill_bytes), (0, 150, 0));
}

#[test]
fn a_promotion_uses_the_room_over_the_soft_cap() {
    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    put_released(&store, "cold", &body("c", 60));
    put_released(&store, "next", &body("n", 60));
    let lease = store.new_lease("/w");
    put(&store, &lease, "held", &body("h", 60));

    let hit = store.get(&lease, action("cold")).unwrap().expect("a hit");

    assert!(Path::new(&hit.path).starts_with(scratch.0.join("ram")), "{}", hit.path);
    let snapshot = store.snapshot();
    assert_eq!((snapshot.ram_bytes, snapshot.counters.spill_bytes), (120, 0));
    store.release(&lease);
    store.trim_ram();
    assert_eq!(store.snapshot().ram_bytes, 60);
}

#[test]
fn the_size_threshold_keeps_or_drops_an_evicted_entry() {
    // The body has 60 bytes.
    for (admit, kept) in [("size_lt:61", true), ("size_lt:60", false)] {
        let scratch = Scratch::new();
        let store = open(&scratch, Settings { admit, ..DEFAULTS });
        put_released(&store, "x", &body("x", 60));
        put_released(&store, "filler", &body("f", 60));

        let snapshot = store.snapshot();
        assert_eq!(get(&store, "x").is_some(), kept, "{admit}");
        if !kept {
            let counters = snapshot.counters;
            assert_eq!((counters.disk_bytes_written, counters.dropped_on_evict), (0, 1), "{admit}");
        }
    }
}

#[test]
fn the_least_recently_used_file_leaves_first() {
    // small was used before big and is smaller.
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { admit: "size_lt:10", ..DEFAULTS });
    put_released(&store, "small", &body("s", 10));
    put_released(&store, "big", &body("b", 60));
    get(&store, "small");
    get(&store, "small");
    get(&store, "big");
    put_released(&store, "new", &body("n", 40));

    assert!(get(&store, "small").is_none());
    assert!(get(&store, "big").is_some());
}

#[test]
fn a_body_that_cannot_fit_spills_without_evicting() {
    for size in [50, 150] {
        let scratch = Scratch::new();
        let store = open(&scratch, DEFAULTS);
        put_released(&store, "unpinned", &body("u", 30));
        put(&store, &store.new_lease("/w"), "pinned", &body("p", 60));

        put(&store, &store.new_lease("/w"), "large", &body("l", size));

        let snapshot = store.snapshot();
        assert_eq!(
            (snapshot.counters.evictions_ram, snapshot.counters.spill_bytes, snapshot.ram_bytes),
            (0, size as i64, 90)
        );
    }
}

#[test]
fn the_same_output_is_stored_once() {
    let scratch = Scratch::new();
    let store = open(&scratch, DEFAULTS);
    let lease = store.new_lease("/w");

    let first = put(&store, &lease, "first", &body("a", 40));
    let second = put(&store, &lease, "second", &body("a", 40));

    let snapshot = store.snapshot();
    assert_eq!(first, second);
    assert_eq!((snapshot.counters.dedup_puts, snapshot.ram_bytes, snapshot.ram_entries), (1, 40, 2));
}

#[test]
fn forget_worktree_acts_only_on_entries_no_live_worktree_used() {
    let scratch = Scratch::new();
    let store = open(&scratch, DEFAULTS);
    let (dead, live) = (store.new_lease("/dead"), store.new_lease("/live"));
    put(&store, &live, "live-only", &body("l", 30));
    put(&store, &dead, "shared", &body("s", 30));
    assert!(store.get(&live, action("shared")).unwrap().is_some());
    put(&store, &dead, "dead-only", &body("d", 30));
    store.release(&dead);
    store.release(&live);

    let worktree_drop = store.forget_worktree("/dead").unwrap();

    assert_eq!(worktree_drop, WorktreeDrop { dropped: 1, bytes: 30, kept_shared: 1 });
    // Room for one more body: lru would evict live-only, so dead-only must
    // have left at the forget.
    put_released(&store, "new", &body("n", 30));
    assert!(get(&store, "live-only").is_some() && get(&store, "shared").is_some());
    assert!(get(&store, "dead-only").is_none());
}

#[test]
fn forget_worktree_keeps_a_pinned_file_until_released() {
    let scratch = Scratch::new();
    let store = open(&scratch, DEFAULTS);
    let lease = store.new_lease("/dead");
    let path = put(&store, &lease, "x", &body("x", 30));

    store.forget_worktree("/dead").unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), body("x", 30));
    store.release(&lease);
    assert!(!Path::new(&path).exists());
}

#[test]
fn an_empty_ram_directory_gets_only_this_runs_directory() {
    let scratch = Scratch::new();
    let store = open_at(&scratch, DEFAULTS, 4242);

    let names: Vec<String> = std::fs::read_dir(scratch.0.join("ram"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["run-4242"]);
    assert!(scratch.0.join("ram/run-4242/o").is_dir());
    assert!(scratch.0.join("ram/run-4242/tmp").is_dir());
    assert_eq!(store.ram_tmp_dir(), scratch.0.join("ram/run-4242/tmp"));
}

#[test]
fn a_new_run_keeps_the_ram_files_of_the_previous_run() {
    let scratch = Scratch::new();
    let first = open_at(&scratch, DEFAULTS, 100);
    put_released(&first, "old", &body("o", 30));
    let old_bodies: Vec<_> = std::fs::read_dir(scratch.0.join("ram/run-100/o")).unwrap().collect();
    assert_eq!(old_bodies.len(), 1);
    let old_body = old_bodies.into_iter().next().unwrap().unwrap().path();
    drop(first);

    let second = open_at(&scratch, DEFAULTS, 200);

    assert_eq!(std::fs::read_to_string(&old_body).unwrap(), body("o", 30));
    let snapshot = second.snapshot();
    assert_eq!((snapshot.ram_bytes, snapshot.ram_entries), (0, 0));
}

#[test]
fn stale_ram_bytes_count_against_both_caps() {
    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    store.set_stale_ram_bytes(60);
    let lease = store.new_lease("/w");
    let path = put(&store, &lease, "over-soft", &body("a", 60));
    assert!(Path::new(&path).starts_with(scratch.0.join("ram")), "{path}");
    store.release(&lease);
    store.trim_ram();
    let snapshot = store.snapshot();
    assert_eq!(snapshot.ram_bytes, 60, "the body stayed over the soft cap beside the stale bytes");

    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    store.set_stale_ram_bytes(60);
    let lease = store.new_lease("/w");
    let path = put(&store, &lease, "over-hard", &body("b", 100));
    assert!(Path::new(&path).starts_with(scratch.0.join("disk")), "{path}");
    store.release(&lease);
}

#[test]
fn a_restart_rebuilds_the_disk_index() {
    let scratch = Scratch::new();
    let first = open(&scratch, DEFAULTS);
    put_released(&first, "on-disk", &body("a", 60));
    put_released(&first, "in-ram", &body("b", 60));
    drop(first);

    let second = open(&scratch, DEFAULTS);

    let snapshot = second.snapshot();
    assert_eq!((snapshot.disk_entries, snapshot.disk_bytes, snapshot.ram_bytes), (1, 60, 0));
    assert_eq!(get(&second, "on-disk"), Some(body("a", 60)));
    assert!(get(&second, "in-ram").is_none(), "the RAM tier must start empty");
}

#[test]
fn worktrees_survive_a_restart() {
    let scratch = Scratch::new();
    let first = open(&scratch, DEFAULTS);
    let dead = first.new_lease("/dead");
    put(&first, &dead, "shared", &body("s", 60));
    first.release(&dead);
    let dead = first.new_lease("/dead");
    put(&first, &dead, "dead-only", &body("d", 60));
    first.release(&dead);
    // "shared" is on disk by now, and this get adds a worktree to its record;
    // promoting it writes "dead-only" to disk.
    get_from(&first, "/live", "shared");
    drop(first);

    let second = open(&scratch, DEFAULTS);
    let worktree_drop = second.forget_worktree("/dead").unwrap();

    assert_eq!(worktree_drop, WorktreeDrop { dropped: 1, bytes: 60, kept_shared: 1 });
    assert!(get(&second, "dead-only").is_none());
}

#[test]
fn getting_an_entry_from_many_worktrees_writes_bytes_linear_in_worktrees() {
    const WORKTREES: i64 = 200;
    const BYTES_PER_WORKTREE: i64 = 128;
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 0, ..DEFAULTS });
    put_released(&store, "shared", &body("s", 60));
    let before = store.snapshot().counters.disk_bytes_written;

    for i in 0..WORKTREES {
        assert_eq!(get_from(&store, &format!("/w/{i:03}"), "shared"), Some(body("s", 60)));
    }

    let growth = store.snapshot().counters.disk_bytes_written - before;
    assert!(growth <= WORKTREES * BYTES_PER_WORKTREE, "{growth} bytes for {WORKTREES} worktrees");
}

#[test]
fn putting_one_action_from_many_worktrees_writes_bytes_linear_in_worktrees() {
    const WORKTREES: i64 = 200;
    const BYTES_PER_WORKTREE: i64 = 256;
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 0, ..DEFAULTS });
    put_released(&store, "same", &body("s", 60));
    let before = store.snapshot().counters.disk_bytes_written;

    for i in 0..WORKTREES {
        let lease = store.new_lease(&format!("/w/{i:03}"));
        put(&store, &lease, "same", &body("s", 60));
        store.release(&lease);
    }

    let growth = store.snapshot().counters.disk_bytes_written - before;
    assert!(growth <= WORKTREES * BYTES_PER_WORKTREE, "{growth} bytes for {WORKTREES} worktrees");
}

#[test]
fn a_forgotten_worktree_used_again_survives_a_restart() {
    let scratch = Scratch::new();
    let settings = Settings { ram_max: 0, ..DEFAULTS };
    let first = open(&scratch, settings.clone());
    let live = first.new_lease("/live");
    put(&first, &live, "shared", &body("s", 60));
    first.release(&live);
    assert_eq!(get_from(&first, "/dead", "shared"), Some(body("s", 60)));
    assert_eq!(first.forget_worktree("/dead").unwrap(), WorktreeDrop { dropped: 0, bytes: 0, kept_shared: 1 });
    assert_eq!(get_from(&first, "/dead", "shared"), Some(body("s", 60)));
    drop(first);

    let second = open(&scratch, settings);

    assert_eq!(second.forget_worktree("/dead").unwrap(), WorktreeDrop { dropped: 0, bytes: 0, kept_shared: 1 });
    assert_eq!(get_from(&second, "/live", "shared"), Some(body("s", 60)));
}

#[test]
fn a_forgotten_worktree_does_not_come_back_after_a_restart() {
    let scratch = Scratch::new();
    let settings = Settings { ram_max: 0, ..DEFAULTS };
    let first = open(&scratch, settings.clone());
    let live = first.new_lease("/live");
    put(&first, &live, "shared", &body("s", 60));
    first.release(&live);
    assert_eq!(get_from(&first, "/dead", "shared"), Some(body("s", 60)));
    assert_eq!(first.forget_worktree("/dead").unwrap(), WorktreeDrop { dropped: 0, bytes: 0, kept_shared: 1 });
    drop(first);

    let second = open(&scratch, settings);

    assert_eq!(second.forget_worktree("/dead").unwrap(), WorktreeDrop::default());
    assert_eq!(second.forget_worktree("/live").unwrap(), WorktreeDrop { dropped: 1, bytes: 60, kept_shared: 0 });
    assert_eq!(get_from(&second, "/live", "shared"), None);
}

#[test]
fn a_flush_keeps_what_admission_accepts_across_a_restart() {
    let scratch = Scratch::new();
    let settings = Settings { admit: "size_lt:40", ..DEFAULTS };
    let first = open(&scratch, settings.clone());
    put_released(&first, "empty", "");
    put_released(&first, "old", &body("o", 30));
    put_released(&first, "read", &body("r", 30));
    get(&first, "read");
    put_released(&first, "fresh", &body("f", 40));

    first.flush();
    drop(first);
    let second = open(&scratch, settings);

    for (name, kept) in [("empty", true), ("old", true), ("read", true), ("fresh", false)] {
        assert_eq!(get(&second, name).is_some(), kept, "{name}");
    }
}

#[test]
fn an_empty_output_survives_a_restart() {
    let scratch = Scratch::new();
    let first = open(&scratch, DEFAULTS);
    put_released(&first, "empty", "");
    drop(first);

    let second = open(&scratch, DEFAULTS);

    assert!(get(&second, "empty").is_some());
}

#[test]
fn the_disk_cap_deletes_the_least_recently_used() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 60, disk_max: 120, promote: false, ..DEFAULTS });
    put_released(&store, "a", &body("a", 60));
    put_released(&store, "b", &body("b", 60));
    put_released(&store, "c", &body("c", 60));
    get(&store, "a");
    put_released(&store, "d", &body("d", 60));

    assert!(get(&store, "b").is_none());
    assert!(get(&store, "a").is_some());
    let snapshot = store.snapshot();
    assert!(snapshot.disk_bytes <= 120);
    assert_eq!(snapshot.counters.evictions_disk, 1);
}

#[test]
fn concurrent_requests_never_serve_a_wrong_body() {
    requests_of_many_connections(Settings { ram_max: 300, disk_max: 900, ..DEFAULTS });
}

// The trims of several connections run beside each other's requests.
#[test]
fn trims_beside_requests_never_serve_a_wrong_body() {
    requests_of_many_connections(Settings { ram_max: 100, ram_headroom: 300, disk_max: 900, ..DEFAULTS });
}

// Many connections promoting, spilling and evicting the same few bodies: a get
// that hits must always hand out the whole body.
fn requests_of_many_connections(settings: Settings) {
    let scratch = Scratch::new();
    let store = open(&scratch, settings.clone());

    thread::scope(|scope| {
        for worker in 0..8usize {
            let store = &store;
            scope.spawn(move || {
                for round in 0..400 {
                    let pick = (worker * 7 + round * 13) % 12;
                    let name = format!("a{pick}");
                    let content = body(&name[1..], 100 / name[1..].len());
                    let lease = store.new_lease("/w");
                    match store.get(&lease, action(&name)).unwrap() {
                        Some(hit) => assert_eq!(std::fs::read_to_string(hit.path).unwrap(), content, "{name}"),
                        None => {
                            let tmp = store.ram_tmp_dir().join(format!("test-{worker}-{round}"));
                            std::fs::write(&tmp, &content).unwrap();
                            let output = OutputId(digest(&content));
                            let stored =
                                store.put(&lease, action(&name), output, content.len() as i64, Some(&tmp)).unwrap();
                            assert_eq!(std::fs::read_to_string(stored).unwrap(), content, "{name}");
                        }
                    }
                    store.release(&lease);
                    store.trim_ram();
                }
            });
        }
    });

    let snapshot = store.snapshot();
    let hard_cap = settings.ram_max + settings.ram_headroom;
    assert!(snapshot.counters.ram_peak_bytes <= hard_cap, "{snapshot:?}");
    assert!(snapshot.ram_bytes <= settings.ram_max && snapshot.disk_bytes <= settings.disk_max, "{snapshot:?}");
}

#[test]
fn a_refused_promotion_reaches_the_hard_cap_without_a_spill() {
    let scratch = Scratch::new();
    let store = open(&scratch, SOFT_CAPPED);
    put_released(&store, "cold1", &body("a", 60));
    put_released(&store, "cold2", &body("b", 60));
    let (first, second) = (store.new_lease("/w"), store.new_lease("/w"));
    put(&store, &first, "pinned1", &body("p", 60));
    put(&store, &second, "pinned2", &body("q", 60));

    let lease = store.new_lease("/w");
    let hit = store.get(&lease, action("cold1")).unwrap().expect("a hit");
    store.release(&lease);

    assert!(Path::new(&hit.path).starts_with(scratch.0.join("disk")), "{}", hit.path);
    let snapshot = store.snapshot();
    assert_eq!((snapshot.counters.spill_count, snapshot.counters.spill_bytes), (0, 0));
    let events = store.take_events();
    assert_eq!(events.len(), 1);
    match &events[0].kind {
        StoreEventKind::HardCapReached { bytes, ram_bytes, pinned_bytes } => {
            assert_eq!((*bytes, *ram_bytes, *pinned_bytes), (60, 120, 120));
        }
        _ => panic!("not a hard cap event"),
    }
}

#[test]
fn emptying_ram_writes_admitted_entries_and_keeps_pinned_files() {
    let scratch = Scratch::new();
    let settings = Settings { ram_max: 1000, admit: "size_lt:100", ..DEFAULTS };
    let store = open(&scratch, settings);
    put_released(&store, "small", &body("s", 50));
    put_released(&store, "large", &body("l", 200));
    let lease = store.new_lease("/w");
    let pinned = put(&store, &lease, "pinned", &body("p", 60));

    let moves = store.empty_ram();

    assert_eq!(
        (moves.entries_written, moves.entries_dropped, moves.bytes_dropped, moves.bytes_written > 50,),
        (1, 1, 200, true)
    );
    let snapshot = store.snapshot();
    assert_eq!((snapshot.ram_bytes, snapshot.pinned_bytes, snapshot.disk_bytes), (60, 60, 50));
    assert_eq!(std::fs::read_to_string(&pinned).unwrap(), body("p", 60));
    assert_eq!(get(&store, "small"), Some(body("s", 50)), "served from disk");
    assert!(get(&store, "large").is_none(), "the unadmitted entry was dropped");
    assert_eq!(get(&store, "pinned"), Some(body("p", 60)), "the pinned entry stayed in RAM");
    store.release(&lease);
}

#[test]
fn a_short_disk_body_is_not_restored_and_a_put_replaces_it() {
    let scratch = Scratch::new();
    let settings = DEFAULTS.clone();
    let store = open(&scratch, settings.clone());
    let content = body("x", 60);
    put_released(&store, "x", &content);
    store.flush();
    drop(store);
    let disk_body = scratch.0.join("disk/o").join(OutputId(digest(&content)).to_string());
    assert_eq!(std::fs::read(&disk_body).unwrap().len(), 60);
    std::fs::write(&disk_body, b"x").unwrap();

    let store = open(&scratch, settings);
    assert!(get(&store, "x").is_none(), "a short disk body is a hit");
    let lease = store.new_lease("/w");
    let path = put(&store, &lease, "x", &content);
    assert_eq!(std::fs::read_to_string(path).unwrap(), content);
}

#[test]
fn a_hit_does_not_hand_out_a_damaged_disk_file() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 0, ..DEFAULTS });
    let lease = store.new_lease("/w");
    let path = put(&store, &lease, "x", &body("x", 60));
    assert!(Path::new(&path).starts_with(scratch.0.join("disk")));
    std::fs::write(&path, b"x").unwrap();

    let result = store.get(&lease, action("x"));

    assert!(!matches!(result, Ok(Some(_))), "damaged disk body was a hit");
}

#[test]
fn a_hit_does_not_hand_out_a_missing_or_short_ram_file_and_counts_no_hit() {
    for damage in ["missing", "short"] {
        let scratch = Scratch::new();
        let store = open(&scratch, DEFAULTS);
        let lease = store.new_lease("/w");
        let path = put(&store, &lease, "x", &body("x", 60));
        assert!(Path::new(&path).starts_with(scratch.0.join("ram")), "{path}");
        if damage == "missing" {
            std::fs::remove_file(&path).unwrap();
        } else {
            std::fs::write(&path, b"x").unwrap();
        }

        let result = store.get(&lease, action("x"));

        assert!(!matches!(result, Ok(Some(_))), "{damage} RAM body was a hit");
        let snapshot = store.snapshot();
        assert_eq!(
            (snapshot.counters.hits_ram, snapshot.counters.hits_disk),
            (0, 0),
            "{damage}: a bad path counted as a hit"
        );
        assert!(store.get(&lease, action("x")).unwrap().is_none(), "{damage}: the damaged entry stayed indexed");
        store.release(&lease);
    }
}

#[test]
fn a_put_replaces_a_missing_ram_body() {
    let scratch = Scratch::new();
    let store = open(&scratch, DEFAULTS);
    let content = body("x", 60);
    let lease = store.new_lease("/w");
    let first = put(&store, &lease, "x", &content);
    std::fs::remove_file(&first).unwrap();

    let repaired = put(&store, &lease, "x", &content);

    assert_eq!(std::fs::read_to_string(repaired).unwrap(), content);
}

#[test]
fn a_put_replaces_a_short_disk_body() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 0, ..DEFAULTS });
    let content = body("x", 60);
    let lease = store.new_lease("/w");
    let path = put(&store, &lease, "x", &content);
    assert!(Path::new(&path).starts_with(scratch.0.join("disk")));
    std::fs::write(&path, b"x").unwrap();

    let repaired = put(&store, &lease, "x", &content);

    assert_eq!(std::fs::read_to_string(repaired).unwrap(), content);
}

#[test]
fn a_failed_promotion_answers_the_whole_disk_path() {
    let scratch = Scratch::new();
    let store = open(&scratch, DEFAULTS);
    let content = body("x", 60);
    put_released(&store, "x", &content);
    store.flush();
    let tmp = store.ram_tmp_dir();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o500)).unwrap();
    let lease = store.new_lease("/w");

    let hit = store.get(&lease, action("x"));

    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let hit = hit.expect("get").expect("hit");
    assert!(Path::new(&hit.path).starts_with(scratch.0.join("disk")), "{}", hit.path);
    assert_eq!(std::fs::read_to_string(&hit.path).unwrap(), content);
    store.release(&lease);
    assert_eq!(get(&store, "x"), Some(content), "the failed promotion detached the disk entry");
}

#[test]
fn an_unadmitted_spill_is_dropped_when_its_last_pin_is_released() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 80, admit: "size_lt:50", ..DEFAULTS });
    let lease = store.new_lease("/w");
    put(&store, &lease, "small", &body("s", 40));
    let spilled = put(&store, &lease, "large", &body("l", 60));
    assert!(Path::new(&spilled).starts_with(scratch.0.join("disk")));
    assert_eq!(std::fs::read(&spilled).unwrap(), body("l", 60).as_bytes());
    assert_eq!(
        std::fs::read_dir(scratch.0.join("disk/a")).unwrap().count(),
        0,
        "metadata written for an unadmitted spill"
    );

    let other = store.new_lease("/other");
    assert!(store.get(&other, action("large")).unwrap().is_some(), "the pinned spill is a hit");
    store.release(&lease);
    assert!(Path::new(&spilled).exists(), "the spill was dropped while another connection pinned it");
    store.release(&other);

    assert!(!Path::new(&spilled).exists(), "unadmitted spill stayed after its last pin");
    let snapshot = store.snapshot();
    assert_eq!((snapshot.disk_entries, snapshot.disk_bytes), (0, 0));
}

#[test]
fn an_admitted_spill_is_recorded_and_survives_a_restart() {
    let scratch = Scratch::new();
    let settings = Settings { ram_max: 80, admit: "size_lt:100", ..DEFAULTS };
    let first = open(&scratch, settings.clone());
    let lease = first.new_lease("/w");
    put(&first, &lease, "filled", &body("f", 40));
    let spilled = put(&first, &lease, "large", &body("l", 60));
    assert!(Path::new(&spilled).starts_with(scratch.0.join("disk")));
    assert_eq!(std::fs::read_dir(scratch.0.join("disk/a")).unwrap().count(), 1);
    first.release(&lease);
    assert!(Path::new(&spilled).exists(), "an admitted spill was dropped");
    drop(first);

    let second = open(&scratch, settings);

    assert!(get(&second, "large").is_some(), "the admitted spill did not survive the restart");
}

#[test]
fn a_rewritten_entry_does_not_append_roots_already_logged() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 100, disk_max: 60, ..DEFAULTS });
    let holder = store.new_lease("/w/0");
    put(&store, &holder, "shared", &body("s", 60));
    store.flush();
    let other = store.new_lease("/w/1");
    assert!(store.get(&other, action("shared")).unwrap().is_some());
    store.release(&other);

    let first_pressure = store.new_lease("/w/pressure1");
    put(&store, &first_pressure, "pressure1", &body("p", 60));
    let second_pressure = store.new_lease("/w/pressure2");
    put(&store, &second_pressure, "pressure2", &body("q", 60));
    store.release(&holder);
    store.release(&first_pressure);
    store.release(&second_pressure);
    store.forget_worktree("/w/pressure1").unwrap();
    store.forget_worktree("/w/pressure2").unwrap();

    let action_id = action("shared").to_string();
    let log_lines = || -> usize {
        std::fs::read_dir(scratch.0.join("disk/w"))
            .unwrap()
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap().matches(&action_id).count())
            .sum()
    };
    assert_eq!(log_lines(), 2, "one line per worktree before the rewrite");
    let snapshot = store.snapshot();
    assert_eq!((snapshot.ram_entries, snapshot.ram_bytes, snapshot.disk_bytes), (1, 60, 0));

    store.empty_ram();

    assert_eq!(log_lines(), 2, "the rewrite appended roots already logged");
    assert!(get(&store, "shared").is_some());
}

#[test]
fn a_failed_worktree_log_append_is_retried_by_a_later_use() {
    let scratch = Scratch::new();
    let settings = Settings { ram_max: 0, ..DEFAULTS };
    let first = open(&scratch, settings.clone());
    let live = first.new_lease("/live");
    put(&first, &live, "shared", &body("s", 60));
    first.release(&live);
    let log_dir = scratch.0.join("disk/w");
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(get_from(&first, "/new", "shared"), Some(body("s", 60)));
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(get_from(&first, "/new", "shared"), Some(body("s", 60)));
    assert_eq!(std::fs::read_dir(&log_dir).unwrap().count(), 2, "the retry wrote no log");
    drop(first);

    let second = open(&scratch, settings);

    assert_eq!(second.forget_worktree("/live").unwrap(), WorktreeDrop { dropped: 0, bytes: 0, kept_shared: 1 });
    assert_eq!(get_from(&second, "/new", "shared"), Some(body("s", 60)));
}

#[test]
fn a_failed_metadata_write_is_not_counted_as_flushed() {
    let scratch = Scratch::new();
    let settings = DEFAULTS.clone();
    let store = open(&scratch, settings.clone());
    put_released(&store, "x", &body("x", 60));
    let meta_dir = scratch.0.join("disk/a");
    std::fs::set_permissions(&meta_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let moves = store.flush();
    std::fs::set_permissions(&meta_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(moves.entries_written, 0);
    assert_eq!(store.snapshot().counters.admitted_to_disk, 0);

    put_released(&store, "x", &body("x", 60));
    drop(store);
    let second = open(&scratch, settings);

    assert_eq!(get(&second, "x"), Some(body("x", 60)));
}

#[test]
fn a_flush_records_an_on_disk_body_whose_metadata_write_failed() {
    let scratch = Scratch::new();
    let settings = Settings { ram_max: 0, ..DEFAULTS };
    let first = open(&scratch, settings.clone());
    let meta_dir = scratch.0.join("disk/a");
    std::fs::set_permissions(&meta_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    put_released(&first, "x", &body("x", 60));
    std::fs::set_permissions(&meta_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(std::fs::read_dir(&meta_dir).unwrap().count(), 0);

    let moves = first.flush();

    assert_eq!(moves.entries_written, 1, "the flush skipped the unrecorded on-disk body");
    drop(first);
    let second = open(&scratch, settings);
    assert_eq!(get(&second, "x"), Some(body("x", 60)));
}

#[test]
fn an_append_after_a_partial_log_line_ends_it_first() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 0, ..DEFAULTS });
    let first = store.new_lease("/w");
    put(&store, &first, "a", &body("a", 60));
    store.release(&first);
    let log_path = std::fs::read_dir(scratch.0.join("disk/w")).unwrap().next().unwrap().unwrap().path();
    {
        let mut log = std::fs::OpenOptions::new().append(true).open(&log_path).unwrap();
        log.write_all(b"abcd").unwrap();
    }
    let second = store.new_lease("/w");
    put(&store, &second, "b", &body("b", 60));
    store.release(&second);

    let content = std::fs::read_to_string(&log_path).unwrap();
    let b_line = action("b").to_string();
    assert!(content.lines().any(|line| line == b_line), "append joined the partial line: {content:?}");
    assert!(content.ends_with(&format!("{b_line}\n")), "{content:?}");
}

#[test]
fn a_failed_worktree_log_removal_leaves_the_root_for_a_later_forget() {
    let scratch = Scratch::new();
    let store = open(&scratch, Settings { ram_max: 0, ..DEFAULTS });
    let lease = store.new_lease("/dead");
    put(&store, &lease, "x", &body("x", 60));
    store.release(&lease);
    let log_dir = scratch.0.join("disk/w");
    assert_eq!(std::fs::read_dir(&log_dir).unwrap().count(), 1);
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = store.forget_worktree("/dead");
    std::fs::set_permissions(&log_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(get_from(&store, "/dead", "x"), Some(body("x", 60)));
    assert_eq!(store.forget_worktree("/dead").unwrap(), WorktreeDrop { dropped: 1, bytes: 60, kept_shared: 0 });
    assert_eq!(std::fs::read_dir(&log_dir).unwrap().count(), 0);
    assert!(get_from(&store, "/dead", "x").is_none());
}
