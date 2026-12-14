# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.0] - 2026-12-14

### Added

- One-click fix in the GUI when the daemon reports a `/dev/uinput`
  access problem: the banner detects a missing `uinput` group or a
  missing kernel module and runs the matching privileged commands
  through the system's polkit dialog (`groupadd`/`usermod` or
  `modprobe` + optional boot persistence).
- `sysusers.d` entry shipped with the udev rule: the `uinput` group
  the rule needs is now created by `systemd-sysusers` (install script,
  `.deb`, AUR, RPM) instead of silently missing on distros that do not
  ship it.

### Changed

- The daemon retries a failed engine start on its own (bootstrap and
  enable), with the capped backoff for about 48 s: the udev/logind ACL
  race at login heals itself instead of leaving the engine "disabled"
  until the next GUI toggle. A device lost while running still retries
  forever.
- Fail-open: after five consecutive engine errors, the daemon stops
  the engine and releases the grab — a broken engine never leaves a
  dead mouse behind — and logs the first occurrence of each distinct
  error to the journal (previously silent).
- Clean shutdown on SIGTERM/SIGINT (systemctl stop): the engine is
  stopped and the socket removed, instead of leaving a stale socket
  file behind.
- A second daemon instance refuses to start while another one owns
  the IPC socket, instead of stealing it and fighting over the mouse.

## [0.3.0] - 2026-12-10

### Added

- OBS repository for Fedora and openSUSE: install with `dnf`/`zypper` from
  `home:4lador:razer-trinity-mapper`. The RPM builds from a two-file source
  layout (source tarball + vendored dependencies) and is published with
  `just publish-obs`.
- `.deb` packages for Debian and Ubuntu, built by CI and published on
  GitHub Releases together with `sha256` checksums for the tarball and the
  `.deb`. `install.sh` now verifies the archive checksum (hard fail on
  mismatch, tolerant of releases that have none yet).
- Persistent daemon as a systemd user service: `install.sh --with-service`
  enables it right away (running now and at every login), the GUI gets
  "Start the daemon" and "Restart" buttons driven through systemd D-Bus,
  and `just deploy` rebuilds, installs the binaries and restarts the
  service when active.
- Automatic re-grab after the device is lost (unplug, suspend): the daemon
  releases the dead source, retries with a capped backoff, re-arms the
  calibration and the active profile, and keeps the enabled/suspended
  state. The GUI shows a dedicated "reconnecting" status in the meantime.

### Changed

- Device access comes from a `uaccess` udev rule targeted at the Naga
  Trinity (1532:0067) instead of group membership; `/dev/uinput` keeps its
  fallback rule. The `input` group advice is gone.

### Fixed

- Firmware companion codes: some side buttons emit several keycodes in a
  single report (e.g. button 11 sends `Shift`+`²`). When such a button is
  mapped, the companion codes are now swallowed, so the button types only
  its mapped key — binding `P` on button 11 no longer types `p²` and
  mapped buttons no longer leak a neighbor's key. The evdev reader groups
  events per kernel report so a press is translated atomically. Unmapped
  buttons keep the raw passthrough.
- Hotplug detection: unplugging and replugging the mouse is now actually
  detected. The evdev reader exits on `POLLERR`, `POLLHUP` and read
  errors, which triggers the re-grab recovery above — previously the
  reader loop spun on the dead file descriptor, the service looked
  healthy, and remapping only came back after a daemon restart.

## [0.2.2] - 2026-09-11

### Added

- Uninstall support: `install.sh --uninstall` removes the binaries,
  `--uninstall --all` also removes the udev rule, the systemd service and
  the configuration.

### Changed

- Prebuilt binaries are built on Ubuntu 22.04, so the release tarball runs
  on any distro with glibc ≥ 2.34 (Ubuntu 22.04+, Debian 12+, Fedora 38+,
  Arch, openSUSE). `install.sh` checks for `curl` and `tar` before doing
  anything.
- Installation documentation restructured, with a troubleshooting section.

## [0.2.1] - 2026-09-10

### Added

- GitHub Actions CI: a test job and a release job that attaches the
  tarball to GitHub Releases automatically.
- Universal installer `install.sh`: downloads the prebuilt binaries to
  `~/.local/bin` (`--system` for `/usr/local/bin`), with optional udev
  rule and systemd service (`--with-udev`, `--with-service`).

### Changed

- Development workflow: a pre-push git hook runs the full check suite, and
  the English-only guard (`check-language.sh`) ships in the repository as
  part of it.

## [0.2.0] - 2026-09-10

### Added

- `trinity-ctl` CLI: list profiles, switch profiles and check the daemon
  state from scripts or desktop shortcuts.
- Profile management in the GUI: create, rename and delete profiles with
  confirmation.

### Changed

- Single-column responsive layout: the button grid scales with the window.
- Diagnostics: the last error carries a timestamp; the About page links to
  the project and the CLI shortcuts get a tooltip.

## [0.1.0] - 2026-09-10

### Added

- Initial public release: kernel-level remapping of the Razer Naga
  Trinity's 12 side buttons (evdev grab + uinput injection) with an Iced
  GUI piloting a headless daemon, guided calibration, multiple TOML
  profiles, layout-aware key capture and a 6-language interface.

[0.3.0]: https://github.com/4lador/razer-trinity-mapper/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/4lador/razer-trinity-mapper/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/4lador/razer-trinity-mapper/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/4lador/razer-trinity-mapper/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/4lador/razer-trinity-mapper/releases/tag/v0.1.0
