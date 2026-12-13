#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "[1/5] Checking source file line count limit (<= 400 lines)..."
violations=0
while IFS= read -r -d '' file; do
  lines=$(wc -l < "$file")
  if (( lines > 400 )); then
    echo "FAIL: $file has $lines lines (limit 400)"
    violations=$((violations + 1))
  fi
done < <(find crates -type f -name '*.rs' -print0)
if (( violations > 0 )); then
  exit 1
fi
echo "OK: all Rust source files <= 400 lines"

echo "[2/5] Checking zero X11 dependency policy (normal + dev)..."
if cargo tree --workspace --edges normal,dev 2>/dev/null | grep -iE '\b(x11rb|x11-dl|x11|xcb|arboard)\b' >/dev/null; then
  echo "FAIL: forbidden X11 dependency detected in workspace dependency tree!"
  cargo tree --workspace --edges normal,dev | grep -iE '\b(x11rb|x11-dl|x11|xcb|arboard)\b'
  exit 1
fi
echo "OK: zero X11 dependencies"

echo "[3/5] Checking formatting..."
cargo fmt --all -- --check

echo "[4/5] Running clippy (-D warnings)..."
cargo clippy --workspace --all-targets -- -D warnings

echo "[5/5] Running workspace tests in headless mode (detached from Wayland/X11/DBus)..."
WAYLAND_DISPLAY="" DISPLAY="" DBUS_SESSION_BUS_ADDRESS="" cargo test --workspace

echo "ALL CHECKS PASSED"
