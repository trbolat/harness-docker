#!/bin/bash
set -euo pipefail

HOST_USER="${HOST_USER:-user}"
HOST_HOME="${HOST_HOME:-/home/$HOST_USER}"
CODEX_HOME_DIR="${CODEX_HOME:-$HOST_HOME/.codex}"
PI_CODING_AGENT_DIR="${PI_CODING_AGENT_DIR:-$HOST_HOME/.pi/agent}"
VIBE_HOME_DIR="${VIBE_HOME:-$HOST_HOME/.vibe}"
OPENCODE_CONFIG_DIR="${OPENCODE_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOST_HOME/.config}/opencode}"
OPENCODE_DATA_DIR="${XDG_DATA_HOME:-$HOST_HOME/.local/share}/opencode"
AGY_HOME_DIR="$HOST_HOME/.gemini"

mkdir -p "$HOST_HOME" "$CODEX_HOME_DIR" "$PI_CODING_AGENT_DIR" "$VIBE_HOME_DIR" \
  "$OPENCODE_CONFIG_DIR" "$OPENCODE_DATA_DIR" "$AGY_HOME_DIR"
# $HOST_HOME/.cache would be created root-owned by Docker when a bind mount
# lands below it (the sccache mount), and then go build, pip, uv or Playwright
# cannot create their own cache directories inside it. Chown only the directory
# itself, never the mounted host subdirectories.
mkdir -p "$HOST_HOME/.cache"
chown "$HOST_USER:$HOST_USER" "$HOST_HOME/.cache" 2>/dev/null || true
chown "$HOST_USER:$HOST_USER" \
  "$HOST_HOME" "$CODEX_HOME_DIR" "$PI_CODING_AGENT_DIR" "$VIBE_HOME_DIR" \
  "$OPENCODE_CONFIG_DIR" "$OPENCODE_DATA_DIR" "$AGY_HOME_DIR" \
  2>/dev/null || true

# A mounted $CARGO_HOME/registry or /git makes Docker create the parent as root;
# cargo must own the directory itself to write its caches and installs. Only the
# directory is chowned, never the mounted host subdirectories.
if [[ -n "${CARGO_HOME:-}" ]]; then
  mkdir -p "$CARGO_HOME"
  chown "$HOST_USER:$HOST_USER" "$CARGO_HOME" 2>/dev/null || true
fi

# ── Writable rustup home ────────────────────────────────────────
# With Rust in the image the controller mounts a writable rustup home and
# points RUSTUP_HOME at it, so a project whose rust-toolchain.toml pins another
# toolchain can install it (docs/setup.md). The image's own toolchain stays
# the default: seed the mounted home from the read-only image home on every
# start, as the session user, so everything the seed writes is already owned
# by the user rustup runs as. If the seed cannot be done, fall back to the
# image's read-only home, which is the behavior without the mount. The
# fallback export reaches only this process, and sessions start through
# docker exec with the container's configured environment, so a failed seed
# also leaves the fallback home named in a marker that the session wrapper
# and the login-shell profile re-apply (scripts/harness-session.sh,
# scripts/profile-path.sh).
if [[ -f /usr/local/rustup/settings.toml && -n "${RUSTUP_HOME:-}" \
      && "$RUSTUP_HOME" != /usr/local/rustup ]]; then
  if ! gosu "$HOST_USER" /usr/local/lib/harness-docker/rustup-seed.sh; then
    echo "Warning: could not seed the writable rustup home $RUSTUP_HOME;" \
         "using the image's read-only /usr/local/rustup" >&2
    export RUSTUP_HOME=/usr/local/rustup
    mkdir -p /run/harness-docker 2>/dev/null || true
    if printf '%s\n' "$RUSTUP_HOME" > /run/harness-docker/rustup-fallback-home 2>/dev/null; then
      chmod 644 /run/harness-docker/rustup-fallback-home
    else
      echo "Warning: could not write the rustup fallback marker;" \
           "docker exec sessions keep the unusable RUSTUP_HOME" >&2
    fi
  else
    rm -f /run/harness-docker/rustup-fallback-home
  fi
