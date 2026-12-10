#!/bin/sh
# Check that bench/run.sh prepares the caches before the bound and leaves the
# timed launch without the gate, without starting the game.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/mix-bench-prewarm.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
fixture="$(cd "$fixture" && pwd -P)"

mkdir -p "$fixture/tools/macos/bench" "$fixture/bin"
cp "$root/tools/macos/bench/run.sh" "$fixture/tools/macos/bench/"
cat > "$fixture/tools/macos/play-main-mac.sh" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$FIXTURE_CALLS"
[ "${FIXTURE_PREPARE_FAIL:-0}" != 1 ] || { echo 'no shader pack'; exit 1; }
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
unset MIX_BENCH_PREWARM MIX_PREWARM

bench() {
    bash "$fixture/tools/macos/bench/run.sh" --print --label "$1" --out "$fixture/$1" \
        -- "$fixture/mix.exe" 2>&1
}

# A run prepares first, and its header says the timed launch does not.
bench prepared > "$fixture/prepared.out"
grep -q 'native Metal pipeline states resolved (complete)' "$fixture/prepared/prewarm.log"
[ "$(cat "$FIXTURE_CALLS")" = "--prepare $fixture/mix.exe" ]
grep -qx '  MIX_PREWARM=0' "$fixture/prepared/header.txt"

# MIX_BENCH_PREWARM=0 measures a cold cache: nothing is prepared.
: > "$FIXTURE_CALLS"
export MIX_BENCH_PREWARM=0
bench cold > "$fixture/cold.out"
unset MIX_BENCH_PREWARM
[ ! -e "$fixture/cold/prewarm.log" ]
[ ! -s "$FIXTURE_CALLS" ]

# A preparation that fails stops the run: a cold arm must be asked for, not
# fallen into when the pack, the converter or the shader cache is missing.
: > "$FIXTURE_CALLS"
export FIXTURE_PREPARE_FAIL=1
if bench failed > "$fixture/failed.out"; then
    echo 'a failed preparation did not stop the run' >&2
    exit 1
fi
unset FIXTURE_PREPARE_FAIL
grep -q 'preparation failed' "$fixture/failed.out"
[ ! -e "$fixture/failed/game.log" ] || [ ! -s "$fixture/failed/game.log" ]
printf 'bench preparation checks passed\n'
