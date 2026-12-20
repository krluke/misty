#!/usr/bin/env bash
# Live-session performance benchmark (reference 1080p / full-screen CSS animation).
#
#   bash scripts/device-verify/performance-check.sh
#
# 公開 HTTP bridge だけで、対象出力の先頭 1 画面に一時的な全画面 CSS
# アニメーション overlay を設定して `/api/stats/frame` を計測する。既存の
# global overlay や他出力の overlay は変更せず、対象出力の overlay-for だけを
# 設定・解除する。対象出力に既存の per-output overlay がある場合は上書きを
# 避けて SKIP する。
#
# 判定基準 (Core 1.0 / 1920x1080 CPU renderer):
#   - daily interactive workload (bar + open windows + pointer motion):
#     last_frame_ms p95 <= 8 ms (60fps frame budget), idle の frames_skipped > 0
#   - full-screen CSS animation stress:
#     gate (clean reference; default when no windows): last_frame_ms p95 <= 20 ms,
#       max <= 30 ms, overlay_ms p95 <= 4 ms
#     stress (external windows present; default when windows > 0):
#       last_frame_ms p95 <= 20 ms, max <= 30 ms, overlay_ms p95 <= 5 ms
#     共通: animation 中の frames_skipped == 0、overlay_renders > 0
#     実効 fps は diagnostic として表示する (40-60fps 台で vblank pacing 依存;
#     既知の制限は docs/performance.md を参照)
#
# Environment overrides:
#   MISTY_BASE                  bridge URL (default http://127.0.0.1:3939)
#   MISTY_TOKEN                 bridge token (default runtime dir token file)
#   XDG_RUNTIME_DIR             runtime dir (default /run/user/$(id -u))
#   MISTY_PERF_OUTPUT           target output name (default active/first output)
#   MISTY_PERF_DURATION         animation sample seconds (default 5)
#   MISTY_PERF_WARMUP           seconds after overlay apply (default 1)
#   MISTY_PERF_IDLE_DURATION    idle sample seconds (default 2)
#   MISTY_PERF_DAILY_DURATION   daily pointer-motion workload seconds (default 3)
#   MISTY_PERF_MODE             gate | stress | auto (default auto)
set -u

BASE="${MISTY_BASE:-http://127.0.0.1:3939}"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
TOKEN="${MISTY_TOKEN:-${MISTY_BRIDGE_TOKEN:-}}"
if [ -z "$TOKEN" ] && [ -r "$RUNTIME_DIR/misty-bridge-token" ]; then
    TOKEN="$(cat "$RUNTIME_DIR/misty-bridge-token")"
fi
if [ -z "$TOKEN" ]; then
    echo "FAIL: no bridge token (set MISTY_TOKEN or runtime dir token file)" >&2
    exit 2
fi

export MISTY_PERF_BASE="$BASE"
export MISTY_PERF_TOKEN="$TOKEN"
export MISTY_PERF_OUTPUT="${MISTY_PERF_OUTPUT:-}"
export MISTY_PERF_DURATION="${MISTY_PERF_DURATION:-5}"
export MISTY_PERF_WARMUP="${MISTY_PERF_WARMUP:-1}"
export MISTY_PERF_IDLE_DURATION="${MISTY_PERF_IDLE_DURATION:-2}"
export MISTY_PERF_DAILY_DURATION="${MISTY_PERF_DAILY_DURATION:-3}"
export MISTY_PERF_MODE="${MISTY_PERF_MODE:-auto}"

exec python3 - <<'PY'
import json
import math
import os
import statistics
import sys
import time
import urllib.error
import urllib.request

BASE = os.environ["MISTY_PERF_BASE"].rstrip("/")
TOKEN = os.environ["MISTY_PERF_TOKEN"]
TARGET_ENV = os.environ.get("MISTY_PERF_OUTPUT", "").strip()
DURATION = float(os.environ.get("MISTY_PERF_DURATION", "5"))
WARMUP = float(os.environ.get("MISTY_PERF_WARMUP", "1"))
IDLE_DURATION = float(os.environ.get("MISTY_PERF_IDLE_DURATION", "2"))
DAILY_DURATION = float(os.environ.get("MISTY_PERF_DAILY_DURATION", "3"))
MODE_ENV = os.environ.get("MISTY_PERF_MODE", "auto").strip().lower()

PASS = 0
FAIL = 0
SKIP = 0


def pass_(msg):
    global PASS
    PASS += 1
    print(f"PASS: {msg}")


def fail(msg):
    global FAIL
    FAIL += 1
    print(f"FAIL: {msg}")


def skip(msg):
    global SKIP
    SKIP += 1
    print(f"SKIP: {msg}")


def api(path, method="GET", body=None):
    data = None
    headers = {"X-Misty-Token": TOKEN}
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(
        BASE + path, data=data, headers=headers, method=method
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        raw = response.read()
    return json.loads(raw.decode("utf-8")) if raw else {}


def stats():
    return api("/api/stats/frame")


def quantile(values, q):
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, round((len(ordered) - 1) * q)))
    return ordered[idx]


