use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use super::{Failure, FlagSet, Kind};
use crate::bytesize;
use crate::daemon::Config;
use crate::policy::AdmissionLimit;
use crate::store;

const DEFINED: &[(&str, Kind, &str)] = &[
    ("socket", Kind::Text, "unix socket to serve on"),
    ("ram-dir", Kind::Text, "RAM tier directory (on a tmpfs)"),
    ("disk-dir", Kind::Text, "disk tier directory"),
    ("fallback-dir", Kind::Text, "where clients write bodies when no daemon answers"),
    ("ram-max", Kind::Text, "RAM tier soft cap: bytes, NNMB or NNGB"),
    ("ram-hard-max", Kind::Text, "what pinned files may fill the RAM tier to, at least --ram-max"),
    ("disk-max", Kind::Text, "disk tier cap: bytes, NNMB or NNGB"),
    ("admit", Kind::Text, "what eviction writes to disk: size_lt:<size>"),
    ("promote-on-disk-hit", Kind::Bool, "true|false: copy a disk hit into RAM"),
    ("watch-worktrees", Kind::Text, "how often to look for removed worktrees and forget them: <dur>|none"),
    ("idle-shrink", Kind::Duration, "how long without a client before the RAM tier is emptied"),
    ("stats-interval", Kind::Duration, "time between two stats samples"),
    ("flush-on-shutdown", Kind::Bool, "true|false: write the admitted RAM entries to disk on a clean shutdown"),
    ("log-dir", Kind::Text, "directory the daemon writes its stats and events under"),
    ("inject-delay", Kind::Duration, "test only: delay every get and put"),
    ("inject-write-back-delay", Kind::Duration, "test only: delay every write-back"),
];

pub(super) fn run(args: &[String], signalled: UnixStream) -> Result<(), Failure> {
    let config = config_from(args)?;
    crate::daemon::run(config, signalled)?;
    Ok(())
}

pub(super) fn config_from(args: &[String]) -> Result<Config, Failure> {
    let mut flags = FlagSet::new("daemon", DEFINED);
    flags.parse(args)?;
    flags.require_only_flags()?;
    let stats_interval = flags.positive_duration("stats-interval")?;
    let idle_shrink = flags.positive_duration("idle-shrink")?;
    let mut errors = Vec::new();
    let ram_dir = collect_error(make_path_flag_absolute(&mut flags, "ram-dir"), &mut errors);
    let disk_dir = collect_error(make_path_flag_absolute(&mut flags, "disk-dir"), &mut errors);
    let store = match (ram_dir, disk_dir) {
        (Some(ram_dir), Some(disk_dir)) => match store_config(&flags, ram_dir, disk_dir) {
            Ok(store) => Some(store),
            Err(mut store_errors) => {
                errors.append(&mut store_errors);
                None
            }
        },
        _ => None,
    };
    let watch_worktrees =
        collect_error(duration_or_none("watch-worktrees", flags.text("watch-worktrees")), &mut errors);
    let fallback_dir = collect_error(make_path_flag_absolute(&mut flags, "fallback-dir"), &mut errors);
    let log_dir = collect_error(make_path_flag_absolute(&mut flags, "log-dir"), &mut errors);
    let (Some(store), Some(watch_worktrees), Some(fallback_dir), Some(log_dir), true) =
        (store, watch_worktrees, fallback_dir, log_dir, errors.is_empty())
    else {
        return Err(Failure::Failed(format!("flags: {}", errors.join("\n"))));
    };
    store.validate_ram_caps().map_err(|error| Failure::Failed(format!("flags: {error}")))?;
    let config = Config {
        socket: flags.text("socket").into(),
        store,
        fallback_dir,
        log_dir,
        stats_interval,
        idle_shrink,
        flush_on_shutdown: flags.boolean("flush-on-shutdown"),
        inject_delay: injected_delay(&flags, "inject-delay"),
        watch_worktrees,
        flags: flags.values(),
    };
    Ok(config)
}

fn store_config(flags: &FlagSet, ram_dir: PathBuf, disk_dir: PathBuf) -> Result<store::Config, Vec<String>> {
    let mut errors = Vec::new();
    let ram_max = collect_error(bytesize::parse(flags.text("ram-max")), &mut errors);
    let ram_hard_max = collect_error(bytesize::parse(flags.text("ram-hard-max")), &mut errors);
    let disk_max = collect_error(bytesize::parse(flags.text("disk-max")), &mut errors);
    let admission = collect_error(AdmissionLimit::parse(flags.text("admit")), &mut errors);
    let (Some(ram_max), Some(ram_hard_max), Some(disk_max), Some(admission)) =
        (ram_max, ram_hard_max, disk_max, admission)
    else {
        return Err(errors);
    };
    Ok(store::Config {
        ram_dir,
        disk_dir,
        ram_max,
        ram_hard_max,
        disk_max,
        admission,
        promote_on_disk_hit: flags.boolean("promote-on-disk-hit"),
        inject_write_back_delay: injected_delay(flags, "inject-write-back-delay"),
    })
}

/// A negative delay is none, as Go's Sleep has it.
fn injected_delay(flags: &FlagSet, name: &str) -> Duration {
    Duration::from_nanos(flags.duration(name).max(0).unsigned_abs())
}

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

fn make_path_flag_absolute(flags: &mut FlagSet, name: &str) -> Result<std::path::PathBuf, String> {
    let path = crate::os::absolute(flags.text(name)).map_err(|e| format!("{name}: {e}"))?;
    flags.replace(name, crate::files::path_text(&path)?);
    Ok(path)
}
