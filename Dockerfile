# Wolfi's latest tag is rolling and carries no version or support promise. Pin
# the manifest digest explicitly and refresh it deliberately (see
# docs/security.md); the daily apk upgrade below still picks up package fixes
# within the pinned base.
FROM cgr.dev/chainguard/wolfi-base@sha256:0832f44406b8c9adac5783a829e2cae1daa7a7f32f56e61135f13151995385fc AS base

# ── System packages ──────────────────────────────────────────────
# Wolfi has no shellcheck or cargo-deny packages (both install from pinned
# upstream release stages below); it also has no loksh, mksh, oksh, tcsh, csh or
# yash packages, so those shells are not installed. gcc provides g++ and
# python-3.14 pins the interpreter to the 3.14 ABI; Pillow and zstandard are
# its image and zstd modules, while pypdf has no Wolfi package and installs
# from its pinned PyPI wheel below. Wolfi's gnupg package is an
# empty meta package: install gpg, gpg-agent and their gnupg-gpgconf dependency
# directly. openssh-client has no ssh-keygen or ssh-keyscan on Wolfi; those are
# separate packages. Wolfi does not pull tzdata in transitively; install it so
# zoneinfo lookups work. Restore the Alpine-era tools that Wolfi's busybox and
# base lack (patch, wget, nc, ip, ifconfig/route, nslookup, ldd/getent/getconf,
# pinentry, fontconfig), and add common CLI tools that were in neither base
# (zstd, htop, vim, nano, strace, rsync, sqlite, gettext-envsubst). GNU
# coreutils provides join and a multi-argument readlink, and util-linux's mount
# package provides mount; the packages replace the BusyBox applet links of the
# same names, and the build asserts the GNU binaries win on PATH. Wolfi names
# kcat's package kafkacat, and its util-linux-misc provides column. protobuf-dev
# carries the well-known .proto includes that schemas import through protoc.
# Wolfi packages ship debug symbols in static archives and in the large
# installed binaries plus docs and locales the image never needs. The shared
# prune script runs in the same layer as each apk transaction (base packages,
# the daily upgrade, Rust extras and browser packages), scoped to the packages
# each later transaction touched so it never copies unchanged lower-layer
# files into a new layer.
COPY scripts/prune-wolfi-image.sh /usr/local/lib/harness-docker/prune-wolfi-image.sh
RUN apk add --no-cache \
    git \
    make \
    bash \
    ca-certificates \
    coreutils \
    tzdata \
    curl \
    wget \
    patch \
    netcat-openbsd \
    iproute2 \
    net-tools \
    bind-tools \
    posix-libc-utils \
    jq \
    kafkacat \
    ripgrep \
    fd \
    fontconfig \
    gpg \
    gpg-agent \
    gnupg-gpgconf \
    pinentry \
    openssh-client \
    openssh-keygen \
    openssh-keyscan \
    poppler-utils \
    procps \
    protoc \
    protobuf-dev \
    sudo \
    gcc \
    build-base \
    file \
    dash \
    elvish \
    fish \
    nushell \
    zsh \
    unzip \
    mount \
    util-linux-misc \
    zstd \
    htop \
    vim \
    nano \
    strace \
    rsync \
    sqlite \
    gettext-envsubst \
    gh \
    glab \
    shadow \
    nodejs-24 \
    npm \
    docker-cli \
    docker-compose \
    gosu \
    python-3.14 \
    python-3.14-dev \
    py3.14-pip \
    py3.14-pillow \
    py3.14-zstandard \
    socat \
    aws-cli-2 \
    docker-cli-buildx \
    && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh \
    && case "$(readlink -f "$(command -v readlink)")" in */busybox) echo 'readlink still resolves to busybox' >&2; exit 1 ;; esac \
    && readlink --version | grep -q 'GNU coreutils' \
    && join --version | grep -q 'GNU coreutils' \
    && mount --version | grep -q 'util-linux'

# pypdf has no Wolfi package, so it installs from its pinned PyPI wheel. A
# version bump changes three values together in one commit: PYPDF_VERSION, the
# SHA-256 beside the download, and the hashed files.pythonhosted.org/...
# directory in the URL. The filename keeps the version so a bumped pin fails
# until all three move. The wheel has no runtime dependencies on Python 3.14,
# so pip resolves none.
ARG PYPDF_VERSION=7.4.2
RUN set -eu; \
    wheel="/tmp/pypdf-${PYPDF_VERSION}-py3-none-any.whl"; \
    curl -fsSL -o "$wheel" \
      "https://files.pythonhosted.org/packages/22/9e/d1dfa9f3fe72390050fff365c34137aab93f9d46771046fdd33ba0281ada/pypdf-${PYPDF_VERSION}-py3-none-any.whl"; \
    printf '%s  %s\n' '50c057d2928b337757944aff50d9da4f72666381f9f94f3684f490f1380bd3f7' "$wheel" | sha256sum -c -; \
    pip3 install --no-cache-dir --no-deps "$wheel"; \
    rm -f "$wheel"

RUN docker compose version && docker buildx version
RUN for c in git make bash curl jq kcat column protoc rg fd gpg gpg2 gpg-agent gpgconf ssh ssh-add ssh-agent scp sftp ssh-keygen ssh-keyscan pdftotext ps sudo gcc g++ cc file dash elvish fish nu zsh unzip patch wget nc ip ifconfig nslookup dig ldd getent getconf pinentry fc-list zstd htop vim nano strace rsync sqlite3 envsubst gh glab useradd node npm docker gosu python3 pip3 socat aws setsid join mount; do command -v "$c" >/dev/null || { echo "missing $c"; exit 1; }; done
RUN python3 -c 'import PIL, zstandard, pypdf'
RUN test -f /usr/share/zoneinfo/Europe/Prague

# ── Extra user-specified packages (no Dockerfile edit needed) ────────
ARG EXTRA_PACKAGES=""
RUN if [ -n "$EXTRA_PACKAGES" ]; then apk add --no-cache $EXTRA_PACKAGES; fi

# ── uv / uvx (Python package runner) ────────────────────────────────
RUN curl -LsSf https://astral.sh/uv/install.sh | env UV_INSTALL_DIR=/usr/local/bin sh

# Toolchain locations; the host-mirrored bin directories below stay ahead of them.
ENV PATH="/usr/local/go/bin:/usr/local/cargo/bin:${PATH}"

# ── Terraform + Terragrunt ────────────────────────────────────────
RUN ARCH=$(uname -m) \
    && case "$ARCH" in x86_64) ARCH=amd64 ;; aarch64) ARCH=arm64 ;; esac \
    && curl -fsSL "https://releases.hashicorp.com/terraform/1.11.2/terraform_1.11.2_linux_${ARCH}.zip" -o /tmp/terraform.zip \
    && unzip -o /tmp/terraform.zip -d /usr/local/bin/ \
    && rm /tmp/terraform.zip \
    && curl -fsSL "https://github.com/gruntwork-io/terragrunt/releases/download/v0.77.10/terragrunt_linux_${ARCH}" -o /usr/local/bin/terragrunt \
    && chmod +x /usr/local/bin/terragrunt \
    && strip --strip-unneeded /usr/local/bin/terragrunt

# ── Host-mirrored user ──────────────────────────────────────────
ARG HOST_UID=1000
ARG HOST_USER=user
ARG HOST_HOME=/home/${HOST_USER}
ARG CONTAINER_SHELL=/bin/bash
RUN mkdir -p "$(dirname ${HOST_HOME})" \
    && adduser -D -u ${HOST_UID} \
    -h ${HOST_HOME} \
    -s ${CONTAINER_SHELL} \
    ${HOST_USER} \
    && echo "${HOST_USER} ALL=(ALL) NOPASSWD:ALL" >> /etc/sudoers