def sample_frames(duration, step=0.05):
    start = time.monotonic()
    out = []
    while True:
        elapsed = time.monotonic() - start
        if elapsed >= duration:
            break
        time.sleep(min(step, max(0.0, duration - elapsed)))
        out.append((time.monotonic() - start, stats()))
    return out


try:
    version = api("/api/version")
    outputs = api("/api/outputs")
    state = api("/api/state")
    windows = api("/api/windows")
    layer_stats = stats()
except urllib.error.URLError as exc:
    print(f"FAIL: Misty bridge is not reachable at {BASE}: {exc}", file=sys.stderr)
    sys.exit(2)

if not outputs:
    print("FAIL: /api/outputs returned no outputs", file=sys.stderr)
    sys.exit(2)

if TARGET_ENV:
    target = next((o for o in outputs if o.get("name") == TARGET_ENV), None)
else:
    target = next((o for o in outputs if o.get("active")), outputs[0])
if target is None:
    print(f"FAIL: target output not found: {TARGET_ENV}", file=sys.stderr)
    sys.exit(2)

output_name = target.get("name", "")
per_output = ((state.get("overlaySources") or {}).get("perOutput") or [])
active_names = [x.get("output") if isinstance(x, dict) else x for x in per_output]
if output_name in active_names:
    print(f"SKIP: per-output overlay already active on {output_name}")
    sys.exit(0)

windows_count = len(windows)
if MODE_ENV in ("gate", "stress"):
    mode = MODE_ENV
elif MODE_ENV == "auto":
    mode = "stress" if windows_count > 0 else "gate"
else:
    print(f"FAIL: invalid MISTY_PERF_MODE: {MODE_ENV}", file=sys.stderr)
    sys.exit(2)
if mode == "gate":
    last_p95_max, last_max_limit, overlay_p95_max = 20.0, 30.0, 4.0
else:
    last_p95_max, last_max_limit, overlay_p95_max = 20.0, 30.0, 5.0

print(
    "reference: compositor=%s api=%s output=%s %sx%s scale=%s windows=%d layers=%d mode=%s"
    % (
        version.get("compositor", "?"),
        version.get("apiVersion", "?"),
        output_name,
        target.get("w"),
        target.get("h"),
        target.get("scale", 1.0),
        windows_count,
        int(layer_stats.get("layer_surfaces") or 0),
        mode,
    )
)

# Idle/static baseline: render should be skipped between real commits.
idle_frames_delta = 0
idle_skipped_delta = 0
if IDLE_DURATION > 0:
    idle_start = stats()
    idle_samples = sample_frames(IDLE_DURATION)
    if idle_samples:
        idle_end = idle_samples[-1][1]
        idle_frames_delta = idle_end.get("frames_total", 0) - idle_start.get("frames_total", 0)
        idle_skipped_delta = idle_end.get("frames_skipped", 0) - idle_start.get("frames_skipped", 0)
    print(
        "idle: duration=%.1fs frames_total_delta=%d frames_skipped_delta=%d"
        % (IDLE_DURATION, idle_frames_delta, idle_skipped_delta)
    )
    if idle_skipped_delta > 0:
        pass_("idle: skipped rendering without visual changes")
    else:
        fail("idle: no skipped idle frames observed")

# Daily interactive workload: bar + existing windows + synthetic pointer motion
# at ~60 Hz. This measures normal frame render cost without the full-screen
# animation stress overlay.
if DAILY_DURATION > 0:
    win_w = max(int(target.get("w") or 1920), 1)
    win_h = max(int(target.get("h") or 1080), 1)
    for i in range(10):
        x = int(win_w / 2 + math.cos(i) * win_w * 0.2)
        y = int(win_h / 2 + math.sin(i) * win_h * 0.2)
        api("/api/input", "POST", {"type": "pointer-motion", "x": x, "y": y})
    daily_s0 = stats()
    daily_start = time.monotonic()
    daily_samples = []
    steps = max(1, int(DAILY_DURATION * 60))
    for i in range(steps):
        step_target = daily_start + i / 60.0
        x = int(win_w / 2 + math.cos(i / 10.0) * win_w * 0.3)
        y = int(win_h / 2 + math.sin(i / 10.0) * win_h * 0.3)
        api("/api/input", "POST", {"type": "pointer-motion", "x": x, "y": y})
        now = time.monotonic()
        if now < step_target:
            time.sleep(step_target - now)
        daily_samples.append((time.monotonic() - daily_start, stats()))
    daily_elapsed = max(time.monotonic() - daily_start, 1e-6)
    daily_end = daily_samples[-1][1] if daily_samples else daily_s0
    daily_last = [s.get("last_frame_ms", 0.0) for _, s in daily_samples]
    daily_frames = daily_end.get("frames_total", 0) - daily_s0.get("frames_total", 0)
    daily_fps = daily_frames / daily_elapsed
    print(
        "daily: elapsed=%.2fs frames=%d fps=%.2f last_frame_ms avg=%.2f p95=%.2f max=%.2f"
        % (
            daily_elapsed,
            daily_frames,
            daily_fps,
            statistics.fmean(daily_last) if daily_last else 0.0,
            quantile(daily_last, 0.95),
            max(daily_last) if daily_last else 0.0,
        )
    )
    daily_p95 = quantile(daily_last, 0.95)
    if daily_frames > 0 and daily_p95 <= 8.0:
        pass_(f"daily: interactive frame render p95={daily_p95:.2f} ms (<= 8 ms)")
    else:
        fail(
            f"daily: interactive frame render p95={daily_p95:.2f} ms (frames={daily_frames}, want p95 <= 8 ms)"
        )

