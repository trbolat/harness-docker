# shellcheck shell=bash

# Language toolchains that the image can include (Go, Rust, Java) plus the
# browser/E2E, security audit and observability toolchains and the Slack CLI
# and mise tools. Go, Rust and Java
# are switched by
# <NAME>_TOOLCHAIN=yes|auto|no (default auto) and resolved on the host before
# the build into a <NAME>_VERSION build argument; an empty version means the
# toolchain is not installed and the image gets stub commands instead. The
# browser toolchain has no version and no host tool to mirror, so it is
# switched by E2E_BROWSER_TOOLCHAIN=yes|no (default no). The security audit
# toolchain has no version and no host tool to mirror either, so it is switched
# by SECURITY_TOOLCHAIN=yes|no (default no). The observability toolchain has no
# version and no host tool to mirror either, so it is switched by
# OBSERVABILITY_TOOLCHAIN=yes|no (default no). The Go build cache daemon has
# no host version to mirror either, so it is switched by GO_CACHE_DAEMON=yes|no
# (default no); yes needs both the Go and Rust toolchains on and adds the
# daemon's settings and GOCACHEPROG to the container environment through
# toolchain_compose_yaml. The Slack CLI tool is
# switched by SLACKCLI_TOOL=yes|auto|no (default auto) and resolved into a
# SLACKCLI_VERSION build argument the same way: an empty version installs
# nothing, and a set one installs the pinned release from the Dockerfile (the
# image never runs a host slackcli binary; see toolchain_host_slackcli). The
# mise tool is switched by MISE_TOOL=yes|auto|no (default auto) and resolved
# into a MISE_VERSION build argument the same way: an empty version installs
# nothing, and a set one installs the pinned release from the Dockerfile (auto
# follows a host mise on PATH; see toolchain_host_mise).
# Sourced by harness-docker-ctrl, which runs under macOS bash 3.2: no
# associative arrays, no case modification, no letter ranges.

# The Slack CLI release the image installs when the tool is on. The matching
# per-architecture SHA-256 hashes live in the Dockerfile next to the download,
# so a version bump moves both in one commit; a mismatch fails the build at the
# checksum check.
TOOLCHAIN_SLACKCLI_VERSION=0.21.1

# The mise release the image installs when the tool is on. The matching
# per-architecture SHA-256 hashes live in the Dockerfile next to the download,
# so a version bump moves both in one commit; a mismatch fails the build at the
# checksum check.
TOOLCHAIN_MISE_VERSION=2026.12.10

TOOLCHAIN_GO_FALLBACK=go1.26.0
TOOLCHAIN_GO_RE='^go[0-9]+\.[0-9]+(\.[0-9]+)?((rc|beta)[0-9]+)?$'

# The Java major the image installs under JAVA_TOOLCHAIN=yes when the host has
# no detectable java. There is no network lookup: Wolfi ships one openjdk
# package per major, so the fallback is a package name, not a release version.
TOOLCHAIN_JAVA_FALLBACK=25

# The Java majors Wolfi currently packages (the APKINDEX ships openjdk-7, 8
# and 10 through 27; there is no 9 and no 14). Under auto, a host major
# outside this list falls back to TOOLCHAIN_JAVA_FALLBACK with a warning,
# because an unpkgaged major would fail the image build at
# `apk add openjdk-<major>`. The list is hardcoded and grows with Wolfi, so a
# host on a newer unpackaged major also falls back until it is updated. An
# explicit JAVA_VERSION pin is never redirected: an unpackaged pin still
# fails the build.
TOOLCHAIN_JAVA_WOLFI_MAJORS=" 7 8 10 11 12 13 15 16 17 18 19 20 21 22 23 24 25 26 27 "

# Stable Go release from the Go project, e.g. go1.26.1; empty when unreachable.
# The first line is cut without a pipe: under bash 5.3 on this class of host,
# `$(curl … | head -n 1)` intermittently returns nothing (a head that exits
# before curl's write makes pipefail fail the substitution), which would
# silently fall back to TOOLCHAIN_GO_FALLBACK. Reading the whole short body and
# dropping the second line here is race-free.
toolchain_latest_go() {
  local out
  out=$(curl -fsS --max-time 10 'https://go.dev/VERSION?m=text' 2>/dev/null) || out=""
  out=${out%%$'\n'*}
  [[ "$out" =~ $TOOLCHAIN_GO_RE ]] || out=""
  printf '%s' "$out"
}

