use std::os::unix::net::UnixStream;

use super::{Failure, daemon};

pub(super) fn run(args: &[String], signalled: UnixStream) -> Result<(), Failure> {
    let (check, daemon_args) = match args.split_first() {
        Some((first, rest)) if first == "--check" => (true, rest),
        _ => (false, args),
    };
    let config = daemon::config_from(daemon_args)?;
    if check {
        return Ok(());
    }
    crate::supervisor::run(args, &config.log_dir, signalled).map_err(Failure::Failed)
}
