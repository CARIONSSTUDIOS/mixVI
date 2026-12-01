#!/bin/sh
# Launch MIXVI's external game folder using the repository's macOS VIctory
# build, 600p or 720p render targets, MetalFX-to-1080p scaling and Rosetta 2.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
GAME_DIR=${MIXVI_GAME_DIR:-/Volumes/KINGSTON/GTAXbox.v1.0.2.1}
BREW_PREFIX=/opt/homebrew
[ -x "$BREW_PREFIX/bin/brew" ] || BREW_PREFIX=/usr/local
PATH="$BREW_PREFIX/bin:$BREW_PREFIX/opt/rustup/bin:$PATH"
export PATH
GAME_EXE="$GAME_DIR/game_scarlett_master.exe"
WINE="$ROOT/target/wine-cx/bin/wine"
D3DMETAL="$ROOT/target/wine-cx/lib/external/D3DMetal.framework"
METAL_CONVERTER="$D3DMETAL/Versions/A/Resources/libmetalirconverter.dylib"
METAL_DLL="$ROOT/target/metal/x86_64-windows/victory_metal.dll"
METAL_UNIX="$ROOT/target/metal/x86_64-unix"
METAL_BUILD="$ROOT/tools/macos/metal-bridge.sh"

fail() { printf 'play-mixvi.sh: %s\n' "$1" >&2; exit 1; }

[ -f "$GAME_EXE" ] || fail "game_scarlett_master.exe is missing from $GAME_DIR; set MIXVI_GAME_DIR to the game folder"
/usr/bin/arch -x86_64 /usr/bin/true 2>/dev/null || fail "Rosetta 2 is unavailable"
[ -x "$WINE" ] || fail "VIctory/Wine is not built; run ./setup.sh in $ROOT"
[ -d "$D3DMETAL" ] || fail "Apple Game Porting Toolkit is not installed in the VIctory Wine prefix; see MIXVI.md"

case "${MIXVI_GPU:-metal}" in
    metal)
        [ -f "$METAL_CONVERTER" ] || fail "libmetalirconverter.dylib is missing from D3DMetal"

        if [ ! -f "$METAL_DLL" ] || [ ! -f "$METAL_UNIX/victory_metal.so" ] ||
           [ "$METAL_BUILD" -nt "$METAL_DLL" ] || [ "$METAL_BUILD" -nt "$METAL_UNIX/victory_metal.so" ]; then
            WINDOWS_CC=$(command -v x86_64-w64-mingw32-clang || \
                command -v x86_64-w64-mingw32-gcc || true)
            [ -n "$WINDOWS_CC" ] || \
                fail "MinGW x86_64 compiler is missing; finish ./setup.sh first"
            sh "$METAL_BUILD" \
                "$ROOT/target/metal" "$WINDOWS_CC"
        fi

        # The game, Wine and shader conversion path are x86_64 under Rosetta 2.
        # The native bridge calls Apple's Metal framework on the Apple Silicon GPU.
        export VICTORY_GPU=metal
        export VICTORY_METAL_DLL="Z:$(printf '%s' "$METAL_DLL" | sed 's|/|\\|g')"
        export WINEDLLPATH="$ROOT/target/metal${WINEDLLPATH:+:$WINEDLLPATH}"
        export VICTORY_MSC_LIB="$METAL_CONVERTER"
        export VICTORY_NATIVE_CLEAR_LOOPS=${VICTORY_NATIVE_CLEAR_LOOPS:-1}
        export VICTORY_NATIVE_SSE4A=${VICTORY_NATIVE_SSE4A:-1}
        export VICTORY_METALFX=${VICTORY_METALFX:-spatial}
        ;;
    d3dmetal)
        export VICTORY_GPU=d3d12
        export VICTORY_PRESENT_MAX=${VICTORY_PRESENT_MAX:-1920x1080}
        ;;
    *) fail "MIXVI_GPU must be metal or d3dmetal" ;;
esac

# Default 600p. Select 720p with MIXVI_RENDER_PRESET=720p for A/B runs.
export VICTORY_OUTPUT=${VICTORY_OUTPUT:-1920x1080}
MIXVI_RENDER_PRESET=${MIXVI_RENDER_PRESET:-600p}
case "$MIXVI_RENDER_PRESET" in
    600p) DEFAULT_RENDER_SCALE=0.555556 ;;
    720p) DEFAULT_RENDER_SCALE=0.666667 ;;
    *) fail "MIXVI_RENDER_PRESET must be 600p or 720p" ;;
esac
export VICTORY_RENDER_SCALE=${VICTORY_RENDER_SCALE:-$DEFAULT_RENDER_SCALE}
export VICTORY_UI_SIZE=${VICTORY_UI_SIZE:-auto}

exec /usr/bin/arch -x86_64 \
    "$ROOT/tools/macos/play-main-mac.sh" "$GAME_EXE" --console series-s "$@"
