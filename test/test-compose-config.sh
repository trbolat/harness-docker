#!/bin/bash
set -euo pipefail
# pwd -P: docker compose resolves the project's relative bind-mount sources
# against the checkout's physical path, so checks must compare against that.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"; cd "$ROOT"
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
home="$TMP/home"; mkdir -p "$home"/{.claude,.codex,.pi/agent,.vibe,.config/opencode,.local/share/opencode,.gemini,go/pkg}
common=(PATH="$PATH" HOME="$home" DOCKER_CONFIG="${DOCKER_CONFIG:-$HOME/.docker}" HOST_UID=1000 HOST_USER=tester HOST_HOME="$home" GO_VERSION=go1.26.0 GOPATH="$home/go" CLAUDE_CONFIG_DIR_HOST="$home/.claude" CODEX_HOME_HOST="$home/.codex" PI_CODING_AGENT_DIR_HOST="$home/.pi/agent" VIBE_HOME_HOST="$home/.vibe" OPENCODE_CONFIG_DIR_HOST="$home/.config/opencode" OPENCODE_DATA_DIR_HOST="$home/.local/share/opencode" AGY_HOME_HOST="$home/.gemini")
grep -Fq 'ENV HOST_UID="${HOST_UID}" HOST_USER="${HOST_USER}" HOST_HOME="${HOST_HOME}"' Dockerfile
for files in '-f docker-compose.yml' '-f docker-compose.yml -f config/docker-compose.local.example.yml'; do
  read -r -a compose_files <<< "$files"
  env -i "${common[@]}" docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/out" 2> "$TMP/err"
  [[ ! -s "$TMP/err" ]]
  [[ "$(env -i "${common[@]}" docker compose --env-file /dev/null "${compose_files[@]}" config --services | sort | paste -sd, -)" == filter-proxy,harness,socket-proxy ]]
  if grep -q 'container_name:' "$TMP/out"; then exit 1; fi
  sed -n '/^  filter-proxy:/,/^  harness:/p' "$TMP/out" | grep -q '^    read_only: true$'
  sed -n '/^  filter-proxy:/,/^  harness:/p' "$TMP/out" | grep -q '^    tmpfs:$'
  sed -n '/^  socket-proxy:/,/^networks:/p' "$TMP/out" | grep -q '^    read_only: true$'
  sed -n '/^  socket-proxy:/,/^networks:/p' "$TMP/out" | grep -q '^    tmpfs:$'
  sed -n '/^  filter-proxy:/,/^  harness:/p' "$TMP/out" | grep -q '^      harness-docker.namespace-join: refused$'
  sed -n '/^  socket-proxy:/,/^networks:/p' "$TMP/out" | grep -q '^      harness-docker.namespace-join: refused$'
  for path in "$home/.claude" "$home/.codex" "$home/.pi/agent" "$home/.vibe" "$home/.config/opencode" "$home/.local/share/opencode" "$home/.gemini" "$ROOT/gpg-keys" "$ROOT/config/harness-notifier" "$ROOT/config/custom-bin"; do grep -Fq "source: $path" "$TMP/out"; done
  for key in DOCKER_HOST GOCACHE GO_CACHE_CAP_GB GITHUB_TOKEN GITLAB_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY MISTRAL_API_KEY GEMINI_API_KEY CLAUDE_CONFIG_DIR CODEX_HOME PI_CODING_AGENT_DIR VIBE_HOME AWS_AI_PROXY_ENABLED; do grep -q "^      $key:" "$TMP/out"; done
  for key in OPENCODE_CONFIG_DIR XDG_CONFIG_HOME XDG_DATA_HOME; do if grep -q "^      $key:" "$TMP/out"; then exit 1; fi; done
  if grep -Fq "$home/go/pkg" "$TMP/out"; then exit 1; fi  # added by the toolchain override only
  for arg in HOST_UID HOST_USER HOST_HOME GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN OBSERVABILITY_TOOLCHAIN GO_CACHE_DAEMON SLACKCLI_VERSION MISE_VERSION CONTAINER_SHELL EXTRA_PACKAGES EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES EXTRA_NPM_PACKAGES CC_VERSION CODEX_VERSION PI_VERSION VIBE_VERSION OPENCODE_VERSION AGY_VERSION VERSION; do grep -q "^        $arg:" "$TMP/out"; done
  grep -q '^        MISE_VERSION: ""$' "$TMP/out"
  env -i "${common[@]}" MISE_VERSION=2026.12.10 docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/mise"
  grep -Fxq '        MISE_VERSION: 2026.12.10' "$TMP/mise"
  # The observability switch reaches the build as a build arg when on and off.
  grep -Fxq '        OBSERVABILITY_TOOLCHAIN: ""' "$TMP/out"
  env -i "${common[@]}" OBSERVABILITY_TOOLCHAIN=yes docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/observability"
  grep -Fxq '        OBSERVABILITY_TOOLCHAIN: "yes"' "$TMP/observability"
  # The Go build cache daemon switch reaches the build as a build arg when on
  # and off; its container environment comes only from the controller's
  # override, so with the flag off the rendered config carries none of it.
  grep -Fxq '        GO_CACHE_DAEMON: ""' "$TMP/out"
  env -i "${common[@]}" GO_CACHE_DAEMON=yes docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/go-cache-daemon-arg"
  grep -Fxq '        GO_CACHE_DAEMON: "yes"' "$TMP/go-cache-daemon-arg"
  if grep -Eq 'GOCACHEPROG|GO_CACHE_DAEMON_|TINI_KILL_PROCESS_GROUP' "$TMP/out"; then echo 'go cache daemon environment present while the flag is off' >&2; exit 1; fi
  if grep -q 'stop_grace_period' "$TMP/out"; then echo 'go cache daemon stop_grace_period present while the flag is off' >&2; exit 1; fi
  if grep -Fq '/tmp/go-cache-daemon' "$TMP/out"; then echo 'go cache daemon tmpfs present while the flag is off' >&2; exit 1; fi
  if grep -Eq 'GOCACHEPROG|GO_CACHE_DAEMON_|TINI_KILL_PROCESS_GROUP' "$TMP/go-cache-daemon-arg"; then echo 'go cache daemon environment must come from the controller override only' >&2; exit 1; fi
  if grep -Fq "$home/.config/mise" "$TMP/out"; then exit 1; fi
  # The driver variables come only from the controller's toolchain override,
  # never as build arguments or image-level environment entries.
  if grep -Eq 'PUPPETEER|PLAYWRIGHT' "$TMP/out"; then exit 1; fi
  grep -q '^      MISE_TRUSTED_CONFIG_PATHS: ""$' "$TMP/out"
  env -i "${common[@]}" MISE_TRUSTED_CONFIG_PATHS="$home/src:$home/work" docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/trusted"
  grep -Fxq "      MISE_TRUSTED_CONFIG_PATHS: $home/src:$home/work" "$TMP/trusted"
  grep -Fxq "      GOCACHE: $home/.cache/go-build" "$TMP/out"
  grep -Fxq '      GO_CACHE_CAP_GB: "40"' "$TMP/out"
  env -i "${common[@]}" GO_CACHE_CAP_GB=7 docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/cap"
  grep -Fxq '      GO_CACHE_CAP_GB: "7"' "$TMP/cap"
