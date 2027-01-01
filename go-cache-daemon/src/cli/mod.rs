//! The subcommands, their flags and exit codes.

mod client;
mod control;
mod daemon;
mod flags;

use std::os::unix::net::UnixStream;
use std::process::ExitCode;

use flags::{FlagSet, Kind};

const USAGE: &str = "usage: go-cache-daemon daemon|client|stats|hint|shutdown [flags]";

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
    let outcome = crate::os::catch_termination()
        .map_err(|e| Failure::Failed(format!("catch signals: {e}")))
        .and_then(|signalled| dispatch(args, signalled));
    match outcome {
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

fn dispatch(args: &[String], signalled: UnixStream) -> Result<(), Failure> {
    let Some((name, args)) = args.split_first() else { return Err(Failure::Failed(USAGE.into())) };
    match name.as_str() {
        "daemon" => daemon::run(args, signalled),
        "client" => client::run(args),
        "stats" => control::stats(args),
        "hint" => control::hint(args),
        "shutdown" => control::shutdown(args),
        _ => Err(Failure::Failed(format!("unknown subcommand {name:?}; {USAGE}"))),
    }
}
