default:
	@just --list

# systemd user unit installed by service-install / --with-service
service_unit := "trinity-mapper.service"

# Effective cargo target directory: ~/.cargo/config.toml may redirect
# builds away from ./target (build.target-dir) — never copy artifacts
# from the repository's target/, it is a stale leftover.
target_dir := `cargo metadata --format-version 1 --no-deps | jq -r .target_directory`

# Unit tests
test:
	cargo test

# uinput integration tests (input/uinput groups required)
test-integration:
	cargo test -- --ignored

# Strict lint (all targets, tests included)
lint:
	cargo clippy --all-targets -- -D warnings

# Formatting check
fmt:
	cargo fmt --check

# Auto-format
fmt-fix:
	cargo fmt

# Hexagonal dependency rule
arch:
	./scripts/check-architecture.sh

# Documentation link check (requires network)
links:
	./scripts/check-links.sh

# English-only codebase guard
lang:
	./scripts/check-language.sh

# Install versioned git hooks (one-time per clone)
setup:
	git config core.hooksPath .githooks


# Release build
build:
	cargo build --release

# Install binaries to ~/.local/bin
install-user:
	cargo build --release -p trinity-daemon -p trinity-gui
	install -Dm755 "{{target_dir}}/release/trinity-daemon" ~/.local/bin/trinity-daemon
	install -Dm755 "{{target_dir}}/release/trinity-gui" ~/.local/bin/trinity-gui
	install -Dm755 "{{target_dir}}/release/trinity-ctl" ~/.local/bin/trinity-ctl

# Build, install binaries to ~/.local/bin, restart the service if active
deploy:
	cargo build --release -p trinity-daemon -p trinity-gui
	install -Dm755 "{{target_dir}}/release/trinity-daemon" ~/.local/bin/trinity-daemon
	install -Dm755 "{{target_dir}}/release/trinity-gui" ~/.local/bin/trinity-gui
	install -Dm755 "{{target_dir}}/release/trinity-ctl" ~/.local/bin/trinity-ctl
	@if systemctl --user is-active --quiet {{service_unit}}; then \
		systemctl --user restart {{service_unit}} \
		&& echo "service restarted"; \
	else \
		echo "service not active (start it with: just service-start)"; \
	fi

# Install + enable the user service (running now and at login)
service-install:
	mkdir -p ~/.config/systemd/user
	install -Dm644 packaging/trinity-mapper.service ~/.config/systemd/user/{{service_unit}}
	systemctl --user daemon-reload
	systemctl --user enable --now {{service_unit}}

# Start the daemon service
service-start:
	systemctl --user start {{service_unit}}

# Stop the daemon service (systemd StopUnit — never Request::Shutdown)
service-stop:
	systemctl --user stop {{service_unit}}

# Daemon service status
service-status:
	@systemctl --user status {{service_unit}} --no-pager

# Remove dev-installed binaries
uninstall:
	rm -f ~/.local/bin/trinity-daemon ~/.local/bin/trinity-gui ~/.local/bin/trinity-ctl

# Run the engine (before the GUI)
run-daemon:
	cargo run -p trinity-daemon --bin trinity-daemon

# Run the GUI
run-gui:
	cargo run -p trinity-gui

# Build and upload the OBS package sources (needs ~/.netrc for api.opensuse.org)
publish-obs:
	./scripts/publish-obs.sh

# Run every check
check: fmt lint test arch lang
