#!/bin/sh
# Automated A/B performance + visual-diff benchmark runner for VICTORY_GPU=metal.
#
# Runs a baseline and one or more opt-in switch profiles with AGE-5 profiling
# (`VICTORY_METAL_PROFILE=1`) and AGE-6 HUD-free frame capture (`VICTORY_METAL_CAPTURE`),
# diffs each profile against baseline via `tools/macos/visual-diff.sh`, and writes
# `<out_dir>/report.md` + `<out_dir>/report.json`.
#
# Usage:
#   tools/macos/bench-ab.sh run <out_dir> [--secs 90] [--frames every:60] [--profiles list] -- <cmd...>
#   tools/macos/bench-ab.sh summarize <out_dir>
#   tools/macos/bench-ab.sh list-profiles
#   tools/macos/bench-ab.sh self-test
#
# Built-in profiles:
#   baseline, concurrent, gpu_detile, tbdr_discard, ambient_fast, shader_speed,
#   f16_host, sample_mask_x, metalfx_spatial, direct_msl, stack_safe, stack_max
# Custom profiles: name:KEY=VAL,KEY2=VAL2
set -e

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
VISUAL_DIFF="$SCRIPT_DIR/visual-diff.sh"

usage() {
    cat >&2 <<'EOF'
Usage:
  tools/macos/bench-ab.sh run <out_dir> [--secs 90] [--frames every:60] [--profiles p1,p2,...] -- <cmd...>
  tools/macos/bench-ab.sh summarize <out_dir>
  tools/macos/bench-ab.sh list-profiles
  tools/macos/bench-ab.sh self-test
EOF
    exit 2
}

is_inside_repo() {
    python3 - "$1" <<'PY'
import os, sys
cur = os.path.abspath(sys.argv[1])
while True:
    if os.path.exists(os.path.join(cur, ".victory-root")):
        sys.exit(0)
    parent = os.path.dirname(cur)
    if parent == cur:
        sys.exit(1)
    cur = parent
PY
}

profile_env() {
    case "$1" in
    baseline)        echo "" ;;
    concurrent)      echo "VICTORY_METAL_CONCURRENT=1" ;;
    gpu_detile)      echo "VICTORY_METAL_GPU_DETILE=1" ;;
    tbdr_discard)    echo "VICTORY_METAL_TBDR_DISCARD=1" ;;
    ambient_fast)    echo "VICTORY_AMBIENT_FAST=1" ;;
    shader_speed)    echo "VICTORY_SHADER_SPEED=1" ;;
    f16_host)        echo "VICTORY_F16_HOST=1" ;;
    sample_mask_x)   echo "VICTORY_SAMPLE_MASK_X=1" ;;
    metalfx_spatial) echo "VICTORY_METALFX=spatial" ;;
    direct_msl)      echo "VICTORY_METAL_DIRECT_MSL=1" ;;
    stack_safe)      echo "VICTORY_METAL_CONCURRENT=1 VICTORY_METAL_GPU_DETILE=1 VICTORY_METAL_TBDR_DISCARD=1 VICTORY_AMBIENT_FAST=1 VICTORY_SHADER_SPEED=1 VICTORY_SAMPLE_MASK_X=1 VICTORY_FRAME_HZ=60" ;;
    stack_max)       echo "VICTORY_METAL_CONCURRENT=1 VICTORY_METAL_GPU_DETILE=1 VICTORY_METAL_TBDR_DISCARD=1 VICTORY_AMBIENT_FAST=1 VICTORY_SHADER_SPEED=1 VICTORY_SAMPLE_MASK_X=1 VICTORY_FRAME_HZ=60 VICTORY_F16_HOST=1 VICTORY_METALFX=spatial VICTORY_METAL_DIRECT_MSL=1" ;;
    *:*)
        echo "${1#*:}" | tr ',' ' '
        ;;
    *)
        echo "bench-ab.sh: unknown profile '$1'" >&2
        exit 2
        ;;
    esac
}

profile_name() {
    case "$1" in
    *:*) echo "${1%%:*}" ;;
    *)   echo "$1" ;;
    esac
}

