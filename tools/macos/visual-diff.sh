#!/bin/sh
# Visual regression capture & pixel-diff harness for VICTORY_GPU=metal (AGE-6).
#
# Usage:
#   tools/macos/visual-diff.sh capture <out_dir> [--sync] [--frames <spec>] -- <command...>
#   tools/macos/visual-diff.sh diff <golden_dir_or_png> <test_dir_or_png> [options]
#   tools/macos/visual-diff.sh self-test
#
# Diff options:
#   --out <dir>              Where heatmaps, contact sheets, and report.json go
#                            (must be outside this repository; default /tmp/victory-visual-diff-<ts>)
#   --tol <0..255>           Per-channel tolerance for "changed pixel" count (default: 2)
#   --min-psnr <dB>          Minimum PSNR to pass (default: 38.0)
#   --min-ssim <0..1>        Minimum windowed luminance SSIM to pass (default: 0.985)
#   --max-changed-pct <pct>  Maximum % pixels > tol to pass (default: 1.0)
#   --max-black-delta <pct>  Maximum % increase in pure-black pixels to pass (default: 0.5)
#   --no-images              Skip writing heatmap and side-by-side contact sheet PNGs
set -e

usage() {
    cat >&2 <<'EOF'
Usage:
  tools/macos/visual-diff.sh capture <out_dir> [--sync] [--frames <spec>] -- <command...>
  tools/macos/visual-diff.sh diff <golden_dir_or_png> <test_dir_or_png> [options]
  tools/macos/visual-diff.sh self-test
EOF
    exit 2
}

