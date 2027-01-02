//! The subcommands, their flags and exit codes.

mod client;
mod control;
mod daemon;
mod flags;
mod report;
mod supervise;

use std::os::unix::net::UnixStream;
use std::process::ExitCode;

use flags::{FlagSet, Kind};

const USAGE: &str = "usage: go-cache-daemon daemon|client|supervise|report|stats|worktree-drop|shutdown [flags]";

enum Failure {
    /// Help was asked for and has been printed.
    Help,
    /// A required flag is missing: exit 2.
    Refused(String),
    /// Exit 1.
    Failed(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure::Failed(message)
    }
}

impl From<crate::wire::CallError> for Failure {
    fn from(error: crate::wire::CallError) -> Failure {
        Failure::Failed(error.to_string())
    }
}

pub fn run(args: &[String]) -> ExitCode {
    match dispatch(args) {
        Ok(()) | Err(Failure::Help) => ExitCode::SUCCESS,
        Err(Failure::Refused(message)) => {
            eprintln!("go-cache-daemon: {message}");
            ExitCode::from(2)
        }
        Err(Failure::Failed(message)) => {
            eprintln!("go-cache-daemon: {message}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(args: &[String]) -> Result<(), Failure> {
    let Some((name, args)) = args.split_first() else { return Err(Failure::Failed(USAGE.into())) };
    match name.as_str() {
        "daemon" => daemon::run(args, require_signals(crate::os::catch_termination())?),
        "supervise" => supervise::run(args, require_signals(crate::os::catch_termination_and_child_exit())?),
        "client" => {
            let _signals = require_signals(crate::os::catch_termination())?;
            client::run(args)
        }
        "report" => report::run(args),
        "stats" => control::stats(args),
        "worktree-drop" => control::worktree_drop(args),
        "shutdown" => control::shutdown(args),
        _ => Err(Failure::Failed(format!("unknown subcommand {name:?}; {USAGE}"))),
    }
}

fn require_signals(signals: std::io::Result<UnixStream>) -> Result<UnixStream, Failure> {
    signals.map_err(|e| Failure::Failed(format!("catch signals: {e}")))
}
