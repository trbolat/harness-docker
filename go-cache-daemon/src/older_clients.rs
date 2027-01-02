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
        self.any_started_before(self.started)
    }

    /// Whether any client process of this binary is alive, whatever its age.
    pub fn any_client_alive(&self) -> io::Result<bool> {
        self.any_started_before(u64::MAX)
    }

    fn any_started_before(&self, cutoff: u64) -> io::Result<bool> {
        for entry in std::fs::read_dir(&self.proc_root)? {
            let entry = entry?;
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            match client_start(&self.proc_root, pid, &self.exe) {
                Ok(Some(Ok(started))) => {
                    if started < cutoff {
                        return Ok(true);
                    }
                }
                Ok(Some(Err(error))) if error.kind() == io::ErrorKind::NotFound => {}
                // A client whose start time cannot be read counts as alive.
                Ok(Some(Err(_))) => return Ok(true),
                Ok(None) => {}
                // The process ended while it was being read, or it belongs to
                // another user and cannot be this daemon's client.
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {}
                Err(error) => eprintln!("read process {pid}: {error}"),
            }
        }
        Ok(false)
    }
}

/// None for a process whose executable is not this binary or whose command
/// line shows it is not a client; Some for its start ticks, which may be
/// unreadable. An unreadable command line is Some(Err), so it counts as a
/// client.
fn client_start(proc_root: &Path, pid: u32, own_exe: &Path) -> io::Result<Option<io::Result<u64>>> {
    if std::fs::read_link(proc_root.join(format!("{pid}/exe")))? != own_exe {
        return Ok(None);
    }
    let cmdline = match std::fs::read(proc_root.join(format!("{pid}/cmdline"))) {
        Ok(cmdline) => cmdline,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Ok(Some(Err(error))),
    };
    let mut args = cmdline.split(|&byte| byte == 0);
    args.next();
    if args.next() != Some(b"client".as_slice()) {
        return Ok(None);
    }
    Ok(Some(process_start_ticks(proc_root, pid)))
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

    fn stat_line(start_ticks: u64) -> String {
        format!("1234 (client) R 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 {start_ticks} 20")
    }

    fn fake_proc(root: &Path) {
        let exe = std::fs::read_link("/proc/self/exe").unwrap();
        std::fs::create_dir_all(root.join("self")).unwrap();
        std::os::unix::fs::symlink(&exe, root.join("self/exe")).unwrap();
        std::fs::write(root.join("self/stat"), stat_line(100)).unwrap();
        std::fs::create_dir_all(root.join("123")).unwrap();
        std::os::unix::fs::symlink(&exe, root.join("123/exe")).unwrap();
        std::fs::write(root.join("123/cmdline"), b"go-cache-daemon\0client\0").unwrap();
    }

    #[test]
    fn an_unreadable_stat_counts_as_an_older_client_but_a_gone_process_does_not() {
        let root = std::env::temp_dir().join(format!("older-clients-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        fake_proc(&root);
        std::fs::write(root.join("123/stat"), stat_line(50)).unwrap();
        let older = OlderClients::in_proc(&root).unwrap();
        assert!(older.any_alive().unwrap(), "an older client was missed");

        std::fs::write(root.join("123/stat"), stat_line(150)).unwrap();
        assert!(!older.any_alive().unwrap(), "a newer client counted as older");

        std::fs::remove_file(root.join("123/stat")).unwrap();
        std::fs::create_dir(root.join("123/stat")).unwrap();
        assert!(older.any_alive().unwrap(), "an unreadable stat was not counted as alive");

        std::fs::remove_dir(root.join("123/stat")).unwrap();
        assert!(!older.any_alive().unwrap(), "a process that no longer exists counted as alive");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_unreadable_cmdline_counts_as_an_older_client() {
        let root = std::env::temp_dir().join(format!("older-clients-cmdline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        fake_proc(&root);
        std::fs::write(root.join("123/stat"), stat_line(150)).unwrap();
        let older = OlderClients::in_proc(&root).unwrap();
        assert!(!older.any_alive().unwrap(), "a newer client counted as older");

        std::fs::remove_file(root.join("123/cmdline")).unwrap();
        std::fs::create_dir(root.join("123/cmdline")).unwrap();
        assert!(older.any_alive().unwrap(), "an unreadable cmdline was not counted as alive");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
