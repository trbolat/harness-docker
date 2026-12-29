# Session lifecycle

Run a harness launcher from a working directory that is mounted at the same
absolute path inside the Compose service. The shared launch code resolves the
current generation once, validates the working directory against the container's
bind mounts, and pins one immutable container ID for the session.

Interactive callers receive a TTY. Piped commands and editor wrappers keep
stdin/stdout stream-safe. Arguments after the launcher are forwarded to the
harness, and session PID bookkeeping is removed on normal exit or signals.
The session wrapper sets umask 022, so files a session creates are not group-
or world-writable; `docker exec` itself would start the session with 000.
`harness-docker-ctrl shell` does not go through the wrapper and keeps Docker's
000.

Each launcher prepends a built-in permission flag (see the harness guides).
Set `<HARNESS>_LAUNCH_FLAGS`, for example `CLAUDE_LAUNCH_FLAGS`, in the host
environment or `config/.env` to replace those flags; an empty value clears
them. The override is read at launch, so it affects new sessions only and never
a running one. Override values are split on whitespace, so an individual flag
value cannot contain whitespace.

When `SSH_AUTH_SOCK` names a live agent socket, every launch also restores the
host-side relay that forwards it into the sandbox (see [Setup](setup.md)), so a
relay that died or lost its agent socket returns without a restart of the stack.

The launch also forwards the host terminal's identity when it is set:
`TERM_PROGRAM`, `TERM_PROGRAM_VERSION`, `LC_TERMINAL`, and `LC_TERMINAL_VERSION`.
`docker exec` would otherwise start from the container's environment, and the
harness would fall back to plain text for links and the clipboard.

A program that starts one harness process per turn, instead of an interactive
session, can hand the harness per-session settings that must not show up in a
process list. List their names in `HARNESS_DOCKER_FORWARD_ENV` (separated by
whitespace or commas) in the launcher's environment or `config/.env`. Each
listed name that is set is passed with `docker exec -e NAME`, which reads the
value from the launcher's own environment, so a value never appears in an
argument list; a listed name that is unset, and an empty entry, is skipped. The
launcher refuses, before it starts Docker, a name that is not a plain variable
name, a list of more than 64 names, the session variable, `HARNESS_DOCKER_*`,
`DOCKER_*`, `SSH_*`, `LD_*`, `DYLD_*`, `CLAUDE_CONFIG_DIR` and `CODEX_HOME`
(those harnesses promise a shared home, and a forwarded value would point them
at a directory other than the mounted one), `PATH`, `HOME`, `USER`, `LOGNAME`,
`SHELL`, `IFS`, `ENV`, `BASH_ENV`, `TERM`, and the terminal identity variables
above. See [Security](security.md) for who can read what is forwarded.

A caller that must run its own program ahead of one the image provides (a
guarded `git` shim written into the checkout, for instance) sets
`HARNESS_DOCKER_PATH_PREPEND=<directory>` in the launcher's own environment. It
is not a forwarded variable, and `PATH` stays refused in
`HARNESS_DOCKER_FORWARD_ENV`. Unset or empty, nothing changes. A set value must
be an absolute path to an existing directory that, with `..` and symlinks
resolved, is the session's working directory (for a command run, the directory
of `HARNESS_DOCKER_CWD`) or below it; otherwise the launcher names the value
and the rule, and starts nothing. Only the caller's environment counts: a
`config/.env` line is ignored, also through `harness-docker-ctrl exec`. The value
may not contain `:`, and a container built before this variable still
starts the session: the launcher warns on stderr and wraps the session's start
in a small `sh -c` that puts the directory first on `PATH`, so the session's own
processes get it, but the old image's login shells do not put it back until
`bin/harness-docker-ctrl rebuild`, so coverage is partial until then. The launcher lists
`path_prepend` with `HARNESS_DOCKER_PRINT_FEATURES=1`. The launcher passes the resolved path to the
session wrapper, which puts it first on `PATH` as its last step before it starts
the harness or the command. The variable stays exported, and the image's
`/etc/profile.d` PATH script puts it first again (once) in the login shells
that a harness starts, in case a login profile rebuilds `PATH`; fish and zsh
inherit `PATH` or read that profile, so they need nothing more.
The path is the one the launcher was given, rebased from the resolved
directory, so it matches the mirrored working directory the container uses. It applies to every launch mode (interactive, command
run, resume and continue). The rest of `PATH` is untouched, so a shim can find
the image's own program, such as the guarded `git` wrapper, by searching on.

