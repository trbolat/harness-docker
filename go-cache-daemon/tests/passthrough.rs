//! The guarded `go` symlink: the real go runs in its place, without
//! GOCACHEPROG for the commands Go caches only in its own disk cache, and the
//! `go tool` executable and `go run` program get it back.

mod support;

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use support::{BINARY, Scratch};

const CARRIER: &str = "GO_CACHE_DAEMON_RUN_GOCACHEPROG";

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
             printf 'carrier=%s\\n' \"${GO_CACHE_DAEMON_RUN_GOCACHEPROG-<unset>}\"\n\
             printf 'pid=%s\\n' \"$$\"\n\
             printf 'cwd=%s\\n' \"$(pwd -P)\"\n\
             while IFS= read -r line; do case $line in SigIgn:*) printf '%s\\n' \"$line\";; esac; done < \"/proc/$$/status\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_go, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([own_go.parent().unwrap(), fake_go.parent().unwrap()]).unwrap();
        Passthrough { own: own_go, path }
    }

    fn invoke(&self, args: &[&str]) -> Output {
        self.invoke_with(args, Some("prog"), &[])
    }

    fn invoke_with(&self, args: &[&str], gocacheprog: Option<&str>, extra: &[(&str, &str)]) -> Output {
        let mut command = Command::new(&self.own);
        command.args(args).env("PATH", &self.path);
        command.env_remove("GOCACHEPROG").env_remove("GOOS").env_remove("GOARCH").env_remove(CARRIER);
        if let Some(gocacheprog) = gocacheprog {
            command.env("GOCACHEPROG", gocacheprog);
        }
        for &(name, value) in extra {
            command.env(name, value);
        }
        let out = command.output().unwrap();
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

fn carrier(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("carrier="))
        .expect("a carrier line")
        .to_owned()
}

struct RealGo {
    own: PathBuf,
    path: OsString,
    root: PathBuf,
    home: PathBuf,
    gocache: PathBuf,
    goroot: String,
    user_exec: PathBuf,
}

