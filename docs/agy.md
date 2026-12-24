# Antigravity CLI (agy)

The Antigravity CLI is Google's closed-source `agy` binary. The image follows
the latest release from the official tarball distribution: the `install-agy`
Dockerfile stage fetches Google's auto-updater manifest for the image
architecture, validates its version, tarball URL and sha512 digest, downloads
the tarball, verifies it against that digest, and fails the build on an invalid
manifest or when `AGY_VERSION` disagrees with the manifest version. A download
URL must point at the public Antigravity bucket, may not contain `..`, and a
digest must be 128 lowercase hex characters. The digest comes from the same
manifest as the download URL, so it catches a corrupt download but no longer
independently vouches for the release the way a committed digest did. When the
manifest cannot be fetched or parsed after a bounded retry, the stage falls
back to a pinned release with a warning, but only when `AGY_REFRESH` is empty,
starts with `unresolved-`, or equals the pin version, so a build keyed on a
newer upstream release cannot succeed with the older pin; the build's version
summary records `agy.latest` when upstream has a newer release than that pin.

On the host, `harness-docker-ctrl` resolves the same manifest's version for the
host architecture and passes it as the `AGY_REFRESH` build arg, like the other
harnesses' refresh keys, so a rebuild reinstalls `agy` only when upstream
publishes a new release.

Run `agy-docker`; arguments are forwarded after `--dangerously-skip-permissions`,
or after `AGY_LAUNCH_FLAGS` when that override is set. Integrations that accept
a CLI executable can use the absolute path to `agy-docker-vscode-wrapper`. The
launcher exports `AGY_SESSION_ID` and uses the shared session cleanup and
generation-pinning behavior.

The binary requires glibc; the Wolfi base satisfies it. The image installs the
binary root-owned under `/usr/local/bin`, never in `$HOME/.local/bin`.

## Authentication

Headless and interactive runs reuse cached credentials from the shared state
directory. The image sets `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, so the CLI in
the container keeps its login token in
`~/.gemini/antigravity-cli/antigravity-oauth-token` instead of an OS keyring.
A host CLI that keeps its login in an OS keyring (the macOS Keychain) leaves
no token in `~/.gemini`, so its login is not shared with the container; log in
once inside the container instead (`agy login --no-browser` from a container
shell). The token file lands in the mounted `~/.gemini`, survives rebuilds,
and, like the other harnesses' state, is readable by every process in the
sandbox. A host whose CLI already stores the token in that file can
authenticate on the host:

- `agy login` opens a browser; `agy login --no-browser` prints a sign-in URL and
  accepts the authorization code on the terminal, which works over SSH; and
- `agy login --status` exits 0 when signed in and 1 otherwise (`--no-browser`
  cannot be combined with `--status`).

Alternatively set `GEMINI_API_KEY` in `config/.env` (it is passed to the
container) and set `"modelProvider": "gemini"` in
`~/.gemini/antigravity-cli/settings.json`; only the `GEMINI_API_KEY` variable is
read — a key under another name or in a `.env` file has no effect, and the CLI
refuses to start when the provider is set to `gemini` without the variable.

An unauthenticated run without a terminal exits with an authentication error
instead of hanging.

## State

Antigravity CLI keeps its configuration, MCP servers, and conversation
databases under `~/.gemini`. It offers no environment variable to relocate
that directory, so harness-docker mounts the host's `$HOST_HOME/.gemini`
(default `$HOME/.gemini`) read-write at the same path in the container. That directory is shared with a host
`gemini` CLI, which reads the same path, so state written by one is visible to
the other. There is no override variable for it; only the path itself is
fixed.

## Permissions

The launcher starts `agy` with `--dangerously-skip-permissions`, which
auto-approves all tool calls, like the other harness launchers; set
`AGY_LAUNCH_FLAGS=` (empty) or your own flags to replace it. In headless runs
(`agy -p`), an action that would need approval but cannot get it is soft-denied:
the run continues, exits 0, and prints a notice naming the tool to stderr, so
an exit code alone does not prove an action ran; check stderr, or grant tools
ahead of time with `permissions.allow` rules in
`~/.gemini/antigravity-cli/settings.json`.

## Self-update

The CLI self-updates in the background during regular runs and offers an
explicit `agy update` command. The image sets
`AGY_CLI_DISABLE_AUTO_UPDATE=true`, the variable the CLI documents and reads
to disable its background updater, so regular runs never touch an update.
Inside the sandbox the explicit command meets the same root-owned binary: an
`agy update` run as the container user reports `directory /usr/local/bin is
not fully accessible (readable: true, writable: false)`, installs nothing, and
creates no `$HOME/.local/bin` copy. The install script would place the binary
in `$HOME/.local/bin`, which the mirrored `PATH` puts first, so the image
deliberately installs under `/usr/local/bin` instead and the session starts
that image-installed binary by absolute path (`HARNESS_BINARY`), so even a copy
that some later CLI release placed in a user-writable directory cannot shadow
it. A rebuild installs the image's release, normally the current upstream
one, subject to the fallback described above.

## License

The Antigravity CLI is proprietary Google software distributed under Google's
Antigravity terms, not an open-source license. Its inclusion in the image is a
decided dependency; review the current terms before redistributing the image.