done
# The image itself trusts no mise config.
if grep -Fq 'MISE_TRUSTED_CONFIG_PATHS' Dockerfile; then exit 1; fi

# The Go build cache daemon on: the controller's toolchain override adds the
# daemon environment with every default setting, the fixed paths, GOCACHEPROG
# and TINI_KILL_PROCESS_GROUP, and the switch reaches the build as an arg. The
# image itself carries none of these variables.
env -i PATH="$PATH" HOME="$home" HOST_HOME="$home" GO_CACHE_DAEMON=yes \
  bash -euo pipefail -c 'source "$1"; toolchain_compose_yaml' _ "$ROOT/bin/lib/toolchains.sh" > "$TMP/daemon-override.yml"
env -i "${common[@]}" GO_CACHE_DAEMON=yes docker compose --env-file /dev/null \
  -f docker-compose.yml -f "$TMP/daemon-override.yml" config > "$TMP/daemon"
for entry in \
  'GO_CACHE_DAEMON: "yes"' \
  'GO_CACHE_DAEMON_SOCKET: /tmp/go-cache-daemon/daemon.sock' \
  'GO_CACHE_DAEMON_RAM_DIR: /tmp/go-cache-daemon/ram' \
  'GO_CACHE_DAEMON_RAM_SOFT_MAX: 4GB' \
  'GO_CACHE_DAEMON_RAM_HARD_MAX: 6GB' \
  "GO_CACHE_DAEMON_DISK_DIR: $home/.cache/go-cache-daemon/disk" \
  'GO_CACHE_DAEMON_DISK_MAX: 20GB' \
  'GO_CACHE_DAEMON_ADMIT: size_lt:1MB' \
  'GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT: "true"' \
  'GO_CACHE_DAEMON_WATCH_WORKTREES: 10s' \
  'GO_CACHE_DAEMON_IDLE_SHRINK: 30m' \
  'GO_CACHE_DAEMON_STATS_INTERVAL: 60s' \
  'GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN: "true"' \
  "GO_CACHE_DAEMON_LOG_DIR: $home/.cache/go-cache-daemon/log" \
  'GO_CACHE_DAEMON_FALLBACK_DIR: /tmp/go-cache-daemon-fallback' \
  'GO_CACHE_DAEMON_RPC_TIMEOUT: 10s' \
  'TINI_KILL_PROCESS_GROUP: "1"'
