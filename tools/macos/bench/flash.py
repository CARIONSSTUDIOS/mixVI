#!/usr/bin/env python3
"""How much a folder of recordings flashes: flashes a minute, and flicker.

Usage: flash.py FOLDER [FOLDER ...] [--json DIR] [--width W] [--fps N]
                [--percent P] [--revert N] [--window N] [--floor L]
                [--cut-mad M] [--cut-hold H] [--cut-window N] [--cut-level F]
                [--worst N]
       flash.py --self-test

The complaint this answers is "the lighting flashes dark and bright". A run is
a folder of `.mov` chunks (`~/MIXVI-runs/c7-a/chunks/`); every chunk is decoded
to one small grey frame per tick, and two numbers come out of the luma series:

- **flashes a minute**: the number of times the whole frame's mean luma turned
  around — left one level, reached another worth more than `--percent` percent
  of it, and went back — with the level it reached held no longer than
  `--revert` frames. One frame of white, ten frames of black, and a picture
  swinging every third frame all count; a slow fade, a room's light being turned
  on (and, a minute later, off), and a camera cut do not.
- **flicker**: how far the luma sits from its own half-second level at all,
  summed over the run and divided by its seconds. Luma units per second. A
  flash's excursion has amplitude, and this is the amplitude of everything that
  moves the picture, a pan included — it is a second, more sensitive number to
  compare two runs by, not a count.

A camera cut is a different *place*: one big frame difference with no other big
one beside it, more difference than the two frames' mean luma moved, and every
frame after it still differing from the frame before for `--cut-window` frames.
Cuts, and chunk borders (a recorder restart is not the title), end a segment;
the levels, the turning points and the flicker sum never run across one.

The decode is `ffmpeg -vf fps=N,scale=W:-2,format=gray` at 160x90 in one pass
per chunk, so a 60 s 2544x1436 chunk costs about two seconds of CPU and the
numbers are the same on every machine. Recordings are not exactly 30 fps
(`r_frame_rate` says 120/1 on a 1/600 timebase, 1800 frames in 60 s), so the
grid is fixed at `--fps 30`, the rate the recordings actually hold; nothing
shorter than one recording frame is recoverable from them anyway.

`--json DIR` writes DIR/<folder>.json (the summary, the flashes, the luma
series) for a later comparison.
"""
import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile

# One decoded frame's luma at the working size: `--width` wide, height rounded
# to an even number at the source's aspect.
DEFAULT_WIDTH = 160
DEFAULT_FPS = 30
# The excursion a flash is: percent of the baseline, and the frames it must come
# back in. 25 % is above the settled frame-to-frame wander of a lit corridor
# (measured: 3-9 % on the recordings below) and well below a light flipping
# between on and off (150-300 %).
DEFAULT_PERCENT = 25.0
# One second: the complaint is that the lighting snaps between bright and dark
# "within a second", so an excursion that holds its level longer than that is a
# room's light changing and not a flash.
DEFAULT_REVERT = 30
# The frames either side whose median is "the level this frame sits at": half a
# second at the analysis rate, long enough to sit through a flash and short
# enough to follow a room change.
DEFAULT_WINDOW = 15
# Near-black rooms have a tiny baseline, so the percent is taken over at least
# this luma: an 8-count excursion in a black room is a flash, 1.5 counts is not.
DEFAULT_FLOOR = 10.0
# A cut: the frame-to-frame mean absolute difference (0-255) that a cut exceeds,
# and the change the following frames must still show for it to be a cut rather
# than a one-frame flash. A flash is one big difference and then nothing; a cut
# is a big one and then a different picture, which keeps differing for a while.
DEFAULT_CUT_MAD = 45.0
DEFAULT_CUT_HOLD = 12.0
# A cut's picture is still a different picture a second later; a flash of any
# length up to `--revert` is back before that, so the window is wider than a
# flash may hold and a level change is never called a cut.
DEFAULT_CUT_WINDOW = 30
# How much larger than the two frames' mean step the difference has to be for
# the change to be content rather than a level: 1.5 means the picture has to
# differ half again as much as its own brightness moved.
DEFAULT_CUT_LEVEL = 1.5


