#!/bin/sh
# Checks the log parser and the results row against a log with known numbers.
#
#   tools/macos/bench/tests/test-report.sh
#
# The fake log (`fake-log.txt`) is synthetic: a run anchored at
# `gameinput: GameInputCreate`, eight `metal frame summary` lines 100 frames apart
# and their `metal present intervals` (p50 50 ms, p95 60 ms, max 100 ms), and a
# screenshot line. The window 10:25 keeps four of the summaries, so the expected
# numbers are arithmetic, not a recording:
#   frames 300 (three windows of 100), median_fps 1000/50, low5 1000/60,
#   low1 1000/100, peak device_mib 9000 (the whole run, not only the window).
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
bench="$(cd "$here/.." && pwd)"
log="$here/fake-log.txt"
work="$(mktemp -d "${TMPDIR:-/tmp}/mixvi-bench-test.XXXXXX")"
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

# The parser's own fields.
parsed="$(python3 "$bench/logparse.py" "$log" --window 10:25)"
field() { printf '%s\n' "$parsed" | sed -n "s/^$1=//p"; }
expect anchor gameinput "$(field anchor)"
expect frames 300 "$(field frames)"
expect mean_fps 20.0 "$(field mean_fps)"
expect median_fps 20.0 "$(field median_fps)"
expect low5_fps 16.67 "$(field low5_fps)"
expect low1_fps 10.0 "$(field low1_fps)"
expect frame_median_ms 50.0 "$(field frame_median_ms)"
expect frame_p95_ms 60.0 "$(field frame_p95_ms)"
expect frame_max_ms 100.0 "$(field frame_max_ms)"
expect longest_gap_ms 100.0 "$(field longest_gap_ms)"
expect peak_device_mib 9000 "$(field peak_device_mib)"
expect window_peak_device_mib 8400 "$(field window_peak_device_mib)"
expect gpu_errors 0 "$(field gpu_errors)"
expect drawable 1920x1080 "$(field drawable)"
expect windows 4 "$(field windows)"
expect shaders_translated 1 "$(field shaders_translated)"
expect shot /tmp/fake-run/shots/shot-0010-frame-000200.png "$(field shot)"

# The first two reports overlap or precede the start marker. The end marker
# excludes the report after it, even when the log has timestamps for all of them.
{
    sed 's/intervals frame=200 samples=100 over_100_ms=0 p50_ms=50.0 p95_ms=60.0 max_ms=100.0/intervals frame=200 samples=100 over_100_ms=1 p50_ms=60.0 p95_ms=70.0 max_ms=450.0/' "$log"
    printf '%s\n' \
        '2026-12-05T12:00:07.000000Z INFO mix_gpu::metal: metal slow present interval frame=150 gap_ms=900.0' \
        '2026-12-05T12:00:08.000000Z INFO mix_gpu::metal: metal slow present interval frame=160 gap_ms=450.0' \
        '2026-12-05T12:00:17.000000Z INFO mix_gpu::metal: metal slow present interval frame=340 gap_ms=350.0' \
        '2026-12-05T12:00:18.000000Z INFO mix_gpu::metal: metal slow present interval frame=351 gap_ms=800.0' \
        'mix_metal: shot saved /tmp/fake staging/game-0100-frame-000150.png (1920x1080, 2000 bytes)' \
        'mix_metal: shot saved /tmp/fake staging/game-0115-frame-000350.png (1920x1080, 2000 bytes)'
} > "$work/game-window.txt"
parsed="$(python3 "$bench/logparse.py" "$work/game-window.txt" --game-window 100:115)"
expect game_window_clock game "$(field window_clock)"
expect game_window_frames '[150, 350]' "$(field window_frames)"
expect game_window_reports 1 "$(field windows)"
expect game_window_p95 60.0 "$(field frame_p95_ms)"
expect game_window_longest_gap 100.0 "$(field longest_gap_ms)"
expect game_window_longest_traced_gap 450.0 "$(field longest_traced_present_gap_ms)"
expect game_window_cpu_encode 5.0 "$(field encode_median_ms)"
if python3 "$bench/logparse.py" "$work/game-window.txt" --game-window 100:116 >"$work/missing.log" 2>&1; then
    echo "FAIL game window accepted a missing capture"
    fail=1
fi
grep -q 'missing game-clock capture at 116' "$work/missing.log" || fail=1