impl RealGo {
    fn new(scratch: &Scratch) -> RealGo {
        let output = Command::new("go").args(["env", "GOROOT"]).output().expect("a real go on PATH");
        assert!(output.status.success(), "go env GOROOT: {output:?}");
        let goroot = String::from_utf8(output.stdout).unwrap().trim().to_owned();
        let real_bin = PathBuf::from(&goroot).join("bin");

        let own_dir = scratch.0.join("guarded");
        std::fs::create_dir_all(&own_dir).unwrap();
        let own = own_dir.join("go");
        symlink(BINARY, &own).unwrap();
        let project = scratch.0.join("project");
        std::fs::create_dir_all(project.join("cmd/probe")).unwrap();
        std::fs::create_dir_all(project.join("cmd/program")).unwrap();
        std::fs::create_dir_all(project.join("gen")).unwrap();

        std::fs::write(
            project.join("go.mod"),
            "module example.com/toolprobe\n\ngo 1.24\n\ntool example.com/toolprobe/cmd/probe\n",
        )
        .unwrap();
        std::fs::write(
            project.join("cmd/probe/main.go"),
            "package main\n\
             \n\
             import (\n\
             \t\"fmt\"\n\
             \t\"os\"\n\
             \t\"os/exec\"\n\
             \t\"path/filepath\"\n\
             \t\"strconv\"\n\
             \t\"strings\"\n\
             \t\"syscall\"\n\
             \t\"time\"\n\
             )\n\
             \n\
             func main() {\n\
             \tfmt.Printf(\"argv0=%s\\n\", os.Args[0])\n\
             \tfmt.Printf(\"gocacheprog=%s\\n\", os.Getenv(\"GOCACHEPROG\"))\n\
             \tout, err := exec.Command(\"go\", \"env\", \"GOCACHEPROG\").Output()\n\
             \tif err != nil {\n\
             \t\tfmt.Printf(\"child-error=%v\\n\", err)\n\
             \t} else {\n\
             \t\tfmt.Printf(\"child-gocacheprog=%s\\n\", strings.TrimSpace(string(out)))\n\
             \t}\n\
             \tfmt.Printf(\"args=%q\\n\", os.Args[1:])\n\
             \tif wd, err := os.Getwd(); err == nil {\n\
             \t\tfmt.Printf(\"cwd=%s\\n\", wd)\n\
             \t}\n\
             \tfmt.Printf(\"goroot=%s\\n\", os.Getenv(\"GOROOT\"))\n\
             \tif parts := filepath.SplitList(os.Getenv(\"PATH\")); len(parts) > 0 {\n\
             \t\tfmt.Printf(\"path0=%s\\n\", parts[0])\n\
             \t}\n\
             \tif len(os.Args) == 3 && os.Args[1] == \"exit\" {\n\
             \t\tcode, err := strconv.Atoi(os.Args[2])\n\
             \t\tif err != nil {\n\
             \t\t\tos.Exit(2)\n\
             \t\t}\n\
             \t\tos.Exit(code)\n\
             \t}\n\
             \tif len(os.Args) == 2 && os.Args[1] == \"signal\" {\n\
             \t\tsyscall.Kill(os.Getpid(), syscall.SIGTERM)\n\
             \t\ttime.Sleep(10 * time.Second)\n\
             \t}\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            project.join("cmd/program/main.go"),
            "package main\n\
             \n\
             import (\n\
             \t\"fmt\"\n\
             \t\"os\"\n\
             \t\"os/exec\"\n\
             \t\"strings\"\n\
             )\n\
             \n\
             func main() {\n\
             \tfmt.Printf(\"gocacheprog=%s\\n\", os.Getenv(\"GOCACHEPROG\"))\n\
             \tout, err := exec.Command(\"go\", \"env\", \"GOCACHEPROG\").Output()\n\
             \tif err != nil {\n\
             \t\tfmt.Printf(\"child-error=%v\\n\", err)\n\
             \t} else {\n\
             \t\tfmt.Printf(\"child-gocacheprog=%s\\n\", strings.TrimSpace(string(out)))\n\
             \t}\n\
             \tfmt.Printf(\"args=%q\\n\", os.Args[1:])\n\
             \tif value, ok := os.LookupEnv(\"GO_CACHE_DAEMON_RUN_GOCACHEPROG\"); ok {\n\
             \t\tfmt.Printf(\"carrier=%s\\n\", value)\n\
             \t} else {\n\
             \t\tfmt.Printf(\"carrier=<unset>\\n\")\n\
             \t}\n\
             }\n",
        )
        .unwrap();

        let emit = project.join("emit.sh");
        std::fs::write(
            &emit,
            "#!/bin/sh\nprintf 'generate-gocacheprog=%s args=%s\\n' \"${GOCACHEPROG-<unset>}\" \"$*\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&emit, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(project.join("gen/gen.go"), format!("package gen\n\n//go:generate {} mark\n", emit.display()))
            .unwrap();

        let user_exec = project.join("user-exec.sh");
        std::fs::write(
            &user_exec,
            "#!/bin/sh\nprintf 'user-exec args=%s\\n' \"$*\"\n\
             if [ -n \"${GOCACHEPROG+x}\" ]; then printf 'user-exec-gocacheprog=%s\\n' \"$GOCACHEPROG\"; else printf 'user-exec-gocacheprog=<unset>\\n'; fi\n",
        )
        .unwrap();
        std::fs::set_permissions(&user_exec, std::fs::Permissions::from_mode(0o755)).unwrap();

        let home = scratch.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let gocache = scratch.0.join("gocache");
        let path =
            std::env::join_paths([own_dir.as_path(), real_bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap();
        RealGo { own, path, root: project, home, gocache, goroot, user_exec }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.own);
        command.args(args).current_dir(&self.root);
        command.env_clear();
        command.env("PATH", &self.path);
        command.env("HOME", &self.home);
        command.env("GOCACHE", &self.gocache);
        command.env("GOENV", "off");
        command.env("GOTOOLCHAIN", "local");
        command.env("GOPROXY", "off");
        command.env("GOSUMDB", "off");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, Some("prog arg"), &[])
    }

    fn run_with(&self, args: &[&str], gocacheprog: Option<&str>, extra: &[(&str, &str)]) -> Output {
        let mut command = self.command(args);
        if let Some(gocacheprog) = gocacheprog {
            command.env("GOCACHEPROG", gocacheprog);
        }
        for &(name, value) in extra {
            command.env(name, value);
        }
        command.output().unwrap()
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn host_go_platform() -> (String, String) {
    let output = Command::new("go").args(["env", "GOOS", "GOARCH"]).output().expect("a real go on PATH");
    assert!(output.status.success(), "go env GOOS GOARCH: {output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let mut lines = text.lines();
    (lines.next().expect("GOOS").trim().to_owned(), lines.next().expect("GOARCH").trim().to_owned())
}

#[test]
fn other_commands_and_unwrapped_tool_and_generate_keep_their_arguments() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let keeping: &[&[&str]] = &[&["build"], &["test", "run"], &["env"], &["-C", "tool", "build"], &[]];
    let losing: &[&[&str]] = &[&["generate", "."], &["-C", "dir", "generate", "."], &["tool"], &["tool", "-n", "x"]];

    for &args in keeping {
        let (got, gocacheprog) = fields(&passthrough.invoke(args));
        assert_eq!(got, args, "{args:?}");
        assert_eq!(gocacheprog, "prog", "{args:?}");
    }
    for &args in losing {
        let (got, gocacheprog) = fields(&passthrough.invoke(args));
        assert_eq!(got, args, "{args:?}");
        assert_eq!(gocacheprog, "<unset>", "{args:?}");
    }
}

#[test]
fn go_run_inserts_its_exec_program_and_carries_the_cache_program() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let own = std::fs::canonicalize(BINARY).unwrap().to_string_lossy().into_owned();

    let out = passthrough.invoke(&["run", "./x", "arg"]);
    let (got, gocacheprog) = fields(&out);
    assert_eq!(got, ["run", "-exec", &own, "./x", "arg"]);
    assert_eq!(gocacheprog, "<unset>");
    assert_eq!(carrier(&out), "prog");

    let out = passthrough.invoke(&["-C", "dir", "run", "./x"]);
    let (got, _) = fields(&out);
    assert_eq!(got, ["-C", "dir", "run", "-exec", &own, "./x"]);

    let out = passthrough.invoke(&["run", "-C", "dir", "./x"]);
    let (got, _) = fields(&out);
    assert_eq!(got, ["run", "-C", "dir", "-exec", &own, "./x"]);

    let out = passthrough.invoke(&["run", "-C=dir", "./x"]);
    let (got, _) = fields(&out);
    assert_eq!(got, ["run", "-C=dir", "-exec", &own, "./x"]);

    let out = passthrough.invoke(&["run", "-exec", "custom-runner", "./x"]);
    let (got, gocacheprog) = fields(&out);
    assert_eq!(got, ["run", "-exec", &own, "-exec", "custom-runner", "./x"]);
    assert_eq!(gocacheprog, "<unset>");
    assert_eq!(carrier(&out), "prog");
}

#[test]
fn go_run_inserts_nothing_when_goflags_sets_exec() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    for goflags in ["-exec=/runner", "--exec=/runner", "-exec='/path with space/runner'"] {
        let out = passthrough.invoke_with(&["run", "./x"], Some("prog"), &[("GOFLAGS", goflags)]);
        let (got, gocacheprog) = fields(&out);
        assert_eq!(got, ["run", "./x"], "{goflags}");
        assert_eq!(gocacheprog, "<unset>", "{goflags}");
        assert_eq!(carrier(&out), "<unset>", "{goflags}");
    }
}

#[test]
fn go_run_adds_no_exec_when_it_cannot_restore_the_cache_program() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let (host_goos, host_goarch) = host_go_platform();
    let cross_goos = if host_goos == "linux" { "plan9" } else { "linux" };
    let cross_goarch = if host_goarch == "amd64" { "arm64" } else { "amd64" };
    for extra in [&[("GOOS", cross_goos)][..], &[("GOARCH", cross_goarch)][..]] {
        let out = passthrough.invoke_with(&["run", "./x"], Some("prog"), extra);
        let (got, gocacheprog) = fields(&out);
        assert_eq!(got, ["run", "./x"], "{extra:?}");
        assert_eq!(gocacheprog, "<unset>", "{extra:?}");
        assert_eq!(carrier(&out), "<unset>", "{extra:?}");
    }
    let out = passthrough.invoke_with(&["run", "./x"], None, &[]);
    let (got, gocacheprog) = fields(&out);
    assert_eq!(got, ["run", "./x"]);
    assert_eq!(gocacheprog, "<unset>");
    assert_eq!(carrier(&out), "<unset>");
}