def run(cmd, **kwargs):
    """Run a command, its stdout as bytes."""
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, **kwargs).stdout


def probe(path):
    """A chunk's frame size and its length in frames at the analysis rate."""
    out = run([
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "stream=width,height", "-of", "csv=p=0", path,
    ]).decode().strip()
    width, height = (int(v) for v in out.split(",")[:2])
    return width, height


def frames(path, width, fps):
    """The chunk's frames as grey bytes, one per tick: a list of 160x90 planes."""
    w, h = probe(path)
    out_h = max(2, int(round(h * width / w / 2)) * 2)
    size = width * out_h
    raw = run([
        "ffmpeg", "-nostdin", "-hide_banner", "-v", "error", "-i", path,
        "-an", "-sn", "-vf", f"fps={fps},scale={width}:{out_h}:flags=area,format=gray",
        "-f", "rawvideo", "-pix_fmt", "gray", "-",
    ])
    if len(raw) % size:
        raise SystemExit(f"{path}: {len(raw)} bytes is not a whole number of {size}-byte frames")
    return [raw[i:i + size] for i in range(0, len(raw), size)], (width, out_h)


def means(planes):
    """Each frame's mean luma, 0-255."""
    return [sum(p) / len(p) for p in planes]


def between(a, b):
    """The mean absolute difference of two frames, 0-255."""
    return sum(abs(x - y) for x, y in zip(a, b)) / len(a)


def differences(planes):
    """Each frame's mean absolute difference from the frame before, 0-255."""
    return [0.0] + [between(planes[i - 1], planes[i]) for i in range(1, len(planes))]


def cuts_of(planes, mad, at, args):
    """The frames of chunk `at` that start a new picture: big change, and kept.

    A cut is a different *place*, and this is the three things that tell it from
    a picture whose light went out and came back:

    - **Isolated.** A flash changes the picture and the next frame changes it
      back, so two big differences sit next to each other. A cut is one big
      difference. A change with another big change beside it is an excursion.
    - **Content, not level.** The difference between the two frames is more than
      the difference of their mean luma: everything moved, not everything got
      brighter. A room going dark is a mean luma step of about the size of the
      difference; another room at the same brightness is difference without a
      step. This is what keeps the defect itself — the whole picture swinging —
      out of the cut count, where it was hiding the flashes it should count.
    - **Kept.** *Every* frame after the change still differs from the frame
      *before* it, for `--cut-window` frames. A flash returns to the picture it
      left, so one of those differences is zero. The minimum and not the mean: a
      picture that alternates between two rooms at flash speed is not a cut to
      either of them.
    """
    found = []
    for i in range(1, len(mad)):
        if mad[i] < args.cut_mad:
            continue
        if (i + 1 < len(mad) and mad[i + 1] >= args.cut_mad) or mad[i - 1] >= args.cut_mad:
            continue
        step = abs(sum(planes[i]) - sum(planes[i - 1])) / len(planes[i])
        if mad[i] <= args.cut_level * step:
            continue
        after = [between(planes[i - 1], planes[k])
                 for k in range(i + 1, min(len(planes), i + 1 + args.cut_window))]
        # An empty `after` (the chunk's last frame) is a cut.
        if not after or min(after) >= args.cut_hold:
            found.append(at + i)
    return found


def segments(limits, count):
    """Where the segments between cuts sit: [(start, end)] over a chunk's frames."""
    out = []
    start = 0
    for cut in limits:
        out.append((start, cut))
        start = cut
    out.append((start, count))
    return [(s, e) for s, e in out if e > s]


def medians(luma, window):
    """Each frame's level: the median of the `window` frames either side of it.

    A median and not a mean, so that a flash inside the window moves the level
    it is measured against very little however bright it is.
    """
    return [statistics.median(luma[max(0, i - window):i + 1 + window]) for i in range(len(luma))]


def thresholds(level, args):
    """The luma a reversal has to be worth, per frame, as a percent of its level."""
    return [args.percent / 100.0 * max(v, args.floor) for v in level]


