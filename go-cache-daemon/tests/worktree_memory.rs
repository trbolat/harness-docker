//! Measures the process's memory, so it runs in a test binary of its own.

mod support;

use std::time::Duration;

use go_cache_daemon::policy::AdmissionLimit;
use go_cache_daemon::store::{ActionId, Config, OutputId, Store};
use support::Scratch;

#[test]
fn worktree_roots_are_stored_once_for_many_entries() {
    const ENTRIES: u32 = 200;
    const WORKTREES: u32 = 1200;
    let scratch = Scratch::new();
    let store = Store::open(
        Config {
            ram_dir: scratch.0.join("ram"),
            disk_dir: scratch.0.join("disk"),
            ram_max: 1 << 30,
            ram_hard_max: 1 << 30,
            disk_max: 1 << 20,
            admission: AdmissionLimit::parse("size_lt:1GB").unwrap(),
            promote_on_disk_hit: true,
            inject_write_back_delay: Duration::ZERO,
        },
        1,
    )
    .unwrap();
    let lease = store.new_lease("/seed");
    let id_of = |k: u32| {
        let mut id = [0u8; 32];
        id[..4].copy_from_slice(&k.to_le_bytes());
        id
    };
    for k in 0..ENTRIES {
        let tmp = store.ram_tmp_dir().join(format!("seed-{k}"));
        std::fs::write(&tmp, b"x").unwrap();
        store.put(&lease, ActionId(id_of(k)), OutputId(id_of(k)), 1, Some(&tmp)).unwrap();
    }
    store.release(&lease);
    let rss_bytes = || {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
        statm.split(' ').nth(1).unwrap().parse::<u64>().unwrap() * 4096
    };
    let before = rss_bytes();
    for worktree in 0..WORKTREES {
        let lease = store.new_lease(&format!("/projects/some-project/.claude/worktrees/agent-{worktree:08}"));
        for k in 0..ENTRIES {
            assert!(store.get(&lease, ActionId(id_of(k))).unwrap().is_some());
        }
        store.release(&lease);
    }
    let growth = rss_bytes() - before;
    assert!(growth < 10 << 20, "{growth} bytes for {ENTRIES} entries and {WORKTREES} worktrees");
}
