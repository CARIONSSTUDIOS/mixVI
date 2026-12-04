#!/bin/sh
# Read local Metal readbacks using the same Python runtime as inspect-metal-probe.sh.
exec python3 - "$@" <<'PY'
"""List draws that changed a sampled RGBA8 patch on a requested Metal frame."""
import argparse
from collections import defaultdict
from pathlib import Path
import re
import struct


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path, help="runtime log with INFO diagnostics")
    parser.add_argument("captures", type=Path, help="VICTORY_METAL_POST_PROBE_DIR")
    args = parser.parse_args()

    pair = re.compile(r"metal completed color patch pair frame=(\d+) sequence=(\d+)")
    surface = re.compile(r"metal tiled lighting surface frame=(\d+) word=(\d+) .*?handle=(\d+)")
    completed = set()
    slots = defaultdict(set)
    with args.log.open(errors="replace") as log:
        for line in log:
            if match := pair.search(line):
                completed.add(tuple(map(int, match.groups())))
            elif match := surface.search(line):
                frame, word, target = map(int, match.groups())
                slots[frame, target].add(word)

    filename = re.compile(r"color-patch-(\d+)-(\d+)-([a-f0-9]+)-t(\d+)-w\d+-h\d+\.bin")
    row = struct.Struct("<32I")
    reports = []
    captured = set()
    for path in args.captures.glob("color-patch-*.bin"):
        match = filename.fullmatch(path.name)
        if not match:
            continue
        frame, sequence, shader, target = match.groups()
        key = int(frame), int(sequence)
        if key not in completed:
            continue
        data = path.read_bytes()
        if len(data) != 2 * 32 * 256:
            continue
        captured.add(key)
        changed = 0
        for y in range(32):
            before = row.unpack_from(data, y * 256)
            after = row.unpack_from(data, (32 + y) * 256)
            changed += sum((a ^ b) & 0xffffff != 0 for a, b in zip(before, after))
        if changed:
            words = ",".join(map(str, sorted(slots[int(frame), int(target)]))) or "-"
            reports.append((*key, shader, target, words, changed))

    print("frame sequence pixel_shader target lighting_words changed_rgb_pixels")
    for report in sorted(reports):
        print(*report)
    print(f"{len(captured)} complete readbacks, {len(completed - captured)} missing or truncated")
    if not captured:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
PY
