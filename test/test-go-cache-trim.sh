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
SCRIPT="$ROOT/scripts/go-cache-trim.sh"
FAKE_BIN="$TMP_ROOT/bin"
mkdir -p "$FAKE_BIN"

# A fake du lets tiny fixture files stand for a multi-GB cache: every output
# entry (*-d) still present counts as 256 MB, so a 1 GB cap is exactly four
# entries. The script itself keeps calling plain `du -sk`.
cat > "$FAKE_BIN/du" <<'EOF'
#!/bin/bash
set -euo pipefail
[[ "$1" == '-sk' ]] || { echo "unexpected du invocation: $*" >&2; exit 2; }
entries=$(find "$2" -type f -name '*-d' | wc -l | tr -d ' ')
printf '%s\t%s\n' "$((entries * 256 * 1024))" "$2"
EOF
chmod +x "$FAKE_BIN/du"

# A cache entry last used <hours> ago, with content so the cache is never empty.
entry() {
  local path="$1" hours="$2"
  mkdir -p "$(dirname "$path")"
  head -c 8192 /dev/zero > "$path"
  python3 -c 'import os, sys, time; t = time.time() - float(sys.argv[2]) * 3600; os.utime(sys.argv[1], (t, t))' "$path" "$hours"
}

run_once() {
  : > "$TMP_ROOT/stderr"
  env GOCACHE="$1" GO_CACHE_CAP_GB="$2" "$SCRIPT" --once 2> "$TMP_ROOT/stderr"
}

run_once_with_fake_du() {
  : > "$TMP_ROOT/stderr"
  env GOCACHE="$1" GO_CACHE_CAP_GB="$2" PATH="$FAKE_BIN:$PATH" "$SCRIPT" --once 2> "$TMP_ROOT/stderr"
}

expect_refusal() {
  local label="$1"; shift
  local err="$TMP_ROOT/refusal.err"
  if "$@" 2> "$err"; then
    fail "$label"
  elif grep -q '^go-cache-trim:' "$err"; then
    ok "$label"
  else
    fail "$label with a prefixed message: $(cat "$err")"
  fi
}

echo
echo "go-cache-trim"

# Five output entries (1280 MB) are above the 1 GB cap; dropping the single
# 24 h entry leaves four (1024 MB, at the cap), so the pass stops there and
# keeps the entries aged 3-6 h.
cache="$TMP_ROOT/stop-after-day"
entry "$cache/aa/cold-a" 30
entry "$cache/aa/cold-d" 30
entry "$cache/bb/mid4-d" 4.5
entry "$cache/cc/mid3-d" 3.5
entry "$cache/dd/recent-d" 1
entry "$cache/dd/recent2-d" 0.5
run_once_with_fake_du "$cache" 1
if [[ ! -e "$cache/aa/cold-a" && ! -e "$cache/aa/cold-d" \
      && -e "$cache/bb/mid4-d" && -e "$cache/cc/mid3-d" \
      && -e "$cache/dd/recent-d" && -e "$cache/dd/recent2-d" ]]; then
  ok "a step that brings the cache to its cap stops and keeps the 3-6 h entries"
else
  fail "a step that brings the cache to its cap stops and keeps the 3-6 h entries"
fi

# Ten output entries (2560 MB) stay above the cap after every cold entry is
# gone, so all steps run and the five entries used within two hours stay.
cache="$TMP_ROOT/still-over"
entry "$cache/aa/day-a" 30
entry "$cache/aa/day-d" 30
entry "$cache/bb/six-d" 10
entry "$cache/cc/four-d" 5
entry "$cache/dd/three-d" 3.5
entry "$cache/ee/two-d" 2.5
entry "$cache/ff/hot1-d" 1.8
entry "$cache/ff/hot2-d" 1.5
entry "$cache/ff/hot3-d" 1
entry "$cache/ff/hot4-d" 0.5
entry "$cache/ff/hot5-d" 0.2
entry "$cache/README" 30
entry "$cache/trim.txt" 30
run_once_with_fake_du "$cache" 1
if [[ ! -e "$cache/aa/day-a" && ! -e "$cache/aa/day-d" && ! -e "$cache/bb/six-d" \
      && ! -e "$cache/cc/four-d" && ! -e "$cache/dd/three-d" && ! -e "$cache/ee/two-d" ]]; then
  ok "a cache above its cap loses entries unused for a day, then six, four, three, and two hours"
else
  fail "a cache above its cap loses entries unused for a day, then six, four, three, and two hours"
fi
if [[ -e "$cache/ff/hot1-d" && -e "$cache/ff/hot2-d" && -e "$cache/ff/hot3-d" \
      && -e "$cache/ff/hot4-d" && -e "$cache/ff/hot5-d" ]]; then
  ok "entries used within two hours stay even when the cache is still above its cap"
else
  fail "entries used within two hours stay even when the cache is still above its cap"
