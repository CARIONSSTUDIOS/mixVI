#!/usr/bin/env python3
"""Two runs' screenshots at the same game moments: side by side, difference, score.

Usage: abdiff.py <A_DIR> <B_DIR> [--out DIR] [--pair auto|game|wall|frame]
                 [--top N] [--scale W] [--gain G] [--max-frame-gap N]

The shots of `tools/macos/bench/run.sh --shots-at` are named
`game-<game s>-frame-<n>.png` and those of `--shots` / `VICTORY_SHOT_TIMES`
`shot-<wall s>-frame-<n>.png`; both carry the title's frame number.

Pairing, the thing this exists for: shots of two runs are only comparable at the
same point of the route, and a wall second is not one -- the input script waits
out a load while the wall clock does not, and a frame's game step is the real
frame time, so frames drift apart between two runs too. `auto` prefers the game
clock, the clock an input script's `clock game` counts in:

- both folders hold `game-` shots: pair equal game seconds (it is the route);
- otherwise: pair by the nearest frame number, one to one, largest change first.
  That is the fallback for today's wall-time shots, and the frame gap column
  says how far apart the two moments were (`--pair wall` pairs equal wall
  seconds instead, which is what the drift looks like).

Per pair it writes `<key>-side.png` (A left, B right) and `<key>-diff.png` (the
difference, multiplied by `--gain` so that it can be seen), and `report.md`
lists every pair by how much changed, largest first, with the mean absolute
difference, PSNR and SSIM from ffmpeg. A reviewer starts at the top.

Nothing here is sampled or approximated: ffmpeg decodes the PNGs, and the score
is the mean of the difference image's luma (`signalstats`' YAVG), the mean
absolute difference of the pair in 0-255.
"""
import argparse
import datetime
import os
import re
import subprocess
import sys
import tempfile

SHOT = re.compile(r"^(shot|game)-(\d+)-frame-(\d+)\.png$")

# What `--pair auto` chooses, and what a pair's key is: the game second (the
# route's own clock), the wall second (`--pair wall`), or the A frame.
KINDS = ("game", "shot")


class Shot:
    """One PNG: which clock named it, its reading, and the title's frame."""

    def __init__(self, path, kind, at, frame):
        self.path = path
        self.kind = kind
        self.at = at
        self.frame = frame

    def __repr__(self):
        return "%s(%s %s, frame %s)" % (self.path, self.kind, self.at, self.frame)


def shots_of(folder):
    """[Shot] in the folder, in the order the moments happened."""
    if not os.path.isdir(folder):
        raise SystemExit("%s: not a folder of screenshots" % folder)
    out = []
    for entry in sorted(os.listdir(folder)):
        match = SHOT.match(entry)
        if match:
            out.append(Shot(os.path.join(folder, entry), match.group(1),
                            int(match.group(2)), int(match.group(3))))
    if not out:
        raise SystemExit("%s: no screenshot named game-<s>-frame-<n>.png or "
                         "shot-<s>-frame-<n>.png in it" % folder)
    out.sort(key=lambda shot: (shot.at, shot.frame))
    return out


def kind_of(shots):
    """The clock to pair on: the game clock if the folder has those shots."""
    return "game" if any(shot.kind == "game" for shot in shots) else "shot"


def by_key(shots, kind):
    """{reading: Shot}, the first shot at each reading of `kind`."""
    out = {}
    for shot in shots:
        if shot.kind == kind:
            out.setdefault(shot.at, shot)
    return out


def by_nearest_frame(a_shots, b_shots, max_gap):
    """[(A Shot, B Shot)] pairing each A with the B nearest in frame number.

    One to one, nearest first, so a B shot is never given to two A shots; a pair
    further apart than `max_gap` frames (0: no limit) is left out.
    """
    edges = []
    for i, a_shot in enumerate(a_shots):
        for j, b_shot in enumerate(b_shots):
            gap = abs(a_shot.frame - b_shot.frame)
            if max_gap and gap > max_gap:
                continue
            edges.append((gap, i, j))
    edges.sort()
    used_a, used_b, pairs = set(), set(), []
    for gap, i, j in edges:
        if i in used_a or j in used_b:
            continue
        used_a.add(i)
        used_b.add(j)
        pairs.append((a_shots[i], b_shots[j]))
    pairs.sort(key=lambda pair: pair[0].at)
    return pairs


def pair_up(a_shots, b_shots, how, max_gap):
    """([(A Shot, B Shot)], the pairing mode and what paired them)."""
    if how == "auto":
        how = "game" if kind_of(a_shots) == "game" and kind_of(b_shots) == "game" else "frame"
    if how == "frame":
        return (by_nearest_frame(a_shots, b_shots, max_gap), "frame",
                "the nearest frame number, one to one")
    # The kind of shot a `--pair` name asks for: a wall second is `shot-`'s.
    kind = "game" if how == "game" else "shot"
    a_at, b_at = by_key(a_shots, kind), by_key(b_shots, kind)
    common = sorted(set(a_at) & set(b_at))
    pairs = [(a_at[at], b_at[at]) for at in common]
    clock = "game seconds" if kind == "game" else "wall seconds"
    return pairs, kind, "equal %s" % clock


