# Migration from standalone stacks

`harness-docker` replaces four separate images and Compose stacks with one image
and controller. The launchers remain `claude-docker`, `codex-docker`,
`pi-docker`, and `vibe-docker`; only their containing repository changes.

## Package names

The shared image is Wolfi-based, so `EXTRA_PACKAGES` and container-side `apk`
commands use Wolfi package names. Common differences from Alpine:

| Alpine | Wolfi |
| --- | --- |
| `python3`, `python3-dev`, `py3-pip` | `python-3.14`, `python-3.14-dev`, `py3.14-pip` |
| `py3-yaml` | `py3.14-pyyaml` |
| `python3.X` (another minor version) | `python-3.X-base` |
| `g++` | `gcc` (`gcc` provides the C++ driver) |
| `github-cli` | `gh` |
| `aws-cli` | `aws-cli-2` |
| `docker-cli-compose` | `docker-compose` |
| `nodejs` | `nodejs-24` (LTS) |
| `gnupg` | `gpg`, `gpg-agent` (with `gnupg-gpgconf`) |
| `ssh-keygen` (from `openssh-client`) | `openssh-keygen` |
| `ssh-keyscan` (from `openssh-client`) | `openssh-keyscan` |
| `musl-utils` (`getent`, `getconf`, `ldd`) | `posix-libc-utils` |
| busybox applets (`wget`, `nc`, `ip`, `ifconfig`, `nslookup`) | `wget`, `netcat-openbsd`, `iproute2`, `net-tools`, `bind-tools` |

On Wolfi `gnupg` is an empty meta package; `gpg` and `gpg-agent` provide the
signing commands and pull in `gnupg-gpgconf`. `openssh-client` does not contain
`ssh-keygen` or `ssh-keyscan`, so those commands come from `openssh-keygen` and
`openssh-keyscan`. `dirmngr` is not installed by default; add `gnupg-dirmngr`
to `EXTRA_PACKAGES` if you need keyserver or WKD lookups.

The base image restores the common tools from the Alpine-era image, including
`patch`, `wget`, `nc`, `ip`, `ifconfig`/`route`, `nslookup`/`dig`,
`ldd`/`getent`/`getconf`, `pinentry`, and the `fc-*` font tools. It also adds
`zstd`, `htop`, `vim`, `nano`, `strace`, `rsync`, `sqlite3`, and `envsubst`.

Wolfi does not pull `tzdata` in transitively; the image installs it explicitly
so `/usr/share/zoneinfo` and Python `zoneinfo` lookups such as `Europe/Prague`
work.

Wolfi has no `shellcheck` or `cargo-deny` packages; the image already provides
`shellcheck` from a pinned upstream release and `cargo-deny` with the Rust
toolchain, so do not add them to `EXTRA_PACKAGES`. `chromium-swiftshader` is not
a separate Wolfi package because SwiftShader is bundled in `chromium`. The
shells `ksh`, `loksh`, `mksh`, `oksh`, `tcsh`, `csh`, and `yash` are not available;
configure `CONTAINER_SHELL` with `bash`, `zsh`, `fish`, `dash`, `elvish`, or
`nu`. `font-freefont` and the full `font-noto` set are not installed; the
browser toolchain uses `font-noto-sans-variable`, `font-wqy-microhei`, and
`font-noto-emoji`.

On the first build without `WOLFI_MIGRATION_DONE` set, including fresh
installs, the controller shows a one-time migration notice about packages that
may have been renamed or removed. Set `WOLFI_MIGRATION_DONE=1` in
`config/.env` to suppress it. In an
interactive terminal (stdin and stderr are TTYs) it prompts
`Continue? [Y/n] (continues in 60s)`: yes, Enter, or the 60-second timeout
appends `WOLFI_MIGRATION_DONE=1` to `config/.env` and continues, while `n`
aborts without changing it. When stdin or stderr is not a terminal, as in CI or
scripts, it prints the notice without waiting and without modifying
`config/.env`, then continues the build.

