# Development

The repository is split into small host and container helpers:

- `docker-filter-proxy/` validates Docker API requests before forwarding them.
- `beeper/` is an optional host-side HTTP notification server.
- `go-cache-daemon/` is the optional Rust daemon and client for the Go build cache behind `GOCACHEPROG`.
- `scripts/` contains container entrypoints and wrappers.
- `docker/` contains system configuration installed in the image.
- `config/` holds committed examples; machine-local files remain ignored.
- `gpg-keys/` is reserved for ignored local signing keys.

Use the Make targets as the supported development interface:

```bash
make lint
make test
```

`make lint` checks shell sources, rejects `case` statements inside command
substitutions in `bin/` and `scripts/`, and runs `cargo fmt --check` and
`cargo clippy` on the Go cache daemon crate. The case check is a lexical guard
for older shell parsers, not a complete shell grammar check; quotes and comments
can affect its parenthesis count. `make test` runs parameterized host suites for
launching, controller commands, configuration, image/Compose behavior,
generations, updates, proxy security, the Go packages, and the Go cache daemon
crate; the crate tests need Linux and are skipped with a message elsewhere
because they rely on `/proc`. The live smoke check reports a skip when no
generation is running; that is expected in an otherwise green host-only run. Tests that exercise launchers or controller state use a
private checkout copy containing only code and public examples. They never
replace the live pointer, generation heartbeats, local Compose override, or
notifier configuration. The `make test` target checks the live pointer checksum
before and after the suite and fails if it changes. Session heartbeats are
excluded because live sessions can create or remove them during a test run.
The running-container smoke check only inspects the current container.
The launcher suite picks its mock relay ports per run and bounds every wait.

The update suite uses a local bare repository and prefers an unwrapped system
Git binary, with file transport only, prompts disabled, SSH batch mode, and a
bounded PTY run.
This keeps host Git wrappers and remote credentials out of the test path.

The test helpers exercise the same harness table and shared paths used in
production so one harness cannot silently drift. Coverage includes every
launcher and editor-wrapper variant. Image and Compose changes must
also keep the render and smoke assertions green. Keep host utilities small and
direct, preserve security defaults in tests, and never commit a red tree.

The shell entrypoint suite discovers bash, zsh, and fish, plus a separate
`/bin/bash` when it differs from the one on `PATH`. It also checks ash in a
throwaway Alpine container, pulling the image if needed. The container installs
bash, zsh, and a process listing utility for the probe; the image pull and
container run have fixed deadlines. The suite copies
the required files to a temporary root under `.tmp/`, so neither host nor
container probes change the live generation pointer. Shell and Docker probes
have fixed deadlines so a stalled command cannot hold the suite indefinitely.
The container mounts only
that copy at the same path and runs the probe with the host UID and GID. Each
available calling shell starts a launcher and
the controller with a stubbed container command. Each calling shell also checks
library syntax in bash and zsh, sources the shared libraries in zsh and
the launcher library in bash, and parses `#!/bin/sh` scripts with sh and
busybox ash. On hosts where `/bin/bash` is version 3, it runs the syntax
checks there too.

The running-container smoke suite also finds Codex's `codex-path/rg` entry and
executes `--version`. This protects the image contract that the vendored path
resolves to Wolfi's working system ripgrep rather than an incompatible bundled
binary.

Dependency changes require explicit approval before editing package lists or Go
modules. Propose the package and version, why it is needed, and its risk first.

For image or Compose work, render the Compose model and build the affected image
in addition to the host suite. Keep documentation links repository-relative and
update the owning page in the same commit as user-visible flags, environment
variables, tool names, behavior, or supported-harness changes.
