#!/bin/sh
# Builds Mix for Windows (gnullvm) on macOS and runs its tests under Wine.
# Usage: tools/macos/test-wine.sh [cargo test arguments]
# WINE names the wine binary. Cargo splits the runner on spaces, so the
# runner is a wrapper script in a temporary folder without spaces.
set -e
cd "$(dirname "$0")/../.."
ROOT="$PWD"
# Homebrew's rustup is keg-only, so another cargo, such as Homebrew's rust,
# can come first on PATH. That one has no gnullvm standard library, and the
# first build below fails. mix.sh puts rustup first in the same way.
export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
# Unset, WINE is this checkout's own Wine (setup.sh builds it into
# target/wine-cx), else the one behind the space-free link in the cache
# folder (a checkout of its own that ran setup, such as a worktree's main
# checkout), else a wine on PATH. The link names whichever checkout ran
# setup last, a fleet task's too, so this checkout's own comes first.
#
# The cache folder is `mix-macos` since the rename. A Mac set up before it
# still has `victory-macos` and no `mix-macos`, so that is looked in second;
# one `ln -s mix-macos victory-macos` (or moving the folder) makes every
# script here find it and this fallback unnecessary.
if [ -z "${WINE:-}" ]; then
    for wine in "$ROOT/target/wine-cx/bin/wine" \
                "$HOME/Library/Caches/mix-macos/target/wine-cx/bin/wine" \
                "$HOME/Library/Caches/victory-macos/target/wine-cx/bin/wine"; do
        [ -x "$wine" ] && { WINE="$wine"; break; }
    done
fi
WINE="${WINE:-$(command -v wine || true)}"
[ -x "$WINE" ] || { echo "set WINE to a wine binary" >&2; exit 1; }
# A symlink to CrossOver's wineloader bypasses its wrapper. Without
# CX_ROOT it falls back to vkd3d, which cannot run the DXIL fixtures.
if [ -z "${CX_ROOT:-}" ]; then
    loader="$(realpath "$WINE")"
    root="${loader%/*/*}"
    if [ "${loader##*/}" = wineloader ] && [ -d "$root/lib64/apple_gptk" ]; then
        export CX_ROOT="$root"
    fi
fi
TARGET=x86_64-pc-windows-gnullvm
mkdir -p target/macos
# A wrapper rather than a symlink: some Wine builds find their loader next
# to the path they were started from.
RUNNER_DIR="$(mktemp -d /tmp/mix-wine.XXXXXX)"
LINK="$RUNNER_DIR/wine"
trap 'rm -f "$LINK" && rmdir "$RUNNER_DIR" || true' EXIT
printf '#!/bin/sh\nexec "%s" "$@"\n' "$WINE" > "$LINK"
chmod +x "$LINK"
export WINEPREFIX="${WINEPREFIX:-$ROOT/target/wineprefix}"
export WINEDEBUG="${WINEDEBUG:--all}"
# A new prefix would wait on hidden Mono and Gecko install prompts, and the
# tests need neither. Wine's crash dialog is turned off for the same reason.
export WINEDLLOVERRIDES="mscoree,mshtml=;winedbg.exe=d${WINEDLLOVERRIDES:+;$WINEDLLOVERRIDES}"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUNNER="$LINK"
cargo build --quiet --manifest-path tests/fixtures/hle-probe/Cargo.toml \
    --target-dir target/fixtures --target "$TARGET"
MIX_HLE_PROBE="Z:$(printf '%s' "$ROOT" | tr / '\\')\\target\\fixtures\\$TARGET\\debug\\hle_probe.dll"
export MIX_HLE_PROBE
# Tests must not inherit the game launchers' defaults: MIX_NULL_PAGE=1
# (a launcher default since 28 Nov) and MIX_POINTER_PAGES change what the
# memory tests expect, and memory::tests fail under them.
unset MIX_NULL_PAGE MIX_POINTER_PAGES
# With the bridge on the paths the tests can convert DXIL to Metal IR, which is
# what the shader tests need: give them the converter the game's launcher gives
# itself (play-main-mac.sh). Without it every one of those tests fails in
# `compute_pipeline` instead of running. It is only looked for when the bridge
# is there: with no bridge the tests still print SKIPPED and pass.
have_bridge=0
if [ -n "${MIX_METAL_DLL:-}" ]; then
    [ -f "$MIX_METAL_DLL" ] && have_bridge=1
    case "$MIX_METAL_DLL" in
        [Zz]:*)
            bridge_path=$(printf '%s' "${MIX_METAL_DLL#??}" | tr '\\' /)
            if [ -f "$bridge_path" ]; then have_bridge=1; fi
            ;;
    esac
fi
if [ "$have_bridge" = 1 ] && [ -z "${MIX_MSC_LIB:-}" ]; then
    for wine_root in "$ROOT/target/wine-cx" \
                     "$HOME/Library/Caches/mix-macos/target/wine-cx" \
                     "$HOME/Library/Caches/victory-macos/target/wine-cx"; do
        converter="$wine_root/lib/external/D3DMetal.framework/Versions/A/Resources/libmetalirconverter.dylib"
        if [ -f "$converter" ]; then
            export MIX_MSC_LIB="$converter"
            break
        fi
    done
fi
cargo test --target "$TARGET" "$@"
