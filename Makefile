.PHONY: all build run test check clean install uninstall

# Application metadata and Flatpak bundle path
APP_ID = io.github.nnoidea.Netwerk
FLATPAK_BUNDLE = $(CURDIR)/_build/$(APP_ID).flatpak

# Default target builds the sandboxed Flatpak bundle
all: build

# Build standalone sandboxed Flatpak bundle in _build/ (strict --locked for CI)
build:
	bash packaging/flatpak/build-bundle.sh

# Install and launch the sandboxed Flatpak app
run: install
	flatpak run $(APP_ID)

# Run all formatting, lint, and test suites (CI parity)
test:
	cargo fmt --all -- --check
	cargo check --all-targets
	cargo clippy --all-targets --all-features --locked -- -D warnings
	cargo test --all-targets --all-features --locked

# Run strict clippy linter
check:
	cargo check --all-targets
	cargo clippy --all-targets --all-features --locked -- -D warnings

# Clean build artifacts
clean:
	cargo clean
	rm -rf _build

# Sync workspace Cargo.lock version, build, and install user Flatpak
install:
	cargo update --workspace --offline
	$(MAKE) build
	flatpak install --user --reinstall -y $(FLATPAK_BUNDLE)
	@echo "Netwerk Flatpak installed successfully!"
	@echo "  App ID: $(APP_ID)"
	@echo "  Run:    flatpak run $(APP_ID)"

# Uninstall user Flatpak installation
uninstall:
	@if flatpak info --user $(APP_ID)//stable >/dev/null 2>&1; then \
		flatpak uninstall --user -y $(APP_ID)//stable; \
	fi
	@echo "Netwerk Flatpak uninstalled."