ENV HOST_UID="${HOST_UID}" HOST_USER="${HOST_USER}" HOST_HOME="${HOST_HOME}"

# ── Useful language tooling (LSP servers) ──────────────────────────
# Every npm install removes /root/.npm in its own RUN and deletes source maps
# in the same layer. In this stage a download cache or map left in a layer ships
# in the image even when a later layer deletes it; in the harness stages below
# it would only bloat the build cache.
RUN npm install -g typescript typescript-language-server pyright \
    && rm -rf /root/.npm \
    && find /usr/local/lib/node_modules -type f -name '*.map' -delete

# ── Extra user-specified npm packages (no Dockerfile edit needed) ──
# Wolfi's npm installs global packages under /usr/local/lib/node_modules; the
# NODE_PATH below lets scripts require them (including EXTRA_NPM_PACKAGES) from
# outside a project.
ARG EXTRA_NPM_PACKAGES=""
RUN if [ -n "$EXTRA_NPM_PACKAGES" ]; then \
      npm install -g $EXTRA_NPM_PACKAGES && rm -rf /root/.npm \
        && find /usr/local/lib/node_modules -type f -name '*.map' -delete; \
    fi

ENV NODE_PATH=/usr/local/lib/node_modules
RUN test "$(npm root -g)" = /usr/local/lib/node_modules \
    && cd /tmp && node -e 'require("typescript")'
# mise installs the tool versions a project pins into the container's writable
# layer, so a rebuild drops them and the next `mise install` fetches them again.
# The fixed data directory keeps the shims at the path PATH names even when a
# customized XDG_DATA_HOME is forwarded. Outside a project that pins a tool, a
# shim runs the next one on PATH, so the image's own terraform and terragrunt
# stay the default.
ENV MISE_DATA_DIR="${HOST_HOME}/.local/share/mise"
# The guard directory holds the git and docker wrappers again, ahead of the
# shims, so a shim for a tool a project pins through mise does not stand in for
# them on a session's PATH (docs/security.md names what it does not cover).
ENV PATH="${HOST_HOME}/.local/bin:/usr/local/custom-bin:/usr/local/lib/harness-docker/guard-bin:${MISE_DATA_DIR}/shims:${PATH}"
# The image pins mise like the harnesses and a rebuild updates it, so
# `mise self-update` is refused instead of replacing the pinned binary.
ENV MISE_SELF_UPDATE_AVAILABLE=false
# A shim in a project whose untrusted configuration it may not read skips that
# configuration with a warning and runs the next tool of that name, instead of
# failing every command an agent starts there without a terminal.
ENV MISE_SHIMS_UNTRUSTED_CONFIG=skip
ENV NPM_CONFIG_UPDATE_NOTIFIER=false

# ── Language toolchains ──────────────────────────────────────────
# Each toolchain builds in its own stage under /out, keyed by its version build
# arg, so turning one on or off or changing its version rebuilds only that stage
# and the final copy. An empty version means the toolchain is off, and the stage
# produces stub commands that explain how to enable it (skipping any command
# that EXTRA_PACKAGES already provides). The stages are separate
# from `base` so that they do not invalidate the harness installs below.

FROM base AS install-go
ARG GO_VERSION=""
ARG EXTRA_GO_PACKAGES=""
COPY scripts/go-install.sh scripts/toolchain-stub.sh scripts/install-toolchain-stubs.sh /tmp/
RUN set -e; \
    mkdir -p /out/usr/local/bin /out/usr/local/lib/harness-docker; \
    if [ -n "$GO_VERSION" ]; then \
      chmod +x /tmp/go-install.sh && /tmp/go-install.sh "${GO_VERSION}"; \
      export PATH="/usr/local/go/bin:${PATH}"; \
      env GOBIN=/out/usr/local/bin go install golang.org/x/tools/gopls@latest; \
      for pkg in $EXTRA_GO_PACKAGES; do \
        env GOBIN=/out/usr/local/bin go install "$pkg"; \
      done; \
      mkdir -p /out/usr/local /out/opt; \
      mv /usr/local/go /out/usr/local/go; \
      mv /opt/go /out/opt/go; \
      rm -rf /root/go /root/.cache/go-build; \
    else \
      /tmp/install-toolchain-stubs.sh /out go gofmt gopls golangci-lint; \
    fi

FROM base AS install-rust
ARG RUST_VERSION=""
ARG EXTRA_CARGO_PACKAGES=""
COPY scripts/rust-install.sh scripts/toolchain-stub.sh scripts/install-toolchain-stubs.sh /tmp/
RUN set -e; \
    mkdir -p /out/usr/local/bin /out/usr/local/lib/harness-docker; \
    if [ -n "$RUST_VERSION" ]; then \
      chmod +x /tmp/rust-install.sh && /tmp/rust-install.sh "${RUST_VERSION}"; \
      for pkg in $EXTRA_CARGO_PACKAGES; do \
        env RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo \
          /usr/local/cargo/bin/cargo install --locked "$pkg"; \
      done; \
      rm -rf /usr/local/cargo/registry /usr/local/cargo/git; \
      chmod -R a+rX /usr/local/rustup /usr/local/cargo; \
      mv /usr/local/rustup /out/usr/local/rustup; \
      mv /usr/local/cargo /out/usr/local/cargo; \
    else \
      /tmp/install-toolchain-stubs.sh /out cargo rustc rustup rustfmt cargo-clippy clippy-driver rust-analyzer; \
    fi

# The browser/E2E toolchain stage. The Wolfi packages are installed in the
# final stage, where a package set cannot be moved into /out; the stubs for the
# off state are built here. Like the stubs above, an EXTRA_PACKAGES Chromium is
# left alone, and switching the toolchain or its packages does not invalidate
# the harness installs.
FROM base AS install-browser
ARG E2E_BROWSER_TOOLCHAIN=""
# A global puppeteer-core so a script can require it without a package.json.
# The *-core variant installs no browser and reads no environment variable, so
# it cannot interfere with a project's own dependencies. It is keyed on the
# daily HARNESS_REFRESH (rebuild --refresh) rather than its own version pin:
# puppeteer-core tracks the protocol of the Chromium the image installs, and
# neither has a version the host could mirror, so one shared freshness key is
# the simpler and consistent choice.
ARG HARNESS_REFRESH=""
COPY scripts/toolchain-stub.sh scripts/install-toolchain-stubs.sh /tmp/
RUN set -e; \
    mkdir -p /out/usr/local/bin /out/usr/local/lib/harness-docker; \
    if [ "$E2E_BROWSER_TOOLCHAIN" != yes ]; then \
      /tmp/install-toolchain-stubs.sh /out chromium chromium-browser; \
    fi; \
    if [ "$E2E_BROWSER_TOOLCHAIN" = yes ]; then \
      npm install -g --ignore-scripts --prefix /out/usr/local puppeteer-core \
        && rm -rf /root/.npm \
        && find /out/usr/local/lib/node_modules -type f -name '*.map' -delete; \
      node -e 'require("/out/usr/local/lib/node_modules/puppeteer-core"); console.log("puppeteer-core ok")'; \
    fi

# The Java toolchain stage. Like the language toolchains it is keyed on its
# version build arg, but the packages are Wolfi's openjdk-<major> set and are
# installed in the final stage, where a package set cannot be moved into /out;
# the stubs for the off state are built here.
FROM base AS install-java
ARG JAVA_VERSION=""
COPY scripts/toolchain-stub.sh scripts/install-toolchain-stubs.sh /tmp/
RUN set -e; \
    mkdir -p /out/usr/local/bin /out/usr/local/lib/harness-docker; \
    if [ -z "$JAVA_VERSION" ]; then \
      /tmp/install-toolchain-stubs.sh /out java javac jar; \
    fi