def vertices_of(luma, thr, start, end):
    """The confirmed turning points of a segment: [(index, value)].

    The zigzag rule flicker counting uses. Walk the luma holding the highest
    value seen since it last turned down (or the lowest since it last turned
    up); when the luma comes back off it by that frame's threshold, the extreme
    is a confirmed turning point and the walk turns around.

    What it counts, and what it does not, is the whole point:

    - a slow rise or fall never turns around, so it is no turning point;
    - one step to a new level turns the walk around once, at the step, and the
      step back (if it ever comes) once more — but the two are the same level,
      so neither is an excursion (see [`flash_events`]);
    - a flash turns it around at the flash, and the return is the other half of
      a two-point swing.
    """
    out = []
    direction = 0
    extreme, at = luma[start], start
    for i in range(start + 1, end):
        v = luma[i]
        if direction >= 0:
            if v > extreme:
                extreme, at = v, i
            elif extreme - v >= thr[at]:
                out.append((at, extreme))
                direction, extreme, at = -1, v, i
        if direction <= 0:
            if v < extreme:
                extreme, at = v, i
            elif v - extreme >= thr[at]:
                out.append((at, extreme))
                direction, extreme, at = 1, v, i
    return out


def edge_level(luma, start, end, window):
    """The level a segment's first or last frames sit at, to measure its ends by."""
    return statistics.median(luma[:end][-window:] if end > 0 else [0.0])


def flash_events(luma, level, thr, start, end, args):
    """The segment's flashes: turning points that are excursions, and revert.

    A confirmed turning point is a flash when both of its legs are worth more
    than the threshold — it rose off something and fell back off itself — and
    the level it held is no more than `--revert` frames long. The legs rule is
    what keeps a room's light being turned on out of the count: a step to a new
    brightness and (much later) back has one leg of zero, because the two ends
    are the same level.
    """
    points = vertices_of(luma, thr, start, end)
    if not points:
        return []
    events = []
    for n, (at, value) in enumerate(points):
        before = value - (points[n - 1][1] if n > 0 else edge_level(luma, start, at, args.window))
        after = value - (points[n + 1][1] if n + 1 < len(points) else edge_level(luma, at + 1, end, args.window))
        amplitude = min(abs(before), abs(after))
        if amplitude < thr[at]:
            continue
        # The level's own length: how many frames sit near the turning point's
        # value before it moves on to the next one.
        near = amplitude / 4.0
        first = points[n - 1][0] + 1 if n > 0 else start
        last = points[n + 1][0] if n + 1 < len(points) else end
        held = sum(1 for i in range(first, last) if abs(luma[i] - value) <= near)
        if held > args.revert:
            continue
        events.append({
            "frame": at,
            "from": first,
            "to": last - 1,
            "held": held,
            "up": before > 0,
            "amplitude": amplitude,
            "percent": amplitude / max(abs(value - before), args.floor) * 100.0,
        })
    return events


def analyze_segment(luma, start, end, args):
    """Flashes and the flicker sum of one segment, with frame indices absolute."""
    if end - start < 3:
        return [], 0.0
    part = luma[start:end]
    level = medians(part, args.window)
    thr = thresholds(level, args)
    events = flash_events(part, level, thr, 0, len(part), args)
    flicker = sum(abs(part[i] - level[i]) for i in range(len(part)))
    return events, flicker


