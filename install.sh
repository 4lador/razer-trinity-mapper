#!/usr/bin/env bash
# razer-trinity-mapper installer — downloads the latest GitHub release.
#
# Usage:
#   ./install.sh                          # user install (~/.local/bin)
#   ./install.sh --system                 # system install (/usr/local/bin, sudo)
#   ./install.sh --with-udev              # also install the udev rule
#   ./install.sh --with-service           # also install and enable the systemd user service
#   ./install.sh --uninstall              # remove binaries + application launcher
#   ./install.sh --uninstall --all        # remove binaries + launcher + udev + systemd + config
set -euo pipefail

# Check prerequisites
if ! command -v curl >/dev/null 2>&1; then
    echo "error: curl is required but not installed"
    echo "hint: sudo apt install curl  # or your distro's equivalent"
    exit 1
fi
if ! command -v tar >/dev/null 2>&1; then
    echo "error: tar is required but not installed"
    exit 1
fi

REPO="4lador/razer-trinity-mapper"
PREFIX="$HOME/.local/bin"
WITH_UDEV=0
WITH_SERVICE=0
MODE="install"
REMOVE_ALL=0
BINARIES=(trinity-daemon trinity-gui trinity-ctl)

UDEV_RULE="/usr/lib/udev/rules.d/60-trinity-mapper.rules"
SYSUSERS_RULE="/usr/lib/sysusers.d/trinity-mapper.conf"
SERVICE_FILE="$HOME/.config/systemd/user/trinity-mapper.service"
CONFIG_DIR="$HOME/.config/razer-trinity-mapper"

DESKTOP_NAME="razer-trinity-mapper.desktop"
ICON_NAME="razer-trinity-mapper.png"
ICON_SIZES=(256x256 128x128 48x48 32x32 24x24 16x16)
DESKTOP_DIR_USER="$HOME/.local/share/applications"
DESKTOP_DIR_SYSTEM="/usr/share/applications"
ICONS_BASE_USER="$HOME/.local/share/icons/hicolor"
ICONS_BASE_SYSTEM="/usr/share/icons/hicolor"

for arg in "$@"; do
    case "$arg" in
        --system)       PREFIX="/usr/local/bin" ;;
        --with-udev)    WITH_UDEV=1 ;;
        --with-service) WITH_SERVICE=1 ;;
        --uninstall)    MODE="uninstall" ;;
        --all)          REMOVE_ALL=1 ;;
        *)              echo "unknown option: $arg"; exit 1 ;;
    esac
done

# --- Uninstall ---

uninstall() {
    echo "Uninstalling razer-trinity-mapper..."

    # Stop the daemon: through systemd when the service owns it, by
    # pid otherwise (never a command-line pattern match).
    if [ -f "$SERVICE_FILE" ]; then
        systemctl --user stop trinity-mapper.service 2>/dev/null || true
    fi
    if pgrep -x trinity-daemon >/dev/null 2>&1; then
        echo "  stopping daemon..."
        pkill -x trinity-daemon || true
        sleep 1
    fi

    # Remove binaries
    for bin in "${BINARIES[@]}"; do
        if [ -f "$PREFIX/$bin" ]; then
            if [ "$PREFIX" = "/usr/local/bin" ]; then
                sudo rm -f "$PREFIX/$bin"
            else
                rm -f "$PREFIX/$bin"
            fi
            echo "  removed: $PREFIX/$bin"
        fi
    done

    # Remove desktop entry and hicolor icons (both modes, not only --all)
    if [ "$PREFIX" = "/usr/local/bin" ]; then
        DESKTOP_DIR="$DESKTOP_DIR_SYSTEM"
        ICONS_BASE="$ICONS_BASE_SYSTEM"
    else
        DESKTOP_DIR="$DESKTOP_DIR_USER"
        ICONS_BASE="$ICONS_BASE_USER"
    fi
    if [ -f "$DESKTOP_DIR/$DESKTOP_NAME" ]; then
        if [ "$PREFIX" = "/usr/local/bin" ]; then
            sudo rm -f "$DESKTOP_DIR/$DESKTOP_NAME"
        else
            rm -f "$DESKTOP_DIR/$DESKTOP_NAME"
        fi
        echo "  removed: $DESKTOP_DIR/$DESKTOP_NAME"
    fi
    for size in "${ICON_SIZES[@]}"; do
        ICON_FILE="$ICONS_BASE/$size/apps/$ICON_NAME"
        if [ -f "$ICON_FILE" ]; then
            if [ "$PREFIX" = "/usr/local/bin" ]; then
                sudo rm -f "$ICON_FILE"
            else
                rm -f "$ICON_FILE"
            fi
            echo "  removed: $ICON_FILE"
        fi
    done

    if [ "$REMOVE_ALL" = 1 ]; then
        # Remove systemd service
        if [ -f "$SERVICE_FILE" ]; then
            systemctl --user disable --now trinity-mapper.service 2>/dev/null || true
            rm -f "$SERVICE_FILE"
            systemctl --user daemon-reload
            echo "  removed: $SERVICE_FILE"
        fi

        # Remove udev rule and sysusers entry
        if [ -f "$UDEV_RULE" ]; then
            sudo rm -f "$UDEV_RULE"
            sudo udevadm control --reload 2>/dev/null || true
            echo "  removed: $UDEV_RULE"
        fi
        if [ -f "$SYSUSERS_RULE" ]; then
            sudo rm -f "$SYSUSERS_RULE"
            echo "  removed: $SYSUSERS_RULE (the uinput group itself is kept)"
        fi

        # Remove config (profiles + calibration)
        if [ -d "$CONFIG_DIR" ]; then
            echo ""
            echo "  WARNING: this will delete your profiles and calibration:"
            echo "    $CONFIG_DIR"
            echo ""
            read -r -p "  Delete config? [y/N] " answer
            if [[ "$answer" =~ ^[Yy]$ ]]; then
                rm -rf "$CONFIG_DIR"
                echo "  removed: $CONFIG_DIR"
            else
                echo "  kept: $CONFIG_DIR"
            fi
        fi
    fi

    # Remove stale socket if present
    SOCK="${XDG_RUNTIME_DIR:-/tmp}/trinity-mapper.sock"
    if [ -S "$SOCK" ]; then
        rm -f "$SOCK"
        echo "  removed stale socket: $SOCK"
    fi

    echo ""
    if [ "$REMOVE_ALL" = 1 ]; then
        echo "Fully uninstalled."
    else
        echo "Binaries and application launcher removed."
        if [ -d "$CONFIG_DIR" ]; then
            echo "Config preserved at $CONFIG_DIR (use --uninstall --all to remove)."
        fi
        if [ -f "$UDEV_RULE" ]; then
            echo "Udev rule preserved (use --uninstall --all to remove)."
        fi
        if [ -f "$SERVICE_FILE" ]; then
            echo "Systemd service preserved (use --uninstall --all to remove)."
        fi
    fi
    exit 0
}