fi

if [[ -n "${PI_PACKAGE_DIR:-}" ]]; then
  mkdir -p "$PI_PACKAGE_DIR"
  chown "$HOST_USER:$HOST_USER" "$PI_PACKAGE_DIR" 2>/dev/null || true
fi

# ── Seed .claude.json from read-only host mount ─────────────────
# The host file is bind-mounted read-only at /run/.claude.json.host.
# We copy it once at container start to a writable location inside
# the container. The sync-claude-json.sh script handles copying
# changes back to the host periodically.
# This avoids the Docker file-bind-mount race condition when multiple
# `docker exec` sessions write concurrently (inode divergence on rename,
# or partial writes on in-place updates).
CLAUDE_JSON_LOCK="/tmp/.claude-docker-json.lock"
if [[ -n "${CLAUDE_CONFIG_DIR:-}" ]]; then
  # Custom config dir is mounted read-write with .claude.json already in it.
  # No seed copy needed — the file is the same as the host mount.
  CLAUDE_JSON="$CLAUDE_CONFIG_DIR/.claude.json"
else
  # Default: seed writable copy from read-only host mount.
  CLAUDE_JSON="$HOST_HOME/.claude.json"
  CLAUDE_JSON_HOST="/run/.claude.json.host"
  if [[ -f "$CLAUDE_JSON_HOST" ]]; then
    cp "$CLAUDE_JSON_HOST" "$CLAUDE_JSON"
    chown "$HOST_USER:$HOST_USER" "$CLAUDE_JSON"
  fi
fi
touch "$CLAUDE_JSON_LOCK"
chown "$HOST_USER:$HOST_USER" "$CLAUDE_JSON_LOCK"
chmod 644 "$CLAUDE_JSON_LOCK"

# ── Wait for Docker socket proxy ─────────────────────────────────
if [[ -n "${DOCKER_HOST:-}" ]]; then
  echo "Waiting for Docker socket proxy..."
  _proxy_ready=false
  for _ in $(seq 1 30); do
    if /usr/bin/docker info >/dev/null 2>&1; then
      _proxy_ready=true
      break
    fi
    sleep 1
  done
  if ! $_proxy_ready; then
    echo "Warning: Docker socket proxy not available after 30s" >&2
  fi
fi

# ── Git credential helper (GITHUB_TOKEN) ─────────────────────────
if [[ -n "${GITHUB_TOKEN:-}" ]]; then
  CRED_HELPER="$HOST_HOME/.git-credential-github"
  # The token reference is intentionally written literally for later sessions.
  # shellcheck disable=SC2016
  printf '#!/bin/sh\nprintf "username=oauth2\\npassword=%%s\\n" "$GITHUB_TOKEN"\n' > "$CRED_HELPER"
  chmod 700 "$CRED_HELPER"
  chown "$HOST_USER:$HOST_USER" "$CRED_HELPER"
  gosu "$HOST_USER" /usr/libexec/git-real/git config --global \
    credential."https://github.com".helper "$CRED_HELPER"
  gosu "$HOST_USER" /usr/libexec/git-real/git config --global \
    url."https://github.com/".insteadOf "git@github.com:"
fi

# ── Git credential helper (GITLAB_TOKEN) ─────────────────────────
# glab reads GITLAB_TOKEN/GITLAB_HOST from the container env directly, so the
# CLI needs no extra config. This helper only covers git-over-HTTPS to GitLab;
# git-over-SSH keeps working via the forwarded agent (no insteadOf rewrite, so
# existing git@ remotes are left untouched).
if [[ -n "${GITLAB_TOKEN:-}" ]]; then
  GITLAB_HTTPS_HOST="${GITLAB_HOST:-gitlab.com}"
  CRED_HELPER="$HOST_HOME/.git-credential-gitlab"
  # The token reference is intentionally written literally for later sessions.
  # shellcheck disable=SC2016
  printf '#!/bin/sh\nprintf "username=oauth2\\npassword=%%s\\n" "$GITLAB_TOKEN"\n' > "$CRED_HELPER"
  chmod 700 "$CRED_HELPER"
  chown "$HOST_USER:$HOST_USER" "$CRED_HELPER"
  gosu "$HOST_USER" /usr/libexec/git-real/git config --global \
    credential."https://$GITLAB_HTTPS_HOST".helper "$CRED_HELPER"
