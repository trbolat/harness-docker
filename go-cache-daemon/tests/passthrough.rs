//! The guarded `go` symlink: the real go runs in its place, without
//! GOCACHEPROG for the commands Go caches only in its own disk cache.

mod support;

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use support::{BINARY, Scratch};

struct Passthrough {
    own: PathBuf,
    path: OsString,
}

impl Passthrough {
    fn new(scratch: &Scratch) -> Passthrough {
        let own_go = scratch.0.join("own/go");
        let fake_go = scratch.0.join("fake/go");
        std::fs::create_dir_all(own_go.parent().unwrap()).unwrap();
        std::fs::create_dir_all(fake_go.parent().unwrap()).unwrap();
        symlink(BINARY, &own_go).unwrap();
        std::fs::write(
            &fake_go,
            "#!/bin/sh\n\
             for arg in \"$@\"; do printf 'arg=<%s>\\n' \"$arg\"; done\n\
             printf 'gocacheprog=%s\\n' \"${GOCACHEPROG-<unset>}\"\n\
             printf 'pid=%s\\n' \"$$\"\n\
             printf 'cwd=%s\\n' \"$(pwd -P)\"\n\
             while IFS= read -r line; do case $line in SigIgn:*) printf '%s\\n' \"$line\";; esac; done < \"/proc/$$/status\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_go, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([own_go.parent().unwrap(), fake_go.parent().unwrap()]).unwrap();
        Passthrough { own: own_go, path }
    }

    fn invoke(&self, args: &[&str]) -> Output {
        let out =
            Command::new(&self.own).args(args).env("PATH", &self.path).env("GOCACHEPROG", "prog").output().unwrap();
        assert!(out.status.success(), "{out:?}");
        out
    }
}

fn fields(out: &Output) -> (Vec<String>, String) {
    let text = String::from_utf8_lossy(&out.stdout);
    let mut args = Vec::new();
    let mut gocacheprog = None;
    for line in text.lines() {
        if let Some(arg) = line.strip_prefix("arg=<").and_then(|arg| arg.strip_suffix('>')) {
            args.push(arg.to_owned());
        } else if let Some(value) = line.strip_prefix("gocacheprog=") {
            gocacheprog = Some(value.to_owned());
        }
    }
    (args, gocacheprog.expect("a gocacheprog line"))
}

#[test]
fn only_tool_and_run_lose_the_cache_program() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let losing: &[&[&str]] = &[
        &["tool", "x"],
        &["run", "."],
        &["generate", "."],
        &["-C", "dir", "tool", "x"],
        &["--C", "dir", "tool", "x"],
        &["-C=dir", "tool", "x"],
        &["--C=dir", "tool", "x"],
    ];
    let keeping: &[&[&str]] = &[&["build"], &["test", "run"], &["env"], &["-C", "tool", "build"], &[]];

    let losing = losing.iter().map(|&args| (args, "<unset>"));
    let keeping = keeping.iter().map(|&args| (args, "prog"));
    for (args, expected) in losing.chain(keeping) {
        let (got, gocacheprog) = fields(&passthrough.invoke(args));
        assert_eq!(got, args, "{args:?}");
        assert_eq!(gocacheprog, expected, "{args:?}");
    }
}

#[test]
fn the_next_go_replaces_this_process() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let work = scratch.0.join("work");
    std::fs::create_dir(&work).unwrap();
    let weird = OsString::from_vec(b"arg-\xff".to_vec());

    let child = Command::new(&passthrough.own)
        .arg(&weird)
        .arg("plain")
        .current_dir(&work)
        .env("PATH", &passthrough.path)
        .env("GOCACHEPROG", "prog")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");

    let stdout = &out.stdout;
    assert!(stdout.windows(weird.len() + 6).any(|window| window == b"arg=<arg-\xff>"));
    assert!(String::from_utf8_lossy(stdout).contains("arg=<plain>"));
    let text = String::from_utf8_lossy(stdout);
    assert!(text.contains(&format!("pid={pid}\n")), "not the same process: {text}");
    let expected_cwd = std::fs::canonicalize(&work).unwrap();
    assert!(text.contains(&format!("cwd={}\n", expected_cwd.display())), "{text}");
    let ignored = text.lines().find_map(|line| line.strip_prefix("SigIgn:")).expect("a SigIgn line").trim();
    let mask = u64::from_str_radix(ignored, 16).unwrap();
    assert_eq!(mask & (1 << (13 - 1)), 0, "SIGPIPE is ignored: {ignored}");
}

#[test]
fn without_another_go_it_exits_127() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let out = Command::new(&passthrough.own)
        .env("PATH", passthrough.own.parent().unwrap())
        .env_remove("GOCACHEPROG")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(127));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no go command on PATH after"), "{stderr}");
}