is_inside_repo() {
    p="$1"
    python3 - "$p" <<'PY'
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

[ $# -ge 1 ] || usage
cmd="$1"
shift

case "$cmd" in
capture)
    [ $# -ge 1 ] || usage
    out_dir="$1"
    shift
    sync_mode=0
    frames_spec=""
    while [ $# -gt 0 ]; do
        case "$1" in
        --sync) sync_mode=1; shift ;;
        --frames) [ $# -ge 2 ] || usage; frames_spec="$2"; shift 2 ;;
        --) shift; break ;;
        *) echo "visual-diff.sh capture: unknown option $1 (use -- before command)" >&2; exit 2 ;;
        esac
    done
    [ $# -ge 1 ] || usage
    out_abs=$(python3 -c 'import os,sys; print(os.path.abspath(sys.argv[1]))' "$out_dir")
    if is_inside_repo "$out_abs"; then
        echo "visual-diff.sh: refusing capture directory inside repository ($out_abs)" >&2
        exit 1
    fi
    mkdir -p "$out_abs"
    export VICTORY_METAL_CAPTURE="$out_abs"
    [ -z "$frames_spec" ] || export VICTORY_METAL_CAPTURE_FRAMES="$frames_spec"
    [ "$sync_mode" -eq 0 ] || export VICTORY_METAL_SYNC=1
    echo "visual-diff.sh: capturing frames -> $out_abs (sync=$sync_mode, frames=${frames_spec:-every:60})" >&2
    exec "$@"
    ;;

diff)
    [ $# -ge 2 ] || usage
    golden="$1"
    test_path="$2"
    shift 2
    exec python3 - "$golden" "$test_path" "$@" <<'PY'
import argparse, json, math, os, sys, time
import numpy as np
from PIL import Image, ImageDraw

def inside_repo(path):
    cur = os.path.abspath(path)
    while True:
        if os.path.exists(os.path.join(cur, ".victory-root")):
            return True
        parent = os.path.dirname(cur)
        if parent == cur:
            return False
        cur = parent

def compute_ssim_windowed(y1, y2, win=8):
    # Non-overlapping block luminance SSIM (fast, deterministic, catches patches/banding/blur).
    h, w = y1.shape
    bh, bw = h // win, w // win
    if bh == 0 or bw == 0:
        return 1.0 if np.array_equal(y1, y2) else 0.0
    a = y1[:bh * win, :bw * win].reshape(bh, win, bw, win).transpose(0, 2, 1, 3).reshape(bh * bw, win * win)
    b = y2[:bh * win, :bw * win].reshape(bh, win, bw, win).transpose(0, 2, 1, 3).reshape(bh * bw, win * win)
    mu_a = a.mean(axis=1)
    mu_b = b.mean(axis=1)
    da = a - mu_a[:, None]
    db = b - mu_b[:, None]
    var_a = (da * da).mean(axis=1)
    var_b = (db * db).mean(axis=1)
    cov = (da * db).mean(axis=1)
    c1 = (0.01 * 255.0) ** 2
    c2 = (0.03 * 255.0) ** 2
    num = (2.0 * mu_a * mu_b + c1) * (2.0 * cov + c2)
    den = (mu_a * mu_a + mu_b * mu_b + c1) * (var_a + var_b + c2)
    return float((num / np.maximum(den, 1e-12)).mean())

def make_heatmap(max_diff):
    # Amplified visual triage map:
    #   0        -> black
    #   1..8     -> blue/cyan (subtle rounding/FP16 drift)
    #   9..32    -> yellow/orange (moderate shading diff)
    #   33..255  -> bright red/magenta (severe artifact / missing draw / black patch)
    h, w = max_diff.shape
    rgb = np.zeros((h, w, 3), dtype=np.uint8)
    m1 = (max_diff >= 1) & (max_diff <= 8)
    m2 = (max_diff >= 9) & (max_diff <= 32)
    m3 = max_diff >= 33
    t1 = np.clip(max_diff[m1].astype(np.float32) / 8.0, 0.0, 1.0)
    rgb[m1, 0] = 0
    rgb[m1, 1] = (120 + 135 * t1).astype(np.uint8)
    rgb[m1, 2] = 255
    t2 = np.clip((max_diff[m2].astype(np.float32) - 8.0) / 24.0, 0.0, 1.0)
    rgb[m2, 0] = 255
    rgb[m2, 1] = (230 - 110 * t2).astype(np.uint8)
    rgb[m2, 2] = 0
    t3 = np.clip((max_diff[m3].astype(np.float32) - 32.0) / 128.0, 0.0, 1.0)
    rgb[m3, 0] = 255
    rgb[m3, 1] = 20
    rgb[m3, 2] = (40 + 215 * t3).astype(np.uint8)
    return Image.fromarray(rgb)

def make_contact_sheet(im_a, im_b, im_heat, title):
    w, h = im_a.size
    bar = 22
    sheet = Image.new("RGB", (w * 3, h + bar), (18, 20, 24))
    sheet.paste(im_a, (0, bar))
    sheet.paste(im_b, (w, bar))
    sheet.paste(im_heat, (w * 2, bar))
    draw = ImageDraw.Draw(sheet)
    draw.text((8, 4), f"GOLDEN | {title}", fill=(220, 230, 240))
    draw.text((w + 8, 4), "TEST", fill=(220, 230, 240))
    draw.text((w * 2 + 8, 4), "DIFF HEATMAP (blue<=8, yellow<=32, red/magenta>32)", fill=(255, 220, 120))
    return sheet

def compare_pair(name, path_a, path_b, out_dir, args):
    im_a = Image.open(path_a).convert("RGB")
    im_b = Image.open(path_b).convert("RGB")
    resized = False
    if im_a.size != im_b.size:
        im_b = im_b.resize(im_a.size, Image.Resampling.BILINEAR)
        resized = True
    a = np.asarray(im_a, dtype=np.float32)
    b = np.asarray(im_b, dtype=np.float32)
    diff = np.abs(a - b)
    mse = float((diff * diff).mean())
    mae = float(diff.mean())
    max_delta = int(diff.max())
    psnr = float("inf") if mse == 0.0 else float(10.0 * math.log10((255.0 * 255.0) / mse))
    y1 = 0.2126 * a[:, :, 0] + 0.7152 * a[:, :, 1] + 0.0722 * a[:, :, 2]
    y2 = 0.2126 * b[:, :, 0] + 0.7152 * b[:, :, 1] + 0.0722 * b[:, :, 2]
    ssim = compute_ssim_windowed(y1, y2)
    max_ch = diff.max(axis=2)
    changed_pct = float((max_ch > args.tol).mean() * 100.0)
    major_pct = float((max_ch > 16).mean() * 100.0)
    black_a = float((a.max(axis=2) <= 2.0).mean() * 100.0)
    black_b = float((b.max(axis=2) <= 2.0).mean() * 100.0)
    black_delta = black_b - black_a

    reasons = []
    if psnr < args.min_psnr:
        reasons.append(f"PSNR {psnr:.2f}<{args.min_psnr:.2f}")
    if ssim < args.min_ssim:
        reasons.append(f"SSIM {ssim:.4f}<{args.min_ssim:.4f}")
    if changed_pct > args.max_changed_pct:
        reasons.append(f"changed {changed_pct:.2f}%>{args.max_changed_pct:.2f}%")
    if black_delta > args.max_black_delta:
        reasons.append(f"black+{black_delta:.2f}%>{args.max_black_delta:.2f}%")
    passed = len(reasons) == 0

    heat_path = None
    sheet_path = None
    if not args.no_images and out_dir:
        stem = os.path.splitext(os.path.basename(name))[0]
        im_heat = make_heatmap(max_ch.astype(np.uint8))
        heat_path = os.path.join(out_dir, f"{stem}-diff.png")
        sheet_path = os.path.join(out_dir, f"{stem}-sheet.png")
        im_heat.save(heat_path)
        make_contact_sheet(im_a, im_b, im_heat, name).save(sheet_path)

    return {
        "name": name,
        "golden": os.path.abspath(path_a),
        "test": os.path.abspath(path_b),
        "size": list(im_a.size),
        "resized_test": resized,
        "identical": max_delta == 0,
        "psnr_db": None if math.isinf(psnr) else round(psnr, 3),
        "ssim": round(ssim, 5),
        "mae": round(mae, 4),
        "max_delta": max_delta,
        "changed_pct": round(changed_pct, 4),
        "major_pct": round(major_pct, 4),
        "black_golden_pct": round(black_a, 4),
        "black_test_pct": round(black_b, 4),
        "black_delta_pct": round(black_delta, 4),
        "passed": passed,
        "reasons": reasons,
        "heatmap": heat_path,
        "sheet": sheet_path,
    }

parser = argparse.ArgumentParser(prog="visual-diff.sh diff")
parser.add_argument("golden")
parser.add_argument("test")
parser.add_argument("--out", default="")
parser.add_argument("--tol", type=int, default=2)
parser.add_argument("--min-psnr", type=float, default=38.0)
parser.add_argument("--min-ssim", type=float, default=0.985)
parser.add_argument("--max-changed-pct", type=float, default=1.0)
parser.add_argument("--max-black-delta", type=float, default=0.5)
parser.add_argument("--no-images", action="store_true")
args = parser.parse_args()

out_dir = args.out or f"/tmp/victory-visual-diff-{time.strftime('%Y%m%d-%H%M%S')}"
out_dir = os.path.abspath(out_dir)
if inside_repo(out_dir):
    print(f"visual-diff.sh: refusing output directory inside repository ({out_dir})", file=sys.stderr)
    sys.exit(2)
os.makedirs(out_dir, exist_ok=True)

pairs = []
if os.path.isfile(args.golden) and os.path.isfile(args.test):
    pairs.append((os.path.basename(args.golden), args.golden, args.test))
elif os.path.isdir(args.golden) and os.path.isdir(args.test):
    ga = {f: os.path.join(args.golden, f) for f in sorted(os.listdir(args.golden)) if f.lower().endswith(".png")}
    gb = {f: os.path.join(args.test, f) for f in sorted(os.listdir(args.test)) if f.lower().endswith(".png")}
    common = sorted(set(ga) & set(gb))
    if not common:
        print(f"visual-diff.sh: no matching PNG filenames between {args.golden} ({len(ga)} files) and {args.test} ({len(gb)} files)", file=sys.stderr)
        sys.exit(2)
    missing_test = sorted(set(ga) - set(gb))
    if missing_test:
        print(f"visual-diff.sh: note: {len(missing_test)} golden PNG(s) absent in test dir (e.g. {missing_test[0]})", file=sys.stderr)
    for f in common:
        pairs.append((f, ga[f], gb[f]))
else:
    print("visual-diff.sh: both inputs must be PNG files or both must be directories", file=sys.stderr)
    sys.exit(2)

results = [compare_pair(name, pa, pb, out_dir, args) for name, pa, pb in pairs]
failed = [r for r in results if not r["passed"]]
report = {
    "passed": len(failed) == 0,
    "frames_compared": len(results),
    "frames_failed": len(failed),
    "thresholds": {
        "tol": args.tol,
        "min_psnr": args.min_psnr,
        "min_ssim": args.min_ssim,
        "max_changed_pct": args.max_changed_pct,
        "max_black_delta": args.max_black_delta,
    },
    "out_dir": out_dir,
    "frames": results,
}
report_path = os.path.join(out_dir, "report.json")
with open(report_path, "w") as fp:
    json.dump(report, fp, indent=2)

for r in results:
    psnr_s = "inf" if r["psnr_db"] is None else f"{r['psnr_db']:6.2f}"
    tag = "PASS" if r["passed"] else "FAIL"
    why = "" if r["passed"] else "  [" + ", ".join(r["reasons"]) + "]"
    print(f"[{tag}] {r['name']:24s} PSNR={psnr_s} dB  SSIM={r['ssim']:.4f}  MAE={r['mae']:5.2f}  "
          f"max={r['max_delta']:3d}  chg>{args.tol}={r['changed_pct']:5.2f}%  blkΔ={r['black_delta_pct']:+5.2f}%{why}")

status = "PASS" if not failed else f"FAIL ({len(failed)}/{len(results)} regressed)"
print(f"visual-diff: {status} | artifacts -> {out_dir}")
sys.exit(0 if not failed else 1)
PY
    ;;

self-test)
    tmp=$(mktemp -d /tmp/victory-vdiff-selftest.XXXXXX)
    trap 'rm -rf "$tmp"' EXIT
    python3 - "$tmp" <<'PY'