A launcher that receives TERM, INT, or HUP ends its session before it exits.
`docker exec` forwards no signal, so the launcher sends the session's wrapper in
the container a HUP, waits up to 5 seconds for it to exit, kills the wrapper's
process group if it is still there and checks that it is gone, and then exits
with 128 plus the signal number (143 after TERM). It exits that way only when
the stop is confirmed: the session stopped, was killed and is gone, or was
cancelled before it started. If the stop cannot be confirmed (`docker exec`
fails on every one of three attempts, or the wrapper is still alive after the
KILL), it exits 125 and leaves its watchdog in place, which ends the session
later. A supervisor that sends TERM and waits for the launcher to exit therefore
knows the harness is gone and can reuse its session, and treats 125 as "may
still be running". Both normal and signalled session ends reap retired
generations (`docker compose down`) in a detached process after session cleanup,
so teardown cannot hold the launcher open. TERM to exit takes about as long as
the session needs to stop, well under 8 seconds even for a harness that ignores
TERM. A session that is still starting is cancelled instead and exits before
it starts the harness. The wrapper gives the session's processes up to 2
seconds to exit on TERM before it kills those that remain. The session's
processes are those of the process group the wrapper leads. A TTY `docker exec`
gives the wrapper a session of its own; a non-TTY one starts it in a group it
shares with every other non-TTY exec in the container, so the wrapper first
re-executes itself under `setsid` with the same PID. Stopping one session, by
the launcher, its watchdog or the reaper, therefore never ends another
session's processes. A process the harness moves into a group or session of its
own (a daemon, a terminal multiplexer) is not reached. A launcher that is
killed outright, or whose host goes away, is cleaned up by its watchdog instead,
within one 15-second heartbeat.

With `HARNESS_DOCKER_RUN_COMMAND` set, the launcher starts no harness. It runs
`sh -c "$HARNESS_DOCKER_RUN_COMMAND"` through the same in-container session
wrapper, so the command has the same user, mounts, pidfile, cancel marker,
watchdog, and heartbeat as a harness session, and a signal ends it as described
above. The command reaches the container by name only (`docker exec -e
HARNESS_DOCKER_RUN_COMMAND`), never in an argument list. There is no TTY and
stdin is `/dev/null`; stdout and stderr stream through unbuffered. The launcher
exits with the command's own status, or 128 plus the signal number when a signal
killed it. An empty command is refused. A container still running an image from
before command runs has a session wrapper that would start the harness instead,
so the launcher checks the wrapper first and, if it lacks support, starts
nothing, exits 126, and asks for `bin/harness-docker-ctrl rebuild`.

- `HARNESS_DOCKER_CWD` is the command's working directory, relative to the
  current directory (the checkout). Empty means the current directory. The
  launcher refuses, before it starts Docker, one that is absolute, has a `..`
  component, or is not an existing directory.
- `HARNESS_DOCKER_EXIT_MARKER`, when set, must be an absolute path inside the
  current directory, or the launcher refuses it. The launcher never writes or
  removes it; the command does.
- `HARNESS_DOCKER_FORWARD_ENV` works as for a harness session (same name
  checks, refusals, and 64-name limit), but only the launcher's own environment
  counts: neither the list nor the value of a variable it names is taken from
  `config/.env`, also when the launcher is started through
  `harness-docker-ctrl exec`. A name the launcher itself sets before it reads
  the list (`SCRIPT_DIR`, `HARNESS`, `HARNESS_DOCKER_ROOT`, and the like)
  carries the launcher's value, as it does in a harness session. `<HARNESS>_LAUNCH_FLAGS` and the terminal identity variables
  are ignored, even when `config/.env` sets them. The mode is chosen from the
  launcher's own environment, so `config/.env` cannot switch it on.

With `HARNESS_DOCKER_REPORT_EXEC_ID=1`, a launch (harness or command) prints
`HARNESS_DOCKER_EXEC_ID=<container id>:<session id>` on stderr before `docker
exec` starts. Without it nothing is printed. A supervisor can hand that token
back to ask whether a tool is running under the harness of that session:

```bash
HARNESS_DOCKER_PROBE=<token> HARNESS_DOCKER_SINCE=<unix seconds> claude-docker
```