HTML = """<style>
html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#102030}
#anim{position:absolute;left:-10%;top:-10%;width:120%;height:120%;background:linear-gradient(45deg,#1e3a8a,#7c3aed,#db2777,#f59e0b);animation:spin 2s linear infinite}
@keyframes spin{from{transform:rotate(0deg)}to{transform:rotate(360deg)}}
</style><div id="anim"></div>"""

overlay_set = False
samples = []
start_stats = None
try:
    api("/api/overlay-for", "POST", {"output": output_name, "html": HTML})
    overlay_set = True
    time.sleep(WARMUP)
    start_stats = stats()
    start_time = time.monotonic()
    samples = sample_frames(DURATION)
    end_time = time.monotonic()
finally:
    if overlay_set:
        try:
            api("/api/overlay-for", "POST", {"output": output_name, "html": ""})
        except Exception as exc:  # pragma: no cover - best effort cleanup
            print(f"WARN: overlay cleanup failed: {exc}", file=sys.stderr)

if not samples or start_stats is None:
    fail("animation: no samples collected")
    print(f"result: PASS={PASS} FAIL={FAIL} SKIP={SKIP}")
    sys.exit(1)

last_frames = [s.get("last_frame_ms", 0.0) for _, s in samples]
overlay_vals = [s.get("overlay_ms", 0.0) for _, s in samples if (s.get("overlay_ms") or 0.0) > 0.0]
end_stats = samples[-1][1]
elapsed = max(end_time - start_time, 1e-6)
frames_delta = end_stats.get("frames_total", 0) - start_stats.get("frames_total", 0)
skipped_delta = end_stats.get("frames_skipped", 0) - start_stats.get("frames_skipped", 0)
overlay_renders_delta = end_stats.get("overlay_renders", 0) - start_stats.get("overlay_renders", 0)
fps = frames_delta / elapsed

print(
    "animation: samples=%d elapsed=%.2fs frames_total_delta=%d frames_skipped_delta=%d overlay_renders_delta=%d effective_fps=%.2f (diagnostic)"
    % (len(samples), elapsed, frames_delta, skipped_delta, overlay_renders_delta, fps)
)
print(
    "last_frame_ms: avg=%.2f p50=%.2f p95=%.2f max=%.2f"
    % (
        statistics.fmean(last_frames),
        quantile(last_frames, 0.50),
        quantile(last_frames, 0.95),
        max(last_frames),
    )
)
print(
    "overlay_ms: avg=%.2f p50=%.2f p95=%.2f max=%.2f"
    % (
        statistics.fmean(overlay_vals) if overlay_vals else 0.0,
        quantile(overlay_vals, 0.50),
        quantile(overlay_vals, 0.95),
        max(overlay_vals) if overlay_vals else 0.0,
    )
)

if frames_delta > 0 and overlay_renders_delta > 0:
    pass_(
        f"animation[{mode}]: rendered continuously (frames={frames_delta}, overlay_renders={overlay_renders_delta})"
    )
else:
    fail(
        f"animation[{mode}]: did not render continuously (frames={frames_delta}, overlay_renders={overlay_renders_delta})"
    )

if quantile(last_frames, 0.95) <= last_p95_max and max(last_frames) <= last_max_limit:
    pass_(
        "animation[%s]: last_frame_ms pacing p95=%.2f max=%.2f (p95 <= %g, max <= %g)"
        % (
            mode,
            quantile(last_frames, 0.95),
            max(last_frames),
            last_p95_max,
            last_max_limit,
        )
    )
else:
    fail(
        "animation[%s]: last_frame_ms p95=%.2f max=%.2f (want p95 <= %g, max <= %g)"
        % (
            mode,
            quantile(last_frames, 0.95),
            max(last_frames),
            last_p95_max,
            last_max_limit,
        )
    )

if overlay_vals and quantile(overlay_vals, 0.95) <= overlay_p95_max:
    pass_(
        "animation[%s]: overlay_ms CPU raster p95=%.2f max=%.2f (p95 <= %g)"
        % (
            mode,
            quantile(overlay_vals, 0.95),
            max(overlay_vals),
            overlay_p95_max,
        )
    )
else:
    fail(
        "animation[%s]: overlay_ms p95=%.2f (want non-empty values and p95 <= %g)"
        % (mode, quantile(overlay_vals, 0.95), overlay_p95_max)
    )

if skipped_delta == 0:
    pass_("animation: no frames skipped during full-screen animation")
else:
    fail(f"animation: frames_skipped_delta={skipped_delta} during animation (want 0)")

print(f"result: PASS={PASS} FAIL={FAIL} SKIP={SKIP}")
sys.exit(0 if FAIL == 0 else 1)
PY
