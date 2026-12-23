# Claude Code

Claude Code is installed in the shared image with the vendor installer. Set the
`CC_VERSION` image build argument to request a specific release; an empty value
keeps the installer's current release. The image supplies `claude-session` and
`claude-notifier` integration commands.

Claude Code does not update itself in the sandbox (`DISABLE_AUTOUPDATER=1`); a
`rebuild` installs a newer release. Plugins still update in the background
(`FORCE_AUTOUPDATE_PLUGINS=1`) from every marketplace whose `autoUpdate` is on,
so a session start can bring in new plugin code without a rebuild. Sessions
share the mounted `~/.claude`, so one session's update applies to all of them.

Claude state is expected under `~/.claude` or `CLAUDE_CONFIG_DIR`. Authenticate
on the host before mounting that state. Because sandbox processes can read and
modify it, use a dedicated account or limited credentials when appropriate.

Run `claude-docker`; arguments are forwarded after the launcher's
`--dangerously-skip-permissions` flag, or after `CLAUDE_LAUNCH_FLAGS` when that
override is set (for example `--permission-mode auto --settings <file>`). This
override applies to the terminal launcher, not the Claude VS Code wrapper,
which resets the flags by design. For VS Code, configure the absolute path to
`claude-docker-vscode-wrapper` as `claudeCode.claudeProcessWrapper` and set
`claudeCode.useTerminal` to `false`, because terminal mode bypasses the wrapper.
The launcher exports `CLAUDE_SESSION_ID` and uses the mounted `CLAUDE_CONFIG_DIR`.
Before a session starts (not in command mode) it warns on stderr, once per file,
about any `session-env/*/*.sh` file under that directory larger than
`HARNESS_DOCKER_SESSION_ENV_WARN_BYTES` bytes (a positive integer, default
65536; an invalid value falls back to the default). Claude inlines those files
into every shell call, and a SessionStart hook that appends to one on every
start eventually makes every call fail with E2BIG. The check is one `find`; it
reads no file and never changes, removes, or blocks anything.

Claude's configuration must use the directory layout described in
[Setup](setup.md); the controller fails closed when the unsafe legacy file bind
would be selected. Authentication is performed on the host and reused through
the mounted directory.
