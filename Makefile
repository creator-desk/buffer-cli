BIN := bfr
CARGO ?= cargo

.PHONY: build release test lint fmt fmt-check clean install deps smoke verify dev

# Every target that produces a binary signs it (cli-common's dev-sign.sh), so
# the code identity stays stable between builds. bfr keeps one keychain
# item, the vault's key, and an ad-hoc signature would prompt for it on every
# rebuild.
build: SIGN_TARGET = target/debug/$(BIN)
build:
	$(CARGO) build
	@$(SIGN)

release: SIGN_TARGET = target/release/$(BIN)
release:
	$(CARGO) build --release
	@$(SIGN)

test:
	$(CARGO) test --locked --features test-keys

lint:
	$(CARGO) clippy --all-targets --locked --features test-keys -- -D warnings
	$(CARGO) clippy --locked -- -D warnings

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

clean:
	$(CARGO) clean

deps:
	$(CARGO) fetch

# `--locked` builds from Cargo.lock, the versions the tests and audit ran on.
install: SIGN_TARGET = $${CARGO_INSTALL_ROOT:-$$HOME/.cargo}/bin/$(BIN)
install:
	$(CARGO) install --path . --locked --force
	@$(SIGN)

dev: SIGN_TARGET = target/debug/$(BIN)
dev:
	$(CARGO) build
	@$(SIGN)

# Offline smoke test: no network and never the real keychain or vault.
# BFR_KEYCHAIN_SERVICE makes the vault a test one under target/smoke-config
# with its key in a file there, and BFR_TEST_ROOT points the API at a closed
# local port. BFR_API_KEY and BFR_ORG are cleared so the owner's shell cannot
# leak into the run. The smoke run's profile is `smoke`, in its own config.
SMOKE_DIR := target/smoke-config
HERMETIC := env -u BFR_API_KEY -u BFR_ORG -u BFR_CONFIG BFR_KEYCHAIN_SERVICE=piekstra.bfr.hermetic-tests \
	HOME=$(CURDIR)/$(SMOKE_DIR) XDG_CONFIG_HOME=$(CURDIR)/$(SMOKE_DIR) BFR_TEST_ROOT=http://127.0.0.1:9
smoke: SIGN_TARGET = target/debug/$(BIN)
smoke: build
	@for v in BFR_KEYCHAIN_SERVICE BFR_TEST_ROOT; do \
		! grep -aq $$v target/debug/$(BIN) || { echo "smoke: a plain build holds $$v"; exit 1; }; done
	$(CARGO) build --features test-keys
	@$(SIGN)
	@./target/debug/$(BIN) --version >/dev/null
	@./target/debug/$(BIN) info >/dev/null
	@./target/debug/$(BIN) completions bash >/dev/null
	@rm -rf ./$(SMOKE_DIR) && mkdir -p ./$(SMOKE_DIR)
	@printf 'x' > $(SMOKE_DIR)/clip.mp4
	@$(HERMETIC) ./target/debug/$(BIN) channels list --json >/dev/null 2>&1; \
		test $$? -eq 2 || { echo "smoke: an account command without --profile did not exit 2"; exit 1; }
	@$(HERMETIC) ./target/debug/$(BIN) profiles add smoke >/dev/null 2>&1
	@$(HERMETIC) ./target/debug/$(BIN) profiles list --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke auth status --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke channels list --json >/dev/null 2>&1; \
		test $$? -eq 3 || { echo "smoke: a read without a key did not exit 3"; exit 1; }
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke posts list --channel tiktok --status posted --json >/dev/null 2>&1; \
		test $$? -eq 2 || { echo "smoke: a bad status did not exit 2"; exit 1; }
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke posts create --channel tiktok --video $(SMOKE_DIR)/clip.mp4 \
		--caption hi --at 2001-01-01T00:00:00Z --json >/dev/null 2>&1; \
		test $$? -eq 2 || { echo "smoke: a past --at did not exit 2"; exit 1; }
	@$(HERMETIC) ./target/debug/$(BIN) --profile smoke posts create --channel tiktok --video $(SMOKE_DIR)/clip.mp4 \
		--caption hi --json >/dev/null 2>&1; \
		test $$? -eq 6 || { echo "smoke: a post without --force did not exit 6"; exit 1; }
	@for c in "profiles list" "profiles add" "profiles rename" "profiles remove" "profiles adopt" "profiles leftovers" "auth login" "auth status" "auth logout" "auth set-credential" "auth key" \
		account "channels list" "channels get" "media upload" "media get" "posts create" \
		"posts get" "posts list" "posts delete" "posts recover" limits api "config show" "config set" \
		"config unset" "config path" self-update; do \
		./target/debug/$(BIN) $$c --help >/dev/null || exit 1; done
	@echo "smoke ok"

verify: fmt-check lint test smoke

define SIGN
if [ -x "$$HOME/Dev/cli-common/scripts/dev-sign.sh" ]; then \
	"$$HOME/Dev/cli-common/scripts/dev-sign.sh" "$(SIGN_TARGET)"; \
else echo "cli-common/scripts/dev-sign.sh not found — $(SIGN_TARGET) left ad-hoc signed"; fi
endef