# Stable Rust release from the channel manifest, e.g. 1.85.0; empty when
# unreachable. The version is the first `version = "X.Y.Z (...)"` line of the
# [pkg.rust] table.
toolchain_latest_rust() {
  local manifest out
  # The manifest is read in full before parsing: a parser that exits at the
  # first match would close the pipe on a large manifest, and curl's failure
  # would then discard a valid version under pipefail.
  manifest=$(curl -fsS --max-time 10 https://static.rust-lang.org/dist/channel-rust-stable.toml 2>/dev/null) || manifest=""
  out=$(printf '%s\n' "$manifest" \
    | awk '/^\[/ { in_rust = ($0 == "[pkg.rust]"); next }
           in_rust && !done && /^version = "/ { sub(/^version = "/, ""); sub(/[ "].*/, ""); print; done = 1 }') || out=""
  [[ "$out" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || out=""
  printf '%s' "$out"
}

# Host versions, empty when the tool is missing or prints something unexpected.
# Go prints release candidates and betas (go1.25rc1) as they are, and go.dev
# publishes them. A host rustc that is a nightly or beta names a stable release
# that may not exist yet, so it prints "prerelease" and the caller falls back to
# the latest stable.
toolchain_host_go() {
  local out
  command -v go >/dev/null 2>&1 || return 0
  out=$(go version 2>/dev/null | awk '{print $3}') || out=""
  [[ "$out" =~ $TOOLCHAIN_GO_RE ]] || out=""
  printf '%s' "$out"
}

toolchain_host_rust() {
  local out
  command -v rustc >/dev/null 2>&1 || return 0
  out=$(rustc --version 2>/dev/null | awk '{print $2}') || out=""
  if [[ "$out" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then printf '%s' "$out"
  elif [[ "$out" =~ ^[0-9]+\.[0-9]+\.[0-9]+- ]]; then printf prerelease
  fi
}

# The host's Java major, empty when Java is missing or prints something
# unexpected. Every macOS carries /usr/bin/java, but it is a stub that fails
# and can pop an install dialog until a JDK exists, so Darwin counts Java only
# when /usr/libexec/java_home succeeds, and reads the version from the release
# file inside that home; the bare /usr/bin/java stub is never run. Elsewhere,
# `java -version` that exits 0 is the probe, and its first line is the source
# (as `openjdk version "21.0.7"`). Both sources share one mapping: a legacy
# 1.8.0_x line means 8, and anything unparseable is not a version to pin.
toolchain_host_java() {
  local out major probe
  # The macOS helper lives at a fixed absolute path, so the usual PATH mock
  # cannot stand in for it; tests point TOOLCHAIN_JAVA_HOME_PROBE at a stub
  # instead. Everything else stays behind the uname gate.
  probe=${TOOLCHAIN_JAVA_HOME_PROBE:-/usr/libexec/java_home}
  if [[ "$(uname 2>/dev/null || true)" == Darwin ]]; then
    local home
    home=$("$probe" >/dev/null 2>&1 && "$probe" 2>/dev/null) || return 0
    [[ -n "$home" && -r "$home/release" ]] || return 0
    out=$(awk -F'"' '/^JAVA_VERSION="/ {print $2; exit}' "$home/release") || out=""
  else
    command -v java >/dev/null 2>&1 || return 0
    # A JAVA_TOOL_OPTIONS set on the host makes java print a `Picked up…`
    # banner first, so take the first line that carries the version, not the
    # first line.
    out=$(java -version 2>&1 | awk '/version "/ {print; exit}' 2>/dev/null) || out=""
    out=$(printf '%s' "$out" | sed 's/.*version[" ]*"\([0-9][0-9]*\)\(\.[0-9][0-9]*\)\{0,1\}.*/\1\2/') || out=""
  fi
  case "$out" in
    1.*)
      major=${out#1.}
      major=${major%%.*}
      [[ "$major" == [0-9]* ]] || return 0
      printf '%s' "$major" ;;
    [0-9]*)
      major=${out%%.*}
      [[ "$major" == [0-9]* ]] || return 0
      printf '%s' "$major" ;;
    *) return 0 ;;
  esac
}

# Whether the host wants the Slack CLI: a slackcli in PATH (whose macOS binary
# the image cannot run), or a real state directory at the path the tool mounts
# (${HOST_HOME:-$HOME}/.config/slackcli). The directory alone is not enough: a
# `yes` run that found no config creates an empty one, and an empty directory
# means no Slack workspace was ever set up, so a later `auto` would stay on for
# good without a real config. workspaces.json is the file slackcli writes for
# every signed-in workspace.
toolchain_host_slackcli() {
  command -v slackcli >/dev/null 2>&1 && return 0
  [[ -s "${HOST_HOME:-${HOME:-}}/.config/slackcli/workspaces.json" ]]
}

# Whether the host wants mise: a mise in PATH. There is no config directory to
# look for, because none is mounted for mise.
toolchain_host_mise() {
  command -v mise >/dev/null 2>&1
}

# Set TOOLCHAIN_RESULT to the version to install, or "" for not installed, and
# TOOLCHAIN_NOTE to why a version is missing when it is not simply off.
#   $1 label (Go|Rust)  $2 mode  $3 explicit pin  $4 host version  $5 latest-lookup function  $6 variable prefix (GO|RUST)
# An explicit pin means the toolchain is wanted at that version unless the mode
# is no. yes falls back to the latest stable when the host has none, and auto
# does so for a pre-release host rustc. Only Go has a built-in fallback for a
# failed lookup. Outside a build (TOOLCHAIN_BUILD not true) nothing touches the
# network and nothing is fatal: a version that would need a lookup stays empty
# with the note "unresolved".
toolchain_resolve_one() {
  local label="$1" mode="$2" pin="$3" host="$4" latest_fn="$5" prefix="$6" version="" build="${TOOLCHAIN_BUILD:-false}" need_latest=false
  TOOLCHAIN_RESULT=""
  TOOLCHAIN_NOTE=""
  case "$mode" in
    no)
      [[ -z "$pin" || "$build" != true ]] || echo "Note: ${prefix}_VERSION is ignored because ${prefix}_TOOLCHAIN=no." >&2
      return 0 ;;
    yes|auto)
      if [[ -n "$pin" ]]; then version="$pin"
      elif [[ -n "$host" && "$host" != prerelease ]]; then version="$host"
      elif [[ "$mode" == yes || "$host" == prerelease ]]; then need_latest=true
      fi ;;
    *)
      if [[ "$build" == true ]]; then die "${prefix}_TOOLCHAIN must be yes, auto, or no (got '$mode')"; fi
      TOOLCHAIN_NOTE="invalid mode"
      return 0 ;;
  esac
  if [[ "$need_latest" == true ]]; then
    if [[ "$build" != true ]]; then TOOLCHAIN_NOTE=unresolved; return 0; fi
    version=$("$latest_fn")
    if [[ -z "$version" ]]; then
      if [[ "$label" == Go ]]; then
        version="$TOOLCHAIN_GO_FALLBACK"
        echo "Warning: could not look up the latest Go release; using $version." >&2
      else
        die "could not look up the latest Rust release and the host has no stable rustc; set RUST_VERSION to pin one"
      fi
    fi
  fi
  TOOLCHAIN_RESULT="$version"
}

toolchain_resolve_go_cache_daemon() {
  # The Go build cache daemon has no host version to resolve and no pin, so
  # like the observability toolchain its mode is only validated. An invalid
  # value stops the build but only draws a note outside one. The daemon is
  # built from source inside the image, so yes needs both language toolchains
  # in the build: Rust to compile it and Go for the builds it serves.
  GO_CACHE_DAEMON_VERSION=""
  GO_CACHE_DAEMON_NOTE=""
  case "$GO_CACHE_DAEMON" in
    yes)
      GO_CACHE_DAEMON_VERSION=daemon
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then
        [[ -n "$GO_VERSION" && -n "$RUST_VERSION" ]] \
          || die 'GO_CACHE_DAEMON=yes needs the Rust and Go toolchains on'
      fi ;;
    no) ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "GO_CACHE_DAEMON must be yes or no (got '$GO_CACHE_DAEMON')"; fi
      GO_CACHE_DAEMON_NOTE="invalid mode" ;;
  esac
}

