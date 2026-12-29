#!/bin/bash
# A launcher that receives TERM, INT or HUP ends its session in the container
# before it exits. The mock `docker exec` runs the real session wrapper on this
# machine in its own session, as Docker does, and like Docker it never forwards
# a signal to it.
# A caller that starts this suite with SIGINT ignored (an automation harness
# running the suite in the background does) leaves every child with INT
# ignored too: bash cannot trap or reset a signal that arrived ignored, so the
# INT case below could never pass there. Re-exec through python with the
# default disposition restored first; a no-op when INT is not ignored.
if python3 -c 'import signal, sys; sys.exit(0 if signal.getsignal(signal.SIGINT) == signal.SIG_IGN else 1)'; then
  exec python3 -c 'import os, signal, sys
signal.signal(signal.SIGINT, signal.SIG_DFL)
os.execvp(sys.argv[1], sys.argv[1:])' "$0" "$@"
fi
set -euo pipefail
exec </dev/null
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$ROOT/test/bounded-wait.sh"
SOURCE_ROOT="$ROOT"
TMP=$(mktemp -d); source "$ROOT/test/fixture-root.sh"; make_fixture_root
POINTER="$ROOT/config/.current-generation"
ENV_FILE="$ROOT/config/.env"
cleanup_pids=()
restore() {
  local pid
  for pid in $(cat "$TMP"/harness-*.pid 2>/dev/null); do kill -KILL "$pid" 2>/dev/null || true; done
  for pid in "${cleanup_pids[@]+"${cleanup_pids[@]}"}"; do kill -KILL "$pid" 2>/dev/null || true; done
  rm -rf "$TMP"
}
trap restore EXIT
mkdir -p "$TMP/bin" "$TMP/session-bin" "$TMP/pids" "$TMP/work/project"; printf 'manual\n' > "$POINTER"
ln -s "$ROOT/scripts/harness-session.sh" "$TMP/session-bin/claude-session"

cat > "$TMP/bin/docker" <<'EOF'
#!/bin/bash
# An earlier launcher's detached retirement check may finish after a later
# assertion clears the log. Project discovery (`ps -a`) is unrelated to the
# session execs and validation checked below.
if [[ -n "${DOCKER_LOG:-}" && ( "$1" != ps || "$*" != *' -a '* ) ]]; then
  printf '%s\n' "$*" >> "$DOCKER_LOG"
fi
case "$1" in
  info|compose) ;;
  ps) echo cid-pinned ;;
  inspect)
    case "$*" in
      *State.Status*) echo running ;;
      *Config.Env*) ;;
      *com.docker.compose.oneoff*) echo False ;;
      *com.docker.compose.project*) echo harness-docker-gmanual ;;
      *) echo "$MOUNT" ;;
    esac
    ;;
  exec)
    shift; envs=(); wdir=.
    while (($#)); do
      case "$1" in
        -i|-t) shift ;;
        # Like Docker, a bare name takes its value from the client's environment.
        -e) if [[ "$2" == *=* ]]; then envs+=("$2"); elif [[ -n "${!2+x}" ]]; then envs+=("$2=${!2}"); fi; shift 2 ;;
        -u) shift 2 ;;
        -w) wdir=$2; shift 2 ;;
        *) break ;;
      esac
    done
    shift
    # The session end report pipe or file must not reach a docker exec child on
    # any fd number (bash 3.2 can leave a saved copy of a closed fd on a higher
    # one): no open fd of this process may be the same file as a report target.
    if [[ -n "${FD_LOG:-}" && -n "${HARNESS_DOCKER_SESSION_END_FD:-}" ]]; then
      for target in "${MOUNT%/work}/report3" "${MOUNT%/work}/rpipe"; do
        [[ -e "$target" ]] || continue
        for open_fd in /dev/fd/*; do
          [[ "$open_fd" -ef "$target" ]] && echo "report fd open in docker exec as $open_fd: $*" >> "$FD_LOG"
        done
      done
    fi
    # A failing stop exec: the container cannot be reached to end the session.
    [[ "${MOCK_FAIL_STOP:-}" != 1 || "$*" != *.cancelled* ]] || exit 1
    if [[ "$1" == *-session ]]; then
      if command -v setsid >/dev/null 2>&1; then lead=(setsid)
      else lead=(python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])'); fi
      # Docker starts the session even when its client is killed during the start.
      # The session starts from its own environment, not the client's, as in a container.
      base=(PATH="$PATH")
      for name in HARNESS_PID_FILE IGNORE_TERM HELPER_DONE TOOL_PID_FILE; do
        [[ -z "${!name+x}" ]] || base+=("$name=${!name}")
      done
      (sleep "${SESSION_START_DELAY:-0}"; cd "$wdir"; exec env -i "${base[@]}" "${envs[@]}" "${lead[@]}" "$SESSION_BIN/$1" "${@:2}") <&0 &
      session=$!
      # A client that exits while the session is still starting, as on a lost connection.
      [[ "${MOCK_CLIENT_EARLY_EXIT:-}" != 1 ]] || exit 0
      # Bash reports a killed job on stderr; the session's own stderr is kept.
      exec 2>/dev/null
      # The timer must not hold this client's output open: a caller that reads it
      # through $( ) would otherwise wait out the sleep after the client exits.
      (sleep 15; kill -KILL "$session" 2>/dev/null || true) >/dev/null 2>&1 4>&- 6>&- & timeout_pid=$!
      wait "$session"
      status=$?
      kill "$timeout_pid" 2>/dev/null || true
      wait "$timeout_pid" 2>/dev/null || true
      # A wrapper that is gone while its pidfile is still there, for the
      # session end report: the container answer is then not `gone`.
      if [[ "${MOCK_KEEP_PIDFILE:-}" == 1 ]]; then
        for e in "${envs[@]}"; do
          [[ "$e" == *_SESSION_ID=* ]] && sid="${e#*_SESSION_ID=}"
        done
        [[ -n "${sid:-}" ]] || exit "$status"
        printf '99999\n' > "$HARNESS_DOCKER_SESSION_PID_DIR/${1%-session}-session-$sid.pid"
      fi
      exit "$status"
    fi
    [[ "${MOCK_EXEC_FAIL:-}" != 1 ]] || exit 1
    # The container's wrapper from before command runs does not mention the variable.
    [[ "${MOCK_OLD_WRAPPER:-}" != 1 || "$*" != *'grep -q HARNESS_DOCKER_RUN_COMMAND'* ]] || exit 1
    # Cleanup is slow, to show what a supervisor sees while it runs.
    [[ "${MOCK_CLEANUP_DELAY:-0}" == 0 || "$*" != *pidfile_missing* ]] || sleep "$MOCK_CLEANUP_DELAY"
    exec env "${envs[@]}" "$@"
    ;;
  *) exit 2 ;;
esac
EOF
# The harness echoes its input until EOF. With IGNORE_TERM=1 it outlives TERM.
# With HELPER_DONE set it starts a helper that needs half a second to finish on
# TERM and then creates that file.
cat > "$TMP/bin/claude" <<'EOF'
#!/bin/bash
[[ "${1:-}" == daemon ]] && exit 0
[[ "${IGNORE_TERM:-0}" == 1 ]] && trap '' TERM
# A harness that forges a session end line on its own output, which shares the
# launcher's stderr and stdout.
if [[ "${FORGE_END:-0}" == 1 ]]; then
  echo "HARNESS_DOCKER_SESSION_END=cid-pinned:0-forged exited" >&2
  echo "HARNESS_DOCKER_SESSION_END=cid-pinned:0-forged exited"
fi
if [[ -n "${HELPER_DONE:-}" ]]; then
  bash -c 'trap "sleep 0.5; : > \"$1\"; exit 0" TERM; while :; do sleep 0.1; done' sh "$HELPER_DONE" &
fi
echo $$ > "$HARNESS_PID_FILE"
# "tool" starts a long-running child, as a tool call would; "endtool" ends it.
while IFS= read -r line; do
  case "$line" in
    tool) sleep 3002 & echo $! > "$TOOL_PID_FILE" ;;
    endtool) kill "$(cat "$TOOL_PID_FILE")" ;;
  esac
  echo "got $line"
done
EOF
chmod +x "$TMP/bin/docker" "$TMP/bin/claude"
export PATH="$TMP/bin:$TMP/session-bin:$PATH" MOUNT="$TMP/work" SESSION_BIN="$TMP/session-bin" HARNESS_DOCKER_SKIP_UPDATE_CHECK=1 \
  HARNESS_DOCKER_USER=tester HARNESS_DOCKER_SESSION_PID_DIR="$TMP/pids" HARNESS_DOCKER_SESSION_DEBUG_LOG="$TMP/debug.log" \
  FD_LOG="$TMP/fd.log"
: > "$FD_LOG"
unset SSH_AUTH_SOCK

# One line per case, with the seconds elapsed, so a long run shows progress.
case_begin() { printf '[%3ss] %s\n' "$SECONDS" "$1"; }

# A signalled stop may wait out the launcher's default 5 s HUP grace
# (HARNESS_DOCKER_STOP_GRACE), then up to 2 s for the wrapper to die after KILL,
# and up to 1 s for the docker client to exit, before its cleanup execs. A hang
# is still caught by the outer 15 s wait_bounded below; this limit only has to
# fail a stop that lingers toward that bound, so it leaves load slack above the
# launcher's own bound for sleeps and execs that a busy machine stretches.
STOP_GRACE_SECONDS=5
STOP_KILL_WAIT_SECONDS=2
STOP_CLIENT_WAIT_SECONDS=1
STOP_LOAD_SLACK_SECONDS=5
STOP_LIMIT_SECONDS=$((STOP_GRACE_SECONDS + STOP_KILL_WAIT_SECONDS + STOP_CLIENT_WAIT_SECONDS + STOP_LOAD_SLACK_SECONDS))

# A duration unique to this suite process keeps the leftover-command check from
# matching the sleep of a concurrent run of this suite (make test runs one).
LEFTOVER_SLEEP=$((3000000 + $$))

# A zombie counts as gone: it runs nothing and only waits for its parent.
running() { local state; state=$(ps -o stat= -p "$1" 2>/dev/null) || return 1; [[ -n "$state" && "$state" != Z* ]]; }
wait_for() { local i; for ((i = 0; i < 100; i++)); do eval "$1" && return 0; sleep 0.1; done; echo "timed out waiting for: $1" >&2; return 1; }
session_pidfile() { set -- "$TMP"/pids/claude-session-*.pid; [[ -f "$1" ]] && printf '%s' "$1"; }
# An unconfirmed stop (exit 125) leaves its watchdog polling a dead parent and
# retrying its cleanup for seconds; end it, so its cleanup attempts stay out of
# the docker log of the sections that follow. Only the watchdogs of sessions
# this test started are touched: their pidfiles are in the shared /tmp next to
# those of real sessions on the machine, which must never be killed. The ids
# come from this test's own debug log, which is harvested before it is reset.
harvest_watchdog_ids() {
  sed -n 's/.* start_watchdog session=\([^ ]*\) .*/\1/p' "$TMP/debug.log" >> "$TMP/watchdog-ids" 2>/dev/null || true
}
reset_debug_log() { harvest_watchdog_ids; : > "$TMP/debug.log"; }
kill_leftover_watchdogs() {
  local sid watchdog
  harvest_watchdog_ids
  [[ -f "$TMP/watchdog-ids" ]] || return 0
  while IFS= read -r sid; do
    [[ -n "$sid" ]] || continue
    watchdog="/tmp/harness-docker-watchdog-claude-$sid.pid"
    [[ -f "$watchdog" ]] || continue
    kill "$(cat "$watchdog" 2>/dev/null)" 2>/dev/null || true
    rm -f "$watchdog"
  done < "$TMP/watchdog-ids"
}