# Pool the individual intervals. One slow frame outside p99 must still set the
# maximum, and a missing batch should preserve the historical fallback.
python3 - "$work/samples-log.txt" <<'PY'
from pathlib import Path
import sys

with Path(sys.argv[1]).open("w") as log:
    print("2026-12-05T12:00:00.000000Z INFO gameinput: GameInputCreate", file=log)
    for frame, offset, samples in [(10, 5, [66_667, 66_668] + [75_000] * 8), (110, 10, [40_000] * 98 + [100_000, 200_000])]:
        at = f"2026-12-05T12:00:{offset:02d}.000000Z INFO mix_gpu::metal:"
        print(f"{at} metal frame summary frame={frame} fps=12.0", file=log)
        print(f"{at} metal present intervals frame={frame} samples={len(samples)} p50_ms=75.0 p95_ms=85.0 max_ms=200.0", file=log)
        values = ",".join(map(str, samples))
        print(f"{at} metal present samples frame={frame} present_samples_us={values}", file=log)
PY
parsed="$(python3 "$bench/logparse.py" "$work/samples-log.txt")"
expect exact_sample_count 110 "$(field present_samples)"
expect exact_samples_reaching_15_fps 99 "$(field frames_within_66_7_ms)"
expect exact_samples_reaching_20_fps 98 "$(field frames_within_50_ms)"
expect exact_pooled_fps 25.0 "$(field median_fps)"
expect exact_pooled_p95 75.0 "$(field frame_p95_ms)"
expect exact_pooled_p99 100.0 "$(field frame_p99_ms)"
expect exact_pooled_max 200.0 "$(field longest_gap_ms)"
expect exact_hitch_count 2 "$(field frames_at_least_100_ms)"
expect exact_hitch_time_pct 6.06 "$(field present_time_at_least_100_ms_pct)"
sed '/metal present samples frame=10 /d' "$work/samples-log.txt" > "$work/missing-batch.txt"
parsed="$(python3 "$bench/logparse.py" "$work/missing-batch.txt")"
expect incomplete_sample_fallback 75.0 "$(field frame_median_ms)"
expect incomplete_sample_worst 5.0 "$(field low1_fps)"
expect incomplete_sample_has_no_exact_count '' "$(field frames_within_66_7_ms)"

# GPU program costs use the complete selected reports, weighted by their
# present counts. A program only contributes where it appeared in the list.
cat > "$work/pass-profile.txt" <<'LOG'
2026-12-05T12:00:00.000000Z INFO mix_hle::modules::gameinput: GameInputCreate
2026-12-05T12:00:05.000000Z INFO mix_gpu::metal: metal frame summary frame=10 fps=2.0
2026-12-05T12:00:05.000100Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: GPU time per program, per frame, top 15 programs=1 gpu_ms=60.0 top_ms=12.0 lost_samples=1
2026-12-05T12:00:05.000200Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: program rank=1 program=CS_Alpha pipelines=1 gpu_ms=12.0
2026-12-05T12:00:05.000300Z INFO mix_gpu::metal: metal present intervals frame=10 samples=10 p50_ms=500.0 p95_ms=500.0 max_ms=500.0
2026-12-05T12:00:10.000000Z INFO mix_gpu::metal: metal frame summary frame=110 fps=20.0
2026-12-05T12:00:10.000100Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: GPU time per program, per frame, top 15 programs=2 gpu_ms=100.0 top_ms=28.0 lost_samples=0
2026-12-05T12:00:10.000200Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: program rank=1 program=handle 123 pipelines=1 gpu_ms=20.0
2026-12-05T12:00:10.000300Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: program rank=2 program=CS_Alpha pipelines=3 gpu_ms=8.0
2026-12-05T12:00:10.000400Z INFO mix_gpu::metal: metal present intervals frame=110 samples=100 p50_ms=50.0 p95_ms=50.0 max_ms=50.0
2026-12-05T12:00:15.000000Z INFO mix_gpu::metal: metal frame summary frame=210 fps=20.0
2026-12-05T12:00:15.000100Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: GPU time per program, per frame, top 15 programs=2 gpu_ms=40.0 top_ms=10.0 lost_samples=0
2026-12-05T12:00:15.000200Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: program rank=1 program=CS_Incomplete pipelines=1 gpu_ms=6.0
2026-12-05T12:00:15.000300Z INFO mix_gpu::metal: metal present intervals frame=210 samples=100 p50_ms=50.0 p95_ms=50.0 max_ms=50.0
2026-12-05T12:00:20.000000Z INFO mix_gpu::metal: metal frame summary frame=310 fps=20.0
2026-12-05T12:00:20.000100Z INFO mix_gpu::pass_stats: MIX_GPU_PASS_STATS: GPU time per program, per frame, top 15 programs=0 gpu_ms=0.0 top_ms=0.0 lost_samples=0
2026-12-05T12:00:20.000200Z INFO mix_gpu::metal: metal present intervals frame=310 samples=100 p50_ms=50.0 p95_ms=50.0 max_ms=50.0
mix_metal: shot saved /tmp/fake/game-0105-frame-000010.png (1920x1080, 2000 bytes)
mix_metal: shot saved /tmp/fake/game-0165-frame-000110.png (1920x1080, 2000 bytes)
LOG
profile=$(python3 "$bench/logparse.py" "$work/pass-profile.txt" --json)
expect gpu_program_profile '2 110 96.36 1 handle 123 18.18 1 CS_Alpha 8.36 2' "$(printf '%s\n' "$profile" | python3 -c '
import json, sys
p = json.load(sys.stdin)["gpu_programs"]
print(p["windows"], p["present_intervals"], p["gpu_ms_per_frame"], p["lost_samples"],
      *(x[k] for x in p["programs"] for k in ("program", "listed_ms_per_frame", "listed_windows")))')"
