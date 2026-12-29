# shellcheck shell=bash
# The detached snippets are intentionally single-quoted for later expansion.
# shellcheck disable=SC2016
# Session cleanup for harness-docker wrappers.
# Set HARNESS, then call: start_session_watchdog <container> <session_id> <parent_pid> <generation> [user]
# and after docker exec: run_session_cleanup <container> <session_id> <generation> [user]
# A launcher that is signalled calls stop_session_now first.
# Call reap_stale_sessions <container> [user] before starting a new session to
# sweep sessions whose host client died without cleanup (host crash/reboot, or
# a pre-fix watchdog that was killed together with the terminal).
#
# The watchdog monitors the parent PID. When it dies (terminal closed, host
# wrapper killed), the watchdog keeps retrying cleanup briefly so it can catch
# the session pidfile even when docker exec is still starting up. After any
# cleanup, if the container has no remaining sessions, the transient
# `claude daemon` is stopped so armed background tasks (pipeline monitors,
# detached agents) cannot keep re-invoking Claude with nobody attached.
# HARNESS_DOCKER_USER and HARNESS_DOCKER_SESSION_DEBUG_LOG are the only
# supported overrides; legacy per-harness overrides are intentionally omitted.

# Sourced by both bash and zsh (bin/ wrappers and the user's shell function),
# so the lib locates itself per-shell to derive the repo root for the log dir.
if [ -n "${ZSH_VERSION:-}" ]; then
  eval '_SESSION_CLEANUP_LIB_DIR="${${(%):-%x}:A:h}"'
else
  _SESSION_CLEANUP_LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi
_SESSION_CLEANUP_ROOT="$(cd "$_SESSION_CLEANUP_LIB_DIR/../.." && pwd)"

_session_pid_dir() {
  printf '%s' "${HARNESS_DOCKER_SESSION_PID_DIR:-/tmp}"
}

_session_pidfile() {
  printf '%s/%s-session-%s.pid' "$(_session_pid_dir)" "$HARNESS" "$1"
}

# Host-side pidfile of the watchdog itself, so a normal session exit can stop
# the watchdog instead of leaving it polling a dead (or recycled) parent PID.
_watchdog_pidfile() {
  printf '/tmp/harness-docker-watchdog-%s-%s.pid' "$1" "$2"
}

_session_heartbeat_file() {
  printf '%s/%s/%s.hb' "$_GENERATIONS_DIR" "$1" "$2"
}

# Creating or refreshing a heartbeat races another process pruning the same
# per-generation directory: that directory is empty between this mkdir and
# the touch, so a cleanup ending or reaping another session can rmdir it and
# the touch then fails with ENOENT. A cleanup only removes an empty
# directory, so a successful mkdir+touch pair cannot lose the file after
# the fact; recreate the directory and retry a few times instead. Kept
# bounded so a persistent failure still surfaces to the caller.
_create_heartbeat_file() {
  local file="$1"
  local -i tries=5
  while ((tries--)); do
    if mkdir -p "$(dirname "$file")" && touch "$file"; then return 0; fi
  done
  return 1
}

_remove_session_heartbeat() {
  local generation="$1" session_id="$2" heartbeat
  heartbeat=$(_session_heartbeat_file "$generation" "$session_id")
  rm -f "$heartbeat"
  rmdir "$(dirname "$heartbeat")" 2>/dev/null || true
}

_session_debug_log_file() {
  printf '%s' "${HARNESS_DOCKER_SESSION_DEBUG_LOG:-$_SESSION_CLEANUP_ROOT/config/logs/session-debug.log}"
}

# Best-effort: this also runs inside the container, where the repo path may
# not be mounted — a debug log must never break session startup/cleanup.
_session_debug_log() {
  local message="$1" log_file
  log_file=$(_session_debug_log_file)
  mkdir -p "$(dirname "$log_file")" 2>/dev/null || return 0
  printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$message" >> "$log_file" 2>/dev/null || true
}

_container_user() {
  printf '%s' "${1:-${HARNESS_DOCKER_USER:-$(whoami)}}"
}

