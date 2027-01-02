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

`supervise --check <flags>` and `client --check <flags>` only validate the
daemon's and the client's flags and exit non-zero naming the bad one; the
entrypoint runs both before starting the supervisor, so a bad setting stops
the container start.

The entrypoint starts one daemon per container as the host user: the RAM tier
lives on a tmpfs of its own at `/tmp/go-cache-daemon`, mounted by the compose
override and sized to the RAM hard cap plus 2 GB (8 GB by default), and the
disk tier lives under `$HOST_HOME/.cache`. The tmpfs is mounted `noexec`: no
file below it is executed. The entrypoint refuses a RAM directory that is not
on a tmpfs. The fallback directory is `/tmp/go-cache-daemon-fallback`, beside
that mount, so a full tmpfs cannot fail a put. A single tier shared across
containers was not built; the measured design is one daemon per container. The
controller mounts and shares no cache directory for it.

### Supervisor

`supervise` runs `daemon` with the same flags as its child and restarts it
after every exit it did not ask for, a clean `go-cache-daemon shutdown` and a
crash alike. After a run shorter than a minute the pause after an exit starts
at 1 s and doubles per attempt up to 60 s; a run of a minute resets it. The
supervisor forwards SIGTERM or SIGINT to the daemon, waits for it without a
limit so the shutdown flush can finish, and exits 0 once it is gone. A
termination signal during the pause ends it at once without starting a daemon.
The supervisor opens the log directory before its first spawn, so an unusable
log directory stops it before any daemon starts.

### Settings and fixed paths

Every daemon setting is explicit; none is defaulted inside the binary. The
controller applies the defaults and passes every variable into the container
only when `GO_CACHE_DAEMON=yes`; it parses only the RAM hard cap, to size the
tmpfs, and the binary validates the values at start.

| Setting | Default | Meaning |
| --- | --- | --- |
| `GO_CACHE_DAEMON` | `no` | switches the daemon, `GOCACHEPROG` and the environment on |
| `GO_CACHE_DAEMON_RAM_SOFT_MAX` | `4GB` | RAM tier soft cap; eviction starts above it |
| `GO_CACHE_DAEMON_RAM_HARD_MAX` | `6GB` | RAM tier hard cap; the tmpfs is this plus 2 GB; new bodies spill to disk once it is reached |
| `GO_CACHE_DAEMON_DISK_MAX` | `20GB` | disk tier cap |
| `GO_CACHE_DAEMON_ADMIT` | `size_lt:1MB` | entries under this size are admitted to disk; only `size_lt:<size>` is accepted |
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
| `GO_CACHE_DAEMON_FALLBACK_DIR` | `/tmp/go-cache-daemon-fallback` |
| `GO_CACHE_DAEMON_DISK_DIR` | `$HOST_HOME/.cache/go-cache-daemon/disk` |

`GO_CACHE_DAEMON` needs both the Go and Rust toolchains on: Rust builds the
binary and Go is the toolchain whose builds the cache serves. The controller
stops a build with `GO_CACHE_DAEMON=yes needs the Rust and Go toolchains on`
when either is off.

The idle shrink is the safety valve for the RAM cost: a container with no `go`
command for 30 minutes gives the RAM tier back to the tmpfs without losing its
disk tier. The idle period counts only time the machine is awake (a monotonic
clock that stops while a host sleeps), and it starts again when the files of an
exited caller of `go list -export` are released.

### RAM tier of a run

The RAM tier of one daemon run lives in `<ram dir>/run-<run_started>`: its body
directory `o` and the `tmp` directory hello hands clients are inside it, and
`run_started` is the number the stats lines carry, so a sample and a directory
match. Opening the store creates that directory and leaves every other entry
under `<ram dir>` alone: a `go` command keeps the RAM paths the daemon handed it
until the command ends, so the files of a run that was killed are still in use
when the supervisor starts the next daemon.