profile=$(python3 "$bench/logparse.py" "$work/pass-profile.txt" --game-window 105:165 --json)
expect gpu_program_game_window '1 100 100.0 20.0' "$(printf '%s\n' "$profile" | python3 -c '
import json, sys
p = json.load(sys.stdin)["gpu_programs"]
print(p["windows"], p["present_intervals"], p["gpu_ms_per_frame"], p["programs"][0]["listed_ms_per_frame"])')"

# Memory and copy traffic may peak in different scenes. The first in-window
# snapshot is useful for memory, but its counters include the previous scene.
{
    cat "$log"
    cat <<'LOG'
2026-12-05T12:00:08.000000Z INFO mix_gpu::metal::larp_textures: larp mips (5 s) waiting=1 drain_partial=0 staging_mib=999 staging_streamed_mib=999 whole_read_reused_mib=100 retained_staging_copy_mib=10 staging_cow_mib=50 upload_stage_ms=99 upload_detile_ms=99
2026-12-05T12:00:12.000000Z INFO mix_gpu::metal::larp_textures: larp mips (5 s) waiting=8 drain_partial=1 staging_mib=148 staging_streamed_mib=90 whole_read_reused_mib=80 retained_staging_copy_mib=5 staging_cow_mib=40 upload_stage_ms=1.8 upload_detile_ms=5.5 upload_stage_peak_ms=30 upload_detile_peak_ms=7 staging_acquire_ms=29 staging_pooled_chunks=0 staging_fresh_chunks=1 staging_oversized_chunks=1
2026-12-05T12:00:17.000000Z INFO mix_gpu::metal::larp_textures: larp mips (5 s) waiting=0 drain_partial=0 staging_mib=62 staging_streamed_mib=2 whole_read_reused_mib=12 retained_staging_copy_mib=3 staging_cow_mib=3 upload_stage_ms=0.1 upload_detile_ms=0.2
2026-12-05T12:00:22.000000Z INFO mix_gpu::metal::larp_textures: larp mips (5 s) waiting=0 drain_partial=1 staging_mib=79 staging_streamed_mib=22 whole_read_reused_mib=24 retained_staging_copy_mib=5 staging_cow_mib=5 upload_stage_ms=0.4 upload_detile_ms=9.9 upload_stage_peak_ms=12 upload_detile_peak_ms=16 staging_acquire_ms=2 staging_pooled_chunks=4 staging_fresh_chunks=0
2026-12-05T12:00:27.000000Z INFO mix_gpu::metal::larp_textures: larp mips (5 s) waiting=0 drain_partial=0 staging_mib=911 staging_streamed_mib=911 whole_read_reused_mib=100 retained_staging_copy_mib=10 staging_cow_mib=50
LOG
} > "$work/texture-staging.txt"
staging=$(python3 "$bench/logparse.py" "$work/texture-staging.txt" --window 10:25 --json)
expect texture_staging_window '3 1 2 148.0 2.0 36 8 8 1.8 9.9' "$(printf '%s\n' "$staging" | python3 -c '
import json, sys
s = json.load(sys.stdin)["texture_staging"]
print(*(s[k] for k in ("samples", "idle_samples", "complete_reports", "peak_staging_mib",
                      "peak_idle_streamed_mib", "whole_read_reused_mib", "retained_staging_copy_mib",
                      "staging_cow_mib", "peak_upload_stage_ms", "peak_upload_detile_ms")))')"
