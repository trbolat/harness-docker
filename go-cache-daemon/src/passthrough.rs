//! What the guarded `go` symlink does: run the real `go`, without the cache
//! program for the commands Go caches only in its own disk cache.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub fn invoked_as_go() -> bool {
    std::env::args_os().next().is_some_and(|program| Path::new(&program).file_name() == Some(OsStr::new("go")))
}

pub fn exec_next_go() -> ExitCode {
    let mut args = std::env::args_os();
    let program = args.next().unwrap_or_default();
    let args: Vec<OsString> = args.collect();
    let own = match std::env::current_exe().and_then(std::fs::canonicalize) {
        Ok(own) => own,
        Err(error) => {
            eprintln!("go: find the go-cache-daemon binary: {error}");
            return ExitCode::from(127);
        }
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(next) = next_go(&path, &own) else {
        eprintln!("go: no go command on PATH after {}", own.display());
        return ExitCode::from(127);
    };
    let mut command = Command::new(&next);
    command.arg0(program).args(&args);
    if keeps_its_executable_in_gocache(&args) {
        command.env_remove("GOCACHEPROG");
    }
    // `Command::exec`, not a raw `execv`: it puts SIGPIPE back to its default,
    // which Rust's startup set to ignored.
    let error = command.exec();
    eprintln!("go: run {}: {error}", next.display());
    ExitCode::from(126)
}

fn next_go(path: &OsStr, own: &Path) -> Option<PathBuf> {
    let found: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("go"))
        .filter(|go| is_executable(go))
        .collect();
    let is_own = |go: &PathBuf| std::fs::canonicalize(go).is_ok_and(|go| go == own);
    // A mise shim without a tool of its own runs the next `go` after the
    // shims, which is this binary; going back to a shim would go round in
    // circles.
    let (before, after) = found.split_at(found.iter().position(is_own).unwrap_or(0));
    after.iter().find(|go| !is_own(go) && !before.contains(go)).cloned()
}

fn is_executable(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn keeps_its_executable_in_gocache(args: &[OsString]) -> bool {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-C" | "--C") => {
                args.next();
            }
            Some(flag) if flag.starts_with("-C=") || flag.starts_with("--C=") => {}
            subcommand => return matches!(subcommand, Some("tool" | "run" | "generate")),
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            static SEQUENCE: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "go-cache-daemon-passthrough-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir.canonicalize().unwrap())
        }

        fn executable(&self, name: &str) -> PathBuf {
            let dir = self.0.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let go = dir.join("go");
            std::fs::write(&go, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
            go
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_search_goes_on_behind_its_own_entry() {
        let scratch = Scratch::new();
        let own = scratch.executable("own");
        let own = std::fs::canonicalize(own).unwrap();
        let real = scratch.executable("real");
        let shim = scratch.executable("shim");
        let first = scratch.executable("first");
        let (own_dir, real_dir, shim_dir, first_dir) =
            (own.parent().unwrap(), real.parent().unwrap(), shim.parent().unwrap(), first.parent().unwrap());
        let dir_named_go = scratch.0.join("dir-go/go");
        std::fs::create_dir_all(&dir_named_go).unwrap();
        let not_executable = scratch.0.join("noexec/go");
        std::fs::create_dir_all(not_executable.parent().unwrap()).unwrap();
        std::fs::write(&not_executable, "#!/bin/sh\n").unwrap();

        let search = |dirs: &[&Path]| {
            let path = std::env::join_paths(dirs).unwrap();
            next_go(&path, &own)
        };
        assert_eq!(search(&[own_dir, real_dir]), Some(real.clone()));
        assert_eq!(search(&[own_dir, own_dir, real_dir]), Some(real.clone()));
        assert_eq!(search(&[shim_dir, own_dir, shim_dir, real_dir]), Some(real.clone()));
        assert_eq!(search(&[first_dir, real_dir]), Some(first));
        assert_eq!(
            search(&[own_dir, dir_named_go.parent().unwrap(), not_executable.parent().unwrap(), real_dir]),
            Some(real.clone())
        );
        let with_empty = OsString::from(format!(":{}::{}", own_dir.display(), real_dir.display()));
        assert_eq!(next_go(&with_empty, &own), Some(real));
        assert_eq!(search(&[own_dir]), None);
    }
}
