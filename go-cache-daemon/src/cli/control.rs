use std::io::Write;
use std::path::Path;

use super::{Failure, FlagSet, Kind};
use crate::wire::{Conn, Op, Request};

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
    if let Some(answer) = conn.ask(request)?.result {
        answer.write(&mut line);
    }
    writeln!(std::io::stdout(), "{line}").map_err(|e| Failure::Failed(e.to_string()))
}

pub(super) fn stats(args: &[String]) -> Result<(), Failure> {
    let (conn, _) = dial("stats", args)?;
    print_result(&conn, Request { op: Op::Stats, ..Default::default() })
}

pub(super) fn worktree_drop(args: &[String]) -> Result<(), Failure> {
    let (conn, flags) = dial("worktree-drop", args)?;
    match flags.args() {
        [command, root] if command == "forget-worktree" && Path::new(root).is_absolute() => {
            let root = crate::files::path_text(&crate::os::clean(Path::new(root)))?;
            print_result(&conn, Request { op: Op::ForgetWorktree, root, ..Default::default() })
        }
        _ => Err(Failure::Failed(
            "usage: go-cache-daemon worktree-drop --socket <path> forget-worktree <absolute worktree root>".into(),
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
