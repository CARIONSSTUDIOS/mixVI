#!/usr/bin/env python3
"""Reads one mixVI run log and reports the run's frame numbers.

    python3 tools/macos/bench/logparse.py <log> [--window A:B] [--json]

The numbers come from the log lines mixVI already prints (`VICTORY_METAL_STATS=1`
gives both), and the times are counted from the log's `gameinput: GameInputCreate`
line, which `docs/reproduce-mixvi.md` uses as the run's anchor:

  metal frame summary frame=3757 fps=20.37 frame_ms=49.1 ... device_mib=11700 gpu_errors=0
      every ~5 s: the presents in that window, and their mean rate.
  metal present intervals frame=3757 samples=102 over_100_ms=0 p50_ms=53.9 p95_ms=62.4 max_ms=67.8
      every ~5 s: the percentiles of the present-to-present intervals in it.

So `median_fps` is the median of the windows' median interval, `low5_fps` the median
of their 95th percentiles, and `low1_fps` the worst interval of the whole window -
not per-frame percentiles, which mixVI does not print yet. A field the log never
printed is `None` and reports as `-`.
"""

import argparse
import datetime
import json
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
STAMP = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+Z)\s")
PAIR = re.compile(r"([A-Za-z_][A-Za-z0-9_]*)=([^\s\"]+)")
ANCHOR = "gameinput: GameInputCreate"


def stamp(line):
    m = STAMP.match(line)
    if not m:
        return None
    return datetime.datetime.fromisoformat(m.group(1).replace("Z", "+00:00")).timestamp()


def pairs(line):
    return {k: v for k, v in PAIR.findall(line)}


def number(text):
    try:
        return float(text)
    except (TypeError, ValueError):
        return None


def median(values):
    values = sorted(values)
    if not values:
        return None
    middle = len(values) // 2
    if len(values) % 2:
        return values[middle]
    return (values[middle - 1] + values[middle]) / 2.0


def window_of(spec):
    if not spec:
        return 0.0, float("inf")
    start, _, end = spec.partition(":")
    return float(start or 0), float(end or "inf")


def parse(path, window=None):
    start_s, end_s = window_of(window)
    anchor = None
    first = None
    summaries = []
    intervals = []
    shots = []
    errors = 0
    cached = 0
    translated = 0
    prewarm = []
    with open(path, errors="replace") as log:
        for raw in log:
            line = ANSI.sub("", raw)
            if " ERROR " in line:
                errors += 1
            at = stamp(line)
            if at is not None:
                if first is None:
                    first = at
                if anchor is None and ANCHOR in line:
                    anchor = at
            if "metal frame summary" in line:
                fields = pairs(line)
                summaries.append(
                    {
                        "at": at,
                        "frame": number(fields.get("frame")),
                        "fps": number(fields.get("fps")),
                        "frame_ms": number(fields.get("frame_ms")),
                        "device_mib": number(fields.get("device_mib")),
                        "gpu_errors": number(fields.get("gpu_errors")),
                        "drawable": fields.get("drawable"),
                    }
                )
            elif "metal present intervals" in line:
                fields = pairs(line)
                intervals.append(
                    {
                        "at": at,
                        "samples": number(fields.get("samples")),
                        "p50_ms": number(fields.get("p50_ms")),
                        "p95_ms": number(fields.get("p95_ms")),
                        "max_ms": number(fields.get("max_ms")),
                    }
                )
            elif "shot saved" in line:
                for word in line.split():
                    if word.startswith("/") and word.endswith(".png"):
                        shots.append(word)
            elif "shader translated" in line:
                if "cached=false" in line:
                    translated += 1
                elif "cached=true" in line:
                    cached += 1
            elif "Metal prewarm:" in line:
                prewarm.append(line.strip())

    base = anchor if anchor is not None else first
    result = {
        "log": path,
        "anchor": "gameinput" if anchor is not None else ("first line" if first else None),
        "anchor_utc": (
            datetime.datetime.fromtimestamp(anchor, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
            if anchor is not None
            else None
        ),
        "window": [start_s, None if end_s == float("inf") else end_s],
        "frames": None,
        "mean_fps": None,
        "median_fps": None,
        "low5_fps": None,
        "low1_fps": None,
        "frame_median_ms": None,
        "frame_p95_ms": None,
        "frame_max_ms": None,
        "longest_gap_ms": None,
        "peak_device_mib": None,
        "gpu_errors": None,
        "reached_s": None,
        "windows": 0,
        "drawable": None,
        "shots": shots,
        "shaders_cached": cached,
        "shaders_translated": translated,
        "prewarm": prewarm,
        "errors": errors,
    }
    if base is None or not summaries:
        return result

    def inside(entry):
        if entry["at"] is None:
            return False
        offset = entry["at"] - base
        return start_s <= offset <= end_s

    kept = [s for s in summaries if inside(s)]
    spans = [i for i in intervals if inside(i)]
    result["windows"] = len(kept)
    if kept:
        frames = 0.0
        previous = None
        for entry in kept:
            if previous is not None and entry["frame"] is not None:
                frames += entry["frame"] - previous
            previous = entry["frame"]
        if len(kept) > 1:
            result["frames"] = int(round(frames))
            # Each summary covers its own ~5 s window, so the count over the
            # count of windows is the mean rate, however the window is clipped.
            result["mean_fps"] = round(frames / (5.0 * (len(kept) - 1)), 2)
        last = kept[-1]
        result["reached_s"] = round(last["at"] - base, 1)
        result["drawable"] = last["drawable"]
        device = [s["device_mib"] for s in summaries if s["device_mib"] is not None]
        if device:
            result["peak_device_mib"] = int(max(device))
        guesses = [s["gpu_errors"] for s in summaries if s["gpu_errors"] is not None]
        if guesses:
            result["gpu_errors"] = int(max(guesses))
        if intervals:
            p50 = [i["p50_ms"] for i in spans if i["p50_ms"] is not None]
            p95 = [i["p95_ms"] for i in spans if i["p95_ms"] is not None]
            worst = [i["max_ms"] for i in spans if i["max_ms"] is not None]
            if p50:
                result["frame_median_ms"] = round(median(p50), 1)
                result["median_fps"] = round(1000.0 / median(p50), 2)
            if p95:
                result["frame_p95_ms"] = round(median(p95), 1)
                result["low5_fps"] = round(1000.0 / median(p95), 2)
            if worst:
                result["frame_max_ms"] = round(max(worst), 1)
                result["low1_fps"] = round(1000.0 / max(worst), 2)
                result["longest_gap_ms"] = round(max(worst), 1)
        elif result["frames"] is not None:
            # No present intervals: the windows' own mean is all there is.
            rates = [s["fps"] for s in kept if s["fps"] is not None]
            if rates:
                result["median_fps"] = round(median(rates), 2)
    return result


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("log")
    parser.add_argument("--window", help="measurement window in seconds after the anchor, A:B")
    parser.add_argument("--json", action="store_true", help="print the whole result as JSON")
    args = parser.parse_args(argv)
    result = parse(args.log, args.window)
    if args.json:
        print(json.dumps(result, indent=2))
        return 0
    for key, value in result.items():
        if key in ("shots", "prewarm"):
            continue
        print(f"{key}={'-' if value is None else value}")
    for shot in result["shots"]:
        print(f"shot={shot}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