#[test]
fn go_run_inserts_its_exec_when_goos_or_goarch_match_the_host() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let own = std::fs::canonicalize(BINARY).unwrap().to_string_lossy().into_owned();
    let (host_goos, host_goarch) = host_go_platform();
    for (name, value) in [("GOOS", host_goos.as_str()), ("GOARCH", host_goarch.as_str())] {
        let out = passthrough.invoke_with(&["run", "./x"], Some("prog"), &[(name, value)]);
        let (got, gocacheprog) = fields(&out);
        assert_eq!(got, ["run", "-exec", &own, "./x"], "{name}={value}");
        assert_eq!(gocacheprog, "<unset>", "{name}={value}");
        assert_eq!(carrier(&out), "prog", "{name}={value}");
    }
}

#[test]
fn go_tool_tool_and_its_go_see_the_cache_program() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);

    let built = real.run(&["tool", "-n", "probe"]);
    assert!(built.status.success(), "{built:?}");
    let expected_argv0 = stdout(&built).trim().to_owned();

    let out = real.run(&["tool", "probe", "alpha", "b c"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(text.contains(&format!("argv0={expected_argv0}\n")), "{text}");
    assert!(text.contains("gocacheprog=prog arg\n"), "{text}");
    assert!(text.contains("child-gocacheprog=prog arg\n"), "{text}");
    assert!(text.contains("args=[\"alpha\" \"b c\"]\n"), "{text}");
    let root = std::fs::canonicalize(&real.root).unwrap();
    assert!(text.contains(&format!("cwd={}\n", root.display())), "{text}");
    assert!(text.contains(&format!("goroot={}\n", real.goroot)), "{text}");
    let goroot_bin = PathBuf::from(&real.goroot).join("bin");
    assert!(text.contains(&format!("path0={}\n", goroot_bin.display())), "{text}");
}

#[test]
fn go_tool_keeps_arguments_cwd_status_and_signals() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    let cmd_dir = std::fs::canonicalize(real.root.join("cmd")).unwrap();

    for args in [
        &["-C", "cmd", "tool", "probe", "one", "two words"][..],
        &["tool", "-C", "cmd", "probe", "one", "two words"][..],
    ] {
        let out = real.run(args);
        assert!(out.status.success(), "{out:?}");
        let text = stdout(&out);
        assert!(text.contains("args=[\"one\" \"two words\"]\n"), "{text}");
        assert!(text.contains(&format!("cwd={}\n", cmd_dir.display())), "{text}");
        assert!(text.contains("gocacheprog=prog arg\n"), "{text}");
    }

    let out = real.run(&["tool", "probe", "exit", "42"]);
    assert_eq!(out.status.code(), Some(42), "{out:?}");

    let out = real.run(&["tool", "probe", "signal"]);
    assert_eq!(out.status.signal(), Some(15), "{out:?}");
}

