//! The program that started a go command, as `/proc` shows it.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use crate::go_args::lists_export_files;
use crate::proc_stat::ProcStat;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Caller {
    pid: u32,
    start_ticks: u64,
}

impl Caller {
    /// The parent of the go command that started the client, when that command
    /// is a `go list -export`.
    pub fn of_go_list_export(proc_root: &Path, client_pid: i64) -> io::Result<Option<Caller>> {
        let go = ProcStat::read(proc_root, client_pid)?.parent;
        if !lists_export_files(&arguments(proc_root, go)?) {
            return Ok(None);
        }
        let pid = ProcStat::read(proc_root, go)?.parent;
        // Init adopted a go command whose caller is gone, and would hold its
        // files as long as the container runs; 0 is a caller outside it.
        if pid <= 1 {
            return Ok(None);
        }
        Ok(Some(Caller { pid, start_ticks: ProcStat::read(proc_root, pid)?.start_ticks }))
    }

    /// A caller that cannot be read counts as running.
    pub fn has_exited(&self, proc_root: &Path) -> bool {
        match ProcStat::read(proc_root, self.pid) {
            Ok(stat) => stat.start_ticks != self.start_ticks,
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
    }
}

fn arguments(proc_root: &Path, pid: u32) -> io::Result<Vec<OsString>> {
    let cmdline = std::fs::read(proc_root.join(format!("{pid}/cmdline")))?;
    Ok(cmdline.split(|&byte| byte == 0).skip(1).map(|arg| OsString::from_vec(arg.to_vec())).collect())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const CLIENT: u32 = 30;
    const GO: u32 = 20;
    const CALLER: u32 = 10;

    /// A `/proc` of a client started by a go command started by a caller.
    struct FakeProc(PathBuf);

    impl FakeProc {
        fn new(name: &str) -> FakeProc {
            let root = std::env::temp_dir().join(format!("go-cache-daemon-caller-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let proc = FakeProc(root);
            proc.process(CLIENT, GO, 300, "go-cache-daemon client");
            proc.process(GO, CALLER, 200, "go list -export ./...");
            proc.process(CALLER, 1, 100, "linter run");
            proc.process(1, 0, 1, "init");
            proc
        }

        fn process(&self, pid: u32, parent: u32, start_ticks: u64, command: &str) {
            let dir = self.0.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let stat = format!("{pid} (a) b) S {parent} 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 {start_ticks} 21");
            std::fs::write(dir.join("stat"), stat).unwrap();
            std::fs::write(dir.join("cmdline"), format!("{}\0", command.replace(' ', "\0"))).unwrap();
        }

        fn caller(&self) -> io::Result<Option<Caller>> {
            Caller::of_go_list_export(&self.0, i64::from(CLIENT))
        }
    }

    impl Drop for FakeProc {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_caller_is_the_parent_of_a_go_list_export() {
        let proc = FakeProc::new("parent");
        assert_eq!(proc.caller().unwrap(), Some(Caller { pid: CALLER, start_ticks: 100 }));

        proc.process(GO, CALLER, 200, "go build ./...");
        assert_eq!(proc.caller().unwrap(), None);
    }

    #[test]
    fn a_go_command_adopted_by_init_has_no_caller() {
        let proc = FakeProc::new("orphan");
        proc.process(GO, 1, 200, "go list -export ./...");
        assert_eq!(proc.caller().unwrap(), None);
    }

    #[test]
    fn a_caller_has_exited_when_its_process_is_gone_or_its_id_reused() {
        let proc = FakeProc::new("exit");
        let caller = proc.caller().unwrap().unwrap();
        assert!(!caller.has_exited(&proc.0));

        proc.process(CALLER, 1, 999, "another program");
        assert!(caller.has_exited(&proc.0), "a reused process ID counted as the caller");

        proc.process(CALLER, 1, 100, "linter run");
        std::fs::write(proc.0.join("10/stat"), "garbled").unwrap();
        assert!(!caller.has_exited(&proc.0), "an unreadable caller counted as gone");

        std::fs::remove_dir_all(proc.0.join("10")).unwrap();
        assert!(caller.has_exited(&proc.0));
    }
}
