#!/bin/bash
# Keeps the Go build cache below GO_CACHE_CAP_GB; the entrypoint starts it in the background as the host user.
#
# GOCACHE lives in the container's writable layer, and Go itself only drops entries unused for five days. Build
# cache keys include the worktree path, so many worktrees each produce their own entries and a busy container can
# grow the cache by tens of gigabytes within hours.
#
# A pass trims cold entries oldest first, judged by mtime: Go refreshes an entry's mtime when a build uses it, at
# most once an hour, so an entry used within the last hour always has an mtime inside the two-hour window and the
# floor never removes it. The extra four-hour and three-hour steps keep a busy container, which can hold tens of GB
# in the two-to-six-hour band, from dropping that whole band by jumping from six hours straight to two.
#
# `go clean -cache` is not used: it drops the hot set too and forces full rebuilds. `-trimpath` is not used to share
# entries across worktrees: code that locates files through runtime.Caller and debugger path mapping break under
# it, and the cache would still grow without a cap.
set -euo pipefail

PASS_INTERVAL_SECONDS=300
TRIM_AGES_MINUTES=(1440 360 240 180 120)

log() { echo "go-cache-trim: $*" >&2; }

require_settings() {
  [[ -n "${GOCACHE:-}" ]] || { log "GOCACHE must name the Go build cache"; exit 1; }
  [[ -n "${GO_CACHE_CAP_GB:-}" ]] || { log "GO_CACHE_CAP_GB must set the cache cap in GB"; exit 1; }
  [[ "$GO_CACHE_CAP_GB" =~ ^[1-9][0-9]*$ ]] || {
    log "GO_CACHE_CAP_GB is not a positive whole number: $GO_CACHE_CAP_GB"
    exit 1
  }
}

cache_kb() { du -sk "$GOCACHE" | cut -f1; }

trim_go_cache() {
  [[ -d "$GOCACHE" ]] || return 0
  local cap_kb=$((GO_CACHE_CAP_GB * 1024 * 1024)) before_kb age
  before_kb=$(cache_kb)
  ((before_kb > cap_kb)) || return 0
  for age in "${TRIM_AGES_MINUTES[@]}"; do
    # Entries are <hash>-a (action) and <hash>-d (output); README and the trim stamps stay.
    find "$GOCACHE" -type f -name '*-[ad]' -mmin "+$age" -delete
    (($(cache_kb) > cap_kb)) || break
  done
  log "Go build cache trimmed from $((before_kb / 1024 / 1024)) GB to $(($(cache_kb) / 1024 / 1024)) GB (cap $GO_CACHE_CAP_GB GB)"
}

if (($# > 1)); then
  log "expected at most one argument, got $#"
  exit 1
fi

if (($# == 1)); then
  case "$1" in
    --check)
      require_settings
      exit 0
      ;;
    --once)
      require_settings
      trim_go_cache
      exit 0
      ;;
    *)
      log "unknown argument: $1"
      exit 1
      ;;
  esac
fi

require_settings
# Each pass is its own process so a failed one (a cache entry Go removed mid-walk) is logged and retried at the next
# pass instead of ending the loop; errexit does not apply inside a subshell on the left of ||.
while true; do
  "$0" --once || log "pass failed (exit $?); retrying in $PASS_INTERVAL_SECONDS s"
  sleep "$PASS_INTERVAL_SECONDS"
done
