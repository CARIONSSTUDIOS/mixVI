#!/bin/sh
# Builds Mix for Windows and runs it on macOS under CrossOver Wine with
# Apple's D3DMetal. Arguments go to mix.exe, for example:
#   tools/macos/mix.sh config
#   tools/macos/mix.sh run --execute <path to the game's executable>
# WINE defaults to the Wine that tools/macos/build-crossover-wine.sh builds:
# this checkout's own (target/wine-cx), else the one behind the space-free
# link in ~/Library/Caches/mix-macos. Every checkout's setup points that
# link at its own target/ (a fleet task's too), so it names whichever ran
# setup last; only the build needs it.
# MIX_DIAGNOSTICS=1 builds with the diagnostics feature (debug logs,
# black-frame reports, frame capture and the other debugging switches).
# MIX_METAL_HUD=1 shows Apple's Metal Performance HUD during play.
# MIX_PREWARM_IN_APP=0 prepares from this launcher before opening Game Mode.
# MIX_WINDOWS_RUNTIME_DIR installs the built mix.exe into a separate runtime directory.
set -e
cd "$(dirname "$0")/../.."
ROOT="$PWD"
TARGET=x86_64-pc-windows-gnullvm
export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
if [ -z "${WINE:-}" ]; then
    WINE="$ROOT/target/wine-cx/bin/wine"
    [ -x "$WINE" ] || WINE="$HOME/Library/Caches/mix-macos/target/wine-cx/bin/wine"
fi
[ -x "$WINE" ] || { echo "no Wine at $WINE: run tools/macos/build-crossover-wine.sh first" >&2; exit 1; }
[ -d "$(dirname "$WINE")/../lib/external/D3DMetal.framework" ] || {
    echo "D3DMetal is missing: copy the redist/lib folder of Apple's evaluation environment over $(dirname "$WINE")/../lib" >&2
    exit 1
}
# The 64-thread argument clamp is compiled at build time with the DXC that
# D3DMetal ships: CrossOver's own compiler refuses it, and without it the
# one-thread form runs instead. A MIX_HELPER_DXC already set wins.
DXC_LIB="$(dirname "$WINE")/../lib/external/D3DMetal.framework/Versions/A/Resources/libdxcompiler.dylib"
if [ -z "${MIX_HELPER_DXC:-}" ] && [ -f "$DXC_LIB" ]; then
    # A build product of this checkout, as its target/ holds them.
    helper="$ROOT/target/dxc-d3dmetal"
    mkdir -p "$ROOT/target"
    if [ ! -x "$helper" ] || [ tools/macos/dxc-d3dmetal.sh -nt "$helper" ]; then
        sh tools/macos/dxc-d3dmetal.sh "$helper" || helper=
    fi
    if [ -n "$helper" ]; then
        export DXC_LIB MIX_HELPER_DXC="$helper"
    fi
fi
if [ "${MIX_DIAGNOSTICS:-0}" = 1 ]; then
    cargo build --quiet --release -p mix --features diagnostics --target "$TARGET"
else
    cargo build --quiet --release -p mix --target "$TARGET"
fi
# Ask Cargo where it built the executable, including any configured target directory.
metadata=$(cargo metadata --format-version 1 --no-deps)
target_dir=$(printf '%s\n' "$metadata" | /usr/bin/plutil -extract target_directory raw -o - -)
export WINEPREFIX="${WINEPREFIX:-$ROOT/target/wineprefix-play}"
export WINEDEBUG="${WINEDEBUG:--all}"
export WINEDLLOVERRIDES="mscoree,mshtml=;winedbg.exe=d;d3d12,d3d12core,dxgi=b${WINEDLLOVERRIDES:+;$WINEDLLOVERRIDES}"
if [ -z "${MIX_GIT_COMMIT:-}" ]; then
    MIX_GIT_COMMIT=$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || true)
    export MIX_GIT_COMMIT
fi
if [ -z "${MIX_GIT_BRANCH:-}" ]; then
    MIX_GIT_BRANCH=$(git -C "$ROOT" rev-parse --abbrev-ref HEAD 2>/dev/null || true)
    export MIX_GIT_BRANCH
fi
if [ -z "${MIX_CONSOLE:-}" ]; then
    case " $* " in
        *" series-x "*|*" --console=series-x "*) export MIX_CONSOLE=series-x ;;
        *" series-s "*|*" --console=series-s "*) export MIX_CONSOLE=series-s ;;
    esac
