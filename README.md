# harness-docker

Run Claude Code, Codex CLI, pi, Mistral Vibe, OpenCode, and the Antigravity CLI
in one shared Docker
sandbox. Host paths, user identity, shell, Git configuration, and normal Docker
Compose workflows are mirrored closely enough that each harness still feels
native.

This is an opinionated daily-driver safety net for bad prompts, not bad actors.
It reduces accidental damage without claiming to contain deliberately hostile
code. Do not mount sensitive data or expose Docker access when adversarial-code
isolation is required. See [Security](docs/security.md) and
[accepted security issues](SECURITY_ISSUES.md).

## Supported harnesses

| Harness | Launcher | Guide |
| --- | --- | --- |
| Claude Code | `claude-docker` | [Claude Code](docs/claude-code.md) |
| Codex CLI | `codex-docker` | [Codex](docs/codex.md) |
| pi | `pi-docker` | [pi](docs/pi.md) |
| Mistral Vibe | `vibe-docker` | [Mistral Vibe](docs/vibe.md) |
| OpenCode | `opencode-docker` | [OpenCode](docs/opencode.md) |
| Antigravity CLI | `agy-docker` | [Antigravity CLI](docs/agy.md) |

## Quick start

Requirements are macOS or Linux on amd64 or arm64, Docker Compose v2, and host
authentication for at least one harness. Go 1.23 or newer is needed only to
build optional host tools such as the beeper and MCP gateway.

```bash
export PATH="/path/to/harness-docker/bin:$PATH"
cp config/docker-compose.local.example.yml config/docker-compose.local.yml
# Edit the local file to mount only the project roots the sandbox may access.
harness-docker-ctrl start
harness-docker-ctrl status
codex-docker
```

Launch from a mounted working directory. Arguments are forwarded to the selected
harness. A launcher that receives TERM, INT, or HUP stops its session in the
container before it exits, or exits 125 when it cannot confirm the stop (see [Session lifecycle](docs/lifecycle.md)). A supervising program can ask a launcher
what it supports with `HARNESS_DOCKER_PRINT_FEATURES=1`, get a session token to
probe with `HARNESS_DOCKER_REPORT_EXEC_ID=1`, and receive a verified
`HARNESS_DOCKER_SESSION_END=…` line on a file descriptor it names with
`HARNESS_DOCKER_SESSION_END_FD`. Cleanup of retired generations runs detached
after a session ends, so slow Compose teardown does not delay launcher exit;
the reap also removes the retired generation's images unless
`HARNESS_DOCKER_KEEP_IMAGES=yes`.
Use `harness-docker-ctrl shell`, `exec`, `rebuild`, `gc`, or `stop` for shared
lifecycle operations. Read [Setup](docs/setup.md) before first use.
`rebuild` reinstalls only the harness CLIs with a new upstream release and
upgrades Wolfi packages daily (`rebuild --refresh` forces it), reusing cached
layers otherwise; pass `--no-cache` for a full rebuild. Successful builds also tag the image as
`harness-docker:latest` for direct external runs.

