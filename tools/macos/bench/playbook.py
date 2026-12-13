"""Run two warmups and a native ABBA comparison at a calibrated T0."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import time

import logparse

HERE = Path(__file__).resolve().parent


def measure(path, start):
    window = f"{start}:{start + 5}"
    result = logparse.parse(str(path), window)
    if result["anchor"] != "gameinput" or result["gpu_errors"] != 0:
        raise ValueError(f"{path}: missing anchor or GPU errors")
    if not 4750 <= result.get("present_duration_ms", 0) <= 5250 or not (result.get("gpu_busy_median_ms") or 0) > 0:
        raise ValueError(f"{path}: need exact present samples and GPU timing")
    # Each report describes the preceding five seconds. Reject partial
    # intervals and multiple reports straddling the requested boundaries.
    header = {}
    reports = []
    anchor = None
    archive = False
    pixels = set()
    with path.open(errors="replace") as lines:
        for line in lines:
            if line.startswith("switches:"):
                break
            key, _, value = line.strip().partition(" ")
            header[key] = value.strip()
        for line in lines:
            line = logparse.ANSI.sub("", line)
            if re.search(r"mix_metal: binary archives read-only \([1-9]\d* shards\)", line):
                archive = True
            size = re.search(r"resolution: render scale .*? (\d+x\d+) render ", line)
            if size:
                pixels.add(size[1])
            if "metal frame summary" in line:
                at = logparse.stamp(line)
                if anchor is not None and at is not None and start <= at - anchor <= start + 5:
                    reports.append((at, logparse.pairs(line)))
            if logparse.ANCHOR in line and anchor is None:
                anchor = logparse.stamp(line)
    if len(reports) != 1 or len(pixels) != 1 or result["windows"] != 1:
        raise ValueError(f"{path}: need one summary and known render dimensions")
    if not archive:
        raise ValueError(f"{path}: no populated read-only binary archive reported")
    end, report = reports[0]
    # Intervals are emitted at the end of the frame report, not the
    # beginning of the selection window.
    begin = end - result["present_duration_ms"] / 1000
    with path.with_name("wired.tsv").open() as samples:
        next(samples, None)
        wired = [float(mib) for stamp, mib in (row.split() for row in samples) if begin <= float(stamp) <= end]
    if not wired:
        raise ValueError(f"{path}: no wired RAM samples during the frame report")
    result["system_wired_peak_mib"] = max(wired)
    result["system_wired_samples"] = len(wired)
    for field in ("pipeline_wait_ms", "pipeline_wait_frame_ms", "gpu_errors"):
        if logparse.number(report.get(field)) != 0:
            raise ValueError(f"{path}: missing or nonzero {field}")
    if header.get("dirty_files") != "0" or not result["drawable"]:
        raise ValueError(f"{path}: dirty checkout or missing drawable")
    identity = tuple(header[k] for k in ("commit", "macos", "chip")) + (pixels.pop(), result["drawable"])
    return identity, result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--start", type=int, required=True, help="settled window start after GameInputCreate")
    parser.add_argument("exe")
    args = parser.parse_args()
    if args.start < 0:
        parser.error("start must be nonnegative")
    batch = time.strftime("playbook-%Y%m%d-%H%M%S")
    root = Path(os.getenv("MIXVI_RUNS", str(Path.home() / "mixVI-runs")))
    identity = None
    for index, arm in enumerate("ABABBA"):
        label = f"{batch}-{index}-{arm}"
        run = root / label
        subprocess.run([
            str(HERE / "run.sh"), "--label", label, "--out", str(run),
            "--batch", batch, "--arm", "warmup" if index < 2 else ("control" if arm == "A" else "trial"),
            "--seconds", str(args.start + 60), "--window", f"{args.start}:{args.start + 5}",
            "--set", "MIX_HEADLESS=0", "--set", "MIX_PLAYBOOK_BENCH=1",
            "--set", "MIX_METAL_PRESENT_SAMPLES=1", "--set", f"MIX_PLAYBOOK={int(arm == 'B')}",
            "--", args.exe, "--console", "series-s",
        ], check=True)
        if index < 2:
            continue
        current, result = measure(run / "game.log", args.start)
        if identity is not None and current != identity:
            raise ValueError(f"commit, Mac or resolution changed: {identity} vs {current}")
        identity = current
        print(json.dumps({"arm": arm, "identity": identity, "metrics": result}), flush=True)


if __name__ == "__main__":
    main()