summarize_dir() {
    out_abs="$1"
    python3 - "$out_abs" "$VISUAL_DIFF" <<'PY'
import json, os, re, subprocess, sys

out_dir = sys.argv[1]
visual_diff = sys.argv[2]

PROF_RE = re.compile(
    r"victory_metal: profile \[[^\]]+\]\s+(\d+)\s+frames\s+\(([0-9.]+)s\)\s+\|\s+"
    r"GPU/f:\s+avg=([0-9.]+)ms\s+p50=([0-9.]+)ms\s+p95=([0-9.]+)ms\s+max=([0-9.]+)ms"
    r".*?overlap=([0-9.]+)ms\s+gaps=([0-9.]+)ms"
)
TOP_RE = re.compile(r"^\s+\d+\.\s+([0-9.]+)ms/f\s+\(([0-9.]+)%\)\s+\S+\s+(.*)$")

def parse_log(path):
    windows = []
    cur_top = None
    last_top = None
    if not os.path.exists(path):
        return None
    with open(path, "r", errors="replace") as f:
        for line in f:
            m = PROF_RE.search(line)
            if m:
                if cur_top is not None:
                    last_top = cur_top
                cur_top = None
                frames = int(m.group(1))
                secs = float(m.group(2))
                windows.append({
                    "frames": frames,
                    "secs": secs,
                    "fps": (frames / secs) if secs > 0 else 0.0,
                    "avg_ms": float(m.group(3)),
                    "p50_ms": float(m.group(4)),
                    "p95_ms": float(m.group(5)),
                    "max_ms": float(m.group(6)),
                    "overlap_ms": float(m.group(7)),
                    "gaps_ms": float(m.group(8)),
                    "top_pass": "",
                })
            elif windows and not windows[-1]["top_pass"]:
                tm = TOP_RE.match(line)
                if tm:
                    windows[-1]["top_pass"] = f"{tm.group(3).strip()} ({tm.group(1)}ms)"
    if not windows:
        return None
    # Skip first warmup window when we have multiple steady-state windows.
    steady = windows[1:] if len(windows) >= 2 else windows
    tot_frames = sum(w["frames"] for w in steady)
    tot_secs = sum(w["secs"] for w in steady)
    n = len(steady)
    return {
        "windows": len(windows),
        "frames": tot_frames,
        "fps": (tot_frames / tot_secs) if tot_secs > 0 else 0.0,
        "avg_ms": sum(w["avg_ms"] for w in steady) / n,
        "p50_ms": sum(w["p50_ms"] for w in steady) / n,
        "p95_ms": sum(w["p95_ms"] for w in steady) / n,
        "overlap_ms": sum(w["overlap_ms"] for w in steady) / n,
        "gaps_ms": sum(w["gaps_ms"] for w in steady) / n,
        "top_pass": steady[-1]["top_pass"],
    }

order_file = os.path.join(out_dir, "profiles.txt")
if os.path.exists(order_file):
    profiles = [l.strip() for l in open(order_file) if l.strip()]
else:
    profiles = sorted(
        d for d in os.listdir(out_dir)
        if os.path.isdir(os.path.join(out_dir, d)) and os.path.exists(os.path.join(out_dir, d, "run.log"))
    )
    if "baseline" in profiles:
        profiles.remove("baseline")
        profiles.insert(0, "baseline")

results = []
base_frames = os.path.join(out_dir, "baseline", "frames")
base_stats = None

for name in profiles:
    pdir = os.path.join(out_dir, name)
    stats = parse_log(os.path.join(pdir, "run.log"))
    if name == "baseline":
        base_stats = stats
    visual = None
    pframes = os.path.join(pdir, "frames")
    if name != "baseline" and os.path.isdir(base_frames) and os.path.isdir(pframes):
        base_pngs = [x for x in os.listdir(base_frames) if x.endswith(".png")]
        test_pngs = [x for x in os.listdir(pframes) if x.endswith(".png")]
        if base_pngs and test_pngs:
            diff_out = os.path.join(pdir, "diff")
            subprocess.run(
                ["sh", visual_diff, "diff", base_frames, pframes, "--out", diff_out, "--no-images"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            rep_path = os.path.join(diff_out, "report.json")
            if os.path.exists(rep_path):
                with open(rep_path) as rf:
                    rep = json.load(rf)
                frames = rep.get("frames", [])
                if frames:
                    psnr_vals = [f["psnr_db"] for f in frames if f.get("psnr_db") is not None]
                    min_psnr = min(psnr_vals) if psnr_vals else 999.0
                    min_ssim = min(f["ssim"] for f in frames)
                    max_chg = max(f["changed_pct"] for f in frames)
                    visual = {
                        "passed": bool(rep.get("passed", False)),
                        "min_psnr": min_psnr,
                        "min_ssim": min_ssim,
                        "max_changed_pct": max_chg,
                    }
    results.append({"profile": name, "stats": stats, "visual": visual})

lines = []
lines.append("# VIctory Metal A/B Benchmark Report")
lines.append("")
lines.append("| Profile | FPS | GPU avg | Delta | GPU p95 | Overlap | Visual Diff | Top Pass |")
lines.append("|---|---:|---:|---:|---:|---:|---|---|")
for r in results:
    name = r["profile"]
    s = r["stats"]
    v = r["visual"]
    if not s:
        lines.append(f"| `{name}` | — | — | — | — | — | no profile data | — |")
        continue
    delta = "—"
    if base_stats and name != "baseline" and base_stats["avg_ms"] > 0:
        d_ms = s["avg_ms"] - base_stats["avg_ms"]
        d_pct = (d_ms / base_stats["avg_ms"]) * 100.0
        delta = f"{d_ms:+.2f}ms ({d_pct:+.1f}%)"
    if name == "baseline":
        vstr = "baseline"
    elif v:
        tag = "PASS" if v["passed"] else "FAIL"
        psnr_s = "inf" if v["min_psnr"] >= 99.0 else f"{v['min_psnr']:.1f}dB"
        vstr = f"{tag} ({psnr_s}, SSIM {v['min_ssim']:.4f}, chg {v['max_changed_pct']:.2f}%)"
    else:
        vstr = "no frames"
    top = s["top_pass"] or "—"
    lines.append(
        f"| `{name}` | {s['fps']:.1f} | {s['avg_ms']:.2f}ms | {delta} | "
        f"{s['p95_ms']:.2f}ms | {s['overlap_ms']:.2f}ms | {vstr} | `{top}` |"
    )

md = "\n".join(lines) + "\n"
with open(os.path.join(out_dir, "report.md"), "w") as mf:
    mf.write(md)
with open(os.path.join(out_dir, "report.json"), "w") as jf:
    json.dump({"results": results}, jf, indent=2)
sys.stdout.write(md)
PY
}

[ $# -ge 1 ] || usage
cmd="$1"
shift

case "$cmd" in
list-profiles)
    for p in baseline concurrent gpu_detile tbdr_discard ambient_fast shader_speed f16_host sample_mask_x metalfx_spatial direct_msl stack_safe stack_max; do
        printf '%-16s %s\n' "$p" "$(profile_env "$p")"
    done
    ;;

summarize)
    [ $# -eq 1 ] || usage
    out_abs=$(python3 -c 'import os,sys; print(os.path.abspath(sys.argv[1]))' "$1")
    summarize_dir "$out_abs"
    ;;

run)
    [ $# -ge 1 ] || usage
    out_dir="$1"
    shift
    secs=90
    frames_spec="every:60"
    profiles_csv="baseline,concurrent,gpu_detile,tbdr_discard,ambient_fast,shader_speed,f16_host,metalfx_spatial,stack_safe"
    while [ $# -gt 0 ]; do
        case "$1" in
        --secs)     [ $# -ge 2 ] || usage; secs="$2"; shift 2 ;;
        --frames)   [ $# -ge 2 ] || usage; frames_spec="$2"; shift 2 ;;
        --profiles) [ $# -ge 2 ] || usage; profiles_csv="$2"; shift 2 ;;
        --) shift; break ;;
        *) echo "bench-ab.sh run: unknown option $1 (use -- before command)" >&2; exit 2 ;;
        esac
    done
    [ $# -ge 1 ] || usage
    out_abs=$(python3 -c 'import os,sys; print(os.path.abspath(sys.argv[1]))' "$out_dir")
    if is_inside_repo "$out_abs"; then
        echo "bench-ab.sh: refusing output directory inside repository ($out_abs)" >&2
        exit 1
    fi
    mkdir -p "$out_abs"
    : > "$out_abs/profiles.txt"
    OLD_IFS="$IFS"
    IFS=','
    for spec in $profiles_csv; do
        IFS="$OLD_IFS"
        name=$(profile_name "$spec")
        envs=$(profile_env "$spec")
        printf '%s\n' "$name" >> "$out_abs/profiles.txt"
        pdir="$out_abs/$name"
        mkdir -p "$pdir/frames"
        echo "=== bench-ab.sh: running '$name' (${secs}s) env=[$envs] ===" >&2
        python3 - "$secs" "$pdir/run.log" "$pdir/frames" "$frames_spec" "$envs" "$@" <<'PY'
import os, signal, subprocess, sys, time

secs = float(sys.argv[1])
log_path = sys.argv[2]
frames_dir = sys.argv[3]
frames_spec = sys.argv[4]
envs_str = sys.argv[5]
cmd = sys.argv[6:]

env = os.environ.copy()
env["VICTORY_METAL_PROFILE"] = "1"
env["VICTORY_METAL_PROFILE_SECS"] = "5"
env["VICTORY_METAL_CAPTURE"] = frames_dir
env["VICTORY_METAL_CAPTURE_FRAMES"] = frames_spec
for kv in envs_str.split():
    if "=" in kv:
        k, v = kv.split("=", 1)
        env[k] = v

with open(log_path, "wb") as lf:
    proc = subprocess.Popen(cmd, stdout=lf, stderr=subprocess.STDOUT, env=env, start_new_session=True)
    deadline = time.monotonic() + secs
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            break
        time.sleep(0.25)
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGINT)
        except OSError:
            pass
        try:
            proc.wait(timeout=8.0)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except OSError:
                pass
            try:
                proc.wait(timeout=4.0)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except OSError:
                    pass
PY
        IFS=','
    done
    IFS="$OLD_IFS"
    summarize_dir "$out_abs"
    ;;

self-test)
    tmp="/tmp/victory-bench-ab-selftest-$$"
    trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/baseline/frames" "$tmp/fast/frames"
    printf 'baseline\nfast\n' > "$tmp/profiles.txt"
    cat > "$tmp/baseline/run.log" <<'LOG'
