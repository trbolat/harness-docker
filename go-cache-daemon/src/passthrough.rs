//! What the guarded `go` symlink does: run the real `go`, without the cache
//! program for the commands Go caches only in its own disk cache, and give the
//! `go tool` executable and `go run` program back the cache program while
//! `go generate` and the tool's own build still write Go's disk cache.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

const RUN_GOCACHEPROG: &str = "GO_CACHE_DAEMON_RUN_GOCACHEPROG";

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
    let subcommand = subcommand_position(&args);
    match subcommand.and_then(|index| args[index].to_str().map(|name| (index, name))) {
        Some((index, "tool")) => exec_tool(&next, &program, &args, index, global_chdir(&args[..index])),
        Some((index, "run")) => exec_run(&next, &program, &args, index, &own),
        Some((_, "generate")) => exec_go(&next, &program, &args, true),
        _ => exec_go(&next, &program, &args, false),
    }
}

pub fn exec_wrapped_program() -> Option<ExitCode> {
    let gocacheprog = std::env::var_os(RUN_GOCACHEPROG)?;
    let mut args = std::env::args_os();
    args.next()?;
    let program = args.next()?;
    if !Path::new(&program).is_absolute() {
        return None;
    }
    let args: Vec<OsString> = args.collect();
    let mut command = Command::new(&program);
    command.arg0(&program).args(&args);
    command.env_remove(RUN_GOCACHEPROG);
    command.env("GOCACHEPROG", gocacheprog);
    Some(replace_process(command, Path::new(&program)))
}

fn replace_process(mut command: Command, program: &Path) -> ExitCode {
    // `Command::exec`, not a raw `execv`: it puts SIGPIPE back to its default,
    // which Rust's startup set to ignored.
    let error = command.exec();
    eprintln!("go: run {}: {error}", program.display());
    ExitCode::from(126)
}

fn exec_go(next: &Path, program: &OsStr, args: &[OsString], remove_gocacheprog: bool) -> ExitCode {
    let mut command = Command::new(next);
    command.arg0(program).args(args);
    if remove_gocacheprog {
        command.env_remove("GOCACHEPROG");
    }
    replace_process(command, next)
}

fn exec_run(next: &Path, program: &OsStr, args: &[OsString], run_index: usize, own: &Path) -> ExitCode {
    let gocacheprog = std::env::var_os("GOCACHEPROG");
    let wraps_program =
        gocacheprog.is_some() && targets_host() && !goflags_sets_exec(std::env::var_os("GOFLAGS").as_deref());
    let mut command = Command::new(next);
    command.arg0(program);
    command.env_remove("GOCACHEPROG");
    if wraps_program {
        let insert_at = run_exec_position(args, run_index);
        command.args(&args[..insert_at]);
        command.arg("-exec");
        command.arg(quoted_exec_word(own.as_os_str()));
        command.args(&args[insert_at..]);
        command.env(RUN_GOCACHEPROG, gocacheprog.unwrap_or_default());
    } else {
        command.args(args);
    }
    replace_process(command, next)
}

fn targets_host() -> bool {
    let env_matches = |name: &str, host: &str| match std::env::var_os(name) {
        Some(value) => value.as_os_str() == OsStr::new(host),
        None => true,
    };
    env_matches("GOOS", host_goos()) && env_matches("GOARCH", host_goarch())
}

fn host_goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

fn host_goarch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

fn goflags_sets_exec(goflags: Option<&OsStr>) -> bool {
    let Some(goflags) = goflags.and_then(OsStr::to_str) else {
        return false;
    };
    goflags
        .split_whitespace()
        .any(|word| word == "-exec" || word == "--exec" || word.starts_with("-exec=") || word.starts_with("--exec="))
}

fn run_exec_position(args: &[OsString], run_index: usize) -> usize {
    let after_run = run_index + 1;
    match args.get(after_run).and_then(|arg| arg.to_str()) {
        Some("-C" | "--C") if args.len() > after_run + 1 => after_run + 2,
        Some(flag) if flag.starts_with("-C=") || flag.starts_with("--C=") => after_run + 1,
        _ => after_run,
    }
}

