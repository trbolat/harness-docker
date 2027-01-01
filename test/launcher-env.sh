# Source at the top of a suite (or from the Makefile test targets) to drop the
# caller-only launcher variables: suites must not depend on the environment of
# whoever runs them, and a caller's session settings would otherwise change
# what the launchers validate and pass to `docker exec`. HARNESS_DOCKER_ROOT is
# kept on purpose: suites use it to locate the checkout under test, and the
# container-smoke suite deliberately keeps its ambient discovery.
unset HARNESS_DOCKER_PATH_PREPEND \
      HARNESS_DOCKER_FORWARD_ENV \
      HARNESS_DOCKER_RUN_COMMAND \
      HARNESS_DOCKER_CWD \
      HARNESS_DOCKER_EXIT_MARKER \
      HARNESS_DOCKER_SESSION_END_FD \
      HARNESS_DOCKER_STOP_GRACE \
      HARNESS_DOCKER_REPORT_EXEC_ID \
      HARNESS_DOCKER_PRINT_FEATURES \
      HARNESS_DOCKER_CONTAINER \
      HARNESS_DOCKER_SESSION_PID_DIR \
      HARNESS_DOCKER_PROBE \
      HARNESS_DOCKER_SINCE \
      HARNESS_DOCKER_SESSION_DEBUG_LOG \
      HARNESS_DOCKER_SESSION_ENV_WARN_BYTES \
      HARNESS_DOCKER_KEEP_IMAGES \
      HARNESS_DOCKER_USER \
      GOCACHEPROG
# The container running the tests may have the Go build cache daemon on.
unset "${!GO_CACHE_DAEMON@}"

# Keep test builds quiet by default; the migration suite clears this explicitly.
export WOLFI_MIGRATION_DONE=1
