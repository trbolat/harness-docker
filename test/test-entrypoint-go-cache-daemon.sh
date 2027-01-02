#!/bin/bash
# Regression tests for the entrypoint's Go build cache daemon hook
# (scripts/go-cache-daemon-entrypoint.sh): a plain `docker run` without
# GO_CACHE_DAEMON must still start, the daemon is validated in the foreground
# and started in the background with exactly the flags built from the
# variables, a missing variable fails naming it, and a failing --check fails
# the start. The daemon, gosu and install are stubbed.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"

PASS=0
FAIL=0
ok()   { echo "  PASS: $1"; PASS=$((PASS+1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL+1)); }

TMP_ROOT=$(mktemp -d)
trap 'rm -rf "$TMP_ROOT"' EXIT
HELPER="$ROOT/scripts/go-cache-daemon-entrypoint.sh"

FAKE_BIN="$TMP_ROOT/bin"
GOSU_LOG="$TMP_ROOT/gosu.log"
DAEMON_LOG="$TMP_ROOT/daemon.log"
INSTALL_LOG="$TMP_ROOT/install.log"
mkdir -p "$FAKE_BIN"

# A fake gosu records each daemon invocation with the arguments it would run
# and hands the call to the stub binary, like the real gosu hands it to the
# host user. The stub binary records the same invocation and can fail the
# foreground --check.
cat > "$FAKE_BIN/gosu" <<GOSU
#!/bin/bash
set -euo pipefail
shift # drop the user
if [[ "\${1:-}" == "/usr/local/bin/go-cache-daemon" ]]; then
  shift # drop the binary
  printf '%s\n' "\$*" >> "$GOSU_LOG"
  exec "\$FAKE_DAEMON" "\$@"
fi
# The container command: run it as the host user would.
exec "\$@"
GOSU
chmod +x "$FAKE_BIN/gosu"

# install is stubbed so the test never creates /tmp/go-cache-daemon on the
# machine running it; the arguments it would receive are recorded instead.
cat > "$FAKE_BIN/install" <<'INSTALL'
#!/bin/bash
printf '%s\n' "$*" >> "$INSTALL_LOG"
INSTALL
chmod +x "$FAKE_BIN/install"

# stat reports tmpfs unless a test asks for another filesystem type, so the
# start check runs the same on a host whose /tmp is not a tmpfs.
cat > "$FAKE_BIN/stat" <<'STAT'
#!/bin/bash
printf '%s\n' "${FAKE_FS_TYPE:-tmpfs}"
STAT
chmod +x "$FAKE_BIN/stat"

cat > "$FAKE_BIN/go-cache-daemon" <<'DAEMON'
#!/bin/bash
set -euo pipefail
printf '%s\n' "$*" >> "$DAEMON_LOG"
if [[ "${1:-}" == supervise && "${2:-}" == --check && "${FAKE_CHECK_FAIL:-}" == 1 ]]; then
  echo "go-cache-daemon: invalid value for --disk-max" >&2
  exit 1
fi
if [[ "${1:-}" == client && "${2:-}" == --check && "${FAKE_CLIENT_CHECK_FAIL:-}" == 1 ]]; then
  echo "go-cache-daemon: invalid value \"10\" for flag -rpc-timeout: invalid duration \"10\"" >&2
  exit 1
fi
if [[ "${1:-}" == supervise && "${2:-}" != --check && "${FAKE_SUPERVISOR_HOLD:-}" == 1 ]]; then
  # Stands in for the supervisor: it stays until SIGTERM, then spends
  # FAKE_FLUSH_SECONDS finishing the daemon's shutdown flush. It marks itself
  # ready only after the trap is in place, so a test's signal cannot race it.
  trap 'sleep "${FAKE_FLUSH_SECONDS:-0}"; printf "%s\n" flushed >> "$DAEMON_LOG"; exit 0' TERM
  if [[ -n "${FAKE_READY_FILE:-}" ]]; then printf '%s\n' ready > "$FAKE_READY_FILE"; fi
  while true; do sleep 0.05; done
fi
DAEMON
chmod +x "$FAKE_BIN/go-cache-daemon"

