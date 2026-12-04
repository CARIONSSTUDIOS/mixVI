#!/bin/sh
# Check which Wine launches receive the HUD setting without starting the game.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/victory-metal-hud.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT

mkdir -p "$fixture/tools/macos" "$fixture/bin" "$fixture/wine/bin" \
    "$fixture/wine/lib/external/D3DMetal.framework"
cp "$root/tools/macos/play-main-mac.sh" "$fixture/tools/macos/"
# Keep the fixture's Cargo first even when Homebrew Rust is installed.
sed 's|/opt/homebrew/opt/rustup/bin:||' "$root/tools/macos/victory.sh" > "$fixture/tools/macos/victory.sh"
chmod +x "$fixture/tools/macos/victory.sh"
cat > "$fixture/bin/cargo" <<'EOF'
#!/bin/sh
case "$1" in
    build) exit 0 ;;
    metadata) printf '{"target_directory":"%s/target"}\n' "$PWD" ;;
    *) exit 1 ;;
esac
EOF
cat > "$fixture/wine/bin/wine" <<'EOF'
#!/bin/sh
printf '%s %s %s\n' "$2" "${MTL_HUD_ENABLED-unset}" "${VICTORY_METAL_FPS_OVERLAY-unset}"
if [ -n "${FIXTURE_PREPARED_CACHE:-}" ]; then
    [ "$VICTORY_METAL_CACHE" = "$FIXTURE_PREPARED_CACHE" ] &&
        [ "$VICTORY_SHADER_CACHE_DIR" = "Z:$FIXTURE_PREPARED_CACHE/shaders" ] || exit 1
fi
EOF
cat > "$fixture/tools/macos/prewarm-metal.sh" <<'EOF'
if [ "${VICTORY_PREWARM_REBUILD:-0}" = 1 ]; then
    printf '%s\n' "$FIXTURE_PREPARED_CACHE"
else
    printf 'prewarm %s %s\n' "${MTL_HUD_ENABLED-unset}" "${VICTORY_METAL_FPS_OVERLAY-unset}"
fi
EOF
cat > "$fixture/tools/macos/run-game-mode.sh" <<'EOF'
printf 'fullscreen launch\n'
wine="$1"; shift 2
exec "$wine" "$@"
EOF
chmod +x "$fixture/bin/cargo" "$fixture/wine/bin/wine"
touch "$fixture/converter" "$fixture/shader-pack"
unset MTL_HUD_ENABLED VICTORY_METAL_HUD VICTORY_METAL_FPS_OVERLAY VICTORY_GAME_MODE
export PATH="$fixture/bin:/usr/bin:/bin:/usr/sbin:/sbin"
export WINE="$fixture/wine/bin/wine" VICTORY_METAL_DLL=fixture
export VICTORY_MSC_LIB="$fixture/converter" VICTORY_MIXVI_PROFILE=1
export VICTORY_GPU=metal VICTORY_PREWARM=1 VICTORY_PREWARM_REBUILD=0
export VICTORY_HELPER_DXC=fixture

check() {
    expected="$1"; shift
    actual="$(sh "$fixture/tools/macos/play-main-mac.sh" "$@")"
    if [ "$actual" != "$expected" ]; then
        printf 'expected <%s>, got <%s>\n' "$expected" "$actual" >&2
        exit 1
    fi
}

VICTORY_GAME_MODE=0 check 'prewarm unset 1
run unset 1' fixture.exe
VICTORY_METAL_HUD=1 VICTORY_GAME_MODE=0 check 'prewarm unset 1
run 1 0' fixture.exe
VICTORY_METAL_HUD=0 VICTORY_GAME_MODE=0 check 'prewarm unset 1
run unset 1' fixture.exe
VICTORY_METAL_HUD=1 check 'translate unset 1' --prebuild "$fixture/shader-pack"
unset VICTORY_GAME_MODE
VICTORY_METAL_HUD=1 check 'prewarm unset 1
fullscreen launch
run 1 0' fixture.exe
VICTORY_GAME_MODE=1 check 'translate unset 1' --prebuild "$fixture/shader-pack"
FIXTURE_PREPARED_CACHE="$fixture/ready build" VICTORY_PREWARM_REBUILD=1 VICTORY_GAME_MODE=0 VICTORY_METAL_HUD=0 \
    check 'run unset 1' fixture.exe

