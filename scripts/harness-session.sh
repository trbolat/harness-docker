#!/bin/sh
# Wrapper that keeps a supervising shell alive around a coding-agent harness
# so host-side cleanup can always deliver SIGHUP to it, including non-TTY
# callers such as automation/IDE wrappers. The shell leads a process group of
# its own that holds the harness and its children, so ending the session ends
# exactly that group and never another session's processes.

SESSION_COMMAND=$(basename "$0")
HARNESS=${SESSION_COMMAND%-session}

case "$HARNESS" in
    claude|codex|pi|vibe|opencode|agy) ;;
    *)
        echo "Unsupported session command: $SESSION_COMMAND" >&2
        exit 64
        ;;
esac

# `docker exec -t` makes this shell the leader of its own session, but a
# non-TTY `docker exec` leaves it in one process group shared by every other
# non-TTY exec in the container, so the cleanup below, which signals this
# shell's group, would end all of those sessions too. Such a shell re-executes
# itself under setsid first. setsid forks only when its caller already leads a
# group, which this shell does not, so the PID stays the one the launcher and
# the pidfile know. A host without /proc (a test on a macOS host) asks ps.
shell_process_group() {
    if [ -r "/proc/$$/stat" ]; then
        read -r stat < "/proc/$$/stat"
        # The command name can contain spaces and parentheses; the group is
        # the third field after its last ")".
        # shellcheck disable=SC2086
        set -- ${stat##*") "}
        echo "$3"
        return
    fi
    ps -o pgid= -p "$$" | tr -d ' '
}
# A group that cannot be read fails the session rather than re-executing
# forever: the re-executed shell would ask again and get the same answer.
SHELL_GROUP=$(shell_process_group)
if [ -z "$SHELL_GROUP" ]; then
    echo "$SESSION_COMMAND: cannot read this shell's process group" >&2
    exit 70
fi
if [ "$SHELL_GROUP" != "$$" ]; then
    exec setsid "$0" "$@"
fi

# `docker exec` starts processes with umask 000, unlike the container's own
# init (022), so without this every file a session writes into the mounted
# host directories is group- and world-writable, and tools that check
# permissions refuse it.
umask 022

SESSION_VAR=$(printf '%s_SESSION_ID' "$HARNESS" | tr '[:lower:]' '[:upper:]')
eval "SESSION_ID=\${$SESSION_VAR:-}"

PID_FILE=""
if [ -n "$SESSION_ID" ]; then
    SESSION_PID_DIR=${HARNESS_DOCKER_SESSION_PID_DIR:-/tmp}
    case "$SESSION_PID_DIR" in /*) ;; *) echo "HARNESS_DOCKER_SESSION_PID_DIR must be absolute" >&2; exit 64 ;; esac
    mkdir -p "$SESSION_PID_DIR"
    PID_FILE="$SESSION_PID_DIR/$HARNESS-session-${SESSION_ID}.pid"
    echo $$ > "$PID_FILE"
    # A launcher that was stopped before this session started leaves this
    # marker. It writes the marker before it looks for the pidfile written above,
    # so either it finds that pidfile or this check finds its marker.
    CANCEL_FILE="$SESSION_PID_DIR/$HARNESS-session-${SESSION_ID}.cancelled"
    if [ -e "$CANCEL_FILE" ]; then
        # busybox rm -f exits 1 if the launcher removed these first; the
        # cancellation is still complete.
        rm -f "$PID_FILE" "$CANCEL_FILE" 2>/dev/null || :
        exit 143
    fi
fi

HARNESS_PID=""

# True while a process other than this shell is left in its process group,
# which this shell leads (see the setsid step above). A zombie no longer runs
# anything. Called from cleanup only. The container has /proc; a host without it (a test on a
# macOS host) falls back to ps, and to the harness process alone when even
# ps cannot report process groups.
# shellcheck disable=SC2329
session_running() {
    if [ -d /proc/self ]; then
        # One awk process per tick: the shell read builtin it replaced spins
        # in busybox 1.38 ash after a caught signal (Wolfi), which stalled
        # cleanup. LC_ALL=C matches bytes, so a command name that is not
        # valid UTF-8 cannot break the ")" regex below. getline in BEGIN keeps
        # a /proc entry that exits during the scan from aborting busybox awk,
        # and close() keeps the descriptor count bounded. The command name can
        # contain spaces and parentheses, so keep the fields after its last ")".
        LC_ALL=C awk -v shell="$$" '
            BEGIN {
                if ((getline self_stat < "/proc/self/stat") > 0) {
                    split(self_stat, self_fields, " ")
                    self_pid = self_fields[1] + 0
                    close("/proc/self/stat")
                }
                found = 0
                for (i = 1; i < ARGC; i++) {
                    file = ARGV[i]
                    line = ""
                    if ((getline line < file) <= 0) {
                        close(file)
                        continue
                    }
                    close(file)
                    split(line, head, " ")
                    pid = head[1] + 0
                    if (pid == shell || pid == self_pid) continue
                    rest = line
                    sub(/^.*\) /, "", rest)
                    split(rest, fields, " ")
                    if (fields[1] != "Z" && fields[3] + 0 == shell) {
                        found = 1
                        break
                    }
                }
                exit(found ? 0 : 1)
            }
        ' /proc/[0-9]*/stat
        return $?
    fi
    # No /proc: list every process with its group and state, and wait for the
    # lister to exit before the list is judged. busybox ps (the container
    # image) is not asked for these columns because it may lack them; it
    # always has /proc, so it never reaches this branch. The lister runs as a
    # child of this shell, inside this process group: one still running would
    # report itself as a live member and make every wait here run the full
    # 2 s, so it must be gone first. If ps cannot list, only the harness is
    # checked.
    if [ -z "$PS_LIST_FILE" ]; then
        [ -n "$HARNESS_PID" ] && kill -0 "$HARNESS_PID" 2>/dev/null
        return
    fi
    ps -A -o pid=,pgid=,stat= > "$PS_LIST_FILE" 2>/dev/null &
    ps_pid=$!
    wait "$ps_pid" || {
        [ -n "$HARNESS_PID" ] && kill -0 "$HARNESS_PID" 2>/dev/null
        return
    }
    # The lister records itself; it is skipped together with this shell.
    while IFS=' ' read -r pid pgid state; do
        [ "$pid" = "$$" ] && continue
        [ "$pid" = "$ps_pid" ] && continue
        [ "$pgid" = "$$" ] || continue
        case "$state" in Z*) continue ;; esac
        return 0
    done < "$PS_LIST_FILE"
    return 1
}