# The daemon environment the compose override sets, with test paths for the
# directories so nothing touches the host.
daemon_settings=(
  GO_CACHE_DAEMON=yes
  GO_CACHE_DAEMON_SOCKET="$TMP_ROOT/daemon.sock"
  GO_CACHE_DAEMON_RAM_DIR="$TMP_ROOT/ram"
  GO_CACHE_DAEMON_RAM_SOFT_MAX=4GB
  GO_CACHE_DAEMON_RAM_HARD_MAX=6GB
  GO_CACHE_DAEMON_DISK_DIR="$TMP_ROOT/disk"
  GO_CACHE_DAEMON_DISK_MAX=20GB
  GO_CACHE_DAEMON_ADMIT=size_lt:1MB
  GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT=true
  GO_CACHE_DAEMON_WATCH_WORKTREES=10s
  GO_CACHE_DAEMON_IDLE_SHRINK=30m
  GO_CACHE_DAEMON_STATS_INTERVAL=60s
  GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN=true
  GO_CACHE_DAEMON_LOG_DIR="$TMP_ROOT/log"
  GO_CACHE_DAEMON_FALLBACK_DIR="$TMP_ROOT/fallback"
  GO_CACHE_DAEMON_RPC_TIMEOUT=10s
)

# The hook runs in a clean environment: the compose setup exports these
# variables into this test's own environment, and an inherited value would mask
# a missing-variable failure. errexit is explicit because a subshell would
# ignore it inside an if condition.
unset_args=()
for kv in "${daemon_settings[@]}"; do unset_args+=(-u "${kv%%=*}"); done

run_hook() { # [VAR=value ...]
  : > "$GOSU_LOG"; : > "$DAEMON_LOG"; : > "$INSTALL_LOG"
  env "${unset_args[@]}" PATH="$FAKE_BIN:$PATH" HOST_USER=tester \
    GOSU_LOG="$GOSU_LOG" DAEMON_LOG="$DAEMON_LOG" INSTALL_LOG="$INSTALL_LOG" \
    FAKE_DAEMON="$FAKE_BIN/go-cache-daemon" "$@" \
    bash -euo pipefail -c '. "$1"; wait' _ "$HELPER"
}

# Sources the hook with the daemon on and runs the command through the
# entrypoint's go_cache_daemon_run_command, with the fake supervisor held open until
# it gets SIGTERM.
run_lifecycle() { # command...
  : > "$GOSU_LOG"; : > "$DAEMON_LOG"; : > "$INSTALL_LOG"
  env "${unset_args[@]}" PATH="$FAKE_BIN:$PATH" HOST_USER=tester \
    GOSU_LOG="$GOSU_LOG" DAEMON_LOG="$DAEMON_LOG" INSTALL_LOG="$INSTALL_LOG" \
    FAKE_DAEMON="$FAKE_BIN/go-cache-daemon" FAKE_SUPERVISOR_HOLD=1 \
    "${daemon_settings[@]}" \
    bash -euo pipefail -c '. "$1"; shift; go_cache_daemon_run_command "$@"' _ "$HELPER" "$@"
}

echo
echo "entrypoint Go build cache daemon hook"

err="$TMP_ROOT/hook.err"

# No GO_CACHE_DAEMON: the hook is a silent no-op, so the entrypoint reaches its
# exec and the container starts without the daemon.
if run_hook 2> "$err" && [[ ! -s "$err" ]] \
   && [[ ! -s "$GOSU_LOG" && ! -s "$DAEMON_LOG" && ! -s "$INSTALL_LOG" ]]; then
  ok "unset GO_CACHE_DAEMON: silent no-op, no gosu or install call"
else
  fail "unset GO_CACHE_DAEMON: silent no-op, no gosu or install call (stderr: $(cat "$err"))"
fi

# An empty or no GO_CACHE_DAEMON is the same no-op.
for value in '' no; do
  if run_hook "GO_CACHE_DAEMON=$value" 2> "$err" && [[ ! -s "$err" ]] \
     && [[ ! -s "$GOSU_LOG" && ! -s "$DAEMON_LOG" && ! -s "$INSTALL_LOG" ]]; then
    ok "GO_CACHE_DAEMON='$value': silent no-op"
  else
    fail "GO_CACHE_DAEMON='$value': silent no-op (stderr: $(cat "$err"))"
  fi
done

expected_flags="--socket $TMP_ROOT/daemon.sock --ram-dir $TMP_ROOT/ram --ram-max 4GB --ram-hard-max 6GB --disk-dir $TMP_ROOT/disk --disk-max 20GB --admit size_lt:1MB --promote-on-disk-hit=true --watch-worktrees 10s --idle-shrink 30m --stats-interval 60s --flush-on-shutdown=true --fallback-dir $TMP_ROOT/fallback --log-dir $TMP_ROOT/log"
expected_client_flags="--socket $TMP_ROOT/daemon.sock --fallback-dir $TMP_ROOT/fallback --rpc-timeout 10s --log-dir $TMP_ROOT/log"

