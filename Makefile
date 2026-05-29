# ─────────────────────────────────────────────────────────────
#  Ryo Language — Makefile
# ─────────────────────────────────────────────────────────────

CARGO    := cargo
BIN_DBG  := ./target/debug/ryo
PORT     := 8080
BIN      := ./target/release/ryo
DIR_TESTS := ryo_test_files

# ─── Docker / Cross-compile config ───────────────────────────
IMAGE   ?= ymasaoudi/ryo
TAG     ?= latest
BUILDER := ryo-multiarch-builder

# Bake the commit SHA into the image label when inside a git repo.
GIT_SHA := $(shell git rev-parse --short HEAD 2>/dev/null || echo unknown)

# Reproducible builds: use commit timestamp in CI, epoch 0 locally.
SOURCE_DATE_EPOCH ?= 0

# Musl targets — statically linked, zero glibc dependency
TARGET_AMD64 := x86_64-unknown-linux-musl
TARGET_ARM64 := aarch64-unknown-linux-musl

DIST_AMD64 := dist/amd64/ryo
DIST_ARM64 := dist/arm64/ryo

# ─── Build ────────────────────────────────────────────────────

.PHONY: build build-debug clean clean-dist

build:                          ## Build release binary
	$(CARGO) build --release
	@rsync -a --delete std/ target/release/std/

build-debug:                    ## Build debug binary
	$(CARGO) build
	@rsync -a --delete std/ target/debug/std/

clean:                          ## Remove build artifacts and staged dist/ binaries
	$(CARGO) clean
	rm -rf dist/

clean-dist:                     ## Remove only staged dist/ binaries
	rm -rf dist/

# ─── Run ──────────────────────────────────────────────────────

.PHONY: run serve

run: build-debug                ## Run a .ryo file (usage: make run FILE=tests/simple.ryo)
	$(BIN_DBG) $(FILE) serve --port $(PORT)

serve: build                    ## Run release server (usage: make serve FILE=tests/simple.ryo)
	$(BIN) $(FILE) serve --port $(PORT)

# ─── AST ──────────────────────────────────────────────────────

.PHONY: ast

ast: build-debug                ## Print AST (usage: make ast FILE=tests/simple.ryo)
	$(BIN_DBG) $(FILE) print-ast

# ─── Test Execution ───────────────────────────────────────────
# Run a single route test:  make test-route FILE=tests/simple.ryo METHOD=GET PATH=/ping

.PHONY: test-route

test-route: build-debug
	$(BIN_DBG) $(FILE) test $(METHOD) $(PATH)

# ─── Test Suites ──────────────────────────────────────────────

.PHONY: test test-rust test-ryo test-all

test-rust:                      ## Run Rust unit tests
	$(CARGO) test

test-fib: build-debug           ## Test fib.ryo routes
	@echo "── fib.ryo ──"
	$(BIN_DBG) test $(DIR_TESTS)/fib.ryo GET /fib_cache
	$(BIN_DBG) test $(DIR_TESTS)/fib.ryo GET /fib_fast

test-loops: build-debug         ## Test loops.ryo routes
	@echo "── loops.ryo ──"
	$(BIN_DBG) test $(DIR_TESTS)/loops.ryo GET /while
	$(BIN_DBG) test $(DIR_TESTS)/loops.ryo GET /for

test-simple: build-debug        ## Test simple.ryo routes
	@echo "── simple.ryo ──"
	$(BIN_DBG) test $(DIR_TESTS)/simple.ryo GET /ping
	$(BIN_DBG) test $(DIR_TESTS)/simple.ryo GET /while
	$(BIN_DBG) test $(DIR_TESTS)/simple.ryo GET /x
	$(BIN_DBG) test $(DIR_TESTS)/simple.ryo GET /users

