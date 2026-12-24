#!/bin/sh

# harness-docker runs login shells that read /etc/profile; keep the tool
# locations added by image ENV PATH directives present even if a profile
# rebuilds PATH.
case ":$PATH:" in
  *:/usr/local/go/bin:*) ;;
  *) PATH="/usr/local/go/bin:$PATH" ;;
esac

case ":$PATH:" in
  *:/usr/local/cargo/bin:*) ;;
  *) PATH="/usr/local/cargo/bin:$PATH" ;;
esac

case ":$PATH:" in
  *:"$HOME"/.local/share/mise/shims:*) ;;
  *) PATH="$HOME/.local/share/mise/shims:$PATH" ;;
esac

case ":$PATH:" in
  *:/usr/local/lib/harness-docker/guard-bin:*) ;;
  *) PATH="/usr/local/lib/harness-docker/guard-bin:$PATH" ;;
esac

case ":$PATH:" in
  *:/usr/local/custom-bin:*) ;;
  *) PATH="/usr/local/custom-bin:$PATH" ;;
esac

case ":$PATH:" in
  *:"$HOME"/.local/bin:*) ;;
  *) PATH="$HOME/.local/bin:$PATH" ;;
esac

# A CARGO_HOME other than the image's own holds cargo install --root binaries.
if [ -n "${CARGO_HOME:-}" ] && [ "$CARGO_HOME" != /usr/local/cargo ]; then
  case ":$PATH:" in
    *:"$CARGO_HOME"/bin:*) ;;
    *) PATH="$PATH:$CARGO_HOME/bin" ;;
  esac
fi

# A caller's per-session directory (HARNESS_DOCKER_PATH_PREPEND, already checked
# by the launcher) stays first: the session wrapper exports it, and this puts it
# back after the resets above. Not added twice.
if [ -n "${HARNESS_DOCKER_PATH_PREPEND:-}" ]; then
  case ":$PATH:" in
    *:"$HARNESS_DOCKER_PATH_PREPEND":*) ;;
    *) PATH="$HARNESS_DOCKER_PATH_PREPEND:$PATH" ;;
  esac
fi

export PATH
