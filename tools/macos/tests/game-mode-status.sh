#!/bin/bash
# Run from the macOS desktop session with no game open. No title is needed.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../../.." && pwd -P)
fixture=$(mktemp -d "${TMPDIR:-/tmp}/mixvi-game-mode-test.XXXXXXXX")
trap 'rm -rf "$fixture"' EXIT
mkdir "$fixture/bin"

cat > "$fixture/bin/wine" <<'EOF'
#!/bin/sh
printf 'fixture Wine launched\n'
[ "$MIX_TEST_WINE_STATUS" != signal ] || kill -TERM "$$"
exit "$MIX_TEST_WINE_STATUS"
EOF
chmod +x "$fixture/bin/wine"
cat > "$fixture/prepare.sh" <<'EOF'
#!/bin/sh
printf 'fixture preparation stderr\n' >&2
exit "$MIX_TEST_PREWARM_STATUS"
EOF

run_case() {
    local prewarm_status=$1 wine_status=$2 expected=$3 script=${4:-$fixture/prepare.sh} actual=0 log_dir
    MIXVI_PREWARM_ACTIVE=1 MIXVI_PREWARM_SCRIPT="$script" \
        MIXVI_PREWARM_TITLE=fixture MIX_TEST_PREWARM_STATUS="$prewarm_status" \
        MIX_TEST_WINE_STATUS="$wine_status" MIX_LOG_WINDOW=0 \
        /bin/bash "$repo/tools/macos/run-game-mode.sh" "$fixture/bin/wine" \
            "$fixture/mixVI.app" fixture.exe > "$fixture/run.log" 2>&1 || actual=$?
    log_dir=$(sed -n 's/^mixVI logs at //p' "$fixture/run.log")
    if [ "$actual" != "$expected" ] || [ -z "$log_dir" ]; then
        cat "$fixture/run.log" >&2
        printf 'Expected wrapper exit %s, got %s\n' "$expected" "$actual" >&2
        exit 1
    fi
    grep -qx "$expected" "$log_dir/exit-status"
    grep -q 'AppKit started' "$log_dir/launcher.log"
    if [ "$prewarm_status" = unreadable ]; then
        grep -q 'cannot read preparation script' "$log_dir/launcher.log"
        [ ! -s "$log_dir/stdout.log" ] || ! grep -q 'fixture Wine launched' "$log_dir/stdout.log"
        return
    fi
    grep -q 'preparation script is readable' "$log_dir/launcher.log"
    grep -q 'fixture preparation stderr' "$log_dir/game.log"
    if [ "$prewarm_status" = 0 ]; then
        grep -q 'Wine started' "$log_dir/launcher.log"
        grep -q 'fixture Wine launched' "$log_dir/stdout.log"
    else
        grep -q "prewarm exited with status $prewarm_status" "$log_dir/launcher.log"
        if grep -q 'starting Wine' "$log_dir/launcher.log"; then
            printf 'Wine started after preparation failed\n' >&2
            exit 1
        fi
    fi
}

run_case 0 0 0
run_case 0 19 19
run_case 0 signal 143
run_case 23 0 23
run_case unreadable 0 1 "$fixture/missing.sh"

# Calling the wrapper from the checkout must reuse the signed host just made
# by the absolute-path launches above.
host="$fixture/mixVI.app/Contents/MacOS/mixVI"
host_inode=$(stat -f %i "$host")
(
    cd "$repo"
    /bin/bash tools/macos/run-game-mode.sh "$fixture/bin/wine" "$fixture/mixVI.app"
)
[ "$(stat -f %i "$host")" = "$host_inode" ]
printf 'Game Mode launch status and diagnostics passed\n'