# Route to uninstall mode before any download/install logic.
if [ "$MODE" = "uninstall" ]; then
    uninstall
fi

# --- Install ---

# Detect architecture
ARCH="$(uname -m)"
case "$ARCH" in
    x86_64)  ARCH="x86_64" ;;
    aarch64) ARCH="aarch64" ;;
    *) echo "unsupported architecture: $ARCH"; exit 1 ;;
esac

echo "Fetching latest release..."
TAG="$(curl -s "https://api.github.com/repos/$REPO/releases/latest" | grep -o '"tag_name": *"[^"]*"' | head -1 | sed 's/.*"v\([^"]*\)"/\1/')"
if [ -z "$TAG" ]; then
    echo "error: could not determine latest release"
    echo "hint: check https://github.com/$REPO/releases"
    exit 1
fi
echo "Latest release: v$TAG"

TARBALL="razer-trinity-mapper-v$TAG-$ARCH.tar.gz"
URL="https://github.com/$REPO/releases/download/v$TAG/$TARBALL"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "Downloading $URL..."
if ! curl -sSLf -o "$TMPDIR/$TARBALL" "$URL"; then
    echo "error: download failed"
    echo "hint: prebuilt binaries may not be available yet for $ARCH"
    exit 1
fi

# Verify integrity when the release publishes a checksum
if curl -sSLf -o "$TMPDIR/$TARBALL.sha256" "$URL.sha256" 2>/dev/null; then
    echo "Verifying checksum..."
    if (cd "$TMPDIR" && sha256sum -c "$TARBALL.sha256" --status); then
        echo "Checksum OK."
    else
        echo "error: checksum mismatch - the downloaded file is corrupted"
        exit 1
    fi
else
    echo "warning: no checksum published for this release, skipping verification"
fi

tar -xzf "$TMPDIR/$TARBALL" -C "$TMPDIR"

# Install binaries
mkdir -p "$PREFIX"
if [ "$PREFIX" = "/usr/local/bin" ]; then
    sudo install -Dm755 "$TMPDIR/trinity-daemon" "$PREFIX/trinity-daemon"
    sudo install -Dm755 "$TMPDIR/trinity-gui" "$PREFIX/trinity-gui"
    sudo install -Dm755 "$TMPDIR/trinity-ctl" "$PREFIX/trinity-ctl"
else
    install -Dm755 "$TMPDIR/trinity-daemon" "$PREFIX/trinity-daemon"
    install -Dm755 "$TMPDIR/trinity-gui" "$PREFIX/trinity-gui"
    install -Dm755 "$TMPDIR/trinity-ctl" "$PREFIX/trinity-ctl"