# Invoked indirectly by the traps below. The session's processes get up to 2
# seconds to exit on TERM; a stopping launcher waits for this shell, so it
# should not wait longer than they need.
# shellcheck disable=SC2329
cleanup() {
    trap '' HUP TERM INT EXIT
    # The stop exec may remove the pidfile at the same time.
    [ -n "$PID_FILE" ] && rm -f "$PID_FILE" 2>/dev/null || :
    kill -TERM 0 2>/dev/null
    # File for the ps fallback of session_running, which is the only caller.
    # Without it the lister would have to run in a subshell, and a subshell
    # lives in this process group.
    PS_LIST_FILE=$(mktemp "${TMPDIR:-/tmp}/harness-session-ps.XXXXXX") 2>/dev/null || PS_LIST_FILE=""
    ticks=20
    while [ "$ticks" -gt 0 ] && session_running; do
        sleep 0.1
        ticks=$((ticks - 1))
    done
    [ -n "$PS_LIST_FILE" ] && rm -f "$PS_LIST_FILE"
    kill -KILL 0 2>/dev/null
}

trap cleanup HUP TERM INT EXIT

# Duplicate stdin before backgrounding so non-interactive callers keep a live
# input stream while this shell remains resident for signal handling.
exec 3<&0
# A caller's per-session directory (HARNESS_DOCKER_PATH_PREPEND, already
# checked by the launcher) goes first on PATH for the harness or command, which
# starts below with the prefixed PATH in its own environment only. This shell's
# PATH stays as it is, so the helpers of the cleanup trap (sleep, mktemp, ps)
# never resolve through the caller's directory, and the programs started below
# are resolved to absolute paths before the prefix applies, so a file of the
# same name in that directory cannot replace them. The variable stays
# exported: login shells that the harness starts reset PATH, and
# scripts/profile-path.sh puts the directory back.
CHILD_PATH=$PATH
if [ -n "${HARNESS_DOCKER_PATH_PREPEND:-}" ]; then
    CHILD_PATH="$HARNESS_DOCKER_PATH_PREPEND:$PATH"
fi
HARNESS_BIN=$(command -v "$HARNESS" 2>/dev/null) || HARNESS_BIN=$HARNESS
# A harness installed at a fixed absolute image path (the Antigravity CLI) is
# named by absolute path in HARNESS_BINARY so a user-writable PATH directory
# cannot shadow it with a self-installed update. A wrapper on an image from
# before this never sees the variable, so no version negotiation is needed.
# The variable is unset after it is read, so a command run started instead of
# the harness does not see it (docs/security.md).
case "${HARNESS_BINARY:-}" in
    /*) if [ -x "$HARNESS_BINARY" ]; then HARNESS_BIN=$HARNESS_BINARY; fi ;;
esac
unset HARNESS_BINARY
SH_BIN=$(command -v sh 2>/dev/null) || SH_BIN="sh"
# A command run replaces the harness: the launcher names the command in
# HARNESS_DOCKER_RUN_COMMAND and nothing else starts. It is taken out of the
# environment so that the command does not inherit its own text. The wait below
# reports its status, or 128 plus the number of the signal that killed it.
if [ "${HARNESS_DOCKER_RUN_COMMAND+x}" = x ]; then
    RUN_COMMAND=$HARNESS_DOCKER_RUN_COMMAND
    unset HARNESS_DOCKER_RUN_COMMAND
    PATH=$CHILD_PATH "$SH_BIN" -c "$RUN_COMMAND" <&3 &
else
    PATH=$CHILD_PATH "$HARNESS_BIN" "$@" <&3 &
fi
HARNESS_PID=$!
wait "$HARNESS_PID" 2>/dev/null
EXIT_CODE=$?

trap - HUP TERM INT EXIT
exec 3<&-
[ -n "$PID_FILE" ] && rm -f "$PID_FILE" 2>/dev/null || :
exit "$EXIT_CODE"
