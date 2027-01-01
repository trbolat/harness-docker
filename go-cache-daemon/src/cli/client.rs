use std::io::BufReader;
use std::time::Duration;

use super::{Failure, FlagSet, Kind};
use crate::client::Config;

pub(super) fn run(args: &[String]) -> Result<(), Failure> {
    let mut flags = FlagSet::new(
        "client",
        &[
            ("socket", Kind::Text, "unix socket of the daemon"),
            ("fallback-dir", Kind::Text, "where bodies go without a daemon"),
            ("rpc-timeout", Kind::Duration, "a daemon reply slower than this ends the use of the daemon"),
            ("inject-get-err", Kind::Bool, "test only: fail every get"),
            ("inject-put-err", Kind::Bool, "test only: fail every put"),
        ],
    );
    flags.parse(args)?;
    flags.require_only_flags()?;
    let timeout = flags.duration("rpc-timeout");
    if timeout <= 0 {
        let timeout = crate::duration::format(timeout);
        return Err(Failure::Failed(format!("rpc timeout {timeout}: want a positive duration")));
    }
    let config = Config {
        socket: flags.text("socket").into(),
        fallback_dir: crate::os::absolute(flags.text("fallback-dir"))
            .map_err(|e| format!("fallback directory: {e}"))?,
        rpc_timeout: Duration::from_nanos(timeout.unsigned_abs()),
        inject_get_err: flags.boolean("inject-get-err"),
        inject_put_err: flags.boolean("inject-put-err"),
    };
    crate::client::run(config, BufReader::with_capacity(64 << 10, std::io::stdin().lock()))?;
    Ok(())
}