def analyze_folder(folder, args):
    """One folder's chunks: luma series, cuts, flashes, flicker, timestamps."""
    names = sorted(n for n in os.listdir(folder) if n.lower().endswith((".mov", ".mp4")))
    if not names:
        raise SystemExit(f"{folder}: no .mov chunks in it")
    luma, mad, cut_frames, borders, total = [], [], [], [], 0.0
    geometry = None
    for n in names:
        planes, geometry = frames(os.path.join(folder, n), args.width, args.fps)
        at = len(luma)
        borders.append(at)
        luma.extend(means(planes))
        mad.extend(differences(planes))
        cut_frames.extend(cuts_of(planes, mad[at:], at, args))
        total += len(planes) / args.fps
    cuts = sorted(set(cut_frames))
    # A chunk border is a cut too: the recorder restarted, the picture may be
    # anywhere. It only ends a segment; it is not counted as a cut.
    breaks = sorted(set(borders[1:]) | set(cuts))
    # A run's load and opening are the same in every arm and would only dilute
    # what is being compared: `--skip` drops them.
    n0 = min(len(luma), int(round(args.skip * args.fps)))
    if n0:
        del luma[:n0]
        cuts = [c - n0 for c in cuts if c > n0]
        breaks = [b - n0 for b in breaks if b > n0]
        total -= n0 / float(args.fps)
    flashes, flicker = [], 0.0
    for start, end in segments(breaks, len(luma)):
        events, energy = analyze_segment(luma, start, end, args)
        flashes.extend(events)
        flicker += energy
    for f in flashes:
        f["seconds"] = f["frame"] / args.fps
    flashes.sort(key=lambda f: -f["amplitude"])
    return {
        "folder": folder,
        "chunks": names,
        "geometry": geometry,
        "frames": len(luma),
        "seconds": total,
        "cuts": len(cuts),
        "cut_frames": cuts,
        "chunk_breaks": len(borders) - 1,
        "flashes": len(flashes),
        "flashes_per_minute": len(flashes) / max(total / 60.0, 1e-9),
        "flicker_per_second": flicker / max(total, 1e-9),
        "worst": flashes[:args.worst],
        "luma": luma,
    }


def stamp(seconds):
    """A timestamp as m:ss.mmm."""
    return f"{int(seconds // 60)}:{seconds % 60:06.3f}"


def print_folder(result):
    print(f"### {result['folder']}")
    print()
    print(f"| | |")
    print(f"| --- | ---: |")
    print(f"| chunks | {len(result['chunks'])} ({result['frames']} frames at {DEFAULT_FPS} Hz) |")
    print(f"| recorded | {result['seconds'] / 60.0:.2f} min |")
    print(f"| cuts (excluded) | {result['cuts']} |")
    print(f"| flashes | **{result['flashes']}** |")
    print(f"| flashes/min | **{result['flashes_per_minute']:.1f}** |")
    print(f"| flicker (luma/s) | {result['flicker_per_second']:.1f} |")
    if result["worst"]:
        print()
        print("| at | frame | held | direction | amplitude | percent |")
        print("| ---: | ---: | ---: | --- | ---: | ---: |")
        for f in result["worst"]:
            print(
                f"| {stamp(f['seconds'])} | {f['frame']} | {f['held']} "
                f"| {'up' if f['up'] else 'down'} "
                f"| {f['amplitude']:.1f} | {f['percent']:.0f} % |"
            )
    print()