fi

# ── General git credentials (non-GitHub) ──────────────────────────
if [[ -n "${GIT_AUTH_USER:-}" && -n "${GIT_AUTH_TOKEN:-}" ]]; then
  CRED_HELPER="$HOST_HOME/.git-credential-generic"
  # Write credentials directly (not env var refs) since GIT_AUTH_USER/TOKEN
  # are only available during entrypoint, not in docker exec sessions.
  # Use #!/bin/bash: printf '%q' produces bash-specific quoting (e.g. user\'name)
  # which is valid in bash but not in POSIX sh (ash/dash would misparse it).
  printf '#!/bin/bash\nprintf "username=%%s\\npassword=%%s\\n" %s %s\n' \
    "$(printf '%q' "$GIT_AUTH_USER")" "$(printf '%q' "$GIT_AUTH_TOKEN")" > "$CRED_HELPER"
  chmod 700 "$CRED_HELPER"
  chown "$HOST_USER:$HOST_USER" "$CRED_HELPER"
  gosu "$HOST_USER" /usr/libexec/git-real/git config --global credential.helper "$CRED_HELPER"
fi

# ── Git identity ─────────────────────────────────────────────────
if [[ -n "${GIT_USER_NAME:-}" ]]; then
  gosu "$HOST_USER" /usr/libexec/git-real/git config --global user.name "$GIT_USER_NAME"
fi
if [[ -n "${GIT_USER_EMAIL:-}" ]]; then
  gosu "$HOST_USER" /usr/libexec/git-real/git config --global user.email "$GIT_USER_EMAIL"
fi

# ── Docker registry auth (ghcr.io) ──────────────────────────────
if [[ -n "${GITHUB_TOKEN:-}" ]]; then
  DOCKER_CONFIG="$HOST_HOME/.docker"
  mkdir -p "$DOCKER_CONFIG"
  AUTH=$(printf '%s' "oauth2:$GITHUB_TOKEN" | base64)
  cat > "$DOCKER_CONFIG/config.json" <<EOF
{"auths":{"ghcr.io":{"auth":"$AUTH"}}}
EOF
  chmod 600 "$DOCKER_CONFIG/config.json"
  chown -R "$HOST_USER:$HOST_USER" "$DOCKER_CONFIG"
fi

# ── SSH agent forwarding ──────────────────────────────────────────
if [[ -n "${SSH_RELAY_HOST:-}" && -n "${SSH_RELAY_PORT:-}" ]]; then
  SSH_SOCK="/tmp/ssh-agent.sock"
  rm -f "$SSH_SOCK"
  gosu "$HOST_USER" socat UNIX-LISTEN:"$SSH_SOCK",fork,mode=0600 \
    TCP:"$SSH_RELAY_HOST":"$SSH_RELAY_PORT" &
  echo "SSH agent forwarding enabled ($SSH_RELAY_HOST:$SSH_RELAY_PORT)"
fi