# With the daemon on: directories are created for the host user, the settings
# are checked in the foreground and the supervisor starts in the background,
# both with exactly the flags built from the variables.
if run_hook "${daemon_settings[@]}" 2> "$err"; then
  ok "daemon on: hook succeeds"
else
  fail "daemon on: hook succeeds (stderr: $(cat "$err"))"
fi
printf '%s\n%s\n%s\n' "supervise --check $expected_flags" "client --check $expected_client_flags" "supervise $expected_flags" > "$TMP_ROOT/expected-calls"
if diff -u "$TMP_ROOT/expected-calls" "$GOSU_LOG" > "$TMP_ROOT/calls.diff" \
   && diff -u "$TMP_ROOT/expected-calls" "$DAEMON_LOG" > "$TMP_ROOT/daemon.diff"; then
  ok "daemon on: supervise --check, client --check then supervise with exactly the flags from the variables"
else
  fail "daemon on: supervise --check, client --check then supervise with exactly the flags from the variables"
  cat "$TMP_ROOT/calls.diff" "$TMP_ROOT/daemon.diff" >&2
fi
printf '%s\n' "-d -o tester -g tester /tmp/go-cache-daemon $TMP_ROOT/ram $TMP_ROOT/fallback $TMP_ROOT/disk $TMP_ROOT/log" > "$TMP_ROOT/expected-install"
if diff -u "$TMP_ROOT/expected-install" "$INSTALL_LOG" > "$TMP_ROOT/install.diff"; then
  ok "daemon on: install creates the state directories owned by the host user"
else
  fail "daemon on: install creates the state directories owned by the host user"
  cat "$TMP_ROOT/install.diff" >&2
fi

# A missing variable fails the start with a message naming it, before any gosu
# or install call.
for missing in GO_CACHE_DAEMON_SOCKET GO_CACHE_DAEMON_RAM_DIR GO_CACHE_DAEMON_RAM_SOFT_MAX \
               GO_CACHE_DAEMON_RAM_HARD_MAX GO_CACHE_DAEMON_DISK_DIR GO_CACHE_DAEMON_DISK_MAX \
               GO_CACHE_DAEMON_ADMIT GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT \
               GO_CACHE_DAEMON_WATCH_WORKTREES GO_CACHE_DAEMON_IDLE_SHRINK \
               GO_CACHE_DAEMON_STATS_INTERVAL GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN \
               GO_CACHE_DAEMON_LOG_DIR GO_CACHE_DAEMON_FALLBACK_DIR GO_CACHE_DAEMON_RPC_TIMEOUT; do
  filtered=()
  for kv in "${daemon_settings[@]}"; do
    [[ "${kv%%=*}" == "$missing" ]] || filtered+=("$kv")
  done
  if out=$(run_hook "${filtered[@]}" 2>&1); then
    fail "missing $missing: hook fails"
  elif grep -Fq "$missing" <<< "$out" \
       && [[ ! -s "$GOSU_LOG" && ! -s "$DAEMON_LOG" && ! -s "$INSTALL_LOG" ]]; then
    ok "missing $missing: hook fails naming the variable, nothing started"
  else
    fail "missing $missing: hook fails naming the variable, nothing started (output: $out)"
  fi
done

# The RAM directory must be on a tmpfs; anything else fails before any
# directory is created or anything starts.
if out=$(run_hook "${daemon_settings[@]}" FAKE_FS_TYPE=ext4 2>&1); then
  fail "RAM directory off a tmpfs: hook fails"
elif grep -Fq 'not a tmpfs' <<< "$out" \
     && [[ ! -s "$GOSU_LOG" && ! -s "$DAEMON_LOG" && ! -s "$INSTALL_LOG" ]]; then
  ok "RAM directory off a tmpfs: hook refuses it before creating or starting anything"
else
  fail "RAM directory off a tmpfs: hook refuses it before creating or starting anything (output: $out)"
fi

# A failing foreground check fails the start (fail-closed) and starts no
# supervisor.
if out=$(run_hook "${daemon_settings[@]}" FAKE_CHECK_FAIL=1 2>&1); then
  fail "failing --check: hook fails"