The probe prints `starting` while the session's `docker exec` is still
starting it (no pidfile yet, no cancel marker, and the launcher's `docker exec`
is still running on the host); a supervisor treats it like `busy`. A launcher
in another process namespace, as inside the sandbox, cannot be seen that way,
so a fresh session heartbeat keeps the answer `starting` too. When the
container answers that the session has no pidfile and no cancel marker, or
only a cancel marker, and neither a local `docker exec` nor a fresh heartbeat
explains it, the probe prints `ended` and exits 0: the session ended without
ever being busy, or was cancelled before it started. Before it answers `ended`
for a session with no cancel marker, the probe writes that marker in the
container and looks for the pidfile once more (a second `docker exec`, as the
session user), so a wrapper that is merely late cancels itself when it starts
instead of running unseen; a pidfile that has appeared by then is probed as
usual. The marker is left in place after `ended`, and an `ended` answer never
comes from a failed `docker exec`. Otherwise it
prints `busy` when the harness (the wrapper's child) has a live,
non-zombie descendant, other than itself, that started at or after
`HARNESS_DOCKER_SINCE` minus 2 seconds, and `idle` otherwise, and exits 0. It
runs one `docker exec` into the container named by the token, which need not be
the current generation's, and reads `/proc` there read-only (only the `ended`
answer above writes the marker): no relay heal, no
watchdog, no heartbeat, no `docker info`, no lock. A malformed (including
empty) token, a container that is not running, a failed `docker exec`, and any
other answer from the container print a message on stderr, nothing on stdout,
and exit 1. The `ended` answer is new for consumers that already use the probe
for `turn_activity`: a token whose session is over now exits 0 with `ended`
instead of exiting 1, so they should handle it. A missing or non-numeric
`HARNESS_DOCKER_SINCE` exits 2; leading zeros are read as decimal.

With `HARNESS_DOCKER_SESSION_END_FD=<n>`, a launch (harness or command)
reports when the end of its session is verified. `<n>` must be an integer of 3
or more that is open for writing (not read-only) in the launcher; anything else is refused
before Docker is involved. When the end is verified, the launcher writes
exactly one line to that fd, at most once per launch:

```
HARNESS_DOCKER_SESSION_END=<container id>:<session id> <how>
```

The token is the same one the `HARNESS_DOCKER_EXEC_ID` line prints. `<how>` is
`exited` when the session ended by itself: after the harness or command exits
and before its cleanup, the launcher runs one `docker exec` that prints `gone`
when the session's pidfile is absent, and only such an answer is reported. It
is `stopped`, `killed`, or `cancelled` when a signal ended the session and the
stop was confirmed (the wrapper exited on its HUP, was killed once the grace
elapsed, or was cancelled before it started); the line is written before the
launcher waits for its client and cleans up. The line is written with a single
write, and the launcher's exit code is unaffected: a session that ends with a
nonzero status is still reported as `exited`, and the launcher still returns
that status. Everything else writes no line: a `docker exec` that fails or
answers something else, a pidfile that is still there, an unconfirmed stop
(the launcher exits 125), and a launch without the variable. A missing line
means the end is unknown, never that the session has ended; a supervisor
should keep treating the session as possibly running until a line arrives.

Before it looks for the pidfile, the natural-exit verification writes the
session's cancel marker, the way a stop does, and removes it again when the
pidfile is still there. A session whose docker client exited before the
wrapper wrote its pidfile is therefore cancelled when it starts late, and the
`exited` line stays true. The marker may remain for a session that has ended;
it is harmless, and the marker is what cancels a late start, so nothing
deletes it early. A write to a consumer that has closed its end is ignored: it
never changes the launcher's exit code or skips its cleanup. The launcher uses the fd as given, except fd 5, which it
keeps for a copy of its input and so moves to a free fd between 6 and 9. An fd
that is the same file, terminal or pipe as standard output or error is refused
(exit 2), because the harness shares both. Only a positive match refuses: on
Linux the comparison is exact, and where it cannot be made (macOS pipes) it
falls back to the identity `lsof` prints and otherwise accepts the fd. The
report fd and the stop grace are read from the caller's environment only;
`config/.env` lines for them are ignored.

The line goes only to that fd, never to stderr: the harness inside the
container shares the launcher's stderr and knows its own token, so a line
there could release a live session. The launcher closes the fd in every child
it starts: the `docker exec` that runs the session, the detached watchdog, and
every cleanup, reaper and stop exec. Once the launcher exits, the consumer's
pipe gets EOF, and nothing in the container can write to it or keep it open.
A consumer can therefore read the fd until EOF: every line is a verified end,
and EOF without a line means the launch is over and the end is unknown. See
[Security](security.md) for the residual risk of a launcher that runs inside
the sandbox.