import os, sys
import numpy as np
from PIL import Image

root = sys.argv[1]
gdir = os.path.join(root, "golden")
t_ok = os.path.join(root, "test_ok")
t_bad = os.path.join(root, "test_bad")
os.makedirs(gdir); os.makedirs(t_ok); os.makedirs(t_bad)

h, w = 128, 128
y, x = np.mgrid[0:h, 0:w]
base = np.stack([
    ((x * 2) % 256).astype(np.uint8),
    ((y * 2) % 256).astype(np.uint8),
    (((x + y)) % 256).astype(np.uint8),
], axis=2)
base = np.clip(base.astype(np.int32) + 32, 32, 240).astype(np.uint8)

Image.fromarray(base).save(os.path.join(gdir, "frame-000060.png"))
# 1-LSB rounding jitter (must PASS under default tol=2)
jitter = np.clip(base.astype(np.int32) + 1, 0, 255).astype(np.uint8)
Image.fromarray(jitter).save(os.path.join(t_ok, "frame-000060.png"))
# Localized 24x24 black patch artifact (~3.5% of frame: must FAIL black-patch & PSNR checks)
broken = base.copy()
broken[40:64, 40:64, :] = 0
Image.fromarray(broken).save(os.path.join(t_bad, "frame-000060.png"))
PY
    echo "=== self-test 1: 1-LSB rounding jitter (expect PASS) ==="
    sh "$0" diff "$tmp/golden" "$tmp/test_ok" --out "$tmp/out_ok"
    [ -f "$tmp/out_ok/report.json" ]
    [ -f "$tmp/out_ok/frame-000060-diff.png" ]
    [ -f "$tmp/out_ok/frame-000060-sheet.png" ]
    echo "=== self-test 2: 24x24 black patch regression (expect FAIL) ==="
    if sh "$0" diff "$tmp/golden" "$tmp/test_bad" --out "$tmp/out_bad"; then
        echo "self-test FAILED: black patch unexpectedly passed!" >&2
        exit 1
    fi
    [ -f "$tmp/out_bad/report.json" ]
    [ -f "$tmp/out_bad/frame-000060-diff.png" ]
    [ -f "$tmp/out_bad/frame-000060-sheet.png" ]
    echo "visual-diff.sh self-test: ALL PASSED"
    ;;

*)
    usage
    ;;
esac