# ── Upstream release binaries ────────────────────────────────────
# Wolfi packages cannot supply shellcheck, cargo-deny, mise, promtool or
# mimirtool (Wolfi has no mimirtool and its newest prometheus is older than the
# pinned release). All install from pinned upstream release archives with
# per-architecture SHA-256 checks in their own stages, so refreshing a version
# rebuilds only that stage and the final copy. The cargo-deny stage leaves /out
# empty when Rust is off; the mise stage leaves /out empty when MISE_TOOL is
# off; the observability stage leaves /out empty when OBSERVABILITY_TOOLCHAIN
# is off; the go-cache-daemon stage leaves /out empty when GO_CACHE_DAEMON is
# off.
FROM base AS install-shellcheck
ARG SHELLCHECK_VERSION=0.12.0
RUN set -eu; \
    case "$(uname -m)" in \
      x86_64) arch=x86_64; sha=11b3672390576d2dc9d7172d52d51a90f917100b07e0f840a1a96bcc6bc9294e ;; \
      aarch64) arch=aarch64; sha=67c620344c90f87fe229844d537bc45499c9e6bb93efeb136d0ccf05b6f51aed ;; \
      *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
    esac; \
    archive="/tmp/shellcheck-v${SHELLCHECK_VERSION}.linux.${arch}.tar.gz"; \
    curl -fsSL -o "$archive" \
      "https://github.com/koalaman/shellcheck/releases/download/v${SHELLCHECK_VERSION}/shellcheck-v${SHELLCHECK_VERSION}.linux.${arch}.tar.gz"; \
    printf '%s  %s\n' "$sha" "$archive" | sha256sum -c -; \
    mkdir -p /out/usr/local/bin; \
    tar -xzf "$archive" -C /tmp; \
    install -m 0755 "/tmp/shellcheck-v${SHELLCHECK_VERSION}/shellcheck" /out/usr/local/bin/shellcheck; \
    rm -rf "$archive" "/tmp/shellcheck-v${SHELLCHECK_VERSION}"

# The mise tool stage. Its upstream release is a large Linux glibc binary
# (about 150 MB stripped), so mise is optional and switched by MISE_TOOL in
# config/.env (yes, auto, or no); the stage leaves /out empty when it is off:
# unlike the language toolchains there is no stub, because its absence is not
# an error the user must fix. Like the Slack CLI stage, an upgrade is one
# commit: the version lives in TOOLCHAIN_MISE_VERSION in bin/lib/toolchains.sh,
# and the two hashes here must match that release's SHASUMS256.txt;
# test/test-toolchains.sh asserts both pins. The resolved version arrives as
# the MISE_VERSION build arg.
FROM base AS install-mise
ARG MISE_VERSION=""
RUN set -eu; \
    mkdir -p /out/usr/local/bin; \
    if [ -n "$MISE_VERSION" ]; then \
      case "$(uname -m)" in \
        x86_64) arch=x64; sha=05e5e54d05d5babc491f7eae3173a55d73a17101c0391d0d9102b09578db1119 ;; \
        aarch64) arch=arm64; sha=a80d4acd501f0e48daee4d6575d77fbcc73148d6fbef2f95d2c4777e3f13cc57 ;; \
        *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
      esac; \
      archive="/tmp/mise-v${MISE_VERSION}-linux-${arch}.tar.gz"; \
      curl -fsSL -o "$archive" \
        "https://github.com/jdx/mise/releases/download/v${MISE_VERSION}/mise-v${MISE_VERSION}-linux-${arch}.tar.gz"; \
      printf '%s  %s\n' "$sha" "$archive" | sha256sum -c -; \
      tar -xzf "$archive" -C /tmp; \
      install -m 0755 /tmp/mise/bin/mise /out/usr/local/bin/mise; \
      strip --strip-unneeded /out/usr/local/bin/mise; \
      /out/usr/local/bin/mise --version; \
      rm -rf "$archive" /tmp/mise; \
    fi

FROM base AS install-cargo-deny
ARG CARGO_DENY_VERSION=0.22.3
ARG RUST_VERSION=""
RUN set -eu; \
    mkdir -p /out/usr/local/bin; \
    if [ -n "$RUST_VERSION" ]; then \
      case "$(uname -m)" in \
        x86_64) arch=x86_64; sha=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c ;; \
        aarch64) arch=aarch64; sha=7058ed596d0c395c793f8b9da2a5f9c1701bcf80988bead0e3774b30fc15b68d ;; \
        *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
      esac; \
      dir="cargo-deny-${CARGO_DENY_VERSION}-${arch}-unknown-linux-musl"; \
      archive="/tmp/${dir}.tar.gz"; \
      curl -fsSL -o "$archive" \
        "https://github.com/EmbarkStudios/cargo-deny/releases/download/${CARGO_DENY_VERSION}/${dir}.tar.gz"; \
      printf '%s  %s\n' "$sha" "$archive" | sha256sum -c -; \
      tar -xzf "$archive" -C /tmp; \
      install -m 0755 "/tmp/${dir}/cargo-deny" /out/usr/local/bin/cargo-deny; \
      rm -rf "$archive" "/tmp/${dir}"; \
    fi

# The Slack CLI tool stage. The official release is a Linux glibc build, so a
# host slackcli (macOS or musl) cannot stand in for it; the image instead
# downloads the release for the image architecture from the pinned version and
# checks it against the per-architecture SHA-256 from that release's
# checksums.txt, like shellcheck and cargo-deny. The stage leaves /out empty
# when the tool is off: unlike the language toolchains there is no stub,
# because nothing shadows a host slackcli and its absence is not an error the
# user must fix. An upgrade is one commit: the version lives in
# TOOLCHAIN_SLACKCLI_VERSION in bin/lib/toolchains.sh, and the two hashes here
# must match that release's checksums.txt; test/test-toolchains.sh asserts both
# pins. The resolved version arrives as the SLACKCLI_VERSION build arg.
FROM base AS install-slackcli
ARG SLACKCLI_VERSION=""
RUN set -eu; \
    mkdir -p /out/usr/local/bin; \
    if [ -n "$SLACKCLI_VERSION" ]; then \
      case "$(uname -m)" in \
        x86_64) name=slackcli-linux; sha=1fce767ed70021732c7384cba85995850a076d7b09b8597b9cee553107e82b25 ;; \
        aarch64) name=slackcli-linux-arm64; sha=b0561a36b1e1a76e0f2b709bc21ca86f9ad82ebb5f033986fa85816fb9973f03 ;; \
        *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
      esac; \
      binary="/tmp/${name}"; \
      curl -fsSL -o "$binary" \
        "https://github.com/shaharia-lab/slackcli/releases/download/v${SLACKCLI_VERSION}/${name}"; \
      printf '%s  %s\n' "$sha" "$binary" | sha256sum -c -; \
      install -m 0755 "$binary" /out/usr/local/bin/slackcli; \
      rm -f "$binary"; \
      /out/usr/local/bin/slackcli --version; \
    fi