fi
echo "Binaries installed to $PREFIX"

# Application launcher: desktop entry + hicolor PNG icons, installed by default
echo "Installing application launcher..."
if [ "$PREFIX" = "/usr/local/bin" ]; then
    DESKTOP_DIR="$DESKTOP_DIR_SYSTEM"
    ICONS_BASE="$ICONS_BASE_SYSTEM"
    sudo install -Dm644 "$TMPDIR/packaging/$DESKTOP_NAME" "$DESKTOP_DIR/$DESKTOP_NAME"
    for size in "${ICON_SIZES[@]}"; do
        sudo install -Dm644 "$TMPDIR/packaging/icons/hicolor/$size/apps/$ICON_NAME" \
            "$ICONS_BASE/$size/apps/$ICON_NAME"
    done
else
    DESKTOP_DIR="$DESKTOP_DIR_USER"
    ICONS_BASE="$ICONS_BASE_USER"
    install -Dm644 "$TMPDIR/packaging/$DESKTOP_NAME" "$DESKTOP_DIR/$DESKTOP_NAME"
    for size in "${ICON_SIZES[@]}"; do
        install -Dm644 "$TMPDIR/packaging/icons/hicolor/$size/apps/$ICON_NAME" \
            "$ICONS_BASE/$size/apps/$ICON_NAME"
    done
fi
echo "Application launcher installed to $DESKTOP_DIR"
if command -v update-desktop-database >/dev/null 2>&1; then
    if [ "$PREFIX" = "/usr/local/bin" ]; then
        sudo update-desktop-database "$DESKTOP_DIR" 2>/dev/null || true
    else
        update-desktop-database "$DESKTOP_DIR" 2>/dev/null || true
    fi
fi

# Optional: udev rule
if [ "$WITH_UDEV" = 1 ]; then
    echo "Installing udev rule..."
    sudo install -Dm644 "$TMPDIR/60-trinity-mapper.rules" /usr/lib/udev/rules.d/60-trinity-mapper.rules
    # The rule's /dev/uinput fallback needs the uinput group, which
    # does not exist on every distro: ship a sysusers entry and apply
    # it right away.
    if [ -f "$TMPDIR/sysusers.d/trinity-mapper.conf" ]; then
        sudo install -Dm644 "$TMPDIR/sysusers.d/trinity-mapper.conf" "$SYSUSERS_RULE"
        sudo systemd-sysusers 2>/dev/null || true
        echo "uinput group: $SYSUSERS_RULE (add yourself with the GUI fix button"
        echo "or: sudo usermod -aG uinput $USER, then log out and back in)"
    fi
    sudo udevadm control --reload
    sudo udevadm trigger
fi

# Optional: systemd user service
if [ "$WITH_SERVICE" = 1 ]; then
    echo "Installing systemd user service..."
    mkdir -p "$HOME/.config/systemd/user"
    sed "s|%h/.local/bin|$PREFIX|" "$TMPDIR/trinity-mapper.service" \
        > "$HOME/.config/systemd/user/trinity-mapper.service"
    systemctl --user daemon-reload
    if systemctl --user is-active --quiet trinity-mapper.service; then
        echo "note: the daemon is already managed by the service - it keeps"
        echo "      running, and the next restart picks up the new binaries."
    elif pgrep -x trinity-daemon >/dev/null 2>&1; then
        echo "note: a trinity-daemon process is already running outside systemd."
        echo "      stop it (kill <pid>) so the service can take over the device:"
        echo "      the daemon grabs the mouse exclusively, two instances conflict."
    fi
    if systemctl --user enable --now trinity-mapper.service; then
        echo "Service enabled: it is running now and starts at login."
    else
        echo "warning: could not enable the service, do it later with:"
        echo "  systemctl --user enable --now trinity-mapper.service"
    fi
fi

echo ""
echo "Done. Next steps:"
echo "  1. sudo modprobe uinput"
echo "     echo uinput | sudo tee /etc/modules-load.d/uinput.conf  # at boot"
if [ "$WITH_UDEV" = 1 ]; then
    echo "  2. Log out and back in: uaccess grants the active session access"
    echo "     to the mouse (no group membership needed)"
else
    echo "  2. Install the udev rule for device access (no group needed):"
    echo "     ./install.sh --with-udev"
    echo "     then log out and back in"
fi
if [ "$WITH_SERVICE" = 1 ]; then
    echo "  3. Start the GUI: trinity-gui (the daemon is managed by the service)"
else
    echo "  3. Start the daemon: trinity-daemon"
    echo "  4. Start the GUI: trinity-gui"
fi
echo ""
echo "To uninstall: ./install.sh --uninstall"
echo "See README for full instructions."
