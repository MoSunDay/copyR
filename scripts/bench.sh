#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "=== [1/4] Building optimized release binary ==="
cargo build --release -p copyr-app --quiet
BIN="$ROOT/target/release/copyr"
BIN_SIZE="$(stat -c '%s' "$BIN")"
echo "Release binary: $BIN ($((BIN_SIZE / 1024)) KiB)"
ldd "$BIN"

echo ""
echo "=== [2/4] Running release soak stress test (200 mixed / 60 PNGs / 1000 copies / 50 shots / 100 UI cycles) ==="
cargo test --release -p copyr-app -- --ignored soak_benchmark_200_items_60_pngs_1000_copies_50_shots_100_ui_cycles --nocapture

echo ""
echo "=== [3/4] Measuring live Wayland release daemon cold-start, idle CPU, idle RSS, IPC RTT & FD stability ==="
TMP="$(mktemp -d /tmp/copyr-bench-XXXXXX)"
DAEMON_PID=""
ORIG_CLIP=""
if command -v wl-paste >/dev/null 2>&1; then
  ORIG_CLIP="$(wl-paste --no-newline 2>/dev/null || true)"
fi
cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    XDG_RUNTIME_DIR="$TMP/run" "$BIN" exit >/dev/null 2>&1 || true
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
[screenshot]
notify_on_capture = false
EOF

python3 - "$BIN" "$TMP" <<'PY'
import os, subprocess, sys, time

bin_path, tmp = sys.argv[1], sys.argv[2]
env = os.environ.copy()
env["XDG_RUNTIME_DIR"] = f"{tmp}/run"
env["XDG_CONFIG_HOME"] = f"{tmp}/cfg"
env["XDG_DATA_HOME"] = f"{tmp}/data"

t0 = time.perf_counter()
proc = subprocess.Popen([bin_path], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    sock = f"{tmp}/run/copyr.sock"
    while True:
        if os.path.exists(sock):
            r = subprocess.run([bin_path, "ping"], env=env, capture_output=True, text=True)
            if r.returncode == 0 and r.stdout.strip() == "pong":
                break
        if time.perf_counter() - t0 > 5.0:
            raise RuntimeError("daemon cold start timeout")
        time.sleep(0.005)
    cold_ms = (time.perf_counter() - t0) * 1000.0

    def read_rss_kib(pid):
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
        return 0

    def read_cpu_jiffies(pid):
        with open(f"/proc/{pid}/stat") as f:
            parts = f.read().rsplit(")", 1)[1].split()
            return int(parts[11]) + int(parts[12])

    def read_fd_stats(pid):
        fds = os.listdir(f"/proc/{pid}/fd")
        shm = 0
        for fd in fds:
            try:
                target = os.readlink(f"/proc/{pid}/fd/{fd}")
                if "memfd:copyr" in target:
                    shm += 1
            except OSError:
                pass
        return len(fds), shm

    # Settle 0.3s then sample idle CPU over 3.0s
    time.sleep(0.3)
    rss_idle_before = read_rss_kib(proc.pid)
    fds_before, shm_before = read_fd_stats(proc.pid)
    clk_tck = os.sysconf(os.sysconf_names["SC_CLK_TCK"])
    j0 = read_cpu_jiffies(proc.pid)
    t_idle0 = time.perf_counter()
    time.sleep(3.0)
    j1 = read_cpu_jiffies(proc.pid)
    dt = time.perf_counter() - t_idle0
    idle_cpu_pct = ((j1 - j0) / clk_tck) / dt * 100.0

    # Measure 50 IPC round-trips (ping + list)
    rtts = []
    for _ in range(50):
        ts = time.perf_counter()
        subprocess.run([bin_path, "ping"], env=env, check=True, stdout=subprocess.DEVNULL)
        rtts.append((time.perf_counter() - ts) * 1000.0)
    avg_ipc_ms = sum(rtts) / len(rtts)
    p95_ipc_ms = sorted(rtts)[int(len(rtts) * 0.95)]

    # 30 live clipboard copies + 3 full screenshots against live daemon
    for i in range(30):
        subprocess.run(["wl-copy", "--", f"bench-live-item-{i}"], check=True)
        time.sleep(0.03)
    shot_times = []
    for _ in range(3):
        ts = time.perf_counter()
        subprocess.run([bin_path, "screenshot", "--full"], env=env, check=True, stdout=subprocess.DEVNULL)
        shot_times.append((time.perf_counter() - ts) * 1000.0)
    avg_shot_ms = sum(shot_times) / len(shot_times)

    time.sleep(0.3)
    rss_after = read_rss_kib(proc.pid)
    fds_after, shm_after = read_fd_stats(proc.pid)

    print(f"LIVE_DAEMON_METRICS:")
    print(f"  cold_start_ms        = {cold_ms:.1f}")
    print(f"  idle_cpu_pct_3s      = {idle_cpu_pct:.3f}%")
    print(f"  idle_rss_before_kib  = {rss_idle_before} ({rss_idle_before/1024:.2f} MiB)")
    print(f"  idle_rss_after_kib   = {rss_after} ({rss_after/1024:.2f} MiB)")
    print(f"  ipc_cli_avg_ms       = {avg_ipc_ms:.2f} (p95={p95_ipc_ms:.2f})")
    print(f"  full_3k_shot_avg_ms  = {avg_shot_ms:.1f}")
    print(f"  fds_before_after     = {fds_before} -> {fds_after} (copyr_shm: {shm_before} -> {shm_after})")

    assert cold_ms < 150.0, f"cold start exceeded 150ms: {cold_ms:.1f}ms"
    assert idle_cpu_pct < 0.2, f"idle CPU exceeded 0.2%: {idle_cpu_pct:.3f}%"
    assert fds_after <= fds_before + 3, f"FD leak: {fds_before} -> {fds_after}"
    assert shm_after == 0, f"leaked memfd SHM count: {shm_after}"
finally:
    subprocess.run([bin_path, "exit"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    proc.wait(timeout=5)
PY

echo ""
echo "=== [4/4] Checking installed CopyQ baseline (read-only) ==="
if command -v copyq >/dev/null 2>&1; then
  ls -lh "$(command -v copyq)"
  ps -eo comm,rss,pcpu --no-headers | grep -i copyq || echo "(copyq not currently running)"
else
  echo "(copyq binary not installed on host)"
fi
echo "ALL BENCHMARK & STABILITY GATES PASSED!"