# The observability toolchain stage: promtool and mimirtool install from pinned
# upstream releases because Wolfi has no mimirtool package and its newest
# prometheus is older than the promtool release here. Both download with
# per-architecture SHA-256 checks, so a mismatch fails the build; the stage
# runs both version commands to prove the binaries run, and leaves /out empty
# when OBSERVABILITY_TOOLCHAIN is off.
FROM base AS install-observability
ARG OBSERVABILITY_TOOLCHAIN=""
ARG PROMTOOL_VERSION=3.15.1
ARG MIMIRTOOL_VERSION=3.2.8
RUN set -eu; \
    mkdir -p /out/usr/local/bin; \
    if [ "$OBSERVABILITY_TOOLCHAIN" = yes ]; then \
      case "$(uname -m)" in \
        x86_64) arch=amd64; prom_sha=6a726885328ad9efebbf36e876ce2fb6225468a71fd1e7ce3ba666d5f4d97a84; mimir_sha=a283d0ab10b9b14c42206c109ebf621c1606f9d3ce0b788742a5b7284f8e0beb ;; \
        aarch64) arch=arm64; prom_sha=ceb6d21493c37ca0b4513b147642797c68cf39a0f50a444d50e1e80c74f21b26; mimir_sha=15e99a8ddd7f853cc179ebb822553756dd64c17a2f93fa9336a807dd70f50148 ;; \
        *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
      esac; \
      prom_archive="/tmp/prometheus-${PROMTOOL_VERSION}.linux-${arch}.tar.gz"; \
      curl -fsSL -o "$prom_archive" \
        "https://github.com/prometheus/prometheus/releases/download/v${PROMTOOL_VERSION}/prometheus-${PROMTOOL_VERSION}.linux-${arch}.tar.gz"; \
      printf '%s  %s\n' "$prom_sha" "$prom_archive" | sha256sum -c -; \
      prom_dir="prometheus-${PROMTOOL_VERSION}.linux-${arch}"; \
      tar -xzf "$prom_archive" -C /tmp; \
      install -m 0755 "/tmp/${prom_dir}/promtool" /out/usr/local/bin/promtool; \
      rm -rf "$prom_archive" "/tmp/${prom_dir}"; \
      mimir_binary="/tmp/mimirtool-linux-${arch}"; \
      curl -fsSL -o "$mimir_binary" \
        "https://github.com/grafana/mimir/releases/download/mimir-${MIMIRTOOL_VERSION}/mimirtool-linux-${arch}"; \
      printf '%s  %s\n' "$mimir_sha" "$mimir_binary" | sha256sum -c -; \
      install -m 0755 "$mimir_binary" /out/usr/local/bin/mimirtool; \
      rm -f "$mimir_binary"; \
      /out/usr/local/bin/promtool --version; \
      /out/usr/local/bin/mimirtool version; \
    fi

# The Go build cache daemon stage. Only Cargo.toml, Cargo.lock and src/ are
# copied, so a local tests/ or target/ never reaches the build, and the crate
# uses the standard library only, so it builds offline. With GO_CACHE_DAEMON off
# /out stays empty. With yes and Rust off the stage has no cargo, and it says so
# itself rather than failing on the stub cargo. See docs/setup.md and
# docs/go-cache-daemon-spec.md.
FROM base AS build-go-cache-daemon
ARG GO_CACHE_DAEMON=""
COPY --from=install-rust /out/ /
COPY go-cache-daemon/Cargo.toml go-cache-daemon/Cargo.lock /src/go-cache-daemon/
COPY go-cache-daemon/src/ /src/go-cache-daemon/src/
RUN set -eu; \
    mkdir -p /out/usr/local/bin; \
    if [ "$GO_CACHE_DAEMON" = yes ]; then \
      if [ ! -x /usr/local/cargo/bin/cargo ]; then \
        echo "GO_CACHE_DAEMON=yes needs the Rust toolchain in the image; enable RUST_TOOLCHAIN in config/.env" >&2; \
        exit 1; \
      fi; \
      env RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo \
        CARGO_TARGET_DIR=/tmp/go-cache-daemon-target \
        /usr/local/cargo/bin/cargo build --release --locked --offline \
          --manifest-path /src/go-cache-daemon/Cargo.toml; \
      install -m 0755 /tmp/go-cache-daemon-target/release/go-cache-daemon /out/usr/local/bin/go-cache-daemon; \
      rm -rf /tmp/go-cache-daemon-target /src/go-cache-daemon; \
    fi

# ── Harness installs ─────────────────────────────────────────────
# Each harness installs in its own stage, keyed by its own <NAME>_REFRESH arg.
# The launcher sets that arg to the harness's latest upstream version (or, when
# it cannot be resolved, to the shared refresh token), so a harness reinstalls
# only when its own key or pin changes. Layers within one stage chain, so
# separate stages are what keep one harness's update from reinstalling the
# others. npm harnesses install under a private prefix and the final stage
# merges the prefixes into /usr/local.

FROM base AS install-opencode
ARG OPENCODE_VERSION=""
ARG OPENCODE_REFRESH=""
# npm 12 on Wolfi blocks lifecycle scripts unless allowlisted.
RUN if [ -n "$OPENCODE_VERSION" ]; then \
      npm install -g --prefix /opt/harness-prefix/opencode --allow-scripts=opencode-ai "opencode-ai@${OPENCODE_VERSION}"; \
    else \
      npm install -g --prefix /opt/harness-prefix/opencode --allow-scripts=opencode-ai opencode-ai; \
    fi \
    && rm -rf /root/.npm \
    # npm installs every libc and CPU variant; only the one postinstall linked to bin/opencode.exe runs.
    && opencode_package=/opt/harness-prefix/opencode/lib/node_modules/opencode-ai \
    && for platform_package in "$opencode_package"/node_modules/opencode-*; do \
         [ "$platform_package/bin/opencode" -ef "$opencode_package/bin/opencode.exe" ] \
           || rm -rf "$platform_package"; \
       done \
    && find "$opencode_package" -type f -name '*.map' -delete \
    && /opt/harness-prefix/opencode/bin/opencode --version

# Vibe verifies TLS against the certifi bundle in its own environment, which
# only changes when Vibe's dependencies do. Use the OS store instead, which the
# package upgrade keeps current.
FROM base AS install-vibe
ARG VIBE_VERSION=""
ARG VIBE_REFRESH=""
ENV UV_TOOL_DIR=/opt/uv-tools
ENV UV_TOOL_BIN_DIR=/opt/harness-prefix/vibe/bin
ENV VIBE_ENABLE_SYSTEM_TRUST_STORE=true
# Some releases publish only glibc wheels. Refusing to build mistral-vibe from
# source makes uv pick the newest release that installs instead of failing on
# a missing Rust toolchain.
RUN if [ -n "$VIBE_VERSION" ]; then \
      uv tool install --no-cache --no-build-package mistral-vibe "mistral-vibe==${VIBE_VERSION}"; \
    else \
      uv tool install --no-cache --no-build-package mistral-vibe mistral-vibe; \
    fi \
    && chmod -R a+rX /opt/uv-tools \
    && gosu "${HOST_USER}" /opt/harness-prefix/vibe/bin/vibe --version

FROM base AS install-pi
ARG PI_VERSION=""
ARG PI_REFRESH=""
RUN if [ -n "$PI_VERSION" ]; then \
      npm install -g --ignore-scripts --prefix /opt/harness-prefix/pi "@earendil-works/pi-coding-agent@${PI_VERSION}"; \
    else \
      npm install -g --ignore-scripts --prefix /opt/harness-prefix/pi @earendil-works/pi-coding-agent; \
    fi \
    && rm -rf /root/.npm \
    # Older pi releases shrinkwrap esbuild for every platform; only this one
    # runs. Newer releases no longer ship esbuild at all, so skip the prune.
    && pi_package=/opt/harness-prefix/pi/lib/node_modules/@earendil-works/pi-coding-agent \
    # Source maps and dependency docs and tests are not runtime input; pi's own
    # docs/ and examples/ are read at runtime by its system prompt and auth guidance.
    && find "$pi_package" -type f -name '*.map' -delete \
    && rm -rf \
         "$pi_package/node_modules/undici/docs" \
         "$pi_package/node_modules/gaxios/build/cjs/test" \
         "$pi_package/node_modules/gaxios/build/esm/test" \
         "$pi_package/node_modules/isexe/test" \
         "$pi_package/node_modules/proper-lockfile/node_modules/retry/test" \
    && if [ -d "$pi_package/node_modules/@protobufjs" ]; then \
         find "$pi_package/node_modules/@protobufjs" -mindepth 2 -maxdepth 2 -type d -name tests -exec rm -rf {} +; \
       fi \
    && if [ -d "$pi_package/node_modules/@esbuild" ]; then \
         esbuild_platform=$(node -p 'process.platform + "-" + process.arch') \
         && test -d "$pi_package/node_modules/@esbuild/$esbuild_platform" \
         && find "$pi_package/node_modules/@esbuild" -mindepth 1 -maxdepth 1 ! -name "$esbuild_platform" -exec rm -rf {} + \
         && (cd "$pi_package" && node -e 'require("esbuild").transformSync("let ok = true")'); \
       fi \
    && /opt/harness-prefix/pi/bin/pi --version