victory_metal: profile [pass] 120 frames (5.00s) | GPU/f: avg=34.00ms p50=33.50ms p95=38.00ms max=42.00ms | CBs/f=3.0 enc/f=180.0 | active=32.00ms sum=32.00ms overlap=0.00ms gaps=2.00ms
  1. 6.20ms/f (18.2%) compute cs:deadbeef
victory_metal: profile [pass] 150 frames (5.00s) | GPU/f: avg=30.00ms p50=29.50ms p95=33.00ms max=36.00ms | CBs/f=3.0 enc/f=180.0 | active=28.50ms sum=28.50ms overlap=0.00ms gaps=1.50ms
  1. 5.80ms/f (19.3%) compute cs:deadbeef
LOG
    cat > "$tmp/fast/run.log" <<'LOG'
victory_metal: profile [pass] 200 frames (5.00s) | GPU/f: avg=22.00ms p50=21.50ms p95=24.00ms max=27.00ms | CBs/f=3.0 enc/f=180.0 | active=20.00ms sum=24.00ms overlap=4.00ms gaps=1.00ms
  1. 3.10ms/f (14.1%) compute cs:deadbeef
victory_metal: profile [pass] 240 frames (5.00s) | GPU/f: avg=18.00ms p50=17.50ms p95=20.00ms max=22.00ms | CBs/f=3.0 enc/f=180.0 | active=16.50ms sum=21.00ms overlap=4.50ms gaps=0.80ms
  1. 2.90ms/f (16.1%) compute cs:deadbeef
LOG
    python3 - "$tmp" <<'PY'
import os, sys
from PIL import Image
tmp = sys.argv[1]
img = Image.new("RGB", (64, 64), (40, 120, 200))
img.save(os.path.join(tmp, "baseline", "frames", "frame-000060.png"))
img.save(os.path.join(tmp, "fast", "frames", "frame-000060.png"))
PY
    out=$(summarize_dir "$tmp")
    printf '%s\n' "$out"
    python3 - "$tmp/report.json" <<'PY'
import json, sys
rep = json.load(open(sys.argv[1]))
by_name = {r["profile"]: r for r in rep["results"]}
b = by_name["baseline"]["stats"]
f = by_name["fast"]["stats"]
v = by_name["fast"]["visual"]
assert abs(b["fps"] - 30.0) < 0.01, b
assert abs(b["avg_ms"] - 30.0) < 0.01, b
assert abs(f["fps"] - 48.0) < 0.01, f
assert abs(f["avg_ms"] - 18.0) < 0.01, f
assert abs(f["overlap_ms"] - 4.5) < 0.01, f
assert v and v["passed"] and v["min_ssim"] > 0.999, v
print("bench-ab.sh self-test PASSED")
PY
    ;;

*)
    usage
    ;;
esac
