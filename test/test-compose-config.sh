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
  for arg in HOST_UID HOST_USER HOST_HOME GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN OBSERVABILITY_TOOLCHAIN SLACKCLI_VERSION MISE_VERSION CONTAINER_SHELL EXTRA_PACKAGES EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES EXTRA_NPM_PACKAGES CC_VERSION CODEX_VERSION PI_VERSION VIBE_VERSION OPENCODE_VERSION AGY_VERSION VERSION; do grep -q "^        $arg:" "$TMP/out"; done
  grep -q '^        MISE_VERSION: ""$' "$TMP/out"
  env -i "${common[@]}" MISE_VERSION=2026.12.10 docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/mise"
  grep -Fxq '        MISE_VERSION: 2026.12.10' "$TMP/mise"
  # The observability switch reaches the build as a build arg when on and off.
  grep -Fxq '        OBSERVABILITY_TOOLCHAIN: ""' "$TMP/out"
  env -i "${common[@]}" OBSERVABILITY_TOOLCHAIN=yes docker compose --env-file /dev/null "${compose_files[@]}" config > "$TMP/observability"
  grep -Fxq '        OBSERVABILITY_TOOLCHAIN: "yes"' "$TMP/observability"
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
echo 'compose config: ok'