test-core-ryo: build-debug      ## Test additional core .ryo files
	@echo "── core .ryo files ──"
	$(BIN_DBG) test $(DIR_TESTS)/functions.ryo GET /add
	$(BIN_DBG) test $(DIR_TESTS)/functions.ryo GET /factorial
	$(BIN_DBG) test $(DIR_TESTS)/control_flow.ryo GET /match
	$(BIN_DBG) test $(DIR_TESTS)/data.ryo GET /nested
	$(BIN_DBG) test $(DIR_TESTS)/errors.ryo GET /divide
	$(BIN_DBG) test $(DIR_TESTS)/paths.ryo GET /users/42
	$(BIN_DBG) test $(DIR_TESTS)/variables.ryo GET /logic
	$(BIN_DBG) test $(DIR_TESTS)/match.ryo GET /t
	$(BIN_DBG) test $(DIR_TESTS)/html.ryo GET /

test-ryo: test-fib test-loops test-simple test-core-ryo  ## Run all .ryo test files
	@echo ""
	@echo "✓ All .ryo tests passed"

test: test-rust test-ryo        ## Run all tests (Rust + Ryo)

# ─── Lint & Format ────────────────────────────────────────────

.PHONY: fmt lint check

fmt:                            ## Format Rust code
	$(CARGO) fmt

lint:                           ## Run clippy linter
	$(CARGO) clippy -- -D warnings

check:                          ## Check compilation without building
	$(CARGO) check

# ─── Dev Workflow ─────────────────────────────────────────────

.PHONY: dev watch

dev: fmt lint build-debug test-ryo  ## Full dev cycle: format → lint → build → test
	@echo ""
	@echo "✓ Dev cycle complete"

# ─── Docker / Multi-arch ─────────────────────────────────────
#
# Prerequisites: cross, docker buildx
# Typical workflows:
#   make release TAG=v1.2.3   — cross-compile, stage, build + push :TAG and :latest
#   make docker-build          — local multi-arch image (no push)
#   make docker-push TAG=v1.2.3 — build + push
#   make smoke-amd64           — build single-arch locally and run --version
#

.PHONY: cross-build stage builder docker docker-build docker-push release inspect smoke-amd64 smoke-arm64

cross-build:                    ## Cross-compile release binaries for amd64 + arm64
	cross build --release --locked --target $(TARGET_AMD64)
	cross build --release --locked --target $(TARGET_ARM64)

stage: cross-build              ## Stage binaries into dist/{amd64,arm64}/
	mkdir -p dist/amd64 dist/arm64
	cp target/$(TARGET_AMD64)/release/ryo $(DIST_AMD64)
	cp target/$(TARGET_ARM64)/release/ryo $(DIST_ARM64)
	@echo "Staged:"
	@ls -lh dist/amd64/ryo dist/arm64/ryo

builder:                        ## Create (or reuse) the buildx multi-arch builder
	docker buildx inspect $(BUILDER) > /dev/null 2>&1 || \
	  docker buildx create --name $(BUILDER) --driver docker-container --bootstrap
	docker buildx use $(BUILDER)

docker-build: stage builder     ## Build multi-arch image locally (no push)
	docker buildx build \
	  --platform linux/amd64,linux/arm64 \
	  --build-arg RYO_BUILD_SHA=$(GIT_SHA) \
	  --build-arg SOURCE_DATE_EPOCH=$(SOURCE_DATE_EPOCH) \
	  -t $(IMAGE):$(TAG) \
	  .

docker: docker-build            ## Alias for docker-build (backwards compat)

docker-push: stage builder      ## Build + push multi-arch image (usage: make docker-push TAG=v1.2.3)
	docker buildx build \
	  --platform linux/amd64,linux/arm64 \
	  --build-arg RYO_BUILD_SHA=$(GIT_SHA) \
	  --build-arg SOURCE_DATE_EPOCH=$(SOURCE_DATE_EPOCH) \
	  -t $(IMAGE):$(TAG) \
	  --push \
	  .

release: stage builder          ## Cross-compile, build, and push :TAG + :latest (usage: make release TAG=v1.2.3)
	docker buildx build \
	  --platform linux/amd64,linux/arm64 \
	  --build-arg RYO_BUILD_SHA=$(GIT_SHA) \
	  --build-arg SOURCE_DATE_EPOCH=$(SOURCE_DATE_EPOCH) \
	  -t $(IMAGE):$(TAG) \
	  -t $(IMAGE):latest \
	  --push \
	  .
	@echo "Pushed $(IMAGE):$(TAG) and $(IMAGE):latest"