`HARNESS_DOCKER_STOP_GRACE` is how long, in seconds, a signalled launcher lets
the session's wrapper exit on its HUP before it kills the wrapper's process
group. It is an integer from 1 to 60 and defaults to 5; any other value is
refused before Docker is involved. The check that the KILL worked still waits
up to 2 seconds, so a signalled launcher that confirms the stop exits after
about the grace plus 2 seconds at worst, plus the time its cleanup needs.

Such a program can tell what its launcher does: with
`HARNESS_DOCKER_PRINT_FEATURES=1` the launcher prints its features one per line
(`forward_env` for the forwarding above, `stop_on_signal` for the signal
handling, `run_command` for the command mode, `run_command_forward_env` for a command mode that honours `HARNESS_DOCKER_FORWARD_ENV`, `turn_activity` for the exec
ID and probe above, and `session_end_report` for the session end line above, `path_prepend` for `HARNESS_DOCKER_PATH_PREPEND`; `claude-docker` also prints `claude_home_shared`, which says the
container works in the host's Claude configuration directory, mounted at the
same path, so a session made on either side can be continued on the other;
`codex-docker` prints `codex_home_shared`, which says the container uses the
same `CODEX_HOME` path as the host) and exits without starting anything. For
`codex-docker` the probe then reads the running container's configuration,
read-only, and prints one more line, `codex_home=<path>`, with the container's
`CODEX_HOME`. A caller should check `auth.json` at that path. The line is absent
when the container is not running, cannot be inspected, or has no absolute
`CODEX_HOME`; the caller must then treat the shared home as unknown. This probe
waits for the Docker daemon to answer, so a caller should apply its own
deadline. A launcher that predates the probe runs the harness instead and prints
no feature, so give the probe an argument that is harmless there, such as
`--version`.

The launchers are `claude-docker`, `codex-docker`, `pi-docker`,
`vibe-docker`, `opencode-docker`, and `agy-docker`. Matching `*-docker-vscode-wrapper` commands provide an executable
path for editor integrations.

## Controller

`harness-docker-ctrl` owns the shared Compose lifecycle:

- `start [--no-cache]` validates and bootstraps configuration, then starts the
  current generation or creates one when necessary;
- `stop` stops every generation, while `restart` deliberately stops all of them
  before starting fresh;
- `status` reports generation state and live session counts;
- `shell` opens the configured container shell at the mirrored working path;
- `exec <claude|codex|pi|vibe|opencode|agy> [args...]` invokes a supported launcher;
- `rebuild [--no-cache|--refresh]` reinstalls only the harnesses with a new
  upstream release, upgrades Wolfi packages at most daily (`--refresh` forces
  it) on cached layers,
  starts, health-checks, and switches to a replacement;
- `build-image [--no-cache]` builds without starting a generation; and
- `gc` removes non-current generations when they have no fresh host-side session heartbeats.

The controller can start and stop the optional host beeper and invokes a
configured notifier hook for lifecycle events. Notification setup is documented
with the user-facing examples when they are added.

When `config/mcpbridge.jsonc` contains an enabled server, `start` and `rebuild`
also start the optional host MCP gateway. An absent or empty configuration
stops a previously running gateway, and `stop` always stops it. Use
`mcpbridge-start` and `mcpbridge-stop` to apply configuration changes without a
container rebuild. See [Host MCP gateway](mcpbridge.md).

All builds reuse cached layers; harnesses reinstall only when their latest
upstream version changes, and the Wolfi upgrade refreshes when the saved
refresh token is missing, invalid, or a day old. Use `--no-cache` with
any of those commands to rebuild every image layer. See
[Generations and rebuilds](generations.md).

Every successful image build also updates `harness-docker:latest` for direct
external `docker run` calls; managed generations remain pinned to versioned
image tags. When `start` creates a fresh generation, it finishes by listing the
six harness versions recorded in that image. `rebuild` instead compares them
with the outgoing image as described in [Generations and rebuilds](generations.md).

See [Generations and rebuilds](generations.md) for the current-pointer, session
pinning, retirement, and garbage-collection guarantees.

See [Updates](updates.md) for the default-branch eligibility and fast-forward
workflow.
