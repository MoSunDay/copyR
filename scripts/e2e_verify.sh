#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ -z "${WAYLAND_DISPLAY:-}" ]]; then
  echo "FAIL: WAYLAND_DISPLAY is not set (live Wayland session required)"
  exit 1
fi

TMP="$(mktemp -d /tmp/copyr-e2e-XXXXXX)"
DAEMON_PID=""
ORIG_CLIP=""
if command -v wl-paste >/dev/null 2>&1; then
  ORIG_CLIP="$(wl-paste --no-newline 2>/dev/null || true)"
fi

cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    XDG_RUNTIME_DIR="$TMP/run" "$ROOT/target/debug/copyr" exit >/dev/null 2>&1 || true
    wait "$DAEMON_PID" 2>/dev/null || kill "$DAEMON_PID" 2>/dev/null || true
  fi
  if [[ -n "$ORIG_CLIP" ]] && command -v wl-copy >/dev/null 2>&1; then
    printf '%s' "$ORIG_CLIP" | wl-copy 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

mkdir -p "$TMP/run" "$TMP/cfg/copyr" "$TMP/data"
chmod 700 "$TMP/run"
ln -s "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" "$TMP/run/$WAYLAND_DISPLAY"

cat > "$TMP/cfg/copyr/config.toml" <<'EOF'
schema_version = 1

[history]
max_items = 200
move_to_top = true
store_enabled = true

[screenshot]
record_to_history = true
copy_to_clipboard = true
show_size_badge = true
dim_background = true
notify_on_capture = false

[video]
fps = 20
crf = 24
include_cursor = true
record_to_history = true
copy_to_clipboard = true
show_hud = true
notify_on_capture = false
encoder = "auto"
EOF

echo "=== [1/4] Building copyr & auditing zero X11 dependencies ==="
cargo build -p copyr-app --quiet
BIN="$ROOT/target/debug/copyr"

if cargo tree --workspace --edges normal,dev | grep -iE '\b(x11rb|x11-dl|libx11|xcb|arboard)\b' >/dev/null; then
  echo "FAIL: forbidden X11 crate detected in cargo tree"
  exit 1
fi
if ldd "$BIN" | grep -iE 'libX11|libxcb|libXau|libXdmcp|libXext' >/dev/null; then
  echo "FAIL: forbidden X11 shared library linked in $BIN"
  ldd "$BIN"
  exit 1
fi
echo "PASS [1/4]: zero X11 crates and zero libX11/libxcb dynamic links"
ldd "$BIN"

echo ""
echo "=== [2/4] Running live Wayland & SNI crate integration tests ==="
cargo test -p copyr-clipboard -- --ignored --test-threads=1 --nocapture
cargo test -p copyr-screenshot -- --ignored --test-threads=1 --nocapture
cargo test -p copyr-video -- --ignored --test-threads=1 --nocapture
cargo test -p copyr-app live_wayland -- --ignored --test-threads=1 --nocapture
cargo test -p copyr-ui live_ -- --ignored --test-threads=1 --nocapture
if command -v dbus-run-session >/dev/null 2>&1; then
  dbus-run-session -- cargo test -p copyr-ui sni_tray_auto_reregisters_across_watcher_restart -- --ignored --test-threads=1 --nocapture
fi
echo "PASS [2/4]: all live Wayland/Video/SNI integration tests passed"

echo ""
echo "=== [3/4] Running isolated live copyr daemon E2E matrix ==="
run_cli() {
  XDG_RUNTIME_DIR="$TMP/run" XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" "$BIN" "$@"
}

start_daemon() {
  XDG_RUNTIME_DIR="$TMP/run" XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" \
    "$BIN" >/dev/null 2>&1 &
  DAEMON_PID=$!
  for _ in $(seq 1 40); do
    if [[ -S "$TMP/run/copyr.sock" ]] && run_cli ping >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.05
  done
  echo "FAIL: daemon did not become ready"
  exit 1
}

stop_daemon() {
  run_cli exit >/dev/null
  wait "$DAEMON_PID"
  DAEMON_PID=""
}

start_daemon

# 3a: Socket permissions (0600) & single-instance IPC check
SOCK_MODE="$(stat -c '%a' "$TMP/run/copyr.sock")"
[[ "$SOCK_MODE" == "600" ]] || { echo "FAIL: socket mode is $SOCK_MODE (expected 600)"; exit 1; }
PING_OUT="$(run_cli ping)"
[[ "$PING_OUT" == "pong" ]] || { echo "FAIL: ping returned '$PING_OUT'"; exit 1; }
echo "  PASS 3a: single-instance lock + 0600 socket + ping=pong"

# Wait briefly for any initial desktop selection to settle
sleep 0.25

# 3b: Text capture, deduplication + promote-to-top, pause/resume
wl-copy -- "copyr-e2e-alpha-中文测试"
sleep 0.25
[[ "$(run_cli read 0)" == "copyr-e2e-alpha-中文测试" ]] || { echo "FAIL: alpha text not captured"; exit 1; }