elif grep -Fq 'go-cache-daemon: invalid value for --disk-max' <<< "$out" \
     && printf '%s\n' "supervise --check $expected_flags" > "$TMP_ROOT/expected-check" \
     && diff -u "$TMP_ROOT/expected-check" "$GOSU_LOG" > "$TMP_ROOT/check.diff"; then
  ok "failing --check: hook fails on the check, no supervisor started"
else
  fail "failing --check: hook fails on the check, no supervisor started (output: $out)"
fi

# A failing client check fails the start as well, with no supervisor started.
if out=$(run_hook "${daemon_settings[@]}" FAKE_CLIENT_CHECK_FAIL=1 2>&1); then
  fail "failing client --check: hook fails"
elif grep -Fq 'invalid duration "10"' <<< "$out" \
     && printf '%s\n%s\n' "supervise --check $expected_flags" "client --check $expected_client_flags" > "$TMP_ROOT/expected-client-check" \
     && diff -u "$TMP_ROOT/expected-client-check" "$GOSU_LOG" > "$TMP_ROOT/client-check.diff"; then
  ok "failing client --check: hook fails on the check, no supervisor started"
else
  fail "failing client --check: hook fails on the check, no supervisor started (output: $out)"
fi

# The command's status is the entrypoint's status, and the supervisor is told
# to stop and waited for even when the command ended on its own.
: > "$DAEMON_LOG"
lifecycle_status=0
run_lifecycle bash -c 'sleep 0.2; exit 7' || lifecycle_status=$?
if [[ $lifecycle_status -eq 7 ]] && grep -Fxq flushed "$DAEMON_LOG" \
   && grep -q '^supervise --' "$DAEMON_LOG"; then
  ok "lifecycle: exits with the command's status after stopping the supervisor"
else
  fail "lifecycle: exits with the command's status after stopping the supervisor (status $lifecycle_status)"
fi

# On a group TERM the entrypoint waits for the supervisor's slow flush before
# returning the command's status.
: > "$DAEMON_LOG"
if env "${unset_args[@]}" PATH="$FAKE_BIN:$PATH" HOST_USER=tester \
    GOSU_LOG="$GOSU_LOG" DAEMON_LOG="$DAEMON_LOG" INSTALL_LOG="$INSTALL_LOG" \
    FAKE_DAEMON="$FAKE_BIN/go-cache-daemon" FAKE_SUPERVISOR_HOLD=1 FAKE_FLUSH_SECONDS=0.6 \
    FAKE_READY_FILE="$TMP_ROOT/supervisor-ready" \
    "${daemon_settings[@]}" \
    python3 - "$HELPER" > "$TMP_ROOT/lifecycle.out" 2>&1 <<'PY'
import os, signal, subprocess, sys, time
helper = sys.argv[1]
script = '. "$1"; shift; go_cache_daemon_run_command "$@"'
ready_path = os.environ["FAKE_READY_FILE"]
if os.path.exists(ready_path):
    os.unlink(ready_path)
proc = subprocess.Popen(
    ["bash", "-euo", "pipefail", "-c", script, "_", helper, "sleep", "1000"],
    start_new_session=True,
)
log_path = os.environ["DAEMON_LOG"]
deadline = time.time() + 5
while time.time() < deadline:
    if os.path.exists(ready_path):
        break
    time.sleep(0.01)
else:
    raise SystemExit("supervisor did not become ready")
os.killpg(proc.pid, signal.SIGTERM)
started = time.time()
status = proc.wait(10)
elapsed = time.time() - started
log = open(log_path).read()
assert status == 143, status
assert elapsed >= 0.5, elapsed
assert "flushed" in log, log
PY
then
  ok "lifecycle: a group TERM waits for the supervisor's flush before exiting"
else
  fail "lifecycle: a group TERM waits for the supervisor's flush before exiting ($(cat "$TMP_ROOT/lifecycle.out"))"
fi

# A command that traps TERM and exits with its own code keeps that status when
# docker stop signals the whole group; repeat enough runs to catch the wait
# interruption race.
: > "$DAEMON_LOG"
if env "${unset_args[@]}" PATH="$FAKE_BIN:$PATH" HOST_USER=tester \
    GOSU_LOG="$GOSU_LOG" DAEMON_LOG="$DAEMON_LOG" INSTALL_LOG="$INSTALL_LOG" \
    FAKE_DAEMON="$FAKE_BIN/go-cache-daemon" FAKE_SUPERVISOR_HOLD=1 \
    FAKE_READY_FILE="$TMP_ROOT/supervisor-ready" \
    "${daemon_settings[@]}" \
    python3 - "$HELPER" > "$TMP_ROOT/lifecycle-status.out" 2>&1 <<'PY'
