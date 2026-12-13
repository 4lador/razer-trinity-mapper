# razer-trinity-mapper

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

> **Scope**: this tool is built specifically for the Razer Naga Trinity
> and supports that mouse only. For other devices, consider
> [input-remapper](https://github.com/sezanzeb/input-remapper).

Fast, native remapper for the **12 side buttons** of the Razer Naga Trinity
on Linux.

A purpose-built alternative to generic tools like input-remapper: one
window, a 3×4 grid mirroring the mouse, click a button, press a key — done.
The headless engine works at the **kernel level** (evdev grab + uinput), so
remapping is transparent to Wayland, X11 and games.

![Trinity Mapper main window](docs/img/trinity-gui-main.png)

## Features

- **3×4 button grid** — click a cell, press a key (modifiers supported:
  `Ctrl+1`, `Shift+A`, …).
- **Kernel-level remapping** (evdev grab + uinput injection) — works on
  Wayland, X11 and in games; no proprietary driver, no reverse engineering.
- **Guided calibration** — press the 12 buttons once, the tool learns what
  the firmware actually emits (it is quirkier than you'd think).
- **Multiple profiles** (TOML, per profile), instant toggle.
- **Headless daemon + GUI** — start the engine at login, the GUI just
  pilots it over a local socket.
- **Layout-aware key capture** (via xkbcommon): AZERTY, QWERTZ, BEPO…
  your `A` is the real `A`.
- **6 languages**: English, French, German, Spanish, Italian,
  Portuguese (Brazil).
- Clean dark theme with client-side decorations under Wayland (system
  decorations on X11).

## Installation

### Universal installer (any distro)

```bash
curl -fsSL https://raw.githubusercontent.com/4lador/razer-trinity-mapper/main/install.sh | bash
```

Downloads prebuilt binaries from GitHub Releases over HTTPS and installs
to `~/.local/bin` (add `--system` to install to `/usr/local/bin` instead).
The archive checksum is verified when the release publishes one; releases
are not GPG-signed. Prefer a package manager install below for tracked
upgrades and clean removal. Then follow the [requirements](#requirements)
steps. The install also sets up an **application launcher + icon** in
your applications menu, so Trinity Mapper starts like any other app
(`--uninstall` removes it).

### With udev rule + systemd service

```bash
curl -fsSL https://raw.githubusercontent.com/4lador/razer-trinity-mapper/main/install.sh \
  | bash -s -- --with-udev --with-service
```

Both steps apply directly: the udev rule grants the active session
access via `uaccess`, and the service is enabled right away (running
now and at login).

### Other install methods

<details>
<summary>Fedora / openSUSE (OBS repository — planned)</summary>

An OBS repository (`home:4lador:razer-trinity-mapper`) is planned but
**not published yet** — the `dnf`/`zypper` instructions will appear here
once it goes live. Meanwhile, use the installer or the `.deb` from the
releases page.

</details>

<details>
<summary>Debian / Ubuntu (.deb)</summary>

Grab the `.deb` from the [releases page](https://github.com/4lador/razer-trinity-mapper/releases)
(built on Ubuntu 22.04, works on Debian 12+ and Ubuntu 22.04+), then:

```bash
sudo apt install ./razer-trinity-mapper_*_amd64.deb
```

</details>

<details>
<summary>cargo install (Rust users)</summary>

```bash
cargo install --git https://github.com/4lador/razer-trinity-mapper trinity-daemon trinity-gui
```

Installs all three binaries (`trinity-daemon` and `trinity-ctl` come from
the same crate). Requires `libxkbcommon` development headers and
`pkg-config` to build.

</details>

<details>
<summary>From source</summary>

```bash
git clone https://github.com/4lador/razer-trinity-mapper
cd razer-trinity-mapper
just install-user
```

This resolves the effective cargo target directory before copying
(a `build.target-dir` override redirects builds away from
`target/`, which would silently install stale binaries). Without
`just`, use `cargo metadata --format-version 1 --no-deps |
jq -r .target_directory` to find it.

</details>

<details>
<summary>Arch Linux (AUR — when available)</summary>

```bash
yay -S razer-trinity-mapper
```

Arch users should prefer this package once available (tracked by pacman,
clean upgrades and removal).

</details>

### Requirements

- Linux with glibc ≥ 2.34 (Ubuntu 22.04+, Debian 12+, Fedora 38+, Arch,
  openSUSE) for the prebuilt binaries.
- `bash`, `curl` and `tar` for the install script.

After installing the binaries, set up the kernel module and permissions:

1. Load the `uinput` module (not loaded by default on some distros):

```bash
sudo modprobe uinput
echo uinput | sudo tee /etc/modules-load.d/uinput.conf   # at boot
```

2. Device access comes from the udev rule — no group membership needed
   for the mouse itself: the Naga Trinity (1532:0067) is tagged
   `uaccess`, so logind grants the active session access and revokes
   it on logout. For `/dev/uinput`, the daemon falls back to the
   `uinput` group (recent systemd versions already tag `/dev/uinput`
   with `uaccess`, but the tag only applies once your session is
   active — the service starting at login can race it). If you used
   `--with-udev`, the rule and the sysusers entry creating the group
   are already installed; otherwise:

```bash
sudo cp packaging/60-trinity-mapper.rules /etc/udev/rules.d/
sudo cp packaging/sysusers.d/trinity-mapper.conf /usr/lib/sysusers.d/
sudo systemd-sysusers
sudo udevadm control --reload && sudo udevadm trigger
```

   Then add yourself to the group (takes effect at the next login) —
   or let the GUI do it: when the daemon cannot access `/dev/uinput`,
   the GUI shows a banner with a one-click fix that runs the same
   commands through the system's polkit dialog:

```bash
sudo usermod -aG uinput $USER
```

3. Log out and back in (udev/logind changes require a new session).

4. Start the daemon as a systemd user service (see
   [Daemon service](#daemon-service)) and launch the GUI:

```bash
trinity-gui &
```

Without the service, run `trinity-daemon` by hand instead.

### Troubleshooting

<details>
<summary>Mouse completely stops responding after enabling remapping</summary>

The daemon holds an exclusive grab. Stop it and the mouse returns to
native mode:

```bash
systemctl --user stop trinity-mapper.service  # service installed
pkill -x trinity-daemon                       # daemon run by hand
```

</details>

<details>
<summary>"No such device" or "Permission denied" when starting the daemon</summary>

The `uinput` module is not loaded or you lack permissions. The GUI
detects both cases and offers a one-click fix (polkit dialog); by hand:

```bash
lsmod | grep uinput           # check module
sudo modprobe uinput          # load it
sudo groupadd uinput          # group for the /dev/uinput fallback
sudo usermod -aG uinput $USER # then log out and back in
```

Also make sure the udev rule is installed (see
[requirements](#requirements)) and that you logged out and back in
after installing it. When the daemon runs under systemd, its logs are
in the journal (see [Daemon service](#daemon-service)).

</details>

<details>
<summary>Keys are remapped to the wrong characters (AZERTY, QWERTZ…)</summary>

The GUI captures keys using your active keyboard layout (via xkbcommon).
Make sure your session exports the correct `XKB_DEFAULT_LAYOUT` or run the
recalibration from Settings → Diagnostics.

</details>

## Usage

1. Start the engine as a user service (see
   [Daemon service](#daemon-service)) or by hand: `trinity-daemon`.
2. Start the GUI: `trinity-gui`.
3. **First run**: launch the guided calibration and press the side buttons
   1 → 12 once.
4. Click a grid cell and press the key to assign (hold modifiers to build
   combos like `Ctrl+1`). Right-click a cell to clear it. Some side
   buttons emit firmware chords in one report (e.g. button 11 sends
   `Shift`+`` ² ``): when such a button is mapped, the companion codes
   are swallowed; unmapped buttons keep the raw passthrough.
5. The **active** toggle enables/disables remapping on the fly.

Profiles live in `~/.config/razer-trinity-mapper/profiles/` (one TOML
file per profile), next to `calibration.toml`.

## Daemon service

The daemon is meant to run as a **systemd user service**: started at
login, relaunched on crash (`Restart=on-failure`), stopped by the
manager.

### Enable it

```bash
./install.sh --with-service   # from a clone: installs and enables in one step
just service-install          # development checkout, same effect
```

Both run `daemon-reload` + `enable --now`: the service starts
immediately and at every login. If a daemon was started by hand, stop
it first — the device grab is exclusive, two instances conflict.

### Control it

The unit is a plain systemd user unit — drive it with `systemctl`:

```bash
systemctl --user status trinity-mapper.service
systemctl --user start trinity-mapper.service
systemctl --user stop trinity-mapper.service
```

`trinity-ctl status` shows the daemon state in a compact form (device,
enabled, profile, calibration) without touching the service.

In a development checkout, `just` wraps the same commands and adds
developer helpers:

```bash
just service-status   # systemctl --user status trinity-mapper.service
just service-start    # systemctl --user start trinity-mapper.service
just service-stop     # systemctl --user stop trinity-mapper.service
just deploy           # dev helper: rebuild, install to ~/.local/bin, restart if active
```

The GUI can drive the service too: a **Start the daemon** button
appears on the "daemon unreachable" card, and **Settings →
Diagnostics** has a restart button. Both go through D-Bus
(`org.freedesktop.systemd1`) — never a spawned process. When the unit
is not installed, the exact install commands are shown instead. There
is deliberately **no stop button in the GUI**: `Restart=on-failure`
does not relaunch a clean exit, so a stop belongs to the service
manager (`systemctl --user stop trinity-mapper.service`), never to the
daemon's shutdown request.

### Logs

```bash
journalctl --user -u trinity-mapper.service -f      # follow
journalctl --user -u trinity-mapper.service -n 100  # last 100 lines
```

## Uninstall

### Via install.sh

Installed with the one-liner (no cloned repo)?

```bash
curl -fsSL https://raw.githubusercontent.com/4lador/razer-trinity-mapper/main/install.sh \
  | bash -s -- --uninstall          # remove binaries + application launcher
```

From a clone:

```bash
./install.sh --uninstall          # remove binaries + application launcher
./install.sh --uninstall --all    # also remove the udev rule, the service
                                  # and the config (config asks first)
```

### Via pacman (AUR, when available)
```bash
sudo pacman -R razer-trinity-mapper
```

### Via apt (.deb)
```bash
sudo apt remove razer-trinity-mapper
```

User config (`~/.config/razer-trinity-mapper/`) is never removed by
package managers — delete it manually if you want a full cleanup.

## Keyboard shortcuts

Switch profiles from a key combination by binding `trinity-ctl` in your
desktop's shortcut settings:

| Desktop | Where to configure |
|---|---|
| KDE Plasma | System Settings → Shortcuts → Add Command |
| [GNOME](https://help.gnome.org/users/gnome-help/stable/keyboard.html) | Settings → Keyboard → Custom Shortcuts |
| [sway](https://man.archlinux.org/man/sway.5) | `bindsym $mod+F1 exec trinity-ctl profile mmo` in config |
| [i3](https://i3wm.org/docs/userguide.html#keybindings) | Same syntax as sway |
| Hyprland | `bind = $mod, F1, exec, trinity-ctl profile mmo` in hyprland.conf |
| [Xfce](https://docs.xfce.org/xfce/xfce4-settings/keyboard) | Settings → Keyboard → Application Shortcuts |
| Any X11 WM | [xbindkeys](https://man.archlinux.org/man/xbindkeys.1) |

## CLI

The daemon can also be driven from the CLI:

```bash
trinity-ctl status              # daemon state
trinity-ctl profiles            # list profiles
trinity-ctl profile mmo         # switch to a profile
```

Or directly over the Unix socket (JSON lines):

```bash
echo '{"type":"get_status"}' | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/trinity-mapper.sock
echo '{"type":"set_enabled","enabled":false}' | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/trinity-mapper.sock
```

## Architecture

Strict hexagonal architecture — a pure domain, adapters around it:

```
trinity-gui ──► trinity-app ◄── trinity-infra
trinity-daemon ─►    │
                    ▼
              trinity-core
```

| Crate | Role |
|---|---|
| `trinity-core` | Pure domain: buttons, key combos, profiles, calibration — zero I/O |
| `trinity-app` | Ports (traits), use cases, shared IPC protocol |
| `trinity-infra` | evdev, uinput, TOML and by-id adapters |
| `trinity-gui` | Iced GUI (composition root) |
| `trinity-daemon` | Headless engine + IPC (composition root) |

## Development

```bash
cargo test                              # unit tests
just test-integration                   # uinput tests (input/uinput groups)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
scripts/check-architecture.sh           # hexagonal dependency rule
just check                              # fmt + clippy + tests + arch + language
```

## Contributing

Bug reports, translations (one TOML file per language in
`crates/trinity-gui/locales/`) and pull requests are welcome.

## Credits

- Icons: [Material Design Icons](https://pictogrammers.com/library/mdi/)
  (Apache-2.0)
- Font: [Inter](https://rsms.me/inter/) (SIL OFL 1.1)
- GUI: [Iced](https://iced.rs) (MIT)

## License

Copyright (C) 2026 4lador

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option)
any later version. See [LICENSE](LICENSE).