fn quoted_exec_word(program: &OsStr) -> OsString {
    let bytes = program.as_encoded_bytes();
    let has_space = bytes.iter().any(|&byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'));
    let has_single = bytes.contains(&b'\'');
    let has_double = bytes.contains(&b'"');
    if !has_space && !has_single && !has_double {
        return program.to_os_string();
    }
    let quote = if !has_single {
        b'\''
    } else if !has_double {
        b'"'
    } else {
        return program.to_os_string();
    };
    let mut quoted = Vec::with_capacity(bytes.len() + 2);
    quoted.push(quote);
    quoted.extend_from_slice(bytes);
    quoted.push(quote);
    OsString::from_vec(quoted)
}

fn subcommand_position(args: &[OsString]) -> Option<usize> {
    let mut index = 0;
    while index < args.len() {
        match args[index].to_str() {
            Some("-C" | "--C") => index += 2,
            Some(flag) if flag.starts_with("-C=") || flag.starts_with("--C=") => index += 1,
            _ => return Some(index),
        }
    }
    None
}

fn global_chdir(leading: &[OsString]) -> Option<OsString> {
    let mut index = 0;
    let mut chdir = None;
    while index < leading.len() {
        match leading[index].to_str() {
            Some("-C" | "--C") => {
                chdir = leading.get(index + 1).cloned();
                index += 2;
            }
            Some(flag) if flag.starts_with("-C=") || flag.starts_with("--C=") => {
                chdir = flag.split_once('=').map(|(_, dir)| OsString::from(dir));
                index += 1;
            }
            _ => break,
        }
    }
    chdir
}

struct ToolInvocation<'a> {
    name: &'a OsStr,
    flags: &'a [OsString],
    terminator: bool,
    args: &'a [OsString],
    print_only: bool,
    chdir: Option<OsString>,
}

fn parse_tool<'a>(rest: &'a [OsString], global_chdir: Option<OsString>) -> Option<ToolInvocation<'a>> {
    let mut index = 0;
    let mut print_only = false;
    let mut tool_chdir = None;
    while index < rest.len() {
        let arg = &rest[index];
        if arg == "--" {
            return Some(ToolInvocation {
                name: rest.get(index + 1)?,
                flags: &rest[..index],
                terminator: true,
                args: &rest[index + 2..],
                print_only,
                chdir: tool_chdir.or(global_chdir),
            });
        }
        let Some(text) = arg.to_str() else {
            return Some(ToolInvocation {
                name: arg,
                flags: &rest[..index],
                terminator: false,
                args: &rest[index + 1..],
                print_only,
                chdir: tool_chdir.or(global_chdir),
            });
        };
        match text {
            "-n" | "--n" => {
                print_only = true;
                index += 1;
            }
            "-modcacherw" | "--modcacherw" => index += 1,
            "-modfile" | "--modfile" | "-overlay" | "--overlay" | "-C" | "--C" => {
                let value = rest.get(index + 1)?;
                if index == 0 && matches!(text, "-C" | "--C") {
                    tool_chdir = Some(value.clone());
                }
                index += 2;
            }
            flag if flag.starts_with('-') && flag != "-" => {
                if let Some(enabled) = bool_flag_value(flag, "-n", "--n") {
                    print_only = enabled;
                    index += 1;
                } else if bool_flag_value(flag, "-modcacherw", "--modcacherw").is_some()
                    || string_flag_value(flag, "-modfile", "--modfile").is_some()
                    || string_flag_value(flag, "-overlay", "--overlay").is_some()
                {
                    index += 1;
                } else {
                    let chdir = string_flag_value(flag, "-C", "--C")?;
                    if index == 0 {
                        tool_chdir = Some(OsString::from(chdir));
                    }
                    index += 1;
                }
            }
            _ => {
                return Some(ToolInvocation {
                    name: arg,
                    flags: &rest[..index],
                    terminator: false,
                    args: &rest[index + 1..],
                    print_only,
                    chdir: tool_chdir.or(global_chdir),
                });
            }
        }
    }
    None
}

fn bool_flag_value(flag: &str, short: &str, long: &str) -> Option<bool> {
    let value = flag
        .strip_prefix(short)
        .and_then(|value| value.strip_prefix('='))
        .or_else(|| flag.strip_prefix(long).and_then(|value| value.strip_prefix('=')))?;
    match value {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => Some(true),
        "0" | "f" | "F" | "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

fn string_flag_value<'a>(flag: &'a str, short: &str, long: &str) -> Option<&'a str> {
    flag.strip_prefix(short)
        .and_then(|value| value.strip_prefix('='))
        .or_else(|| flag.strip_prefix(long).and_then(|value| value.strip_prefix('=')))
}

fn exec_tool(
    next: &Path,
    program: &OsStr,
    args: &[OsString],
    tool_index: usize,
    global_chdir: Option<OsString>,
) -> ExitCode {
    let rest = &args[tool_index + 1..];
    let Some(invocation) = parse_tool(rest, global_chdir) else {
        return exec_go(next, program, args, true);
    };
    if invocation.print_only {
        return exec_go(next, program, args, true);
    }
    if invocation.name == OsStr::new("dist") {
        return exec_go(next, program, args, true);
    }
    let executable = match build_tool(next, program, args, tool_index, &invocation) {
        Ok(executable) => executable,
        Err(code) => return code,
    };
    let goroot = match go_root(next, program, invocation.chdir.as_deref()) {
        Ok(goroot) => goroot,
        Err(code) => return code,
    };
    let mut command = Command::new(&executable);
    command.args(invocation.args);
    if let Some(chdir) = invocation.chdir.as_deref() {
        command.current_dir(chdir);
    }
    command.env("GOROOT", &goroot);
    let path = prepend_goroot_bin(Path::new(&goroot).join("bin"), std::env::var_os("PATH"));
    command.env("PATH", path);
    // The tool replaces this process, so its exit status and signals are its own.
    replace_process(command, Path::new(&executable))
}

