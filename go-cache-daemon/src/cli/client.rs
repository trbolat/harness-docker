use std::io::BufReader;

use super::{Failure, FlagSet, Kind};
use crate::client::Config;

pub(super) fn run(args: &[String]) -> Result<(), Failure> {
    let (check, args) = match args.split_first() {
        Some((first, rest)) if first == "--check" => (true, rest),
        _ => (false, args),
    };
    let mut flags = FlagSet::new(
        "client",
        &[
            ("socket", Kind::Text, "unix socket of the daemon"),
            ("fallback-dir", Kind::Text, "where bodies go without a daemon"),
            ("rpc-timeout", Kind::Duration, "a daemon reply slower than this ends the use of the daemon"),
            ("log-dir", Kind::Text, "directory the client writes its fallback events under"),
            ("inject-get-err", Kind::Bool, "test only: fail every get"),
            ("inject-put-err", Kind::Bool, "test only: fail every put"),
        ],
    );
    flags.parse(args)?;
    flags.require_only_flags()?;
    let rpc_timeout = flags.positive_duration("rpc-timeout")?;
    let config = Config {
        socket: flags.text("socket").into(),
        fallback_dir: crate::os::absolute(flags.text("fallback-dir"))
            .map_err(|e| format!("fallback directory: {e}"))?,
        log_dir: crate::os::absolute(flags.text("log-dir")).map_err(|e| format!("log directory: {e}"))?,
        rpc_timeout,
        inject_get_err: flags.boolean("inject-get-err"),
        inject_put_err: flags.boolean("inject-put-err"),
    };
    if check {
        return Ok(());
    }
    crate::client::run(config, BufReader::with_capacity(64 << 10, std::io::stdin().lock()))?;
    Ok(())
}