do
  grep -Fxq "      $entry" "$TMP/daemon" || { echo "go cache daemon environment missing: $entry" >&2; exit 1; }
done
# The long GOCACHEPROG value is wrapped by compose config; both halves stay
# contiguous text of the single value.
grep -Fq '      GOCACHEPROG: /usr/local/bin/go-cache-daemon client --socket /tmp/go-cache-daemon/daemon.sock' "$TMP/daemon"
grep -Fq -- "--fallback-dir /tmp/go-cache-daemon-fallback --rpc-timeout 10s --log-dir $home/.cache/go-cache-daemon/log" "$TMP/daemon"
# The fallback directory must not be below the daemon tmpfs mount.
fallback_dir=$(sed -n 's/^      GO_CACHE_DAEMON_FALLBACK_DIR: //p' "$TMP/daemon")
case "$fallback_dir" in /tmp/go-cache-daemon/*) echo 'fallback directory is below the daemon tmpfs' >&2; exit 1 ;; esac
grep -Fxq '        GO_CACHE_DAEMON: "yes"' "$TMP/daemon"
grep -Fxq '    stop_grace_period: 30s' "$TMP/daemon" || { echo 'go cache daemon stop_grace_period missing from the harness service' >&2; exit 1; }
grep -Fxq '      - /tmp/go-cache-daemon:rw,noexec,nosuid,nodev,size=8589934592,mode=1777' "$TMP/daemon" || { echo 'go cache daemon tmpfs mount missing or wrongly sized' >&2; exit 1; }
# The hard cap sizes the tmpfs: 2 GB plus the 2 GB headroom.
env -i PATH="$PATH" HOME="$home" HOST_HOME="$home" GO_CACHE_DAEMON=yes GO_CACHE_DAEMON_RAM_HARD_MAX=2GB \
  bash -euo pipefail -c 'source "$1"; toolchain_compose_yaml' _ "$ROOT/bin/lib/toolchains.sh" > "$TMP/daemon-override-2g.yml"
env -i "${common[@]}" GO_CACHE_DAEMON=yes docker compose --env-file /dev/null \
  -f docker-compose.yml -f "$TMP/daemon-override-2g.yml" config > "$TMP/daemon-2g"
grep -Fxq '      - /tmp/go-cache-daemon:rw,noexec,nosuid,nodev,size=4294967296,mode=1777' "$TMP/daemon-2g" || { echo 'go cache daemon tmpfs not sized from the hard cap' >&2; exit 1; }
# A user override that already mounts a tmpfs on /tmp keeps both mounts.
cat > "$TMP/user-tmpfs.yml" <<'EOF'
services:
  harness:
    tmpfs:
      - /tmp
EOF
env -i "${common[@]}" GO_CACHE_DAEMON=yes docker compose --env-file /dev/null \
  -f docker-compose.yml -f "$TMP/user-tmpfs.yml" -f "$TMP/daemon-override.yml" config > "$TMP/daemon-user-tmpfs"
grep -Fxq '      - /tmp' "$TMP/daemon-user-tmpfs" || { echo 'user tmpfs on /tmp lost' >&2; exit 1; }
grep -Fxq '      - /tmp/go-cache-daemon:rw,noexec,nosuid,nodev,size=8589934592,mode=1777' "$TMP/daemon-user-tmpfs" || { echo 'go cache daemon tmpfs missing with a user tmpfs on /tmp' >&2; exit 1; }
# The flag off renders no daemon environment at all.
if grep -Eq 'GOCACHEPROG|GO_CACHE_DAEMON_|TINI_KILL_PROCESS_GROUP' "$TMP/out"; then exit 1; fi
grep -Fq 'ARG GO_CACHE_DAEMON=""' Dockerfile
grep -Fq 'COPY --from=build-go-cache-daemon /out/ /' Dockerfile
grep -Fq 'if [ "$check_status" -ne 2 ]; then' Dockerfile || { echo 'the image check must require exit status 2 from the daemon binary' >&2; exit 1; }
if grep -Eq '^ENV (GO_CACHE_DAEMON|GOCACHEPROG|TINI_KILL_PROCESS_GROUP)' Dockerfile; then echo 'go cache daemon variables must not be image ENV' >&2; exit 1; fi
if grep -Eq 'GOCACHEPROG|GO_CACHE_DAEMON_|TINI_KILL_PROCESS_GROUP' docker-compose.yml; then echo 'go cache daemon variables must not be in the base compose file' >&2; exit 1; fi
echo 'compose config: ok'
