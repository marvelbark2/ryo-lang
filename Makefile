# ─────────────────────────────────────────────────────────────
#  Ryo Language — Makefile
# ─────────────────────────────────────────────────────────────

CARGO    := cargo
BIN      := ./target/release/ryo-lang
BIN_DBG  := ./target/debug/ryo-lang
PORT     := 8080
DIR_TESTS := ryo_test_files

# ─── Build ────────────────────────────────────────────────────

.PHONY: build build-debug clean

build:                          ## Build release binary
	$(CARGO) build --release

build-debug:                    ## Build debug binary
	$(CARGO) build

clean:                          ## Remove build artifacts
	$(CARGO) clean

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
	$(BIN_DBG) $(DIR_TESTS)/fib.ryo test GET /fib_cache
	$(BIN_DBG) $(DIR_TESTS)/fib.ryo test GET /fib_fast

test-loops: build-debug         ## Test loops.ryo routes
	@echo "── loops.ryo ──"
	$(BIN_DBG) $(DIR_TESTS)/loops.ryo test GET /while
	$(BIN_DBG) $(DIR_TESTS)/loops.ryo test GET /for

test-simple: build-debug        ## Test simple.ryo routes
	@echo "── simple.ryo ──"
	$(BIN_DBG) $(DIR_TESTS)/simple.ryo test GET /ping
	$(BIN_DBG) $(DIR_TESTS)/simple.ryo test GET /while
	$(BIN_DBG) $(DIR_TESTS)/simple.ryo test GET /x
	$(BIN_DBG) $(DIR_TESTS)/simple.ryo test GET /users

test-core-ryo: build-debug      ## Test additional core .ryo files
	@echo "── core .ryo files ──"
	$(BIN_DBG) $(DIR_TESTS)/functions.ryo test GET /add
	$(BIN_DBG) $(DIR_TESTS)/functions.ryo test GET /factorial
	$(BIN_DBG) $(DIR_TESTS)/control_flow.ryo test GET /match
	$(BIN_DBG) $(DIR_TESTS)/data.ryo test GET /nested
	$(BIN_DBG) $(DIR_TESTS)/errors.ryo test GET /divide
	$(BIN_DBG) $(DIR_TESTS)/paths.ryo test GET /users/42
	$(BIN_DBG) $(DIR_TESTS)/variables.ryo test GET /logic
	$(BIN_DBG) $(DIR_TESTS)/match.ryo test GET /t
	$(BIN_DBG) $(DIR_TESTS)/html.ryo test GET /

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

# ─── Help ─────────────────────────────────────────────────────

.PHONY: help

help:                           ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | \
		awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-16s\033[0m %s\n", $$1, $$2}'

.DEFAULT_GOAL := help
