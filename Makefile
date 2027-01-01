#!make
MIN_MAKE_VERSION := 3.81

ifneq ($(MIN_MAKE_VERSION),$(firstword $(sort $(MAKE_VERSION) $(MIN_MAKE_VERSION))))
$(error GNU Make $(MIN_MAKE_VERSION) or higher required)
endif

SHELL := /bin/bash
export COMPOSE_PROJECT_NAME ?= harness-docker

.DEFAULT_GOAL := help

CONTAINER     ?= harness-docker
GIT_BRANCH    := $(shell git rev-parse --abbrev-ref HEAD 2>/dev/null || echo "unknown")
GIT_SHA       := $(shell git rev-parse --short HEAD 2>/dev/null || echo "unknown")

##@ Container

.PHONY: start stop restart status rebuild shell exec beeper-start beeper-stop mcpbridge-start mcpbridge-stop vscode-wrapper

start: ## Build image and start container
	@bin/harness-docker-ctrl start

stop: ## Stop container
	@bin/harness-docker-ctrl stop

restart: ## Restart container
	@bin/harness-docker-ctrl restart

status: ## Show container status
	@bin/harness-docker-ctrl status

rebuild: ## Refresh harnesses and restart using cached base layers
	@bin/harness-docker-ctrl rebuild

shell: ## Open a shell inside the container (auto-detects from host $$SHELL)
	@bin/harness-docker-ctrl shell

exec: ## Start an interactive harness session inside the container
	@bin/harness-docker-ctrl exec

beeper-start: ## Start host beeper server
	@bin/harness-docker-ctrl beeper-start

beeper-stop: ## Stop host beeper server
	@bin/harness-docker-ctrl beeper-stop

mcpbridge-start: ## Start configured host MCP gateway
	@bin/harness-docker-ctrl mcpbridge-start

mcpbridge-stop: ## Stop host MCP gateway
	@bin/harness-docker-ctrl mcpbridge-stop

vscode-wrapper: ## Print path to the VS Code wrapper binary
	@printf '%s/bin/harness-docker-vscode-wrapper\n' "$$(pwd)"

##@ Testing

.PHONY: test test-verbose lint

test: ## Run host tests, Go packages and Go cache daemon tests (Linux)
	@echo "Running tests (branch: $(GIT_BRANCH), $(GIT_SHA))..."
	@set -e; snapshot() { \
	  if [[ -f config/.current-generation ]]; then cksum < config/.current-generation; else printf 'missing\n'; fi; \
	}; before="$$(snapshot)"; . test/launcher-env.sh; \
	check_state() { status=$$?; after="$$(snapshot)"; if [[ "$$before" != "$$after" ]]; then \
	  echo 'ERROR: tests changed the live generation pointer' >&2; exit 1; fi; exit "$$status"; }; \
	trap check_state EXIT; \
	shopt -s nullglob; tests=(test/test-*.sh); for test_file in "$${tests[@]}"; do \
	  /bin/bash "$$test_file" || { echo "FAILED: $$test_file" >&2; exit 1; }; \
	done; \
	(cd docker-filter-proxy && go test ./...); \
	(cd beeper && go test ./...); \
	(cd mcpbridge && go test ./...); \
	if [[ "$$(uname -s)" == Linux ]]; then (cd go-cache-daemon && cargo test --locked); \
	else echo 'SKIP: the go-cache-daemon tests need Linux (/proc); run make test in the container'; fi

test-verbose: ## Run tests with bash -x tracing
	@. test/launcher-env.sh; shopt -s nullglob; tests=(test/test-*.sh); for test_file in "$${tests[@]}"; do /bin/bash -x "$$test_file" || { echo "FAILED: $$test_file" >&2; exit 1; }; done

lint: ## Run shell syntax checks, shellcheck and the Go cache daemon lint
	@set -e; files=(); while IFS= read -r -d '' file; do files+=("$$file"); done < <(find bin -type f ! -name '.*' -print0; find scripts -maxdepth 1 -type f -name '*.sh' -print0); \
	if (($${#files[@]})); then \
		bash -n "$${files[@]}"; \
		LC_ALL=C awk -f scripts/check-case-in-substitution.awk "$${files[@]}"; \
		LC_ALL=C awk -f scripts/check-case-letter-ranges.awk "$${files[@]}"; \
		if command -v shellcheck >/dev/null 2>&1; then shellcheck "$${files[@]}"; fi; \
	fi
	@cd go-cache-daemon && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings

##@ Docker image

.PHONY: build-image

build-image: ## Build the Docker image without starting
	@bin/harness-docker-ctrl build-image

##@ Help

.PHONY: help

help: ## Display this help screen
	@awk 'BEGIN {FS = ":.*##"; printf "\nUsage:\n  make \033[36m<target>\033[0m\n"} /^[a-zA-Z0-9_-]+:.*?##/ { printf "  \033[36m%-22s\033[0m %s\n", $$1, $$2 } /^##@/ { printf "\n\033[1m%s\033[0m\n", substr($$0, 5) } ' $(MAKEFILE_LIST)
