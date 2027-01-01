use std::os::unix::net::UnixStream;
use std::time::Duration;

use super::{Failure, FlagSet, Kind};
use crate::bytesize;
use crate::daemon::Config;
use crate::policy::Admission;
use crate::store::{self, HintMode};

const DEFINED: &[(&str, Kind, &str)] = &[
    ("socket", Kind::Text, "unix socket to serve on"),
    ("ram-dir", Kind::Text, "RAM tier directory (on a tmpfs)"),
    ("disk-dir", Kind::Text, "disk tier directory"),
    ("ram-max", Kind::Text, "RAM tier soft cap: bytes, NNMB or NNGB"),
    ("ram-hard-max", Kind::Text, "what pinned files may fill the RAM tier to, at least --ram-max"),
    ("disk-max", Kind::Text, "disk tier cap: bytes, NNMB or NNGB"),
    (
        "admit",
        Kind::Text,
        "what eviction writes to disk: all|none|age:<dur>|hits:<n>|age-or-hits:<dur>,<n>|shared:<n>|size_lt:<size>|\
         any:<p>+<p>|all_of:<p>+<p>",
    ),
    ("hint-mode", Kind::Text, "what forget-worktree does: drop|demote"),
    ("promote-on-disk-hit", Kind::Bool, "true|false: copy a disk hit into RAM"),
    ("watch-worktrees", Kind::Text, "how often to look for removed worktrees and forget them: <dur>|none"),
    ("stats-log", Kind::Text, "file the stats samples are appended to, or none"),
    ("stats-interval", Kind::Duration, "time between two stats samples"),
    ("flush-on-shutdown", Kind::Bool, "true|false: write the admitted RAM entries to disk on a clean shutdown"),
    ("inject-delay", Kind::Duration, "test only: delay every get and put"),
    ("inject-write-back-delay", Kind::Duration, "test only: delay every write-back"),
];

pub(super) fn run(args: &[String], signalled: UnixStream) -> Result<(), Failure> {
    let mut flags = FlagSet::new("daemon", DEFINED);
    flags.parse(args)?;
    flags.require_only_flags()?;
    let stats_interval = flags.duration("stats-interval");
    if stats_interval <= 0 {
        let interval = crate::duration::format(stats_interval);
        return Err(Failure::Failed(format!("stats interval {interval}: want a positive duration")));
    }
    let mut errors = Vec::new();
    let store = store_config(&mut flags, &mut errors);
    let watch_worktrees =
        collect_error(duration_or_none("watch-worktrees", flags.text("watch-worktrees")), &mut errors);
    let (Some(store), Some(watch_worktrees), true) = (store, watch_worktrees, errors.is_empty()) else {
        return Err(Failure::Failed(format!("flags: {}", errors.join("\n"))));
    };
    if store.ram_hard_max < store.ram_max {
        return Err(Failure::Failed(format!(
            "flags: RAM hard cap of {} bytes is below the soft cap of {}",
            store.ram_hard_max, store.ram_max
        )));
    }
    let config = Config {
        socket: flags.text("socket").into(),
        store,
        stats_log: flags.text("stats-log").into(),
        stats_interval: Duration::from_nanos(stats_interval.unsigned_abs()),
        flush_on_shutdown: flags.boolean("flush-on-shutdown"),
        inject_delay: injected_delay(&flags, "inject-delay"),
        watch_worktrees,
        flags: flags.values(),
    };
    crate::daemon::run(config, signalled)?;
    Ok(())
}

/// None when a value is invalid, each of which is added to `errors`.
fn store_config(flags: &mut FlagSet, errors: &mut Vec<String>) -> Option<store::Config> {
    let ram_max = collect_error(bytesize::parse(flags.text("ram-max")), errors);
    let ram_hard_max = collect_error(bytesize::parse(flags.text("ram-hard-max")), errors);
    let disk_max = collect_error(bytesize::parse(flags.text("disk-max")), errors);
    let admission = collect_error(Admission::parse(flags.text("admit")), errors);
    let hint_mode = collect_error(HintMode::parse(flags.text("hint-mode")), errors);
    let ram_dir = collect_error(absolute(flags, "ram-dir"), errors);
    let disk_dir = collect_error(absolute(flags, "disk-dir"), errors);
    Some(store::Config {
        ram_dir: ram_dir?,
        disk_dir: disk_dir?,
        ram_max: ram_max?,
        ram_hard_max: ram_hard_max?,
        disk_max: disk_max?,
        admission: admission?,
        hint_mode: hint_mode?,
        promote_on_disk_hit: flags.boolean("promote-on-disk-hit"),
        inject_write_back_delay: injected_delay(flags, "inject-write-back-delay"),
    })
}

/// A negative delay is none, as Go's Sleep has it.
fn injected_delay(flags: &FlagSet, name: &str) -> Duration {
    Duration::from_nanos(flags.duration(name).max(0).unsigned_abs())
}

/// A positive duration, or none as None.
fn duration_or_none(flag_name: &str, text: &str) -> Result<Option<Duration>, String> {
    if text == "none" {
        return Ok(None);
    }
    match crate::duration::parse(text) {
        Ok(nanos) if nanos > 0 => Ok(Some(Duration::from_nanos(nanos.unsigned_abs()))),
        _ => Err(format!("--{flag_name} {text:?}: want a positive duration or none")),
    }
}

fn collect_error<T>(parsed: Result<T, String>, errors: &mut Vec<String>) -> Option<T> {
    parsed.map_err(|error| errors.push(error)).ok()
}

fn absolute(flags: &mut FlagSet, name: &str) -> Result<std::path::PathBuf, String> {
    let path = crate::os::absolute(flags.text(name)).map_err(|e| format!("{name}: {e}"))?;
    let text = path.to_str().ok_or_else(|| format!("{path:?} is not UTF-8"))?;
    flags.replace(name, text.to_owned());
    Ok(path)
}