def size_of(path):
    """(width, height) of a PNG, from ffprobe."""
    done = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0",
         "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x", path],
        capture_output=True, text=True)
    if done.returncode != 0:
        raise SystemExit("ffprobe %s: %s" % (path, done.stderr.strip()))
    width, _, height = done.stdout.strip().partition("x")
    return int(width), int(height)


def run_ffmpeg(args, what):
    """ffmpeg's output, stdout and stderr together: the filter that prints the
    readings writes them to one of the two, this runs no file to the other."""
    done = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-y"] + args,
                          capture_output=True, text=True)
    if done.returncode != 0:
        tail = "\n".join(done.stderr.strip().splitlines()[-6:])
        raise SystemExit("%s failed:\n%s" % (what, tail))
    return done.stdout + done.stderr


def images(a_shot, b_shot, side, diff, scale, gain, fit):
    """Writes the side-by-side and the (amplified) difference of one pair."""
    graph = (
        "[0:v]scale=%d:-1,format=rgb24,split=2[a1][a2];"
        "[1:v]scale=%d:-1%s,format=rgb24,split=2[b1][b2];"
        "[a1][b1]hstack=inputs=2[side];"
        "[a2][b2]blend=all_mode=difference,format=rgb24,"
        "lutrgb=r='clip(val*%d,0,255)':g='clip(val*%d,0,255)':b='clip(val*%d,0,255)'[diff]" %
        (scale, scale, fit, gain, gain, gain))
    run_ffmpeg(["-i", a_shot.path, "-i", b_shot.path, "-filter_complex", graph,
                "-map", "[side]", side, "-map", "[diff]", diff], "the pair images")


def scores(a_shot, b_shot, fit):
    """(mad, psnr dB, ssim): the mean absolute difference of the luma, and
    ffmpeg's whole-frame PSNR and SSIM over RGB."""
    # `gbrp` and full range are not decoration: on this ffmpeg (9.0.2)
    # `signalstats` reads a packed `rgb24` frame as if it were planar, and
    # answers 0 for a pair that is nothing like identical; read as limited-range
    # planar RGB it answers 16 for one that is identical. Plain 8-bit RGB needs
    # neither, and then the reading is the luma of the difference: 0 for the
    # same picture, 255 for black against white.
    stats = tempfile.NamedTemporaryFile(suffix=".txt", delete=False).name
    graph = (
        "[0:v]format=rgb24,split=3[a1][a2][a3];"
        "[1:v]format=rgb24%s,split=3[b1][b2][b3];"
        "[a1][b1]psnr[p];[a2][b2]ssim[s];"
        "[a3][b3]blend=all_mode=difference,format=gbrp,setrange=range=full,signalstats,"
        "metadata=print:file=%s[d]" % (fit, stats))
    try:
        text = run_ffmpeg(["-loglevel", "info", "-i", a_shot.path, "-i", b_shot.path,
                           "-filter_complex", graph, "-map", "[p]", "-f", "null", "/dev/null",
                           "-map", "[s]", "-f", "null", "/dev/null",
                           "-map", "[d]", "-f", "null", "/dev/null"], "the scores")
        with open(stats) as handle:
            text += handle.read()
    finally:
        try:
            os.unlink(stats)
        except OSError:
            pass
    try:
        mad = float(re.search(r"lavfi\.signalstats\.YAVG=([\d.]+)", text).group(1))
        psnr = float(re.search(r"average:([\d.]+|inf)", text).group(1).replace("inf", "99"))
        ssim = float(re.search(r"All:([\d.]+)", text).group(1))
    except AttributeError:
        raise SystemExit("ffmpeg did not print the scores of\n%s\n%s" %
                         (a_shot.path, "\n".join(text.splitlines()[-6:])))
    return mad, psnr, ssim


def key_of(a_shot, mode):
    """The pair's name on disk: its game (or wall) second, or the A frame."""
    if mode == "game" or mode == "shot":
        return "%s-%04d" % (mode, a_shot.at)
    return "frame-%06d" % a_shot.frame


def run_name(folder):
    """The run a shot folder belongs to: `wave12-a` for `wave12-a/shots`, since
    two runs' folders are both called `shots`."""
    parts = folder.rstrip("/").split(os.sep)
    return os.sep.join(parts[-2:]) if len(parts) > 1 else parts[-1]


