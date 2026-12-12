#!/usr/bin/env python3
"""The batch summary: each arm's median, and the control runs' spread.

    python3 tools/macos/bench/summary.py --batch ID [--results PATH] [--metric median_fps]

The spread of the control runs is the noise floor of *this* batch: the control arm
changes nothing, so whatever it varies by is what "no difference" looks like here.
A difference between the arms smaller than that spread is reported as `no proven
difference`, never as a percentage win. Fewer than two control runs is no floor at
all, and the arms are then listed without a verdict.

`--slow` names rows to count apart (they went into a slow state partway); they are
listed under the floor line rather than silently dropped.
"""

import argparse
import os
import statistics
import sys

from logparse import number


def rows(path, batch):
    with open(os.path.expanduser(path), errors="replace") as table:
        header = None
        for line in table:
            fields = line.rstrip("\n").split("\t")
            if header is None:
                header = fields
                continue
            if len(fields) != len(header):
                continue
            row = dict(zip(header, fields))
            if batch and row.get("batch") != batch:
                continue
            yield row


def fmt(value):
    return "-" if value is None else f"{value:.2f}"


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--batch", required=True)
    parser.add_argument("--results", default=os.path.expanduser("~/mixVI-reports/results.tsv"))
    parser.add_argument("--metric", default="median_fps")
    parser.add_argument("--slow", default="", help="comma-separated run ids to count apart")
    args = parser.parse_args(argv)

    slow = {name for name in args.slow.split(",") if name}
    kept = [r for r in rows(args.results, args.batch) if r["run_id"] not in slow and r.get("arm") != "warmup"]
    if not kept:
        print(f"no rows for batch {args.batch} in {args.results}", file=sys.stderr)
        return 1

    print(f"batch {args.batch}: {len(kept)} runs, metric {args.metric}")
    print(f"{'run':28} {'arm':8} {'seconds':>7} {args.metric:>10} {'low5':>7} {'max_ms':>7} {'peak_mib':>9} {'exit':>9}")
    arms = {}
    for row in kept:
        value = number(row.get(args.metric))
        print(
            f"{row['run_id'][:28]:28} {row['arm'][:8]:8} {row.get('seconds','-'):>7} "
            f"{fmt(value):>10} {fmt(number(row.get('low5_fps'))):>7} "
            f"{fmt(number(row.get('frame_max_ms'))):>7} {row.get('peak_device_mib','-'):>9} "
            f"{row.get('exit','-'):>9}"
        )
        if value is not None:
            arms.setdefault(row["arm"], []).append(value)

    if not arms:
        print("no arm has a number for the metric: were the runs analysed with MIX_METAL_STATS=1?")
        return 1

    medians = {arm: statistics.median(values) for arm, values in arms.items()}
    print()
    for arm, values in sorted(arms.items()):
        print(f"{arm:10} median {args.metric} {medians[arm]:.2f} over {len(values)} run(s): "
              + ", ".join(f"{v:.2f}" for v in values))

    control = arms.get("control", [])
    base = medians.get("control")
    floor = None
    print()
    if len(control) < 2:
        print("no floor measured: fewer than two control runs; the arms are not ranked")
    elif base == 0:
        print("no floor measured: zero control median; percentage changes are undefined")
    else:
        low, high = min(control), max(control)
        floor = (high - low) / abs(base) * 100.0
        print(f"spread of the control runs: {floor:.1f}% ({args.metric} {low:.2f} to {high:.2f}); "
              f"a difference smaller than {floor:.1f}% is noise")
    if slow:
        print(f"counted apart: {len(slow)} run(s) named slow ({', '.join(sorted(slow))})")

    if floor is not None:
        lower_is_better = args.metric.endswith(("_ms", "_mib")) or args.metric == "gpu_errors"
        print()
        for arm, median in sorted(medians.items()):
            if arm == "control":
                continue
            change = (median - base) / abs(base) * 100.0
            if change == 0 or abs(change) < floor:
                verdict = "no proven difference"
            else:
                improved = change < 0 if lower_is_better else change > 0
                verdict = "gain" if improved else "loss"
            print(f"{arm}: {change:+.1f}% against the control median ({verdict})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