FROM base AS install-codex
ARG CODEX_VERSION=""
ARG CODEX_REFRESH=""
RUN if [ -n "$CODEX_VERSION" ]; then \
      npm install -g --prefix /opt/harness-prefix/codex "@openai/codex@${CODEX_VERSION}"; \
    else \
      npm install -g --prefix /opt/harness-prefix/codex @openai/codex; \
    fi \
    && rm -rf /root/.npm \
    && find /opt/harness-prefix/codex/lib/node_modules -type f -name '*.map' -delete \
    && voice_host=$(find /opt/harness-prefix/codex/lib/node_modules -type f -name codex-voice-host -print -quit) \
    && if [ -n "$voice_host" ]; then strip --strip-unneeded "$voice_host"; fi \
    && vendored_rg=$(find /opt/harness-prefix/codex/lib/node_modules -type f -path '*/codex-path/rg' -print -quit) \
    && test -n "$vendored_rg" \
    && ln -sf /usr/bin/rg "$vendored_rg" \
    && "$vendored_rg" --version

# install.sh with no argument installs the `latest` release, which is the value
# CC_REFRESH is keyed on (see harness-versions.sh).
FROM base AS install-claude
ARG CC_VERSION=""
ARG CC_REFRESH=""
USER ${HOST_USER}
RUN curl -fsSL https://claude.ai/install.sh | bash \
    && if [ -n "$CC_VERSION" ]; then \
         "${HOME}/.local/bin/claude" update --target "$CC_VERSION"; \
       fi

# The Antigravity CLI is a closed Google binary distributed as a tarball from
# Google Cloud Storage, not a package registry; Google's auto-updater manifest
# for each architecture carries the current version, tarball URL and sha512
# digest. The stage fetches and validates that manifest at build time and fails
# closed on a malformed URL, digest or version, or when AGY_VERSION disagrees
# with the manifest. The digest and URL share one manifest, so verification
# catches corruption but does not independently vouch for the release. When the
# manifest cannot be fetched or parsed after a bounded retry, the stage falls
# back to the pinned release below with a warning only when AGY_REFRESH allows
# it (see scripts/agy-fallback-allowed.sh). The official install script puts the
# binary in $HOME/.local/bin, where the CLI's background self-update could later
# shadow an image-installed copy on PATH (see docs/agy.md); this stage installs
# it root-owned under /usr/local/bin.
# ── Antigravity CLI ──────────────────────────────────────────────
FROM base AS install-agy
ARG AGY_VERSION=""
ARG AGY_REFRESH=""
COPY scripts/agy-fallback-allowed.sh /tmp/
RUN set -eu; \
    pin_version=1.6.3; \
    case "$(uname -m)" in \
      x86_64) manifest_arch=linux_amd64; pin_url="https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.3-6436761342181376/linux-x64/cli_linux_x64.tar.gz"; pin_sha=f54007ef7aaafea36535459780c4450f86bf37c402503a87d880363645400eab63fda19fcf2deb55e451bbf901968ece1590e648a91e43be3ac072314ce1104f ;; \
      aarch64) manifest_arch=linux_arm64; pin_url="https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.3-6436761342181376/linux-arm/cli_linux_arm64.tar.gz"; pin_sha=2dfabab22d081f94d9b6abfddd2a06dc2afacbd64fc13889d128f644c1cdc1742db510351c38925a12d1f5da2c7c9bab5ce88f938df62517d8205e4e25b741a6 ;; \
      *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
    esac; \
    manifest_url="https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/${manifest_arch}.json"; \
    version=""; tarball_url=""; sha512=""; parsed=""; attempt=1; \
    while [ "$attempt" -le 3 ]; do \
      manifest=$(curl -fsS --max-time 10 "$manifest_url" 2>/dev/null || true); \
      parsed=""; \
      if [ -n "$manifest" ]; then \
        parsed=$(printf '%s' "$manifest" | python3 -c 'import json, sys; d = json.load(sys.stdin); print("ok"); [print(d[k]) for k in ("version", "url", "sha512")]' 2>/dev/null || true); \
      fi; \
      if [ -n "$parsed" ]; then \
        version=$(printf '%s\n' "$parsed" | sed -n '2p'); \
        tarball_url=$(printf '%s\n' "$parsed" | sed -n '3p'); \
        sha512=$(printf '%s\n' "$parsed" | sed -n '4p'); \
        break; \
      fi; \
      attempt=$((attempt + 1)); \
      if [ "$attempt" -le 3 ]; then sleep 2; fi; \
    done; \
    if [ -z "$parsed" ]; then \
      if ! sh /tmp/agy-fallback-allowed.sh "$AGY_REFRESH" "$pin_version"; then \
        echo "the Antigravity CLI manifest could not be fetched or parsed and AGY_REFRESH=${AGY_REFRESH} requires a release other than the pinned ${pin_version}; refusing to fall back." >&2; exit 1; \
      fi; \
      version="$pin_version"; tarball_url="$pin_url"; sha512="$pin_sha"; \
      echo "Warning: could not fetch or parse the Antigravity CLI release manifest; falling back to pinned version ${version}." >&2; \
    else \
      printf '%s' "$version" | grep -Eq '^[0-9]+([.][0-9]+)+$' || { echo "invalid Antigravity CLI manifest version: ${version}" >&2; exit 1; }; \
      case "$tarball_url" in *..*) echo "invalid Antigravity CLI manifest URL: ${tarball_url}" >&2; exit 1 ;; https://storage.googleapis.com/antigravity-public/antigravity-cli/*) ;; *) echo "invalid Antigravity CLI manifest URL: ${tarball_url}" >&2; exit 1 ;; esac; \
      printf '%s' "$sha512" | grep -Eq '^[0-9a-f]{128}$' || { echo "invalid Antigravity CLI manifest sha512" >&2; exit 1; }; \
    fi; \
    if [ -n "$AGY_VERSION" ] && [ "$AGY_VERSION" != "$version" ]; then \
      echo "the Antigravity CLI manifest version ${version} does not match AGY_VERSION=${AGY_VERSION}" >&2; exit 1; \
    fi; \
    archive=/tmp/agy.tar.gz; \
    curl -fsSL -o "$archive" "$tarball_url"; \
    printf '%s  %s\n' "$sha512" "$archive" | sha512sum -c -; \
    mkdir -p /out/usr/local/bin; \
    tar -xzf "$archive" -C /tmp antigravity; \
    install -m 0755 /tmp/antigravity /out/usr/local/bin/agy; \
    rm -rf "$archive" /tmp/antigravity; \
    /out/usr/local/bin/agy --version | grep -Fq "$version" || { echo "the installed agy does not report version ${version}" >&2; exit 1; }