The image is based on Wolfi; `EXTRA_PACKAGES` uses Wolfi package names, which
differ from Alpine's for several common tools (see
[Package names](docs/migration.md#package-names)). The first build without
`WOLFI_MIGRATION_DONE` set, fresh installs included, shows a one-time migration
notice; set `WOLFI_MIGRATION_DONE=1` in `config/.env` to suppress it. The image
also carries `rsync`, `column`, GNU `coreutils` (including `join` and a
multi-argument `readlink`), `mount` from util-linux, time zone data, `kcat`
(Kafka client), `protoc` with the protobuf well-known type definitions, and the
Python modules Pillow, zstandard, and pypdf. mise, which installs
the tool versions a project pins, is optional and switched by `MISE_TOOL`
(`yes`, `auto`, or `no`; default `auto`, which enables it when the host has
`mise` in `PATH`); when it is on, the image installs the pinned stripped
release, which adds about 150 MB; its installs last until the next rebuild, and
project configurations are trusted only through `mise trust` or
`MISE_TRUSTED_CONFIG_PATHS` (see [mise](docs/setup.md#mise)).

The Go, Rust, and Java toolchains are optional and switched by `GO_TOOLCHAIN`,
`RUST_TOOLCHAIN`, and `JAVA_TOOLCHAIN` (`yes`, `auto`, or `no`; default `auto`,
which installs a toolchain only when the host has it; Go also brings
`golangci-lint`, Rust brings `cargo-audit`,
`cargo-deny`, `cmake`, `perl`, and a shared `sccache` compile cache, and Java
installs the Wolfi `openjdk` package of the host's major version, about
260 MB). The Go build cache is
capped by `GO_CACHE_CAP_GB` (default 40) and trimmed in the background when
`GOCACHE` is set, which the compose setup does (see
[Disk usage](docs/setup.md#disk-usage)). A toolchain that
is off leaves stub
commands that explain how to enable it. The optional browser/E2E toolchain is
switched by `E2E_BROWSER_TOOLCHAIN` (`yes` or `no`; default `no`) and installs
headless Chromium, fonts, the ffmpeg CLI, and a global `puppeteer-core`, with
the Puppeteer/Playwright environment variables added to the container only
while it is on. The optional security audit toolchain is switched by
`SECURITY_TOOLCHAIN` (`yes` or `no`; default `no`) and installs `govulncheck`,
`gitleaks`, `trivy`, `zizmor`, `actionlint`, and `osv-scanner` for vulnerability
and secret scans. The optional observability toolchain is switched by
`OBSERVABILITY_TOOLCHAIN` (`yes` or `no`; default `no`) and installs
`promtool` and `mimirtool` for Prometheus rules and Grafana Mimir alerts. The
optional Go build cache daemon is switched by `GO_CACHE_DAEMON` (`yes` or
`no`; default `no`), needs the Go and Rust toolchains on, and serves the Go
build cache from RAM behind `GOCACHEPROG` (see
[Go build cache daemon](docs/setup.md#go-build-cache-daemon)). The
optional Slack CLI is switched by `SLACKCLI_TOOL` (`yes`,
`auto`, or `no`; default `auto`, which enables it when the host has `slackcli`
in `PATH` or a real `~/.config/slackcli` state directory); when it is on, the
image installs the pinned official release and `~/.config/slackcli` is mounted
read-write from the host. See
[Language toolchains](docs/setup.md#language-toolchains),
[Go build cache daemon](docs/setup.md#go-build-cache-daemon),
[Browser / E2E toolchain](docs/setup.md#browser--e2e-toolchain),
[Security audit toolchain](docs/setup.md#security-audit-toolchain),
[Observability toolchain](docs/setup.md#observability-toolchain),
[Slack CLI tool](docs/setup.md#slack-cli-tool), and
[mise](docs/setup.md#mise).

## Documentation

- [Setup and host integration](docs/setup.md), including
  [language toolchains](docs/setup.md#language-toolchains),
  [Go build cache daemon](docs/setup.md#go-build-cache-daemon), and
  [disk usage](docs/setup.md#disk-usage)
- Harnesses: [Claude Code](docs/claude-code.md), [Codex](docs/codex.md),
  [pi](docs/pi.md), [Mistral Vibe](docs/vibe.md), [OpenCode](docs/opencode.md),
  and [Antigravity CLI](docs/agy.md)
- [Session lifecycle](docs/lifecycle.md)
- [Generations and zero-downtime rebuilds](docs/generations.md)
- [Updates](docs/updates.md)
- [Security model and known limitations](docs/security.md)
- [AWS credential proxy](docs/aws.md)
- [GPG signing](docs/gpg.md)
- [Beeper and notifications](docs/notifications.md)
- [Host MCP gateway](docs/mcpbridge.md)
- [Migration from the standalone stacks](docs/migration.md)
- [Development and testing](docs/development.md)

## Supersedes

This repository replaces the separate `claude-docker`, `codex-docker`,
`pi-docker`, and `vibe-docker` repositories with one image, lifecycle, security
policy, and set of host integrations. Existing launcher names remain unchanged.
See the [migration guide](docs/migration.md) before retiring an old stack.

## License

See [LICENSE](LICENSE).