expect same_drain_allocation_sources '30.0 29.0 0.0 1.0 1.0 16.0' "$(printf '%s\n' "$staging" | python3 -c '
import json, sys
s = json.load(sys.stdin)["texture_staging"]
p = s["slowest_upload_stage"]
print(p["ms"], p["staging_acquire_ms"], p["staging_pooled_chunks"], p["staging_fresh_chunks"],
      p["staging_oversized_chunks"], s["peak_upload_detile_peak_ms"])')"

# Diagnostic lines share the summary prefix. A stall can also delay the next sample.
cat > "$work/stalled.txt" <<'LOG'
2026-12-05T12:00:00.000000Z INFO mix_hle::modules::gameinput: GameInputCreate
2026-12-05T12:00:05.000000Z INFO mix_gpu::metal: metal frame summary frame=100 fps=20.0 drawable=1920x1080
2026-12-05T12:00:05.000000Z INFO mix_gpu::metal: metal frame summary gpu-ro: no warnings
2026-12-05T12:00:15.000000Z INFO mix_gpu::metal: metal frame summary frame=200 fps=10.0 drawable=1920x1080
2026-12-05T12:00:15.000000Z INFO mix_gpu::metal: metal frame summary dropped=0
LOG
parsed="$(python3 "$bench/logparse.py" "$work/stalled.txt")"
expect stalled_frames 100 "$(field frames)"
expect stalled_mean_fps 10.0 "$(field mean_fps)"
expect stalled_windows 2 "$(field windows)"
expect stalled_drawable 1920x1080 "$(field drawable)"

# A terminal GPU failure can arrive after the last periodic summary.
{
    cat "$log"
    printf '%s\n' \
        'mix_metal: command buffer 123 failed: code 3, GPU address fault' \
        'mix_metal: command buffer 123 failed: code 3, GPU address fault' \
        'mix_metal: command buffer 124 failed: code 1, Discarded' \
        'mix_metal: MetalFX input command buffer failed: code 2, frame 124, Hung' \
        'mix_metal: MetalFX spatial command buffer failed: code 4, frame 124, Ignored' \
        'mix_metal: present command buffer failed: code 4, frame 124, Ignored' \
        'mix_metal: framegen follow-up command buffer failed: code 4, frame 123, Ignored' \
        'mix_metal: framegen follow-up command buffer failed: code 4, frame 123, Ignored'
} > "$work/late-fault.txt"
parsed="$(python3 "$bench/logparse.py" "$work/late-fault.txt" --window 10:25)"
expect terminal_gpu_faults 6 "$(field gpu_errors)"
cp "$work/late-fault.txt" "$work/present-error-counter.txt"
printf '%s\n' 'mix_metal: stats/frame (n=2 5.0s): fg2=2 perr=9' >> "$work/present-error-counter.txt"
parsed="$(python3 "$bench/logparse.py" "$work/present-error-counter.txt" --window 10:25)"
expect presentation_error_counter 11 "$(field gpu_errors)"

# A Wine-visible route path still gets the content hash in the Mac-side header.
route="$work/route with spaces.txt"
printf 'clock game\n1 A press\n' > "$route"
touch "$work/title.exe"
hash="$(shasum -a 256 "$route" | cut -c1-16)"
wine_route="Z:$(printf '%s' "$route" | tr '/' '\\')"
header="$(MIX_INPUT_SCRIPT="$wine_route" MIX_METAL_CACHE="$work/no-cache" WINE=/usr/bin/false \
    bash "$bench/run.sh" --print --out "$work/header" -- "$work/title.exe")"
expect route_hash "$wine_route ($hash)" "$(printf '%s\n' "$header" | sed -n 's/^input_script     //p')"