def self_test(bench):
    """Synthetic clips whose flash count is arithmetic, generated by ffmpeg."""
    work = tempfile.mkdtemp(prefix="mixvi-flash-test.")
    fail = 0

    def expect_range(name, low, high, got):
        nonlocal fail
        if low <= got <= high:
            print(f"ok   {name} = {got} (in {low}..{high})")
        else:
            print(f"FAIL {name}: expected {low}..{high}, got {got}")
            fail = 1

    def expect(name, want, got):
        nonlocal fail
        if want == got:
            print(f"ok   {name} = {got}")
        else:
            print(f"FAIL {name}: expected {want}, got {got}")
            fail = 1

    def clip(name, source, second=None):
        path = os.path.join(work, name)
        cmd = ["ffmpeg", "-nostdin", "-hide_banner", "-v", "error", "-y", "-f", "lavfi", "-i", source]
        if second:
            cmd += ["-f", "lavfi", "-i", second, "-filter_complex", "[0][1]concat=n=2:v=1"]
        cmd += ["-c:v", "rawvideo", "-pix_fmt", "gray", path]
        run(cmd)
        return path

    def analysis(path):
        return analyze_folder(path, argparse.Namespace(**{
            "width": DEFAULT_WIDTH, "fps": DEFAULT_FPS, "percent": DEFAULT_PERCENT,
            "revert": DEFAULT_REVERT, "window": DEFAULT_WINDOW, "floor": DEFAULT_FLOOR,
            "cut_mad": DEFAULT_CUT_MAD, "cut_hold": DEFAULT_CUT_HOLD,
            "cut_window": DEFAULT_CUT_WINDOW, "cut_level": DEFAULT_CUT_LEVEL, "skip": 0.0,
            "worst": 10,
        }))

    gray = "color=c=0x808080:s=160x90:r=30:d=6"
    os.makedirs(os.path.join(work, "steady"))
    clip("steady/001.mov", gray)
    os.makedirs(os.path.join(work, "flash"))
    # One white frame at 3 s: frame 90 of 180.
    clip("flash/001.mov",
         gray + ",drawbox=x=0:y=0:w=160:h=90:color=white:t=fill:enable='eq(n,90)'")
    os.makedirs(os.path.join(work, "dark"))
    clip("dark/001.mov",
         gray + ",drawbox=x=0:y=0:w=160:h=90:color=black:t=fill:enable='eq(n,90)'")
    os.makedirs(os.path.join(work, "cut"))
    # 3 s of a picture, then 3 s of another picture of the same brightness, in
    # one chunk: a cut, and nothing flashed. Not two greys — a brightness step
    # is exactly what a cut is *not*.
    clip("cut/001.mov",
         "color=c=black:s=160x90:r=30:d=3,drawbox=x=0:y=0:w=80:h=90:color=0x808080:t=fill",
         "color=c=black:s=160x90:r=30:d=3,drawbox=x=80:y=0:w=80:h=90:color=0x808080:t=fill")
    os.makedirs(os.path.join(work, "second-cut"))
    # A cut in the *second* chunk: its frames are numbered from the first
    # chunk's end, not from zero.
    left = "color=c=black:s=160x90:r=30:d=3,drawbox=x=0:y=0:w=80:h=90:color=0x808080:t=fill"
    right = "color=c=black:s=160x90:r=30:d=3,drawbox=x=80:y=0:w=80:h=90:color=0x808080:t=fill"
    clip("second-cut/001.mov", left)
    clip("second-cut/002.mov", left, right)
    os.makedirs(os.path.join(work, "brief-dark"))
    # The light going out for 0.3 s and coming back: a flash, and not a cut
    # even though the frame difference is large (the frames either side of the
    # dark patch are the same picture).
    clip("brief-dark/001.mov",
         gray + ",drawbox=x=0:y=0:w=160:h=90:color=black:t=fill:enable='between(n,90,99)'")
    os.makedirs(os.path.join(work, "ramp"))
    # A slow rise over the whole clip: a brightness change, and not a flash.
    clip("ramp/001.mov",
         "color=c=black:s=160x90:r=30:d=6,geq=lum='40+27*N/180':cb=128:cr=128")
    os.makedirs(os.path.join(work, "plateau"))
    # A room's light turned on for 2 s and turned off again: two steps, and the
    # two ends of the sweep are the same level, so it is no flash either.
    clip("plateau/001.mov", "color=c=0x646464:s=160x90:r=30:d=2",
         "color=c=0xc8c8c8:s=160x90:r=30:d=2")
    clip("plateau/002.mov", "color=c=0x646464:s=160x90:r=30:d=2")
    os.makedirs(os.path.join(work, "oscillate"))
    # The defect itself: the whole picture going dark and bright every 3
    # frames for 6 s. 60 reversals, one every 6 frames.
    clip("oscillate/001.mov",
         "color=c=0x646464:s=160x90:r=30:d=6,geq=lum='100+60*(mod(floor(N/3),2))':cb=128:cr=128")

    steady = analysis(f"{work}/steady")
    flash = analysis(f"{work}/flash")
    dark = analysis(f"{work}/dark")
    expect("steady flashes", 0, steady["flashes"])
    expect("steady cuts", 0, steady["cuts"])
    expect("steady flicker", 0.0, round(steady["flicker_per_second"], 3))
    expect("one white frame flashes", 1, flash["flashes"])
    expect("one white frame is up", True, flash["worst"][0]["up"] if flash["worst"] else None)
    expect("one white frame at 3 s", 3, round(flash["worst"][0]["seconds"]) if flash["worst"] else None)
    expect("one white frame holds 1 frame", 1, flash["worst"][0]["held"] if flash["worst"] else None)
    expect("one black frame flashes", 1, dark["flashes"])
    expect("one black frame is down", False, dark["worst"][0]["up"] if dark["worst"] else None)
    cut = analysis(f"{work}/cut")
    expect("cut flashes", 0, cut["flashes"])
    expect("cut cuts", 1, cut["cuts"])
    expect("cut frames", 180, cut["frames"])
    brief = analysis(f"{work}/brief-dark")
    expect("0.3 s of black is no cut", 0, brief["cuts"])
    expect_range("0.3 s of black flashes", 1, 4, brief["flashes"])
    second = analysis(f"{work}/second-cut")
    expect("second chunk's cut is at 180", [180], second["cut_frames"])
    expect("second chunk flashes", 0, second["flashes"])
    expect("ramp flashes", 0, analysis(f"{work}/ramp")["flashes"])
    expect("light on and off flashes", 0, analysis(f"{work}/plateau")["flashes"])
    oscillate = analysis(f"{work}/oscillate")
    # 59 reversals in 180 frames, of which the last is never confirmed (no
    # frame after it turns the walk around) and the first holds its level
    # against the clip's edge.
    expect_range("oscillating picture flashes", 55, 59, oscillate["flashes"])
    expect_range("oscillating picture per minute", 550, 590, round(oscillate["flashes_per_minute"]))

    shutil.rmtree(work, ignore_errors=True)
    if fail:
        print("flash tests FAILED")
    else:
        print("flash tests passed")
    return fail


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("folders", nargs="*", help="folders of .mov chunks, e.g. ~/MIXVI-runs/c7-a/chunks")
    parser.add_argument("--width", type=int, default=DEFAULT_WIDTH, help="decode width (default 160)")
    parser.add_argument("--fps", type=int, default=DEFAULT_FPS, help="analysis rate (default 30)")
    parser.add_argument("--percent", type=float, default=DEFAULT_PERCENT,
                        help="an excursion this many percent from the baseline (default 25)")
    parser.add_argument("--revert", type=int, default=DEFAULT_REVERT,
                        help="frames an excursion may hold its level (default 30)")
    parser.add_argument("--window", type=int, default=DEFAULT_WINDOW,
                        help="frames either side the local level is taken over (default 15)")
    parser.add_argument("--floor", type=float, default=DEFAULT_FLOOR,
                        help="baseline floor for the percent, in luma (default 10)")
    parser.add_argument("--cut-mad", type=float, default=DEFAULT_CUT_MAD,
                        help="frame difference that starts a cut (default 45)")
    parser.add_argument("--cut-hold", type=float, default=DEFAULT_CUT_HOLD,
                        help="change the frames after a cut must keep up (default 12)")
    parser.add_argument("--cut-window", type=int, default=DEFAULT_CUT_WINDOW,
                        help="frames the cut's change must be kept for (default 30)")
    parser.add_argument("--cut-level", type=float, default=DEFAULT_CUT_LEVEL,
                        help="difference over the mean step that makes it content, not level "
                             "(default 1.5)")
    parser.add_argument("--skip", type=float, default=0.0,
                        help="drop this many seconds from the start of each folder "
                             "(a run's load and opening are not the route)")
    parser.add_argument("--worst", type=int, default=10, help="worst flashes to list (default 10)")
    parser.add_argument("--json", metavar="DIR", help="write each folder's numbers to DIR/<name>.json")
    parser.add_argument("--self-test", action="store_true", help="check against synthetic clips")
    args = parser.parse_args()

    if args.self_test:
        return self_test(os.path.dirname(os.path.abspath(__file__)))
    if not args.folders:
        parser.error("a folder of .mov chunks, or --self-test")
    for tool in ("ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            raise SystemExit(f"{tool} is not on PATH")

    results = []
    for folder in args.folders:
        result = analyze_folder(folder, args)
        results.append(result)
        print_folder(result)
        if args.json:
            os.makedirs(args.json, exist_ok=True)
            # The folder and its parent: runs are `c7-a/chunks`, `c6-b/chunks`.
            name = "-".join(os.path.abspath(folder.rstrip("/")).split(os.sep)[-2:])
            with open(os.path.join(args.json, f"{name}.json"), "w") as f:
                json.dump(result, f)
    return 0


if __name__ == "__main__":
    sys.exit(main())