def report(path, args, rows, pair_note, a_dir, b_dir, a_count, b_count, pairs, scale):
    """Writes the markdown table, the biggest change first."""
    lines = ["# A/B screenshots: %s vs %s" % (run_name(a_dir), run_name(b_dir)),
             "",
             "Written by `tools/macos/bench/abdiff.py` at " +
             datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ") + ".",
             "",
             "| | |",
             "| --- | --- |",
             "| A | `%s` |" % a_dir,
             "| B | `%s` |" % b_dir,
             "| paired by | %s |" % pair_note,
             "| shots | %d in A, %d in B, %d paired |" % (a_count, b_count, pairs),
             "| images | `<pair>-side.png` (A left, B right), `<pair>-diff.png` "
             "(difference x%d, %d px wide per side) |" % (args.gain, scale),
             "",
             "`mad` is the mean absolute difference of the pair's luma (0-255, ffmpeg "
             "`signalstats` on the difference image), `psnr` and `ssim` are ffmpeg's "
             "whole-frame figures. `frame gap` is how far apart the two runs' frame "
             "counters were at the pair: with the game clock it does not need to be 0, "
             "since it is the route's seconds that are pinned, not the frames.",
             "",
             "| # | moment | frame gap | mad | psnr dB | ssim | A | B | images |",
             "| --- | --- | --- | --- | --- | --- | --- | --- | --- |"]
    for rank, row in enumerate(rows, 1):
        lines.append("| %d | %s %s s | %+d | %.2f | %.2f | %.4f | frame %d | frame %d | "
                     "`%s-side.png`, `%s-diff.png` |" %
                     (rank, "game" if row["kind"] == "game" else "wall", row["at"],
                      row["b"].frame - row["a"].frame, row["mad"], row["psnr"],
                      row["ssim"], row["a"].frame, row["b"].frame,
                      row["key"], row["key"]))
    lines.append("")
    lines.append("The biggest change is row 1. A pair whose two moments are far apart "
                 "(a large frame gap) is a picture of two different places, not of one "
                 "change: `--pair game` removes that, `--shots-at` in "
                 "`tools/macos/bench/run.sh` is what produces it.")
    with open(path, "w") as handle:
        handle.write("\n".join(lines) + "\n")


def main(argv):
    parser = argparse.ArgumentParser(
        description="Two runs' screenshots: side by side, difference, and a report "
                    "sorted by how much changed.")
    parser.add_argument("a_dir", help="the A folder of screenshots")
    parser.add_argument("b_dir", help="the B folder of screenshots")
    parser.add_argument("--out", default="",
                        help="where the images and report.md go (default "
                             "abdiff-<A>-vs-<B> in this folder)")
    parser.add_argument("--pair", choices=("auto", "game", "wall", "frame"), default="auto",
                        help="how to pair: the game clock (the route), equal wall "
                             "seconds, or the nearest frame number (default auto: the "
                             "game clock when both folders have it, else the frame)")
    parser.add_argument("--top", type=int, default=40,
                        help="rows in report.md, largest change first (default 40, 0 for all)")
    parser.add_argument("--scale", type=int, default=960,
                        help="width of each side in the pair images (default 960)")
    parser.add_argument("--gain", type=int, default=4,
                        help="how much the difference image is multiplied (default 4)")
    parser.add_argument("--max-frame-gap", type=int, default=0,
                        help="with --pair frame, leave out pairs more frames apart than "
                             "this (default 0: no limit)")
    args = parser.parse_args(argv)

    a_dir = os.path.abspath(os.path.expanduser(args.a_dir))
    b_dir = os.path.abspath(os.path.expanduser(args.b_dir))
    a_shots, b_shots = shots_of(a_dir), shots_of(b_dir)
    pairs, mode, pair_note = pair_up(a_shots, b_shots, args.pair, args.max_frame_gap)
    if not pairs:
        raise SystemExit("no pair: %d A shots, %d B shots, paired by %s" %
                         (len(a_shots), len(b_shots), pair_note))

    out = args.out or "abdiff-%s-vs-%s" % (
        os.path.basename(a_dir.rstrip("/")), os.path.basename(b_dir.rstrip("/")))
    os.makedirs(out, exist_ok=True)

    # One size for the difference: B is fitted to A when the two do not match.
    a_width, a_height = size_of(pairs[0][0].path)
    b_width, b_height = size_of(pairs[0][1].path)
    fit = "" if (a_width, a_height) == (b_width, b_height) else \
        ",scale=%d:%d" % (a_width, a_height)
    if fit:
        print("abdiff: %dx%d and %dx%d: B is scaled to A for the difference" %
              (a_width, a_height, b_width, b_height), file=sys.stderr)

    rows = []
    for index, (a_shot, b_shot) in enumerate(pairs, 1):
        key = key_of(a_shot, mode)
        side = os.path.join(out, key + "-side.png")
        diff = os.path.join(out, key + "-diff.png")
        mad, psnr, ssim = scores(a_shot, b_shot, fit)
        images(a_shot, b_shot, side, diff, args.scale, args.gain, fit)
        rows.append({"key": key, "kind": a_shot.kind, "at": a_shot.at,
                     "a": a_shot, "b": b_shot, "mad": mad, "psnr": psnr, "ssim": ssim})
        if sys.stderr.isatty():
            print("abdiff: %d/%d %s mad %.2f" % (index, len(pairs), key, mad), file=sys.stderr)

    rows.sort(key=lambda row: -row["mad"])
    shown = rows[:args.top] if args.top else rows
    report(os.path.join(out, "report.md"), args, shown, pair_note,
           a_dir, b_dir, len(a_shots), len(b_shots), len(pairs), args.scale)
    print("abdiff: %d pairs by %s, report %s" %
          (len(pairs), pair_note, os.path.join(out, "report.md")), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