import os, signal, subprocess, sys, time
helper = sys.argv[1]
script = '. "$1"; shift; go_cache_daemon_run_command "$@"'
ready_path = os.environ["FAKE_READY_FILE"]
command_ready = os.path.join(os.path.dirname(ready_path), "command-ready")
child_env = dict(os.environ, COMMAND_READY_FILE=command_ready)
seen = {}
for _ in range(40):
    for path in (ready_path, command_ready):
        if os.path.exists(path):
            os.unlink(path)
    proc = subprocess.Popen(
        ["bash", "-euo", "pipefail", "-c", script, "_", helper, "bash", "-c",
         "trap 'exit 3' TERM; : > \"$COMMAND_READY_FILE\"; while :; do read -t 0.01 <> <(:) || :; done"],
        start_new_session=True,
        env=child_env,
    )
    deadline = time.time() + 5
    while time.time() < deadline:
        if os.path.exists(ready_path) and os.path.exists(command_ready):
            break
        time.sleep(0.01)
    else:
        raise SystemExit("supervisor or command did not become ready")
    os.killpg(proc.pid, signal.SIGTERM)
    status = proc.wait(10)
    seen[status] = seen.get(status, 0) + 1
assert seen == {3: 40}, seen
PY
then
  ok "lifecycle: a group TERM keeps the status of a command that traps TERM"
else
  fail "lifecycle: a group TERM keeps the status of a command that traps TERM ($(cat "$TMP_ROOT/lifecycle-status.out"))"
fi

# The command keeps the default dispositions of SIGINT and SIGQUIT.
if [[ -d /proc/self ]]; then
  sigign=$(run_lifecycle bash -c 'grep ^SigIgn: /proc/self/status' | awk '{print $2}')
  if [[ -n "$sigign" ]] && (((16#$sigign & 6) == 0)); then
    ok "lifecycle: the command does not ignore SIGINT or SIGQUIT"
  else
    fail "lifecycle: the command does not ignore SIGINT or SIGQUIT (SigIgn: ${sigign:-missing})"
  fi
else
  echo "SKIP: no /proc/self on this host"
fi

# The entrypoint wires the hook in right after the trim hook and ahead of its
# final exec.
trim_no="$(grep -Fn '. /usr/local/lib/harness-docker/go-cache-entrypoint.sh' "$ROOT/scripts/entrypoint.sh" | head -n 1 | cut -d: -f1 || true)"
daemon_no="$(grep -Fn '. /usr/local/lib/harness-docker/go-cache-daemon-entrypoint.sh' "$ROOT/scripts/entrypoint.sh" | head -n 1 | cut -d: -f1 || true)"
run_no="$(grep -Fn 'go_cache_daemon_run_command "$@"' "$ROOT/scripts/entrypoint.sh" | head -n 1 | cut -d: -f1 || true)"
exec_no="$(grep -n '^exec gosu' "$ROOT/scripts/entrypoint.sh" | head -n 1 | cut -d: -f1 || true)"
if [[ -n "$trim_no" && -n "$daemon_no" && -n "$run_no" && -n "$exec_no" ]] \
   && (( trim_no < daemon_no && daemon_no < run_no && run_no < exec_no )) \
   && grep -Fq 'go_cache_daemon_supervisor_pid=$!' "$HELPER"; then
  ok "entrypoint sources the daemon hook after the trim hook, runs the daemon path before the exec, and remembers the supervisor pid"
else
  fail "entrypoint sources the daemon hook after the trim hook, runs the daemon path before the exec, and remembers the supervisor pid"
fi

# The image installs the hook beside the trim hook and makes it executable.
if grep -Fq 'COPY scripts/go-cache-daemon-entrypoint.sh /usr/local/lib/harness-docker/go-cache-daemon-entrypoint.sh' "$ROOT/Dockerfile" \
   && grep -Fq '/usr/local/lib/harness-docker/go-cache-daemon-entrypoint.sh' "$ROOT/Dockerfile" \
   && awk '/^RUN chmod \+x/ {s=1} s && /go-cache-daemon-entrypoint.sh/ {found=1} s && /^ENTRYPOINT/ {s=0} END {exit !found}' "$ROOT/Dockerfile"; then
  ok "Dockerfile installs the hook and chmods it"
else
  fail "Dockerfile installs the hook and chmods it"
fi

echo
echo "passed: $PASS failed: $FAIL"
((FAIL == 0))