# Whether a session end report fd number may be closed in a child: digits
# only, at most three of them, and 3 or more. Below that it would close
# stdin, stdout or stderr instead.
_report_fd_closeable() {
  local fd="$1"
  case "$fd" in ''|*[!0-9]*) return 1 ;; esac
  ((${#fd} <= 3)) || return 1
  fd=${fd#"${fd%%[!0]*}"}
  case "$fd" in ''|1|2) return 1 ;; esac
  return 0
}

# `docker exec` for a launcher session: with HARNESS_DOCKER_SESSION_END_FD set
# to a usable fd, that fd is closed in the docker client, so neither the
# session in the container nor a lingering client can write to, or keep open,
# the report consumer's pipe; the consumer sees EOF when the launcher exits.
_container_exec() {
  if _report_fd_closeable "${HARNESS_DOCKER_SESSION_END_FD:-}"; then
    eval "docker \"\$@\" $HARNESS_DOCKER_SESSION_END_FD>&-"
  else
    docker "$@"
  fi
}

# Like _container_exec, for the one session `docker exec` a launcher starts in
# the background: it replaces the already-backgrounded subshell with the docker
# client itself, so the launcher's exec pid and signal behavior are unchanged.
# The fd is closed by a statement of its own, never as `exec docker ... N>&-`:
# bash 3.2 (macOS /bin/bash) saves the closed fd as a copy on a higher number
# when a redirection is attached to `exec`, and that copy leaks into the docker
# client and the session, which would keep the report pipe open.
_container_exec_bg() {
  if _report_fd_closeable "${HARNESS_DOCKER_SESSION_END_FD:-}"; then
    eval "exec $HARNESS_DOCKER_SESSION_END_FD>&-"
    exec docker "$@"
  else
    exec docker "$@"
  fi
}

# Runs inside the container. Stops the transient claude daemon when nothing is
# left that could legitimately own background work: no session pidfiles and no
# claude process attached to a terminal. Prints "daemon_stopped" when it acted.
_IDLE_STOP_SNIPPET='
session_pid_dir="$1"
set -- "$session_pid_dir"/*-session-*.pid
[ -e "$1" ] && exit 0
ps -eo tty,args 2>/dev/null | grep "pts/" | grep -q claude && exit 0
claude daemon stop --any >/dev/null 2>&1
echo daemon_stopped
'

# Spawn a backgrounded process fully detached from the calling shell: own
# session, no controlling tty, stdio on /dev/null. macOS does not ship
# setsid(1), so fall back through python3 → perl → nohup.
#
# The python/perl branches double-fork before setsid: when the caller is an
# interactive shell with job control (the `c` zsh function), a background job
# is created as its own process-group leader, and setsid() always fails with
# EPERM for a group leader. Swallowing that failure leaves the child inside
# the terminal's session, where zsh HUP-kills it together with the closing
# window — exactly when the watchdog is needed. util-linux setsid(1) forks on
# its own in that case; the nohup fallback cannot detach and is best-effort.
#
# Usage: _spawn_detached <bash_script> [args...]
# Inside <bash_script>, positional args start at $1 (with $0 being "sh").
_spawn_detached() {
  local script="$1" prefix="" fd
  shift
  if _report_fd_closeable "${HARNESS_DOCKER_SESSION_END_FD:-}"; then
    fd="$HARNESS_DOCKER_SESSION_END_FD"
    prefix="eval \"exec $fd>&-\" 2>/dev/null || :
"
  fi
  if command -v setsid >/dev/null 2>&1; then
    setsid bash -c "$prefix$script" sh "$@" >/dev/null 2>&1 </dev/null &
  elif command -v python3 >/dev/null 2>&1; then
    python3 -c '
import os, sys
if os.fork() > 0:
    os._exit(0)
os.setsid()
os.execvp("bash", ["bash", "-c", sys.argv[1], "sh"] + sys.argv[2:])
' "$prefix$script" "$@" >/dev/null 2>&1 </dev/null &
  elif command -v perl >/dev/null 2>&1; then
    perl -e '
use POSIX qw(setsid);
exit 0 if fork();
setsid();
exec("bash", "-c", $ARGV[0], "sh", @ARGV[1..$#ARGV]);
' "$prefix$script" "$@" >/dev/null 2>&1 </dev/null &
  else
    nohup bash -c "$prefix$script" sh "$@" >/dev/null 2>&1 </dev/null &
  fi
}

start_session_watchdog() {
  local container="$1" session_id="$2" parent_pid="$3" generation="$4" user pidfile watchdog_pidfile heartbeat_file log_file parent_start
  _valid_generation "$generation" || return 1
  user=$(_container_user "${5:-}")
  pidfile=$(_session_pidfile "$session_id")
  watchdog_pidfile=$(_watchdog_pidfile "$HARNESS" "$session_id")
  heartbeat_file=$(_session_heartbeat_file "$generation" "$session_id")
  _create_heartbeat_file "$heartbeat_file"
  # The watchdog is fully detached, so resolve the path and create the log
  # dir up front; its own appends stay best-effort (stderr is /dev/null).
  log_file=$(_session_debug_log_file)
  mkdir -p "$(dirname "$log_file")" 2>/dev/null || true
  # Parent identity is PID + start time: a bare `kill -0 $pid` waits forever
  # when the PID is recycled by an unrelated process after the shell exits.
  parent_start=$(ps -o lstart= -p "$parent_pid" 2>/dev/null)
  _session_debug_log "start_watchdog session=$session_id parent_pid=$parent_pid container=$container pidfile=$pidfile"
  _spawn_detached '
    parent_pid="$1"
    container="$2"
    pidfile="$3"
    log_file="$4"
    parent_start="$5"
    watchdog_pidfile="$6"
    user="$7"
    idle_stop_snippet="$8"
    genlib="$9"
    heartbeat_file="${10}"
    heartbeat_interval="${11}"
    echo $$ > "$watchdog_pidfile"
    cleanup_heartbeat() {
      rm -f "$heartbeat_file"
      rmdir "$(dirname "$heartbeat_file")" 2>/dev/null || true
    }
    trap "cleanup_heartbeat; rm -f \$watchdog_pidfile" EXIT
    trap "exit 0" HUP INT TERM
    log() {
      printf "%s %s\n" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" >> "$log_file"
    }
    log "watchdog_spawned session_pidfile=$pidfile parent_pid=$parent_pid container=$container"
    while [ -n "$parent_start" ] && [ "$(ps -o lstart= -p "$parent_pid" 2>/dev/null)" = "$parent_start" ]; do
      sleep "$heartbeat_interval"
      [ "$(ps -o lstart= -p "$parent_pid" 2>/dev/null)" = "$parent_start" ] || break
      # A concurrent cleanup can prune the generation directory between the
      # mkdir and the touch here too; recreate it and retry (best-effort).
      for _heartbeat_try in 1 2 3 4 5; do
        mkdir -p "$(dirname "$heartbeat_file")" && touch "$heartbeat_file" && break
      done
    done
    cleanup_heartbeat
    log "watchdog_parent_dead parent_pid=$parent_pid"
    for ((attempt = 0; attempt < 20; attempt++)); do
      result=$(docker exec "$container" sh -c '"'"'
        f="$1"
        [ -f "$f" ] || { echo "pidfile_missing"; exit 1; }
        pid=$(cat "$f")
        echo "pidfile_found pid=$pid"
        kill -HUP "$pid" 2>/dev/null
        # The wrapper removes the pidfile on HUP too; busybox rm -f exits 1 when
        # the file vanishes between its stat and unlink, which is not a failure.
        rm -f "$f" 2>/dev/null || :
        exit 0
      '"'"' sh "$pidfile" 2>/dev/null)
      status=$?
      log "watchdog_attempt attempt=$attempt status=$status result=${result:-none}"
      if [ "$status" -eq 0 ]; then
        log "watchdog_cleanup_succeeded attempt=$attempt"
        stopped=$(docker exec -u "$user" "$container" sh -c "$idle_stop_snippet" sh "$(dirname "$pidfile")" 2>/dev/null)
        [ -n "$stopped" ] && log "watchdog_daemon_stopped_idle"
        if [ -f "$genlib" ]; then
          ( . "$genlib" && reap_retired_generations ) >/dev/null 2>&1 \
            && log "watchdog_reaped_retired_generations" || true
        fi
        exit 0
      fi
      sleep 0.25
    done
    log "watchdog_cleanup_gave_up pidfile=$pidfile"
    if [ -f "$genlib" ]; then
      ( . "$genlib" && reap_retired_generations ) >/dev/null 2>&1 \
        && log "watchdog_reaped_retired_generations" || true
    fi
  ' "$parent_pid" "$container" "$pidfile" "$log_file" "$parent_start" "$watchdog_pidfile" "$user" "$_IDLE_STOP_SNIPPET" "$_SESSION_CLEANUP_LIB_DIR/generations.sh" "$heartbeat_file" "$_SESSION_HEARTBEAT_INTERVAL_SECONDS"
}

# Reaping a retired generation can run a slow `docker compose down`, so every
# launcher leaves that work to a detached child after its session cleanup.
run_session_cleanup() {
  local container="$1" session_id="$2" generation="$3" user
  user=$(_container_user "${4:-}")
  _session_debug_log "run_session_cleanup session_id=$session_id"
  _do_session_cleanup "$container" "$session_id" || true
  _remove_session_heartbeat "$generation" "$session_id"
  _kill_watchdog "$HARNESS" "$session_id"
  _stop_daemon_if_idle "$container" "$user"
  # A blue-green rebuild may have retired this session's generation. Reap
  # only after the pidfile is gone, and never let orchestration affect teardown.
  if [ -f "$_SESSION_CLEANUP_LIB_DIR/generations.sh" ]; then
    _spawn_detached '. "$1" && reap_retired_generations' "$_SESSION_CLEANUP_LIB_DIR/generations.sh"
  fi
}

_do_session_cleanup() {
  local container="$1" session_id="$2" pidfile result status
  pidfile=$(_session_pidfile "$session_id")
  result=$(_container_exec exec "$container" sh -c '
    f="$1"
    [ -f "$f" ] || { echo "pidfile_missing"; exit 1; }
    pid=$(cat "$f")
    echo "pidfile_found pid=$pid"
    kill -HUP "$pid" 2>/dev/null
    # The wrapper trap can remove the file first; busybox rm -f exits 1 on
    # that race, which says nothing about the cleanup.
    rm -f "$f" 2>/dev/null || :
  ' sh "$pidfile" 2>/dev/null)
  status=$?
  _session_debug_log "_do_session_cleanup session_id=$session_id status=$status result=${result:-none}"
  return "$status"
}

# Ends the session now and returns once its in-container wrapper is gone, for a
# launcher that was told to stop. `docker exec` does not forward signals, and the
# watchdog would only notice the dead launcher at its next heartbeat. Waits up to
# <timeout> seconds after the HUP, then kills the wrapper's process group, which
# holds only that session: the wrapper leads a group of its own, made with setsid
# when a non-TTY `docker exec` started it (see harness-session.sh). A session that
# has not written its pidfile yet is cancelled instead: the marker written first
# makes the wrapper exit before it starts the harness (see harness-session.sh).
# It runs as the session's user, so that the wrapper can remove the marker.
# It succeeds only when the stop is confirmed: the wrapper stopped, was killed
# and is verified gone, or never started. A wrapper that is still alive after the
# KILL, or a `docker exec` that fails, is a failure the caller may retry.
# The result string it prints (`stopped pid=…`, `killed pid=…`, `alive pid=…`,
# or `cancelled_before_start`) is also left in `_stop_session_now_result`
# for the caller.
# Usage: stop_session_now <container> <session_id> <user> [timeout_seconds]
stop_session_now() {
  local container="$1" session_id="$2" user="$3" timeout="${4:-5}" pidfile result status
  pidfile=$(_session_pidfile "$session_id")
  result=$(_container_exec exec -u "$user" "$container" sh -c '
    f="$1"; ticks=$(($2 * 10)); cancel="${1%.pid}.cancelled"
    mkdir -p "${1%/*}" && : > "$cancel" || exit 1
    [ -f "$f" ] || { echo "cancelled_before_start"; exit 0; }
    pid=$(cat "$f")
    # A zombie still has a /proc entry; it no longer runs anything.
    alive() {
      [ -d /proc/self ] || { kill -0 "$1" 2>/dev/null; return; }
      state=$(sed "s/.*) //" "/proc/$1/stat" 2>/dev/null | cut -c1)
      [ -n "$state" ] && [ "$state" != Z ]
    }
    kill -HUP "$pid" 2>/dev/null
    while [ "$ticks" -gt 0 ] && alive "$pid"; do sleep 0.1; ticks=$((ticks - 1)); done
    if alive "$pid"; then
      kill -KILL -"$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null
      ticks=20
      while [ "$ticks" -gt 0 ] && alive "$pid"; do sleep 0.1; ticks=$((ticks - 1)); done
      alive "$pid" && { echo "alive pid=$pid"; exit 1; }
      echo "killed pid=$pid"
    else
      echo "stopped pid=$pid"
    fi
    # The wrapper trap removes the pidfile on the HUP too; busybox rm -f
    # exits 1 when its unlink loses that race, which must not fail the stop.
    rm -f "$f" "$cancel" 2>/dev/null || :
  ' sh "$pidfile" "$timeout" 2>/dev/null)
  status=$?
  # The result is also left in _stop_session_now_result, so the caller can map
  # what happened to the session without parsing the debug log.
  _stop_session_now_result="$result"
  _session_debug_log "stop_session_now session_id=$session_id status=$status result=${result:-none}"
  return "$status"
}

# The watchdog is only needed while its session lives; kill it on normal exit
# so it does not linger polling a dead (or recycled) parent PID.
_kill_watchdog() {
  local watchdog_pidfile pid
  watchdog_pidfile=$(_watchdog_pidfile "$1" "$2")
  [ -f "$watchdog_pidfile" ] || return 0
  pid=$(cat "$watchdog_pidfile" 2>/dev/null)
  [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  rm -f "$watchdog_pidfile"
  return 0
}

_stop_daemon_if_idle() {
  local container="$1" user="$2" stopped session_pid_dir
  session_pid_dir=$(_session_pid_dir)
  stopped=$(_container_exec exec -u "$user" "$container" sh -c "$_IDLE_STOP_SNIPPET" sh "$session_pid_dir" 2>/dev/null) || true
  [ -n "$stopped" ] && _session_debug_log "daemon_stopped_idle container=$container"
  return 0
}

# Whether any generation holds a heartbeat for this session that is younger
# than the stale limit. Heartbeats live in the checkout, which the container
# mounts at the same path, so they show sessions started by a launcher in
# another process namespace (one running inside the sandbox) that pgrep on
# this side cannot see.
_session_heartbeat_file_fresh() {
  local heartbeat="$1" now="$2" mtime
  mtime=$(stat -f '%m' "$heartbeat" 2>/dev/null) || mtime=""
  if [[ ! "$mtime" =~ ^[0-9]+$ ]]; then
    mtime=$(stat -c '%Y' "$heartbeat" 2>/dev/null) || return 0
  fi
  [[ "$mtime" =~ ^[0-9]+$ ]] || return 0
  if [ $((now - mtime)) -lt "${_SESSION_HEARTBEAT_STALE_AFTER_SECONDS:-60}" ]; then
    echo fresh
  fi
}

_session_heartbeat_fresh() {
  local session_id="$1" heartbeat now fresh
  [ -n "${_GENERATIONS_DIR:-}" ] && [ -d "$_GENERATIONS_DIR" ] || return 1
  now=$(date +%s)
  # find, not a glob: this file is also sourced by zsh, where a glob without a
  # match is an error.
  # The answer is the loop's output, not the pipeline's status, so pipefail in
  # the caller cannot turn a fresh heartbeat into a stale one.
  fresh=$(find "$_GENERATIONS_DIR" -mindepth 2 -maxdepth 2 -name "$session_id.hb" 2>/dev/null \
    | while IFS= read -r heartbeat; do
        _session_heartbeat_file_fresh "$heartbeat" "$now"
      done) || true
  [ -n "$fresh" ]
}

# Whether a session's host side is gone: no host process carries its session
# variable and it has no live heartbeat.
# Usage: _session_is_stale <harness> <session_id>
_session_is_stale() {
  local session_env
  session_env=$(printf '%s_SESSION_ID' "$1" | tr '[:lower:]' '[:upper:]')
  pgrep -f "$session_env=$2" >/dev/null 2>&1 && return 1
  _session_heartbeat_fresh "$2" && return 1
  return 0
}

# Sweep sessions whose host side is gone. Every session writes
# <session-dir>/<harness>-session-<id>.pid inside the container, and every live host
# client is a `docker exec` process carrying <HARNESS>_SESSION_ID=<id> on its
# command line — a pidfile without a matching host process is an orphan whose
# watchdog never fired. A session with a live heartbeat is never reaped: its
# launcher may run where pgrep cannot see it.
reap_stale_sessions() {
  local container="$1" user pidfiles pidfile filename session_harness session_id session_pid_dir
  # Host-only: inside the container pgrep cannot see the host clients (the
  # session id is env there, not argv), so every session would look stale.
  if [ -f /.dockerenv ]; then
    _session_debug_log "reap_skipped_inside_container"
    return 0
  fi
  user=$(_container_user "${2:-}")
  session_pid_dir=$(_session_pid_dir)
  pidfiles=$(_container_exec exec "$container" sh -c 'ls "$1"/*-session-*.pid 2>/dev/null' sh "$session_pid_dir") || true
  # Not a for-loop: this file is sourced by both bash and zsh, and zsh does
  # not word-split unquoted expansions.
  printf '%s\n' "$pidfiles" | while IFS= read -r pidfile; do
    [ -n "$pidfile" ] || continue
    filename="${pidfile#"$session_pid_dir"/}"
    session_harness="${filename%%-session-*}"
    session_id="${filename#*-session-}"
    session_id="${session_id%.pid}"
    _session_is_stale "$session_harness" "$session_id" || continue
    _session_debug_log "reap_stale_session harness=$session_harness session_id=$session_id"
    _container_exec exec "$container" sh -c '
      f="$1"
      [ -f "$f" ] || exit 0
      pid=$(cat "$f")
      kill -HUP "$pid" 2>/dev/null
      rm -f "$f"
    ' sh "$pidfile" >/dev/null 2>&1 || true
    _kill_watchdog "$session_harness" "$session_id"
  done
  _stop_daemon_if_idle "$container" "$user"
}
