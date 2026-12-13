#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MODE="apply"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      MODE="dry-run"
      shift
      ;;
    --apply)
      MODE="apply"
      shift
      ;;
    --rollback)
      MODE="rollback"
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: scripts/migrate-from-copyq.sh [--dry-run | --apply | --rollback]

Safely migrate CopyQ options, shortcuts, and Wayfire bindings to copyR:
  --dry-run   Preview imported config.toml, Wayfire managed block, and conflicts without editing any files.
  --apply     Import ~/.config/copyq/ -> ~/.config/copyr/config.toml, back up ~/.config/wayfire.ini,
              sync copyR managed bindings, and switch Wayfire autostart from copyq to copyr.
  --rollback  Restore the backed-up ~/.config/wayfire.ini (or strip copyR managed block) to return to CopyQ.
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

resolve_copyr_bin() {
  if [[ -x "$ROOT/target/release/copyr" ]]; then
    echo "$ROOT/target/release/copyr"
  elif command -v copyr >/dev/null 2>&1; then
    command -v copyr
  elif [[ -x "$ROOT/target/debug/copyr" ]]; then
    echo "$ROOT/target/debug/copyr"
  else
    echo "Building copyr binary..." >&2
    cargo build --release -p copyr-app --manifest-path "$ROOT/Cargo.toml" >&2
    echo "$ROOT/target/release/copyr"
  fi
}

BIN="$(resolve_copyr_bin)"
CFG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}"
WAYFIRE_INI="$CFG_DIR/wayfire.ini"
BACKUP_DIR="$CFG_DIR/copyr/backups"
LATEST_MARKER="$BACKUP_DIR/latest-wayfire-backup"

if [[ "$MODE" == "dry-run" ]]; then
  echo "=== copyR CopyQ Migration (DRY RUN) ==="
  "$BIN" import-copyq --dry-run
  if [[ -f "$WAYFIRE_INI" ]]; then
    echo ""
    echo "--- DRY RUN: Wayfire [autostart] / legacy copyq lines check ---"
    grep -nE '(copyq|binding_copyq|command_copyq)' "$WAYFIRE_INI" || echo "(no copyq lines in $WAYFIRE_INI)"
  fi
  echo ""
  echo "DRY RUN finished cleanly (0 files modified)."
  exit 0
fi

if [[ "$MODE" == "rollback" ]]; then
  echo "=== copyR Rollback to CopyQ ==="
  if [[ -f "$LATEST_MARKER" ]]; then
    BAK="$(cat "$LATEST_MARKER")"
    if [[ -f "$BAK" ]]; then
      cp -a "$BAK" "$WAYFIRE_INI"
      echo "Restored $WAYFIRE_INI from backup: $BAK"
      exit 0
    fi
  fi
  "$BIN" import-copyq --rollback-wayfire
  exit 0
fi

echo "=== copyR CopyQ Migration (APPLY) ==="
mkdir -p "$BACKUP_DIR"

if [[ -f "$WAYFIRE_INI" ]]; then
  TS="$(date +%Y%m%d-%H%M%S)"
  BAK="$BACKUP_DIR/wayfire.ini.${TS}.bak"
  cp -a "$WAYFIRE_INI" "$BAK"
  printf '%s\n' "$BAK" > "$LATEST_MARKER"
  echo "Backed up $WAYFIRE_INI -> $BAK"

  # Comment out legacy copyq autostart / binding_copyq_* lines so copyR bindings never collide.
  python3 - "$WAYFIRE_INI" <<'PY'
import pathlib, re, sys

p = pathlib.Path(sys.argv[1])
lines = p.read_text(encoding="utf-8").splitlines(keepends=True)
out = []
in_autostart = False
for line in lines:
    stripped = line.strip()
    if stripped.startswith("[") and stripped.endswith("]"):
        in_autostart = (stripped.lower() == "[autostart]")
        out.append(line)
        continue
    if stripped.startswith("#"):
        out.append(line)
        continue
    if in_autostart and re.match(r'^copyq\s*=', stripped):
        out.append("# [migrated-to-copyr] " + line)
        out.append("copyr = copyr\n")
    elif re.match(r'^(binding|command)_(copyq|screenshot_clip)\b', stripped):
        out.append("# [migrated-to-copyr] " + line)
    else:
        out.append(line)
p.write_text("".join(out), encoding="utf-8")
PY
fi

"$BIN" import-copyq --sync-wayfire

# If legacy wayfire binding_screenshot_clip included Shift+Print, preserve it in copyR config and re-sync.
if [[ -f "$WAYFIRE_INI" ]] && grep -qE '^# \[migrated-to-copyr\] binding_screenshot_clip.*<shift> KEY_(SYSRQ|PRINT)' "$WAYFIRE_INI"; then
  COPYR_CFG="$CFG_DIR/copyr/config.toml"
  if [[ -f "$COPYR_CFG" ]] && grep -q '^screenshot = \["Ctrl+Alt+A"\]$' "$COPYR_CFG"; then
    sed -i 's/^screenshot = \["Ctrl+Alt+A"\]$/screenshot = ["Ctrl+Alt+A", "Shift+Print"]/' "$COPYR_CFG"
    "$BIN" import-copyq --sync-wayfire >/dev/null || true
  fi
fi

echo ""
echo "Migration complete! Rollback anytime with: scripts/migrate-from-copyq.sh --rollback"