#[test]
fn go_tool_dist_runs_the_real_go_unchanged() {
    let scratch = Scratch::new();
    let passthrough = Passthrough::new(&scratch);
    let out = passthrough.invoke(&["tool", "dist", "list"]);
    let (got, gocacheprog) = fields(&out);
    assert_eq!(got, ["tool", "dist", "list"]);
    assert_eq!(gocacheprog, "<unset>");
}

#[test]
fn a_tool_that_does_not_build_reports_gos_status() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    let out = real.run(&["tool", "no-such-tool"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no such tool"), "{stderr}");
}

#[test]
fn go_run_program_and_its_go_see_the_cache_program() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    let out = real.run(&["run", "./cmd/program", "alpha", "b c"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(text.contains("gocacheprog=prog arg\n"), "{text}");
    assert!(text.contains("child-gocacheprog=prog arg\n"), "{text}");
    assert!(text.contains("args=[\"alpha\" \"b c\"]\n"), "{text}");
    assert!(text.contains("carrier=<unset>\n"), "{text}");
}

#[test]
fn go_run_with_a_chdir_flag_runs_the_program_with_the_cache_program() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    for args in [&["run", "-C", ".", "./cmd/program", "x"][..], &["run", "-C=.", "./cmd/program", "x"][..]] {
        let out = real.run(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        let text = stdout(&out);
        assert!(text.contains("gocacheprog=prog arg\n"), "{args:?}: {text}");
        assert!(text.contains("child-gocacheprog=prog arg\n"), "{args:?}: {text}");
        assert!(text.contains("args=[\"x\"]\n"), "{args:?}: {text}");
    }
}

#[test]
fn a_later_exec_wins_for_go_run() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    let out = real.run(&["run", "-exec", real.user_exec.to_str().unwrap(), "./cmd/program", "x"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(text.lines().any(|line| line.starts_with("user-exec args=") && line.ends_with(" x")), "{text}");
    assert!(text.contains("user-exec-gocacheprog=<unset>\n"), "{text}");
    assert!(!text.contains("gocacheprog=prog arg\n"), "{text}");
}

#[test]
fn go_run_with_the_host_goos_or_goarch_keeps_the_cache_program() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    let (host_goos, host_goarch) = host_go_platform();
    for (name, value) in [("GOOS", host_goos.as_str()), ("GOARCH", host_goarch.as_str())] {
        let out = real.run_with(&["run", "./cmd/program", "x"], Some("prog arg"), &[(name, value)]);
        assert!(out.status.success(), "{name}={value}: {out:?}");
        let text = stdout(&out);
        assert!(text.contains("gocacheprog=prog arg\n"), "{name}={value}: {text}");
        assert!(text.contains("child-gocacheprog=prog arg\n"), "{name}={value}: {text}");
        assert!(text.lines().any(|line| line == "args=[\"x\"]"), "{name}={value}: {text}");
        assert!(text.contains("carrier=<unset>\n"), "{name}={value}: {text}");
    }
}

#[test]
fn go_run_keeps_a_runner_set_in_goflags() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    for goflags in [format!("-exec={}", real.user_exec.display()), format!("--exec={}", real.user_exec.display())] {
        let out = real.run_with(&["run", "./cmd/program", "x"], Some("prog arg"), &[("GOFLAGS", &goflags)]);
        assert!(out.status.success(), "{goflags}: {out:?}");
        let text = stdout(&out);
        assert!(
            text.lines().any(|line| line.starts_with("user-exec args=") && line.ends_with(" x")),
            "{goflags}: {text}"
        );
        assert!(text.contains("user-exec-gocacheprog=<unset>\n"), "{goflags}: {text}");
        assert!(!text.contains("gocacheprog=prog arg\n"), "{goflags}: {text}");
    }
}

#[test]
fn go_generate_still_runs_without_the_cache_program() {
    let scratch = Scratch::new();
    let real = RealGo::new(&scratch);
    let out = real.run(&["generate", "./gen"]);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout(&out).contains("generate-gocacheprog=<unset> args=mark\n"), "{:?}", stdout(&out));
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
