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
only when automatic host detection needs an override. Only upper-case
variable names (`A-Z`, digits, `_`) and the proxy variables `http_proxy`,
`https_proxy`, `no_proxy`, `all_proxy` and `ftp_proxy` are read from it. Any
other lower-case key is skipped silently.

## State and mounts

Only bind-mounted paths persist across a rebuild. A rebuild creates a new
generation container, so any path inside the container that is not bind-mounted
is lost, including home-directory locations outside the mounted state
directories and `/tmp`. Anything that must survive goes in a mounted path. See
[Generations and rebuilds](generations.md).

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
| Antigravity CLI | `~/.gemini` | none; the path is fixed (see [Antigravity CLI](agy.md)) |

These directories are bind-mounted, so their contents survive a rebuild;
home-directory paths that are not bind-mounted are lost (see
[State and mounts](#state-and-mounts)).

Authenticate only the harnesses you use on the host: run `claude`, `codex
login`, pi or Vibe's `/login` flow, or provide the relevant provider API key.
OpenCode authenticates with `opencode auth login` or provider keys. Antigravity
CLI authenticates with `agy login --no-browser` or `GEMINI_API_KEY` together
with the `modelProvider` setting (see [Antigravity CLI](agy.md)). Unused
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

The Wolfi-based image installs Docker tooling, Git, GitHub and GitLab CLIs,
AWS CLI, Node.js 24 LTS tooling, Python tooling (with the Pillow, zstandard,
and pypdf modules), debuggers, language servers,
`rsync`, `column`, GNU `coreutils` (providing `join` and a multi-argument
`readlink`), `mount` from util-linux, time zone data, `kcat` (Kafka client),
`protoc` with the
protobuf well-known type definitions, the optional `mise` tool (see
[mise](#mise)), the optional
Go and Rust toolchains (see
[Language toolchains](#language-toolchains)), the optional browser/E2E toolchain
(see [Browser / E2E toolchain](#browser--e2e-toolchain)), the optional security
audit toolchain (see [Security audit toolchain](#security-audit-toolchain)), the
optional observability toolchain (see
[Observability toolchain](#observability-toolchain)), the optional Slack CLI
tool (see [Slack CLI tool](#slack-cli-tool)), and the six supported
harnesses. Build arguments include `GO_VERSION`, `RUST_VERSION`, `CC_VERSION`, `CODEX_VERSION`, `PI_VERSION`, `VIBE_VERSION`,
`OPENCODE_VERSION`, `AGY_VERSION`, `SLACKCLI_VERSION`, `MISE_VERSION`, and extra Wolfi, npm, Go, Cargo, and Python package lists. Pinning
a harness version makes builds reproducible; empty harness-version values select
the upstream current release, except that Vibe selects the newest release
installable on the image (see [Mistral Vibe](vibe.md)). The Antigravity CLI
follows its release manifest: `AGY_VERSION` only asserts the resolved version
and fails the build on a mismatch, so it cannot select an older release; the
stage falls back to a pinned release only when the manifest cannot be read (see
[Antigravity CLI](agy.md)).

`EXTRA_PACKAGES` takes Wolfi package names, which differ from Alpine's for
several common tools (see [Migration](migration.md#package-names)). The image's
Python is 3.14. A project that pins another minor version adds
`python-3.X-base` (for example `python-3.13-base`) to `EXTRA_PACKAGES`, which
installs `/usr/bin/python3.X` beside it while `python3` stays 3.14, and `uv`
finds it on `PATH` instead of downloading one. The `python-3.X` meta package
does not install beside `python-3.14` because both claim `python3`.

Extra package lists execute during image build and are trusted inputs. Review
them as dependency changes before enabling them.

On Wolfi, npm 12 blocks dependency lifecycle scripts by default. The OpenCode
install therefore passes `--allow-scripts=opencode-ai`; `EXTRA_NPM_PACKAGES`
installs without that allowlist, so a global package that needs a postinstall
script to work needs its name allowed in the image build too. A future
`EXTRA_NPM_ALLOWED_SCRIPTS` build argument could expose that without editing
the Dockerfile; it is not implemented yet. Packages that work without
postinstall scripts, including `puppeteer-core` and `playwright-core`, install
unchanged. Global npm packages resolve from any directory through `NODE_PATH`,
which points at `/usr/local/lib/node_modules` where Wolfi's npm installs them.

### Language toolchains

Go and Rust are optional. Each is switched in `config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `GO_TOOLCHAIN` | `yes`, `auto`, `no` | `auto` |
| `RUST_TOOLCHAIN` | `yes`, `auto`, `no` | `auto` |
| `JAVA_TOOLCHAIN` | `yes`, `auto`, `no` | `auto` |

Any other value stops the controller with an error. The controller resolves each
toolchain on the host before the build:

- `yes` installs the host's version (`go version` or `rustc --version`), or the
  latest stable release when the host has none. The latest Go comes from
  `https://go.dev/VERSION?m=text` and the latest Rust from the stable channel
  manifest `https://static.rust-lang.org/dist/channel-rust-stable.toml`. When the
  Go lookup fails, `go1.26.0` is used; when the Rust lookup fails and the host has
  no `rustc`, the build stops and asks for `RUST_VERSION`.
- `auto` installs the host's version, and nothing when the host has no such tool.
  **A host without Go no longer gets Go in the image by default.**
- `no` never installs it.

Java resolves like the language toolchains but carries no network lookup: the
resolved version is a major, because that is what names Wolfi's
`openjdk-<major>` package. `yes` installs the host's Java major (from
`java -version`), or `25`, the current LTS, when the host has none; `auto`
installs the host's major and nothing when the host has no `java`; `no` never
installs it. `JAVA_VERSION` pins a major when the toolchain is on; a value that
is not a plain major number stops the build, and under `no` it is ignored, with
a note. Under `auto`, a host major that Wolfi does not package falls back to
`25` with a warning, because the build would otherwise fail installing
`openjdk-<major>`; the packaged majors are hardcoded in `bin/lib/toolchains.sh`
(today 7, 8 and 10–27, without 9 and 14) and grow with Wolfi, so a host on a
newer unpackaged major also falls back until the list is updated. An explicit
pin is never redirected and still fails the build. A host Java 8
(`1.8.0_402`) resolves to major `8`. The image installs
`openjdk-<major>` and its `openjdk-<major>-default-jdk` meta package, so `java`,
`javac` and `jar` all resolve and `JAVA_HOME` points at the JDK home, about
260 MB when on. Maven and Gradle are not installed; add them through
`EXTRA_PACKAGES` (`maven` or `gradle-9`).

A host Go release candidate or beta (`go1.25rc1`) is used as printed. A host
`rustc` that is a nightly or beta (`1.87.0-nightly`) names a stable release that
may not exist yet, so under `yes` and `auto` it is ignored in favour of the latest
stable. Only the build commands (`start`, `rebuild`, `build-image`) look up the
latest release or stop on an invalid value or an `EXTRA_*` list for a toolchain
that is off; `status`, `stop`, `gc`, and `exec` never use the network or fail on
these, and `status` shows `version=unresolved` for a `yes` that needs a lookup.

`GO_VERSION` (for example `go1.26.0`) and `RUST_VERSION` (for example `1.85.0`)
pin the version when the toolchain is on; a pin also turns an `auto` toolchain
on, and is ignored, with a note, when the mode is `no`. The resolved version is
the build argument, and an empty one means off. `harness-docker-ctrl status` and
the build output list each toolchain's configured mode and version
(`Toolchains (configured):`), which is what the next build will install, not what
a running generation already has. `JAVA_VERSION` pins the Java major the same
way.

`GOTOOLCHAIN=auto`, the Go distribution's default, only switches up to a
module's `go` or `toolchain` line, never down. A pinned `GO_VERSION` older than
the projects (for example the oldest release the modules declare) therefore
makes every module run at exactly its declared release, as CI usually does,
and keeps linters a module pins in its `tool` block working. Switched
toolchains are cached in the mounted module cache.

Each toolchain builds in its own Dockerfile stage keyed on its version, so
switching one on or off, or changing its version, rebuilds only that stage and
the final copy. Go installs with `scripts/go-install.sh` plus `gopls`, and
`golangci-lint` from Wolfi's package: Wolfi builds it with the newest Go, so
it can analyse modules of every older Go release, while a linter built with an
older Go fails on newer standard-library export data. Rust
installs with `scripts/rust-install.sh` through `rustup-init`, the glibc build
for the architecture from `static.rust-lang.org`, checked against its published
SHA-256. The toolchain lands in `/usr/local/rustup` and `/usr/local/cargo` on a
minimal profile with `rustfmt`, `clippy`, and `rust-analyzer`. The image's
rustup home stays read-only for sessions. Instead, with Rust on the controller
mounts a writable rustup store from the host at
`${RUSTUP_SANDBOX_DIR:-$HOST_HOME/.rustup-harness-docker}` and the container
points `RUSTUP_HOME` at the store's per-generation subdirectory,
`gen-<image toolchain name>` (the resolved version plus the target triple), and
seeds it at every start: the image's `settings.toml` is copied in with the
image's toolchain as the default under its `image-<toolchain name>` name, and
`toolchains/image-<name>` links to the image's copy. The `image-` name is one
no real toolchain can have, so an image link left behind by an earlier
generation can never shadow a project's pin to a real toolchain of the same
name. The tradeoff is that a pin naming the image's own toolchain is no longer
served by that link either: rustup downloads a real copy of it into the shared
store, a one-time download that fails while offline (the image's copy stays
the default the seed points at). A default set with `rustup default` is the
user's choice and survives
the seed as long as the toolchain it names resolves; only a missing or
unresolvable default is re-pointed at the image's toolchain. The generation
key means a rebuild that changes the Rust version seeds a fresh directory and
can never re-point the default or remove a toolchain link that a session
still running on the previous generation uses: each generation's container
environment names its own directory, fixed when the container was created.
The `toolchains` directory of every generation is a symlink to the store's
shared `toolchains/`, where the image links and the toolchains a user
installs are kept across generations and never pruned by the seed — a link
that no longer resolves after an image upgrade may still be in use by
another generation, so removing stale links is manual cleanup:
`rm "$RUSTUP_HOME/../toolchains/<name>"` (or
`rm ~/.rustup-harness-docker/toolchains/<name>`). `rustup default` inside the
sandbox therefore applies to the current generation only; a project whose
`rust-toolchain.toml` pins a channel or version other than the installed one
can install its pin (`rustup toolchain install`, or rustup resolving the file
itself), and an installed toolchain persists across rebuilds.
`RUSTUP_SANDBOX_DIR` in `config/.env` moves the host directory. The
generation name follows the platform the image is built for (it defaults to
the host machine); the seed refuses a directory that names another image
generation and the container then falls back to the read-only image home.
`CARGO_HOME` is unaffected and stays the host's `~/.cargo`, so a
user-installed toolchain shares the host's registry and git caches. The
installed toolchains live on the host (roughly 0.6–1.5 GB each) and are
removed by deleting their directories under the store's shared `toolchains/`.
When the directory cannot be created the mount is skipped and the sandbox
keeps the read-only image home, as before: set `RUST_VERSION` to that pin and
rebuild. When the seed instead fails on an existing mount (a home the session
user cannot write, for example), the container falls back to the read-only
image home at start and marks it, so `harness-docker-ctrl shell` sessions and
login shells also get the read-only home instead of the unusable one; a plain
`docker exec` that enters the container directly does not. `EXTRA_GO_PACKAGES` and
`EXTRA_CARGO_PACKAGES` (`cargo install --locked`) add packages and are errors
while their toolchain is off. A Rust image also carries `cargo-audit`,
`cmake`, `perl`, and `sccache` from Wolfi's prebuilt packages (none depends on
Wolfi's own `rust` or `cargo`, so none shadows the rustup toolchain), and
`cargo-deny` from a pinned upstream release stage with per-architecture SHA-256
checks because Wolfi has no package for it; `cargo-deny` needs `git`, which the
base image already has. They are installed only when Rust is on. The image also
carries `shellcheck` from its own pinned upstream release stage, always on.

When a toolchain is off the image carries stub commands instead: `go`, `gofmt`,
`gopls`, and `golangci-lint`, or `cargo`, `rustc`, `rustup`, `rustfmt`, `cargo-clippy`,
`clippy-driver`, and `rust-analyzer`, or `java`, `javac`, and `jar`. Each prints
`<go|rust|java> toolchain is not installed in harness-docker; set <GO|RUST|JAVA>_TOOLCHAIN=yes in config/.env and run harness-docker-ctrl rebuild`
to stderr and exits 1. The real binaries replace them when the toolchain is on.
A stub is skipped for a command the image already has, so a toolchain installed
through `EXTRA_PACKAGES` (a Wolfi `cargo`, for example) is left alone when its
switch is off. The switch is the recommended way to get Go or Rust.

Caches follow the toolchain through a Compose override the controller adds.
When a toolchain resolves to a version, the controller creates missing host
cache directories and mounts them: `${GOPATH}/pkg` at `~/go/pkg` for Go, and
`registry` and `git` under `${CARGO_HOME:-~/.cargo}` at the same paths for Rust.
With Rust on it also creates and mounts
`${RUSTUP_SANDBOX_DIR:-$HOME/.rustup-harness-docker}` at the same path as
the writable rustup store described above (the container points `RUSTUP_HOME`
at its `gen-<image toolchain name>` subdirectory), and
`${SCCACHE_DIR:-~/.cache/sccache}` at the same path, so `sccache` shares one
compile cache across all sandbox containers and generations. Host builds on
macOS do not share it: the host rustc targets darwin while the container
targets linux. On Linux, the container now uses a `*-linux-gnu` toolchain like
the host, so matching rustc versions and flags can share entries; different
versions or flags still produce distinct keys. A host sccache on Linux defaults
to the same `~/.cache/sccache` directory and therefore shares this directory and
its size cap. The controller sets
`RUSTC_WRAPPER=sccache`, `SCCACHE_DIR`, `SCCACHE_CACHE_SIZE`
(`$SCCACHE_CACHE_SIZE:-20G` caps the cache, after which sccache evicts the
oldest entries), and `CARGO_INCREMENTAL=0`, because sccache cannot cache
incremental compilation artifacts: with incremental builds on, the recompiles
they trigger bypass the shared cache and are as slow as without it, so the
setting trades slower edits inside one crate for a cache that serves every
build — one that saves each worktree or worker from recompiling the same
dependencies into its own `target/`. The bind-mounted checkout can also share a
project's `target/` with the host. The paths match because host paths are
mirrored, but host and container builds can still differ: on Linux the two
rustc builds need not be identical and the host glibc can differ from the
image's, while on macOS the host targets Darwin and the container targets
Linux, so without `--target` both write to the same `target/debug/<name>`.
Sharing one `target/` across them can mix incompatible artifacts and trigger
rebuilds; when cargo runs with `SCCACHE=no`, `CARGO_INCREMENTAL=0` is not set,
so the incremental cache is shared too and alternating builds can invalidate
it. To keep container build artifacts separate, add a fixed `environment:`
entry to `config/docker-compose.local.yml`:

```yaml
services:
  harness:
    environment:
      CARGO_TARGET_DIR: /tmp/cargo-target
```

That reaches every harness session, including sessions started through
`docker exec`, unlike an export in one shell. It is one fixed value for the
shared container, so it cannot give each project its own subdirectory. A
single shared `CARGO_TARGET_DIR` has tradeoffs: concurrent builds in the
container lock it, worktrees overwrite each other's outputs, and scripts or
hooks that expect `./target/...` break. For a per-project directory, set
`CARGO_TARGET_DIR` per session or per project instead — for example, `export`
it in that project's shell or configure `[build] target-dir` in the project's
`.cargo/config.toml` — and keep in mind that `/tmp/...` inside the container
is lost when a rebuild replaces the generation. The wrapper is set whenever
Rust is on and `SCCACHE` is not `no`; the injected `RUSTC_WRAPPER` overrides
a project's `[build] rustc-wrapper` in `.cargo/config.toml`, and `SCCACHE=no`
is the way to keep that project setting effective.
`SCCACHE=yes|no` (default `yes`) turns the whole feature off: with `no`, no
directory is created, nothing is mounted, and none of the four environment
variables is set. `SCCACHE_DIR` and `SCCACHE_CACHE_SIZE` can also be
overridden in `config/.env`.
It also creates these directories when rendering configuration for commands
such as `status`; they are empty until the toolchain uses them. If a directory
cannot be created, the controller warns and skips only that mount so the build
can continue; a sccache directory that cannot be created also leaves out the
sccache environment, so Rust builds normally without the wrapper. An off
toolchain creates and mounts nothing. With Rust on,
`CARGO_HOME` in the container points to the host path (the entrypoint makes
that directory writable for the container user), and `$CARGO_HOME/bin` joins
`PATH` after `/usr/local/cargo/bin`.
The host and the container share `registry/` and `git/`, but each keeps its own
`.package-cache` lock in its own `CARGO_HOME` root, so cargo running on both sides
at once can race. Do not fetch the same crates on the host and in the sandbox at
the same time. The bind-mount allowlist is derived from the
rendered Compose file, so these mounts need no extra configuration.

### Go build cache daemon

The Go build cache daemon is an optional RAM-first cache for Go builds,
switched in `config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `GO_CACHE_DAEMON` | `yes`, `no` | `no` |

It is off by default. Any other value stops a build with an error and shows
as a note in `status`. `yes` builds the daemon into the image and needs both
the Go and the Rust toolchains on: the daemon is a Rust binary built from
source in its own image stage, and the Go toolchain is what it serves. The
daemon's `Cargo.toml` declares `rust-version = "1.88"`, so the image's Rust
toolchain must be at least 1.88.0. A build with `GO_CACHE_DAEMON=yes` and
either toolchain off stops with
`GO_CACHE_DAEMON=yes needs the Rust and Go toolchains on`.

Why it exists: `GOCACHE` (`~/.cache/go-build`) in the container's writable
layer is nearly all of the disk writes a busy container makes, and build cache
keys include the worktree path, so many worktrees each add their own entries.
With the daemon on, `GOCACHEPROG` points Go at the daemon's client, which keeps
the build cache in RAM first and writes only entries under 1 MB to disk:
measured on a day workload of four parallel worktrees, disk writes dropped from
26.4 GB to 5.75 GB while the hit rate stayed at 88.9%. The disk tier keeps a
body once, a small action record whose size does not depend on worktrees, and
an append-only membership log per worktree, so its metadata writes stay
proportional to the number of worktrees. The measurements and the design are
in [docs/go-cache-daemon-spec.md](go-cache-daemon-spec.md).

RAM cost: with the daemon on, the compose override mounts a tmpfs of its own at
`/tmp/go-cache-daemon`, so the socket, the RAM tier and the staging files stay
off the shared `/tmp` and the writable layer. The fallback directory is
`/tmp/go-cache-daemon-fallback` beside that mount, so a full tmpfs cannot fail
a put. Its size is the RAM hard cap plus 2 GB (**8 GB by default per
container**) and it is mounted `noexec`, because nothing below it is executed.
The RAM tier can grow to **6 GB by default per container** (hard cap). Above
the soft cap (4 GB by default) the daemon evicts least recently used entries;
files a running `go` command still holds, and those a `go list -export` handed
to a program that is still running, can take it over the soft cap, and once the
hard cap is reached new bodies spill to disk instead. Bytes held in
the RAM directories of older runs count as used RAM against both caps until
those clients end and the directories are removed. After 30 minutes without a
client the daemon shrinks the RAM tier back to empty. Every container runs its
own daemon; one tier shared across containers is not built.

The settings are read from `config/.env` and passed to the container by the
controller's compose override. The controller only parses
`GO_CACHE_DAEMON_RAM_HARD_MAX` to size the daemon's tmpfs; at container start
the daemon and the client validate every setting and refuse a bad value:

| Key | Meaning | Default |
| --- | --- | --- |
| `GO_CACHE_DAEMON` | `yes` turns the daemon, `GOCACHEPROG` and its environment on; `no` leaves Go's own disk cache | `no` |
| `GO_CACHE_DAEMON_RAM_SOFT_MAX` | RAM tier soft cap; eviction starts above it | `4GB` |
| `GO_CACHE_DAEMON_RAM_HARD_MAX` | RAM tier hard cap per container; the daemon tmpfs is sized to this plus 2 GB | `6GB` |
| `GO_CACHE_DAEMON_DISK_MAX` | disk tier cap for admitted small entries | `20GB` |
| `GO_CACHE_DAEMON_ADMIT` | size rule for entries written to disk; only `size_lt:<size>` is accepted | `size_lt:1MB` |
| `GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT` | move a disk hit back into RAM | `true` |
| `GO_CACHE_DAEMON_WATCH_WORKTREES` | scan interval for worktree roots whose entries have left, or `none` | `10s` |
| `GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN` | flush admitted entries when the daemon receives SIGTERM | `true` |
| `GO_CACHE_DAEMON_IDLE_SHRINK` | empty the RAM tier after this long without a client | `30m` |
| `GO_CACHE_DAEMON_STATS_INTERVAL` | how often the daemon writes a stats record | `60s` |
| `GO_CACHE_DAEMON_RPC_TIMEOUT` | client RPC timeout before the fallback directory answers | `10s` |
| `GO_CACHE_DAEMON_LOG_DIR` | log directory | `$HOST_HOME/.cache/go-cache-daemon/log` |
| `GO_CACHE_DAEMON_SOCKET` | fixed: unix socket of the daemon; not a `config/.env` key | `/tmp/go-cache-daemon/daemon.sock` |
| `GO_CACHE_DAEMON_RAM_DIR` | fixed: RAM tier directory on the daemon's tmpfs; not a `config/.env` key | `/tmp/go-cache-daemon/ram` |
| `GO_CACHE_DAEMON_FALLBACK_DIR` | fixed: directory the client uses when the daemon is unreachable, beside the daemon's tmpfs; not a `config/.env` key | `/tmp/go-cache-daemon-fallback` |
| `GO_CACHE_DAEMON_DISK_DIR` | fixed: disk tier directory; not a `config/.env` key | `$HOST_HOME/.cache/go-cache-daemon/disk` |

The compose override adds the tmpfs mount and all of this only when the flag is
on; with it off none of the variables is set and Go keeps using `GOCACHE` as
before. The entrypoint refuses the start when the RAM directory is not on a
tmpfs, checks the daemon's settings with `go-cache-daemon supervise --check`
and the client's settings with `go-cache-daemon client --check` in the
foreground so an invalid setting stops the container start, creates the daemon
directories owned by the host user, and then starts the supervisor in the
background as the host user.

When the daemon dies, the client answers a miss and writes to the fallback
directory on `/tmp`, so builds continue, uncached for that `go` command instead
of failing. The daemon removes fallback files at start and on its 10 s scan
once no client that could still read them is alive. The supervisor restarts the
daemon after every exit, including
`go-cache-daemon shutdown`, and logs the exit and restart in the events log.
The pause before a restart starts at 1 s and doubles up to 60 s while the
daemon keeps exiting within a minute; it resets after a run of a minute. The
supervisor exits 0 once the daemon is gone after SIGTERM or SIGINT.

A restarted daemon starts with an empty RAM tier in a new run directory,
`<ram dir>/run-<run_started>`: the number is the one the stats lines carry, so
a sample and its directory match. The killed run's RAM files stay until the
`go` commands that were running at the kill have ended, because each of them
keeps the paths the old daemon handed it until the command exits. The daemon
counts the bytes held in those old run directories as used RAM against both
caps, measured at start and on every 10 s pass, so new bodies spill to disk
before the tmpfs fills. Once no client of an earlier run is left, the daemon
removes the stale directory, logs a `stale_ram_removed` event for it, and
`report` counts these in its `stale RAM removed` row. The worktree watcher
also watches the worktrees restored from the membership logs after a restart,
so entries of a removed worktree leave even when no build runs in it again.

`go tool`, `go run` and `go generate` keep `GOCACHEPROG` out of the `go`
command itself: a `go` symlink in `/usr/local/lib/harness-docker/guard-bin`
dispatches them through the same binary's pass-through mode, because Go caches
`go tool` and `go run` executables only in its own disk cache and `go generate`
puts `GOROOT/bin` first on `PATH`. `go tool <name>` then execs the built tool
directly with `GOCACHEPROG` restored and the toolchain's `GOROOT` and
`GOROOT/bin` first on `PATH`; `go tool dist` runs through the real `go`
unchanged; `go run` wraps the built program through the same
binary's exec step so it starts with `GOCACHEPROG` too. The tool's own build,
`go run`'s build and `go generate` still write Go's disk cache. The `go run`
program runs without the cache program when `GOOS` or `GOARCH` differs from
the host's (cross-compilation needs `go_<os>_<arch>_exec`), when `GOFLAGS`
carries `-exec` or `--exec`, or when a later `-exec` overrides the
pass-through's. `go tool` directives inside `go generate` or
`go test` never reach the pass-through. `go-cache-trim` is unchanged and keeps
capping `GOCACHE` with `GO_CACHE_CAP_GB` in both states; with the daemon on,
`GOCACHE` holds only what those pass-through builds write.

Logs are written per container under
`<log dir>/<container hostname>/` as `stats.jsonl` and `events*.jsonl` (in the
container's writable layer, so they do not survive a rebuild). Read them on a
running container with:

```bash
go-cache-daemon report --log-dir "$GO_CACHE_DAEMON_LOG_DIR" --since 24h --until now
```

`--log-dir`, `--since` and `--until` are required. `--since` is a positive
duration (`24h`, `168h`; there is no day unit) or an RFC 3339 time, and
`--until` is `now` or an RFC 3339 time. The window includes `--since` and
excludes `--until`, so adjacent windows add up. A daemon still running counts
up to its last stats line, at most one stats interval short. The report prints
one block per container, all rows always:

```
container-a
  uptime            59m59s
  restarts          1
  daemon exits      2 (code 1: 1, signal 9: 1)
  failed starts     0
  peak RAM          4.5GB (soft cap 4.0GB, hard cap 6.0GB)
  over soft cap     45s
  hard cap reached  1
  spill             25.0MB (episodes: 1, files: 3)
  idle shrinks      1
  worktree drops    2
  stale RAM removed 1 (48.0MB)
  client fallbacks  3 (daemon_gone: 2, ram_dir_write_failed: 1)
  disk written      562.0MB
  kernel written    1.2GB
  hit rate          90.5% of 1050 gets (RAM 900, disk 50, misses 100)
  malformed lines   4
```

`disk written` is the file content the daemon wrote; `kernel written` is what
the block layer was charged for it, including per-file overhead (`write_bytes`
of `/proc/self/io`), and is the one to compare when judging SSD writes. A
window without that field in its stats lines shows `not recorded` instead of 0.

`docker stop` lets the daemon flush, within 30 s: with the daemon on the
controller sets `TINI_KILL_PROCESS_GROUP=1` and `stop_grace_period: 30s` on the
harness service. Compose's `init` would forward SIGTERM only to the exec'd
command, so the entrypoint runs the command in the foreground instead, traps
SIGTERM and SIGINT to record the group signal, then tells the supervisor to
stop if it has not already received that signal, waits for it to finish the
daemon's flush and exits with the command's status.
The disk tier is in the container's writable layer, so only a stopped and
started container keeps it; `docker compose down` or removing the container
drops the layer and the disk tier anyway.

### Browser / E2E toolchain

The browser/E2E toolchain installs headless Chromium for browser tests driven by
Node libraries such as Puppeteer or Playwright. It is switched in `config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `E2E_BROWSER_TOOLCHAIN` | `yes`, `no` | `no` |

Any other value stops the controller with an error. There is no `auto`: unlike
Go and Rust there is no host browser to mirror, and `auto` would silently add
roughly 1.4 GB to every image (measured: 6.3 GB instead of 4.9 GB with only the
browser toolchain enabled). With `yes` the image carries these Wolfi packages
(versions are whatever the rebuilt Wolfi repos hold):

- `chromium` — the browser and its software GL, since SwiftShader is bundled in
  the Wolfi package, so headless rendering and screenshots work without a GPU;
- `font-noto-sans-variable`, `font-wqy-microhei`, and `font-noto-emoji` —
  Latin/Greek/Cyrillic, CJK, and emoji fonts, so rendered text is not tofu; and
- `ffmpeg` — the CLI for media checks. Chromium already pulls the `libav`
  libraries it needs as dependencies; the CLI itself adds little.

With the switch on, the image also installs `puppeteer-core` as a global npm
package, so a script can `require('puppeteer-core')` without the project
listing it as a dependency.

The toolchain lands where the system package manager puts it:
`/usr/bin/chromium`, also linked as `/usr/bin/chromium-browser`. Puppeteer and
Playwright find it through environment variables the controller adds to the
container's compose environment only when the toolchain is on — the image
itself sets none of them, not even empty ones, so a toolchain that is off
cannot shadow a project's own configuration:

```
PUPPETEER_SKIP_DOWNLOAD=true
PUPPETEER_EXECUTABLE_PATH=/usr/bin/chromium-browser
PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
```

With these set, a project's own `npm install` does not download a browser,
which keeps a second copy out of every project and points it at the shared
Chromium. The full `puppeteer` package then needs no further configuration to
find the browser:

```js
const puppeteer = require('puppeteer');
const browser = await puppeteer.launch({
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
```

`puppeteer-core` reads no environment variables and must be
handed `executablePath: process.env.PUPPETEER_EXECUTABLE_PATH` like Playwright.
The image ships `puppeteer-core` as a global package when the toolchain is on,
so quick scripts can `require('puppeteer-core')` without a package.json:

```js
const puppeteer = require('puppeteer-core');
const browser = await puppeteer.launch({
  executablePath: process.env.PUPPETEER_EXECUTABLE_PATH,
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
```

Playwright has no executable-path variable either, so its launch names the
browser explicitly:

```js
const { chromium } = require('playwright-core');
const browser = await chromium.launch({
  executablePath: '/usr/bin/chromium-browser',
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
```

Two launch flags are required defaults in this sandbox (see
[docs/security.md](security.md) for the tradeoffs):

- `--no-sandbox`: Docker's default seccomp profile blocks the unprivileged
  namespace calls Chromium's own sandbox needs, and the SUID helper cannot work
  in a container. The container itself remains the boundary.
- `--disable-dev-shm-usage`: Chromium shares memory through `/dev/shm`, whose
  Docker default is a small tmpfs; this flag moves those temporary files to
  `/tmp` instead of raising the limit. Compose sets no `shm_size`.

The toolchain ships the global `puppeteer-core` itself, so `EXTRA_NPM_PACKAGES`
no longer needs to name it. Other than that, projects bring their own npm
dependencies, and a further global package through `EXTRA_NPM_PACKAGES` should
be one of the `puppeteer-core`/`playwright-core` variants, not the full
packages: the full ones download a browser during the image build, which
installs into the `base` stage where the skip-download variables above do not
exist yet and would duplicate the system Chromium. Selenium's `chromedriver` is
not installed either.

When the toolchain is off the image carries stub commands for `chromium` and
`chromium-browser` that print
`browser toolchain is not installed in harness-docker; set E2E_BROWSER_TOOLCHAIN=yes in config/.env and run harness-docker-ctrl rebuild`
and exit 1. As with the language toolchains, a stub is skipped for a command
`EXTRA_PACKAGES` already provides, so a Chromium installed that way is left
alone when the switch is off.

### Security audit toolchain

The security audit toolchain installs vulnerability and secret scanners for
security audits: `govulncheck`, `gitleaks`, `trivy`, `zizmor`, `actionlint`,
and `osv-scanner`. It is switched in `config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `SECURITY_TOOLCHAIN` | `yes`, `no` | `no` |

Any other value stops the controller with an error. There is no `auto`: unlike
Go and Rust there is no host tool to mirror, and `auto` would silently add
about 420 MiB to every image. With `yes` the image carries these Wolfi packages
(versions are whatever the rebuilt Wolfi repos hold; together they add about
420 MiB):

- `govulncheck` — Go module vulnerabilities reachable from the code;
- `gitleaks` — secrets in files and git history;
- `trivy` — vulnerabilities, misconfigurations and secrets in a filesystem,
  image or repository;
- `zizmor` — GitHub Actions workflow security;
- `actionlint` — GitHub Actions workflow lint; and
- `osv-scanner` — vulnerabilities in lockfiles and manifests from the OSV
  database.

When the toolchain is off the image installs nothing and adds no stub: these
are optional extras like the Slack CLI and mise, and a stub would make
`command -v gitleaks` succeed, so a project's git hook or Makefile that runs a
scanner only when present would fail.

`govulncheck` analyses source through the Go toolchain, so source scans need
`GO_TOOLCHAIN` on; with Go off only `govulncheck -mode=binary` works. `trivy`
keeps its vulnerability database in `~/.cache/trivy` inside the container,
which is not persisted across rebuilds unless you mount it, for example from
`config/docker-compose.local.yml`. With the toolchain on, `govulncheck`,
`osv-scanner` and `trivy` fetch vulnerability data from public endpoints at
run time (see [Security](security.md#known-limitations)).

### Observability toolchain

The observability toolchain installs `promtool` and `mimirtool` for checking
Prometheus rules and Grafana Mimir alerts and rules. It is switched in
`config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `OBSERVABILITY_TOOLCHAIN` | `yes`, `no` | `no` |

Any other value stops the controller with an error. There is no `auto`: unlike
Go and Rust there is no host tool to mirror, and `auto` would silently add
about 190 MB (about 180 MiB) on arm64, and about 200 MB on amd64, to every
image.

Wolfi has no `mimirtool` package and its newest `prometheus` package is older
than the pinned `promtool`, so both install from pinned upstream releases in
their own build stage: `promtool` 3.15.1 from the Prometheus release archive
(on arm64 the binary is about 107 MiB inside a 102 MB archive) and `mimirtool`
3.2.8 from its release binary (about 78 MiB on arm64). Only `promtool` is
copied out of its archive. Each architecture has its own SHA-256 checksum next
to the download in the `Dockerfile`, so a missing or mismatched download fails
the build; a version bump moves the version ARG and the hashes in one commit,
and the build runs `promtool --version` and `mimirtool version` to prove both
binaries run.

When the toolchain is off the image installs nothing and adds no stub: they
are optional extras like the security audit tools, and a stub would make
`command -v promtool` succeed.

### Slack CLI tool

The Slack CLI (`slackcli`) is optional. It is switched in `config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `SLACKCLI_TOOL` | `yes`, `auto`, `no` | `auto` |

Any other value stops the controller with an error. The controller resolves the
switch on the host before the build, like the language toolchains:

- `yes` always installs the tool and mounts the state directory.
- `auto` does both when the host has `slackcli` in `PATH` or a real
  `~/.config/slackcli` state directory (it must contain `workspaces.json`, so
  an empty directory a previous `yes` run created does not keep `auto` on),
  and neither otherwise.
- `no` never installs it.

There is no host version to resolve and no lookup: the image installs a pinned
release, and the resolved `SLACKCLI_VERSION` build argument is only that pin
(on) or empty (off). `harness-docker-ctrl status` and the build output list the
configured mode and version (`Toolchains (configured):`) like the other
toolchains.

The image never runs the host's `slackcli` binary: the official release from
`https://github.com/shaharia-lab/slackcli` ships Linux glibc builds, which a
macOS or musl binary cannot stand in for. A dedicated build stage downloads the
release for the image architecture (`slackcli-linux` on amd64,
`slackcli-linux-arm64` on arm64), checks it against the SHA-256 hash pinned per
architecture in the `Dockerfile` for the pinned version, installs it as
`/usr/local/bin/slackcli`, and runs `slackcli --version` at build time, so a
wrong or missing hash fails the build. An upgrade is a version bump together
with the hashes from that release's `checksums.txt`, in one commit; each change
rebuilds only the slackcli stage and the final copy. When the tool is off,
nothing is installed and no stub is added, because nothing shadows a host
`slackcli` and its absence is not an error the user must fix.

When the tool is on, the controller mounts `~/.config/slackcli` read-write at
the same path in the container (host path mirroring), so the container-side
`slackcli` uses the host's workspaces and session state. A missing directory is
created with mode `0700` before the stack starts; a directory that cannot be
created is skipped with a warning, like an uncreatable toolchain cache. The
mount is derived into the bind-mount allowlist like the toolchain caches, so it
needs no extra configuration. The generated mount is part of a controller-
produced override file that Compose reads after
`config/docker-compose.local.yml`, so it takes precedence over your own mount
of the same path there; to mount the directory yourself, set `SLACKCLI_TOOL=no`
and add your mount to `docker-compose.local.yml`. See [Security](security.md)
for what the directory exposes.

### mise

[mise](https://mise.jdx.dev) installs the tool versions a project pins in its
`mise.toml`, `.mise.toml` or `.tool-versions`; the image adds no such tools of
its own beyond the ones listed above. It is optional, because its release
binary is large (about 150 MB stripped, most of the image growth), and is
switched in `config/.env`:

| Key | Values | Default |
| --- | --- | --- |
| `MISE_TOOL` | `yes`, `auto`, `no` | `auto` |

Any other value stops a build with an error (`status` shows it as invalid). The
controller resolves the switch on the host before the build:

- `yes` always installs mise.
- `auto` installs it when the host has `mise` in `PATH`, and not otherwise.
- `no` never installs it.

There is no host version to resolve and no lookup: the image installs a pinned
release, and the resolved `MISE_VERSION` build argument is only that pin (on) or
empty (off). `harness-docker-ctrl status` and the build output list the
configured mode and version (`Toolchains (configured):`) like the other
toolchains. When the tool is off, nothing is installed and no stub is added:
with mise off the shims directory on `PATH` simply does not exist.

Wolfi has no mise package, so the image installs a pinned upstream release
binary with a per-architecture SHA-256 checksum, strips it, and `mise
self-update` does not apply: a newer release arrives by changing the pin in a
commit and rebuilding.

- Installs live in `$HOME/.local/share/mise` (`MISE_DATA_DIR`), with the cache
  and trust records under `$HOME/.cache/mise` and `$HOME/.local/state/mise`.
  None of these is mounted: they sit in the container's writable layer, so the
  sessions of one generation share them, and a rebuild or new generation starts
  empty. The next `mise install` or `mise run` in a project downloads its tools
  again.
- The shims directory is on `PATH` after `~/.local/bin`, `custom-bin` and a
  directory holding the `git` and `docker` wrappers, so a shim does not
  replace those guards, and ahead of the image's other tools. Inside a project that pins a tool, its shim runs
  the pinned version once installed; elsewhere it runs the next tool of that
  name on `PATH`, so the image's Terraform and Terragrunt stay the default, and
  a tool the image lacks reports that no version is set. In a project whose
  configuration needs trust and has none, a shim skips that configuration
  with a warning and also runs the next tool of that name
  (`MISE_SHIMS_UNTRUSTED_CONFIG=skip`), so commands an agent starts there
  without a terminal keep working.
- The npm-installed harness entries (`codex`, `pi`) are the one exception to
  the shims winning inside a project: the session starts them through the
  image's own `node`, so a project's `node` pin runs the project's tools but
  never the harness itself, whose code the image vouches for.
- mise refuses a project's configuration that sets environment variables,
  hooks or settings until it is trusted, because those can run code; plain
  tool versions and tasks load without trust. The image
  trusts nothing: run `mise trust` in the checkout, which records it until the
  next rebuild, or set `MISE_TRUSTED_CONFIG_PATHS` in `config/.env` to a
  colon-separated list of directories whose configurations are trusted, for
  example the directory that holds your own repositories. Keep that list to
  checkouts you would run anyway.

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
setting where desired. Only bind-mounted paths persist; anything inside the
container that is not bind-mounted is lost on rebuild (see
[State and mounts](#state-and-mounts)).
Docker Desktop and Docker Engine reach host helpers via
`host.docker.internal` and the configured host-gateway mapping.

## Disk usage

Go's build cache lives at `GOCACHE` (`~/.cache/go-build`) in the container's
writable layer, where Go alone only drops entries unused for five days; build
cache keys include the worktree path, so many worktrees each produce their own
entries. With the [Go build cache daemon](#go-build-cache-daemon) on, `GOCACHE`
holds only what the `go tool`, `go run` and `go generate` pass-through builds
write and the daemon keeps the rest of the build cache in RAM; the cap and trim
loop below run in both states. The
entrypoint validates `GO_CACHE_CAP_GB` (default 40) at start-up and
refuses to start with an invalid value, then runs `go-cache-trim` in the
background as the host user. The trim runs only when `GOCACHE` is set, which
the compose setup does; a plain `docker run` without that variable starts
without the cap and the trim loop. Every five minutes it trims the cache once it
exceeds the cap: first the entries unused for a day, then, while it is still
above, those unused for six, four, three, and two hours. Entries used within
the last two hours always stay. Go refreshes an entry's modification time when
a build uses it, so the hot set survives; `go clean -cache` is never run. The
loop logs a trim with the size before, after, and the cap to the container log,
and a failed pass is retried at the next one.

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

Reaping a retired generation removes its Docker images too. Set
`HARNESS_DOCKER_KEEP_IMAGES=yes` in `config/.env` to keep them; the default
`no` removes them. See
[Generations and rebuilds](generations.md) for the retention rules.