At start the daemon lists every other entry directly under `<ram dir>` (older
`run-*` directories and the previous layout's `o` and `tmp`) as stale. A stale
entry is removed once no process is alive that is this binary running `client`
and started before this daemon run: the daemon scans `/proc`, compares
`/proc/<pid>/exe` with its own, reads argv[1] from `/proc/<pid>/cmdline`, and
compares the process start time (field 22 of `/proc/<pid>/stat`) with its own
from `/proc/self/stat`. The same check also holds disk trimming and orphan
body removal after a restart until no client of an earlier run is alive. It
runs once at start and every 10 s on the trimming thread until no stale entry
is left and the disk tier is no longer held back. A restarted daemon therefore
starts with an empty RAM tier, while the bytes held in stale run directories
count as used RAM against both caps of the new run, measured at start and on
every 10 s pass, so new bodies spill to disk before the tmpfs fills; the count
is gone once the directories are removed.

### Files of `go list -export`

A program that runs `go list -export` reads the printed files after `go list`
has ended. When such a client says hello, the daemon reads `/proc` for the go
command that started it and for that command's parent, the caller. When the
client ends, its pins pass to the caller and stay until that process exits,
which the daemon checks every 10 s by process ID and start time. Held files
follow the rules of pinned files: no trim, idle shrink or worktree drop removes
them, and at the hard cap new bodies go to disk instead. When the caller cannot
be found, the command is served without this protection.

### Disk tier

The disk tier keeps bodies in `o/`, action metadata in `a/`, and one
append-only membership log per worktree in `w/`. An action's metadata file
`a/<action>` holds only its `output`, `size`, and `put_time`, so its size does
not depend on how many worktrees used the entry. Which worktrees use which
recorded action lives in the logs: a log's first line is its worktree root as
a JSON string, and every further line is one action ID in hex. The daemon
creates a root's log when the root first needs one, and opens it only to
append one line with one write, so no file handles are kept between appends.

A worktree's log gains an entry's line once: when the entry becomes recorded
(one line in the log of each of its worktrees) and when a recorded entry gains
a worktree it did not have (one line in that worktree's log). Rewriting the
metadata of an entry appends only the worktrees its logs do not yet name, so
gets and puts from many worktrees write bytes proportional to the number of
worktrees rather than quadratic in it. `disk_bytes_written` counts appended bytes and a new log's
header, while `disk_files_written` counts only new files, so an append to an
existing log adds no file.

Forgetting a worktree removes its root from the worktree set of every entry
that has it; an entry whose set becomes empty is dropped, while an entry
shared with another worktree stays. The worktree's log and map entry
are deleted, and a worktree built in again afterwards is recorded again in a
new log. At start the daemon restores the metadata first and then reads every
log, adding each root to the restored entries its lines name; a log with an
unreadable header or naming no restored action is removed, and a line that is
not an action ID is skipped. The worktree watcher also watches these restored
roots, so a worktree removed after a restart drops its entries even when no
build runs in it again.

### Compose environment and shutdown

With the flag on, the controller's toolchain compose override adds every
setting and fixed path, plus:

```
GOCACHEPROG=/usr/local/bin/go-cache-daemon client --socket /tmp/go-cache-daemon/daemon.sock --fallback-dir /tmp/go-cache-daemon-fallback --rpc-timeout <RPC_TIMEOUT> --log-dir <LOG_DIR>
TINI_KILL_PROCESS_GROUP=1
```

and `stop_grace_period: 30s` on the harness service. It also mounts a tmpfs at
`/tmp/go-cache-daemon` with `rw,noexec,nosuid,nodev` and `mode=1777`, sized to
`GO_CACHE_DAEMON_RAM_HARD_MAX` plus 2 GB, parsed with the daemon's byte-size
units; an invalid hard cap stops the controller. A user override that mounts a
tmpfs on `/tmp` keeps its mount beside this one. The words of `GOCACHEPROG`
are quoted when they contain whitespace or quotes, so Go's splitter keeps a
path with a space one argument.

`TINI_KILL_PROCESS_GROUP` and `stop_grace_period` are what let `docker stop`
flush the daemon. Compose's `init` (docker-init) forwards `docker stop`'s
SIGTERM only to its main child, so without the first the supervisor would be
SIGKILLed mid-flush; with it the signal reaches the entrypoint's whole process
group. With the flag on, the entrypoint does not `exec` the CMD: it runs the
CMD in the foreground as the host user, with a trap that records docker stop's
group signal, then tells the supervisor to stop if it has not already received
that signal, waits for the supervisor to finish the daemon's flush and exits
with the CMD's status. Running in the foreground keeps the command's own
SIGINT and SIGQUIT dispositions and exit status, which a background job of a
non-interactive shell loses. The daemon may wait up to its 10 s client grace
before flushing, so the override raises Docker's 10 s stop timeout to 30 s.
`docker stop` therefore lets the daemon flush within 30 s. What it buys is
limited:
the disk tier lives in the container's writable layer, so only a container
that is stopped and started again keeps it; `docker compose down` or removing
the container drops the layer and the disk tier anyway.

With the flag off the override adds nothing at all, not even empty variables.

### Client and fallback

The Go protocol has no request timeout and a failed put fails the `go` command,
so the daemon is on every build's path. Two mechanisms cover a hung or dead
daemon:

- the client's RPC timeout (`GO_CACHE_DAEMON_RPC_TIMEOUT`, 10 s by default);
- a fallback directory on `/tmp` at `/tmp/go-cache-daemon-fallback`
  (`GO_CACHE_DAEMON_FALLBACK_DIR`), beside the daemon's tmpfs: while the
  daemon is unreachable the client answers a miss and writes to the fallback
  directory, so builds continue, uncached for that `go` command, instead of
  failing.

The daemon removes files in the fallback directory at start and on its 10 s
scan once no client that could still read them is alive. Each client names its
fallback files after its own process, so a cleanup pass cannot delete a name
another running client is publishing.

The supervisor logs the daemon's exit cause and restarts it.

### `go tool`, `go run` and `go generate` pass-through

Go caches `go tool` and `go run` executables only in its own disk cache
(`cmd/go/internal/work/buildid.go`), so under `GOCACHEPROG` a repeated
`go tool golangci-lint` relinks: measured at 1.25–4.5 s per call instead of
0.24 s. `go generate` runs without the cache program too, because it puts
`GOROOT/bin` first on `PATH` so a `go tool` directive inside it never reaches
the pass-through and would relink each time.

The image therefore links the binary as `go` into
`/usr/local/lib/harness-docker/guard-bin/go`, which is ahead of the mise shims
and `/usr/local/go/bin` on `PATH` and is re-added by login shells. A `go`
symlink runs `go-cache-daemon` with `argv[0]` `go`, which the binary handles as
a pass-through: the real `go` runs without `GOCACHEPROG` for `go tool`,
`go run` and `go generate`, so Go's own executable cache on disk keeps tool
binaries cached, while all other `go` commands keep the cache program. The next
`go` is searched on `PATH` after this binary's own entry, skipping directories
that also stood before it, because a mise shim without the tool would run this
binary again and loop; with no own entry on `PATH` (called by its full path)
the whole `PATH` is searched. Empty and relative entries are skipped. With no
other `go` it exits 127, naming the path it searched after; a child that cannot
be executed exits 126.

`go tool <name>` first builds the tool without `GOCACHEPROG`: `go tool -n
<name>` prints the executable's path. The pass-through then execs that
executable with the arguments, the session's environment and `GOCACHEPROG`
unchanged, plus `GOROOT` of the toolchain that built it and `GOROOT/bin` first
on `PATH`, in the directory `go tool` would run it in; its exit status and
signals are its own. A failing build reports Go's own message and status, with
no fallback to another way of running the tool. `go tool` with no name and
`go tool -n` stay as before, and `go tool dist` runs through the real `go`
with its arguments unchanged because the Go command handles `dist` itself.
The tool's own build therefore still writes Go's disk cache, while the tool
and any `go` command it starts keep the cache program.

`go run` also builds without `GOCACHEPROG`, so its executable cache stays on
disk. When `GOCACHEPROG` is set, `GOOS` and `GOARCH` match the host (or are
unset) and `GOFLAGS` carries no `-exec`, the pass-through inserts `-exec
<pass-through binary>` after `run`, or after a `-C` flag that directly follows
it, and carries the original `GOCACHEPROG` value in an environment variable of
its own; the exec step restores `GOCACHEPROG` and removes the carrier before
it execs the built program. A `-exec` given later on the command line wins, as
Go takes the last one. The program runs without the cache program in three
cases: when `GOOS` or `GOARCH` names a different target than the host, because
a cross-compiled run needs Go's own `go_<os>_<arch>_exec`; when `GOFLAGS` sets
`-exec` or `--exec`, which the inserted flag would override; and when a later
`-exec` wins. `go generate` still runs without `GOCACHEPROG`, and its builds,
like the tool's own build, still write Go's disk cache.

Commands Go runs with `GOROOT/bin` first on `PATH` do not reach the
pass-through: a `go tool` directive inside `go generate` or `go test` bypasses
it, and a `go build` inside such a directive uses the disk cache.

### `GOCACHE` and `go-cache-trim`

`GOCACHE` stays set in both states, and the `go-cache-trim` loop is unchanged:
it keeps capping `GOCACHE` with `GO_CACHE_CAP_GB` and trimming cold entries.
With the daemon on, `GOCACHE` holds only the pass-through entries above instead
of the whole build cache.

### Logs and report

The daemon and every client append to `<log dir>/<container hostname>/` in
Unix nanoseconds times:

- `stats.jsonl`: one line after every `GO_CACHE_DAEMON_STATS_INTERVAL`, plus
  one after the shutdown flush, with these 20 fields in this order: `t`,
  `run_started` (the `t` of the daemon's `start` event, which tells the runs of
  a restarted daemon apart), `ram_bytes`, `ram_peak_bytes`, `ram_soft_max`,
  `ram_hard_max`, `ram_over_soft_seconds`, `ram_hard_peak_bytes`,
  `spill_count`, `spill_bytes`, `disk_bytes`, `disk_bytes_written`,
  `kernel_write_bytes`, `hits_ram`, `hits_disk`, `misses`, `pinned_bytes`,
  `connections`, `connections_total`, `rpc_errors`. `disk_bytes_written` is the
  file content the daemon wrote; `kernel_write_bytes` is `write_bytes` from
  `/proc/self/io`, what the block layer was charged including per-file
  overhead, and is the figure to compare when judging SSD writes. `pinned_bytes`
  includes the RAM bytes of the files held for callers of `go list -export`.
- `events*.jsonl`: state changes, one whole JSON line per `write` on an
  `O_APPEND` file. Every line starts with the envelope `t`, `src` (`daemon`,
  `client` or `supervisor`), `pid`, `event`, followed by the event's fields:

| Event | Source | Fields |
| --- | --- | --- |
| `start` | daemon | `settings`: the string value of every daemon flag |
| `exit` | daemon | `flushed_entries`, `flushed_bytes`: what the shutdown flush wrote |
| `start` | supervisor | none |
| `daemon_exit` | supervisor | `daemon_pid`, then `code` or `signal` (only one, a number), `uptime_seconds` |
| `daemon_start_failed` | supervisor | `error`: why the spawn failed |
| `daemon_restart` | supervisor | `daemon_pid`, `attempt`, `delay_seconds`; after a pause and a successful spawn |
| `exit` | supervisor | `signal`: the number received |
| `hard_cap_reached` | daemon | `bytes`, `ram_bytes`, `pinned_bytes`; once per episode |
| `spill_start` | daemon | `bytes` of the first spill of an episode |
| `spill_end` | daemon | `count`, `bytes`; when a trim returns the tier under the soft cap |
| `idle_shrink` | daemon | `entries_written`, `bytes_written`, `entries_dropped`, `bytes_dropped` |
| `worktree_drop` | daemon | `root`, `entries`, `bytes` |
| `stale_ram_removed` | daemon | `dir`: the removed entry's name under the RAM directory, `bytes`: its total size before removal |
| `fallback` | client | `reason`: `daemon_gone`, `connection_lost`, `rpc_timeout` or `ram_dir_write_failed`; `op`: `hello`, `get`, `put` or `close` |

A client logs at most one `fallback` event per process, and a daemon error
reply to a request logs none, a refused `hello` included. A daemon that stopped cleanly ends with `exit`;
its absence marks an unclean end. Readers merge every `events*.jsonl` file in
a hostname directory by `t`, so the events can live in one shared file or in
one file per writer.

`go-cache-daemon report --log-dir <dir> --since 24h --until now` reads them and
prints one block per container: uptime, restarts and exit causes, peak RAM,
spill, fallbacks, disk bytes written, kernel write bytes and hit rate.

The report's window is `[since, until)`: `--since` is tried as a positive
duration first (there is no day unit; use `168h`) and otherwise as an RFC 3339
time, `--until` is `now` or an RFC 3339 time, and a window whose start is not
before its end is refused.

Reading: every directory directly under `--log-dir` (links followed, files
ignored) is one container, sorted by name; inside it `stats.jsonl` and every
`events*.jsonl` are read as whole bytes split at `\n`, a last line without a
newline like any other. A malformed line is not UTF-8, not JSON, has a field the
report reads absent or of another type, or is empty; it is counted for the whole
file whatever the window. Unknown events and extra fields are fine. An
unreadable directory or file fails with its path, and a directory with no
container directory under it fails with `no container directory in <dir>`.

Stats lines are grouped by `run_started` and sorted by `t` within each run.
Counters start at zero with every run, so a run adds what each counter grew by
between its last line before the window and its last line inside it; without a
line before the window there is no baseline to subtract. Uptime is the union of
`[t - uptime_seconds, t]` from every `daemon_exit` and `[run_started, t]` from
every stats line, using lines and events outside the window too and cut to the
window; a daemon still running counts to its last stats line, at most one stats
interval short. Restarts count `daemon_restart` events in the window and exits
count `daemon_exit` events by cause, clean stops included. The event counts in
the window are `hard_cap_reached`, `spill_start` episodes, `idle_shrink`,
`worktree_drop`, `stale_ram_removed` (with the bytes it removed),
`daemon_start_failed` and `fallback` by reason. Peak RAM is
per run the last `ram_peak_bytes` when it grew inside the window, otherwise the
largest `ram_bytes` inside it when the peak may be older than the window; the
row shows the largest run and the caps of the last line read, or `no stats`
when the window has none. Time over the soft cap is the growth of
`ram_over_soft_seconds`. A stats line written before `kernel_write_bytes`
existed lacks it and stays valid; a window with none recorded shows
`not recorded` for that row.

## Pruned options

The first version keeps the smallest design that the measurements support:

- **LRU only.** No other eviction policy; the RAM tier and the disk tier evict
  least recently used entries.
- **One admission rule.** Only entries whose body is under the configured
  `size_lt` threshold are written to disk; there are no age, hit, sharing or
  compound criteria.
- **Drop only on worktree removal.** The entries of a removed worktree that no
  other worktree uses are deleted; there is no demotion mode.
- **No compression.** Entries are stored as Go hands them over.
- **No pin lifetime.** A file is held only while a client, or the caller of a
  `go list -export`, runs; there is no expiry.
- **No trace.** There is no per-request tracing; the stats and events logs and
  the report are the observability.

## Caveats and limits

- Under `GOCACHEPROG` the daemon is on every build's path (no request timeout
  in the protocol, a failed put fails the `go` command). The client RPC timeout
  and fallback directory are what keep builds working when the daemon hangs or
  dies; a build then continues uncached rather than failing.
- Files printed by `go list -export` are held for the process that started `go
  list`, and only for it: not across a daemon restart, not when that `go list`
  ran without the daemon, not when the flag comes from `GOFLAGS`, and not after
  a shell or wrapper that started it has exited, such as the subshell of
  `$(go list -export ... | sort)`. Files printed by `go list -compiled` without
  `-export` are not held. A long-lived caller keeps its files, up to the RAM
  hard cap and beyond the disk cap, until it exits.
- Empty outputs and metadata files are outside the disk cap: only non-empty
  bodies count toward `GO_CACHE_DAEMON_DISK_MAX`, so many empty outputs can
  accumulate metadata past the cap.
- A large RAM tier under memory pressure is untested: swap never grew in any
  measurement run. The hard cap and the idle shrink bound what a container can
  hold, not what the host's memory pressure does.
- One tier shared across containers was not built; each container pays its own
  RAM cost, up to the hard cap (6 GB by default).
- Pass-through covers `go tool`, `go run` and `go generate` only. Other `go`
  commands are not unwrapped and keep going through the cache program, a
  `go tool` directive inside `go generate` or `go test` never reaches it, and
  the tool's own build and `go generate` still write Go's disk cache.
