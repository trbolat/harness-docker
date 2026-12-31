#!/bin/sh
# Strip debug symbols from Wolfi's static archives, the large installed
# binaries and gcc internals, and remove docs and locales in the same layer as
# the apk transaction that installed or replaced them. Later layers pass
# `packages PKG...` or `upgrade LOG` so they only touch files their transaction
# wrote and never copy unchanged lower-layer files into a new layer.
set -eu

ROOT=${PRUNE_ROOT:-}
ROOT=${ROOT%/}

warn() {
  printf 'warning: %s\n' "$*" >&2
}

strip_elf_file() {
  for path in "$@"; do
    [ -f "$path" ] || continue
    [ -L "$path" ] && continue
    if [ "$(head -c 4 "$path")" = "$(printf '\177ELF')" ]; then
      if ! strip --strip-unneeded "$path"; then
        warn "strip failed for $path"
      fi
    fi
  done
}

strip_archive_file() {
  if [ "$(head -c 7 "$1")" = "!<arch>" ]; then
    if ! strip --strip-debug "$1"; then
      warn "strip failed for $1"
    fi
  fi
}

is_known_binary() {
  case "$1" in
    /usr/bin/node|/usr/bin/nu|/usr/bin/glab|/usr/bin/gh|/usr/bin/elvish|/usr/bin/rg|/usr/bin/docker|/usr/bin/docker-compose|/usr/bin/git|/usr/libexec/docker/cli-plugins/docker-buildx|/usr/bin/cargo-audit|/usr/bin/cmake|/usr/bin/ctest|/usr/bin/cpack|/usr/bin/perl|/usr/bin/sccache|/usr/bin/golangci-lint|/usr/bin/ffmpeg|/usr/bin/ffprobe)
      return 0
      ;;
    *) return 1 ;;
  esac
}

strip_package_file() {
  path=$1
  physical=$ROOT$path
  [ -f "$physical" ] || return 0
  [ -L "$physical" ] && return 0
  case "$path" in
    /usr/lib/*.a)
      strip_archive_file "$physical"
      ;;
    /usr/lib/chromium/*)
      if [ -x "$physical" ]; then strip_elf_file "$physical"; fi
      ;;
    /usr/libexec/gcc/*/cc1|/usr/libexec/gcc/*/cc1plus|/usr/libexec/gcc/*/lto1)
      strip_elf_file "$physical"
      ;;
    *)
      if is_known_binary "$path"; then strip_elf_file "$physical"; fi
      ;;
  esac
}

strip_all() {
  find "$ROOT/usr/lib" -type f -name '*.a' | while IFS= read -r archive; do
    strip_archive_file "$archive"
  done
  if [ -d "$ROOT/usr/lib/chromium" ]; then
    find "$ROOT/usr/lib/chromium" -type f -perm -111 | while IFS= read -r executable; do
      strip_elf_file "$executable"
    done
  fi
  if [ -d "$ROOT/usr/libexec/gcc" ]; then
    find "$ROOT/usr/libexec/gcc" -type f \
      \( -name cc1 -o -name cc1plus -o -name lto1 \) \
      | while IFS= read -r compiler; do
          strip_elf_file "$compiler"
        done
  fi
  for path in \
    /usr/bin/node \
    /usr/bin/nu \
    /usr/bin/glab \
    /usr/bin/gh \
    /usr/bin/elvish \
    /usr/bin/rg \
    /usr/bin/docker \
    /usr/bin/docker-compose \
    /usr/bin/git \
    /usr/libexec/docker/cli-plugins/docker-buildx \
    /usr/bin/cargo-audit \
    /usr/bin/cmake \
    /usr/bin/ctest \
    /usr/bin/cpack \
    /usr/bin/perl \
    /usr/bin/sccache \
    /usr/bin/golangci-lint \
    /usr/bin/ffmpeg \
    /usr/bin/ffprobe
  do
    strip_elf_file "$ROOT$path"
  done
}

is_doc_path() {
  case "$1" in
    /usr/share/doc|/usr/share/doc/*|/usr/share/man|/usr/share/man/*|/usr/share/info|/usr/share/info/*|/usr/share/locale|/usr/share/locale/*)
      return 0
      ;;
    *) return 1 ;;
  esac
}

remove_package_doc() {
  physical=$ROOT$1
  if [ -f "$physical" ] || [ -L "$physical" ]; then
    if ! rm -f "$physical"; then
      warn "could not remove $1"
    fi
  elif [ -d "$physical" ]; then
    rmdir "$physical" 2>/dev/null || true
  fi
}

prune_package_path() {
  path=$1
  if is_doc_path "$path"; then
    remove_package_doc "$path"
    return 0
  fi
  strip_package_file "$path"
}

prune_packages() {
  for pkg in "$@"; do
    apk info -L "$pkg" 2>/dev/null | while IFS= read -r relative; do
      case "$relative" in
        ''|*' contains:') continue ;;
        /*) path=$relative ;;
        *) path="/$relative" ;;
      esac
      prune_package_path "$path"
    done
  done
}

case "${1:-base}" in
  base)
    strip_all
    rm -rf "$ROOT/usr/share/doc" "$ROOT/usr/share/man" "$ROOT/usr/share/info" "$ROOT/usr/share/locale"
    ;;
  packages)
    shift
    prune_packages "$@"
    ;;
  upgrade)
    log=${2:?missing apk upgrade log}
    sed -nE 's/^\( *[0-9]+\/[0-9]+\) (Upgrading|Installing|Replacing|Downgrading) ([^ ]+) .*/\2/p' "$log" \
      | while IFS= read -r pkg; do
          prune_packages "$pkg"
        done
    ;;
  *)
    echo "usage: $0 [base|packages PKG...|upgrade LOG]" >&2
    exit 2
    ;;
esac