fi
if [[ -e "$cache/README" && -e "$cache/trim.txt" ]]; then
  ok "files that are not cache entries stay"
else
  fail "files that are not cache entries stay"
fi
if [[ "$(cat "$TMP_ROOT/stderr")" == 'go-cache-trim: Go build cache trimmed from 2 GB to 1 GB (cap 1 GB)' ]]; then
  ok "a trim logs one line with the size before, after, and the cap"
else
  fail "a trim logs one line with the size before, after, and the cap: $(cat "$TMP_ROOT/stderr")"
fi

# Exactly four output entries are 1024 MB, at the 1 GB cap.
cache="$TMP_ROOT/at-cap"
entry "$cache/aa/cold1-d" 30
entry "$cache/bb/cold2-d" 30
entry "$cache/cc/cold3-d" 30
entry "$cache/dd/cold4-d" 30
run_once_with_fake_du "$cache" 1
if [[ -e "$cache/aa/cold1-d" && -e "$cache/bb/cold2-d" && -e "$cache/cc/cold3-d" && -e "$cache/dd/cold4-d" ]]; then
  ok "a cache at its cap is left untouched"
else
  fail "a cache at its cap is left untouched"
fi
if [[ ! -s "$TMP_ROOT/stderr" ]]; then
  ok "a pass at the cap logs nothing"
else
  fail "a pass at the cap logs nothing: $(cat "$TMP_ROOT/stderr")"
fi

cache="$TMP_ROOT/under-cap"
entry "$cache/aa/cold-a" 30
entry "$cache/aa/cold-d" 30
run_once "$cache" 1
if [[ -e "$cache/aa/cold-a" && -e "$cache/aa/cold-d" ]]; then
  ok "a cache under its cap is left whole"
else
  fail "a cache under its cap is left whole"
fi
if [[ ! -s "$TMP_ROOT/stderr" ]]; then
  ok "a pass under the cap logs nothing"
else
  fail "a pass under the cap logs nothing: $(cat "$TMP_ROOT/stderr")"
fi

run_once "$TMP_ROOT/no-cache-yet" 1
if [[ ! -s "$TMP_ROOT/stderr" ]]; then
  ok "a missing cache directory is a no-op"
else
  fail "a missing cache directory is a no-op: $(cat "$TMP_ROOT/stderr")"
fi

cache="$TMP_ROOT/check"
entry "$cache/aa/cold-d" 30
: > "$TMP_ROOT/stderr"
if env GOCACHE="$cache" GO_CACHE_CAP_GB=1 "$SCRIPT" --check 2> "$TMP_ROOT/stderr" \
   && [[ -e "$cache/aa/cold-d" && ! -s "$TMP_ROOT/stderr" ]]; then
  ok "--check accepts valid settings without touching the cache"
else
  fail "--check accepts valid settings without touching the cache"
fi

cache="$TMP_ROOT/refuse"
entry "$cache/aa/cold-d" 30
for mode in --check --once; do
  expect_refusal "$mode refuses an unset GOCACHE" env -u GOCACHE GO_CACHE_CAP_GB=1 "$SCRIPT" "$mode"
  expect_refusal "$mode refuses an empty GOCACHE" env GOCACHE= GO_CACHE_CAP_GB=1 "$SCRIPT" "$mode"
  expect_refusal "$mode refuses an unset cap" env -u GO_CACHE_CAP_GB GOCACHE="$cache" "$SCRIPT" "$mode"
  expect_refusal "$mode refuses an empty cap" env GOCACHE="$cache" GO_CACHE_CAP_GB= "$SCRIPT" "$mode"
  expect_refusal "$mode refuses a zero cap" env GOCACHE="$cache" GO_CACHE_CAP_GB=0 "$SCRIPT" "$mode"
  expect_refusal "$mode refuses a non-numeric cap" env GOCACHE="$cache" GO_CACHE_CAP_GB=abc "$SCRIPT" "$mode"
  expect_refusal "$mode refuses a fractional cap" env GOCACHE="$cache" GO_CACHE_CAP_GB=1.5 "$SCRIPT" "$mode"
done
expect_refusal "an unknown argument is refused" env GOCACHE="$cache" GO_CACHE_CAP_GB=1 "$SCRIPT" --bogus
expect_refusal "extra arguments are refused" env GOCACHE="$cache" GO_CACHE_CAP_GB=1 "$SCRIPT" --once --check
expect_refusal "the loop refuses an unset GOCACHE before starting" env -u GOCACHE GO_CACHE_CAP_GB=1 "$SCRIPT"
if [[ -e "$cache/aa/cold-d" ]]; then
  ok "a refused pass leaves the cache untouched"
else
  fail "a refused pass leaves the cache untouched"
fi

echo
echo "  $PASS passed, $FAIL failed"
[[ "$FAIL" -eq 0 ]]