# Host arch normalised to Docker names (amd64 / arm64).
# macOS arm64 → arm64, Linux aarch64 → arm64, x86_64 → amd64.
UNAME_M := $(shell uname -m)
ifeq ($(UNAME_M),x86_64)
  HOSTARCH := amd64
else ifeq ($(UNAME_M),aarch64)
  HOSTARCH := arm64
else ifeq ($(UNAME_M),arm64)   # macOS Apple Silicon reports arm64
  HOSTARCH := arm64
else
  HOSTARCH := $(UNAME_M)
endif

.PHONY: local-push

local-push:                     ## Build Linux binary for host arch, stage, docker build + push (no buildx)
	mkdir -p dist/$(HOSTARCH)
	cp target/release/ryo dist/$(HOSTARCH)/ryo
	@echo "Staged dist/$(HOSTARCH)/ryo  ($$(du -sh dist/$(HOSTARCH)/ryo | cut -f1))"
	docker build \
	  --build-arg TARGETARCH=$(HOSTARCH) \
	  --build-arg RYO_BUILD_SHA=$(GIT_SHA) \
	  -t $(IMAGE):$(TAG) \
	  .
	docker push $(IMAGE):$(TAG)
	@echo "Pushed $(IMAGE):$(TAG)"

inspect:                        ## Inspect the pushed multi-arch manifest
	docker buildx imagetools inspect $(IMAGE):$(TAG)

smoke-amd64: stage builder      ## Smoke-test: build amd64 image locally and run --version
	docker buildx build \
	  --platform linux/amd64 \
	  --build-arg RYO_BUILD_SHA=$(GIT_SHA) \
	  --load \
	  -t $(IMAGE):smoke-amd64 \
	  .
	docker run --rm $(IMAGE):smoke-amd64 --version

smoke-arm64: stage builder      ## Smoke-test: build arm64 image locally and run --version
	docker buildx build \
	  --platform linux/arm64 \
	  --build-arg RYO_BUILD_SHA=$(GIT_SHA) \
	  --load \
	  -t $(IMAGE):smoke-arm64 \
	  .
	docker run --rm $(IMAGE):smoke-arm64 --version

# ─── Help ─────────────────────────────────────────────────────

.PHONY: help

help:                           ## Show this help
	@grep -E '^[a-zA-Z0-9_-]+:.*?## .*$$' $(MAKEFILE_LIST) | \
		awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2}'

.DEFAULT_GOAL := help


# --------------------------------------------------
# Parallel Runtime Tests
# --------------------------------------------------

PARALLEL_TEST_FILE := $(DIR_TESTS)/parallel_runtime_tests.ryo

parallel-tests:
	@echo "Running Ryo parallel runtime tests"
	@echo "==================================="

	@echo "\nGET /t1"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t1

	@echo "\nGET /t2"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t2

	@echo "\nGET /t3"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t3

	@echo "\nGET /t4"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t4

	@echo "\nGET /t5"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t5

	@echo "\nGET /t6"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t6

	@echo "\nGET /t7"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t7

	@echo "\nGET /t8"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t8

	@echo "\nGET /t9"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t9

	@echo "\nGET /t10"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t10

	@echo "\nGET /t11"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t11

	@echo "\nGET /t12"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t12

	@echo "\nGET /t13"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t13

	@echo "\nGET /t19"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t19

	@echo "\nGET /t20"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t20

	@echo "\nGET /t21"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t21

	@echo "\nGET /t22"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t22

	@echo "\nGET /t23"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t23

	@echo "\nGET /t24"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t24

	@echo "\nGET /t25"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t25

	@echo "\nGET /t26"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t26

	@echo "\nGET /t27"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t27

	@echo "\nGET /t28"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t28

	@echo "\nGET /t29"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t29

	@echo "\nGET /t30"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /t30

	@echo "\nGET /smoke"
	@$(BIN) $(PARALLEL_TEST_FILE) test GET /smoke

	@echo ""
	@echo "✓ All parallel runtime tests executed"