# A window with no summaries is a run that never got there: no numbers, no crash.
empty="$(python3 "$bench/logparse.py" "$log" --window 900:1000)"
printf '%s\n' "$empty" | grep -q '^frames=-$' || { echo "FAIL empty window should report -"; fail=1; }

# The row: headers of the samples file, the swap peak from it, and the table.
cat > "$work/samples.tsv" <<'SAMPLES'
elapsed_s	utc	swapusage	memory_free_pct	game_rss_mib
0	2026-12-05T12:00:00Z	total = 4096.00M  used = 500.00M  free = 3596.00M  (encrypted)	70%	100
10	2026-12-05T12:00:10Z	total = 4096.00M  used = 1200.00M  free = 2896.00M  (encrypted)	40%	9000
20	2026-12-05T12:00:20Z	total = 4096.00M  used = 900.00M  free = 3196.00M  (encrypted)	55%	9000
SAMPLES

row="$(python3 "$bench/report.py" --print-only --log "$log" --results "$work/results.tsv" \
    --run-id fake-c1 --commit abc1234 --dirty 0 --switches deadbeef \
    --arm control --batch fake --seconds 600 --window 10:25 --exit exited0 \
    --samples "$work/samples.tsv" --scene diner)"
body="$(printf '%s\n' "$row" | sed -n 2p)"
column() { printf '%s\n' "$body" | cut -f"$1"; }
expect run_id fake-c1 "$(column 1)"
expect commit abc1234 "$(column 3)"
expect arm control "$(column 6)"
expect batch fake "$(column 7)"
expect seconds 600 "$(column 8)"
expect frames 300 "$(column 10)"
expect median_fps 20.00 "$(column 11)"
expect low5_fps 16.67 "$(column 12)"
expect low1_fps 10.00 "$(column 13)"
expect peak_device_mib 9000 "$(column 18)"
expect peak_swap_mib 1200 "$(column 19)"
expect exit exited0 "$(column 21)"
expect scene diner "$(column 22)"

# Appending: one header row, then one row per run.
python3 "$bench/report.py" --log "$log" --results "$work/results.tsv" --run-id fake-c1 \
    --commit abc1234 --dirty 0 --switches deadbeef --arm control --batch fake \
    --seconds 600 --window 10:25 --exit exited0 --samples "$work/samples.tsv" --scene diner >/dev/null 2>&1
python3 "$bench/report.py" --log "$log" --results "$work/results.tsv" --run-id fake-t1 \
    --commit abc1234 --dirty 0 --switches deadbeef --arm trial --batch fake \
    --seconds 600 --window 10:25 --exit exited0 --samples "$work/samples.tsv" --scene diner >/dev/null 2>&1
expect table_lines 3 "$(wc -l < "$work/results.tsv" | tr -d ' ')"
expect table_header "run_id" "$(head -1 "$work/results.tsv" | cut -f1)"

# The summary: the arms, and the control spread as the batch's own floor.
python3 "$bench/summary.py" --batch fake --results "$work/results.tsv" > "$work/summary.txt" || {
    echo "FAIL summary.py exited non-zero"
    fail=1
}
grep -q '^control *median median_fps 20.00' "$work/summary.txt" || {
    echo "FAIL summary should report the control median"
    sed 's/^/  /' "$work/summary.txt"
    fail=1
}
grep -q 'no floor measured' "$work/summary.txt" || {
    echo "FAIL one control run is no floor"
    fail=1
}

# Identical controls, zero baselines and lower-is-better metrics.
cat > "$work/comparison.tsv" <<'ROWS'
run_id	arm	batch	median_fps	frame_max_ms	gpu_errors
c1	control	fake	20	100	0
c2	control	fake	20	100	0
t1	trial	fake	20	80	1
ROWS
summary_line() {
    python3 "$bench/summary.py" --batch fake --results "$work/comparison.tsv" --metric "$1" | tail -1
}
expect tied "trial: +0.0% against the control median (no proven difference)" "$(summary_line median_fps)"
expect latency "trial: -20.0% against the control median (gain)" "$(summary_line frame_max_ms)"
expect zero "no floor measured: zero control median; percentage changes are undefined" "$(summary_line gpu_errors)"

if [ "$fail" = 0 ]; then
    echo "bench tests passed"
else
    echo "bench tests FAILED"
fi
exit "$fail"