# ── Final image ──────────────────────────────────────────────────
FROM base
COPY --from=install-go /out/ /
COPY --from=install-rust /out/ /
COPY --from=install-shellcheck /out/ /
COPY --from=install-mise /out/ /
COPY --from=install-cargo-deny /out/ /
COPY --from=install-slackcli /out/ /
COPY --from=install-observability /out/ /
COPY --from=build-go-cache-daemon /out/ /
# The global puppeteer-core lands in /out/usr/local/lib/node_modules; COPY of a
# directory merges, so the global modules from `base` (typescript, pyright and
# any EXTRA_NPM_PACKAGES) are preserved, not replaced.
COPY --from=install-browser /out/ /
# The Java toolchain comes as Wolfi packages: openjdk-<major> and its
# default-jdk meta package, so java, javac and jar all resolve, about 260 MB
# when on. The off-state stubs from install-java live in /usr/local/bin, ahead
# of /usr/bin in PATH, so they are removed here before the real binaries land
# in /usr/bin. JAVA_HOME comes from the compose file, set only when the
# toolchain is on, so a JDK installed through EXTRA_PACKAGES is not hidden
# behind a dangling variable.
COPY --from=install-java /out/ /
ARG JAVA_VERSION=""
RUN if [ -n "$JAVA_VERSION" ]; then \
      rm -f /usr/local/bin/java /usr/local/bin/javac /usr/local/bin/jar; \
      apk add --no-cache "openjdk-${JAVA_VERSION}" "openjdk-${JAVA_VERSION}-default-jdk" \
        && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages "openjdk-${JAVA_VERSION}" "openjdk-${JAVA_VERSION}-default-jdk" \
        && java -version >/dev/null && javac -version >/dev/null \
        && mkdir -p /tmp/jar-smoke && touch /tmp/jar-smoke/Sentinel.txt \
        && jar cf /tmp/jar-smoke/smoke.jar -C /tmp/jar-smoke Sentinel.txt && rm -rf /tmp/jar-smoke \
        && javac_real=$(readlink -f "$(command -v javac)") \
        && ln -sfn "$(dirname "$(dirname "$javac_real")")" /usr/lib/jvm/harness-docker-java \
        && test -f /usr/lib/jvm/harness-docker-java/release; \
    fi
# golangci-lint comes from Wolfi when Go is on: Wolfi builds it with the
# newest Go, so it can analyse modules of every older Go release, while a
# linter built with an older Go fails on newer standard-library export data.
ARG GO_VERSION=""
RUN if [ -n "$GO_VERSION" ]; then apk add --no-cache golangci-lint && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages golangci-lint && command -v golangci-lint >/dev/null || { echo "missing golangci-lint" >&2; exit 1; }; fi
# With Rust on, the image adds cargo-audit, cmake, perl and sccache from Wolfi,
# which ship prebuilt binaries and do not depend on Wolfi's own rust or cargo,
# so they never shadow the rustup toolchain. cargo-deny comes from its pinned
# upstream stage because Wolfi has no package for it. perl is there for build
# scripts such as openssl-src that run perl's Configure.
ARG RUST_VERSION=""
RUN if [ -n "$RUST_VERSION" ]; then apk add --no-cache cargo-audit cmake perl sccache && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages cargo-audit cmake perl sccache; fi
ENV RUSTUP_HOME=/usr/local/rustup
# The browser/E2E toolchain comes as Wolfi packages: headless Chromium with
# software GL (SwiftShader is bundled in the chromium package), fonts covering
# Latin/Greek/Cyrillic (font-noto-sans-variable), CJK (font-wqy-microhei) and
# emoji (font-noto-emoji) so rendered text is not tofu, and the ffmpeg CLI for
# media checks; chromium already pulls the libav libraries. The driver
# environment variables are added to the
# container by the controller's compose override, only when the toolchain is
# on: an always-set but empty PUPPETEER_EXECUTABLE_PATH would override a
# project's own .puppeteerrc, so with the toolchain off the image sets none of
# them. Playwright selects the system Chromium through `executablePath` because
# it has no executable-path variable of its own (see docs/setup.md).
ARG E2E_BROWSER_TOOLCHAIN=""
ENV E2E_BROWSER_TOOLCHAIN="${E2E_BROWSER_TOOLCHAIN}"
RUN if [ "$E2E_BROWSER_TOOLCHAIN" = yes ]; then apk add --no-cache chromium font-noto-sans-variable font-wqy-microhei font-noto-emoji ffmpeg && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages chromium font-noto-sans-variable font-wqy-microhei font-noto-emoji ffmpeg; fi
# The security audit toolchain installs vulnerability and secret scanners for
# security audits; it is opt-in because the six packages add about 420 MiB.
# govulncheck, osv-scanner and trivy download vulnerability data from public
# endpoints at run time, and trivy keeps its database in its default cache
# (~/.cache/trivy), which the image does not mount.
ARG SECURITY_TOOLCHAIN=""
ENV SECURITY_TOOLCHAIN="${SECURITY_TOOLCHAIN}"
RUN if [ "$SECURITY_TOOLCHAIN" = yes ]; then apk add --no-cache govulncheck gitleaks trivy zizmor actionlint osv-scanner && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh packages govulncheck gitleaks trivy zizmor actionlint osv-scanner; fi
# The observability toolchain installs promtool and mimirtool from pinned
# upstream releases in the install-observability stage; it is opt-in because
# the two binaries add about 190 MB (about 180 MiB) on arm64.
ARG OBSERVABILITY_TOOLCHAIN=""
ENV OBSERVABILITY_TOOLCHAIN="${OBSERVABILITY_TOOLCHAIN}"
COPY --from=install-opencode /opt/harness-prefix/opencode/ /usr/local/
COPY --from=install-pi /opt/harness-prefix/pi/ /usr/local/
COPY --from=install-codex /opt/harness-prefix/codex/ /usr/local/
COPY --from=install-vibe /opt/uv-tools/ /opt/uv-tools/
COPY --from=install-vibe /opt/harness-prefix/vibe/bin/ /usr/local/bin/
COPY --from=install-claude --chown=${HOST_UID}:${HOST_UID} ${HOST_HOME}/.local/ ${HOST_HOME}/.local/
COPY --from=install-agy /out/ /
# Testcontainers' Ryuk cleanup container needs the Docker socket bind-mounted,
# which the filter proxy strips from container-create requests by design, so
# Ryuk would start without its socket and fail. Disabling Ryuk leaves a crashed
# test run's containers behind; docs/security.md documents the cleanup.
ENV TESTCONTAINERS_RYUK_DISABLED=true
ENV OPENCODE_DISABLE_AUTOUPDATE=1
# The Antigravity CLI's background auto-updater would otherwise install a newer
# release into a user-writable PATH directory; the image installs the CLI
# under /usr/local/bin instead. From 1.6.3 the CLI honours 1 and on as well,
# but exactly true disables it on every version that knows the variable.
ENV AGY_CLI_DISABLE_AUTO_UPDATE=true
# File token storage keeps the CLI's login token in the mounted ~/.gemini
# instead of an OS keyring, so a login made in the container survives
# rebuilds (see docs/agy.md).
ENV AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1
ENV UV_TOOL_DIR=/opt/uv-tools
ENV UV_TOOL_BIN_DIR=/usr/local/bin
ENV VIBE_ENABLE_SYSTEM_TRUST_STORE=true
# The image pins Claude Code; a rebuild updates it. DISABLE_AUTOUPDATER also
# stops Claude Code's background plugin update, so marketplaces that opt into
# auto-update would otherwise stay at the version installed last;
# FORCE_AUTOUPDATE_PLUGINS keeps that plugin update on.
ENV DISABLE_AUTOUPDATER=1
ENV FORCE_AUTOUPDATE_PLUGINS=1
ARG VIBE_VERSION=""

# ── Wolfi package updates ───────────────────────────────────────
# `apk add` does not upgrade a package that a cached layer above already holds,
# so trust-store and other security fixes would otherwise wait for a --no-cache
# build. HARNESS_REFRESH changes at most once a day, on `rebuild --refresh`, and
# on --no-cache. The upgrade sits after the harness installs so that it never
# invalidates them; later layers are small. Re-run the prune script in the same
# layer, scoped to upgraded packages, because they can re-add debug symbols and
# docs without copying unchanged lower-layer files.
ARG HARNESS_REFRESH=""
RUN apk upgrade --no-cache >/tmp/apk-upgrade.log 2>&1 || { cat /tmp/apk-upgrade.log; exit 1; }; \
    cat /tmp/apk-upgrade.log && sh /usr/local/lib/harness-docker/prune-wolfi-image.sh upgrade /tmp/apk-upgrade.log && \
    rm -f /tmp/apk-upgrade.log

