# Setup and host integration

The container entrypoint mirrors the invoking user's numeric UID and GID, home
path, login name, and shell. It creates the host home path in the container,
installs shared profile configuration, and runs the requested command as that
user. This keeps absolute project paths, Git ownership, and shell behavior
consistent across the host and sandbox.

The image keeps that build-time identity as its default for an environment-free
direct `docker run`; Compose supplies the same settings explicitly at runtime.

The setup scripts also:

- assemble `PATH` from system tools, the repository launchers, custom binaries,
  language toolchains, and the selected harness;
- copy supported host Git and CLI credential configuration into the sandbox
  user's home when those inputs are mounted;
- install the guarded `git` command while leaving the deliberately explicit real
  binary available for manual bypass; and
- preserve interactive terminals while keeping piped and editor-driven commands
  stream-safe.

Only mount paths and configuration that sandboxed processes may read. Machine
specific configuration belongs in ignored files under `config/`. Copy
[`config/.env.example`](../config/.env.example) to the ignored `config/.env`
only when automatic host detection needs an override.

## Harness state and authentication

The controller creates missing state directories. Defaults and overrides are:

| Harness | Host directory | Override |
| --- | --- | --- |
| Claude Code | `~/.claude` | `CLAUDE_CONFIG_DIR` |
| Codex CLI | `~/.codex` | `CODEX_HOME` |
| pi | `~/.pi/agent` | `PI_CODING_AGENT_DIR` |
| Mistral Vibe | `~/.vibe` | `VIBE_HOME` |
| OpenCode config | `~/.config/opencode` | `OPENCODE_CONFIG_DIR` or `XDG_CONFIG_HOME` |
| OpenCode auth/data | `~/.local/share/opencode` | `XDG_DATA_HOME` |

Authenticate only the harnesses you use on the host: run `claude`, `codex
login`, pi or Vibe's `/login` flow, or provide the relevant provider API key.
OpenCode authenticates with `opencode auth login` or provider keys. Unused
harness directories may remain empty. GitHub/GitLab CLI tokens, Git
identity, Go settings, UID, home, and shell are detected where possible.

Claude's legacy single-file configuration cannot be updated safely through a
Docker Desktop file bind. Quit Claude processes, move `~/.claude.json` to
`~/.claude/.claude.json`, and persist
`CLAUDE_CONFIG_DIR="$HOME/.claude"`. Startup refuses the unsafe legacy layout.
`PI_PACKAGE_DIR` may select a separate pi package directory. Every configured
path must be absolute. OpenCode follows its XDG defaults without modifying the
container-wide XDG environment; only customized XDG variables are forwarded.

## Building the image

The Alpine-based image installs Docker tooling, Git, GitHub and GitLab CLIs,
AWS CLI, Go, Node.js tooling, Python tooling, debuggers, language servers, and
the five supported harnesses. Build arguments include `GO_VERSION`,
`CC_VERSION`, `CODEX_VERSION`, `PI_VERSION`, `VIBE_VERSION`,
`OPENCODE_VERSION`, and extra Alpine, npm, Go, and Python package lists. Pinning
a harness version makes builds reproducible; empty harness-version values select
the upstream current release, except that Vibe selects the newest release
installable on the image (see [Mistral Vibe](vibe.md)).

Extra package lists execute during image build and are trusted inputs. Review
them as dependency changes before enabling them.

## Compose configuration

`docker-compose.yml` defines three cooperating services: the harness, the
request-validating filter proxy, and the method/path-limiting socket proxy. The
harness receives the host UID, login name, home path, shell, Git identity,
provider tokens, Go settings, and harness state paths through environment
variables.

Copy `config/docker-compose.local.example.yml` to
`config/docker-compose.local.yml` and mount
only the project roots needed for work. Keep the same absolute paths inside and
outside the container so editors, Git, Compose, and debuggers agree. Local
overrides may also add resources or GPU access without changing the shared file.
The controller exports `HOST_HOME`, `HOST_USER`, and `HOST_TMPDIR` for Compose
interpolation in that file. On macOS, `HOST_TMPDIR` is the per-user directory
reported by `getconf DARWIN_USER_TEMP_DIR`; elsewhere it uses the host's
`TMPDIR` or `/tmp`. Set `HOST_TMPDIR` to an absolute path to override detection.

The local file's `x-excludes` list masks selected files with `/dev/null` and
directories with empty read-only tmpfs mounts. Use it for secrets nested below a
mounted project root. It expands `HOST_HOME`, `HOST_USER`, and `HOST_TMPDIR`
there as well. It is a visibility guard inside this stack, not a promise
that hostile code cannot reach other exposed interfaces.

The Compose stack mounts harness state read-write, `gpg-keys/` and custom tools
read-only, and the Docker socket only into the socket proxy. `~/AGENTS.md` and
`~/CLAUDE.md` are mounted read-write when they exist, so a session can maintain
them. They are single-file binds: an edit that rewrites the file in place
reaches the host, but a tool that saves by renaming a new file over it fails
inside the sandbox, and a host editor that saves that way leaves running
containers on the old content until the next start or rebuild. Use the memory-limit
setting where desired. Docker Desktop and Docker Engine reach host helpers via
`host.docker.internal` and the configured host-gateway mapping.

## Disk usage

The harness keeps Go's build cache at `GOCACHE` (`~/.cache/go-build`) in the
container's writable layer, where Go alone only drops entries unused for five
days. Every 15 minutes the entrypoint's `disk-housekeeping` loop trims it once
it exceeds `GO_CACHE_CAP_GB` (default 40): first the entries unused for a day,
then, while it is still above, those unused for six hours and then two hours.
Entries used within the last two hours always stay. Go refreshes an entry's
modification time when a build uses it, so the hot set survives; `go clean
-cache` is never run. The same pass prunes dangling images (`docker image prune`
without `--all`), which Compose leaves behind whenever it rebuilds an image under
a fixed tag. It also removes ragnar-cr review runs a day after they were made
(`RAGNAR_CR_RUNS_DIR`, `~/.ragnar-cr/runs`, which ragnar-cr reads as its run
directory): each keeps two full checkouts only as the parent of a later
`--recheck`. Tagged images and the build cache are untouched; cap the build
cache in the Docker daemon's own configuration. The loop logs to the container
log, and a failed pass is retried at the next one.

## SSH agent forwarding

When `SSH_AUTH_SOCK` points at a socket, the controller keeps a `socat` relay on
`127.0.0.1:19922` (override with `SSH_RELAY_PORT` in `config/.env`) that bridges
the host agent, and the container entrypoint exposes it as `/tmp/ssh-agent.sock`.
No private key enters the sandbox; revoke access by stopping the host agent. The
relay runs detached from the terminal that started it and records its PID at
`~/.harness-docker-ssh-relay.pid` unless `SSH_RELAY_PID_FILE` says otherwise.

Every launch, and `harness-docker-ctrl start` while a generation is already
running, restores the relay without touching sessions: a relay that died, or one
whose agent socket no longer exists, is replaced. Launches use the port the
running container was started with, so a changed `SSH_RELAY_PORT` takes effect
on the next `start`. A port served by any other process, including a relay of a
standalone legacy stack, is reused as is and never stopped. The PID file is per
user, so several checkouts on one host share one relay.

## Starting the stack

Put the repository's `bin/` directory on `PATH`, then run
`harness-docker-ctrl start`. The controller checks Docker compatibility,
bootstraps missing local configuration and state directories, derives the bind
allowlist, builds when necessary, and starts the current generation. Use
`harness-docker-ctrl status` to inspect it.
