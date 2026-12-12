#!/bin/sh
# Check preparation and launch ordering with a fixture launcher.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/mix-bench-prewarm.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
fixture="$(cd "$fixture" && pwd -P)"

mkdir -p "$fixture/tools/macos/bench" "$fixture/bin"
cp "$root/tools/macos/bench/run.sh" "$fixture/tools/macos/bench/"
cp "$root/tools/macos/bench/bounded.py" "$root/tools/macos/bench/report.py" \
    "$root/tools/macos/bench/logparse.py" "$fixture/tools/macos/bench/"
cat > "$fixture/tools/macos/play-main-mac.sh" <<'EOF'
#!/bin/sh
printf '%s %s\n' "$MIX_PREWARM" "$*" >> "$FIXTURE_CALLS"
[ "${FIXTURE_PREPARE_FAIL:-0}" != 1 ] || { echo 'no shader pack'; exit 1; }
[ "${1:-}" = --prepare ] || {
    if [ -n "${FIXTURE_APP_PREWARM:-}" ]; then
        printf 'mixVI launcher: starting prewarm\n'
        if [ "$FIXTURE_APP_PREWARM" != stalled ]; then
            log_dir="$(dirname "$FIXTURE_CALLS")/native logs"
            mkdir -p "$log_dir"
            : > "$log_dir/game.log"
            : > "$log_dir/stdout.log"
            if [ "$FIXTURE_APP_PREWARM" != wine-blocked ]; then
                printf 'msync: bootstrapped mach port on wine-fixture-msync.\nmsync: up and running.\n' > "$log_dir/game.log"
            fi
            case "$FIXTURE_APP_PREWARM" in
                runtime-bootstrap|title-ready)
                    printf '%s\n' \
                        "2026-12-12T06:21:52.040056Z  INFO mix_hle::modules::fidelityfx: no FidelityFX folder (MIX_FIDELITYFX_DIR): a title's own FidelityFX DLLs run" \
                        '2026-12-12T06:21:52.041270Z  INFO mix_hle::modules::gameinput: input: the key layout and the mouse ([input] in mix.toml) layout=Pc' \
                        >> "$log_dir/game.log"
                    ;;
            esac
            if [ "$FIXTURE_APP_PREWARM" = passed ]; then
                printf 'fixture started\n' > "$log_dir/stdout.log"
            elif [ "$FIXTURE_APP_PREWARM" = title-ready ]; then
                printf '2026-12-12T06:21:53.041270Z  INFO mix_hle::modules::gameinput: GameInputCreate\n' >> "$log_dir/game.log"
            fi
            printf 'mixVI logs at %s\n' "$log_dir"
            printf 'mixVI launcher: prewarm passed\nmixVI launcher: Wine started\n'
        fi
        exec sleep 8
    fi
    if [ "${FIXTURE_METAL_FAULT:-0}" = 1 ]; then
        printf 'mix_metal: command buffer 123 failed: code 2, Caused GPU Hang Error (00000003:kIOGPUCommandBufferCallbackErrorHang)\n'
        exec sleep 8
    fi
    if [ "${FIXTURE_METAL_FAULT:-0}" = address ]; then
        printf 'mix_metal: command buffer 123 failed: code 3, Caused GPU Address Fault Error (0000000b:kIOGPUCommandBufferCallbackErrorPageFault)\n'
        exec sleep 8
    fi
    if [ -n "${FIXTURE_TITLE_EVENT:-}" ]; then
        printf 'Mix: first-chance exception 0xc0000005 at fixture\n'
        if [ "$FIXTURE_TITLE_EVENT" = crash ]; then
            printf 'Mix: unhandled exception 0xc0000005 at fixture\n'
        fi
    fi
}
[ "${1:-}" = --prepare ] || exit 0
printf 'pipelines  1 in the pack, 0.1 s: 1 native Metal pipeline states resolved (complete)\n'
EOF
cat > "$fixture/bin/wine" <<'EOF'
#!/bin/sh
printf 'wine-fixture\n'
EOF
chmod +x "$fixture/tools/macos/play-main-mac.sh" "$fixture/bin/wine"
: > "$fixture/mix.exe"
export WINE="$fixture/bin/wine" FIXTURE_CALLS="$fixture/calls"
export MIX_GAME_LOCK="$fixture/game.lock" MIXVI_REPORTS="$fixture/reports"
unset MIX_BENCH_PREWARM MIX_PREWARM

bench() {
    label="$1"; shift
    bash "$fixture/tools/macos/bench/run.sh" --seconds 20 --label "$label" --out "$fixture/$label" \
        "$@" -- "$fixture/mix.exe" --console series-s 2>&1
}

bench preview --print > "$fixture/preview.out"
[ ! -e "$FIXTURE_CALLS" ]
[ ! -e "$fixture/preview/game.log" ]

