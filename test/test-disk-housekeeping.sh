#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"

PASS=0
FAIL=0
ok()   { echo "  PASS: $1"; PASS=$((PASS+1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL+1)); }

TMP_ROOT=$(mktemp -d)
trap 'rm -rf "$TMP_ROOT"' EXIT
FAKE_DOCKER="$TMP_ROOT/docker-real"
SCRIPT="$TMP_ROOT/disk-housekeeping"
export FAKE_DOCKER_LOG="$TMP_ROOT/docker.log"

cat > "$FAKE_DOCKER" <<'EOF'
#!/bin/bash
set -euo pipefail
printf '%s\n' "$*" >> "${FAKE_DOCKER_LOG:?}"
printf 'Deleted: sha256:0123\n\nTotal reclaimed space: %s\n' "${FAKE_RECLAIMED:?}"
EOF
chmod +x "$FAKE_DOCKER"
sed "s|/usr/libexec/docker-real/docker|$FAKE_DOCKER|g" "$ROOT/scripts/disk-housekeeping.sh" > "$SCRIPT"
chmod +x "$SCRIPT"

# A cache entry last used <hours> ago, with content so the cache is never empty.
entry() {
  local path="$1" hours="$2"
  mkdir -p "$(dirname "$path")"
  head -c 8192 /dev/zero > "$path"
  python3 -c 'import os, sys, time; t = time.time() - float(sys.argv[2]) * 3600; os.utime(sys.argv[1], (t, t))' "$path" "$hours"
}

new_cache() {
  local cache="$TMP_ROOT/$1"
  entry "$cache/aa/cold-a" 30
  entry "$cache/aa/cold-d" 30
  entry "$cache/bb/warm-a" 10
  entry "$cache/bb/warm-d" 10
  entry "$cache/dd/recent-a" 3
  entry "$cache/dd/recent-d" 3
  entry "$cache/cc/hot-a" 1
  entry "$cache/cc/hot-d" 1
  entry "$cache/trim.txt" 30
  entry "$cache/README" 30
  printf '%s' "$cache"
}

RUNS="$TMP_ROOT/review-runs"

run_once() {
  : > "$FAKE_DOCKER_LOG"
  env GOCACHE="$1" GO_CACHE_CAP_GB="$2" FAKE_RECLAIMED="$3" RAGNAR_CR_RUNS_DIR="$RUNS" "$SCRIPT" --once 2> "$TMP_ROOT/stderr"
}

# A review run directory made <hours> ago, holding a file so a removal is visible.
review_run() {
  local path="$RUNS/$1" hours="$2"
  mkdir -p "$path/project-source-branch"
  touch "$path/project-source-branch/main.go"
  python3 -c 'import os, sys, time; t = time.time() - float(sys.argv[2]) * 3600; os.utime(sys.argv[1], (t, t))' "$path" "$hours"
}

echo
echo "disk-housekeeping"

cache=$(new_cache over-cap)
run_once "$cache" 0 0B
if [[ ! -e "$cache/aa/cold-a" && ! -e "$cache/aa/cold-d" && ! -e "$cache/bb/warm-a" && ! -e "$cache/bb/warm-d" && ! -e "$cache/dd/recent-a" && ! -e "$cache/dd/recent-d" ]]; then
  ok "a cache above its cap loses entries unused for a day, then six hours, then two hours"
else
  fail "a cache above its cap loses entries unused for a day, then six hours, then two hours"
fi
if [[ -e "$cache/cc/hot-a" && -e "$cache/cc/hot-d" ]]; then
  ok "entries used within two hours stay even when the cache is still above its cap"
else
  fail "entries used within two hours stay even when the cache is still above its cap"
fi
if [[ -e "$cache/trim.txt" && -e "$cache/README" ]]; then
  ok "files that are not cache entries stay"
else
  fail "files that are not cache entries stay"
fi
if grep -q 'Go build cache trimmed' "$TMP_ROOT/stderr"; then ok "a trim is logged"; else fail "a trim is logged"; fi

cache=$(new_cache under-cap)
run_once "$cache" 1 0B
if [[ -e "$cache/aa/cold-a" && -e "$cache/bb/warm-a" && -e "$cache/cc/hot-a" ]]; then
  ok "a cache under its cap is left whole"
else
  fail "a cache under its cap is left whole"
fi
if [[ ! -s "$TMP_ROOT/stderr" ]]; then ok "a pass with nothing to do logs nothing"; else fail "a pass with nothing to do logs nothing: $(cat "$TMP_ROOT/stderr")"; fi

if [[ "$(cat "$FAKE_DOCKER_LOG")" == 'image prune --force' ]]; then
  ok "images are pruned dangling only, never with --all"
else
  fail "images are pruned dangling only, never with --all: $(cat "$FAKE_DOCKER_LOG")"
fi

run_once "$TMP_ROOT/no-cache-yet" 40 1.5GB
if grep -q 'dangling images pruned; Total reclaimed space: 1.5GB' "$TMP_ROOT/stderr"; then
  ok "a prune that reclaimed space is logged, and a missing cache is no error"
else
  fail "a prune that reclaimed space is logged, and a missing cache is no error"
fi

review_run connectors-0123abcd/155/run-1 30
review_run connectors-0123abcd/155/run-2 2
review_run connectors-0123abcd/ranges/a...b/run-1 30
run_once "$TMP_ROOT/no-cache-yet" 40 0B
if [[ ! -e "$RUNS/connectors-0123abcd/155/run-1" && ! -e "$RUNS/connectors-0123abcd/ranges/a...b/run-1" ]]; then
  ok "review runs made over a day ago are removed, pull-request and range runs alike"
else
  fail "review runs made over a day ago are removed, pull-request and range runs alike"
fi
if [[ -e "$RUNS/connectors-0123abcd/155/run-2/project-source-branch/main.go" ]]; then
  ok "a review run made within the day stays"
else
  fail "a review run made within the day stays"
fi
if grep -q 'removed 2 ragnar-cr review runs older than a day' "$TMP_ROOT/stderr"; then ok "a removal is logged with its count"; else fail "a removal is logged with its count: $(cat "$TMP_ROOT/stderr")"; fi

if env GOCACHE="$TMP_ROOT/x" GO_CACHE_CAP_GB=40 FAKE_RECLAIMED=0B "$SCRIPT" --once 2>/dev/null; then
  fail "an unset RAGNAR_CR_RUNS_DIR fails the start"
else
  ok "an unset RAGNAR_CR_RUNS_DIR fails the start"
fi
if env GO_CACHE_CAP_GB=40 FAKE_RECLAIMED=0B "$SCRIPT" --once 2>/dev/null; then
  fail "an unset GOCACHE fails the start"
else
  ok "an unset GOCACHE fails the start"
fi
if env GOCACHE="$TMP_ROOT/x" GO_CACHE_CAP_GB=40GB FAKE_RECLAIMED=0B "$SCRIPT" --once 2>/dev/null; then
  fail "a cap that is not a whole number fails the start"
else
  ok "a cap that is not a whole number fails the start"
fi

echo
echo "  $PASS passed, $FAIL failed"
[[ "$FAIL" -eq 0 ]]