# Validate and resolve both toolchains, the browser, security audit and
# observability toolchains, the Go build cache daemon switch and the Slack CLI
# and mise tools; exports
# GO_TOOLCHAIN, RUST_TOOLCHAIN, GO_VERSION and RUST_VERSION (empty when off),
# JAVA_TOOLCHAIN and JAVA_VERSION (empty when off),
# E2E_BROWSER_TOOLCHAIN (yes or no), BROWSER_VERSION, SECURITY_TOOLCHAIN (yes
# or no), SECURITY_VERSION, OBSERVABILITY_TOOLCHAIN (yes or no),
# OBSERVABILITY_VERSION, GO_CACHE_DAEMON (yes or no) and
# GO_CACHE_DAEMON_VERSION, SLACKCLI_TOOL, SLACKCLI_VERSION, MISE_TOOL and
# MISE_VERSION.
# With the browser toolchain on, toolchain_compose_yaml adds the driver
# variables that point Node browser drivers at the system Chromium to the
# container environment, so a project's `npm install` does not download a
# duplicate browser. Fails when
# an EXTRA_* package list is set for a toolchain that is off.
resolve_toolchains() {
  GO_TOOLCHAIN="${GO_TOOLCHAIN:-auto}"
  RUST_TOOLCHAIN="${RUST_TOOLCHAIN:-auto}"
  E2E_BROWSER_TOOLCHAIN="${E2E_BROWSER_TOOLCHAIN:-no}"
  SECURITY_TOOLCHAIN="${SECURITY_TOOLCHAIN:-no}"
  OBSERVABILITY_TOOLCHAIN="${OBSERVABILITY_TOOLCHAIN:-no}"
  GO_CACHE_DAEMON="${GO_CACHE_DAEMON:-no}"
  toolchain_resolve_one Go "$GO_TOOLCHAIN" "${GO_VERSION:-}" "$(toolchain_host_go)" toolchain_latest_go GO
  GO_VERSION="$TOOLCHAIN_RESULT"; GO_NOTE="$TOOLCHAIN_NOTE"
  toolchain_resolve_one Rust "$RUST_TOOLCHAIN" "${RUST_VERSION:-}" "$(toolchain_host_rust)" toolchain_latest_rust RUST
  RUST_VERSION="$TOOLCHAIN_RESULT"; RUST_NOTE="$TOOLCHAIN_NOTE"
  # Java resolves like the language toolchains but carries no network lookup:
  # the resolved version is a major that names Wolfi's openjdk-<major> package,
  # and a host without java falls back to TOOLCHAIN_JAVA_FALLBACK under yes.
  # Under auto, a host major Wolfi does not package falls back to it too, with
  # a warning in the build; a pin is never redirected. A pin must be a plain
  # major number; anything else stops the build.
  JAVA_NOTE=""
  JAVA_TOOLCHAIN="${JAVA_TOOLCHAIN:-auto}"
  case "$JAVA_TOOLCHAIN" in
    yes|auto)
      version="${JAVA_VERSION:-}"
      pinned=false
      [[ -z "$version" ]] || pinned=true
      if [[ -z "$version" ]]; then
        version="$(toolchain_host_java)"
        if [[ -z "$version" && "$JAVA_TOOLCHAIN" == yes ]]; then version="$TOOLCHAIN_JAVA_FALLBACK"; fi
      fi
      if [[ -n "$version" && ! "$version" =~ ^[0-9]+$ ]]; then
        # A pin that is not a plain major dies in the build pass. Outside one
        # the pin is kept, the way the language resolver keeps its pin, so the
        # build pass sees and rejects it instead of `start` silently dropping
        # it and building the image without Java.
        if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "JAVA_VERSION must be a Java major version such as 25 (got '$version')"; fi
        JAVA_NOTE="invalid version"
      elif [[ "$pinned" == false && "$JAVA_TOOLCHAIN" == auto ]] \
        && [[ " $TOOLCHAIN_JAVA_WOLFI_MAJORS " != *" $version "* ]]; then
        # auto only: the host major has no Wolfi package, so the image build
        # would fail at `apk add openjdk-<major>`; fall back to the LTS major
        # instead. The fallback applies in both passes so the container
        # environment and the build argument agree.
        if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then
          echo "Warning: Java $version is not packaged by Wolfi; using $TOOLCHAIN_JAVA_FALLBACK." >&2
        else
          JAVA_NOTE="host major not packaged by Wolfi"
        fi
        version="$TOOLCHAIN_JAVA_FALLBACK"
      fi ;;
    no)
      [[ -z "${JAVA_VERSION:-}" || "${TOOLCHAIN_BUILD:-false}" != true ]] || echo "Note: JAVA_VERSION is ignored because JAVA_TOOLCHAIN=no." >&2
      version="" ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "JAVA_TOOLCHAIN must be yes, auto, or no (got '$JAVA_TOOLCHAIN')"; fi
      version=""
      JAVA_NOTE="invalid mode" ;;
  esac
  JAVA_VERSION="$version"
  # The browser toolchain has no host version to resolve and no pin, so its
  # mode is only validated. Like the other toolchains, an invalid value stops
  # the build but only draws a note outside one. toolchain_compose_yaml adds
  # the driver variables that point Node at the system Chromium to the
  # container environment with the toolchain on; the image never carries them
  # set-but-empty, which would shadow a project's .puppeteerrc.
  BROWSER_VERSION=""
  case "$E2E_BROWSER_TOOLCHAIN" in
    yes)
      BROWSER_VERSION=chromium ;;
    no) ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "E2E_BROWSER_TOOLCHAIN must be yes or no (got '$E2E_BROWSER_TOOLCHAIN')"; fi
      BROWSER_NOTE="invalid mode" ;;
  esac
  # The security audit toolchain has no host version to resolve and no pin,
  # so like the browser toolchain its mode is only validated. An invalid value
  # stops the build but only draws a note outside one.
  SECURITY_VERSION=""
  SECURITY_NOTE=""
  case "$SECURITY_TOOLCHAIN" in
    yes)
      SECURITY_VERSION=scanners ;;
    no) ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "SECURITY_TOOLCHAIN must be yes or no (got '$SECURITY_TOOLCHAIN')"; fi
      SECURITY_NOTE="invalid mode" ;;
  esac
  # The observability toolchain has no host version to resolve and no pin, so
  # like the browser and security audit toolchains its mode is only validated.
  # An invalid value stops the build but only draws a note outside one.
  OBSERVABILITY_VERSION=""
  OBSERVABILITY_NOTE=""
  case "$OBSERVABILITY_TOOLCHAIN" in
    yes)
      OBSERVABILITY_VERSION=metrics ;;
    no) ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "OBSERVABILITY_TOOLCHAIN must be yes or no (got '$OBSERVABILITY_TOOLCHAIN')"; fi
      OBSERVABILITY_NOTE="invalid mode" ;;
  esac
  toolchain_resolve_go_cache_daemon
  # The Slack CLI tool resolves like the language toolchains, but there is no
  # host version to mirror: the image installs a pinned upstream release, so
  # the resolved version is only that pin (on) or empty (off). auto reads the
  # host only, never the network, so non-build commands resolve it too.
  SLACKCLI_NOTE=""
  SLACKCLI_TOOL="${SLACKCLI_TOOL:-auto}"
  case "$SLACKCLI_TOOL" in
    yes) SLACKCLI_VERSION="$TOOLCHAIN_SLACKCLI_VERSION" ;;
    no) SLACKCLI_VERSION="" ;;
    auto)
      if toolchain_host_slackcli; then SLACKCLI_VERSION="$TOOLCHAIN_SLACKCLI_VERSION"; else SLACKCLI_VERSION=""; fi ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "SLACKCLI_TOOL must be yes, auto, or no (got '$SLACKCLI_TOOL')"; fi
      SLACKCLI_VERSION=""
      SLACKCLI_NOTE="invalid mode" ;;
  esac
  # The mise tool resolves like the Slack CLI tool: a pinned upstream release
  # with no host version to mirror, so the resolved version is only that pin
  # (on) or empty (off). auto reads the host only, never the network, so
  # non-build commands resolve it too.
  MISE_NOTE=""
  MISE_TOOL="${MISE_TOOL:-auto}"
  case "$MISE_TOOL" in
    yes) MISE_VERSION="$TOOLCHAIN_MISE_VERSION" ;;
    no) MISE_VERSION="" ;;
    auto)
      if toolchain_host_mise; then MISE_VERSION="$TOOLCHAIN_MISE_VERSION"; else MISE_VERSION=""; fi ;;
    *)
      if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then die "MISE_TOOL must be yes, auto, or no (got '$MISE_TOOL')"; fi
      MISE_VERSION=""
      MISE_NOTE="invalid mode" ;;
  esac
  if [[ "${TOOLCHAIN_BUILD:-false}" == true ]]; then
    [[ -n "$GO_VERSION" || -z "${EXTRA_GO_PACKAGES:-}" ]] \
      || die 'EXTRA_GO_PACKAGES is set but the Go toolchain is not installed; set GO_TOOLCHAIN=yes (or have Go on the host with auto), or unset EXTRA_GO_PACKAGES'
    [[ -n "$RUST_VERSION" || -z "${EXTRA_CARGO_PACKAGES:-}" ]] \
      || die 'EXTRA_CARGO_PACKAGES is set but the Rust toolchain is not installed; set RUST_TOOLCHAIN=yes (or have Rust on the host with auto), or unset EXTRA_CARGO_PACKAGES'
  fi
  export GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION
  export JAVA_TOOLCHAIN JAVA_VERSION
  export E2E_BROWSER_TOOLCHAIN BROWSER_VERSION
  export SECURITY_TOOLCHAIN SECURITY_VERSION
  export OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION
  export GO_CACHE_DAEMON GO_CACHE_DAEMON_VERSION
  export SLACKCLI_TOOL SLACKCLI_VERSION
  export MISE_TOOL MISE_VERSION
}

