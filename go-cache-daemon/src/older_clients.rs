//! Client processes of this binary that were started before this process.
//! A go command keeps the paths the daemon handed it until it ends, so a new
//! daemon run must leave those files alone while such a client is alive.

use std::io;
use std::path::{Path, PathBuf};

pub struct OlderClients {
    exe: PathBuf,
    started: u64,
    proc_root: PathBuf,
}

impl OlderClients {
    pub fn for_current_process() -> io::Result<OlderClients> {
        OlderClients::in_proc(Path::new("/proc"))
    }

    fn in_proc(proc_root: &Path) -> io::Result<OlderClients> {
        Ok(OlderClients {
            exe: std::fs::read_link(proc_root.join("self/exe"))?,
            started: process_start_ticks(proc_root, "self")?,
            proc_root: proc_root.to_path_buf(),
        })
    }

    /// Whether such a client process is alive.
    pub fn any_alive(&self) -> io::Result<bool> {
        for entry in std::fs::read_dir(&self.proc_root)? {
            let entry = entry?;
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            match is_older_client(&self.proc_root, pid, &self.exe, self.started) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                // The process ended while it was being read, or it belongs to
                // another user and cannot be this daemon's client.
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {}
                Err(error) => eprintln!("read process {pid}: {error}"),
            }
        }
        Ok(false)
    }
}

fn is_older_client(proc_root: &Path, pid: u32, own_exe: &Path, daemon_started: u64) -> io::Result<bool> {
    if std::fs::read_link(proc_root.join(format!("{pid}/exe")))? != own_exe {
        return Ok(false);
    }
    let cmdline = std::fs::read(proc_root.join(format!("{pid}/cmdline")))?;
    let mut args = cmdline.split(|&byte| byte == 0);
    args.next();
    if args.next() != Some(b"client".as_slice()) {
        return Ok(false);
    }
    Ok(process_start_ticks(proc_root, pid)? < daemon_started)
}

fn process_start_ticks(proc_root: &Path, pid: impl std::fmt::Display) -> io::Result<u64> {
    parse_start_ticks(&std::fs::read_to_string(proc_root.join(format!("{pid}/stat")))?)
}

/// The 22nd field of a process's stat line, counted after the parenthesized
/// command name, which may itself contain spaces and parentheses.
fn parse_start_ticks(stat: &str) -> io::Result<u64> {
    let (_, rest) = stat.rsplit_once(')').ok_or_else(|| io::Error::other("no command name in stat"))?;
    let field = rest.split_whitespace().nth(19).ok_or_else(|| io::Error::other("no start time in stat"))?;
    field.parse::<u64>().map_err(|error| io::Error::other(format!("start time {field:?}: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_time_is_field_22_after_the_command_name() {
        let stat = "1234 (a) b) R 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654321 20";
        assert_eq!(parse_start_ticks(stat).unwrap(), 987_654_321);
        assert!(parse_start_ticks("1234 no-command").is_err());
        assert!(parse_start_ticks("1234 (comm) R 1 2").is_err());
    }
}
