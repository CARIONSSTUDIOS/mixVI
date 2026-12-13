#!/usr/bin/env python3
"""Reads one mixVI run log and reports the run's frame numbers.

    python3 tools/macos/bench/logparse.py <log> [--window A:B | --game-window A:B] [--json]

The numbers come from the log lines mixVI already prints (`MIX_METAL_STATS=1`
gives both), and the times are counted from the log's `gameinput: GameInputCreate`
line, which `docs/reproduce-mixvi.md` uses as the run's anchor:

  metal frame summary frame=3757 fps=20.37 frame_ms=49.1 ... device_mib=11700 gpu_errors=0
      every ~5 s: the presents in that window, and their mean rate.
  metal present intervals frame=3757 samples=102 over_100_ms=0 p50_ms=53.9 p95_ms=62.4 max_ms=67.8
      every ~5 s: the percentiles of the present-to-present intervals in it.

`mean_fps` divides the change in frame count by the elapsed time between the
first and last frame summaries inside the requested window.

With `MIX_METAL_PRESENT_SAMPLES=1`, percentiles combine the individual
rendered-frame intervals from the selected reports. Older logs use the median
of each report's p50 and p95 and the worst interval for `low1_fps`. A field the
log never printed is `None` and reports as `-`.

A game-clock window requires a capture at each endpoint. It uses only reports
whose present intervals lie wholly between those capture frames. With
`MIX_METAL_TRACE_PRESENT_MS` enabled, `longest_traced_present_gap_ms` also
looks at individual hitches that end inside the window, including those
reported in a partial batch at either edge.

With `MIX_GPU_PASS_STATS=1`, the selected reports also summarize the GPU time
attributed to each program while it appeared in a report's top list. Empty
reports outside a sampling window are skipped.
Texture staging peaks use samples inside the window. Copy and reuse totals only
include reports whose entire sampling interval belongs to that window.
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
GAME_SHOT = re.compile(r"\bgame-(\d+)-frame-(\d+)\.png(?=\s|$)")
PASS_HEADER = re.compile(r"MIX_GPU_PASS_STATS: GPU time per program, per frame, top (\d+)")
PASS_PROGRAM = re.compile(r"MIX_GPU_PASS_STATS: program\s+.*?\bprogram=(.+?)\s+pipelines=")
NATIVE_GPU_FAULT = re.compile(r"^mix_metal: command buffer (\d+) failed:")
NATIVE_PRESENT_FAULT = re.compile(
    r"^mix_metal: (MetalFX input|MetalFX spatial|present|framegen follow-up) command buffer failed: code \d+, frame (\d+),"
)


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


def game_window_of(spec):
    if not re.fullmatch(r"[0-9]+:[0-9]+", spec):
        raise argparse.ArgumentTypeError("expected two captured game seconds, A:B")
    start, end = map(int, spec.split(":"))
    if end <= start:
        raise argparse.ArgumentTypeError("the ending game second must follow the start")
    return start, end


def exact_present_samples(spans, by_frame):
    """Use the full selected window or fall back to its aggregate reports."""
    values = []
    for interval in spans:
        samples = by_frame.get(interval["frame"])
        if not samples or len(samples) != interval["samples"]:
            return []
        values.extend(samples)
    values.sort()
    return values


def gpu_program_summary(spans, reports):
    frames = 0
    windows = 0
    total_ms = 0.0
    listed_ms = 0.0
    lost_samples = 0
    programs = {}
    for span in spans:
        report = reports.get(span["frame"])
        count = span["samples"]
        if not report or not count or len(report["programs"]) != report["expected"]:
            continue
        if not (report["expected"] or report["gpu_ms"] or report["lost_samples"]):
            continue
        frames += count
        windows += 1
        total_ms += count * report["gpu_ms"]
        listed_ms += count * report["top_ms"]
        lost_samples += report["lost_samples"]
        for name, ms in report["programs"].items():
            elapsed, seen = programs.get(name, (0.0, 0))
            programs[name] = (elapsed + count * ms, seen + 1)
    if not frames:
        return None
    return {
        "windows": windows,
        "present_intervals": int(frames),
        "gpu_ms_per_frame": round(total_ms / frames, 2),
        "listed_ms_per_frame": round(listed_ms / frames, 2),
        "lost_samples": int(lost_samples),
        "programs": [
            {"program": name, "listed_ms_per_frame": round(ms / frames, 2), "listed_windows": seen}
            for name, (ms, seen) in sorted(programs.items(), key=lambda row: (-row[1][0], row[0]))
        ],
    }


def texture_staging_summary(reports, start, end):
    samples = [fields for at, fields in reports if start <= at <= end]
    if not samples:
        return None
    complete = [fields for (before, _), (at, fields) in zip(reports, reports[1:]) if start <= before < at <= end]
    idle = [fields for fields in samples if fields.get("waiting") == "0" and fields.get("drain_partial") == "0"]
    stats = {"samples": len(samples), "idle_samples": len(idle), "complete_reports": len(complete)}
    for key in ("staging_mib", "staging_loaded_mib", "staging_streamed_mib", "waiting", "drain_max_ms", "ready_wait_max",
                "upload_stage_ms", "upload_detile_ms", "upload_detile_peak_ms"):
        values = [n for fields in samples if (n := number(fields.get(key))) is not None]
        if values:
            stats[f"peak_{key}"] = max(values)
    # Keep acquisition time and allocation sources from the same drain as the
    # slowest staging sample. Independent maxima can describe different work.
    slowest = max(samples, key=lambda fields: number(fields.get("upload_stage_peak_ms")) or 0.0)
    if (stage := number(slowest.get("upload_stage_peak_ms"))) and stage > 0:
        stats["slowest_upload_stage"] = {"ms": stage}
        for key in ("staging_acquire_ms", "staging_pooled_chunks", "staging_fresh_chunks",
                    "staging_wrapped_chunks", "staging_failed_chunks", "staging_oversized_chunks"):
            if (n := number(slowest.get(key))) is not None:
                stats["slowest_upload_stage"][key] = n
    idle_streamed = [n for fields in idle if (n := number(fields.get("staging_streamed_mib"))) is not None]
    if idle_streamed:
        stats["peak_idle_streamed_mib"] = max(idle_streamed)
    for key in ("whole_read_reused_mib", "retained_staging_copy_mib", "staging_cow_mib"):
        values = [number(fields.get(key)) for fields in complete]
        if values and all(n is not None for n in values):
            stats[key] = int(sum(values))
    return stats


def parse(path, window=None, *, game_window=None):
    start_s, end_s = window_of(window)
    anchor = None
    first = None
    summaries = []
    intervals = []
    traced_gaps = []
    present_samples = {}
    pass_reports = {}
    staging_reports = []
    summary_frame = None
    shots = []
    game_frames = {}
    native_faults = set()
    present_faults = set()
    present_error_counts = []
    errors = 0
    cached = 0
    translated = 0
    prewarm = []
    with open(path, errors="replace") as log:
        for raw in log:
            line = ANSI.sub("", raw)
            if " ERROR " in line:
                errors += 1
            if (fault := NATIVE_GPU_FAULT.match(line)):
                native_faults.add(fault[1])
            elif (fault := NATIVE_PRESENT_FAULT.match(line)):
                present_faults.add(fault.groups())
            elif line.startswith("mix_metal: stats/frame") and (count := number(pairs(line).get("perr"))) is not None:
                present_error_counts.append(count)
            at = stamp(line)
            if at is not None:
                if first is None:
                    first = at
                if anchor is None and ANCHOR in line:
                    anchor = at
            if "metal frame summary" in line:
                fields = pairs(line)
                frame = number(fields.get("frame"))
                if frame is None:
                    continue
                summary_frame = frame
                summaries.append(
                    {
                        "at": at,
                        "frame": frame,
                        "fps": number(fields.get("fps")),
                        "frame_ms": number(fields.get("frame_ms")),
                        "gpu_busy_ms": number(fields.get("gpu_busy_ms")),
                        "encode_ms": number(fields.get("encode_ms")),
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
                        "frame": number(fields.get("frame")),
                        "samples": number(fields.get("samples")),
                        "p50_ms": number(fields.get("p50_ms")),
                        "p95_ms": number(fields.get("p95_ms")),
                        "max_ms": number(fields.get("max_ms")),
                    }
                )
            elif "metal present samples" in line:
                fields = pairs(line)
                frame = number(fields.get("frame"))
                value = fields.get("present_samples_us", "")
                if frame is not None and re.fullmatch(r"[1-9][0-9]*(?:,[1-9][0-9]*)*", value):
                    present_samples[frame] = [int(sample) for sample in value.split(",")]
            elif "metal slow present interval" in line:
                fields = pairs(line)
                frame = number(fields.get("frame"))
                gap = number(fields.get("gap_ms"))
                if frame is not None and gap is not None and gap > 0:
                    traced_gaps.append({"at": at, "frame": frame, "gap_ms": gap})
            elif summary_frame is not None and (match := PASS_HEADER.search(line)):
                fields = pairs(line)
                count, gpu_ms, top_ms, lost = (
                    number(fields.get(key)) for key in ("programs", "gpu_ms", "top_ms", "lost_samples")
                )
                if all(value is not None for value in (count, gpu_ms, top_ms, lost)):
                    pass_reports[summary_frame] = {
                        "expected": min(int(match[1]), int(count)), "gpu_ms": gpu_ms,
                        "top_ms": top_ms, "lost_samples": lost, "programs": {},
                    }
            elif summary_frame in pass_reports and (match := PASS_PROGRAM.search(line)):
                ms = number(pairs(line).get("gpu_ms"))
                if ms is not None:
                    pass_reports[summary_frame]["programs"][match[1]] = ms
            elif at is not None and "larp mips (5 s)" in line:
                staging_reports.append((at, pairs(line)))
            elif "shot saved" in line:
                if game_window and (match := GAME_SHOT.search(line)):
                    second, frame = map(int, match.groups())
                    game_frames.setdefault(second, frame)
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
    gpu_error_counts = [s["gpu_errors"] for s in summaries if s["gpu_errors"] is not None]
    if native_faults:
        gpu_error_counts.append(len(native_faults))
    if present_faults:
        present_error_counts.append(len(present_faults))
    gpu_error_total = max(gpu_error_counts, default=0) + max(present_error_counts, default=0)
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
        "gpu_busy_median_ms": None,
        "encode_median_ms": None,
        "longest_gap_ms": None,
        "longest_traced_present_gap_ms": None,
        "peak_device_mib": None,
        "gpu_errors": int(gpu_error_total) if gpu_error_counts or present_error_counts else None,
        "reached_s": None,
        "windows": 0,
        "drawable": None,
        "shots": shots,
        "shaders_cached": cached,
        "shaders_translated": translated,
        "prewarm": prewarm,
        "errors": errors,
    }
    if game_window:
        absent = [second for second in game_window if second not in game_frames]
        if absent:
            raise ValueError("missing game-clock capture at " + ", ".join(map(str, absent)) + " s")
        first_frame, last_frame = (game_frames[second] for second in game_window)
        if last_frame <= first_frame:
            raise ValueError("game-clock capture frames are out of order")
        result["window"] = list(game_window)
        result["window_clock"] = "game"
        result["window_frames"] = [first_frame, last_frame]
    if base is None or not summaries:
        return result

    def inside(entry):
        if entry["at"] is None:
            return False
        offset = entry["at"] - base
        return start_s <= offset <= end_s

    if game_window:
        traced = [g["gap_ms"] for g in traced_gaps if first_frame < g["frame"] <= last_frame]
        spans = [
            i for i in intervals
            if i["frame"] is not None and i["samples"] is not None
            and first_frame <= i["frame"] - i["samples"]
            and i["frame"] <= last_frame
        ]
        frames = {i["frame"] for i in spans}
        kept = [s for s in summaries if s["frame"] in frames and s["at"] is not None]
    else:
        traced = [g["gap_ms"] for g in traced_gaps if inside(g)]
        kept = [s for s in summaries if inside(s)]
        spans = [i for i in intervals if inside(i)]
    if traced:
        result["longest_traced_present_gap_ms"] = round(max(traced), 1)
    result["windows"] = len(kept)
    if pass_reports and (profile := gpu_program_summary(spans, pass_reports)):
        result["gpu_programs"] = profile
    if kept:
        last = kept[-1]
        left, right = (kept[0]["at"], last["at"]) if game_window else (base + start_s, base + end_s)
        if staging := texture_staging_summary(staging_reports, left, right):
            result["texture_staging"] = staging
        if len(kept) > 1:
            frames = last["frame"] - kept[0]["frame"]
            elapsed = last["at"] - kept[0]["at"]
            if elapsed > 0 and frames >= 0:
                result["frames"] = int(round(frames))
                result["mean_fps"] = round(frames / elapsed, 2)
        result["reached_s"] = round(last["at"] - base, 1)
        result["drawable"] = last["drawable"]
        for key, metric in (("gpu_busy_ms", "gpu_busy_median_ms"), ("encode_ms", "encode_median_ms")):
            samples = [s[key] for s in kept if s[key] is not None]
            if samples:
                result[metric] = round(median(samples), 1)
        device = [s["device_mib"] for s in summaries if s["device_mib"] is not None]
        if device:
            result["peak_device_mib"] = int(max(device))
        window_device = [s["device_mib"] for s in kept if s["device_mib"] is not None]
        if window_device:
            result["window_peak_device_mib"] = int(max(window_device))
        if intervals:
            exact = exact_present_samples(spans, present_samples)
            if exact:
                def percentile(rank):
                    return exact[(len(exact) * rank + 99) // 100 - 1] / 1000.0

                p50, p95, p99 = (percentile(rank) for rank in (50, 95, 99))
                worst = exact[-1] / 1000.0
                hitches = [sample for sample in exact if sample >= 100_000]
                result.update(
                    frame_median_ms=round(p50, 1), median_fps=round(1000.0 / p50, 2),
                    frame_p95_ms=round(p95, 1), low5_fps=round(1000.0 / p95, 2),
                    frame_p99_ms=round(p99, 1), low1_fps=round(1000.0 / p99, 2),
                    frame_max_ms=round(worst, 1), longest_gap_ms=round(worst, 1),
                    present_samples=len(exact),
                    present_duration_ms=sum(exact) / 1000.0,
                    frames_within_66_7_ms=sum(sample <= 66_667 for sample in exact),
                    frames_within_50_ms=sum(sample <= 50_000 for sample in exact),
                    frames_at_least_100_ms=len(hitches),
                    present_time_at_least_100_ms_pct=round(100.0 * sum(hitches) / sum(exact), 2),
                )
            else:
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
    window = parser.add_mutually_exclusive_group()
    window.add_argument("--window", help="measurement window in seconds after the input anchor, A:B")
    window.add_argument("--game-window", type=game_window_of, help="measurement window between two game captures, A:B")
    parser.add_argument("--json", action="store_true", help="print the whole result as JSON")
    args = parser.parse_args(argv)
    try:
        result = parse(args.log, args.window, game_window=args.game_window)
    except ValueError as error:
        parser.error(str(error))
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
