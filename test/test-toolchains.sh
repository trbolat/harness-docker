#!/bin/bash
# Go and Rust toolchain switches: mode resolution, EXTRA_* guards, stubs, and
# the compose override. Docker, curl and the host tools are mocked.
set -euo pipefail
exec </dev/null
# The container running the tests may have the Go build cache daemon on.
unset "${!GO_CACHE_DAEMON@}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# Resolved before any HOME override: the compose plugin may live only under the real ~/.docker.
DOCKER_CONFIG_REAL="${DOCKER_CONFIG:-$HOME/.docker}"
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin" "$TMP/hostgo" "$TMP/hostrust" "$TMP/hostjava" "$TMP/hostjava-mac" "$TMP/tools"
# A PATH holding only what the resolver needs, so a real go or rustc on the
# machine running the test cannot leak in as a host tool.
for tool in bash awk sed head tr grep wc printf cat mkdir install ln dirname; do
  src=$(command -v "$tool" 2>/dev/null || true)
  [[ "$src" == /* ]] && ln -s "$src" "$TMP/tools/$tool"
done

assert_eq() { [[ "$1" == "$2" ]] || { printf 'assertion failed: got [%s] want [%s] (%s)\n' "$1" "$2" "${3:-}" >&2; exit 1; }; }

# Network: only the two latest-version endpoints, unless MOCK_OFFLINE=1.
cat > "$TMP/bin/curl" <<'MOCK'
#!/bin/bash
[[ "${MOCK_OFFLINE:-}" != 1 ]] || exit 1
case "$*" in
  *go.dev/VERSION*) printf 'go1.30.2\ntime 2030-01-01T00:00:00Z\n' ;;
  *channel-rust-stable.toml*) printf '[date]\ndate = "2030-01-01"\n\n[pkg.cargo]\nversion = "0.99.0 (abc 2030-01-01)"\n\n[pkg.rust]\nversion = "1.99.4 (def 2030-01-01)"\n' ;;
  *) exit 1 ;;
esac
MOCK
printf '#!/bin/bash\necho "${MOCK_GO_OUT:-go version go1.24.3 darwin/arm64}"\n' > "$TMP/hostgo/go"
printf '#!/bin/bash\necho "${MOCK_RUSTC_OUT:-rustc 1.83.0 (90b35a623 2024-11-26)}"\n' > "$TMP/hostrust/rustc"
# java -version reports on stderr. The macOS probe (/usr/libexec/java_home)
# lives beside it: MOCK_MAC_JAVA=stub|home|empty-home|bad-home switches what it
# answers, so the Darwin branch can be exercised on any OS. The `java` the
# Darwin branch must never run is the /usr/bin stub; the mock java here stands
# in for it and the mac stub case proves it is not called.
printf '#!/bin/bash\necho "${MOCK_JAVA_OUT:-openjdk version \\"21.0.7\\" 2025-04-15}" >&2\n' > "$TMP/hostjava/java"
printf '#!/bin/bash\nif [[ "${MOCK_JAVA_RUN:-}" == 1 ]]; then echo "the bare java stub was run" >&2; fi\ncase "${MOCK_MAC_JAVA:-}" in\n  home)\n    [[ -r "$MOCK_JAVA_HOME/release" ]] || exit 1\n    echo "$MOCK_JAVA_HOME" ;;\n  empty-home) echo "" ;;\n  bad-home) echo "$TMP/no-such-home" ;;\n  *) exit 1 ;;\nesac\n' > "$TMP/hostjava/java-home"
# A macOS JDK home fixture: release carries the major the probe parses, and a
# uname that answers Darwin so the Darwin branch runs on any OS.
mkdir -p "$TMP/mac-jdk/Contents/Home/bin" "$TMP/darwin"
printf '#!/bin/bash\necho "${MOCK_JAVA_OUT:-openjdk version \\"21.0.7\\" 2025-04-15}" >&2\n' > "$TMP/mac-jdk/Contents/Home/bin/java"
chmod +x "$TMP/mac-jdk/Contents/Home/bin/java"
printf 'JAVA_VERSION="25.0.1"\nJAVA_PLATFORM="aarch64"\n' > "$TMP/mac-jdk/Contents/Home/release"
# A legacy macOS JDK 8 home: its release names the version the old way.
mkdir -p "$TMP/mac-jdk8/Contents/Home"
printf 'JAVA_VERSION="1.8.0_402"\nJAVA_PLATFORM="x86_64"\n' > "$TMP/mac-jdk8/Contents/Home/release"
printf '#!/bin/bash\necho Darwin\n' > "$TMP/darwin/uname"
chmod +x "$TMP/bin/curl" "$TMP/hostgo/go" "$TMP/hostrust/rustc" "$TMP/hostjava/java" "$TMP/hostjava/java-home" "$TMP/darwin/uname"
# A deterministic uname: -m answers MOCK_UNAME_M (default x86_64) so the
# rustup generation name does not depend on the machine running the test, and
# a bare uname answers Linux (the Darwin java branch drives its own uname
# ahead of this one in PATH).
printf '#!/bin/bash\ncase "$*" in\n  -m) echo "${MOCK_UNAME_M:-x86_64}" ;;\n  *) echo Linux ;;\nesac\n' > "$TMP/tools/uname"
chmod +x "$TMP/tools/uname"

# A host slackcli for the auto probe, and the HOME fixtures it may find. The
# real-config fixture carries workspaces.json, the file slackcli writes for
# every signed-in workspace and the one an empty `yes`-created directory lacks.
mkdir -p "$TMP/slackbin" "$TMP/home-plain/.config" "$TMP/home-slack/.config/slackcli"
printf '{"team":"fixture"}\n' > "$TMP/home-slack/.config/slackcli/workspaces.json"
printf '#!/bin/bash\necho slackcli-mock\n' > "$TMP/slackbin/slackcli"
chmod +x "$TMP/slackbin/slackcli"
# A host mise for the auto probe; there is no config directory for mise.
mkdir -p "$TMP/misebin"
printf '#!/bin/bash\necho mise-mock\n' > "$TMP/misebin/mise"
chmod +x "$TMP/misebin/mise"

# Resolve in a subshell with a PATH that has the host tools or not. A minimal
# PATH keeps any real go/rustc out of the test.
resolve() { # <host go: y|n> <host rust: y|n> VAR=value... -> "GO|RUST|GOMODE|RUSTMODE"
  local hostpath="$TMP/bin:$TMP/tools"
  [[ "$1" != y ]] || hostpath="$TMP/hostgo:$hostpath"
  [[ "$2" != y ]] || hostpath="$TMP/hostrust:$hostpath"
  shift 2
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$hostpath" TOOLCHAIN_BUILD=true
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }  # fd 3 keeps errors while notes are dropped
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s|%s|%s' "$GO_VERSION" "$RUST_VERSION" "$GO_TOOLCHAIN" "$RUST_TOOLCHAIN"
  ) 3>&2
}

# Java resolution in the same subshell shape: JAVA_VERSION|JAVA_TOOLCHAIN.
resolve_java() { # <host java: y|n> <mac java_home: mock value|none> VAR=value... -> "JAVA_VERSION|JAVA_TOOLCHAIN"
  local hostpath="$TMP/bin:$TMP/tools" mac=${2:-none}
  [[ "$1" != y ]] || hostpath="$TMP/hostjava:$hostpath"
  # Mac mode: uname answers Darwin, and the probe override points at the
  # java-home stub, because /usr/libexec/java_home is not mockable by PATH.
  if [[ "$mac" != none ]]; then hostpath="$TMP/hostjava:$TMP/darwin:$hostpath"; fi
  shift 2
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION TOOLCHAIN_JAVA_HOME_PROBE \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION MOCK_MAC_JAVA MOCK_JAVA_HOME MOCK_JAVA_RUN
    export PATH="$hostpath" TOOLCHAIN_BUILD=true
    [[ "$mac" == none ]] || export TOOLCHAIN_JAVA_HOME_PROBE="$TMP/hostjava/java-home"
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$JAVA_VERSION" "$JAVA_TOOLCHAIN"
  ) 3>&2
}

# Browser resolution in the same subshell shape: MODE|BROWSER_VERSION.
resolve_browser() { # VAR=value... -> "E2E_BROWSER_TOOLCHAIN|BROWSER_VERSION"
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$TMP/bin:$TMP/tools" TOOLCHAIN_BUILD=true
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$E2E_BROWSER_TOOLCHAIN" "$BROWSER_VERSION"
  ) 3>&2
}

# Security audit toolchain resolution in the same subshell shape:
# MODE|SECURITY_VERSION.
resolve_security() { # VAR=value... -> "SECURITY_TOOLCHAIN|SECURITY_VERSION"
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$TMP/bin:$TMP/tools" TOOLCHAIN_BUILD=true
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$SECURITY_TOOLCHAIN" "$SECURITY_VERSION"
  ) 3>&2
}

# Observability toolchain resolution in the same subshell shape:
# MODE|OBSERVABILITY_VERSION.
resolve_observability() { # VAR=value... -> "OBSERVABILITY_TOOLCHAIN|OBSERVABILITY_VERSION"
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$TMP/bin:$TMP/tools" TOOLCHAIN_BUILD=true
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$OBSERVABILITY_TOOLCHAIN" "$OBSERVABILITY_VERSION"
  ) 3>&2
}

# Go build cache daemon switch resolution in the same subshell shape:
# MODE|GO_CACHE_DAEMON_VERSION.
resolve_go_cache_daemon() { # VAR=value... -> "GO_CACHE_DAEMON|GO_CACHE_DAEMON_VERSION"
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$TMP/bin:$TMP/tools" TOOLCHAIN_BUILD=true
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$GO_CACHE_DAEMON" "$GO_CACHE_DAEMON_VERSION"
  ) 3>&2
}

# Slack CLI resolution in the same subshell shape: VERSION|MODE. HOME is set
# explicitly so the config-directory probe cannot read the runner's home.
resolve_slack() { # <host slackcli: y|n|empty-dir> <config dir: y|n|host-home> VAR=value... -> "SLACKCLI_VERSION|SLACKCLI_TOOL"
  local hostpath="$TMP/bin:$TMP/tools" home="$TMP/home-plain"
  [[ "$1" != y ]] || hostpath="$TMP/slackbin:$hostpath"
  if [[ "$2" == empty-dir ]]; then
    home="$TMP/home-empty-slack"
    rm -rf "$home/.config/slackcli"; mkdir -p "$home/.config/slackcli"
  elif [[ "$2" == host-home ]]; then
    : # the caller exports HOST_HOME itself; HOME stays home-plain
  elif [[ "$2" == y ]]; then
    home="$TMP/home-slack"
  fi
  shift 2
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$hostpath" TOOLCHAIN_BUILD=true HOME="$home" HOST_HOME="$home"
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$SLACKCLI_VERSION" "$SLACKCLI_TOOL"
  ) 3>&2
}

# mise resolution in the same subshell shape: VERSION|MODE. A host mise in PATH
# is the only auto probe, and HOME is set explicitly like resolve_slack.
resolve_mise() { # <host mise: y|n> VAR=value... -> "MISE_VERSION|MISE_TOOL"
  local hostpath="$TMP/bin:$TMP/tools" home="$TMP/home-plain"
  [[ "$1" != y ]] || hostpath="$TMP/misebin:$hostpath"
  shift
  (
    unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
      JAVA_TOOLCHAIN JAVA_VERSION \
      E2E_BROWSER_TOOLCHAIN BROWSER_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    export PATH="$hostpath" TOOLCHAIN_BUILD=true HOME="$home" HOST_HOME="$home"
    for kv in "$@"; do export "${kv?}"; done
    die() { echo "Error: $*" >&3; exit 1; }
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    resolve_toolchains 2>/dev/null
    printf '%s|%s' "$MISE_VERSION" "$MISE_TOOL"
  ) 3>&2
}

# auto is the default: the host version, or not installed.
assert_eq "$(resolve y y)" 'go1.24.3|1.83.0|auto|auto' 'auto with host tools'
assert_eq "$(resolve n n)" '||auto|auto' 'auto without host tools'
assert_eq "$(resolve y n)" 'go1.24.3||auto|auto' 'auto, host Go only'
# yes: host version, else latest stable.
assert_eq "$(resolve y y GO_TOOLCHAIN=yes RUST_TOOLCHAIN=yes)" 'go1.24.3|1.83.0|yes|yes' 'yes with host tools'
assert_eq "$(resolve n n GO_TOOLCHAIN=yes RUST_TOOLCHAIN=yes)" 'go1.30.2|1.99.4|yes|yes' 'yes without host tools'
# no: never installed, even with host tools.
assert_eq "$(resolve y y GO_TOOLCHAIN=no RUST_TOOLCHAIN=no)" '||no|no' 'no with host tools'
# An explicit pin wins when the toolchain is on, and is ignored for no.
assert_eq "$(resolve y y GO_VERSION=go1.22.1 RUST_VERSION=1.70.0)" 'go1.22.1|1.70.0|auto|auto' 'pin with host tools'
assert_eq "$(resolve n n GO_TOOLCHAIN=yes RUST_TOOLCHAIN=yes GO_VERSION=go1.22.1 RUST_VERSION=1.70.0)" 'go1.22.1|1.70.0|yes|yes' 'pin with yes'
assert_eq "$(resolve y y GO_TOOLCHAIN=no RUST_TOOLCHAIN=no GO_VERSION=go1.22.1 RUST_VERSION=1.70.0)" '||no|no' 'pin with no'
# The real manifest is large: the answer must survive a producer that is still
# writing after the version line, under pipefail.
cat > "$TMP/bin/curl" <<'MOCK'
#!/bin/bash
case "$*" in
  *channel-rust-stable.toml*)
    printf '[pkg.rust]\nversion = "1.99.4 (def 2030-01-01)"\n'
    for ((i = 0; i < 3000; i++)); do printf '[pkg.other]\nversion = "0.0.1 (xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx)"\n'; done ;;
  *) exit 1 ;;
esac
MOCK
assert_eq "$(resolve n n RUST_TOOLCHAIN=yes)" '|1.99.4|auto|yes' 'large manifest'
cat > "$TMP/bin/curl" <<'MOCK'
#!/bin/bash
[[ "${MOCK_OFFLINE:-}" != 1 ]] || exit 1
case "$*" in
  *go.dev/VERSION*) printf 'go1.30.2\n' ;;
  *channel-rust-stable.toml*) printf '[pkg.rust]\nversion = "1.99.4 (def 2030-01-01)"\n' ;;
  *) exit 1 ;;
esac
MOCK

# Pre-release host rustc falls back to the latest stable, under yes and auto; a pin still wins.
for mode in auto yes; do
  assert_eq "$(resolve n y "RUST_TOOLCHAIN=$mode" 'MOCK_RUSTC_OUT=rustc 1.87.0-nightly (abc 2025-03-01)')" "|1.99.4|auto|$mode" "nightly host, $mode"
  assert_eq "$(resolve n y "RUST_TOOLCHAIN=$mode" 'MOCK_RUSTC_OUT=rustc 1.86.0-beta.5 (abc 2025-03-01)')" "|1.99.4|auto|$mode" "beta host, $mode"
done
assert_eq "$(resolve n y 'MOCK_RUSTC_OUT=rustc 1.87.0-nightly (abc 2025-03-01)' RUST_VERSION=1.80.0)" '|1.80.0|auto|auto' 'pin beats nightly host'
assert_eq "$(resolve n y RUST_TOOLCHAIN=no 'MOCK_RUSTC_OUT=rustc 1.87.0-nightly (abc 2025-03-01)')" '||auto|no' 'no with nightly host'
if out=$(resolve n y 'MOCK_RUSTC_OUT=rustc 1.87.0-nightly (abc 2025-03-01)' MOCK_OFFLINE=1 2>&1); then echo 'nightly offline unexpectedly succeeded' >&2; exit 1; fi
grep -Fq 'could not look up the latest Rust release' <<< "$out"
# Go release candidates and betas pass through as the host prints them.
assert_eq "$(resolve y n 'MOCK_GO_OUT=go version go1.25rc1 linux/amd64')" 'go1.25rc1||auto|auto' 'go rc host'
assert_eq "$(resolve y n 'MOCK_GO_OUT=go version go1.25beta1 linux/amd64')" 'go1.25beta1||auto|auto' 'go beta host'
assert_eq "$(resolve y n 'MOCK_GO_OUT=go version devel go1.26-abc linux/amd64')" '||auto|auto' 'go devel host is not used'

# Outside a build nothing uses the network and nothing is fatal; an unresolved
# version is reported as such.
assert_eq "$(resolve n n TOOLCHAIN_BUILD=false RUST_TOOLCHAIN=yes MOCK_OFFLINE=1)" '||auto|yes' 'non-build yes, no host'
assert_eq "$(resolve n n TOOLCHAIN_BUILD=false GO_TOOLCHAIN=maybe EXTRA_GO_PACKAGES=a)" '||maybe|auto' 'non-build bad mode is not fatal'
assert_eq "$(resolve y y TOOLCHAIN_BUILD=false)" 'go1.24.3|1.83.0|auto|auto' 'non-build host versions'
out=$( (export TOOLCHAIN_BUILD=false RUST_TOOLCHAIN=yes HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Rust    mode=yes  version=unresolved' <<< "$out"
grep -Fq 'Go      mode=auto version=not installed' <<< "$out"
grep -Fq 'Browser mode=no   version=not installed' <<< "$out"
grep -Fq 'Slack   mode=auto version=not installed' <<< "$out"
grep -Fq 'Mise    mode=auto version=not installed' <<< "$out"
grep -Fq 'Audit   mode=no   version=not installed' <<< "$out"
grep -Fq 'Metrics mode=no   version=not installed' <<< "$out"
grep -Fq 'GoCache mode=no   version=not installed' <<< "$out"
if grep -Fq 'config=' <<< "$out"; then echo 'a Slack tool that is off named a config mount' >&2; exit 1; fi
grep -Fq 'Toolchains (configured):' <<< "$out"

# A failed latest lookup: Go keeps its fallback, Rust has none.
assert_eq "$(resolve n n GO_TOOLCHAIN=yes MOCK_OFFLINE=1)" 'go1.26.0||yes|auto' 'go fallback offline'
assert_eq "$(resolve y y GO_TOOLCHAIN=yes RUST_TOOLCHAIN=yes MOCK_OFFLINE=1)" 'go1.24.3|1.83.0|yes|yes' 'host version needs no lookup'
if out=$(resolve n n RUST_TOOLCHAIN=yes MOCK_OFFLINE=1 2>&1); then echo 'rust yes offline unexpectedly succeeded' >&2; exit 1; fi
grep -Fq 'could not look up the latest Rust release' <<< "$out"
# A bad latest answer is rejected rather than passed to the build.
printf '#!/bin/bash\necho "<html>nope</html>"\n' > "$TMP/bin/curl"
assert_eq "$(resolve n n GO_TOOLCHAIN=yes)" 'go1.26.0||yes|auto' 'garbage answer falls back for go'
cat > "$TMP/bin/curl" <<'MOCK'
#!/bin/bash
[[ "${MOCK_OFFLINE:-}" != 1 ]] || exit 1
case "$*" in
  *go.dev/VERSION*) printf 'go1.30.2\n' ;;
  *channel-rust-stable.toml*) printf '[pkg.rust]\nversion = "1.99.4 (def 2030-01-01)"\n' ;;
  *) exit 1 ;;
esac
MOCK

# Invalid mode and EXTRA_* with the toolchain off fail clearly.
for bad in GO_TOOLCHAIN=maybe RUST_TOOLCHAIN=Yes RUST_TOOLCHAIN=true; do
  if out=$(resolve n n "$bad" 2>&1); then echo "$bad unexpectedly succeeded" >&2; exit 1; fi
  grep -Fq "${bad%%=*} must be yes, auto, or no" <<< "$out"
done
if out=$(resolve n n EXTRA_GO_PACKAGES=example.invalid/x@v1 2>&1); then echo 'extra go unexpectedly succeeded' >&2; exit 1; fi
grep -Fq 'EXTRA_GO_PACKAGES is set but the Go toolchain is not installed' <<< "$out"
if out=$(resolve y y RUST_TOOLCHAIN=no EXTRA_CARGO_PACKAGES=ripgrep 2>&1); then echo 'extra cargo unexpectedly succeeded' >&2; exit 1; fi
grep -Fq 'EXTRA_CARGO_PACKAGES is set but the Rust toolchain is not installed' <<< "$out"
assert_eq "$(resolve n n GO_TOOLCHAIN=yes EXTRA_GO_PACKAGES=a RUST_TOOLCHAIN=yes EXTRA_CARGO_PACKAGES=b)" 'go1.30.2|1.99.4|yes|yes' 'extras allowed when on'

# The browser toolchain: no auto, no host lookup and no pin. The driver
# environment for Puppeteer and Playwright comes from the compose override,
# checked below, never from the image.
assert_eq "$(resolve_browser)" 'no|' 'browser default is no'
assert_eq "$(resolve_browser E2E_BROWSER_TOOLCHAIN=no)" 'no|' 'browser no installs nothing'
assert_eq "$(resolve_browser E2E_BROWSER_TOOLCHAIN=yes)" 'yes|chromium' 'browser yes resolves chromium'
assert_eq "$(resolve_browser E2E_BROWSER_TOOLCHAIN=yes GO_TOOLCHAIN=no RUST_TOOLCHAIN=no MOCK_OFFLINE=1)" 'yes|chromium' 'browser yes needs no network'
if out=$(resolve_browser E2E_BROWSER_TOOLCHAIN=maybe 2>&1); then echo 'browser maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "E2E_BROWSER_TOOLCHAIN must be yes or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_browser E2E_BROWSER_TOOLCHAIN=maybe TOOLCHAIN_BUILD=false)" 'maybe|' 'non-build bad browser mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false E2E_BROWSER_TOOLCHAIN=yes HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Browser mode=yes  version=chromium' <<< "$out"

# The security audit toolchain: no auto, no host lookup and no pin; off
# installs nothing and the image carries no stub.
assert_eq "$(resolve_security)" 'no|' 'security default is no'
assert_eq "$(resolve_security SECURITY_TOOLCHAIN=no)" 'no|' 'security no installs nothing'
assert_eq "$(resolve_security SECURITY_TOOLCHAIN=yes)" 'yes|scanners' 'security yes resolves scanners'
assert_eq "$(resolve_security SECURITY_TOOLCHAIN=yes GO_TOOLCHAIN=no RUST_TOOLCHAIN=no MOCK_OFFLINE=1)" 'yes|scanners' 'security yes needs no network'
if out=$(resolve_security SECURITY_TOOLCHAIN=maybe 2>&1); then echo 'security maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "SECURITY_TOOLCHAIN must be yes or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_security SECURITY_TOOLCHAIN=maybe TOOLCHAIN_BUILD=false)" 'maybe|' 'non-build bad security mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false SECURITY_TOOLCHAIN=yes HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SLACKCLI_TOOL SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Audit   mode=yes  version=scanners' <<< "$out"

# The observability toolchain: no auto, no host lookup and no pin; off installs
# nothing and the image carries no stub.
assert_eq "$(resolve_observability)" 'no|' 'observability default is no'
assert_eq "$(resolve_observability OBSERVABILITY_TOOLCHAIN=no)" 'no|' 'observability no installs nothing'
assert_eq "$(resolve_observability OBSERVABILITY_TOOLCHAIN=yes)" 'yes|metrics' 'observability yes resolves metrics'
assert_eq "$(resolve_observability OBSERVABILITY_TOOLCHAIN=yes GO_TOOLCHAIN=no RUST_TOOLCHAIN=no MOCK_OFFLINE=1)" 'yes|metrics' 'observability yes needs no network'
if out=$(resolve_observability OBSERVABILITY_TOOLCHAIN=maybe 2>&1); then echo 'observability maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "OBSERVABILITY_TOOLCHAIN must be yes or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_observability OBSERVABILITY_TOOLCHAIN=maybe TOOLCHAIN_BUILD=false)" 'maybe|' 'non-build bad observability mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false OBSERVABILITY_TOOLCHAIN=yes HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION SLACKCLI_TOOL SECURITY_VERSION OBSERVABILITY_VERSION SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Metrics mode=yes  version=metrics' <<< "$out"

# The Go build cache daemon switch: no auto, no host lookup and no pin. It has
# no version of its own, so yes reports "daemon" in the summary like the
# observability toolchain reports "metrics"; yes needs both Go and Rust on.
assert_eq "$(resolve_go_cache_daemon)" 'no|' 'go cache daemon default is no'
assert_eq "$(resolve_go_cache_daemon GO_CACHE_DAEMON=no)" 'no|' 'go cache daemon no installs nothing'
assert_eq "$(resolve_go_cache_daemon GO_CACHE_DAEMON=yes GO_TOOLCHAIN=yes RUST_TOOLCHAIN=yes)" 'yes|daemon' 'go cache daemon yes resolves daemon'
assert_eq "$(resolve_go_cache_daemon GO_CACHE_DAEMON=yes GO_VERSION=go1.26.0 RUST_VERSION=1.85.0)" 'yes|daemon' 'go cache daemon yes with pinned toolchains needs no network'
if out=$(resolve_go_cache_daemon GO_CACHE_DAEMON=yes GO_TOOLCHAIN=no RUST_TOOLCHAIN=yes 2>&1); then echo 'go cache daemon yes with Go off unexpectedly succeeded' >&2; exit 1; fi
grep -Fq 'GO_CACHE_DAEMON=yes needs the Rust and Go toolchains on' <<< "$out"
if out=$(resolve_go_cache_daemon GO_CACHE_DAEMON=yes GO_TOOLCHAIN=yes RUST_TOOLCHAIN=no 2>&1); then echo 'go cache daemon yes with Rust off unexpectedly succeeded' >&2; exit 1; fi
grep -Fq 'GO_CACHE_DAEMON=yes needs the Rust and Go toolchains on' <<< "$out"
if out=$(resolve_go_cache_daemon GO_CACHE_DAEMON=maybe 2>&1); then echo 'go cache daemon maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "GO_CACHE_DAEMON must be yes or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_go_cache_daemon GO_CACHE_DAEMON=maybe TOOLCHAIN_BUILD=false)" 'maybe|' 'non-build bad go cache daemon mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false GO_CACHE_DAEMON=maybe HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN SECURITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'GoCache mode=maybe version=invalid mode' <<< "$out"
out=$( (export TOOLCHAIN_BUILD=false GO_CACHE_DAEMON=yes HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'GoCache mode=yes  version=daemon' <<< "$out"
out=$( (export TOOLCHAIN_BUILD=false HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'GoCache mode=no   version=not installed' <<< "$out"

# The Slack CLI tool: auto probes the host binary and the config directory;
# there is no version lookup, so the resolved version is only the pin or empty.
assert_eq "$(resolve_slack n n)" '|auto' 'slack auto without host signs is off'
assert_eq "$(resolve_slack y n)" '0.21.1|auto' 'slack auto with host binary'
assert_eq "$(resolve_slack n y)" '0.21.1|auto' 'slack auto with config directory'
assert_eq "$(resolve_slack y y)" '0.21.1|auto' 'slack auto with both'
assert_eq "$(resolve_slack n n SLACKCLI_TOOL=yes)" '0.21.1|yes' 'slack yes without host signs'
assert_eq "$(resolve_slack y y SLACKCLI_TOOL=no)" '|no' 'slack no ignores host signs'
if out=$(resolve_slack n n SLACKCLI_TOOL=maybe 2>&1); then echo 'slack maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "SLACKCLI_TOOL must be yes, auto, or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_slack n n SLACKCLI_TOOL=maybe TOOLCHAIN_BUILD=false)" '|maybe' 'non-build bad slack mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false HOME="$TMP/home-slack" HOST_HOME="$TMP/home-slack" PATH="$TMP/slackbin:$TMP/bin:$TMP/tools" SLACKCLI_TOOL=yes; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Slack   mode=yes  version=0.21.1' <<< "$out"
grep -Fq "config=$TMP/home-slack/.config/slackcli (rw)" <<< "$out"
# yes on a host without a config: the probe finds only a slackcli in PATH, so
# the resolved version is the pin, and the summary names the directory the
# build will mount read-write (this run itself creates the empty directory).
rm -rf "$TMP/home-yes/.config"
mkdir -p "$TMP/home-yes"
out=$( (export TOOLCHAIN_BUILD=false HOME="$TMP/home-yes" HOST_HOME="$TMP/home-yes" PATH="$TMP/slackbin:$TMP/bin:$TMP/tools" SLACKCLI_TOOL=yes; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Slack   mode=yes  version=0.21.1' <<< "$out"
# The probe itself never creates the directory; the mount code does, and with
# the tool on it names the empty directory it just made.
grep -Fq "config=$TMP/home-yes/.config/slackcli (rw)" <<< "$out"
[[ -d "$TMP/home-yes/.config/slackcli" ]]
# A `yes` run leaves an empty config directory behind; auto must then count as
# off, because an empty directory means no Slack workspace was ever set up.
assert_eq "$(resolve_slack n empty-dir)" '|auto' 'slack auto with empty config directory is off'
# The probe follows HOST_HOME like the mount does, so a redirected host home
# resolves the same directory the build mounts even when $HOME differs.
assert_eq "$(resolve_slack n host-home HOST_HOME="$TMP/home-slack")" '0.21.1|auto' 'slack auto probes HOST_HOME config'
# The mise tool: auto probes the host binary only; there is no version lookup
# and no config directory, so the resolved version is only the pin or empty.
assert_eq "$(resolve_mise n)" '|auto' 'mise auto without host mise is off'
assert_eq "$(resolve_mise y)" '2026.12.10|auto' 'mise auto with host mise'
assert_eq "$(resolve_mise n MISE_TOOL=yes)" '2026.12.10|yes' 'mise yes without host mise'
assert_eq "$(resolve_mise y MISE_TOOL=no)" '|no' 'mise no ignores host mise'
if out=$(resolve_mise n MISE_TOOL=maybe 2>&1); then echo 'mise maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "MISE_TOOL must be yes, auto, or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_mise n MISE_TOOL=maybe TOOLCHAIN_BUILD=false)" '|maybe' 'non-build bad mise mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/misebin:$TMP/bin:$TMP/tools" MISE_TOOL=yes; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Mise    mode=yes  version=2026.12.10' <<< "$out"
if grep -Fq 'config=' <<< "$out"; then echo 'mise must not name a config mount' >&2; exit 1; fi
# The Java toolchain: auto mirrors the host major, yes falls back to the
# current LTS when the host has none, and a pin must be a plain major number.
assert_eq "$(resolve_java y none)" '21|auto' 'java auto with host java'
assert_eq "$(resolve_java n none)" '|auto' 'java auto without host java is off'
assert_eq "$(resolve_java n none JAVA_TOOLCHAIN=yes)" '25|yes' 'java yes without host falls back to the LTS'
assert_eq "$(resolve_java y none JAVA_TOOLCHAIN=yes)" '21|yes' 'java yes with host java'
assert_eq "$(resolve_java y none JAVA_TOOLCHAIN=no)" '|no' 'java no ignores host java'
assert_eq "$(resolve_java y none JAVA_VERSION=17)" '17|auto' 'java pin turns auto on'
assert_eq "$(resolve_java n none JAVA_TOOLCHAIN=yes JAVA_VERSION=11)" '11|yes' 'java pin with yes'
assert_eq "$(resolve_java y none JAVA_TOOLCHAIN=no JAVA_VERSION=17)" '|no' 'java pin with no is ignored'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=openjdk version "1.8.0_402" on Linux')" '8|auto' 'java legacy 1.8 host maps to major 8'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=openjdk version "25.0.1" 2025-10-21')" '25|auto' 'java two-component host major'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=something unparseable')" '|auto' 'java unparseable host output is off'
# A JAVA_TOOL_OPTIONS set on the host makes java print a banner first; the
# version line is still found, and a banner with no version stays off.
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=Picked up JAVA_TOOL_OPTIONS: -Djava.awt.headless=true
openjdk version "17.0.2" 2025-01-21')" '17|auto' 'java host banner before the version line is skipped'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=Picked up JAVA_TOOL_OPTIONS: -Xmx1g')" '|auto' 'java host output with only a banner is off'
# macOS: /usr/bin/java is a stub until a JDK exists. A java in PATH with a
# java_home that fails (no JDK) means auto stays off, and the bare java stub
# must not have been run. A real JDK home is read from its release file.
assert_eq "$(resolve_java y stub MOCK_MAC_JAVA=stub)" '|auto' 'mac java stub without JDK is auto off'
assert_eq "$(resolve_java y stub MOCK_MAC_JAVA=stub MOCK_JAVA_RUN=1)" '|auto' 'mac java stub, bare java not consulted'
assert_eq "$(resolve_java n stub MOCK_MAC_JAVA=stub MOCK_JAVA_RUN=1 JAVA_TOOLCHAIN=yes)" '25|yes' 'mac yes falls back without a JDK'
assert_eq "$(resolve_java y home MOCK_MAC_JAVA=home "MOCK_JAVA_HOME=$TMP/mac-jdk/Contents/Home")" '25|auto' 'mac real JDK home resolves the release major, stub java ignored'
assert_eq "$(resolve_java y empty-home)" '|auto' 'mac empty java_home answer is off'
assert_eq "$(resolve_java y bad-home)" '|auto' 'mac missing JDK home is off'
assert_eq "$(resolve_java n home MOCK_MAC_JAVA=home "MOCK_JAVA_HOME=$TMP/mac-jdk/Contents/Home" JAVA_TOOLCHAIN=yes)" '25|yes' 'mac yes with a JDK installs its major'
assert_eq "$(resolve_java y home MOCK_MAC_JAVA=home "MOCK_JAVA_HOME=$TMP/mac-jdk8/Contents/Home")" '8|auto' 'mac legacy 1.8 release maps to major 8'
if out=$(resolve_java y none JAVA_VERSION=abc 2>&1); then echo 'java bad pin unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "JAVA_VERSION must be a Java major version such as 25 (got 'abc')" <<< "$out"
assert_eq "$(resolve_java y none JAVA_VERSION=abc TOOLCHAIN_BUILD=false)" 'abc|auto' 'non-build bad java pin is kept for the build pass'
assert_eq "$(resolve_java y none JAVA_VERSION=abc TOOLCHAIN_BUILD=false JAVA_TOOLCHAIN=yes)" 'abc|yes' 'non-build bad java pin is kept under yes'
# The two passes `start` runs: the non-build pass keeps a bad pin, and the
# build pass that re-resolves the same configuration dies on it.
if resolve_java y none JAVA_VERSION=abc TOOLCHAIN_BUILD=false >/dev/null 2>&1 \
   && resolve_java y none JAVA_VERSION=abc TOOLCHAIN_BUILD=true >/dev/null 2>&1; then
  echo 'java bad pin survived the build pass' >&2; exit 1
fi
# Under auto only, a host major Wolfi does not package falls back to the LTS;
# a pin is never redirected and yes keeps the host major.
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=openjdk version "9.0.7"')" '25|auto' 'java auto falls back for an unpackaged host major'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=openjdk version "14.0.2"')" '25|auto' 'java auto falls back for the other unpackaged host major'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=openjdk version "9.0.7"' JAVA_VERSION=9)" '9|auto' 'java auto keeps an explicit unpackaged pin'
assert_eq "$(resolve_java y none 'MOCK_JAVA_OUT=openjdk version "9.0.7"' JAVA_TOOLCHAIN=yes)" '9|yes' 'java yes keeps an unpackaged host major'
# The build-pass warning for an unpackaged host major; the resolve_java helper
# drops stderr, so this subshell keeps it.
out=$( (unset GO_TOOLCHAIN RUST_TOOLCHAIN GO_VERSION RUST_VERSION EXTRA_GO_PACKAGES EXTRA_CARGO_PACKAGES \
        JAVA_TOOLCHAIN JAVA_VERSION TOOLCHAIN_JAVA_HOME_PROBE E2E_BROWSER_TOOLCHAIN BROWSER_VERSION \
        SECURITY_TOOLCHAIN SECURITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION \
        MOCK_MAC_JAVA MOCK_JAVA_HOME MOCK_JAVA_RUN;
      export PATH="$TMP/hostjava:$TMP/bin:$TMP/tools" TOOLCHAIN_BUILD=true \
        MOCK_JAVA_OUT='openjdk version "9.0.7"' JAVA_TOOLCHAIN=auto \
        HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain";
      die() { echo "Error: $*" >&3; exit 1; }
      # shellcheck source=bin/lib/toolchains.sh
      source "$ROOT/bin/lib/toolchains.sh"
      resolve_toolchains >/dev/null
      printf 'resolved=%s' "$JAVA_VERSION") 2>&1 )
grep -Fq 'Warning: Java 9 is not packaged by Wolfi; using 25.' <<< "$out"
if out=$(resolve_java n none JAVA_TOOLCHAIN=maybe 2>&1); then echo 'java maybe unexpectedly succeeded' >&2; exit 1; fi
grep -Fq "JAVA_TOOLCHAIN must be yes, auto, or no (got 'maybe')" <<< "$out"
assert_eq "$(resolve_java n none JAVA_TOOLCHAIN=maybe TOOLCHAIN_BUILD=false)" '|maybe' 'non-build bad java mode is not fatal'
out=$( (export TOOLCHAIN_BUILD=false JAVA_TOOLCHAIN=yes HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION JAVA_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Java    mode=yes  version=25' <<< "$out"
out=$( (export TOOLCHAIN_BUILD=false HOME="$TMP/home-plain" HOST_HOME="$TMP/home-plain" PATH="$TMP/bin:$TMP/tools"; die() { exit 1; }; source "$ROOT/bin/lib/toolchains.sh"; unset GO_TOOLCHAIN GO_VERSION RUST_VERSION JAVA_VERSION E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION; resolve_toolchains; print_toolchain_summary) )
grep -Fq 'Java    mode=auto version=not installed' <<< "$out"
# Stubs: one line on stderr, exit 1, named for the right setting.
mkdir -p "$TMP/stubs"
for cmd in go gofmt gopls golangci-lint cargo rustc rustup rustfmt cargo-clippy clippy-driver rust-analyzer java javac jar chromium chromium-browser; do
  ln -s "$ROOT/scripts/toolchain-stub.sh" "$TMP/stubs/$cmd"
  rc=0; err=$("$TMP/stubs/$cmd" --version 2>&1 >/dev/null) || rc=$?
  assert_eq "$rc" 1 "$cmd exit"
  assert_eq "$(printf '%s\n' "$err" | wc -l | tr -d ' ')" 1 "$cmd lines"
  case "$cmd" in go*) tc=go; var=GO_TOOLCHAIN ;; cargo*|rust*) tc=rust; var=RUST_TOOLCHAIN ;; java|javac|jar) tc=java; var=JAVA_TOOLCHAIN ;; chromium*) tc=browser; var=E2E_BROWSER_TOOLCHAIN ;; *) tc=rust; var=RUST_TOOLCHAIN ;; esac
  assert_eq "$err" "$tc toolchain is not installed in harness-docker; set $var=yes in config/.env and run harness-docker-ctrl rebuild" "$cmd message"
done

# Stub installation skips a command the image already provides.
mkdir -p "$TMP/existing" "$TMP/out"
printf '#!/bin/sh\necho real cargo\n' > "$TMP/existing/cargo"; chmod +x "$TMP/existing/cargo"
PATH="$TMP/existing:$TMP/tools" "$ROOT/scripts/install-toolchain-stubs.sh" "$TMP/out" cargo rustc >"$TMP/stubs.out"
[[ ! -e "$TMP/out/usr/local/bin/cargo" ]]
[[ -L "$TMP/out/usr/local/bin/rustc" ]]
grep -Fq 'no stub for cargo' "$TMP/stubs.out"
rc=0; err=$("$TMP/out/usr/local/bin/rustc" 2>&1) || rc=$?
assert_eq "$rc" 1 'installed stub exit'
grep -Fq 'rust toolchain is not installed' <<< "$err"

# Compose override: resolved toolchains create and mount their host caches.
home="$TMP/home"; mkdir -p "$home"/{.claude,.codex,.pi/agent,.vibe,.config/opencode,.local/share/opencode}
render() { # VAR=value... -> compose config of the base file plus the toolchain override
  (
    export HOST_HOME="$home" HOME="$home"
    # The mocked uname keeps the rustup generation name off the real machine.
    export PATH="$TMP/tools:$PATH"
    unset GOPATH CARGO_HOME SCCACHE SCCACHE_DIR SCCACHE_CACHE_SIZE GO_VERSION RUST_VERSION \
      JAVA_VERSION \
      RUSTUP_SANDBOX_DIR \
      E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION \
      PUPPETEER_SKIP_DOWNLOAD PUPPETEER_EXECUTABLE_PATH PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD \
      SLACKCLI_TOOL SLACKCLI_VERSION MISE_TOOL MISE_VERSION
    for kv in "$@"; do export "${kv?}"; done
    # shellcheck source=bin/lib/toolchains.sh
    source "$ROOT/bin/lib/toolchains.sh"
    yaml=$(toolchain_compose_yaml) || return 1
    files=(-f "$ROOT/docker-compose.yml")
    if [[ -n "$yaml" ]]; then printf '%s\n' "$yaml" > "$TMP/override.yml"; files+=(-f "$TMP/override.yml"); fi
    env -i PATH="$PATH" HOME="$home" DOCKER_CONFIG="$DOCKER_CONFIG_REAL" HOST_UID=1000 HOST_USER=tester HOST_HOME="$home" \
      CLAUDE_CONFIG_DIR_HOST="$home/.claude" CODEX_HOME_HOST="$home/.codex" PI_CODING_AGENT_DIR_HOST="$home/.pi/agent" \
      VIBE_HOME_HOST="$home/.vibe" OPENCODE_CONFIG_DIR_HOST="$home/.config/opencode" OPENCODE_DATA_DIR_HOST="$home/.local/share/opencode" \
      AGY_HOME_HOST="$home/.gemini" \
      GO_VERSION="${GO_VERSION:-}" RUST_VERSION="${RUST_VERSION:-}" MISE_VERSION="${MISE_VERSION:-}" \
      docker compose --env-file /dev/null "${files[@]}" config
  )
}
out=$(render)
if grep -Fq "go/pkg" <<< "$out"; then echo 'go cache mounted while Go is off' >&2; exit 1; fi
if grep -Fq 'CARGO_HOME' <<< "$out"; then echo 'CARGO_HOME set while Rust is off' >&2; exit 1; fi
for var in PUPPETEER_SKIP_DOWNLOAD PUPPETEER_EXECUTABLE_PATH PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD; do
  if grep -Eq "^      $var:" <<< "$out"; then echo "$var set while the browser toolchain is off" >&2; exit 1; fi
done
[[ ! -e "$home/go" && ! -e "$home/.cargo" ]]
grep -Eq '^        GO_VERSION: ""$|^        GO_VERSION: ' <<< "$out"

# Browser on: the driver environment reaches the container through the compose
# override, and the image itself (docker-compose.yml build args, Dockerfile
# ARG/ENV) carries no driver variable at all.
out=$(render E2E_BROWSER_TOOLCHAIN=yes)
for var in 'PUPPETEER_SKIP_DOWNLOAD: "true"' 'PUPPETEER_EXECUTABLE_PATH: /usr/bin/chromium-browser' 'PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD: "1"'; do
  grep -Fq "$var" <<< "$out" || { echo "browser driver env missing: $var" >&2; exit 1; }
done
# The driver vars still combine with the Rust environment in one override.
out=$(render E2E_BROWSER_TOOLCHAIN=yes RUST_VERSION=1.85.0)
grep -Fq 'RUSTC_WRAPPER: sccache' <<< "$out"
grep -Fq 'PUPPETEER_EXECUTABLE_PATH: /usr/bin/chromium-browser' <<< "$out"
# Java on: JAVA_HOME reaches the container through the compose override, set
# only when the toolchain is on, so a JDK from EXTRA_PACKAGES is not hidden
# behind a dangling variable.
out=$(render JAVA_VERSION=25)
grep -Fq 'JAVA_HOME: /usr/lib/jvm/harness-docker-java' <<< "$out"
out=$(render)
if grep -Fq 'JAVA_HOME' <<< "$out"; then echo 'JAVA_HOME set while the Java toolchain is off' >&2; exit 1; fi
grep -Fq 'ARG PUPPETEER' "$ROOT/Dockerfile" && { echo 'driver variable must not be an image ARG' >&2; exit 1; }
grep -Fq 'ENV PUPPETEER' "$ROOT/Dockerfile" && { echo 'driver variable must not be an image ENV' >&2; exit 1; }
if grep -Eq 'PUPPETEER|PLAYWRIGHT' "$ROOT/docker-compose.yml"; then echo 'driver variable must not be a compose build arg or environment entry' >&2; exit 1; fi

out=$(render GO_VERSION=go1.26.0 "GOPATH=$home/go")
grep -Fq "source: $home/go/pkg" <<< "$out"
grep -Fq "target: $home/go/pkg" <<< "$out"
[[ -d "$home/go/pkg" ]]
if grep -Fq 'CARGO_HOME' <<< "$out"; then echo 'CARGO_HOME set while Rust is off' >&2; exit 1; fi
# A failed Go cache creation warns once and leaves the rest of the override usable.
printf 'file\n' > "$TMP/go-fail"
out=$(render GO_VERSION=go1.26.0 "GOPATH=$TMP/go-fail" 2>"$TMP/go-warn")
if grep -Fq "source: $TMP/go-fail/pkg" <<< "$out"; then echo 'failed go cache mounted' >&2; exit 1; fi
[[ $(wc -l < "$TMP/go-warn" | tr -d ' ') == 1 ]]
grep -Fq "Warning: could not create toolchain cache directory $TMP/go-fail/pkg" "$TMP/go-warn"

# Rust on creates and mounts both cache directories, even without host Rust.
out=$(render RUST_VERSION=1.85.0)
[[ -d "$home/.cargo/registry" && -d "$home/.cargo/git" ]]
grep -Fq "source: $home/.cargo/registry" <<< "$out"
grep -Fq "target: $home/.cargo/registry" <<< "$out"
grep -Fq "source: $home/.cargo/git" <<< "$out"
grep -Fq "target: $home/.cargo/git" <<< "$out"
grep -Fq "CARGO_HOME: $home/.cargo" <<< "$out"
if grep -Fq "go/pkg" <<< "$out"; then echo 'go cache mounted while Go is off' >&2; exit 1; fi
# An off toolchain creates and mounts nothing, even after a resolved render.
rm -rf "$home/.cargo" "$home/go"
out=$(render)
[[ ! -e "$home/go" && ! -e "$home/.cargo" ]]
if grep -Fq "$home/.cargo/" <<< "$out"; then echo 'cargo cache mounted while Rust is off' >&2; exit 1; fi
if grep -Fq "$home/go/pkg" <<< "$out"; then echo 'go cache mounted while Go is off' >&2; exit 1; fi
# A custom host CARGO_HOME is mirrored at the same path.
out=$(render RUST_VERSION=1.85.0 "CARGO_HOME=$TMP/cargo-custom")
[[ -d "$TMP/cargo-custom/registry" && -d "$TMP/cargo-custom/git" ]]
grep -Fq "source: $TMP/cargo-custom/registry" <<< "$out"
grep -Fq "source: $TMP/cargo-custom/git" <<< "$out"
grep -Fq "target: $TMP/cargo-custom/registry" <<< "$out"
grep -Fq "target: $TMP/cargo-custom/git" <<< "$out"
grep -Fq "CARGO_HOME: $TMP/cargo-custom" <<< "$out"
grep -Fq "$TMP/cargo-custom/bin:" <<< "$out"   # PATH carries the mirrored cargo bin directory
grep -Fxq "      PATH: $home/.local/bin:/usr/local/custom-bin:/usr/local/lib/harness-docker/guard-bin:$home/.local/share/mise/shims:/usr/local/go/bin:/usr/local/cargo/bin:$TMP/cargo-custom/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" <<< "$out"
# A failed cache directory creation skips that mount without losing the other.
mkdir -p "$TMP/cargo-fail"
printf 'file\n' > "$TMP/cargo-fail/registry"
out=$(render RUST_VERSION=1.85.0 "CARGO_HOME=$TMP/cargo-fail" 2>"$TMP/cargo-warn")
grep -Fq "source: $TMP/cargo-fail/git" <<< "$out"
if grep -Fq "source: $TMP/cargo-fail/registry" <<< "$out"; then echo 'failed cargo cache mounted' >&2; exit 1; fi
[[ $(wc -l < "$TMP/cargo-warn" | tr -d ' ') == 1 ]]
grep -Fq "Warning: could not create toolchain cache directory $TMP/cargo-fail/registry" "$TMP/cargo-warn"

# sccache: Rust on creates, mounts and configures the shared compile cache,
# even when the cargo caches cannot be mirrored.
rm -rf "$home/.cache"
out=$(render RUST_VERSION=1.85.0)
[[ -d "$home/.cache/sccache" ]]
grep -Fq "source: $home/.cache/sccache" <<< "$out"
grep -Fq "target: $home/.cache/sccache" <<< "$out"
grep -Fq 'RUSTC_WRAPPER: sccache' <<< "$out"
grep -Fq "SCCACHE_DIR: $home/.cache/sccache" <<< "$out"
grep -Eq 'CARGO_INCREMENTAL: "?0"?' <<< "$out"
grep -Fq 'SCCACHE_CACHE_SIZE: 20G' <<< "$out"
out=$(render RUST_VERSION=1.85.0 "CARGO_HOME=$TMP/cargo-fail" 2>"$TMP/cargo-fail-warn2")
grep -Fq 'RUSTC_WRAPPER: sccache' <<< "$out"
grep -Fq "SCCACHE_DIR: $home/.cache/sccache" <<< "$out"
grep -Fq "Warning: could not create toolchain cache directory $TMP/cargo-fail/registry" "$TMP/cargo-fail-warn2"
# Overrides for the directory and the size cap are respected.
rm -rf "$TMP/sccache-custom"
out=$(render RUST_VERSION=1.85.0 "SCCACHE_DIR=$TMP/sccache-custom" SCCACHE_CACHE_SIZE=10G)
[[ -d "$TMP/sccache-custom" ]]
grep -Fq "source: $TMP/sccache-custom" <<< "$out"
grep -Fq "target: $TMP/sccache-custom" <<< "$out"
grep -Fq "SCCACHE_DIR: $TMP/sccache-custom" <<< "$out"
grep -Fq 'SCCACHE_CACHE_SIZE: 10G' <<< "$out"
if grep -Fq "$home/.cache/sccache" <<< "$out"; then echo 'default sccache dir used despite override' >&2; exit 1; fi
# A failed sccache directory creation warns, adds no mount and, unlike the
# cargo caches, no sccache environment at all: the CARGO_HOME/PATH part stays
# as before and Rust builds normally without the wrapper.
printf 'file\n' > "$TMP/sccache-fail"
out=$(render RUST_VERSION=1.85.0 "SCCACHE_DIR=$TMP/sccache-fail" "CARGO_HOME=$TMP/cargo-ok" 2>"$TMP/sccache-warn")
if grep -Fq "source: $TMP/sccache-fail" <<< "$out"; then echo 'failed sccache cache mounted' >&2; exit 1; fi
if grep -Eq 'RUSTC_WRAPPER|SCCACHE_|CARGO_INCREMENTAL' <<< "$out"; then echo 'sccache env set despite unusable cache dir' >&2; exit 1; fi
grep -Fq "CARGO_HOME: $TMP/cargo-ok" <<< "$out"
grep -Fq "$TMP/cargo-ok/bin:" <<< "$out"
grep -Fq "Warning: could not create toolchain cache directory $TMP/sccache-fail" "$TMP/sccache-warn"
out=$(render RUST_VERSION=1.85.0 "SCCACHE_DIR=$TMP/sccache-fail" 2>"$TMP/sccache-warn2")
if grep -Eq 'RUSTC_WRAPPER|SCCACHE_|CARGO_INCREMENTAL' <<< "$out"; then echo 'sccache env set despite unusable cache dir' >&2; exit 1; fi
grep -Fq "CARGO_HOME: $home/.cargo" <<< "$out"
grep -Fq "Warning: could not create toolchain cache directory $TMP/sccache-fail" "$TMP/sccache-warn2"
# Rust off: no sccache directory, mount or environment variable.
rm -rf "$home/.cache" "$TMP/sccache-custom"
out=$(render)
[[ ! -e "$home/.cache/sccache" && ! -e "$TMP/sccache-custom" ]]
if grep -Fq 'SCCACHE' <<< "$out"; then echo 'sccache set while Rust is off' >&2; exit 1; fi
if grep -Fq 'RUSTC_WRAPPER' <<< "$out"; then echo 'RUSTC_WRAPPER set while Rust is off' >&2; exit 1; fi
if grep -Fq 'CARGO_INCREMENTAL' <<< "$out"; then echo 'CARGO_INCREMENTAL set while Rust is off' >&2; exit 1; fi
# SCCACHE=no opts out entirely: no directory, no mount, none of the four
# environment variables, even with a usable default path.
rm -rf "$home/.cache"
out=$(render RUST_VERSION=1.85.0 SCCACHE=no)
[[ ! -e "$home/.cache/sccache" ]]
if grep -Eq 'RUSTC_WRAPPER|SCCACHE_|CARGO_INCREMENTAL' <<< "$out"; then echo 'sccache env set despite SCCACHE=no' >&2; exit 1; fi
if grep -Fq "$home/.cache/sccache" <<< "$out"; then echo 'sccache mounted despite SCCACHE=no' >&2; exit 1; fi
# An invalid SCCACHE value warns and is treated as yes.
out=$(render RUST_VERSION=1.85.0 SCCACHE=maybe 2>"$TMP/sccache-mode-warn")
grep -Fq 'RUSTC_WRAPPER: sccache' <<< "$out"
[[ -d "$home/.cache/sccache" ]]
[[ $(wc -l < "$TMP/sccache-mode-warn" | tr -d ' ') == 1 ]]
grep -Fq "Warning: SCCACHE must be yes or no (got 'maybe')" "$TMP/sccache-mode-warn"
rm -rf "$home/.cache"

# rustup: Rust on creates, mounts and points RUSTUP_HOME at the writable
# home's per-generation directory (gen-<toolchain name>), even when the cargo
# caches cannot be mirrored; Rust off mounts nothing and sets nothing.
out=$(render RUST_VERSION=1.85.0)
[[ -d "$home/.rustup-harness-docker" ]]
grep -Fq "source: $home/.rustup-harness-docker" <<< "$out"
grep -Fq "target: $home/.rustup-harness-docker" <<< "$out"
grep -Fq "RUSTUP_HOME: $home/.rustup-harness-docker/gen-1.85.0-x86_64-unknown-linux-gnu" <<< "$out"
out=$(render RUST_VERSION=1.87.0)
grep -Fq "RUSTUP_HOME: $home/.rustup-harness-docker/gen-1.87.0-x86_64-unknown-linux-gnu" <<< "$out"
out=$(render RUST_VERSION=1.85.0 "CARGO_HOME=$TMP/cargo-fail" 2>"$TMP/rustup-warn0")
grep -Fq "RUSTUP_HOME: $home/.rustup-harness-docker/gen-1.85.0-x86_64-unknown-linux-gnu" <<< "$out"
# An override for the host directory is respected.
rm -rf "$TMP/rustup-custom"
out=$(render RUST_VERSION=1.85.0 "RUSTUP_SANDBOX_DIR=$TMP/rustup-custom")
[[ -d "$TMP/rustup-custom" ]]
grep -Fq "source: $TMP/rustup-custom" <<< "$out"
grep -Fq "target: $TMP/rustup-custom" <<< "$out"
grep -Fq "RUSTUP_HOME: $TMP/rustup-custom/gen-1.85.0-x86_64-unknown-linux-gnu" <<< "$out"
if grep -Fq "$home/.rustup-harness-docker" <<< "$out"; then echo 'default rustup dir used despite override' >&2; exit 1; fi
# A failed directory creation warns, adds no mount and sets no RUSTUP_HOME:
# the container then keeps the image's read-only home.
printf 'file\n' > "$TMP/rustup-fail"
out=$(render RUST_VERSION=1.85.0 "RUSTUP_SANDBOX_DIR=$TMP/rustup-fail" 2>"$TMP/rustup-warn")
if grep -Fq "source: $TMP/rustup-fail" <<< "$out"; then echo 'failed rustup dir mounted' >&2; exit 1; fi
if grep -Fq 'RUSTUP_HOME' <<< "$out"; then echo 'RUSTUP_HOME set despite unusable rustup dir' >&2; exit 1; fi
grep -Fq "Warning: could not create toolchain cache directory $TMP/rustup-fail" "$TMP/rustup-warn"
# Rust off: no rustup directory, mount or environment variable.
rm -rf "$home/.rustup-harness-docker" "$TMP/rustup-custom" "$TMP/rustup-fail"
out=$(render)
[[ ! -e "$home/.rustup-harness-docker" && ! -e "$TMP/rustup-custom" ]]
if grep -Fq 'RUSTUP_HOME' <<< "$out"; then echo 'RUSTUP_HOME set while Rust is off' >&2; exit 1; fi
if grep -Fq 'harness-docker/rustup' <<< "$out"; then echo 'rustup mounted while Rust is off' >&2; exit 1; fi

# The generation name follows the platform the image is built for, mapped the
# way the image's rust-install.sh maps uname -m; the fake uname pins it.
out=$(render RUST_VERSION=1.85.0 MOCK_UNAME_M=aarch64)
grep -Fq "RUSTUP_HOME: $home/.rustup-harness-docker/gen-1.85.0-aarch64-unknown-linux-gnu" <<< "$out"
out=$(render RUST_VERSION=1.85.0 MOCK_UNAME_M=amd64)
grep -Fq "RUSTUP_HOME: $home/.rustup-harness-docker/gen-1.85.0-x86_64-unknown-linux-gnu" <<< "$out"
# A machine the mapping does not know skips the mount and the environment
# entirely, so the container keeps the image's read-only home.
rm -rf "$home/.rustup-harness-docker"
out=$(render RUST_VERSION=1.85.0 MOCK_UNAME_M=ppc64le 2>"$TMP/rustup-arch-warn")
if grep -Fq 'RUSTUP_HOME' <<< "$out"; then echo 'RUSTUP_HOME set for an unknown machine' >&2; exit 1; fi
if grep -Fq 'rustup-harness-docker' <<< "$out"; then echo 'rustup mounted for an unknown machine' >&2; exit 1; fi
[[ ! -e "$home/.rustup-harness-docker" ]]
[[ $(wc -l < "$TMP/rustup-arch-warn" | tr -d ' ') == 1 ]]
grep -Fq "cannot map the machine ppc64le" "$TMP/rustup-arch-warn"

# The Slack CLI mount: only when the tool resolves on; a missing directory is
# created with mode 0700, an existing one keeps its mode, and an uncreatable
# one is skipped with a warning.
out=$(render)
if grep -Fq '.config/slackcli' <<< "$out"; then echo 'slackcli mounted while off' >&2; exit 1; fi
[[ ! -e "$home/.config/slackcli" ]]
out=$(render SLACKCLI_VERSION=0.21.1)
grep -Fq "source: $home/.config/slackcli" <<< "$out"
grep -Fq "target: $home/.config/slackcli" <<< "$out"
[[ -d "$home/.config/slackcli" ]]
slack_mode=$(stat -c '%a' "$home/.config/slackcli" 2>/dev/null || stat -f '%Lp' "$home/.config/slackcli" 2>/dev/null)
assert_eq "$slack_mode" '700' 'created slackcli dir mode'
rm -rf "$home/.config/slackcli"
mkdir -m 0755 -p "$home/.config/slackcli"
out=$(render SLACKCLI_VERSION=0.21.1)
grep -Fq "source: $home/.config/slackcli" <<< "$out"
slack_mode=$(stat -c '%a' "$home/.config/slackcli" 2>/dev/null || stat -f '%Lp' "$home/.config/slackcli" 2>/dev/null)
assert_eq "$slack_mode" '755' 'existing slackcli dir mode kept'
rm -rf "$home/.config/slackcli"
mkdir -p "$TMP/slack-fail-home" && printf 'file\n' > "$TMP/slack-fail-home/.config"
out=$( (unset E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION GO_VERSION RUST_VERSION SLACKCLI_TOOL MISE_TOOL MISE_VERSION; export HOST_HOME="$TMP/slack-fail-home" HOME="$TMP/slack-fail-home" SLACKCLI_VERSION=0.21.1; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) 2>"$TMP/slack-warn" )
[[ -z "$out" ]]
[[ $(wc -l < "$TMP/slack-warn" | tr -d ' ') == 1 ]]
grep -Fq "Warning: could not create Slack CLI state directory $TMP/slack-fail-home/.config/slackcli" "$TMP/slack-warn"

# The mise build argument passes through and adds no config directory mount.
out=$(render MISE_VERSION=2026.12.10)
grep -Fq 'MISE_VERSION: 2026.12.10' <<< "$out"
if grep -Fq "$home/.config/mise" <<< "$out"; then echo 'mise config directory must not be mounted' >&2; exit 1; fi
if grep -Fq "$home/.local/share/mise" <<< "$out"; then echo 'mise data directory must not be mounted' >&2; exit 1; fi

# The entrypoint hands the container's CARGO_HOME to the mirrored user, and
# only that directory; mounted host cache directories are never chowned. A
# bind mount landing below $HOST_HOME/.cache would otherwise leave that parent
# root-owned, so the entrypoint creates and chowns exactly that directory
# (non-recursively) and never the sccache directory itself.
grep -Fq 'chown "$HOST_USER:$HOST_USER" "$CARGO_HOME"' "$ROOT/scripts/entrypoint.sh"
grep -Fq 'mkdir -p "$HOST_HOME/.cache"' "$ROOT/scripts/entrypoint.sh"
grep -Fq 'chown "$HOST_USER:$HOST_USER" "$HOST_HOME/.cache"' "$ROOT/scripts/entrypoint.sh"
if grep -Eq 'chown.*-R.*"\$HOST_HOME/\.cache"' "$ROOT/scripts/entrypoint.sh"; then echo 'entrypoint must not chown .cache recursively' >&2; exit 1; fi
if grep -Fq 'SCCACHE_DIR' "$ROOT/scripts/entrypoint.sh"; then echo 'entrypoint must not touch the sccache directory' >&2; exit 1; fi
# cargo-audit, cmake, perl and sccache come only with Rust, as Wolfi packages.
# perl is needed by build scripts such as openssl-src. cargo-deny comes from a
# pinned upstream release stage, only when Rust is on.
grep -Fq 'if [ -n "$RUST_VERSION" ]; then apk add --no-cache cargo-audit cmake perl sccache && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages cargo-audit cmake perl sccache; fi' "$ROOT/Dockerfile"
if grep -E 'cargo install[^#]*(cargo-audit|cargo-deny)' "$ROOT/Dockerfile" >/dev/null; then echo 'cargo-audit/deny must not be cargo-installed' >&2; exit 1; fi
# The base image stays digest-pinned, and shellcheck/cargo-deny are pinned
# upstream release stages with a checksum for each supported architecture.
grep -Fq 'FROM cgr.dev/chainguard/wolfi-base@sha256:0832f44406b8c9adac5783a829e2cae1daa7a7f32f56e61135f13151995385fc AS base' "$ROOT/Dockerfile"
if grep -Fq 'wolfi-base:latest' "$ROOT/Dockerfile"; then echo 'base image must stay digest-pinned' >&2; exit 1; fi
grep -Fq 'RUN docker compose version && docker buildx version' "$ROOT/Dockerfile"
grep -Fq 'RUN for c in git make bash curl jq kcat column protoc rg fd gpg gpg2 gpg-agent gpgconf ssh ssh-add ssh-agent scp sftp ssh-keygen ssh-keyscan pdftotext ps sudo gcc g++ cc file dash elvish fish nu zsh unzip patch wget nc ip ifconfig nslookup dig ldd getent getconf pinentry fc-list zstd htop vim nano strace rsync sqlite3 envsubst gh glab useradd node npm docker gosu python3 pip3 socat aws setsid join mount; do command -v "$c" >/dev/null || { echo "missing $c"; exit 1; }; done' "$ROOT/Dockerfile"
# GNU coreutils and util-linux mount come from the base package list, and the
# image asserts that readlink, join and mount resolve to the GNU binaries and
# not to BusyBox.
base_apk=$(awk '/^RUN apk add --no-cache \\$/ {s=1; next} s && /^    &&/ {s=0} s' "$ROOT/Dockerfile")
grep -Fxq '    coreutils \' <<< "$base_apk" || { echo 'coreutils missing from the base package list' >&2; exit 1; }
grep -Fxq '    mount \' <<< "$base_apk" || { echo 'mount missing from the base package list' >&2; exit 1; }
grep -Fq "in */busybox) echo 'readlink still resolves to busybox'" "$ROOT/Dockerfile" || { echo 'the build must reject a BusyBox readlink' >&2; exit 1; }
grep -Fq "readlink --version | grep -q 'GNU coreutils'" "$ROOT/Dockerfile" || { echo 'the build must assert GNU readlink' >&2; exit 1; }
grep -Fq "join --version | grep -q 'GNU coreutils'" "$ROOT/Dockerfile" || { echo 'the build must assert GNU join' >&2; exit 1; }
grep -Fq "mount --version | grep -q 'util-linux'" "$ROOT/Dockerfile" || { echo 'the build must assert util-linux mount' >&2; exit 1; }
grep -Fq 'RUN test -f /usr/share/zoneinfo/Europe/Prague' "$ROOT/Dockerfile"
# The base image carries Pillow and zstandard from Wolfi and pypdf from its
# pinned PyPI wheel, and the build imports all three.
grep -Fq 'py3.14-pillow' "$ROOT/Dockerfile"
grep -Fq 'py3.14-zstandard' "$ROOT/Dockerfile"
grep -Fq 'ARG PYPDF_VERSION=7.4.2' "$ROOT/Dockerfile"
grep -Fq "RUN python3 -c 'import PIL, zstandard, pypdf'" "$ROOT/Dockerfile"
grep -Fq 'test "$(npm root -g)" = /usr/local/lib/node_modules' "$ROOT/Dockerfile"
grep -Fq "node -e 'require(\"typescript\")'" "$ROOT/Dockerfile"
grep -Fq 'FROM base AS install-shellcheck' "$ROOT/Dockerfile"
grep -Fq 'FROM base AS install-mise' "$ROOT/Dockerfile"
grep -Fxq 'ENV MISE_SHIMS_UNTRUSTED_CONFIG=skip' "$ROOT/Dockerfile"
grep -Fq 'FROM base AS install-cargo-deny' "$ROOT/Dockerfile"
grep -Fq 'FROM base AS install-slackcli' "$ROOT/Dockerfile"
grep -Fq 'FROM base AS install-observability' "$ROOT/Dockerfile"
grep -Fq 'ARG PROMTOOL_VERSION=3.15.1' "$ROOT/Dockerfile"
grep -Fq 'ARG MIMIRTOOL_VERSION=3.2.8' "$ROOT/Dockerfile"
grep -Fq 'COPY --from=install-observability /out/ /' "$ROOT/Dockerfile"
grep -Fq 'ARG OBSERVABILITY_TOOLCHAIN=""' "$ROOT/Dockerfile"
grep -Fq 'ENV OBSERVABILITY_TOOLCHAIN="${OBSERVABILITY_TOOLCHAIN}"' "$ROOT/Dockerfile"
grep -Fq 'ARG SHELLCHECK_VERSION=0.12.0' "$ROOT/Dockerfile"
grep -Fq 'ARG MISE_VERSION=""' "$ROOT/Dockerfile"
grep -Fq 'TOOLCHAIN_MISE_VERSION=2026.12.10' "$ROOT/bin/lib/toolchains.sh"
grep -Fq 'strip --strip-unneeded /out/usr/local/bin/mise' "$ROOT/Dockerfile"
# The mise stage smoke-checks the installed binary, so a broken or
# wrong-architecture build fails at image build time.
awk '/^FROM base AS install-mise/ {s=1} /^FROM base AS install-cargo-deny/ {s=0} s' "$ROOT/Dockerfile" | grep -Fq '/out/usr/local/bin/mise --version;'
grep -Fq 'ARG CARGO_DENY_VERSION=0.22.3' "$ROOT/Dockerfile"
for sha in \
  11b3672390576d2dc9d7172d52d51a90f917100b07e0f840a1a96bcc6bc9294e \
  50c057d2928b337757944aff50d9da4f72666381f9f94f3684f490f1380bd3f7 \
  67c620344c90f87fe229844d537bc45499c9e6bb93efeb136d0ccf05b6f51aed \
  05e5e54d05d5babc491f7eae3173a55d73a17101c0391d0d9102b09578db1119 \
  a80d4acd501f0e48daee4d6575d77fbcc73148d6fbef2f95d2c4777e3f13cc57 \
  f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c \
  7058ed596d0c395c793f8b9da2a5f9c1701bcf80988bead0e3774b30fc15b68d \
  1fce767ed70021732c7384cba85995850a076d7b09b8597b9cee553107e82b25 \
  b0561a36b1e1a76e0f2b709bc21ca86f9ad82ebb5f033986fa85816fb9973f03 \
  6a726885328ad9efebbf36e876ce2fb6225468a71fd1e7ce3ba666d5f4d97a84 \
  ceb6d21493c37ca0b4513b147642797c68cf39a0f50a444d50e1e80c74f21b26 \
  a283d0ab10b9b14c42206c109ebf621c1606f9d3ce0b788742a5b7284f8e0beb \
  15e99a8ddd7f853cc179ebb822553756dd64c17a2f93fa9336a807dd70f50148
do
  grep -Fq "$sha" "$ROOT/Dockerfile" || { echo "missing pinned checksum $sha" >&2; exit 1; }
done
grep -Fq 'COPY --from=install-shellcheck /out/ /' "$ROOT/Dockerfile"
grep -Fq 'COPY --from=install-mise /out/ /' "$ROOT/Dockerfile"
grep -Fq 'COPY --from=install-cargo-deny /out/ /' "$ROOT/Dockerfile"
grep -Fq 'COPY --from=install-slackcli /out/ /' "$ROOT/Dockerfile"
# The observability toolchain installs nothing when it is off and needs no
# stub.
if grep -Eq 'install-toolchain-stubs.sh /out .*promtool' "$ROOT/Dockerfile"; then echo 'promtool needs no stub' >&2; exit 1; fi
# golangci-lint is a Wolfi package installed with Go, and a stub when Go is
# off; the stub installer skips it when EXTRA_PACKAGES already provides it.
grep -Fq 'install-toolchain-stubs.sh /out go gofmt gopls golangci-lint' "$ROOT/Dockerfile"
grep -Fq 'if [ -n "$GO_VERSION" ]; then apk add --no-cache golangci-lint && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages golangci-lint && command -v golangci-lint >/dev/null || { echo "missing golangci-lint" >&2; exit 1; }; fi' "$ROOT/Dockerfile"
# The Slack CLI installs nothing when it is off, and unlike the language
# toolchains it needs no stub: nothing shadows a host slackcli. mise is
# optional the same way and needs no stub either.
if grep -Eq 'install-toolchain-stubs.sh /out slackcli' "$ROOT/Dockerfile"; then echo 'slackcli needs no stub' >&2; exit 1; fi
if grep -Eq 'install-toolchain-stubs.sh /out mise' "$ROOT/Dockerfile"; then echo 'mise needs no stub' >&2; exit 1; fi
# The prune helper runs in the same RUN as each apk transaction: base, daily
# upgrade, Rust extras, Go's golangci-lint, browser packages, security
# packages, and Java packages.
if [ "$(grep -Fc '&& sh /usr/local/lib/harness-docker/prune-wolfi-image.sh' "$ROOT/Dockerfile")" -ne 7 ]; then echo 'prune helper must run in all seven apk layers' >&2; exit 1; fi
# The Java packages come only with the Java toolchain on, as Wolfi packages of
# the resolved major, and the off state installs only the stubs.
grep -Fq 'FROM base AS install-java' "$ROOT/Dockerfile"
grep -Fq 'ARG JAVA_VERSION=""' "$ROOT/Dockerfile"
grep -Fq 'install-toolchain-stubs.sh /out java javac jar' "$ROOT/Dockerfile"
awk '/^FROM base AS install-java/ {s=1} /^# ── Upstream release binaries/ {s=0} s' "$ROOT/Dockerfile" | grep -Fq 'if [ -z "$JAVA_VERSION" ]'
grep -Fq 'apk add --no-cache "openjdk-${JAVA_VERSION}" "openjdk-${JAVA_VERSION}-default-jdk"' "$ROOT/Dockerfile"
# The jar smoke test must not use jar --version, which JDK 8 does not have.
grep -Fq 'jar cf /tmp/jar-smoke/smoke.jar -C /tmp/jar-smoke Sentinel.txt' "$ROOT/Dockerfile"
grep -Fq 'jar --version' "$ROOT/Dockerfile" && { echo 'jar --version must not be a smoke check (JDK 8)' >&2; exit 1; }
# JAVA_HOME resolves through symlinks and is verified to name a JDK home.
grep -Fq 'javac_real=$(readlink -f "$(command -v javac)")' "$ROOT/Dockerfile"
grep -Fq 'test -f /usr/lib/jvm/harness-docker-java/release' "$ROOT/Dockerfile"
# JAVA_HOME is set from the compose file, only when the toolchain is on, so a
# JDK from EXTRA_PACKAGES is not hidden behind a dangling variable.
grep -Fq 'ENV JAVA_HOME' "$ROOT/Dockerfile" && { echo 'JAVA_HOME must not be an unconditional image ENV' >&2; exit 1; }
grep -Fq 'JAVA_HOME: /usr/lib/jvm/harness-docker-java' "$ROOT/bin/lib/toolchains.sh"
grep -Fq 'rm -f /usr/local/bin/java /usr/local/bin/javac /usr/local/bin/jar' "$ROOT/Dockerfile"
# The java stub case names the right setting.
grep -Fq 'java|javac|jar) toolchain=java; setting=JAVA_TOOLCHAIN' "$ROOT/scripts/toolchain-stub.sh"
# The Java build argument passes through compose.
grep -Fq 'JAVA_VERSION: ${JAVA_VERSION:-}' "$ROOT/docker-compose.yml"
# pi reads its own docs/ and examples/ at runtime; only dependency docs and
# tests may be pruned.
if grep -Fq '"$pi_package/docs"' "$ROOT/Dockerfile" || grep -Fq '"$pi_package/examples"' "$ROOT/Dockerfile"; then echo 'pi runtime docs/examples must not be deleted' >&2; exit 1; fi
# The browser packages come only with the browser toolchain on, as Wolfi
# packages. With the toolchain on, a global puppeteer-core installs in the
# browser stage into /out: scripts only, so no browser download and no
# postinstall can run, keyed on the daily HARNESS_REFRESH, with a require
# smoke check. Nothing may npm-install any playwright variant globally, and
# the full `puppeteer` package must never appear, not even on a line that
# also installs puppeteer-core, so puppeteer is checked word by word.
grep -Fq 'if [ "$E2E_BROWSER_TOOLCHAIN" = yes ]; then apk add --no-cache chromium font-noto-sans-variable font-wqy-microhei font-noto-emoji ffmpeg && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages chromium font-noto-sans-variable font-wqy-microhei font-noto-emoji ffmpeg; fi' "$ROOT/Dockerfile"
# The security audit packages come only with the security toolchain on, as
# Wolfi packages, and install nothing when it is off.
grep -Fq 'if [ "$SECURITY_TOOLCHAIN" = yes ]; then apk add --no-cache govulncheck gitleaks trivy zizmor actionlint osv-scanner && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages govulncheck gitleaks trivy zizmor actionlint osv-scanner; fi' "$ROOT/Dockerfile"
grep -Fq 'npm install -g --ignore-scripts --prefix /out/usr/local puppeteer-core' "$ROOT/Dockerfile"
grep -Fq 'require("/out/usr/local/lib/node_modules/puppeteer-core")' "$ROOT/Dockerfile"
if grep -E 'npm install[^#]*playwright' "$ROOT/Dockerfile" >/dev/null; then echo 'playwright must not be npm-installed' >&2; exit 1; fi
if grep 'npm install' "$ROOT/Dockerfile" | sed 's/#.*//' | tr ' ' '\n' | grep -Fxq puppeteer; then echo 'the full puppeteer package must not be npm-installed' >&2; exit 1; fi
# The stub stage writes the stubs only when the toolchain is off; a Chromium
# that EXTRA_PACKAGES brought into `base` is present in this stage too, so the
# stub installer leaves it alone.
grep -Fq 'install-toolchain-stubs.sh /out chromium chromium-browser' "$ROOT/Dockerfile"
# The image keeps the host-mirrored bin directories ahead of the toolchains.
awk '/^ENV PATH="\/usr\/local\/go\/bin/ {g=NR} /^ENV PATH="\$\{HOST_HOME\}\/.local\/bin/ {l=NR} END {exit !(g && l && l > g)}' "$ROOT/Dockerfile"

# Both off: nothing extra at all.
assert_eq "$( (export HOST_HOME="$home" HOME="$home"; unset GO_VERSION RUST_VERSION GOPATH E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )" '' 'both off emits nothing'
# mise has no config or cache mount, so it adds no override either.
assert_eq "$( (export HOST_HOME="$home" HOME="$home" MISE_VERSION=2026.12.10; unset GO_VERSION RUST_VERSION GOPATH E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION SLACKCLI_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )" '' 'mise on adds no override'
# The security audit toolchain has no cache or config mount, so it adds no
# override either.
assert_eq "$( (export HOST_HOME="$home" HOME="$home" SECURITY_TOOLCHAIN=yes SECURITY_VERSION=scanners; unset GO_VERSION RUST_VERSION GOPATH E2E_BROWSER_TOOLCHAIN SLACKCLI_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )" '' 'security on adds no override'
assert_eq "$( (export HOST_HOME="$home" HOME="$home" OBSERVABILITY_TOOLCHAIN=yes OBSERVABILITY_VERSION=metrics; unset GO_VERSION RUST_VERSION GOPATH E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )" '' 'observability on adds no override'
assert_eq "$( (export HOST_HOME="$home" HOME="$home" E2E_BROWSER_TOOLCHAIN=yes; unset GO_VERSION RUST_VERSION GOPATH SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )" "$(printf 'services:\n  harness:\n    environment:\n      PUPPETEER_SKIP_DOWNLOAD: \x27true\x27\n      PUPPETEER_EXECUTABLE_PATH: /usr/bin/chromium-browser\n      PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD: \x271\x27')" 'browser-only override is exactly the driver environment'
assert_eq "$( (export HOST_HOME="$home" HOME="$home" GO_CACHE_DAEMON=no; unset GO_VERSION RUST_VERSION GOPATH E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )" '' 'go cache daemon off adds no override'
# A log directory with a space stays one word on the client command line.
override=$( (export HOST_HOME="$home" HOME="$home" GO_CACHE_DAEMON=yes GO_CACHE_DAEMON_LOG_DIR="$home/my logs"; unset GO_VERSION RUST_VERSION GOPATH E2E_BROWSER_TOOLCHAIN SECURITY_TOOLCHAIN SECURITY_VERSION OBSERVABILITY_TOOLCHAIN OBSERVABILITY_VERSION; source "$ROOT/bin/lib/toolchains.sh"; toolchain_compose_yaml) )
grep -Fq -- "GOCACHEPROG: '/usr/local/bin/go-cache-daemon client --socket /tmp/go-cache-daemon/daemon.sock --fallback-dir /tmp/go-cache-daemon-fallback --rpc-timeout 10s --log-dir ''$home/my logs'''" <<< "$override" || { echo 'GOCACHEPROG must quote a path containing a space' >&2; exit 1; }
# The fallback directory sits beside the daemon's tmpfs, not below it: a full
# tmpfs must not fail a put.
fallback_dir=$(sed -n "s/^      GO_CACHE_DAEMON_FALLBACK_DIR: '\(.*\)'/\1/p" <<< "$override")
[[ "$fallback_dir" == /tmp/go-cache-daemon-fallback ]] || { echo "fallback directory is $fallback_dir" >&2; exit 1; }
case "$fallback_dir" in /tmp/go-cache-daemon/*) echo 'fallback directory is below the daemon tmpfs' >&2; exit 1 ;; esac
# The daemon tmpfs is sized from the hard cap in the daemon's units.
out=$(render GO_CACHE_DAEMON=yes GO_CACHE_DAEMON_RAM_HARD_MAX=1024MB)
grep -Fq '/tmp/go-cache-daemon:rw,noexec,nosuid,nodev,size=3221225472,mode=1777' <<< "$out" || { echo 'tmpfs size not computed from an MB hard cap' >&2; exit 1; }
if out=$(render GO_CACHE_DAEMON=yes GO_CACHE_DAEMON_RAM_HARD_MAX=6GiB 2>&1); then
  echo 'invalid GO_CACHE_DAEMON_RAM_HARD_MAX rendered an override' >&2; exit 1
fi
grep -Fq 'GO_CACHE_DAEMON_RAM_HARD_MAX' <<< "$out" || { echo 'invalid hard cap error does not name the setting' >&2; exit 1; }
echo 'toolchains: ok'
