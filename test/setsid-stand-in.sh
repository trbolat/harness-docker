#!/bin/bash
# The session wrapper re-executes itself under setsid(1), which the image has
# and macOS does not. On a host without one, put a stand-in with the same
# semantics into the given directory, which must be on the wrapper's PATH.
provide_setsid() {
  command -v setsid >/dev/null 2>&1 && return 0
  cat > "$1/setsid" <<'PY'
#!/usr/bin/env python3
import os, sys
os.setsid()
os.execvp(sys.argv[1], sys.argv[1:])
PY
  chmod +x "$1/setsid"
}
