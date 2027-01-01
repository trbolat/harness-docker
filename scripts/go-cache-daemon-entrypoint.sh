# shellcheck shell=bash
# Go build cache daemon hook, sourced by scripts/entrypoint.sh and by
# test/test-entrypoint-go-cache-daemon.sh. It does nothing unless
# GO_CACHE_DAEMON is yes, which the compose override sets, so a plain
# `docker run` without that environment must still start. With the daemon on it
# creates the daemon's directories owned by the host user, validates the
# settings in the foreground with `supervise --check` (fail-closed: a bad
# setting stops the container start) and starts the supervisor in the
# background as the host user. Every setting is required and named in the
# failure; the controller does not validate their syntax. See docs/setup.md
# and docs/go-cache-daemon-spec.md.
if [[ "${GO_CACHE_DAEMON:-}" == yes ]]; then
  go_cache_daemon_flags=(
    --socket "${GO_CACHE_DAEMON_SOCKET:?GO_CACHE_DAEMON_SOCKET must be set when GO_CACHE_DAEMON=yes}"
    --ram-dir "${GO_CACHE_DAEMON_RAM_DIR:?GO_CACHE_DAEMON_RAM_DIR must be set when GO_CACHE_DAEMON=yes}"
    --ram-max "${GO_CACHE_DAEMON_RAM_SOFT_MAX:?GO_CACHE_DAEMON_RAM_SOFT_MAX must be set when GO_CACHE_DAEMON=yes}"
    --ram-hard-max "${GO_CACHE_DAEMON_RAM_HARD_MAX:?GO_CACHE_DAEMON_RAM_HARD_MAX must be set when GO_CACHE_DAEMON=yes}"
    --disk-dir "${GO_CACHE_DAEMON_DISK_DIR:?GO_CACHE_DAEMON_DISK_DIR must be set when GO_CACHE_DAEMON=yes}"
    --disk-max "${GO_CACHE_DAEMON_DISK_MAX:?GO_CACHE_DAEMON_DISK_MAX must be set when GO_CACHE_DAEMON=yes}"
    --admit "${GO_CACHE_DAEMON_ADMIT:?GO_CACHE_DAEMON_ADMIT must be set when GO_CACHE_DAEMON=yes}"
    --hint-mode "${GO_CACHE_DAEMON_HINT_MODE:?GO_CACHE_DAEMON_HINT_MODE must be set when GO_CACHE_DAEMON=yes}"
    "--promote-on-disk-hit=${GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT:?GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT must be set when GO_CACHE_DAEMON=yes}"
    --watch-worktrees "${GO_CACHE_DAEMON_WATCH_WORKTREES:?GO_CACHE_DAEMON_WATCH_WORKTREES must be set when GO_CACHE_DAEMON=yes}"
    --idle-shrink "${GO_CACHE_DAEMON_IDLE_SHRINK:?GO_CACHE_DAEMON_IDLE_SHRINK must be set when GO_CACHE_DAEMON=yes}"
    --stats-interval "${GO_CACHE_DAEMON_STATS_INTERVAL:?GO_CACHE_DAEMON_STATS_INTERVAL must be set when GO_CACHE_DAEMON=yes}"
    "--flush-on-shutdown=${GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN:?GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN must be set when GO_CACHE_DAEMON=yes}"
    --log-dir "${GO_CACHE_DAEMON_LOG_DIR:?GO_CACHE_DAEMON_LOG_DIR must be set when GO_CACHE_DAEMON=yes}"
  )
  go_cache_daemon_fallback_dir="${GO_CACHE_DAEMON_FALLBACK_DIR:?GO_CACHE_DAEMON_FALLBACK_DIR must be set when GO_CACHE_DAEMON=yes}"
  install -d -o "$HOST_USER" -g "$HOST_USER" /tmp/go-cache-daemon \
    "$GO_CACHE_DAEMON_RAM_DIR" "$go_cache_daemon_fallback_dir" \
    "$GO_CACHE_DAEMON_DISK_DIR" "$GO_CACHE_DAEMON_LOG_DIR"
  gosu "$HOST_USER" /usr/local/bin/go-cache-daemon supervise --check "${go_cache_daemon_flags[@]}"
  gosu "$HOST_USER" /usr/local/bin/go-cache-daemon supervise "${go_cache_daemon_flags[@]}" &
fi
