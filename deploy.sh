#!/usr/bin/env bash
# =============================================================================
# tmms — deployment script
# Supports: Debian/Ubuntu, Termux (Android)
# Usage:
#   ./deploy.sh               # build + install
#   ./deploy.sh --uninstall   # remove installed files
# =============================================================================
set -euo pipefail

BINARY_NAME="tmms"
CONFIG_DIR="$HOME/.config/tmms"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# ---------------------------------------------------------------------------
# Detect environment
# ---------------------------------------------------------------------------
detect_env() {
    if [ -n "${TERMUX_VERSION:-}" ] || [ -d "/data/data/com.termux" ]; then
        ENV="termux"
        INSTALL_DIR="$HOME/bin"
        MAN_DIR="${PREFIX:-/data/data/com.termux/files/usr}/share/man/man1"
        SUDO=""
    else
        ENV="debian"
        INSTALL_DIR="/usr/local/bin"
        MAN_DIR="/usr/local/share/man/man1"
        SUDO="sudo"
    fi
}

# ---------------------------------------------------------------------------
# Install system dependencies
# ---------------------------------------------------------------------------
install_deps() {
    echo "→ Installing system dependencies..."
    case "$ENV" in
        termux)
            # ncurses in Termux already includes wide-char support
            # Rust is available directly via apt on Termux
            apt install -y ncurses mpv rust pkg-config
            ;;
        debian)
            $SUDO apt-get update -qq
            $SUDO apt-get install -y \
                libncursesw5-dev \
                mpv \
                pkg-config \
                build-essential \
                curl
            ;;
    esac
}

# ---------------------------------------------------------------------------
# Install Rust via rustup (Debian only — Termux installs it via apt above)
# ---------------------------------------------------------------------------
install_rust() {
    if command -v cargo &>/dev/null; then
        echo "→ Rust already installed ($(cargo --version))"
        return
    fi

    echo "→ Installing Rust via rustup..."
    read -r -p "  Rust is not installed. Install via rustup? [y/N] " answer
    if [[ ! "$answer" =~ ^[yY]$ ]]; then
        echo "  Aborting. Please install Rust manually: https://rustup.rs"
        exit 1
    fi
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path
    # shellcheck source=/dev/null
    source "$HOME/.cargo/env"
}

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------
build() {
    echo "→ Building tmms (release)..."
    cd "$SCRIPT_DIR"

    # On Termux, pkg-config may expose 'ncurses' rather than 'ncursesw'.
    # Force the ncurses crate to link the right library.
    if [ "$ENV" = "termux" ]; then
        export NCURSES_RS_RUSTC_LINK_LIB="ncursesw"
    fi

    cargo build --release
    echo "  Built: $SCRIPT_DIR/target/release/$BINARY_NAME"
}

# ---------------------------------------------------------------------------
# Install binary + default config
# ---------------------------------------------------------------------------
install_files() {
    echo "→ Installing binary to $INSTALL_DIR/$BINARY_NAME..."
    mkdir -p "$INSTALL_DIR"
    $SUDO install -m 755 "$SCRIPT_DIR/target/release/$BINARY_NAME" "$INSTALL_DIR/$BINARY_NAME"
    echo "→ Installing manual page to $MAN_DIR/$BINARY_NAME.1..."
    $SUDO install -D -m 644 "$SCRIPT_DIR/files/tmms.1" "$MAN_DIR/$BINARY_NAME.1"

    # Install default config (only if none exists yet)
    if [ ! -f "$CONFIG_DIR/config.toml" ]; then
        echo "→ Installing default config to $CONFIG_DIR/config.toml..."
        mkdir -p "$CONFIG_DIR"
        cp "$SCRIPT_DIR/files/config.toml" "$CONFIG_DIR/config.toml"
    else
        echo "  Config already exists at $CONFIG_DIR/config.toml — not overwriting."
    fi

    echo ""
    echo "✓ tmms installed successfully!"
    echo "  Binary : $INSTALL_DIR/$BINARY_NAME"
    echo "  Config : $CONFIG_DIR/config.toml"
    echo "  Manual : man $BINARY_NAME"
    echo ""
    echo "  Usage  : tmms /path/to/music/dir"
    echo "           tmms playlist.m3u"
}

# ---------------------------------------------------------------------------
# Uninstall
# ---------------------------------------------------------------------------
uninstall() {
    detect_env
    echo "→ Removing $INSTALL_DIR/$BINARY_NAME..."
    $SUDO rm -f "$INSTALL_DIR/$BINARY_NAME" "$MAN_DIR/$BINARY_NAME.1"
    echo "→ Config kept at $CONFIG_DIR (remove manually if desired)"
    echo "✓ Uninstalled."
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------
if [ "${1:-}" = "--uninstall" ]; then
    uninstall
    exit 0
fi

detect_env
echo "=== tmms deploy ==="
echo "  Environment : $ENV"
echo "  Install dir : $INSTALL_DIR"
echo ""

install_deps
install_rust
build
install_files

