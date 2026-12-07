#!/bin/sh
# Checks abdiff.py's pairing, its images and its report against known colours.
#
#   tools/macos/bench/tests/test-abdiff.sh
#
# The shots are made here, not recorded: 64x64 frames of one flat colour, so
# every score is arithmetic. Two folders of three shots each, the same game
# seconds at different frame numbers (as two runs of one route have them):
#
#   game 10 s  red   both                -> mad 0, the bottom of the report
#   game 20 s  red   vs  green           -> the luma of the difference, 151
#   game 30 s  black vs  white           -> mad 255, the biggest change, row 1
#
# The frame fallback is checked on `shot-` names with no game second in common,
# where the closest frame number is what pairs them.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
bench="$(cd "$here/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/mixvi-abdiff-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT

fail=0
expect() {
    if [ "$2" = "$3" ]; then
        printf 'ok   %s = %s\n' "$1" "$3"
    else
        printf 'FAIL %s: expected %s, got %s\n' "$1" "$2" "$3"
        fail=1
    fi
}

# A flat 64x64 PNG of one colour.
frame() {
    ffmpeg -nostdin -hide_banner -loglevel error -y \
        -f lavfi -i "color=c=$2:s=64x64" -frames:v 1 "$1"
}

mkdir -p "$work/a" "$work/b" "$work/wall-a" "$work/wall-b"
frame "$work/a/game-0010-frame-000300.png" red
frame "$work/b/game-0010-frame-000310.png" red
frame "$work/a/game-0020-frame-000600.png" red
frame "$work/b/game-0020-frame-000640.png" green
frame "$work/a/game-0030-frame-000900.png" black
frame "$work/b/game-0030-frame-000880.png" white

python3 "$bench/abdiff.py" "$work/a" "$work/b" --out "$work/out" >/dev/null 2>"$work/err" || {
    echo "FAIL abdiff.py exited non-zero"
    sed 's/^/  /' "$work/err"
    exit 1
}
report="$work/out/report.md"
row() { sed -n "s/^| $1 | //p" "$report" | head -1; }
# The pairs the report says it made, out of its `| shots | A, B, N paired |` row.
paired_of() { sed -n 's/^| shots | [0-9]* in A, [0-9]* in B, \([0-9]*\) paired |$/\1/p' "$1"; }

expect pairs 3 "$(paired_of "$report")"
expect paired_by "equal game seconds" "$(sed -n 's/^| paired by | \(.*\) |$/\1/p' "$report")"
# The biggest change first: red vs near-black, then red vs green, then red.
expect row1_moment "game 30 s" "$(row 1 | cut -d'|' -f1 | sed 's/^ *//;s/ *$//')"
expect row2_moment "game 20 s" "$(row 2 | cut -d'|' -f1 | sed 's/^ *//;s/ *$//')"
expect row3_moment "game 10 s" "$(row 3 | cut -d'|' -f1 | sed 's/^ *//;s/ *$//')"
expect row1_gap "-20" "$(row 1 | cut -d'|' -f2 | tr -d ' ')"
# The score of the pair: the mean luma of the difference, so black against
# white is all of it and the same colour twice is none.
expect row1_mad "255.00" "$(row 1 | cut -d'|' -f3 | tr -d ' ')"
expect row2_mad "151.00" "$(row 2 | cut -d'|' -f3 | tr -d ' ')"
expect row3_mad "0.00" "$(row 3 | cut -d'|' -f3 | tr -d ' ')"
for side in game-0010 game-0020 game-0030; do
    for kind in side diff; do
        [ -f "$work/out/$side-$kind.png" ] || {
            echo "FAIL no $side-$kind.png"
            fail=1
        }
    done
done
# The side-by-side is two 64 px frames, each scaled to --scale (default 960).
expect side_width 1920 "$(ffprobe -v error -select_streams v:0 -show_entries stream=width \
    -of csv=p=0 "$work/out/game-0010-side.png")"

# No game second in common: the nearest frame number pairs them, and a run of
# one frame per 5 wall seconds is what today's runs look like.
rm -rf "$work/out"
frame "$work/wall-a/shot-0010-frame-000300.png" red
frame "$work/wall-b/shot-0010-frame-000400.png" red
frame "$work/wall-b/shot-0015-frame-000303.png" red
frame "$work/wall-a/shot-0020-frame-000600.png" red
frame "$work/wall-b/shot-0025-frame-000590.png" green
python3 "$bench/abdiff.py" "$work/wall-a" "$work/wall-b" --out "$work/out" \
    >/dev/null 2>"$work/err" || {
    echo "FAIL abdiff.py exited non-zero on the wall-time fallback"
    sed 's/^/  /' "$work/err"
    exit 1
}
report="$work/out/report.md"
expect fallback_pairs 2 "$(paired_of "$report")"
expect fallback_by "the nearest frame number, one to one" \
    "$(sed -n 's/^| paired by | \(.*\) |$/\1/p' "$report")"
# 600 pairs with 590 (the bigger change, so row 1) and 300 with 303.
expect fallback_row1_gap "-10" "$(row 1 | cut -d'|' -f2 | tr -d ' ')"
expect fallback_row2_gap "+3" "$(row 2 | cut -d'|' -f2 | tr -d ' ')"
expect fallback_row2_mad "0.00" "$(row 2 | cut -d'|' -f3 | tr -d ' ')"

# Pairing by equal wall seconds: one pair, at 10 s, whose frames are 100 apart,
# and the 15 s shot left alone. This is what the drift looks like.
rm -rf "$work/out"
python3 "$bench/abdiff.py" "$work/wall-a" "$work/wall-b" --out "$work/out" --pair wall \
    >/dev/null 2>"$work/err" || {
    echo "FAIL --pair wall exited non-zero"
    sed 's/^/  /' "$work/err"
    exit 1
}
report="$work/out/report.md"
expect wall_pairs 1 "$(paired_of "$report")"
expect wall_by "equal wall seconds" "$(sed -n 's/^| paired by | \(.*\) |$/\1/p' "$report")"
expect wall_gap "+100" "$(row 1 | cut -d'|' -f2 | tr -d ' ')"

if [ "$fail" = 0 ]; then
    echo "abdiff tests passed"
else
    echo "abdiff tests FAILED"
fi
exit "$fail"