# vibe.latest is recorded only for unpinned builds: there, resolving an older
# release shows the newer one is not installable on this image.
# agy.latest normally never appears because the install tracks the manifest; it
# records a newer upstream release when that stage fell back to its pin.
RUN set -eu; \
    mkdir -p /opt/harness-docker; \
    manifest=/opt/harness-docker/harness-versions; \
    : > "$manifest"; \
    capture_version() { \
      name="$1"; \
      shift; \
      output=$("$@" 2>/dev/null || true); \
      version=$(printf '%s\n' "$output" | sed -nE 's/^[^0-9]*([0-9]+([.][0-9]+)+[^[:space:]]*).*/\1/p' | head -n 1); \
      [ -n "$version" ] || version=unknown; \
      printf '%s=%s\n' "$name" "$version" >> "$manifest"; \
    }; \
    capture_version claude gosu "${HOST_USER}" env HOME="${HOST_HOME}" "${HOST_HOME}/.local/bin/claude" --version; \
    capture_version codex codex --version; \
    capture_version pi pi --version; \
    capture_version vibe gosu "${HOST_USER}" env HOME="${HOST_HOME}" vibe --version; \
    capture_version opencode opencode --version; \
    capture_version agy /usr/local/bin/agy --version; \
    vibe_installed=$(uv tool list 2>/dev/null | sed -n 's/^mistral-vibe v//p' | head -n 1); \
    vibe_latest=$(curl -fsS --max-time 10 https://pypi.org/pypi/mistral-vibe/json 2>/dev/null \
      | python3 -c 'import json, sys; print(json.load(sys.stdin)["info"]["version"])' 2>/dev/null || true); \
    if [ -z "$VIBE_VERSION" ] && [ -n "$vibe_installed" ] && [ -n "$vibe_latest" ] \
      && [ "$vibe_installed" != "$vibe_latest" ]; then \
      printf 'vibe.latest=%s\n' "$vibe_latest" >> "$manifest"; \
    fi; \
    agy_installed=$(sed -n 's/^agy=//p' "$manifest"); \
    case "$(uname -m)" in \
      x86_64) agy_manifest=linux_amd64 ;; \
      aarch64) agy_manifest=linux_arm64 ;; \
      *) agy_manifest= ;; \
    esac; \
    agy_latest=$(curl -fsS --max-time 10 "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/${agy_manifest}.json" 2>/dev/null \
      | python3 -c 'import json, sys; print(json.load(sys.stdin)["version"])' 2>/dev/null || true); \
    if [ -n "$agy_installed" ] && [ "$agy_installed" != unknown ] && [ -n "$agy_latest" ] \
      && [ "$agy_installed" != "$agy_latest" ]; then \
      printf 'agy.latest=%s\n' "$agy_latest" >> "$manifest"; \
    fi

ARG VERSION=""
LABEL org.opencontainers.image.version="$VERSION"

# ── Environment markers ───────────────────────────────────────────
RUN touch /this-is-claude-docker-env \
          /this-is-codex-docker-env \
          /this-is-pi-docker-env \
          /this-is-vibe-docker-env \
          /this-is-opencode-docker-env \
          /this-is-agy-docker-env \
          /this-is-harness-docker-env

# ── Security wrappers (replace real binaries) ─────────────────────
RUN mkdir -p /usr/libexec/git-real    && mv /usr/bin/git    /usr/libexec/git-real/git \
 && mkdir -p /usr/libexec/docker-real && mv /usr/bin/docker /usr/libexec/docker-real/docker
COPY scripts/git-wrapper.sh    /usr/bin/git
COPY scripts/docker-wrapper.sh /usr/bin/docker
COPY scripts/harness-session.sh /usr/local/bin/harness-session
COPY scripts/entrypoint.sh     /usr/local/bin/entrypoint.sh
# Kept beside entrypoint.sh so an edit to the seed does not invalidate the
# shared lower layers the earlier stages build on.
COPY scripts/rustup-seed.sh    /usr/local/lib/harness-docker/rustup-seed.sh
# Kept beside the seed so an edit to the trim hook also does not invalidate the
# shared lower layers.
COPY scripts/go-cache-entrypoint.sh /usr/local/lib/harness-docker/go-cache-entrypoint.sh
# Kept beside the trim hook so an edit to the daemon hook does not invalidate
# the shared lower layers either.
COPY scripts/go-cache-daemon-entrypoint.sh /usr/local/lib/harness-docker/go-cache-daemon-entrypoint.sh
COPY scripts/go-cache-trim.sh  /usr/local/bin/go-cache-trim
COPY docker/gitignore-global   /etc/gitignore_global
COPY docker/gitconfig-system   /etc/gitconfig
COPY scripts/profile-path.sh   /etc/profile.d/harness-path.sh
# Git's local transport spawns helpers such as git-upload-pack by argv[0]
# dispatch through /usr/libexec/git-core, and the /usr/bin/git-* transport
# aliases symlink to it as well. Those entries were symlinks to /usr/bin/git,
# which is now the push-guard wrapper; its `exec "$GIT_REAL" "$@"` loses
# argv[0], breaking local fetch, clone and ls-remote. Point every git-core
# entry and every /usr/bin/git-* symlink except `git` and `git-push` at the
# real binary. /usr/bin/git and git-core/git stay on the wrapper so Git's
# exec-path lookups from hooks, `!` aliases and script subcommands still hit
# the guard, and git-core/git-push becomes a shim running `/usr/bin/git push`
# so dashed pushes stay guarded too.
# Tradeoff: the remaining bypass is a direct call to git-real or a plumbing
# helper (including the repointed transport helpers), the same exposure the
# explicitly named git-real binary already has; server-side branch protection
# remains authoritative.
RUN for link in $(find /usr/libexec/git-core -mindepth 1 -maxdepth 1 -type l); do \
      name=$(basename "$link"); \
      if [ "$name" != git ] && [ "$name" != git-push ] \
          && [ "$(readlink -f "$link")" = /usr/bin/git ]; then \
        rm -f "$link" && ln -s /usr/libexec/git-real/git "$link"; \
      fi; \
    done \
 && for link in $(find /usr/bin -mindepth 1 -maxdepth 1 -type l -name 'git-*'); do \
      if [ "$(readlink -f "$link")" = /usr/bin/git ]; then \
        rm -f "$link" && ln -s /usr/libexec/git-real/git "$link"; \
      fi; \
    done \
 && rm -f /usr/libexec/git-core/git-push \
 && printf '%s\n' '#!/bin/sh' 'exec /usr/bin/git push "$@"' \
      > /usr/libexec/git-core/git-push \
 && chown 0:0 /usr/libexec/git-core/git-push \
 && chmod 0755 /usr/libexec/git-core/git-push \
 && test -L /usr/libexec/git-core/git \
 && [ "$(readlink -f /usr/libexec/git-core/git)" = /usr/bin/git ] \
 && [ ! -L /usr/bin/git ] && [ -x /usr/bin/git ] \
 && grep -q '^GIT_REAL=' /usr/bin/git \
 && test -f /usr/libexec/git-core/git-push \
 && [ ! -L /usr/libexec/git-core/git-push ] \
 && [ "$(stat -c '%u %a' /usr/libexec/git-core/git-push)" = '0 755' ] \
 && [ "$(sed -n 1p /usr/libexec/git-core/git-push)" = '#!/bin/sh' ] \
 && [ "$(sed -n 2p /usr/libexec/git-core/git-push)" = 'exec /usr/bin/git push "$@"' ] \
 && [ "$(grep -c '' /usr/libexec/git-core/git-push)" -eq 2 ] \
 && for link in $(find /usr/libexec/git-core -mindepth 1 -maxdepth 1 -type l); do \
      name=$(basename "$link"); \
      if [ "$name" != git ] && [ "$name" != git-push ] \
          && [ "$(readlink -f "$link")" = /usr/bin/git ]; then \
        echo "git-core entry still resolves to the push-guard wrapper: $link" >&2; \
        exit 1; \
      fi; \
    done \
 && for link in $(find /usr/bin -mindepth 1 -maxdepth 1 -type l -name 'git-*'); do \
      if [ "$(readlink -f "$link")" = /usr/bin/git ]; then \
        echo "/usr/bin git alias still resolves to the push-guard wrapper: $link" >&2; \
        exit 1; \
      fi; \
    done