### Rebuild artifacts from the old musl container

The base moved from Alpine/musl to Wolfi/glibc, so build artifacts created inside
the old container must be rebuilt rather than reused: recreate Python virtualenvs
so compiled wheels match glibc
(`rm -rf .venv && python3 -m venv .venv && .venv/bin/pip install -r requirements.txt`),
reinstall `node_modules` when it contains native addons or musl-specific optional
packages such as `esbuild` (`rm -rf node_modules && npm install`), and remove Rust
`target/` directories because the target triple changed and the old outputs are
dead weight (`rm -rf target && cargo build`). A `slackcli` binary copied into
`config/custom-bin` was musl-linked and no longer runs on the Wolfi/glibc image:
delete it and enable the built-in tool instead with `SLACKCLI_TOOL=yes` in
`config/.env`. A `mise` binary copied into `config/custom-bin` can go the same
way: remove it and turn on the image's optional mise tool with `MISE_TOOL=yes`
in `config/.env` (it adds about 150 MB; `auto` follows a host `mise` in
`PATH`).

## 1. Stop and back up

Finish active harness sessions, stop the legacy stacks, and back up their ignored
environment, Compose override, notifier, and signing-key files. Do not remove
containers or images until the shared stack is verified.

## 2. Keep authentication and state

No re-authentication is normally needed. The shared stack uses the same host
state: `~/.claude` (or `CLAUDE_CONFIG_DIR`), `~/.codex`, `~/.pi/agent`, and
`~/.vibe`. Preserve explicit overrides. A harness never used before receives an
empty state directory and can be adopted later.

## 3. Repoint PATH

Replace the old repository's `bin/` entry in the shell profile:

```bash
export PATH="/path/to/harness-docker/bin:$PATH"
```

Open a new shell or source the profile. Launcher names do not change.

## 4. Repoint editor integrations

Update absolute VS Code paths to the same wrapper filenames under this
repository. Claude still uses `claudeCode.claudeProcessWrapper` with terminal
mode disabled; Codex still uses `chatgpt.cliExecutable`. JetBrains integration
is not currently supported.

## 5. Preserve harness configuration

Keep `CLAUDE_CONFIG_DIR="$HOME/.claude"` in the host shell. Codex, pi, and Vibe
default to `~/.codex`, `~/.pi/agent`, and `~/.vibe`; retain any explicit
overrides in the shell or copy them into `config/.env`.

## 6. Convert mounts and integrations

Rename a legacy local Compose service key (`claude`, `codex`, `pi`, or `vibe`)
to `harness` and save it as `config/docker-compose.local.yml`. Review all mounts
and exclusions rather than merging four files blindly. Copy one legacy notifier
to `config/harness-notifier`, make it executable, and transfer required GPG,
AWS-proxy, provider-key, and environment settings to the shared locations
described by the topic guides.

| Legacy item | Shared equivalent |
| --- | --- |
| `<harness>-docker-ctrl start/status/rebuild/stop` | `harness-docker-ctrl <command>` |
| `<harness>-docker` | unchanged launcher name |
| harness-specific Compose service | `harness` |
| harness-specific notifier | `config/harness-notifier` |
| harness-specific image/stack | one generation-aware shared image/stack |

## 7. Start and verify

```bash
harness-docker-ctrl start
harness-docker-ctrl status
claude-docker --version
```

Use another installed harness for the final command if appropriate. Status must
show a current generation before old resources are retired.

## 8. Retire old stacks

On first start, the controller detects running legacy projects and prints the
relevant cleanup commands once. It never executes them. From each old checkout,
run the appropriate explicit command when ready:

```bash
docker compose -p claude-docker down --rmi local
docker compose -p codex-docker down --rmi local
docker compose -p pi-docker down --rmi local
docker compose -p vibe-docker down --rmi local
```

Removing all four legacy local images reclaims roughly 8.5 GB. The one-shot
notice is informational and may be cleared without deleting anything.