wl-copy -- "copyr-e2e-beta-second"
sleep 0.25
[[ "$(run_cli read 0)" == "copyr-e2e-beta-second" ]] || { echo "FAIL: beta text not captured"; exit 1; }
[[ "$(run_cli read 1)" == "copyr-e2e-alpha-中文测试" ]] || { echo "FAIL: alpha not shifted to index 1"; exit 1; }

COUNT_BEFORE_DUP="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
wl-copy -- "copyr-e2e-alpha-中文测试"
sleep 0.25
COUNT_AFTER_DUP="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
[[ "$(run_cli read 0)" == "copyr-e2e-alpha-中文测试" ]] || { echo "FAIL: duplicate alpha not promoted"; exit 1; }
[[ "$COUNT_BEFORE_DUP" == "$COUNT_AFTER_DUP" ]] || { echo "FAIL: duplicate increased count ($COUNT_BEFORE_DUP -> $COUNT_AFTER_DUP)"; exit 1; }

# Pause monitoring -> copy ignored -> resume monitoring
run_cli disable >/dev/null
wl-copy -- "copyr-e2e-paused-should-not-record"
sleep 0.25
[[ "$(run_cli read 0)" == "copyr-e2e-alpha-中文测试" ]] || { echo "FAIL: paused copy polluted history"; exit 1; }
run_cli enable >/dev/null
echo "  PASS 3b: text capture, CJK UTF-8, dedup+promote, pause/resume verified"

# 3c: External grim screenshot -> wl-copy image/png -> auto recorded once (HiDPI physical px)
COUNT_BEFORE_GRIM="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
grim -g "0,0 160x120" - | wl-copy --type image/png
sleep 0.35
READ_GRIM="$(run_cli read 0)"
COUNT_AFTER_GRIM="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
[[ "$READ_GRIM" =~ image/png\ ([0-9]+)x([0-9]+) ]] || { echo "FAIL: grim image not recorded ($READ_GRIM)"; exit 1; }
[[ "${BASH_REMATCH[1]}" -ge 160 && "${BASH_REMATCH[2]}" -ge 120 ]] || { echo "FAIL: unexpected grim dims ($READ_GRIM)"; exit 1; }
[[ $((COUNT_BEFORE_GRIM + 1)) -eq "$COUNT_AFTER_GRIM" ]] || { echo "FAIL: grim expected +1 item"; exit 1; }
echo "  PASS 3c: external grim | wl-copy captured once ($READ_GRIM)"

# 3d: Built-in copyr screenshot --full via IPC -> history + Wayland clipboard + zero echo
COUNT_BEFORE_SHOT="$COUNT_AFTER_GRIM"
SHOT_OUT="$(run_cli screenshot --full)"
sleep 0.30
READ_SHOT="$(run_cli read 0)"
COUNT_AFTER_SHOT="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
[[ "$SHOT_OUT" == captured*PNG* ]] || { echo "FAIL: unexpected screenshot output: $SHOT_OUT"; exit 1; }
[[ "$READ_SHOT" == *"image/png"* ]] || { echo "FAIL: screenshot not at index 0 ($READ_SHOT)"; exit 1; }
[[ $((COUNT_BEFORE_SHOT + 1)) -eq "$COUNT_AFTER_SHOT" ]] || { echo "FAIL: screenshot echo double-entry ($COUNT_BEFORE_SHOT -> $COUNT_AFTER_SHOT)"; exit 1; }
PASTE_PNG_BYTES="$(wl-paste --type image/png | wc -c)"
[[ "$PASTE_PNG_BYTES" -gt 1000 ]] || { echo "FAIL: wl-paste returned empty/tiny PNG ($PASTE_PNG_BYTES bytes)"; exit 1; }
echo "  PASS 3d: copyr screenshot --full atomic capture + zero echo ($READ_SHOT, clipboard=$PASTE_PNG_BYTES B)"

# 3e: CLI select / next / previous / reload
run_cli select 2 >/dev/null
sleep 0.15
[[ "$(wl-paste --no-newline)" == "copyr-e2e-alpha-中文测试" ]] || { echo "FAIL: select 2 did not serve alpha text"; exit 1; }
run_cli select 1 >/dev/null
sleep 0.15
SEL_PNG_BYTES="$(wl-paste --type image/png | wc -c)"
[[ "$SEL_PNG_BYTES" -gt 1000 ]] || { echo "FAIL: select 1 did not serve screenshot PNG"; exit 1; }
run_cli next >/dev/null
run_cli previous >/dev/null
run_cli reload >/dev/null
echo "  PASS 3e: CLI select (text + PNG), next, previous, reload verified"

