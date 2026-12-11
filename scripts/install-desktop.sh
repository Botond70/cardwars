#!/usr/bin/env bash
# Build the desktop game in release mode and install it for the current user.
#
#   scripts/install-desktop.sh              build, install, and keep it updated
#   scripts/install-desktop.sh --copy-only  install the last release build (no cargo)
#   scripts/install-desktop.sh --uninstall  remove the binary, launcher and watcher
#
# The account server comes from GEMKNIGHT_DESKTOP_SERVER in .cargo/config.toml;
# set GEMKNIGHT_DESKTOP_SERVER in the environment to build against another one.
#
# Installing also enables a systemd user unit that watches
# target/release/gemknight: every later `cargo build --release` (or a rerun of
# this script) replaces the installed copy automatically.
#
# The desktop binary reads card data from this repository's data/ folder at
# run time, so keep the repository where it is.
#
# INSTALL_DIR (default ~/.cargo/bin, already on PATH for cargo users) picks
# where the binary goes.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILT="$REPO/target/release/gemknight"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.cargo/bin}"
TARGET="$INSTALL_DIR/gemknight"
APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
LAUNCHER="$APPS_DIR/gemknight.desktop"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
UNIT=gemknight-install

copy_binary() {
    [[ -x "$BUILT" ]] || { echo "No release build at $BUILT" >&2; exit 1; }
    mkdir -p "$INSTALL_DIR"
    # Copy beside the target, then rename over it: atomic, and it works even
    # while the old version is running.
    install -m 755 "$BUILT" "$TARGET.new"
    mv -f "$TARGET.new" "$TARGET"
    echo "Installed $TARGET"
}

write_launcher() {
    mkdir -p "$APPS_DIR"
    cat > "$LAUNCHER" <<EOF
[Desktop Entry]
Type=Application
Name=Gemaevra - Card Wars
Comment=Card battle game
Exec=$TARGET
Icon=applications-games
Terminal=false
Categories=Game;CardGame;
EOF
    echo "Launcher written to $LAUNCHER"
}

enable_watcher() {
    if ! command -v systemctl >/dev/null || ! systemctl --user show-environment >/dev/null 2>&1; then
        echo "No systemd user session: rerun this script after each rebuild instead." >&2
        return
    fi
    mkdir -p "$UNIT_DIR"
    cat > "$UNIT_DIR/$UNIT.path" <<EOF
[Unit]
Description=Reinstall Gemaevra when its release build changes

[Path]
PathChanged=$BUILT
Unit=$UNIT.service

[Install]
WantedBy=default.target
EOF
    cat > "$UNIT_DIR/$UNIT.service" <<EOF
[Unit]
Description=Install the Gemaevra release build

[Service]
Type=oneshot
Environment=INSTALL_DIR=$INSTALL_DIR
ExecStart=$REPO/scripts/install-desktop.sh --copy-only
EOF
    systemctl --user daemon-reload
    systemctl --user enable --now "$UNIT.path" >/dev/null
    echo "Watching $BUILT: release rebuilds now replace the installed copy"
}

uninstall() {
    if command -v systemctl >/dev/null; then
        systemctl --user disable --now "$UNIT.path" >/dev/null 2>&1 || true
        rm -f "$UNIT_DIR/$UNIT.path" "$UNIT_DIR/$UNIT.service"
        systemctl --user daemon-reload 2>/dev/null || true
    fi
    rm -f "$TARGET" "$LAUNCHER"
    echo "Removed $TARGET, the launcher and the watcher"
}

case "${1:-}" in
    --copy-only) copy_binary ;;
    --uninstall) uninstall ;;
    "")
        echo "Building the desktop release (server: ${GEMKNIGHT_DESKTOP_SERVER:-from .cargo/config.toml})"
        # The watcher would also fire on this build; install here directly.
        cargo build --release --manifest-path "$REPO/Cargo.toml" --bin gemknight
        copy_binary
        write_launcher
        enable_watcher
        ;;
    *) sed -n '2,20p' "$0"; exit 2 ;;
esac
