#!/bin/bash
# Keeps the sandbox from filling the host disk; the entrypoint starts it in the background as the host user.
#
# Go's build cache lives in the container's writable layer, and Go itself only drops entries unused for five days,
# so a busy week of worktrees grows it past hundreds of gigabytes. Each pass trims it by least-recent use: Go
# refreshes an entry's mtime when a build uses it (at most hourly), so an old mtime marks a cold entry. `go clean
# -cache` is deliberately not used: it drops the hot set too and forces full rebuilds.
#
# Rebuilding a Compose image under a fixed tag leaves the previous image dangling, so each pass also prunes dangling
# images. It calls the real Docker binary because the session wrapper blocks bulk cleanup; tagged images and the
# build cache are left alone.
#
# ragnar-cr keeps each review run (two full checkouts of the reviewed branches, up to hundreds of megabytes) as the
# parent of a later --recheck. Nobody here rechecks, so a run is removed a day after it was made. The directory's own
# mtime is when ragnar-cr created it; a review lasts well under an hour, so a day-old run is never one still running.
set -euo pipefail

: "${GOCACHE:?GOCACHE must name the Go build cache}"
: "${GO_CACHE_CAP_GB:?GO_CACHE_CAP_GB must be the cache size in GB above which cold entries are removed}"
[[ "$GO_CACHE_CAP_GB" =~ ^[0-9]+$ ]] || { echo "disk-housekeeping: GO_CACHE_CAP_GB is not a whole number: $GO_CACHE_CAP_GB" >&2; exit 1; }
: "${RAGNAR_CR_RUNS_DIR:?RAGNAR_CR_RUNS_DIR must name the directory ragnar-cr keeps its review runs in}"

PASS_INTERVAL_SECONDS=900
# Unused for a day first, then six hours, then two: busy worktrees grow the cache by gigabytes an hour, so a
# six-hour floor alone can stay far above the cap. An entry used within the last two hours is never removed.
TRIM_AGES_MINUTES=(1440 360 120)
DOCKER_REAL=/usr/libexec/docker-real/docker
REVIEW_RUN_MAX_AGE_MINUTES=1440

log() { echo "disk-housekeeping: $*" >&2; }

cache_kb() { du -sk "$GOCACHE" | cut -f1; }

trim_go_cache() {
  [[ -d "$GOCACHE" ]] || return 0
  local cap_kb=$((GO_CACHE_CAP_GB * 1024 * 1024)) before_kb age
  before_kb=$(cache_kb)
  (( before_kb > cap_kb )) || return 0
  for age in "${TRIM_AGES_MINUTES[@]}"; do
    # Entries are <hash>-a (action) and <hash>-d (output); README and the trim stamps stay.
    find "$GOCACHE" -type f -name '*-[ad]' -mmin "+$age" -delete
    (( $(cache_kb) > cap_kb )) || break
  done
  log "Go build cache trimmed from $((before_kb / 1024 / 1024)) GB to $(( $(cache_kb) / 1024 / 1024 )) GB (cap $GO_CACHE_CAP_GB GB)"
}

# Runs sit at <repo>-<hash>/<pr>/run-<n>, range reviews at <repo>-<hash>/ranges/<a...b>/run-<n>.
remove_old_review_runs() {
  [[ -d "$RAGNAR_CR_RUNS_DIR" ]] || return 0
  local runs
  runs=$(find "$RAGNAR_CR_RUNS_DIR" -mindepth 3 -maxdepth 4 -type d -name 'run-[0-9]*' -mmin "+$REVIEW_RUN_MAX_AGE_MINUTES" -prune -print)
  [[ -n "$runs" ]] || return 0
  while read -r run; do rm -rf "$run"; done <<<"$runs"
  log "removed $(wc -l <<<"$runs") ragnar-cr review runs older than a day"
}

prune_dangling_images() {
  local reclaimed
  reclaimed=$("$DOCKER_REAL" image prune --force | grep '^Total reclaimed space:')
  [[ "$reclaimed" == 'Total reclaimed space: 0B' ]] || log "dangling images pruned; $reclaimed"
}

if [[ "${1:-}" == --once ]]; then
  trim_go_cache
  remove_old_review_runs
  prune_dangling_images
  exit 0
fi

# Each pass is its own process so a failed one (a cache entry Go removed mid-walk) is logged and retried at the next
# pass instead of ending the loop; errexit does not apply inside a subshell on the left of ||.
while true; do
  "$0" --once || log "pass failed (exit $?); retrying in $PASS_INTERVAL_SECONDS s"
  sleep "$PASS_INTERVAL_SECONDS"
done