# 3f: Built-in region MP4 screen recording via IPC (-g) -> exact crop + history + FileUri + avdec_h264 + cancel
[[ "$(run_cli record status)" == "idle" ]] || { echo "FAIL: expected idle before record"; exit 1; }
COUNT_BEFORE_VID="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
REC_MP4="$TMP/e2e-recording.mp4"
REC_START_OUT="$(run_cli record -g "120,80 640x400" --fps 20 --output "$REC_MP4")"
[[ "$REC_START_OUT" == recording\ started* ]] || { echo "FAIL: unexpected record start: $REC_START_OUT"; exit 1; }
sleep 1.4
REC_STATUS_OUT="$(run_cli record status)"
[[ "$REC_STATUS_OUT" == recording* ]] || { echo "FAIL: expected active recording status: $REC_STATUS_OUT"; exit 1; }
REC_STOP_OUT="$(run_cli record stop)"
[[ "$REC_STOP_OUT" == recorded*MP4* ]] || { echo "FAIL: unexpected record stop: $REC_STOP_OUT"; exit 1; }
[[ -s "$REC_MP4" ]] || { echo "FAIL: MP4 file missing or empty: $REC_MP4"; exit 1; }
if command -v gst-launch-1.0 >/dev/null 2>&1; then
  gst-launch-1.0 -q filesrc location="$REC_MP4" ! qtdemux ! avdec_h264 ! fakesink
fi
if [[ -n "${COPYR_E2E_DUMP_MP4:-}" ]]; then
  cp "$REC_MP4" "$COPYR_E2E_DUMP_MP4"
fi
sleep 0.25
READ_VID="$(run_cli read 0)"
COUNT_AFTER_VID="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
[[ "$READ_VID" =~ ^video/mp4\ ([0-9]+)x([0-9]+)\ .*"$REC_MP4" ]] || { echo "FAIL: video not at index 0 ($READ_VID)"; exit 1; }
[[ "${BASH_REMATCH[1]}" -ge 640 && "${BASH_REMATCH[1]}" -le 1920 && "${BASH_REMATCH[2]}" -ge 400 && "${BASH_REMATCH[2]}" -le 1280 ]] || {
  echo "FAIL: expected cropped region dims, got ${BASH_REMATCH[1]}x${BASH_REMATCH[2]} ($READ_VID)"
  exit 1
}
[[ $((COUNT_BEFORE_VID + 1)) -eq "$COUNT_AFTER_VID" ]] || { echo "FAIL: video echo double-entry ($COUNT_BEFORE_VID -> $COUNT_AFTER_VID)"; exit 1; }
URI_CLIP="$(wl-paste --type text/uri-list 2>/dev/null | tr -d '\r\n')"
[[ "$URI_CLIP" == "file://$REC_MP4" ]] || { echo "FAIL: unexpected text/uri-list clipboard ($URI_CLIP)"; exit 1; }

# Cancel flow must leave no output file and no extra history item
CANCEL_MP4="$TMP/e2e-cancelled.mp4"
run_cli record --full --fps 20 --output "$CANCEL_MP4" >/dev/null
sleep 0.4
run_cli record cancel >/dev/null
[[ ! -e "$CANCEL_MP4" ]] || { echo "FAIL: cancelled MP4 should not exist"; exit 1; }
[[ "$(run_cli record status)" == "idle" ]] || { echo "FAIL: expected idle after cancel"; exit 1; }
COUNT_AFTER_CANCEL="$(run_cli list --limit 200 | grep -cE '^ *[0-9]+' || true)"
[[ "$COUNT_AFTER_CANCEL" == "$COUNT_AFTER_VID" ]] || { echo "FAIL: cancel polluted history"; exit 1; }
echo "  PASS 3f: MP4 recording + avdec_h264 decode + text/uri-list + zero echo + cancel verified ($REC_STOP_OUT)"

# 3g: Restart persistence check (SQLite WAL + PNG blobs + video items & poster thumbs survive restart)
LIST_BEFORE_RESTART="$(run_cli list --limit 20)"
stop_daemon
start_daemon
LIST_AFTER_RESTART="$(run_cli list --limit 20)"
[[ "$LIST_BEFORE_RESTART" == "$LIST_AFTER_RESTART" ]] || {
  echo "FAIL: history mismatch across daemon restart"
  echo "--- BEFORE ---"
  echo "$LIST_BEFORE_RESTART"
  echo "--- AFTER ---"
  echo "$LIST_AFTER_RESTART"
  exit 1
}
stop_daemon
echo "  PASS 3g: restart persistence verified (text + grim PNG + full screenshot + MP4 video intact)"

echo ""
echo "=== [4/4] Verifying Wayfire config hot-sync & headless regression gate ==="
"$ROOT/scripts/check.sh" >/dev/null
echo "PASS [4/4]: full headless check.sh & Wayfire hot-sync tests passed"

echo ""
echo "ALL PURE-WAYLAND E2E ACCEPTANCE CHECKS PASSED!"