# A consumer that closed its end of the pipe must not hurt the launch: the
# launcher still cleans up and returns the session's status, not SIGPIPE's.
# A function so that ONLY_CLOSED_PIPE=1 can run just this case (a diagnostic).
closed_pipe_case() {
  reset_debug_log
  status=0
  # A pipe whose reader has gone: a reader opens the fifo, the writer end is
  # opened here, and the reader exits at once.
  rm -f "$TMP/closed-pipe"; mkfifo "$TMP/closed-pipe"
  ( : < "$TMP/closed-pipe" ) &
  reader=$!
  exec 3>"$TMP/closed-pipe"
  wait "$reader"
  (cd "$TMP/work/project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND='echo bye; exit 9' \
    "$ROOT/bin/claude-docker" >"$TMP/out" 2>"$TMP/err") || status=$?
  exec 3>&-
  # The command's own output can reach the file a moment after the launcher
  # returns, so it is waited for, bounded, before it is judged.
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50; do
    [[ "$(cat "$TMP/out")" == bye ]] && break
    sleep 0.1
  done
  [[ "$status" == 9 && "$(cat "$TMP/out")" == bye ]] || {
    echo "a closed report pipe changed the launch: status $status" >&2
    echo "--- stdout (od -c):" >&2; od -c "$TMP/out" >&2
    echo "--- stderr (od -c):" >&2; od -c "$TMP/err" >&2
    echo "--- debug log:" >&2; cat "$TMP/debug.log" >&2
    exit 1
  }
  # The cleanup shows in its effects first: the session's pidfile is gone and
  # its cleanup exec was logged.
  [[ -z "$(session_pidfile)" ]] && grep -q '_do_session_cleanup' "$TMP/debug.log" \
    && grep -q run_session_cleanup "$TMP/debug.log" || {
    echo "a closed report pipe skipped the cleanup: status $status" >&2
    echo "--- debug log:" >&2; cat "$TMP/debug.log" >&2
    echo "--- launcher stderr:" >&2; cat "$TMP/err" >&2
    exit 1
  }
  [[ -z "$(session_pidfile)" ]]
}
# ONLY_CLOSED_PIPE=1 runs just this case, as a quick diagnostic.
if [[ "${ONLY_CLOSED_PIPE:-}" == 1 ]]; then closed_pipe_case; echo "closed pipe case: ok"; exit 0; fi

case_begin "Stdin EOF still ends a session normally, with the harness's output and status"
# Stdin EOF still ends a session normally, with the harness's output and status.
export HARNESS_PID_FILE="$TMP/harness-eof.pid"
out=$(cd "$TMP/work/project"; printf 'hello\n' | "$ROOT/bin/claude-docker")
[[ "$out" == 'got hello' ]]
[[ -z "$(session_pidfile)" ]]

for signal in TERM INT HUP; do
  for ignore_term in 0 1; do
    export HARNESS_PID_FILE="$TMP/harness-$signal-$ignore_term.pid" IGNORE_TERM="$ignore_term"
    rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
    # Job control keeps INT deliverable: a plain background job starts with INT ignored.
    set -m
    (cd "$TMP/work/project"; exec "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out") &
    launcher=$!
    set +m
    wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
    harness=$(cat "$HARNESS_PID_FILE"); wrapper=$(cat "$(session_pidfile)")
    running "$harness"; running "$wrapper"
    start=$SECONDS
    kill -"$signal" "$launcher"
    status=0; wait_bounded 15 "$launcher" || status=$?
    # The launcher exits only after the session is gone, well before the watchdog's next heartbeat.
    [[ "$status" == $((128 + $(kill -l "$signal"))) ]] || { echo "$signal: launcher exited $status" >&2; exit 1; }
    if running "$harness" || running "$wrapper"; then echo "$signal: session outlived the launcher" >&2; exit 1; fi
    [[ -z "$(session_pidfile)" ]]
    ((SECONDS - start <= STOP_LIMIT_SECONDS)) || { echo "$signal: stopping took $((SECONDS - start)) s" >&2; exit 1; }
    exec 4>&-
  done
done
grep -q 'stop_session_now .* result=stopped' "$TMP/debug.log"

case_begin "A signal that arrives while the session is still starting cancels it, however"
# A signal that arrives while the session is still starting cancels it, however
# long the start takes: the session exits before it starts the harness.
export HARNESS_PID_FILE="$TMP/harness-starting.pid" IGNORE_TERM=0 SESSION_START_DELAY=2
reset_debug_log
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
(cd "$TMP/work/project"; exec "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out") &
launcher=$!
wait_for 'grep -q start_watchdog "$TMP/debug.log"'
kill -TERM "$launcher"
status=0; wait_bounded 15 "$launcher" || status=$?
[[ "$status" == 143 ]]
grep -q 'stop_session_now .* result=cancelled_before_start' "$TMP/debug.log"
# Let the session come up after the launcher has exited.
sleep 2.6
[[ ! -e "$HARNESS_PID_FILE" ]] || { echo "a starting session ran its harness after the launcher exited" >&2; exit 1; }
[[ -z "$(session_pidfile)" ]]
set -- "$TMP"/pids/*.cancelled; [[ ! -e "$1" ]] || { echo "the cancel marker was left behind" >&2; exit 1; }
exec 4>&-
unset SESSION_START_DELAY

case_begin "Other processes of the session get their own time to finish on TERM, even"
# Other processes of the session get their own time to finish on TERM, even
# when the harness exits at once.
export HARNESS_PID_FILE="$TMP/harness-helper.pid" HELPER_DONE="$TMP/helper-done"
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
set -m
(cd "$TMP/work/project"; exec "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out") &
launcher=$!
set +m
wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
kill -TERM "$launcher"
status=0; wait_bounded 15 "$launcher" || status=$?
[[ "$status" == 143 ]]
[[ -e "$HELPER_DONE" ]] || { echo "a helper of the session was killed before it finished" >&2; exit 1; }
exec 4>&-
unset HELPER_DONE

case_begin "A busy container still ends stopped within the stop grace"
# A harness that outlives TERM keeps cleanup polling for its 2 s TERM window
# while other container processes fill /proc. With 100 extra processes the
# scan must still keep up: the read builtin it replaced spins in busybox 1.38
# ash after a caught signal, which stalled cleanup past the launcher's 5 s
# grace and reported the stop killed instead of stopped.
if [[ -d /proc/self ]]; then
  busy_sleep=$((4000000 + $$))
  for ((i = 0; i < 100; i++)); do
    sleep "$busy_sleep" &
    cleanup_pids+=("$!")
  done
  export HARNESS_PID_FILE="$TMP/harness-busy.pid" IGNORE_TERM=1
  reset_debug_log; : > "$TMP/report3"
  rm -f "$TMP/in" "$TMP/err"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
  set -m
  (cd "$TMP/work/project"; exec env HARNESS_DOCKER_SESSION_END_FD=3 \
    "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2> "$TMP/err" 3>"$TMP/report3") &
  launcher=$!
  set +m
  wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
  start=$SECONDS
  kill -HUP "$launcher"
  status=0; wait_bounded 15 "$launcher" || status=$?
  elapsed=$((SECONDS - start))
  [[ "$status" == 129 ]] || { echo "busy stop: launcher exited $status" >&2; exit 1; }
  [[ "$(cat "$TMP/report3")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ stopped$ ]] \
    || { echo "busy stop did not report stopped: $(cat "$TMP/report3")" >&2; exit 1; }
  grep -q 'stop_session_now .* result=stopped' "$TMP/debug.log" \
    || { echo "busy stop was not confirmed stopped: $(cat "$TMP/debug.log")" >&2; exit 1; }
  ((elapsed <= STOP_LIMIT_SECONDS)) || { echo "busy stop took $elapsed s" >&2; exit 1; }
  [[ -z "$(session_pidfile)" ]]
  running "${cleanup_pids[0]}" || { echo "busy stop affected an unrelated process" >&2; exit 1; }
  kill "${cleanup_pids[@]}" 2>/dev/null || true
  cleanup_pids=()
  exec 4>&-
else
  echo "SKIP: no /proc/self on this host"
fi
# The busy case ran with IGNORE_TERM=1; clear it again so later cases keep
# their own stop behaviour.
export IGNORE_TERM=0

case_begin "A command run starts no harness"
# A command run starts no harness: it streams stdout and stderr, reads no input,
# passes its exit status through, and gets the session variables plus the
# variables the caller lists for forwarding (never config/.env's list). The launcher never touches the marker.
export DOCKER_LOG="$TMP/docker.log" HARNESS_PID_FILE="$TMP/harness-command.pid"
project="$TMP/work/project"; mkdir -p "$project/sub"
printf 'HARNESS_DOCKER_FORWARD_ENV=SUPERVISOR_AGENT_KEY\nCLAUDE_LAUNCH_FLAGS=--bogus\n' > "$ENV_FILE"
: > "$DOCKER_LOG"; rm -f "$TMP/err"
status=0
out=$(cd "$project"; SUPERVISOR_AGENT_KEY=agent-key-value FWD_SECRET=fwd-value HARNESS_DOCKER_FORWARD_ENV=FWD_SECRET \
  HARNESS_DOCKER_RUN_COMMAND='echo out-line; echo err-line >&2; echo "input=$(cat | wc -c | tr -d "[:space:]")"; env | grep -E "^(SUPERVISOR_AGENT_KEY|FWD_SECRET|HARNESS_DOCKER_RUN_COMMAND)=" ; pwd; exit 7' \
  HARNESS_DOCKER_CWD=sub HARNESS_DOCKER_EXIT_MARKER="$project/.marker" \
  "$ROOT/bin/claude-docker" --version 2>"$TMP/err" <<< 'typed input') || status=$?
rm -f "$ENV_FILE"
[[ "$status" == 7 ]] || { echo "command exited $status, not 7" >&2; exit 1; }
# BSD wc pads its count, so the command strips it; mktemp directories may sit behind a symlink
# (macOS /var is /private/var) and pwd inside the command reports the physical path.
[[ "$out" == $'out-line\ninput=0\nFWD_SECRET=fwd-value\n'"$(cd "$project/sub" && pwd -P)" ]] || { echo "unexpected command output: $out" >&2; exit 1; }
[[ "$(cat "$TMP/err")" == err-line ]]
[[ ! -e "$project/.marker" && ! -e "$HARNESS_PID_FILE" ]]
[[ -z "$(session_pidfile)" ]]
grep -q -- "-e HARNESS_DOCKER_RUN_COMMAND " "$DOCKER_LOG"
grep -q -- "-w $project/sub " "$DOCKER_LOG"
grep -q -- " -e FWD_SECRET " "$DOCKER_LOG"
for unwanted in 'echo out-line' agent-key-value fwd-value SUPERVISOR_AGENT_KEY --bogus ' -t ' ' -i '; do
  if grep -q -e "$unwanted" "$DOCKER_LOG"; then echo "docker saw '$unwanted' for a command" >&2; exit 1; fi
done
# The forward list and the values it names come from the caller alone: a
# config/.env list or value is ignored, groups of variables are forwarded
# whole, and the refusals of a harness session apply.
printf 'HARNESS_DOCKER_FORWARD_ENV=ENV_ONLY_VAR,GIT_CONFIG_COUNT\nENV_ONLY_VAR=from-env-file\nGIT_CONFIG_VALUE_0=from-env-file\nEMPTY_ONE=from-env-file\n' > "$ENV_FILE"
: > "$DOCKER_LOG"
out=$(cd "$project"; env GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=user.name GIT_CONFIG_VALUE_0=caller-value EMPTY_ONE= \
  HARNESS_DOCKER_FORWARD_ENV='GIT_CONFIG_COUNT,GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0, EMPTY_ONE' \
  HARNESS_DOCKER_RUN_COMMAND='env | grep -E "^(GIT_CONFIG_[A-Z_0-9]*|ENV_ONLY_VAR|EMPTY_ONE)=" | sort' "$ROOT/bin/claude-docker")
[[ "$out" == $'EMPTY_ONE=\nGIT_CONFIG_COUNT=1\nGIT_CONFIG_KEY_0=user.name\nGIT_CONFIG_VALUE_0=caller-value' ]] || { echo "unexpected forwarded variables: $out" >&2; exit 1; }
grep -q -- " -e GIT_CONFIG_COUNT -e GIT_CONFIG_KEY_0 -e GIT_CONFIG_VALUE_0 -e EMPTY_ONE " "$DOCKER_LOG"
# Without a caller list, config/.env's list forwards nothing to a command.
: > "$DOCKER_LOG"
out=$(cd "$project"; env GIT_CONFIG_COUNT=1 HARNESS_DOCKER_RUN_COMMAND='env | grep -E "^(GIT_CONFIG_COUNT|ENV_ONLY_VAR)=" || true' "$ROOT/bin/claude-docker")
[[ -z "$out" ]] || { echo "config/.env forwarded to a command: $out" >&2; exit 1; }
if grep -q -- "GIT_CONFIG_COUNT\|ENV_ONLY_VAR" "$DOCKER_LOG"; then echo "docker saw a variable from config/.env's list" >&2; exit 1; fi
rm -f "$ENV_FILE"
# A readonly shell variable can be listed, and a listed name the caller leaves
# unset is not forwarded and does not discard a launcher setting from config/.env.
printf 'HOST_USER=envfileuser\n' > "$ENV_FILE"
: > "$DOCKER_LOG"; status=0
(cd "$project"; env -u HARNESS_DOCKER_USER -u HOST_USER HARNESS_DOCKER_FORWARD_ENV='UID HOST_USER' HARNESS_DOCKER_RUN_COMMAND='echo hi' "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err") || status=$?
[[ "$status" == 0 ]] || { echo "UID in the list failed a command: $(cat "$TMP/err")" >&2; exit 1; }
grep -q -- " -e UID " "$DOCKER_LOG"
if grep -q -- "-e HOST_USER" "$DOCKER_LOG"; then echo "an unset listed name was forwarded" >&2; exit 1; fi
grep -q -- "-u envfileuser " "$DOCKER_LOG" || { echo "config/.env HOST_USER was discarded" >&2; exit 1; }
rm -f "$ENV_FILE"
# A name the launcher also uses as a variable (name, status) still carries the
# caller's value, and config/.env cannot reach launcher variables, but can still
# set a proxy variable.
printf '_hd_cmd_flags=--privileged\n_hd_names=PATH\nstatus=x\ncommand_env=--privileged\nhttp_proxy=http://proxy.invalid\n' > "$ENV_FILE"
: > "$DOCKER_LOG"
out=$(cd "$project"; env name=caller-name status=caller-status lower_name=caller-value HARNESS_DOCKER_FORWARD_ENV='name status lower_name' \
  HARNESS_DOCKER_RUN_COMMAND='echo "name=$name status=$status lower_name=$lower_name"; echo "path=$PATH"' "$ROOT/bin/claude-docker" 2>"$TMP/err")
[[ "$out" == "name=caller-name status=caller-status lower_name=caller-value"$'\n'path=* ]] || { echo "launcher-named variables not forwarded: $out" >&2; exit 1; }
grep -q -- " -e name -e status -e lower_name " "$DOCKER_LOG"
if grep -q -- "--privileged\|-e PATH" "$DOCKER_LOG"; then echo "config/.env reached a launcher variable" >&2; exit 1; fi
rm -f "$ENV_FILE"
# The controller loads config/.env before it execs the launcher: its list and
# values must not look like the caller's.
printf 'HARNESS_DOCKER_FORWARD_ENV=ENV_ONLY_VAR,GIT_CONFIG_COUNT\nENV_ONLY_VAR=from-env-file\nEMPTY_ONE=from-env-file\nGIT_CONFIG_COUNT=9\n' > "$ENV_FILE"
: > "$DOCKER_LOG"
out=$(cd "$project"; env EMPTY_ONE= HARNESS_DOCKER_FORWARD_ENV='EMPTY_ONE' \
  HARNESS_DOCKER_RUN_COMMAND='env | grep -E "^(GIT_CONFIG_COUNT|ENV_ONLY_VAR|EMPTY_ONE)=" | sort' "$ROOT/bin/harness-docker-ctrl" exec claude)
[[ "$out" == "EMPTY_ONE=" ]] || { echo "ctrl exec forwarded config/.env's list: $out" >&2; exit 1; }
: > "$DOCKER_LOG"
out=$(cd "$project"; env HARNESS_DOCKER_RUN_COMMAND='env | grep -E "^(GIT_CONFIG_COUNT|ENV_ONLY_VAR)=" || true' "$ROOT/bin/harness-docker-ctrl" exec claude)
[[ -z "$out" ]] || { echo "ctrl exec: config/.env list reached a command: $out" >&2; exit 1; }
rm -f "$ENV_FILE"
# A listed name that is one of the controller's own variables is left alone,
# and a launcher-state (_hd_) name is refused.
: > "$DOCKER_LOG"
out=$(cd "$project"; env HARNESS_DOCKER_FORWARD_ENV='SCRIPT_DIR,CONFIG_DIR' HARNESS_DOCKER_RUN_COMMAND='echo ran' "$ROOT/bin/harness-docker-ctrl" exec claude)
[[ "$out" == ran ]] || { echo "ctrl exec with its own variable names: $out" >&2; exit 1; }
for bad in _hd_names _hd_fwd_values; do
  : > "$DOCKER_LOG"; status=0
  (cd "$project"; env "$bad=x" HARNESS_DOCKER_FORWARD_ENV="$bad" HARNESS_DOCKER_RUN_COMMAND='echo hi' "$ROOT/bin/harness-docker-ctrl" exec claude >/dev/null 2>"$TMP/err") || status=$?
  [[ "$status" != 0 ]] && grep -q '_hd_' "$TMP/err" && [[ ! -s "$DOCKER_LOG" ]] || { echo "command forwarded '$bad'" >&2; exit 1; }
done
for bad in 'BAD-NAME' 'PATH' 'HARNESS_DOCKER_USER' 'CLAUDE_CONFIG_DIR' 'LD_PRELOAD' 'SSH_AUTH_SOCK'; do
  : > "$DOCKER_LOG"; status=0
  (cd "$project"; env HARNESS_DOCKER_FORWARD_ENV="$bad" HARNESS_DOCKER_RUN_COMMAND='echo hi' "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err") || status=$?
  [[ "$status" != 0 ]] && grep -q 'HARNESS_DOCKER_FORWARD_ENV' "$TMP/err" && [[ ! -s "$DOCKER_LOG" ]] || { echo "command forwarded '$bad'" >&2; exit 1; }
done
too_many=$(printf 'V%s ' $(seq 1 65)); : > "$DOCKER_LOG"; status=0
(cd "$project"; env HARNESS_DOCKER_FORWARD_ENV="$too_many" HARNESS_DOCKER_RUN_COMMAND='echo hi' "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err") || status=$?
[[ "$status" != 0 ]] && grep -q 'at most 64' "$TMP/err" && [[ ! -s "$DOCKER_LOG" ]] || { echo "65 names were accepted for a command" >&2; exit 1; }
# A command killed by a signal reports 128 plus its number; an empty directory means the checkout.
status=0
(cd "$project"; HARNESS_DOCKER_RUN_COMMAND='kill -9 $$' HARNESS_DOCKER_CWD='' "$ROOT/bin/claude-docker") || status=$?
[[ "$status" == 137 ]] || { echo "killed command exited $status, not 137" >&2; exit 1; }

case_begin "A working directory or marker that is not allowed is refused before Docker is in"
# A working directory or marker that is not allowed is refused before Docker is involved.
refuse() {
  : > "$DOCKER_LOG"; local status=0
  (cd "$project"; env HARNESS_DOCKER_RUN_COMMAND='echo hi' "$@" "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err") || status=$?
  [[ "$status" != 0 && -s "$TMP/err" && ! -s "$DOCKER_LOG" ]] || { echo "not refused: $*" >&2; exit 1; }
}
refuse HARNESS_DOCKER_CWD=/etc
refuse HARNESS_DOCKER_CWD=../other
refuse HARNESS_DOCKER_CWD=sub/../../other
refuse HARNESS_DOCKER_CWD=sub/..
refuse HARNESS_DOCKER_CWD=missing
refuse HARNESS_DOCKER_EXIT_MARKER=relative/marker
refuse HARNESS_DOCKER_EXIT_MARKER=/etc/marker
refuse HARNESS_DOCKER_EXIT_MARKER="$project/../marker"
refuse HARNESS_DOCKER_EXIT_MARKER="$project/sub/../../marker"
refuse HARNESS_DOCKER_EXIT_MARKER="$project"
refuse HARNESS_DOCKER_RUN_COMMAND=

case_begin "A container whose session wrapper predates command runs would start the"
# A container whose session wrapper predates command runs would start the
# harness instead, so the launcher refuses with 126 before it starts a session.
: > "$DOCKER_LOG"; status=0
(cd "$project"; MOCK_OLD_WRAPPER=1 HARNESS_DOCKER_RUN_COMMAND='echo hi' "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err") || status=$?
[[ "$status" == 126 ]] && grep -q 'rebuild' "$TMP/err" || { echo "old wrapper: exit $status: $(cat "$TMP/err")" >&2; exit 1; }
if grep -q -- '-e HARNESS_DOCKER_RUN_COMMAND' "$DOCKER_LOG"; then echo "a session was started" >&2; exit 1; fi

case_begin "TERM ends a command in the container and the launcher exits 143, quickly even"
# TERM ends a command in the container and the launcher exits 143, quickly even
# when the command ignores TERM. When the stop cannot be confirmed, it exits 125.
for variant in plain ignore-term unconfirmed; do
  export HARNESS_PID_FILE="$TMP/harness-command-$variant.pid"; kill_marker="$TMP/ended-$variant"
  case "$variant" in
    plain) command="sleep $LEFTOVER_SLEEP" ;;
    ignore-term) command='trap "" TERM HUP; while :; do sleep 1; done' ;;
    unconfirmed) command="sleep $LEFTOVER_SLEEP" ;;
  esac
  [[ "$variant" != unconfirmed ]] || export MOCK_FAIL_STOP=1
  set -m
  (cd "$project"; exec env HARNESS_DOCKER_RUN_COMMAND="$command" "$ROOT/bin/claude-docker" >/dev/null 2>&1) &
  launcher=$!
  set +m
  wait_for '[[ -n "$(session_pidfile)" ]]'
  wrapper=$(cat "$(session_pidfile)")
  sleep 0.5
  start=$SECONDS
  kill -TERM "$launcher"
  status=0; wait_bounded 15 "$launcher" || status=$?
  elapsed=$((SECONDS - start))
  if [[ "$variant" == unconfirmed ]]; then
    [[ "$status" == 125 ]] || { echo "unconfirmed stop: launcher exited $status, not 125" >&2; exit 1; }
    running "$wrapper" || { echo "unconfirmed stop: the session should still be running" >&2; exit 1; }
    kill -HUP "$wrapper"
    wait_for '! running "$wrapper"'
    unset MOCK_FAIL_STOP
  else
    [[ "$status" == 143 ]] || { echo "$variant: launcher exited $status, not 143" >&2; exit 1; }
    if running "$wrapper"; then echo "$variant: command outlived the launcher" >&2; exit 1; fi
    [[ -z "$(session_pidfile)" ]]
    ((elapsed <= STOP_LIMIT_SECONDS)) || { echo "$variant: TERM to exit took $elapsed s" >&2; exit 1; }
  fi
  if pgrep -f "sleep $LEFTOVER_SLEEP\$" >/dev/null; then echo "$variant: a command process is left" >&2; exit 1; fi
done
kill_leftover_watchdogs
[[ ! -e "$HARNESS_PID_FILE" ]]

case_begin "The exec ID line is printed only when asked for, before the session starts"
# The exec ID line is printed only when asked for, before the session starts.
for report in 0 1; do
  for mode in harness command; do
    export HARNESS_PID_FILE="$TMP/harness-report.pid"
    extra=(); [[ "$mode" == harness ]] || extra=(HARNESS_DOCKER_RUN_COMMAND=true)
    (cd "$project"; printf 'x\n' | env HARNESS_DOCKER_REPORT_EXEC_ID="$report" ${extra[@]+"${extra[@]}"} "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err")
    if [[ "$report" == 1 ]]; then
      [[ "$(cat "$TMP/err")" =~ ^HARNESS_DOCKER_EXEC_ID=cid-pinned:[0-9]+-[0-9]+-[0-9]+$ ]] || { echo "$mode: no exec id line" >&2; exit 1; }
    else
      [[ ! -s "$TMP/err" ]] || { echo "$mode: unexpected stderr" >&2; exit 1; }
    fi
  done
done

case_begin "The session end report is written to the fd HARNESS_DOCKER_SESSION_END_FD"
# The session end report is written to the fd HARNESS_DOCKER_SESSION_END_FD
# names, and never to stderr, when the end of the session is verified.
export HARNESS_PID_FILE="$TMP/harness-report-end.pid"
: > "$DOCKER_LOG"; : > "$TMP/err"; : > "$TMP/report3"
status=0
out=$(cd "$project"; printf 'x\n' | env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_REPORT_EXEC_ID=1 \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
[[ "$status" == 0 && "$out" == 'got x' ]] || { echo "natural exit 0 changed: $status" >&2; exit 1; }
exec_token=$(sed -n 's/^HARNESS_DOCKER_EXEC_ID=//p' "$TMP/err")
[[ "$(cat "$TMP/report3")" == "HARNESS_DOCKER_SESSION_END=$exec_token exited" ]] \
  || { echo "no session end line for a natural exit: $(cat "$TMP/report3")" >&2; exit 1; }
if grep -q 'HARNESS_DOCKER_SESSION_END' "$TMP/err"; then echo "the session end line went to stderr" >&2; exit 1; fi
# The verified exec ran before the cleanup execs.
verify_line=$(grep -n 'session_end_verify' "$DOCKER_LOG" | cut -d: -f1) || true
cleanup_line=$(grep -n 'pidfile_missing' "$DOCKER_LOG" | sed -n '1s/:.*//p') || true
[[ -n "$verify_line" && -n "$cleanup_line" && "$verify_line" -lt "$cleanup_line" ]] \
  || { echo "the end report exec did not run before cleanup" >&2; exit 1; }
[[ -z "$(session_pidfile)" ]]

case_begin "A natural nonzero exit still reports exited and passes its status through"
# A natural nonzero exit still reports exited and passes its status through.
: > "$TMP/report3"; : > "$TMP/err"
status=0
out=$(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND='echo bye; exit 9' \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
[[ "$status" == 9 && "$out" == bye ]] || { echo "natural exit 9 changed: $status" >&2; exit 1; }
[[ "$(cat "$TMP/report3")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ exited$ ]] \
  || { echo "no session end line for exit 9: $(cat "$TMP/report3")" >&2; exit 1; }
if grep -q 'HARNESS_DOCKER_SESSION_END' "$TMP/err"; then echo "the session end line went to stderr" >&2; exit 1; fi

case_begin "A consumer that closed its end of the pipe must not hurt the launch"
# A consumer that closed its end of the pipe must not hurt the launch: the
# launcher still cleans up and returns the session's status, not SIGPIPE's.
closed_pipe_case

case_begin "The line reaches the consumer on any fd of 3 or more, fd 5 and 7 included"
# The line reaches the consumer on any fd of 3 or more, fd 5 and 7 included
# (the launcher keeps a copy of its input on fd 5).
for fd in 3 5 7; do
  : > "$TMP/report3"; : > "$TMP/err"
  status=0
  out=$(cd "$project"; printf 'x\n' | { eval "exec $fd>\"\$TMP/report3\""; HARNESS_DOCKER_SESSION_END_FD=$fd exec "$ROOT/bin/claude-docker" 2>"$TMP/err"; }) || status=$?
  [[ "$status" == 0 && "$out" == 'got x' && "$(cat "$TMP/report3")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ exited$ ]] \
    || { echo "report fd $fd: status $status out '$out' line '$(cat "$TMP/report3")'" >&2; exit 1; }
done

case_begin "The docker client can exit before the session has started"
# The docker client can exit before the session has started. The verification
# cancels the late start instead of reporting an end that is not one, and the
# line is still right: the session never runs its harness.
export SESSION_START_DELAY=2 HARNESS_PID_FILE="$TMP/harness-late.pid"
: > "$TMP/report3"; : > "$TMP/err"; rm -f "$HARNESS_PID_FILE"
status=0
out=$(cd "$project"; printf 'x\n' | env MOCK_CLIENT_EARLY_EXIT=1 HARNESS_DOCKER_SESSION_END_FD=3 \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
[[ "$(cat "$TMP/report3")" =~ \ exited$ ]] || { echo "late start not reported: $(cat "$TMP/report3")" >&2; exit 1; }
sleep 2.6
[[ ! -e "$HARNESS_PID_FILE" ]] || { echo "a late session ran its harness after the end was reported" >&2; exit 1; }
[[ -z "$(session_pidfile)" ]]
unset SESSION_START_DELAY

case_begin "A verification exec that fails writes no line"
# A verification exec that fails writes no line.
: > "$TMP/report3"; : > "$TMP/err"
status=0
out=$(cd "$project"; printf 'x\n' | env MOCK_EXEC_FAIL=1 HARNESS_DOCKER_SESSION_END_FD=3 \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
[[ "$status" == 0 && "$out" == 'got x' && ! -s "$TMP/report3" ]] \
  || { echo "a failed verification exec reported: $(cat "$TMP/report3")" >&2; exit 1; }

case_begin "A pidfile that is still there writes no line, and the cleanup removes it"
# A pidfile that is still there writes no line, and the cleanup removes it.
rm -f "$TMP"/pids/*.cancelled
: > "$TMP/report3"; : > "$TMP/err"
status=0
out=$(cd "$project"; printf 'x\n' | env MOCK_KEEP_PIDFILE=1 HARNESS_DOCKER_SESSION_END_FD=3 \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
[[ "$status" == 0 && "$out" == 'got x' && ! -s "$TMP/report3" && -z "$(session_pidfile)" ]] \
  || { echo "a leftover pidfile reported: $(cat "$TMP/report3")" >&2; exit 1; }
set -- "$TMP"/pids/*.cancelled; [[ ! -e "$1" ]] || { echo "the verification left its cancel marker behind" >&2; exit 1; }

case_begin "A harness that forges the line on its own output cannot reach the report fd"
# A harness that forges the line on its own output cannot reach the report fd.
: > "$TMP/report3"; : > "$TMP/err"
out=$(cd "$project"; printf 'x\n' | env FORGE_END=1 HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_REPORT_EXEC_ID=1 \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err")
exec_token=$(sed -n 's/^HARNESS_DOCKER_EXEC_ID=//p' "$TMP/err")
[[ "$(cat "$TMP/report3")" == "HARNESS_DOCKER_SESSION_END=$exec_token exited" ]] \
  || { echo "a forged line reached the report fd: $(cat "$TMP/report3")" >&2; exit 1; }

case_begin "Without the variable nothing is written"
# Without the variable nothing is written.
: > "$TMP/report3"; : > "$TMP/err"
out=$(cd "$project"; printf 'x\n' | "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err")
[[ "$out" == 'got x' && ! -s "$TMP/report3" && ! -s "$TMP/err" ]] \
  || { echo "unexpected output without the report: $(cat "$TMP/report3")" >&2; exit 1; }

case_begin "The consumer's pipe gets EOF when the launcher exits, even while the"
# The consumer's pipe gets EOF when the launcher exits, even while the
# detached watchdog is still polling, and the line arrives before the slow
# cleanup is done.
export IGNORE_TERM=0
: > "$DOCKER_LOG"
rm -f "$TMP/in" "$TMP/rpipe"; mkfifo "$TMP/in" "$TMP/rpipe"; exec 4<>"$TMP/in"
(cat "$TMP/rpipe" > "$TMP/report-eof") 4>&- &
reader=$!
set -m
# fd 4 is closed by a statement of its own: `exec cmd 4>&-` leaks a saved copy of
# it into the command on bash 3.2, which would keep the input fifo open.
(cd "$project"; exec 4>&-; exec env MOCK_CLEANUP_DELAY=2 HARNESS_DOCKER_SESSION_END_FD=3 \
  "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2> "$TMP/err" 3>"$TMP/rpipe") &
launcher=$!
set +m
printf 'x\n' >&4
wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
exec 4>&-
wait_bounded 20 "$launcher" || { echo "the eof launcher failed: $?" >&2; exit 1; }
[[ ! -s "$FD_LOG" ]] || { echo "a docker exec kept the report pipe open: $(cat "$FD_LOG")" >&2; exit 1; }
[[ "$(cat "$TMP/report-eof")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ exited$ ]] \
  || { echo "no session end line on the pipe: $(cat "$TMP/report-eof")" >&2; exit 1; }
start=$SECONDS
wait_for '! running "$reader"'
((SECONDS - start <= 2)) || { echo "the report pipe stayed open past the launcher exit" >&2; exit 1; }
kill_leftover_watchdogs

case_begin "A launcher that is killed outright leaves its session to the detached"
# A launcher that is killed outright leaves its session to the detached
# watchdog, which must still end it with the report fd set: its cleanup exec
# runs in a fresh shell that has none of the launcher's functions.
sed -i.bak 's/^_SESSION_HEARTBEAT_INTERVAL_SECONDS=.*/_SESSION_HEARTBEAT_INTERVAL_SECONDS=1/' "$ROOT/bin/lib/generations.sh"
export HARNESS_PID_FILE="$TMP/harness-wd.pid" IGNORE_TERM=0
reset_debug_log
rm -f "$TMP/in" "$HARNESS_PID_FILE"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
(cd "$project"; HARNESS_DOCKER_SESSION_END_FD=3 exec "$ROOT/bin/claude-docker" < "$TMP/in" 3>"$TMP/report3" > "$TMP/out" 2>/dev/null) &
launcher=$!
wait_for '[[ -f "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
wd_pid=$(cat "$HARNESS_PID_FILE")
kill -KILL "$launcher"; wait "$launcher" 2>/dev/null || true
wait_for 'grep -q watchdog_cleanup_succeeded "$TMP/debug.log"' \
  || { echo "the watchdog did not end the session of a killed launcher: $(cat "$TMP/debug.log")" >&2; exit 1; }
wait_for '! running "$wd_pid"'
[[ -z "$(session_pidfile)" ]] || { echo "the killed launcher's pidfile was left behind" >&2; exit 1; }
exec 4>&-
mv "$ROOT/bin/lib/generations.sh.bak" "$ROOT/bin/lib/generations.sh"
kill_leftover_watchdogs

case_begin "A signal that ends the session reports how, before the slow cleanup is done"
# A signal that ends the session reports how, before the slow cleanup is done.
: > "$DOCKER_LOG"; : > "$TMP/report3"; : > "$TMP/err"
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
set -m
(cd "$project"; exec env MOCK_CLEANUP_DELAY=3 HARNESS_DOCKER_SESSION_END_FD=3 \
  "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2> "$TMP/err" 3>"$TMP/report3") &
launcher=$!
set +m
wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
start=$SECONDS
kill -TERM "$launcher"
wait_for 'grep -q HARNESS_DOCKER_SESSION_END "$TMP/report3"'
report_at=$((SECONDS - start))
status=0; wait_bounded 20 "$launcher" || status=$?
[[ "$status" == 143 ]] || { echo "reported TERM: launcher exited $status" >&2; exit 1; }
[[ "$(cat "$TMP/report3")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ stopped$ ]] \
  || { echo "TERM did not report stopped: $(cat "$TMP/report3")" >&2; exit 1; }
((SECONDS - start - report_at >= 2)) || { echo "the session end line came after the cleanup" >&2; exit 1; }
if grep -q 'HARNESS_DOCKER_SESSION_END' "$TMP/err"; then echo "the session end line went to stderr" >&2; exit 1; fi
[[ -z "$(session_pidfile)" ]]
exec 4>&-

case_begin "A stop grace with a leading zero is read as decimal, also inside the container"
# A stop grace with a leading zero is read as decimal, also inside the container.
export HARNESS_PID_FILE="$TMP/harness-grace08.pid" IGNORE_TERM=0
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
(cd "$project"; exec env HARNESS_DOCKER_STOP_GRACE=08 "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2>/dev/null) &
launcher=$!
wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
kill -TERM "$launcher"
status=0; wait_bounded 15 "$launcher" || status=$?
[[ "$status" == 143 ]] || { echo "HARNESS_DOCKER_STOP_GRACE=08: launcher exited $status" >&2; exit 1; }
[[ -z "$(session_pidfile)" ]]
exec 4>&-

case_begin "A wrapper that had to be killed after the grace reports killed"
# A wrapper that had to be killed after the grace reports killed. With a grace
# of 1 s and a harness that ignores TERM, the wrapper is killed before its own
# 2 s TERM window ends.
export IGNORE_TERM=1 HARNESS_DOCKER_STOP_GRACE=1
: > "$TMP/report3"; : > "$TMP/err"
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
set -m
(cd "$project"; exec env HARNESS_DOCKER_SESSION_END_FD=3 "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2> "$TMP/err" 3>"$TMP/report3") &
launcher=$!
set +m
wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
kill -HUP "$launcher"
status=0; wait_bounded 20 "$launcher" || status=$?
[[ "$status" == 129 ]] || { echo "reported HUP: launcher exited $status" >&2; exit 1; }
[[ "$(cat "$TMP/report3")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ killed$ ]] \
  || { echo "HUP did not report killed: $(cat "$TMP/report3")" >&2; exit 1; }
grep -q 'stop_session_now .* result=killed' "$TMP/debug.log" || { echo "the grace was not honoured" >&2; exit 1; }
[[ -z "$(session_pidfile)" ]]
exec 4>&-
unset IGNORE_TERM HARNESS_DOCKER_STOP_GRACE

case_begin "A session cancelled before it started reports cancelled"
# A session cancelled before it started reports cancelled.
export SESSION_START_DELAY=2
reset_debug_log; : > "$TMP/report3"; : > "$TMP/err"
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
(cd "$project"; exec env HARNESS_DOCKER_SESSION_END_FD=3 "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2> "$TMP/err" 3>"$TMP/report3") &
launcher=$!
wait_for 'grep -q start_watchdog "$TMP/debug.log"'
kill -TERM "$launcher"
status=0; wait_bounded 15 "$launcher" || status=$?
[[ "$status" == 143 ]] || { echo "reported cancel: launcher exited $status" >&2; exit 1; }
[[ "$(cat "$TMP/report3")" =~ ^HARNESS_DOCKER_SESSION_END=cid-pinned:[0-9]+-[0-9]+-[0-9]+\ cancelled$ ]] \
  || { echo "cancel did not report cancelled: $(cat "$TMP/report3")" >&2; exit 1; }
exec 4>&-
unset SESSION_START_DELAY
sleep 2.6
[[ -z "$(session_pidfile)" ]]

case_begin "An unconfirmed stop exits 125 and writes no line"
# An unconfirmed stop exits 125 and writes no line.
export MOCK_FAIL_STOP=1
: > "$TMP/report3"; : > "$TMP/err"
rm -f "$TMP/in"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
set -m
(cd "$project"; exec env HARNESS_DOCKER_SESSION_END_FD=3 "$ROOT/bin/claude-docker" < "$TMP/in" > /dev/null 2> "$TMP/err" 3>"$TMP/report3") &
launcher=$!
set +m
wait_for '[[ -n "$(session_pidfile)" ]]'
wrapper=$(cat "$(session_pidfile)")
sleep 0.5
kill -TERM "$launcher"
status=0; wait_bounded 15 "$launcher" || status=$?
[[ "$status" == 125 ]] && grep -q 'could not confirm' "$TMP/err" \
  && [[ ! -s "$TMP/report3" ]] \
  || { echo "unconfirmed stop: exit $status, report $(cat "$TMP/report3")" >&2; exit 1; }
kill -HUP "$wrapper"
wait_for '! running "$wrapper"'
unset MOCK_FAIL_STOP
kill_leftover_watchdogs
exec 4>&-

case_begin "A report fd that is not an integer of 3 or more, or is closed, is refused"
# A report fd that is not an integer of 3 or more, or is closed, is refused
# before Docker is involved.
: > "$DOCKER_LOG"
for bad in 2 abc '' 9; do
  status=0
  if [[ "$bad" == 9 ]]; then
    (cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=9 HARNESS_DOCKER_RUN_COMMAND=true \
      "$ROOT/bin/claude-docker" 9>&- >/dev/null 2>"$TMP/err") || status=$?
  else
    (cd "$project"; env HARNESS_DOCKER_SESSION_END_FD="$bad" HARNESS_DOCKER_RUN_COMMAND=true \
      "$ROOT/bin/claude-docker" >/dev/null 2>"$TMP/err") || status=$?
  fi
  [[ "$status" == 2 ]] && grep -q 'HARNESS_DOCKER_SESSION_END_FD' "$TMP/err" \
    || { echo "HARNESS_DOCKER_SESSION_END_FD='$bad' not refused (exit $status)" >&2; exit 1; }
done
[[ ! -s "$DOCKER_LOG" ]] || { echo "a bad report fd reached docker" >&2; exit 1; }
# A report fd that the caller did not pass at all (closed at start, as when a
# parent could not hand it over) is refused and nothing reaches stdout.
: > "$DOCKER_LOG"
status=0
(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND=true \
  "$ROOT/bin/claude-docker" 3>&- >"$TMP/out" 2>"$TMP/err") || status=$?
[[ "$status" == 2 && ! -s "$TMP/out" && ! -s "$DOCKER_LOG" ]] && grep -q 'not open for writing' "$TMP/err" \
  || { echo "an fd that was never passed was not refused (exit $status): $(cat "$TMP/out" "$TMP/err")" >&2; exit 1; }
# The report fd cannot be forwarded into the session.
status=0
(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_FORWARD_ENV=HARNESS_DOCKER_SESSION_END_FD \
  "$ROOT/bin/claude-docker" 3>/dev/null >/dev/null 2>"$TMP/err" </dev/null) || status=$?
[[ "$status" != 0 ]] && grep -q "cannot be forwarded" "$TMP/err" \
  || { echo "the report fd was not refused in HARNESS_DOCKER_FORWARD_ENV (exit $status)" >&2; exit 1; }
# An fd that is the same file as standard output or error is refused: the
# harness shares both, so a line there could be forged. A pipe is not compared.
: > "$DOCKER_LOG"
status=0
(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND=true \
  "$ROOT/bin/claude-docker" 3>"$TMP/alias.out" >&3 2>"$TMP/err") || status=$?
[[ "$status" == 2 ]] && grep -q 'same file' "$TMP/err" \
  || { echo "an fd aliasing stdout was not refused (exit $status): $(cat "$TMP/err")" >&2; exit 1; }
status=0
(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND=true \
  "$ROOT/bin/claude-docker" 3>"$TMP/alias.out" 2>&3 >/dev/null) || status=$?
[[ "$status" == 2 ]] && grep -q 'same file' "$TMP/alias.out" \
  || { echo "an fd aliasing stderr was not refused (exit $status): $(cat "$TMP/alias.out")" >&2; exit 1; }
[[ ! -s "$DOCKER_LOG" ]] || { echo "an aliased report fd reached docker" >&2; exit 1; }
# The same holds when standard output or error is a pipe: a report fd that is a
# dup of it is refused, and a pipe of its own is accepted.
: > "$DOCKER_LOG"; status=0
out=$(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND=true \
  "$ROOT/bin/claude-docker" 3>&1 2>&1) || status=$?
[[ "$status" == 2 && "$out" == *'same file'* && ! -s "$DOCKER_LOG" ]] \
  || { echo "an fd aliasing a stdout pipe was not refused (exit $status): $out" >&2; exit 1; }
status=0
out=$(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND=true \
  "$ROOT/bin/claude-docker" 2>&1 3>&2 1>/dev/null) || status=$?
[[ "$status" == 2 && "$out" == *'same file'* && ! -s "$DOCKER_LOG" ]] \
  || { echo "an fd aliasing a stderr pipe was not refused (exit $status): $out" >&2; exit 1; }
rm -f "$TMP/own-pipe.out"; : > "$TMP/report3"
status=0
(cd "$project"; printf 'x\n' | env HARNESS_DOCKER_SESSION_END_FD=3 "$ROOT/bin/claude-docker" 3> >(cat > "$TMP/own-pipe.out") >/dev/null 2>&1) || status=$?
wait_for 'grep -q "HARNESS_DOCKER_SESSION_END=" "$TMP/own-pipe.out"' \
  && [[ "$status" == 0 ]] || { echo "a pipe of its own was refused or unused (exit $status)" >&2; exit 1; }
# The report fd and the stop grace come from the caller only: config/.env lines
# for them are ignored.
printf 'HARNESS_DOCKER_SESSION_END_FD=3\nHARNESS_DOCKER_STOP_GRACE=0\n' > "$ENV_FILE"
: > "$TMP/report3"; status=0
out=$(cd "$project"; printf 'x\n' | "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
rm -f "$ENV_FILE"
[[ "$status" == 0 && "$out" == 'got x' && ! -s "$TMP/report3" ]] \
  || { echo "config/.env set the report fd or the stop grace (exit $status): $(cat "$TMP/report3" "$TMP/err")" >&2; exit 1; }
# A read-only fd is refused too: writing the line to it could never work.
: > "$DOCKER_LOG"; echo ro > "$TMP/ro.txt"
status=0
(cd "$project"; env HARNESS_DOCKER_SESSION_END_FD=3 HARNESS_DOCKER_RUN_COMMAND=true \
  "$ROOT/bin/claude-docker" 3<"$TMP/ro.txt" >/dev/null 2>"$TMP/err") || status=$?
[[ "$status" == 2 && ! -s "$DOCKER_LOG" ]] || { echo "a read-only report fd was not refused (exit $status)" >&2; exit 1; }
# The verification exec runs as the session's user, so its cancel marker is not root's.
: > "$DOCKER_LOG"
(cd "$project"; printf 'x\n' | env HARNESS_DOCKER_SESSION_END_FD=3 "$ROOT/bin/claude-docker" 3>"$TMP/report3" >/dev/null 2>&1)
verify_exec=$(grep -A1 '^exec -u tester cid-pinned sh -c $' "$DOCKER_LOG") || true
[[ "$verify_exec" == *session_end_verify* ]] \
  || { echo "the verification exec did not run as the session user" >&2; exit 1; }
# The bounds are accepted, and the fd is not inherited by a docker exec.
status=0
out=$(cd "$project"; printf 'x\n' | env HARNESS_DOCKER_STOP_GRACE=60 HARNESS_DOCKER_SESSION_END_FD=3 \
  "$ROOT/bin/claude-docker" 3>"$TMP/report3" 2>"$TMP/err") || status=$?
[[ "$status" == 0 ]] && grep -q ' exited$' "$TMP/report3" \
  || { echo "HARNESS_DOCKER_STOP_GRACE=60 broke the launch: $(cat "$TMP/report3")" >&2; exit 1; }
[[ ! -s "$FD_LOG" ]] || { echo "a docker exec inherited the report fd: $(cat "$FD_LOG")" >&2; exit 1; }

case_begin "The probe tells whether a tool started under the harness of a session after a"
# The probe tells whether a tool started under the harness of a session after a
# given time is still running. It reads the container and starts nothing.
if [[ -d /proc/self ]]; then
  export HARNESS_PID_FILE="$TMP/harness-probe.pid" TOOL_PID_FILE="$TMP/tool.pid" IGNORE_TERM=0
  rm -f "$TMP/in" "$TMP/err" "$TOOL_PID_FILE"; mkfifo "$TMP/in"; exec 4<>"$TMP/in"
  (cd "$project"; exec 4>&-; HARNESS_DOCKER_REPORT_EXEC_ID=1 exec "$ROOT/bin/claude-docker" < "$TMP/in" > "$TMP/out" 2> "$TMP/err") &
  launcher=$!
  wait_for '[[ -s "$HARNESS_PID_FILE" && -n "$(session_pidfile)" ]]'
  token=$(sed -n 's/^HARNESS_DOCKER_EXEC_ID=//p' "$TMP/err")
  probe() { HARNESS_DOCKER_PROBE="${token_override-$token}" HARNESS_DOCKER_SINCE="$1" "$ROOT/bin/claude-docker"; }
  [[ "$(probe "$(date +%s)")" == idle ]]
  echo tool >&4
  wait_for '[[ -s "$TOOL_PID_FILE" ]]'
  now=$(date +%s)
  : > "$DOCKER_LOG"
  [[ "$(probe "$now")" == busy ]]
  [[ "$(probe $((now - 3600)))" == busy ]]
  # A tool that began before the time asked about does not count.
  [[ "$(probe $((now + 10)))" == idle ]]
  # The probe is one exec into the token's container: no `docker info`, no inspect, no compose.
  [[ "$(grep -c '^exec ' "$DOCKER_LOG")" == 3 ]] && ! grep -qE '^(info|inspect|ps|compose)' "$DOCKER_LOG" \
    || { echo "the probe did more than one exec each" >&2; exit 1; }
  # A leading zero is decimal, not octal.
  [[ "$(probe "0$now")" == busy && "$(probe "00$((now + 10))")" == idle ]]
  echo endtool >&4
  wait_for '! running "$(cat "$TOOL_PID_FILE")"'
  [[ "$(probe "$(date +%s)")" == idle ]]
  # Tokens that name nothing valid fail without an answer.
  for token_override in '' garbage 'cid pinned:1-2-3' 'cid-pinned:../x'; do
    status=0; answer=$(probe "$(date +%s)" 2>"$TMP/probe-err") || status=$?
    [[ "$status" == 1 && -z "$answer" && -s "$TMP/probe-err" ]] || { echo "token '$token_override' not refused" >&2; exit 1; }
  done
  # A well-formed token whose session never existed answers ended. The id is
  # unique to this run: pgrep -f looks at command lines, and a concurrent suite
  # probing its own literal id would otherwise match this run's probe.
  unknown_sid="unknown-$$-$RANDOM"
  token_override="cid-pinned:$unknown_sid"
  status=0; answer=$(probe "$(date +%s)" 2>/dev/null) || status=$?
  [[ "$status" == 0 && "$answer" == ended ]] || { echo "unknown token: $status '$answer'" >&2; exit 1; }
  unset token_override
  status=0; answer=$(MOCK_EXEC_FAIL=1 probe "$(date +%s)" 2>/dev/null) || status=$?
  [[ "$status" == 1 && -z "$answer" ]] || { echo "a failed probe exec answered '$answer'" >&2; exit 1; }
  for since in '' abc -5 1.5; do
    status=0; answer=$(probe "$since" 2>/dev/null) || status=$?
    [[ "$status" == 2 && -z "$answer" ]] || { echo "SINCE '$since' gave status $status" >&2; exit 1; }
  done
  mkfifo "$TMP/in2"; exec 6<>"$TMP/in2"
  # A session that has not started yet answers starting; a cancelled one does not.
  export SESSION_START_DELAY=3 HARNESS_PID_FILE="$TMP/harness-starting2.pid"
  rm -f "$TMP/err"
  (cd "$project"; exec 4>&- 6>&-; HARNESS_DOCKER_REPORT_EXEC_ID=1 exec "$ROOT/bin/claude-docker" < "$TMP/in2" > /dev/null 2> "$TMP/err") &
  starting=$!
  wait_for 'grep -q EXEC_ID "$TMP/err"'
  token=$(sed -n 's/^HARNESS_DOCKER_EXEC_ID=//p' "$TMP/err")
  [[ "$(probe "$(date +%s)")" == starting ]]
  wait_for '[[ -f "$TMP/pids/claude-session-${token#*:}.pid" ]]'
  [[ "$(probe "$(date +%s)")" == idle ]]
  exec 6>&-
  wait_bounded 15 "$starting"
  unset SESSION_START_DELAY
  # An ended session's token answers ended.
  exec 4>&-
  wait_bounded 15 "$launcher"
  status=0; answer=$(probe "$(date +%s)" 2>/dev/null) || status=$?
  [[ "$status" == 0 && "$answer" == ended ]] || { echo "ended session: $status '$answer'" >&2; exit 1; }
  # A cancel marker without a launcher or a heartbeat answers ended too.
  fake_sid="fake2-$$-$RANDOM"
  : > "$TMP/pids/claude-session-$fake_sid.cancelled"
  token_override="cid-pinned:$fake_sid"
  status=0; answer=$(probe "$(date +%s)" 2>/dev/null) || status=$?
  [[ "$status" == 0 && "$answer" == ended ]] || { echo "cancelled session: $status '$answer'" >&2; exit 1; }
  unset token_override
  rm -f "$TMP/pids/claude-session-$fake_sid.cancelled"
  # A fresh heartbeat in any generation keeps the answer starting, so a
  # launcher in another process namespace is not taken for ended.
  # Its own generation directory, so the ended session's watchdog cannot
  # remove it together with its empty heartbeat directory.
  mkdir -p "$ROOT/config/.generations/gen-x"
  touch "$ROOT/config/.generations/gen-x/${token#*:}.hb"
  [[ "$(probe "$(date +%s)")" == starting ]] || { echo "a fresh heartbeat did not keep starting" >&2; exit 1; }
  rm -f "$ROOT/config/.generations/gen-x/${token#*:}.hb"
  [[ "$(probe "$(date +%s)")" == ended ]] || { echo "no pidfile, no heartbeat, no launcher did not answer ended" >&2; exit 1; }
  # A probe that answers ended for a session that has not started cancels a
  # wrapper that starts later: it exits 143 and never runs its harness.
  late_sid="late9-$$-$RANDOM"
  rm -f "$TMP/pids/claude-session-$late_sid.cancelled" "$HARNESS_PID_FILE"
  token_override="cid-pinned:$late_sid"
  status=0; answer=$(probe "$(date +%s)" 2>/dev/null) || status=$?
  unset token_override
  [[ "$status" == 0 && "$answer" == ended && -e "$TMP/pids/claude-session-$late_sid.cancelled" ]] \
    || { echo "probe of an unstarted session: $status '$answer'" >&2; exit 1; }
  status=0
  (cd "$project"; env CLAUDE_SESSION_ID="$late_sid" HARNESS_DOCKER_SESSION_PID_DIR="$TMP/pids" "$TMP/session-bin/claude-session" </dev/null >/dev/null 2>&1) || status=$?
  [[ "$status" == 143 && ! -e "$HARNESS_PID_FILE" ]] || { echo "a wrapper started after the probe was not cancelled (exit $status)" >&2; exit 1; }
  unset token_override
fi

# A HUP to one session's wrapper ends that session only, whoever sends it (the
# launcher's stop, its watchdog, the reaper of stale sessions). A non-TTY
# `docker exec` starts every wrapper in one process group that none of them
# leads; a TTY one starts each wrapper in a session of its own. The python
# starter recreates both, then exits, so nothing of this suite shares the
# wrappers' group. A host without setsid(1) gets a stand-in with its semantics
# for the wrapper's own re-exec.
mkdir -p "$TMP/setsid-bin"
if ! command -v setsid >/dev/null 2>&1; then
  cat > "$TMP/setsid-bin/setsid" <<'EOF'
#!/usr/bin/env python3
import os, sys
os.setsid()
os.execvp(sys.argv[1], sys.argv[1:])
EOF
  chmod +x "$TMP/setsid-bin/setsid"
fi
start_two_sessions() {
  local layout="$1" first="$2" second="$3" sid
  for sid in "$first" "$second"; do
    rm -f "$TMP/pids/claude-session-$sid.pid" "$TMP/tool-$sid.pid"
  done
  env PATH="$TMP/setsid-bin:$PATH" python3 -c '
import os, sys
layout, wrapper, pid_dir = sys.argv[1:4]
if os.fork() != 0:
    os.wait()
    sys.exit(0)
if layout == "shared":
    os.setsid()
for sid in sys.argv[4:]:
    if os.fork() == 0:
        if layout == "own":
            os.setsid()
        os.environ["CLAUDE_SESSION_ID"] = sid
        os.environ["HARNESS_DOCKER_RUN_COMMAND"] = "sleep 3001 & echo $! > " + pid_dir + "/tool-" + sid + ".pid; wait"
        os.execv(wrapper, [wrapper])
' "$layout" "$TMP/session-bin/claude-session" "$TMP" "$first" "$second" </dev/null >/dev/null 2>&1
  for sid in "$first" "$second"; do
    wait_for "[[ -s '$TMP/pids/claude-session-$sid.pid' && -s '$TMP/tool-$sid.pid' ]]"
    cleanup_pids+=("$(cat "$TMP/pids/claude-session-$sid.pid")" "$(cat "$TMP/tool-$sid.pid")")
  done
}
for layout in shared own; do
  case_begin "A HUP to one of two sessions (wrapper group: $layout) leaves the other running"
  first="hup-a-$layout-$$" second="hup-b-$layout-$$"
  start_two_sessions "$layout" "$first" "$second"
  first_wrapper=$(cat "$TMP/pids/claude-session-$first.pid") first_tool=$(cat "$TMP/tool-$first.pid")
  second_wrapper=$(cat "$TMP/pids/claude-session-$second.pid") second_tool=$(cat "$TMP/tool-$second.pid")
  kill -HUP "$first_wrapper"
  # The wrapper signals its group last, so once it is gone every signal it sent has landed.
  wait_for "! running $first_wrapper && ! running $first_tool"
  running "$second_wrapper" && running "$second_tool" \
    || { echo "$layout: a HUP to one session also ended the other" >&2; exit 1; }
  kill -HUP "$second_wrapper"
  wait_for "! running $second_wrapper && ! running $second_tool"
done

case_begin "The probe tells a supervisor that this launcher stops its session on a signal"
# The probe tells a supervisor that this launcher stops its session on a signal.
features_file="$TMP/features"
HARNESS_DOCKER_PRINT_FEATURES=1 "$ROOT/bin/codex-docker" --version > "$features_file"
grep -qx stop_on_signal "$features_file"
for feature in run_command run_command_forward_env turn_activity session_end_report; do
  grep -qx "$feature" "$features_file" || { echo "missing feature: $feature" >&2; exit 1; }
done
echo "session stop tests passed"