fi
# macOS port: MIX_XBOX_USB=1 lets Wine's SDL2 reach the original wired Xbox One
# controller (045e:02d1/02dd) through libusb (tools/macos/patches/sdl2). Off
# by default: SDL2 then skips libusb as before.
[ "${MIX_XBOX_USB:-0}" = 1 ] || export SDL_HIDAPI_DISABLE_LIBUSB=1
# Rosetta tells the game about AVX and AVX2, which it may check for.
export ROSETTA_ADVERTISE_AVX=1
exe="$target_dir/$TARGET/release/mix.exe"
if [ -n "${MIX_WINDOWS_RUNTIME_DIR:-}" ]; then
    case "$MIX_WINDOWS_RUNTIME_DIR" in
        /*) ;;
        *) echo 'MIX_WINDOWS_RUNTIME_DIR needs an absolute path' >&2; exit 2 ;;
    esac
    build_id=$(shasum -a 256 "$exe" | cut -d ' ' -f 1)
    [ "${#build_id}" -eq 64 ] || exit 1
    installed_dir="$MIX_WINDOWS_RUNTIME_DIR/$build_id"
    mkdir -p "$installed_dir"
    installed_dir=$(cd "$installed_dir" && pwd -P)
    installed="$installed_dir/mix.exe"
    if [ ! -f "$installed" ] || [ "$(shasum -a 256 "$installed" | cut -d ' ' -f 1)" != "$build_id" ]; then
        stage=$(mktemp -d "$installed_dir/.install.XXXXXXXX")
        if ! cp -cp "$exe" "$stage/mix.exe" ||
            [ "$(shasum -a 256 "$stage/mix.exe" | cut -d ' ' -f 1)" != "$build_id" ] ||
            ! mv -f "$stage/mix.exe" "$installed"; then
            [ ! -f "$stage/mix.exe" ] || unlink "$stage/mix.exe"
            rmdir "$stage"
            echo 'Could not install the Windows runtime' >&2
            exit 1
        fi
        rmdir "$stage"
    fi
    exe="$installed"
fi
if [ "${MIX_GPU:-}" = metal ] && [ "${MIX_METAL_PRUNE_SCRATCH:-0}" = 1 ]; then
    case "${1:-}" in
        run|prepare-metal|translate)
            sh tools/macos/metal-scratch-cleanup.sh || true
            ;;
    esac
fi
if [ "${1:-}" = prepare-metal ]; then
    if [ "${MIX_GPU:-}" != metal ] || [ "${2:-}" != --execute ] || [ -z "${3:-}" ]; then
        echo 'prepare-metal needs the native Metal profile and --execute <game executable>' >&2
        exit 2
    fi
    exec sh tools/macos/prewarm-metal.sh "$WINE" "$exe" "$3"
fi
if [ "${MIX_PREWARM:-0}" = 1 ] && [ "${1:-}" = run ] && [ "${MIX_GPU:-}" = metal ]; then
    [ "${2:-}" = --execute ] && [ -n "${3:-}" ] || {
        echo "MIX_PREWARM=1 expects run --execute <game executable>" >&2
        exit 2
    }
    unset MIXVI_PREWARM_ACTIVE
    if [ "${MIX_GAME_MODE:-1}" = 1 ] && [ "${MIX_PREWARM_IN_APP:-1}" != 0 ] &&
        grep -q '^# SUPPORTS_INLINE_PREWARM$' tools/macos/run-game-mode.sh 2>/dev/null; then
        export MIXVI_PREWARM_ACTIVE=1
        export MIXVI_PREWARM_SCRIPT="$ROOT/tools/macos/prewarm-metal.sh"
        export MIXVI_PREWARM_TITLE="$3"
    elif [ "${MIX_PREWARM_REBUILD:-0}" = 1 ]; then
        prepared_cache=$(sh tools/macos/prewarm-metal.sh "$WINE" "$exe" "$3")
        case "$prepared_cache" in
            /*) ;;
            *) echo 'Metal prewarm did not return a prepared cache directory' >&2; exit 1 ;;
        esac
        export MIX_METAL_CACHE="$prepared_cache"
        export MIX_SHADER_CACHE_DIR="Z:$prepared_cache/shaders"
    else
        sh tools/macos/prewarm-metal.sh "$WINE" "$exe" "$3"
    fi
fi
# Preparation can still populate the archive. Freeze it for the measured run.
if [ "${1:-}" = run ] && [ "${MIX_PLAYBOOK_BENCH:-0}" = 1 ]; then
    export MIX_METAL_ARCHIVE_READ_ONLY=1
fi
if [ "${1:-}" = run ] && [ "${MIX_METAL_HUD:-0}" = 1 ]; then
    export MTL_HUD_ENABLED=1
    # Keep a single overlay. This presentation setting applies after prewarm.
    export MIX_METAL_FPS_OVERLAY=0
fi
if [ "${1:-}" = run ] && [ "${MIX_GPU:-}" = metal ] && [ "${MIX_GAME_MODE:-1}" = 1 ]; then
    exec /bin/bash tools/macos/run-game-mode.sh "$WINE" "$target_dir/mixVI.app" "$exe" "$@"
fi
exec "$WINE" "$exe" "$@"