# ── GPG keys ─────────────────────────────────────────────────────
# Import any key files from /run/gpg-keys/ into the user's keyring.
GPG_KEY_DIR="/run/gpg-keys"
if compgen -G "$GPG_KEY_DIR"/*.asc >/dev/null 2>&1 || \
   compgen -G "$GPG_KEY_DIR"/*.gpg >/dev/null 2>&1; then
  GNUPG_DIR="$HOST_HOME/.gnupg"
  # gpg warns about a homedir that is readable by others ("unsafe permissions
  # on homedir" on every signature), so the directory is created with 0700;
  # an existing directory gets its mode and owner set to what gpg wants, and a
  # root-owned one (as from a mount landing on the parent) is repaired too —
  # which a run as the user could not do.
  install -d -m 700 -o "$HOST_USER" -g "$HOST_USER" "$GNUPG_DIR"
  echo "allow-loopback-pinentry" > "$GNUPG_DIR/gpg-agent.conf"
  echo "pinentry-mode loopback"  > "$GNUPG_DIR/gpg.conf"
  chown "$HOST_USER:$HOST_USER" "$GNUPG_DIR/gpg-agent.conf" "$GNUPG_DIR/gpg.conf"

  echo "Importing GPG keys..."
  for keyfile in "$GPG_KEY_DIR"/*.asc "$GPG_KEY_DIR"/*.gpg; do
    [[ -f "$keyfile" ]] || continue
    gosu "$HOST_USER" gpg --batch --import "$keyfile" 2>&1 | grep -E "^gpg:" || true
  done
fi

# ── AWS credential proxy config ──────────────────────────────────
if [[ -n "${AWS_AI_PROXY_PROFILE_CONFIG:-}" ]]; then
  AWS_DIR="$HOST_HOME/.aws"
  mkdir -p "$AWS_DIR"
  AWS_CONFIG="$AWS_DIR/config"

  PROXY_URL="${AWS_AI_PROXY_URL:-http://host.docker.internal:9998}"

  cat > "$AWS_CONFIG" <<AWSEOF
[default]
region = us-east-1
AWSEOF

  IFS=',' read -ra ENTRIES <<< "$AWS_AI_PROXY_PROFILE_CONFIG"
  for entry in "${ENTRIES[@]}"; do
    PROFILE_NAME="${entry%%:*}"
    PROFILE_REGION="${entry#*:}"
    PROFILE_NAME="$(echo "$PROFILE_NAME" | xargs)"
    PROFILE_REGION="$(echo "$PROFILE_REGION" | xargs)"
    [[ -z "$PROFILE_REGION" || "$PROFILE_REGION" == "$PROFILE_NAME" ]] && PROFILE_REGION="us-east-1"

    cat >> "$AWS_CONFIG" <<AWSEOF

[profile $PROFILE_NAME]
credential_process = curl -sf -H "X-Aws-Ai-Proxy-Client: harness-docker" $PROXY_URL/credentials/$PROFILE_NAME
region = $PROFILE_REGION
AWSEOF
  done

  chown -R "$HOST_USER:$HOST_USER" "$AWS_DIR"
  echo "AWS config generated (profiles: ${AWS_AI_PROXY_PROFILE_CONFIG})"
fi

# ── Ensure ~/.config is user-writable ─────────────────────────────
# Docker pre-creates bind-mount parent dirs (e.g. a ~/.config/<proj> mount)
# as root, leaving ~/.config root-owned so the unprivileged user can't create
# tool config dirs (glab-cli, gh, …) inside it. Fix ownership of the dir
# itself without recursing, so read-only nested mounts are left untouched.
mkdir -p "$HOST_HOME/.config"
chown "$HOST_USER:$HOST_USER" "$HOST_HOME/.config"

# ── Go build cache trim ─────────────────────────────────────────
# The sourced helper skips the trim entirely without GOCACHE, so a plain
# `docker run` starts; with GOCACHE set it fails closed on a bad setting.
# shellcheck source=scripts/go-cache-entrypoint.sh
. /usr/local/lib/harness-docker/go-cache-entrypoint.sh

# ── Go build cache daemon ───────────────────────────────────────
# A no-op unless GO_CACHE_DAEMON=yes, which the compose override sets; with it
# on, a bad daemon setting stops the start and the supervisor runs in the
# background as the host user.
# shellcheck source=scripts/go-cache-daemon-entrypoint.sh
. /usr/local/lib/harness-docker/go-cache-daemon-entrypoint.sh

# ── Run CMD; with the daemon on, wait for its shutdown flush ────
if [[ "${GO_CACHE_DAEMON:-}" == yes ]]; then
  go_cache_daemon_status=0
  go_cache_daemon_run_command "$@" || go_cache_daemon_status=$?
  exit "$go_cache_daemon_status"
fi

# ── Drop to host user and exec CMD ──────────────────────────────
exec gosu "$HOST_USER" "$@"
