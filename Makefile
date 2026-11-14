.PHONY: all build run test check clean install uninstall flatpak-bundle flatpak-install flatpak-run flatpak-uninstall

# Application metadata and Flatpak bundle path
APP_ID = io.github.nnoidea.Netwerk
DATADIR ?= $(HOME)/.local/share
FLATPAK_BUNDLE = $(CURDIR)/_build/$(APP_ID).flatpak

# Default target builds the sandboxed Flatpak bundle
all: build

# Build standalone sandboxed Flatpak bundle in _build/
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

# Install exclusively as a sandboxed user Flatpak (removing any legacy host shortcuts)
install: build
	@rm -f $(DATADIR)/applications/gnomenet.desktop \
		$(DATADIR)/applications/netwerk.desktop \
		$(DATADIR)/applications/$(APP_ID).desktop \
		$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(HOME)/.local/bin/gnomenet \
		$(HOME)/.local/bin/netwerk
	@if flatpak info --user $(APP_ID)//master >/dev/null 2>&1; then \
		flatpak uninstall --user -y $(APP_ID)//master; \
	fi
	flatpak install --user --reinstall -y $(FLATPAK_BUNDLE)
	@if command -v update-desktop-database > /dev/null 2>&1; then \
		update-desktop-database $(DATADIR)/applications 2>/dev/null || true; \
		update-desktop-database $(DATADIR)/flatpak/exports/share/applications 2>/dev/null || true; \
	fi
	@if command -v gtk4-update-icon-cache > /dev/null 2>&1; then \
		gtk4-update-icon-cache -f -t $(DATADIR)/flatpak/exports/share/icons/hicolor 2>/dev/null || true; \
	elif command -v gtk-update-icon-cache > /dev/null 2>&1; then \
		gtk-update-icon-cache -f -t $(DATADIR)/flatpak/exports/share/icons/hicolor 2>/dev/null || true; \
	fi
	@echo "Netwerk Flatpak installed successfully!"
	@echo "  App ID: $(APP_ID)"
	@echo "  Run:    flatpak run $(APP_ID)"

# Uninstall user Flatpak installation and clean any legacy host shortcuts
uninstall:
	@for branch in stable master; do \
		if flatpak info --user $(APP_ID)//$$branch >/dev/null 2>&1; then \
			flatpak uninstall --user -y $(APP_ID)//$$branch; \
		fi; \
	done
	@rm -f $(DATADIR)/applications/gnomenet.desktop \
		$(DATADIR)/applications/netwerk.desktop \
		$(DATADIR)/applications/$(APP_ID).desktop \
		$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(HOME)/.local/bin/gnomenet \
		$(HOME)/.local/bin/netwerk
	@if command -v update-desktop-database > /dev/null 2>&1; then \
		update-desktop-database $(DATADIR)/applications 2>/dev/null || true; \
		update-desktop-database $(DATADIR)/flatpak/exports/share/applications 2>/dev/null || true; \
	fi
	@if command -v gtk4-update-icon-cache > /dev/null 2>&1; then \
		gtk4-update-icon-cache -f -t $(DATADIR)/flatpak/exports/share/icons/hicolor 2>/dev/null || true; \
	elif command -v gtk-update-icon-cache > /dev/null 2>&1; then \
		gtk-update-icon-cache -f -t $(DATADIR)/flatpak/exports/share/icons/hicolor 2>/dev/null || true; \
	fi
	@echo "Netwerk Flatpak uninstalled."

# Convenience aliases
flatpak-bundle: build
flatpak-install: install
flatpak-run: run
flatpak-uninstall: uninstall
