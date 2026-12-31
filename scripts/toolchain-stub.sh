#!/bin/sh
# Stand-in for a language toolchain that is not installed in the image. It is
# installed under each command name of that toolchain (the name arrives as $0),
# so a missing toolchain fails with a clear message rather than "not found".
case "${0##*/}" in
  go|gofmt|gopls|golangci-lint) toolchain=go; setting=GO_TOOLCHAIN ;;
  cargo|rustc|rustup|rustfmt|cargo-clippy|clippy-driver|rust-analyzer) toolchain=rust; setting=RUST_TOOLCHAIN ;;
  java|javac|jar) toolchain=java; setting=JAVA_TOOLCHAIN ;;
  chromium|chromium-browser) toolchain=browser; setting=E2E_BROWSER_TOOLCHAIN ;;
  *) toolchain=language; setting=the_matching_TOOLCHAIN_setting ;;
esac
echo "$toolchain toolchain is not installed in harness-docker; set $setting=yes in config/.env and run harness-docker-ctrl rebuild" >&2
exit 1
