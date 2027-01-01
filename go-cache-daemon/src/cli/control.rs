use std::io::Write;
use std::path::Path;

use super::{Failure, FlagSet, Kind};
use crate::wire::{Conn, Op, Request};

/// Parses --socket and connects; the positional arguments stay in the returned
/// flag set.
fn dial(name: &'static str, args: &[String]) -> Result<(Conn, FlagSet), Failure> {
    let mut flags = FlagSet::new(name, &[("socket", Kind::Text, "unix socket of the daemon")]);
    flags.parse(args)?;
    flags.require_all()?;
    let socket = flags.text("socket");
    let conn = Conn::dial(Path::new(socket), None).map_err(|e| format!("dial {socket}: {e}"))?;
    Ok((conn, flags))
}

fn print_result(conn: &Conn, request: Request) -> Result<(), Failure> {
    let mut line = String::new();
    if let Some(result) = conn.ask(request)?.result {
        result.write(&mut line);
    }
    writeln!(std::io::stdout(), "{line}").map_err(|e| Failure::Failed(e.to_string()))
}

pub(super) fn stats(args: &[String]) -> Result<(), Failure> {
    let (conn, _) = dial("stats", args)?;
    print_result(&conn, Request { op: Op::Stats, ..Default::default() })
}

pub(super) fn hint(args: &[String]) -> Result<(), Failure> {
    let (conn, flags) = dial("hint", args)?;
    match flags.args() {
        [command, root] if command == "forget-worktree" && Path::new(root).is_absolute() => {
            let root = crate::os::clean(Path::new(root));
            let root = root.to_str().ok_or_else(|| format!("{root:?} is not UTF-8"))?.to_owned();
            print_result(&conn, Request { op: Op::ForgetWorktree, root, ..Default::default() })
        }
        _ => Err(Failure::Failed(
            "usage: go-cache-daemon hint --socket <path> forget-worktree <absolute worktree root>".into(),
        )),
    }
}

/// Returns once that daemon is gone, so its directories can be removed; under
/// `supervise` a new daemon starts after the pause.
pub(super) fn shutdown(args: &[String]) -> Result<(), Failure> {
    let (conn, _) = dial("shutdown", args)?;
    conn.ask(Request { op: Op::Shutdown, ..Default::default() })?;
    conn.wait_closed();
    Ok(())
}
