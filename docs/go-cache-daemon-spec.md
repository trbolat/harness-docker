# Go build cache daemon

This is the design spec for the optional Go build cache daemon behind
`GO_CACHE_DAEMON`. The user-facing description is in
[Setup](setup.md#go-build-cache-daemon).

## Problem

`~/.cache/go-build` in each container's writable layer is nearly all of the
disk writes a busy container makes: measured at 11–13 GB/h per busy container,
and about 30 GB/h while a cold cache fills.

A size-capped tmpfs `GOCACHE` with a trimmer does not solve this. Measured,
such a cache fails 75–86% of `go` commands ("could not import fmt (open
.../go-build/...: no such file or directory)"), because the trimmer deletes
entries that running builds still read; a `go` command keeps every cache file
it touched until it exits. An optional hard ceiling for the existing trim loop
was therefore dropped in favour of the design below.

## Measured alternative

A cache program behind `GOCACHEPROG` (stable since Go 1.24) keeps the cache in
RAM, writes only small entries to disk, and holds a file while a `go` command
uses it.

On a day workload of four parallel worktrees:

- disk writes 26.4 GB → 5.75 GB (−78%);
- hit rate 88.9% against 89.0% for the default disk cache;
- 0 of 144 `go` commands failed;
- binaries and 20,000 test results identical to the default cache.

The same workload fits a 4 GB budget (soft 2.5 GB, hard 3.5 GB): 7.4 GB
written and 88.1% hits.

## Design

### One daemon per container

A small daemon and client ship in the image. They are one Rust binary that uses
only the standard library, built from `go-cache-daemon/` in its own image stage
when `GO_CACHE_DAEMON=yes`. The binary is installed as
`/usr/local/bin/go-cache-daemon` and has three roles:

- `go-cache-daemon daemon <flags>`: the cache server on a unix socket;
- `go-cache-daemon client <flags>`: the `GOCACHEPROG` program a `go` command
  starts;
- `go-cache-daemon supervise <flags>`: runs `daemon` as a child, logs and
  restarts it, and on SIGTERM forwards the signal and waits for the daemon's
  shutdown flush.

`supervise --check <flags>` only validates the flags and exits non-zero naming
the bad one; the entrypoint runs it before starting the supervisor, so a bad
setting stops the container start.

The entrypoint starts one daemon per container as the host user: the RAM tier
lives on `/tmp` (tmpfs) and the disk tier under `$HOST_HOME/.cache`. A single
tier shared across containers was not built; the measured design is one daemon
per container. The controller mounts and shares no cache directory for it.

### Settings and fixed paths

Every daemon setting is explicit; none is defaulted inside the binary. The
controller applies the defaults and passes every variable into the container
only when `GO_CACHE_DAEMON=yes`; the binary validates the values at start.

| Setting | Default | Meaning |
| --- | --- | --- |
| `GO_CACHE_DAEMON` | `no` | switches the daemon, `GOCACHEPROG` and the environment on |
| `GO_CACHE_DAEMON_RAM_SOFT_MAX` | `4GB` | RAM tier soft cap; eviction starts above it |
| `GO_CACHE_DAEMON_RAM_HARD_MAX` | `6GB` | RAM tier hard cap; exceeded only while a running `go` command holds a file |
| `GO_CACHE_DAEMON_DISK_MAX` | `20GB` | disk tier cap |
| `GO_CACHE_DAEMON_ADMIT` | `size_lt:1MB` | entries under this size are admitted to disk |
| `GO_CACHE_DAEMON_HINT_MODE` | `drop` | what a hint for a missing action does: `drop` or `demote` |
| `GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT` | `true` | promote a disk hit back into RAM |
| `GO_CACHE_DAEMON_WATCH_WORKTREES` | `10s` | worktree-root scan interval (`none` disables); entries of a removed worktree leave |
| `GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN` | `true` | flush admitted entries at shutdown |
| `GO_CACHE_DAEMON_IDLE_SHRINK` | `30m` | empty the RAM tier after this long without a client |
| `GO_CACHE_DAEMON_STATS_INTERVAL` | `60s` | stats record interval |
| `GO_CACHE_DAEMON_RPC_TIMEOUT` | `10s` | client RPC timeout |
| `GO_CACHE_DAEMON_LOG_DIR` | `$HOST_HOME/.cache/go-cache-daemon/log` | log directory |

Fixed runtime paths, set by the controller and not `.env` keys:

| Path variable | Value |
| --- | --- |
| `GO_CACHE_DAEMON_SOCKET` | `/tmp/go-cache-daemon/daemon.sock` |
| `GO_CACHE_DAEMON_RAM_DIR` | `/tmp/go-cache-daemon/ram` |
| `GO_CACHE_DAEMON_FALLBACK_DIR` | `/tmp/go-cache-daemon/fallback` |
| `GO_CACHE_DAEMON_DISK_DIR` | `$HOST_HOME/.cache/go-cache-daemon/disk` |

`GO_CACHE_DAEMON` needs both the Go and Rust toolchains on: Rust builds the
binary and Go is the toolchain whose builds the cache serves. The controller
stops a build with `GO_CACHE_DAEMON=yes needs the Rust and Go toolchains on`
when either is off.

The idle shrink is the safety valve for the RAM cost: a container with no `go`
command for 30 minutes gives the RAM tier back to the tmpfs without losing its
disk tier.

### Compose environment and shutdown

With the flag on, the controller's toolchain compose override adds every
setting and fixed path, plus:

```
GOCACHEPROG=/usr/local/bin/go-cache-daemon client --socket /tmp/go-cache-daemon/daemon.sock --fallback-dir /tmp/go-cache-daemon/fallback --rpc-timeout <RPC_TIMEOUT> --log-dir <LOG_DIR>
TINI_KILL_PROCESS_GROUP=1
```

`TINI_KILL_PROCESS_GROUP` is required because compose's `init` (docker-init)
forwards `docker stop`'s SIGTERM only to the exec'd CMD process; without it the
background supervisor would be SIGKILLed before it could forward the signal and
flush admitted entries. With it, the signal reaches the entrypoint's whole
process group and `docker stop` lets the daemon flush.

With the flag off the override adds nothing at all, not even empty variables.

### Client and fallback

The Go protocol has no request timeout and a failed put fails the `go` command,
so the daemon is on every build's path. Two mechanisms cover a hung or dead
daemon:

- the client's RPC timeout (`GO_CACHE_DAEMON_RPC_TIMEOUT`, 10 s by default);
- a fallback directory on `/tmp` (`GO_CACHE_DAEMON_FALLBACK_DIR`): while the
  daemon is unreachable the client answers a miss and writes to the fallback
  directory, so builds continue, uncached for that `go` command, instead of
  failing.

The supervisor logs the daemon's exit cause and restarts it.

### `go tool` and `go run` pass-through

Go caches `go tool` and `go run` executables only in its own disk cache
(`cmd/go/internal/work/buildid.go`), so under `GOCACHEPROG` a repeated
`go tool golangci-lint` relinks: measured at 1.25–4.5 s per call instead of
0.24 s.

The image therefore links the binary as `go` into
`/usr/local/lib/harness-docker/guard-bin/go`, which is ahead of the mise shims
and `/usr/local/go/bin` on `PATH` and is re-added by login shells. A `go`
symlink runs `go-cache-daemon` with `argv[0]` `go`, which the binary handles as
a pass-through: it runs `go tool` and `go run` without `GOCACHEPROG`, so Go's
own executable cache on disk keeps tool binaries cached, while all other `go`
commands keep the cache program.

### `GOCACHE` and `go-cache-trim`

`GOCACHE` stays set in both states, and the `go-cache-trim` loop is unchanged:
it keeps capping `GOCACHE` with `GO_CACHE_CAP_GB` and trimming cold entries.
With the daemon on, `GOCACHE` holds only the pass-through entries above instead
of the whole build cache.

### Logs and report

Each daemon writes into `<log dir>/<container hostname>/`:

- `stats.jsonl`: a stats record every `GO_CACHE_DAEMON_STATS_INTERVAL`;
- `events.jsonl`: exits, restarts, fallbacks and other state changes.

`go-cache-daemon report --log-dir <dir> --since 24h --until now` reads them and
prints one block per container: uptime, restarts and exit causes, peak RAM,
spill, fallbacks, disk bytes written and hit rate.

## Pruned options

The first version keeps the smallest design that the measurements support:

- **LRU only.** No other eviction policy; the RAM tier and the disk tier evict
  least recently used entries.
- **No compression.** Entries are stored as Go hands them over.
- **No pin lifetime.** A file is held only while a client uses it; there is no
  separate pin lease or expiry.
- **No trace.** There is no per-request tracing; the stats and events logs and
  the report are the observability.

## Caveats and limits

- Under `GOCACHEPROG` the daemon is on every build's path (no request timeout
  in the protocol, a failed put fails the `go` command). The client RPC timeout
  and fallback directory are what keep builds working when the daemon hangs or
  dies; a build then continues uncached rather than failing.
- A large RAM tier under memory pressure is untested: swap never grew in any
  measurement run. The hard cap and the idle shrink bound what a container can
  hold, not what the host's memory pressure does.
- One tier shared across containers was not built; each container pays its own
  RAM cost, up to the hard cap (6 GB by default).
- Pass-through covers `go tool` and `go run` only. Other `go` commands are
  not unwrapped and keep going through the cache program.
