# shellcheck shell=bash
# Go build cache daemon hook, sourced by scripts/entrypoint.sh and by
# test/test-entrypoint-go-cache-daemon.sh. It does nothing unless
# GO_CACHE_DAEMON is yes, which the compose override sets, so that a plain
# `docker run` without that environment still starts. The settings are checked
# in the foreground because a bad one has to stop the container start, which a
# supervisor in the background cannot do. See docs/setup.md and
# docs/go-cache-daemon-spec.md.
if [[ "${GO_CACHE_DAEMON:-}" == yes ]]; then
  go_cache_daemon_fallback_dir="${GO_CACHE_DAEMON_FALLBACK_DIR:?GO_CACHE_DAEMON_FALLBACK_DIR must be set when GO_CACHE_DAEMON=yes}"
  go_cache_daemon_flags=(
    --socket "${GO_CACHE_DAEMON_SOCKET:?GO_CACHE_DAEMON_SOCKET must be set when GO_CACHE_DAEMON=yes}"
    --ram-dir "${GO_CACHE_DAEMON_RAM_DIR:?GO_CACHE_DAEMON_RAM_DIR must be set when GO_CACHE_DAEMON=yes}"
    --ram-max "${GO_CACHE_DAEMON_RAM_SOFT_MAX:?GO_CACHE_DAEMON_RAM_SOFT_MAX must be set when GO_CACHE_DAEMON=yes}"
    --ram-hard-max "${GO_CACHE_DAEMON_RAM_HARD_MAX:?GO_CACHE_DAEMON_RAM_HARD_MAX must be set when GO_CACHE_DAEMON=yes}"
    --disk-dir "${GO_CACHE_DAEMON_DISK_DIR:?GO_CACHE_DAEMON_DISK_DIR must be set when GO_CACHE_DAEMON=yes}"
    --disk-max "${GO_CACHE_DAEMON_DISK_MAX:?GO_CACHE_DAEMON_DISK_MAX must be set when GO_CACHE_DAEMON=yes}"
    --admit "${GO_CACHE_DAEMON_ADMIT:?GO_CACHE_DAEMON_ADMIT must be set when GO_CACHE_DAEMON=yes}"
    "--promote-on-disk-hit=${GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT:?GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT must be set when GO_CACHE_DAEMON=yes}"
    --watch-worktrees "${GO_CACHE_DAEMON_WATCH_WORKTREES:?GO_CACHE_DAEMON_WATCH_WORKTREES must be set when GO_CACHE_DAEMON=yes}"
    --idle-shrink "${GO_CACHE_DAEMON_IDLE_SHRINK:?GO_CACHE_DAEMON_IDLE_SHRINK must be set when GO_CACHE_DAEMON=yes}"
    --stats-interval "${GO_CACHE_DAEMON_STATS_INTERVAL:?GO_CACHE_DAEMON_STATS_INTERVAL must be set when GO_CACHE_DAEMON=yes}"
    "--flush-on-shutdown=${GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN:?GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN must be set when GO_CACHE_DAEMON=yes}"
    --fallback-dir "$go_cache_daemon_fallback_dir"
    --log-dir "${GO_CACHE_DAEMON_LOG_DIR:?GO_CACHE_DAEMON_LOG_DIR must be set when GO_CACHE_DAEMON=yes}"
  )
  go_cache_daemon_client_flags=(
    --socket "${GO_CACHE_DAEMON_SOCKET:?GO_CACHE_DAEMON_SOCKET must be set when GO_CACHE_DAEMON=yes}"
    --fallback-dir "$go_cache_daemon_fallback_dir"
    --rpc-timeout "${GO_CACHE_DAEMON_RPC_TIMEOUT:?GO_CACHE_DAEMON_RPC_TIMEOUT must be set when GO_CACHE_DAEMON=yes}"
    --log-dir "${GO_CACHE_DAEMON_LOG_DIR:?GO_CACHE_DAEMON_LOG_DIR must be set when GO_CACHE_DAEMON=yes}"
  )
  go_cache_daemon_ram_fs_path="$GO_CACHE_DAEMON_RAM_DIR"
  while [[ ! -e "$go_cache_daemon_ram_fs_path" ]]; do
    go_cache_daemon_ram_fs_path="$(dirname "$go_cache_daemon_ram_fs_path")"
  done
  if ! go_cache_daemon_ram_fs="$(stat -f -c %T "$go_cache_daemon_ram_fs_path" 2>/dev/null)"; then
    echo "GO_CACHE_DAEMON_RAM_DIR $GO_CACHE_DAEMON_RAM_DIR: cannot determine the filesystem type of $go_cache_daemon_ram_fs_path" >&2
    exit 1
  fi
  if [[ "$go_cache_daemon_ram_fs" != tmpfs ]]; then
    echo "GO_CACHE_DAEMON_RAM_DIR $GO_CACHE_DAEMON_RAM_DIR is on $go_cache_daemon_ram_fs, not a tmpfs; the daemon's RAM tier needs the tmpfs mount at /tmp/go-cache-daemon" >&2
    exit 1
  fi
  install -d -o "$HOST_USER" -g "$HOST_USER" /tmp/go-cache-daemon \
    "$GO_CACHE_DAEMON_RAM_DIR" "$go_cache_daemon_fallback_dir" \
    "$GO_CACHE_DAEMON_DISK_DIR" "$GO_CACHE_DAEMON_LOG_DIR"
  gosu "$HOST_USER" /usr/local/bin/go-cache-daemon supervise --check "${go_cache_daemon_flags[@]}"
  gosu "$HOST_USER" /usr/local/bin/go-cache-daemon client --check "${go_cache_daemon_client_flags[@]}"
  gosu "$HOST_USER" /usr/local/bin/go-cache-daemon supervise "${go_cache_daemon_flags[@]}" &
  go_cache_daemon_supervisor_pid=$!
fi

# Runs the container command as the host user with the supervisor alive.
# scripts/entrypoint.sh calls this instead of its exec when GO_CACHE_DAEMON is
# yes: the command runs in the background so docker stop's SIGTERM, sent to
# the whole process group by TINI_KILL_PROCESS_GROUP, is trapped here while the
# supervisor forwards it to the daemon. Once the command has ended this waits
# for the supervisor, so the daemon's shutdown flush finishes, and returns the
# command's status. The trap has a handler instead of ignoring TERM, whose
# ignore the children would inherit.
go_cache_daemon_run_command() {
  local command_pid status=0
  go_cache_daemon_stopping=0
  trap 'go_cache_daemon_stopping=1' TERM INT
  # <&0 keeps the command's stdin: a background job of a non-interactive shell
  # would otherwise read /dev/null.
  gosu "$HOST_USER" "$@" <&0 &
  command_pid=$!
  while true; do
    if wait "$command_pid"; then status=0; else status=$?; fi
    kill -0 "$command_pid" 2>/dev/null || break
  done
  # docker stop's group signal already reached the supervisor; a command that
  # ended on its own did not, so it is told to stop here.
  if [[ "$go_cache_daemon_stopping" == 0 ]]; then
    kill -TERM "$go_cache_daemon_supervisor_pid" 2>/dev/null || true
  fi
  wait "$go_cache_daemon_supervisor_pid" 2>/dev/null || true
  return "$status"
}