fn build_tool(
    next: &Path,
    program: &OsStr,
    args: &[OsString],
    tool_index: usize,
    invocation: &ToolInvocation<'_>,
) -> Result<OsString, ExitCode> {
    let mut command = Command::new(next);
    command.arg0(program);
    command.args(&args[..=tool_index]);
    command.args(invocation.flags);
    command.arg("-n");
    if invocation.terminator {
        command.arg("--");
    }
    command.arg(invocation.name);
    command.env_remove("GOCACHEPROG");
    command.stdin(Stdio::inherit()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("go: run {}: {error}", next.display());
            return Err(ExitCode::from(126));
        }
    };
    if !output.status.success() {
        return Err(exit_status_code(output.status));
    }
    output_path(output.stdout).ok_or_else(|| {
        eprintln!("go: go tool -n printed no executable path");
        ExitCode::from(1)
    })
}

fn go_root(next: &Path, program: &OsStr, chdir: Option<&OsStr>) -> Result<OsString, ExitCode> {
    let mut command = Command::new(next);
    command.arg0(program);
    command.args(["env", "GOROOT"]);
    if let Some(chdir) = chdir {
        command.current_dir(chdir);
    }
    command.env_remove("GOCACHEPROG");
    command.stdin(Stdio::inherit()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("go: run {}: {error}", next.display());
            return Err(ExitCode::from(126));
        }
    };
    if !output.status.success() {
        return Err(exit_status_code(output.status));
    }
    output_path(output.stdout).ok_or_else(|| {
        eprintln!("go: go env GOROOT printed no path");
        ExitCode::from(1)
    })
}

fn output_path(mut bytes: Vec<u8>) -> Option<OsString> {
    while bytes.last().is_some_and(|&byte| byte == b'\n' || byte == b'\r') {
        bytes.pop();
    }
    if bytes.is_empty() { None } else { Some(OsString::from_vec(bytes)) }
}

fn exit_status_code(status: ExitStatus) -> ExitCode {
    if let Some(code) = status.code() {
        ExitCode::from(code as u8)
    } else if let Some(signal) = status.signal() {
        ExitCode::from((128 + signal) as u8)
    } else {
        ExitCode::from(1)
    }
}

fn prepend_goroot_bin(goroot_bin: PathBuf, path: Option<OsString>) -> OsString {
    let mut prefixed = goroot_bin.into_os_string();
    if let Some(path) = path.filter(|path| !path.is_empty()) {
        prefixed.push(":");
        prefixed.push(path);
    }
    prefixed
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

    #[test]
    fn double_dash_flags_parse_their_values() {
        assert_eq!(bool_flag_value("--n=true", "-n", "--n"), Some(true));
        assert_eq!(bool_flag_value("--n=false", "-n", "--n"), Some(false));
        assert_eq!(bool_flag_value("-n=true", "-n", "--n"), Some(true));
        assert_eq!(bool_flag_value("--n=maybe", "-n", "--n"), None);
        assert_eq!(string_flag_value("--C=dir", "-C", "--C"), Some("dir"));
        assert_eq!(string_flag_value("--modfile=x", "-modfile", "--modfile"), Some("x"));
        assert_eq!(string_flag_value("--overlay=x", "-overlay", "--overlay"), Some("x"));
        assert_eq!(string_flag_value("-modfile=x", "-modfile", "--modfile"), Some("x"));
        assert_eq!(string_flag_value("--modfilex", "-modfile", "--modfile"), None);
        assert_eq!(string_flag_value("--modfile", "-modfile", "--modfile"), None);
    }

    #[test]
    fn parse_tool_recognises_double_dash_flags() {
        let rest: Vec<OsString> = ["--C=dir", "--n=true", "--modfile=x", "--overlay=y", "probe", "arg"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let invocation = parse_tool(&rest, None).expect("a parsed tool invocation");
        assert_eq!(invocation.name, OsStr::new("probe"));
        assert!(invocation.print_only);
        assert_eq!(invocation.args, [OsString::from("arg")]);
        assert_eq!(invocation.chdir, Some(OsString::from("dir")));
    }
}
