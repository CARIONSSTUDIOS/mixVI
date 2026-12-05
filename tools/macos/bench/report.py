#!/usr/bin/env python3
"""Writes one run's row into the results table, outside the repository.

    python3 tools/macos/bench/report.py --log RUN/game.log --results ~/MIXVI-reports/results.tsv \\
        --run-id ID --commit HASH --dirty 0 --switches HASH --arm control --batch B \\
        --seconds 600 --window 60:590 --exit 0 --samples RUN/samples.tsv --scene -

One row per run, tab separated, a header row on a new file. A number the run never
printed is `-`, never an estimate: see `logparse.py` for what each frame field is
made of. `peak_swap_mib` and `seconds` come from the samples file, which is the only
place the Mac's own memory is recorded.

Columns: run_id utc commit dirty switches arm batch seconds window_s frames
median_fps low5_fps low1_fps frame_median_ms frame_p95_ms frame_max_ms
longest_gap_ms peak_device_mib peak_swap_mib gpu_errors exit scene log shots
"""

import argparse
import datetime
import os
import sys

import logparse

COLUMNS = [
    "run_id",
    "utc",
    "commit",
    "dirty",
    "switches",
    "arm",
    "batch",
    "seconds",
    "window_s",
    "frames",
    "median_fps",
    "low5_fps",
    "low1_fps",
    "frame_median_ms",
    "frame_p95_ms",
    "frame_max_ms",
    "longest_gap_ms",
    "peak_device_mib",
    "peak_swap_mib",
    "gpu_errors",
    "exit",
    "scene",
    "log",
    "shots",
]


def peak_swap_mib(path):
    """The largest `vm.swapusage` "used" in a samples file, in MiB."""
    peak = None
    try:
        with open(path, errors="replace") as samples:
            for line in samples:
                if line.startswith("elapsed_s") or not line.strip():
                    continue
                for field in line.split("\t"):
                    if "used" not in field:
                        continue
                    words = field.replace("=", " = ").split()
                    for index, word in enumerate(words):
                        if word != "used":
                            continue
                        for after in words[index + 1:]:
                            if not after.endswith("M"):
                                continue
                            try:
                                value = float(after[:-1])
                            except ValueError:
                                break
                            peak = value if peak is None else max(peak, value)
                            break
    except OSError:
        return None
    return None if peak is None else int(round(peak))


def cell(value):
    if value is None:
        return "-"
    if isinstance(value, float):
        return f"{value:.2f}"
    return str(value)


def row(values):
    return "\t".join(cell(v) for v in values)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--log", required=True)
    parser.add_argument("--results", required=True)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--commit", default="-")
    parser.add_argument("--dirty", default="-")
    parser.add_argument("--switches", default="-")
    parser.add_argument("--arm", default="control")
    parser.add_argument("--batch", default="-")
    parser.add_argument("--seconds", default="-")
    parser.add_argument("--window", default=None)
    parser.add_argument("--exit", default="-")
    parser.add_argument("--samples", default=None)
    parser.add_argument("--scene", default="-")
    parser.add_argument("--shots", default=None)
    parser.add_argument("--print-only", action="store_true", help="print the row, write nothing")
    args = parser.parse_args(argv)

    metrics = logparse.parse(args.log, args.window)
    shots = args.shots or (os.path.dirname(metrics["shots"][0]) if metrics["shots"] else "-")
    window = args.window or "-"
    values = [
        args.run_id,
        datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        args.commit,
        args.dirty,
        args.switches,
        args.arm,
        args.batch,
        args.seconds,
        window,
        metrics["frames"],
        metrics["median_fps"],
        metrics["low5_fps"],
        metrics["low1_fps"],
        metrics["frame_median_ms"],
        metrics["frame_p95_ms"],
        metrics["frame_max_ms"],
        metrics["longest_gap_ms"],
        metrics["peak_device_mib"],
        peak_swap_mib(args.samples) if args.samples else None,
        metrics["gpu_errors"],
        args.exit,
        args.scene,
        os.path.abspath(args.log),
        shots,
    ]
    line = row(values)
    if args.print_only:
        print("\t".join(COLUMNS))
        print(line)
        return 0
    results = os.path.abspath(os.path.expanduser(args.results))
    os.makedirs(os.path.dirname(results), exist_ok=True)
    fresh = not os.path.exists(results) or os.path.getsize(results) == 0
    with open(results, "a") as table:
        if fresh:
            table.write("\t".join(COLUMNS) + "\n")
        table.write(line + "\n")
    print(line)
    print(f"row appended to {results}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
