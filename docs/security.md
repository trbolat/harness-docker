# Security model

`harness-docker` is designed to reduce accidental damage from coding-agent
commands. It is a safety net for bad prompts, not a boundary against hostile
code. Do not expose credentials or host paths that an untrusted process must not
read.

The initial defense-in-depth helpers are:

- `docker-filter-proxy`, which accepts only canonical API paths and validates
  container-create requests against allowed bind sources and safe namespace,
  capability, privilege, and device settings;
- the in-container Docker wrapper, which narrows normal CLI use and blocks
  high-risk convenience commands while retaining common Compose, build, and
  debugging workflows. `rmi` is allowed so a session can remove images it
  built; it can also remove any other image on the host daemon, including a
  sandbox's own, which the next rebuild restores. Bulk cleanup such as
  `system prune` and `image prune` stays blocked for sessions; only the
  entrypoint's housekeeping loop calls the real binary, for a dangling-only
  `image prune`; and
- the Git configuration and wrappers, which provide an explicit place for
  push-policy enforcement. The guarded Git command rejects tag publication and
  pushes to configured protected branches, while its explicitly named real
  binary remains available for deliberate bypass.

The entrypoint may copy mounted Git credentials, CLI tokens, signing keys, and
other host configuration into the sandbox user's home. Those values are
available to sandbox processes. Mount only the state needed for the intended
workflow and rely on provider-side permissions and server-side branch protection
for authoritative enforcement.

These controls reduce mistakes without pretending that arbitrary code is safe.
Server-side repository protection remains authoritative, and any mounted state,
credentials, or environment variables are visible to processes that can read
them.

The image grants passwordless sudo inside the container to preserve normal
development workflows. It also installs package managers and language tooling
that can download and execute code. These are intentional usability choices,
not containment guarantees; review image pins and additions as trusted supply
chain inputs.

## Docker access

Compose places two services between the harness and the host daemon. The filter
proxy validates canonical request paths and unsafe create options. The upstream
socket proxy then restricts methods, routes, and direct bind sources before the
request reaches the read-only-mounted host socket. The harness receives only the
filtered TCP endpoint.

Configured project roots and harness state are still visible read-write inside
the sandbox. Git/provider credentials passed through environment variables are
also visible to sandbox processes. Keep local mounts narrow and do not use this
stack for hostile-code isolation.

If mounting host temporary files with `HOST_TMPDIR`, mount only the needed
subdirectory read-only. Mounting the entire directory exposes all of the host
user's temporary files to sandbox processes.

## Known limitations

- A raw Docker API caller can create a local-driver volume backed by an arbitrary
  host path because the upstream socket proxy does not inspect volume-driver
  bind options.
- Docker inspection and logs can reveal sibling-container metadata and output.
- Harness state directories are read-write and may contain authentication or
  session data.
- Network egress is unrestricted.
- TLS trust comes from the image's OS store, which every rebuild upgrades.
  Programs that ship their own root store, such as Node's bundled store, the
  harness CLIs built on embedded runtimes, and browsers installed through
  `EXTRA_PACKAGES` such as Chromium, only stop trusting a distrusted CA once
  their own release does; a rebuild picks up such a release when Alpine or the
  harness publishes it.
- Variables forwarded with `HARNESS_DOCKER_FORWARD_ENV` are kept out of argument
  lists, but they are in the environment of that one session's processes, which
  every process of the same user in the sandbox can read, and in the
  environment of the host-side `docker` client for the length of the session.
  The caller chooses the list; the launcher only refuses names that would change
  how the container starts or finds programs, or that would redirect a harness
  with a shared home (Claude Code, Codex) away from its mounted state directory.
- A command run (`HARNESS_DOCKER_RUN_COMMAND`) gets a narrower environment than
  a harness session: only the session variables and the command's own name
  reach `docker exec`. `HARNESS_DOCKER_FORWARD_ENV`, launch flags, and the
  terminal identity are ignored, so a supervisor's secrets and agent keys cannot
  reach it, even when `config/.env` lists them. `config/.env` cannot turn the
  mode on or change what it runs. The command has the same rights as a harness
  session in that container. Its working directory must stay inside the
  checkout by path (`..` is refused; a symlink inside the checkout is not
  resolved or checked), and the exit marker must lie inside the checkout. The
  exec-ID probe reads the container's process table read-only and can only
  report whether a descendant exists.
- A session end report (`HARNESS_DOCKER_SESSION_END_FD`) goes only to the fd
  the launcher's caller names, which the launcher closes in the session's
  `docker exec` and in every detached child, so a harness session cannot write
  it and cannot keep the consumer's pipe open. A launcher that was itself
  started inside the sandbox is the exception: a same-uid process in the
  container could reach the launcher's report fd through
  `/proc/<launcher pid>/fd/<n>` and forge or delay the report. That requires
  the session's own uid in the container and is outside the
  accident-prevention threat model; a supervisor that runs launchers inside
  the sandbox should not trust a session end report from them.
- Harness extensions, packages, plugins, skills, prompts, and local instruction
  files are trusted code or trusted input. `~/AGENTS.md` and `~/CLAUDE.md` are
  writable from the sandbox, so a session can change the instructions that
  later host and sandbox sessions load.
- OpenCode configuration and data directories are both mounted read-write and
  can contain provider authentication as well as session data.
- The notification server's bundled sound playback is macOS-specific unless its
  player is replaced.

These accepted gaps and their rationale are maintained in
[`SECURITY_ISSUES.md`](../SECURITY_ISSUES.md).