# Regression checks: local ls-remote/clone and the /usr/bin transport helper
# must dispatch; the push guard must refuse every protected-branch push to
# the local bare repository /root/.outside.git — direct, through -C, a plain
# alias, a ! alias, !git-push and a pre-push hook — and print the guard's
# "blocked inside this container" message, which proves the guard (not the
# unreachable network) refused. A protected-branch push to a bare repository
# under /tmp is now exempt. The pre-push hook probes /root/.outside.git, so
# the /tmp exemption cannot turn the probe into a pass.
RUN t=$(mktemp -d) \
 && git init -q --bare /root/.outside.git \
 && git init -q "$t/src" \
 && git -C "$t/src" -c user.name=check -c user.email=check@example.invalid \
      commit -q --allow-empty -m init \
 && git ls-remote "$t/src" >/dev/null \
 && git clone -q "$t/src" "$t/clone" \
 && git-upload-pack --advertise-refs "$t/src" >/dev/null \
 && test -f "$t/clone/.git/HEAD" \
 && git init -q --bare "$t/remote.git" \
 && cd "$t/clone" \
 && if out="$(git push /root/.outside.git HEAD:refs/heads/master 2>&1)"; then \
      echo "push guard did not block a protected branch" >&2; exit 1; \
    elif ! printf '%s' "$out" | grep -q 'blocked inside this container'; then \
      echo "push guard refused for the wrong reason" >&2; \
      printf '%s\n' "$out" >&2; exit 1; \
    fi \
 && if out="$(git -C . push /root/.outside.git HEAD:refs/heads/master 2>&1)"; then \
      echo "push guard did not block a -C push" >&2; exit 1; \
    elif ! printf '%s' "$out" | grep -q 'blocked inside this container'; then \
      echo "push guard refused for the wrong reason" >&2; \
      printf '%s\n' "$out" >&2; exit 1; \
    fi \
 && if out="$(git -c alias.p=push p /root/.outside.git HEAD:refs/heads/master 2>&1)"; then \
      echo "push guard did not block a plain alias push" >&2; exit 1; \
    elif ! printf '%s' "$out" | grep -q 'blocked inside this container'; then \
      echo "push guard refused for the wrong reason" >&2; \
      printf '%s\n' "$out" >&2; exit 1; \
    fi \
 && if out="$(git -c alias.p='!git push' p /root/.outside.git HEAD:refs/heads/master 2>&1)"; then \
      echo "push guard did not block a ! alias push" >&2; exit 1; \
    elif ! printf '%s' "$out" | grep -q 'blocked inside this container'; then \
      echo "push guard refused for the wrong reason" >&2; \
      printf '%s\n' "$out" >&2; exit 1; \
    fi \
 && if out="$(git -c alias.p='!git-push' p /root/.outside.git HEAD:refs/heads/master 2>&1)"; then \
      echo "push guard did not block a !git-push alias" >&2; exit 1; \
    elif ! printf '%s' "$out" | grep -q 'blocked inside this container'; then \
      echo "push guard refused for the wrong reason" >&2; \
      printf '%s\n' "$out" >&2; exit 1; \
    fi \
 && printf '%s\n' \
      '#!/bin/sh' \
      'out=$(git push --no-verify /root/.outside.git HEAD:refs/heads/master 2>&1) || true' \
      'printf %s "$out" | grep -q "blocked inside this container" || {' \
      '  echo "push guard did not block a hook push" >&2' \
      '  exit 1' \
      '}' \
      'exit 0' \
      > "$t/clone/.git/hooks/pre-push" \
 && chmod +x "$t/clone/.git/hooks/pre-push" \
 && git push "$t/remote.git" HEAD:refs/heads/master >/dev/null \
 && test -n "$(git ls-remote --heads "$t/remote.git" refs/heads/master)" \
 && git push "$t/remote.git" HEAD:refs/heads/feature >/dev/null \
 && test -n "$(git ls-remote --heads "$t/remote.git" refs/heads/feature)" \
 && rm -rf "$t" /root/.outside.git
RUN chmod +x /usr/bin/git /usr/bin/docker /usr/local/bin/entrypoint.sh /usr/local/bin/go-cache-trim \
      /usr/local/bin/harness-session /etc/profile.d/harness-path.sh \
      /usr/local/lib/harness-docker/rustup-seed.sh \
      /usr/local/lib/harness-docker/go-cache-daemon-entrypoint.sh \
    && mkdir -p /usr/local/lib/harness-docker/guard-bin \
    && ln -sf /usr/bin/git /usr/local/lib/harness-docker/guard-bin/git \
    && ln -sf /usr/bin/docker /usr/local/lib/harness-docker/guard-bin/docker \
    && ln -sf harness-session /usr/local/bin/claude-session \
    && ln -sf harness-session /usr/local/bin/codex-session \
    && ln -sf harness-session /usr/local/bin/pi-session \
    && ln -sf harness-session /usr/local/bin/vibe-session \
    && ln -sf harness-session /usr/local/bin/opencode-session \
    && ln -sf harness-session /usr/local/bin/agy-session \
    && ln -sf /usr/local/bin/harness-notifier /usr/local/bin/claude-notifier \
    && ln -sf /usr/local/bin/harness-notifier /usr/local/bin/codex-notifier \
    && ln -sf /usr/local/bin/harness-notifier /usr/local/bin/pi-notifier \
    && ln -sf /usr/local/bin/harness-notifier /usr/local/bin/vibe-notifier \
    && ln -sf /usr/local/bin/harness-notifier /usr/local/bin/opencode-notifier \
    && ln -sf /usr/local/bin/harness-notifier /usr/local/bin/agy-notifier
# With GO_CACHE_DAEMON on, the daemon binary is also linked as the guarded `go`.
# Run under that name it passes through to the real go and drops GOCACHEPROG
# for `go tool`, `go run` and `go generate` so their own builds keep Go's own
# executable cache; the `go tool` executable and the `go run` program get the
# cache program back. guard-bin is ahead of the mise shims and
# /usr/local/go/bin on PATH, and scripts/profile-path.sh puts it back in login
# shells. `supervise --check` with
# no flags must exit 2, which proves the binary executes in this image; any
# other status, including a binary that cannot run, fails the build.
ARG GO_CACHE_DAEMON=""
RUN set -eu; \
    if [ "$GO_CACHE_DAEMON" = yes ]; then \
      test -x /usr/local/bin/go-cache-daemon; \
      ln -sf /usr/local/bin/go-cache-daemon /usr/local/lib/harness-docker/guard-bin/go; \
      check_status=0; \
      /usr/local/bin/go-cache-daemon supervise --check >/dev/null 2>&1 || check_status=$?; \
      if [ "$check_status" -ne 2 ]; then \
        echo "go-cache-daemon supervise --check exited $check_status, expected 2" >&2; \
        exit 1; \
      fi; \
    fi

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["sleep", "infinity"]
