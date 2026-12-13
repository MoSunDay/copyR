#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${HOME}/.local"
SKIP_BUILD=0
INSTALL_SYSTEMD=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      PREFIX="$2"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --systemd)
      INSTALL_SYSTEMD=1
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: scripts/install.sh [--prefix DIR] [--skip-build] [--systemd]

Build and install copyR (pure Rust, pure Wayland) to PREFIX (default: ~/.local):
  - Binary : $PREFIX/bin/copyr
  - Desktop: $PREFIX/share/applications/copyr.desktop
  - Icon   : $PREFIX/share/icons/hicolor/scalable/apps/copyr.svg
  - Service: ~/.config/systemd/user/copyr.service (when --systemd is passed)
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

cd "$ROOT"
BIN="$ROOT/target/release/copyr"

if [[ "$SKIP_BUILD" -eq 0 ]] || [[ ! -x "$BIN" ]]; then
  echo "[1/4] Building optimized release binary..."
  cargo build --release -p copyr-app
else
  echo "[1/4] Using existing release binary: $BIN"
fi

echo "[2/4] Auditing zero X11 dynamic links..."
if ldd "$BIN" | grep -iE 'libX11|libxcb|libXau|libXdmcp|libXext' >/dev/null; then
  echo "FAIL: unexpected X11 library linked in $BIN" >&2
  ldd "$BIN" >&2
  exit 1
fi

echo "[3/4] Installing files under $PREFIX..."
install -Dm755 "$BIN" "$PREFIX/bin/copyr"
install -Dm644 "$ROOT/packaging/copyr.desktop" "$PREFIX/share/applications/copyr.desktop"
install -Dm644 "$ROOT/packaging/copyr.svg" "$PREFIX/share/icons/hicolor/scalable/apps/copyr.svg"
install -Dm644 "$ROOT/packaging/copyr.png" "$PREFIX/share/icons/hicolor/256x256/apps/copyr.png"
install -Dm644 "$ROOT/packaging/copyr.service" "$PREFIX/share/copyr/copyr.service"

if [[ "$INSTALL_SYSTEMD" -eq 1 ]]; then
  UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
  install -Dm644 "$ROOT/packaging/copyr.service" "$UNIT_DIR/copyr.service"
  echo "Installed systemd user unit: $UNIT_DIR/copyr.service"
  echo "Enable with: systemctl --user daemon-reload && systemctl --user enable --now copyr.service"
fi

echo "[4/4] Verifying installed binary..."
"$PREFIX/bin/copyr" --version
echo "Installed copyR successfully to $PREFIX/bin/copyr"