toolchain_status_line() {
  local label="$1" mode="$2" version="$3" note="${4:-}"
  printf '%-7s mode=%-4s version=%s\n' "$label" "$mode" "${version:-${note:-not installed}}"
}

# The Slack CLI mount line, or empty only when the tool is off: names the host
# directory the build exposes read-write, so the summary makes it plain that
# live Slack credentials become visible. A directory that cannot be created is
# skipped as a mount, and the note then says (mount skipped) instead.
toolchain_slackcli_mount_note() {
  [[ -n "${SLACKCLI_VERSION:-}" ]] || return 0
  local dir="$HOST_HOME/.config/slackcli"
  if (umask 077 && mkdir -p "$dir") 2>/dev/null; then
    printf 'config=%s (rw)' "$dir"
  else
    printf 'config=%s (mount skipped)' "$dir"
  fi
}

print_toolchain_summary() {
  echo 'Toolchains (configured):'
  toolchain_status_line Go "$GO_TOOLCHAIN" "$GO_VERSION" "${GO_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Rust "$RUST_TOOLCHAIN" "$RUST_VERSION" "${RUST_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Java "$JAVA_TOOLCHAIN" "${JAVA_VERSION:-}" "${JAVA_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Browser "$E2E_BROWSER_TOOLCHAIN" "${BROWSER_VERSION:-}" "${BROWSER_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Slack "$SLACKCLI_TOOL" "${SLACKCLI_VERSION:-}" "${SLACKCLI_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Mise "$MISE_TOOL" "${MISE_VERSION:-}" "${MISE_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Audit "$SECURITY_TOOLCHAIN" "${SECURITY_VERSION:-}" "${SECURITY_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line Metrics "$OBSERVABILITY_TOOLCHAIN" "${OBSERVABILITY_VERSION:-}" "${OBSERVABILITY_NOTE:-}" | sed 's/^/  /'
  toolchain_status_line GoCache "$GO_CACHE_DAEMON" "${GO_CACHE_DAEMON_VERSION:-}" "${GO_CACHE_DAEMON_NOTE:-}" | sed 's/^/  /'
  local slackcli_mount
  slackcli_mount=$(toolchain_slackcli_mount_note)
  [[ -z "$slackcli_mount" ]] || printf '          %s\n' "$slackcli_mount"
}

# The daemon's byte-size grammar: a positive byte count, or a positive number
# with MB or GB (binary units).
go_cache_daemon_bytesize() {
  local text="$1" number unit_shift max
  case "$text" in
    *MB) number="${text%MB}"; unit_shift=20 ;;
    *GB) number="${text%GB}"; unit_shift=30 ;;
    *) number="$text"; unit_shift=0 ;;
  esac
  [[ "$number" =~ ^[1-9][0-9]*$ ]] || return 1
  case "$unit_shift" in
    20) max=8796093022207 ;;
    30) max=8589934591 ;;
    *) max=9223372036854775807 ;;
  esac
  if ((${#number} > ${#max})); then
    return 1
  fi
  if ((${#number} == ${#max})) && ((10#$number > 10#$max)); then
    return 1
  fi
  printf '%s' $(( number << unit_shift ))
}

# The daemon's tmpfs holds the RAM tier, its staging files and the socket, so
# it is the hard cap plus headroom for the rest. The fallback directory sits
# beside the mount so a full tmpfs cannot fail a put.
go_cache_daemon_tmpfs_bytes() {
  local bytes
  bytes=$(go_cache_daemon_bytesize "$1") || return 1
  if ((bytes > 9223372036854775807 - 2147483648)); then return 1; fi
  printf '%s' $((bytes + 2147483648))
}

# Mirrors Go's quoted.Split of GOCACHEPROG: a word with whitespace or quotes
# is wrapped in single or double quotes, and one with both cannot be written.
go_cache_daemon_quote_word() {
  local word="$1"
  case "$word" in
    *" "*|*$'\t'*|*$'\n'*|*$'\r'*|*"'"*|*'"'*)
      if [[ "$word" != *"'"* ]]; then
        printf "'%s'" "$word"
      elif [[ "$word" != *'"'* ]]; then
        printf '"%s"' "$word"
      else
        echo "Error: GOCACHEPROG argument contains both single and double quotes: $word" >&2
        return 1
      fi ;;
    *) printf '%s' "$word" ;;
  esac
}

toolchain_compose_go_cache_daemon_env() {
  local quote daemon_socket daemon_fallback daemon_rpc_timeout daemon_log_dir entry value
  local client_command="" client_word quoted_word
  quote="'"
  printf '%s' $'\n      GO_CACHE_DAEMON: \'yes\''
  # The client gets these on its GOCACHEPROG command line and the rest of the
  # container reads them from the environment, so both have to agree.
  daemon_socket=/tmp/go-cache-daemon/daemon.sock
  daemon_fallback=/tmp/go-cache-daemon-fallback
  daemon_rpc_timeout="${GO_CACHE_DAEMON_RPC_TIMEOUT:-10s}"
  daemon_log_dir="${GO_CACHE_DAEMON_LOG_DIR:-$HOST_HOME/.cache/go-cache-daemon/log}"
  for client_word in /usr/local/bin/go-cache-daemon client --socket "$daemon_socket" \
    --fallback-dir "$daemon_fallback" --rpc-timeout "$daemon_rpc_timeout" --log-dir "$daemon_log_dir"; do
    if ! quoted_word=$(go_cache_daemon_quote_word "$client_word"); then return 1; fi
    if [[ -z "$client_command" ]]; then client_command="$quoted_word"; else client_command+=" $quoted_word"; fi
  done
  for entry in \
    "GO_CACHE_DAEMON_SOCKET=$daemon_socket" \
    "GO_CACHE_DAEMON_RAM_DIR=/tmp/go-cache-daemon/ram" \
    "GO_CACHE_DAEMON_RAM_SOFT_MAX=${GO_CACHE_DAEMON_RAM_SOFT_MAX:-4GB}" \
    "GO_CACHE_DAEMON_RAM_HARD_MAX=${GO_CACHE_DAEMON_RAM_HARD_MAX:-6GB}" \
    "GO_CACHE_DAEMON_DISK_DIR=$HOST_HOME/.cache/go-cache-daemon/disk" \
    "GO_CACHE_DAEMON_DISK_MAX=${GO_CACHE_DAEMON_DISK_MAX:-20GB}" \
    "GO_CACHE_DAEMON_ADMIT=${GO_CACHE_DAEMON_ADMIT:-size_lt:1MB}" \
    "GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT=${GO_CACHE_DAEMON_PROMOTE_ON_DISK_HIT:-true}" \
    "GO_CACHE_DAEMON_WATCH_WORKTREES=${GO_CACHE_DAEMON_WATCH_WORKTREES:-10s}" \
    "GO_CACHE_DAEMON_IDLE_SHRINK=${GO_CACHE_DAEMON_IDLE_SHRINK:-30m}" \
    "GO_CACHE_DAEMON_STATS_INTERVAL=${GO_CACHE_DAEMON_STATS_INTERVAL:-60s}" \
    "GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN=${GO_CACHE_DAEMON_FLUSH_ON_SHUTDOWN:-true}" \
    "GO_CACHE_DAEMON_LOG_DIR=$daemon_log_dir" \
    "GO_CACHE_DAEMON_FALLBACK_DIR=$daemon_fallback" \
    "GO_CACHE_DAEMON_RPC_TIMEOUT=$daemon_rpc_timeout" \
    "GOCACHEPROG=$client_command"
  do
    value="${entry#*=}"
    printf '%s' $'\n      '"${entry%%=*}"': '"'${value//$quote/$quote$quote}'"
  done
  # TINI_KILL_PROCESS_GROUP is set because compose's init forwards docker stop's
  # SIGTERM only to the exec'd CMD; without it the background supervisor would
  # be SIGKILLed before it can forward the signal and flush the cache.
  printf '%s' $'\n      TINI_KILL_PROCESS_GROUP: \'1\''
}

# Compose override for the toolchain caches and the browser driver variables.
# Resolved toolchains create and mount their host caches; an uncreatable
# directory is skipped with a warning. With the browser toolchain on, the
# driver variables that point Node at the system Chromium are added to the
# container environment here rather than in the image, so the image carries
# none of them (not even set-but-empty) when the toolchain is off. This also
# runs during status/configuration, where creating empty cache dirs is
# harmless and keeps the rendered mount allowlist consistent with builds.
# Prints YAML on stdout, nothing when there is nothing to add.
# The cargo registry/git, Go package and sccache caches are mounted read-write
# from the host (see docs/security.md, Known limitations).
toolchain_compose_yaml() {
  local volumes="" tmpfs="" env="" cargo_home dir sccache_dir sccache_size sccache_ok mirror_cargo slackcli_dir
  local stop_grace="" daemon_hard_max daemon_tmpfs_size
  # The browser driver variables come from here rather than the image so the
  # image never carries them set-but-empty with the toolchain off: an empty
  # PUPPETEER_EXECUTABLE_PATH would still override a project's .puppeteerrc.
  if [[ "${E2E_BROWSER_TOOLCHAIN:-no}" == yes ]]; then
    env=$'\n    environment:'
    env+=$'\n      PUPPETEER_SKIP_DOWNLOAD: \'true\''
    env+=$'\n      PUPPETEER_EXECUTABLE_PATH: /usr/bin/chromium-browser'
    env+=$'\n      PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD: \'1\''
  fi
  # JAVA_HOME too: set only when the Java toolchain is on. Unconditional, it
  # would name the absent /usr/lib/jvm/harness-docker-java with the toolchain
  # off, and the Gradle wrapper fails on a JAVA_HOME that is set but invalid
  # instead of falling back to the java on PATH (a JDK from EXTRA_PACKAGES).
  if [[ -n "${JAVA_VERSION:-}" ]]; then
    [[ -n "$env" ]] || env=$'\n    environment:'
    env+=$'\n      JAVA_HOME: /usr/lib/jvm/harness-docker-java'
  fi
  if [[ -n "${GO_VERSION:-}" && -n "${GOPATH:-}" ]]; then
    if mkdir -p "$GOPATH/pkg" 2>/dev/null; then
      volumes+=$'\n      - '"$GOPATH/pkg:$HOST_HOME/go/pkg"
    else
      echo "Warning: could not create toolchain cache directory $GOPATH/pkg; skipping mount." >&2
    fi
  fi
  if [[ -n "${RUST_VERSION:-}" ]]; then
    cargo_home="${CARGO_HOME:-$HOME/.cargo}"
    local mounted=false
    for dir in registry git; do
      if mkdir -p "$cargo_home/$dir" 2>/dev/null; then
        volumes+=$'\n      - '"$cargo_home/$dir:$cargo_home/$dir"
        mounted=true
      else
        echo "Warning: could not create toolchain cache directory $cargo_home/$dir; skipping mount." >&2
      fi
    done
    # Shared sccache compile cache: create and mount the host directory like
    # the cargo caches. Only a directory that could be created gets a mount
    # and the sccache environment: without the mount the container-side cache
    # would be unsynchronized and an unusable path would break the entrypoint,
    # so Rust then builds normally without the wrapper. SCCACHE=no skips all
    # of it; anything else but yes warns and is treated as yes.
    sccache_dir="${SCCACHE_DIR:-$HOST_HOME/.cache/sccache}"
    sccache_size="${SCCACHE_CACHE_SIZE:-20G}"
    sccache_ok=false
    case "${SCCACHE:-yes}" in
      yes) ;;
      no) ;;
      *)
        echo "Warning: SCCACHE must be yes or no (got '${SCCACHE}'); treating it as yes." >&2 ;;
    esac
    if [[ "${SCCACHE:-yes}" != no ]]; then
      if mkdir -p "$sccache_dir" 2>/dev/null; then
        volumes+=$'\n      - '"$sccache_dir:$sccache_dir"
        sccache_ok=true
      else
        echo "Warning: could not create toolchain cache directory $sccache_dir; skipping mount and sccache." >&2
      fi
    fi
    # Writable rustup home: mounted from the host so a project whose
    # rust-toolchain.toml pins another toolchain can install it. The
    # entrypoint seeds it from the image's read-only home, making the image's
    # toolchain the default under its image- name (a name no real toolchain
    # can have, so the image's link cannot shadow a project's pin) and
    # keeping a user default that still resolves. The home is per generation,
    # keyed on the image's
    # toolchain name (the resolved version plus the target triple, whose
    # characters are all safe in a path), so a rebuild that changes the Rust
    # version seeds a new generation directory and never re-points the
    # default or removes toolchain links that sessions still running on the
    # running on the previous generation use; the toolchain store itself is
    # shared. The target triple follows the platform the image is built for,
    # which defaults to the host machine and is mapped the same way the
    # image's rust-install.sh maps `uname -m` inside the container; the seed
    # verifies that the directory it is given names the image's toolchain, so
    # a name derived for the wrong platform fails closed instead of letting
    # two generations share one default. Like the sccache directory, a mount
    # root that cannot be created is skipped with a warning, and Rust then
    # behaves as before, with the image's read-only RUSTUP_HOME.
    rustup_dir="${RUSTUP_SANDBOX_DIR:-$HOST_HOME/.rustup-harness-docker}"
    rustup_ok=false
    case "$(uname -m 2>/dev/null || true)" in
      x86_64|amd64) rust_target=x86_64-unknown-linux-gnu ;;
      aarch64|arm64) rust_target=aarch64-unknown-linux-gnu ;;
      *)
        echo "Warning: cannot map the machine $(uname -m 2>/dev/null || true) to a Rust target; skipping the per-generation rustup home." >&2
        rust_target="" ;;
    esac
    if [[ -n "$rust_target" ]]; then
      if mkdir -p "$rustup_dir" 2>/dev/null; then
        volumes+=$'\n      - '"$rustup_dir:$rustup_dir"
        rustup_gen="$rustup_dir/gen-${RUST_VERSION}-${rust_target}"
        rustup_ok=true
      else
        echo "Warning: could not create toolchain cache directory $rustup_dir; skipping mount." >&2
      fi
    fi
    quote="'"
    mirror_cargo=false
    if [[ "$mounted" == true || "$cargo_home" == "$HOST_HOME"/* ]]; then
      mirror_cargo=true
    fi
    if [[ "$sccache_ok" == true || "$mirror_cargo" == true || "$rustup_ok" == true ]]; then
      [[ -n "$env" ]] || env=$'\n    environment:'
      # The sccache settings apply whenever Rust is on, whether or not the
      # cargo caches could be mirrored: the wrapper is what makes builds share
      # results.
      if [[ "$sccache_ok" == true ]]; then
        env+=$'\n      RUSTC_WRAPPER: sccache'
        env+=$'\n      SCCACHE_DIR: '"'${sccache_dir//$quote/$quote$quote}'"
        env+=$'\n      CARGO_INCREMENTAL: \'0\''
        env+=$'\n      SCCACHE_CACHE_SIZE: '"'${sccache_size//$quote/$quote$quote}'"
      fi
      if [[ "$rustup_ok" == true ]]; then
        env+=$'\n      RUSTUP_HOME: '"'${rustup_gen//$quote/$quote$quote}'"
      fi
      # Point cargo at the mirrored directory when it is mounted or lives in
      # the home directory, where the container user can create it.
      if [[ "$mirror_cargo" == true ]]; then
        # PATH is spelled out because a Compose environment cannot extend the
        # image's PATH; it matches the image's order, the guard directory and mise
        # shims included, with
        # this directory added after /usr/local/cargo/bin, so cargo install
        # --root binaries resolve.
        env+=$'\n      CARGO_HOME: '"'${cargo_home//$quote/$quote$quote}'"
        env+=$'\n      PATH: '"'$HOST_HOME/.local/bin:/usr/local/custom-bin:/usr/local/lib/harness-docker/guard-bin:$HOST_HOME/.local/share/mise/shims:/usr/local/go/bin:/usr/local/cargo/bin:${cargo_home//$quote/$quote$quote}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin'"
      fi
    fi
  fi
  # The Slack CLI state directory is mounted read-write from the host at the
  # same path when the tool is on (see docs/security.md: it holds live Slack
  # credentials). Like the toolchain caches, a directory that cannot be created
  # is skipped with a warning; an existing directory keeps its permissions.
  if [[ -n "${SLACKCLI_VERSION:-}" ]]; then
    slackcli_dir="$HOST_HOME/.config/slackcli"
    if (umask 077 && mkdir -p "$slackcli_dir") 2>/dev/null; then
      volumes+=$'\n      - '"$slackcli_dir:$slackcli_dir"
    else
      echo "Warning: could not create Slack CLI state directory $slackcli_dir; skipping mount." >&2
    fi
  fi
  # The Go build cache daemon is opt-in: only with GO_CACHE_DAEMON=yes does the
  # override add the daemon environment, its fixed paths and GOCACHEPROG, so a
  # container with the flag off keeps Go's own disk cache in GOCACHE unchanged.
  # The controller does not validate the values' syntax: the binary does at
  # container start. See docs/setup.md and docs/go-cache-daemon-spec.md.
  if [[ "${GO_CACHE_DAEMON:-no}" == yes ]]; then
    daemon_hard_max="${GO_CACHE_DAEMON_RAM_HARD_MAX:-6GB}"
    if ! daemon_tmpfs_size=$(go_cache_daemon_tmpfs_bytes "$daemon_hard_max"); then
      echo "Error: GO_CACHE_DAEMON_RAM_HARD_MAX must be a positive number of bytes, NNMB or NNGB (got '$daemon_hard_max')" >&2
      return 1
    fi
    # The daemon's own tmpfs keeps its RAM tier off the shared /tmp and the
    # writable layer. Nothing below it is executed, so it keeps Docker's
    # noexec; the socket and directories need the host user to write there.
    tmpfs+=$'\n      - /tmp/go-cache-daemon:rw,noexec,nosuid,nodev,size='"$daemon_tmpfs_size"$',mode=1777'
    [[ -n "$env" ]] || env=$'\n    environment:'
    env+="$(toolchain_compose_go_cache_daemon_env)"
    # The daemon may wait up to its 10 s client grace before flushing, so the
    # default docker stop timeout would kill it mid-flush.
    stop_grace=$'\n    stop_grace_period: 30s'
  fi
  [[ -n "$volumes$tmpfs$env$stop_grace" ]] || return 0
  printf 'services:\n  harness:'
  [[ -z "$volumes" ]] || printf '\n    volumes:%s' "$volumes"
  [[ -z "$tmpfs" ]] || printf '\n    tmpfs:%s' "$tmpfs"
  [[ -z "$env" ]] || printf '%s' "$env"
  [[ -z "$stop_grace" ]] || printf '%s' "$stop_grace"
  printf '\n'
}