# The prepare and launch use the same switches and title arguments.
bench prepared > "$fixture/prepared.out"
grep -q 'native Metal pipeline states resolved (complete)' "$fixture/prepared/preparation-runner.log"
printf '1 --prepare %s --console series-s\n1 %s --console series-s\n' "$fixture/mix.exe" "$fixture/mix.exe" | diff - "$FIXTURE_CALLS"
grep -qx '  MIX_PREWARM=1' "$fixture/prepared/header.txt"

# MIX_BENCH_PREWARM=0 measures a cold cache: nothing is prepared.
: > "$FIXTURE_CALLS"
export MIX_BENCH_PREWARM=0
bench cold > "$fixture/cold.out"
unset MIX_BENCH_PREWARM
[ ! -e "$fixture/cold/preparation-runner.log" ]
[ "$(cat "$FIXTURE_CALLS")" = "0 $fixture/mix.exe --console series-s" ]

# A preparation that fails stops the run: a cold arm must be asked for, not
# fallen into when the pack, the converter or the shader cache is missing.
: > "$FIXTURE_CALLS"
export FIXTURE_PREPARE_FAIL=1
if bench failed > "$fixture/failed.out"; then
    echo 'a failed preparation did not stop the run' >&2
    exit 1
fi
unset FIXTURE_PREPARE_FAIL
grep -q 'no shader pack' "$fixture/failed.out"
[ "$(cat "$FIXTURE_CALLS")" = "1 --prepare $fixture/mix.exe --console series-s" ]
[ ! -e "$fixture/failed/game.log" ] || [ ! -s "$fixture/failed/game.log" ]

# A GPU hang stops the timed launch before its normal exit and marks the run.
export FIXTURE_METAL_FAULT=1
if bench fault > "$fixture/fault.out"; then
    echo 'a Metal fault unexpectedly passed' >&2
    exit 1
fi
unset FIXTURE_METAL_FAULT
grep -q 'status=gpu-fault:-15 bounded=0' "$fixture/fault/status.txt"

export FIXTURE_METAL_FAULT=address
if bench address-fault > "$fixture/address-fault.out"; then
    echo 'a Metal address fault unexpectedly passed' >&2
    exit 1
fi
unset FIXTURE_METAL_FAULT
grep -q 'status=gpu-fault:-15 bounded=0' "$fixture/address-fault/status.txt"

# A recovered exception is allowed. An unhandled exception fails the run
# even when the launcher exits successfully, as Game Mode can on Wine.
export FIXTURE_TITLE_EVENT=recovered
bench recovered > "$fixture/recovered.out"
grep -q 'status=exited:0 bounded=0' "$fixture/recovered/status.txt"
export FIXTURE_TITLE_EVENT=crash
if bench crash > "$fixture/crash.out"; then
    echo 'an unhandled title exception unexpectedly passed' >&2
    exit 1
fi
unset FIXTURE_TITLE_EVENT
grep -q 'status=title-crash:0 bounded=0' "$fixture/crash/status.txt"

# The CLI prepared successfully in both runs. Only the AppKit recheck stalled.
export FIXTURE_APP_PREWARM=stalled
if bench prewarm-timeout --seconds 1 > "$fixture/prewarm-timeout.out"; then
    echo 'a Game Mode preparation timeout unexpectedly passed' >&2
    exit 1
fi
grep -q 'status=prewarm-timeout:-15 bounded=1' "$fixture/prewarm-timeout/status.txt"
export FIXTURE_APP_PREWARM=wine-blocked
if bench startup-timeout --seconds 1 > "$fixture/startup-timeout.out"; then
    echo 'Wine without output unexpectedly passed' >&2
    exit 1
fi
grep -q 'status=startup-timeout:-15 bounded=1' "$fixture/startup-timeout/status.txt"
export FIXTURE_APP_PREWARM=bootstrap-only
if bench bootstrap-timeout --seconds 1 > "$fixture/bootstrap-timeout.out"; then
    echo 'Wine bootstrap output unexpectedly passed as runtime startup' >&2
    exit 1
fi
grep -q 'status=startup-timeout:-15 bounded=1' "$fixture/bootstrap-timeout/status.txt"
export FIXTURE_APP_PREWARM=runtime-bootstrap
if bench runtime-startup-timeout --seconds 1 > "$fixture/runtime-startup-timeout.out"; then
    echo 'runtime setup output unexpectedly passed as title startup' >&2
    exit 1
fi
grep -q 'status=startup-timeout:-15 bounded=1' "$fixture/runtime-startup-timeout/status.txt"
export FIXTURE_APP_PREWARM=title-ready
bench title-bound --seconds 1 > "$fixture/title-bound.out"
grep -q 'status=bounded:-15 bounded=1' "$fixture/title-bound/status.txt"
export FIXTURE_APP_PREWARM=passed
bench game-bound --seconds 1 > "$fixture/game-bound.out"
unset FIXTURE_APP_PREWARM
grep -q 'status=bounded:-15 bounded=1' "$fixture/game-bound/status.txt"
printf 'bench preparation checks passed\n'