export VICTORY_METAL_CACHE="$fixture/cache" VICTORY_PREWARM_WINDOW=0 VICTORY_PREWARM_REBUILD=0 WINEPREFIX="$fixture/prefix"
export VICTORY_METAL_DLL="$fixture/metal/x86_64-windows/victory_metal.dll"
export FIXTURE_SHADER_CACHE="$fixture/shaders" FIXTURE_WARM_CALLS="$fixture/warm-calls"
mkdir -p "$fixture/game" "$fixture/metal/x86_64-windows" "$fixture/metal/x86_64-unix" \
    "$FIXTURE_SHADER_CACHE/ab" "$VICTORY_METAL_CACHE/metal-cache-v1-fixture"
touch "$fixture/game/title.exe" "$fixture/game/shaders.rpf" "$fixture/victory.exe" \
    "$VICTORY_METAL_DLL" "$fixture/metal/x86_64-unix/victory_metal.so"
printf 'fixture\n' > "$FIXTURE_SHADER_CACHE/ab/entry"
printf 'fixture\n' > "$VICTORY_METAL_CACHE/metal-cache-v1-fixture/pipelines.metallib"
cat > "$fixture/bin/prebuild" <<'EOF'
#!/bin/sh
set -eu
printf 'warm\n' >> "$FIXTURE_WARM_CALLS"
shader_cache="$FIXTURE_SHADER_CACHE"
if [ "${VICTORY_PREWARM_REBUILD:-0}" = 1 ]; then
    shader_cache="${VICTORY_SHADER_CACHE_DIR#Z:}/fixture"
    archive="$VICTORY_METAL_CACHE/metal-cache-v1-fixture/pipelines.metallib"
    [ "$shader_cache" = "$VICTORY_METAL_CACHE/shaders/fixture" ]
    [ ! -e "$shader_cache" ]
    [ ! -e "$archive" ]
    mkdir -p "$shader_cache/ab" "$(dirname "$archive")"
    printf 'fresh\n' > "$shader_cache/ab/entry"
    printf 'fresh\n' > "$archive"
    printf 'containers  1 in 0.1 s: 0 already cached, 1 translated, 0 refused\n'
fi
printf 'cache  %s (1 MB)\n' "$shader_cache"
printf '%s\n' '1 of 1 pipelines to make (100%), 1 native Metal states resolved' \
    'pipelines  1 in the pack, fixture: 1 native Metal pipeline states resolved (complete)'
EOF
chmod +x "$fixture/bin/prebuild"
warm() {
    sh "$root/tools/macos/prewarm-metal.sh" "$fixture/bin/prebuild" "$fixture/victory.exe" "$fixture/game/title.exe"
}
VICTORY_METAL_HUD=0 warm
VICTORY_METAL_HUD=1 VICTORY_GAME_MODE=1 warm
[ "$(cat "$FIXTURE_WARM_CALLS")" = warm ]

export VICTORY_PREWARM_REBUILD=1 VICTORY_PREWARM_BUILD_ROOT="$fixture/rebuilt"
first=$(warm)
[ -s "$first/shaders/fixture/ab/entry" ]
[ -s "$first/metal-cache-v1-fixture/pipelines.metallib" ]
[ "$(VICTORY_METAL_HUD=1 warm)" = "$first" ]
[ "$(env -u VICTORY_PREWARM_BUILD_ROOT sh "$root/tools/macos/prewarm-metal.sh" \
    "$fixture/bin/prebuild" "$fixture/victory.exe" "$fixture/game/title.exe")" = "$first" ]
printf 'new build\n' > "$fixture/victory.exe"
second=$(warm)
[ "$second" != "$first" ]
[ -s "$second/shaders/fixture/ab/entry" ]
[ -s "$first/shaders/fixture/ab/entry" ]
[ "$(wc -l < "$FIXTURE_WARM_CALLS")" -eq 3 ]
printf 'Metal launch, cache reuse, and full shader rebuild checks passed\n'
