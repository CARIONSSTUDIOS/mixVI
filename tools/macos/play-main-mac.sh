#!/bin/sh
# Starts the game with the settings main-mac is measured with (see README.md).
# Usage: tools/macos/play-main-mac.sh <the game's executable> [more victory arguments]
# To warm the same settings before a run: --prebuild <shader pack> [--jobs N]
# Set VICTORY_PREWARM=1 to require a prepared native Metal cache before play.
# Any switch you set yourself before running this wins over the defaults below.
prebuild=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --prebuild) prebuild=1; shift ;;
    --log-window) export VICTORY_LOG_WINDOW=1; shift ;;
    *) break ;;
  esac
done
[ -n "${1:-}" ] || { echo "usage: $0 <game executable> [run options] or $0 --prebuild <shader pack> [translate options]" >&2; exit 2; }
input="$1"; shift
d() { eval "[ -n \"\${$1+x}\" ]" || export "$1=$2"; }

# Reproduce the native Series S rendering and residency settings used in the
# bounded MIXVI replays. Prebuild and play take the same defaults here.
if [ "${VICTORY_MIXVI_PROFILE:-0}" = 1 ]; then
  d VICTORY_GPU metal
  d VICTORY_DIAGNOSTICS 1
  d VICTORY_PREWARM 1
  d VICTORY_PREWARM_REBUILD 0
  d VICTORY_OUTPUT 1280x720
  d VICTORY_UI_SIZE 1280x720
  d VICTORY_RENDER_SCALE 0.833334
  d VICTORY_METAL_SHADOW_LOCKSTEP 0
  d VICTORY_BVH_BUILDER 1
  d VICTORY_BVH_MISS 0
  d VICTORY_AMBIENT 0
  d VICTORY_ALPHA_LIGHT 1
  d VICTORY_RAY_SKIP 0
  d VICTORY_CROSS_PAGE_READS 1
  d VICTORY_METAL_NAME_BUFFER_RANGES 1
  d VICTORY_METAL_NAME_BVH_ROOT_PAGES 1
  d VICTORY_METAL_BVH_ROOT_VIEWS 1
  d VICTORY_METAL_FIGURE_TEXTURES 1
  d VICTORY_METAL_BAKE_SOURCES 0
  d VICTORY_METAL_KEEP_LINEAR_PARENTS 1
  d VICTORY_METAL_SCALED_MIP_COPIES 1
  d VICTORY_METAL_FULL_BAKE_COPIES 1
  d VICTORY_METAL_TEXCACHE 0
  d VICTORY_METAL_SPARSE_TEXTURE_SUM 1
  d VICTORY_METAL_ZERO_UNINITIALIZED_MIPS 1
  d VICTORY_METAL_CLEAR_UNMAPPED_MIPS 1
  d VICTORY_METAL_REPORTED_TEXTURE_WRITES 1
  d VICTORY_METAL_WRAP_IDLE_FRAMES 64
  d VICTORY_METAL_MERGE_TEXTURE_UPLOAD_READS 1
  d VICTORY_METAL_TRIM_IDLE_SPANS 1
  d VICTORY_METAL_RECOVER_PAGE_MISSES 1
  d VICTORY_HOST_PADS 1
  d VICTORY_ONE_PAD 1
  d VICTORY_METAL_STATS 1
  d VICTORY_METAL_PIPELINE_MISS_LOG 1
fi

# Headless: `VICTORY_HEADLESS=1` renders into an offscreen target under the
# native Metal backend, so a run needs no window on the screen, takes no
# focus and never enters fullscreen. It implies no Game Mode, which is what
# would otherwise make the window fullscreen and hold the display.
# Screenshots (`VICTORY_SHOTS=<folder>`, `VICTORY_SHOT_TIMES=60,120`) work the
# same way with or without it; both are off unless set.
if [ -n "${VICTORY_HEADLESS:-}" ] && [ "${VICTORY_HEADLESS}" != 0 ]; then
  export VICTORY_GAME_MODE=0
  echo "play-main-mac.sh: headless: offscreen present, no window, no Game Mode" >&2
fi

# Native Metal is an explicit backend choice. Load this checkout's Wine stub
# and x86_64 unix library, Apple's converter, and the external MIXVI cache;
# otherwise the game falls back to a missing bridge and misses the prebuilt
# MTLBinaryArchive even though the files are present.
if [ "${VICTORY_GPU:-}" = metal ]; then
  d VICTORY_METAL_FPS_OVERLAY 1
  d VICTORY_DOF_SKIP 0
  # The build measured at 29.4-29.9 fps median on the opening route (M5 Pro,
  # 24 GB, 2026-12-07; docs/reproduce-mixvi.md, "The 29 fps defaults").
  d VICTORY_LARP_MIPS_LINGER 1
  d VICTORY_LARP_MIPS_IN_PLACE 1
  d VICTORY_LARP_MIPS_CHAIN_CAP 0
  d VICTORY_GPU_RO_SKIP 1
  d VICTORY_SAMPLE_MASK 1
  d VICTORY_THREAD_QOS 1
  d VICTORY_METAL_KEEP_STALE 1
  d VICTORY_METAL_UPLOAD_MB 32
  d VICTORY_METAL_EARLY_COMMIT 1
  d VICTORY_HAIR_FIX 1
  d VICTORY_METAL_STANDIN_FIX 1
  d VICTORY_METAL_ASYNC_UPLOAD 1
  d VICTORY_METAL_WAVE32_MASK_JOINS 1
  d VICTORY_METAL_ORDER_COMPLETION 1
  d VICTORY_METAL_SUBMIT_RECHECK 1
  d VICTORY_METAL_CHARACTER_SOURCES 1
  d VICTORY_METAL_EXTENDED_CHARACTER_SOURCES 1
  d VICTORY_METAL_ACTIVE_HEAD_TEXTURES 1
  d VICTORY_METAL_ACTIVE_HEAD_DETAIL 1
  d VICTORY_METAL_ACTIVE_CLOTHING_TEXTURES 1
  d VICTORY_METAL_ACTIVE_BODY_TEXTURES 1
  d VICTORY_METAL_ALPHA_SOURCES 1
  d VICTORY_METAL_HISTOGRAM_SYNC 1
  script_dir="$(cd "$(dirname "$0")" && pwd)"
  repo_root="$(cd "$script_dir/../.." && pwd)"
  metal_root="${VICTORY_METAL_BRIDGE_DIR:-$repo_root/target/metal}"
  metal_dll="$metal_root/x86_64-windows/victory_metal.dll"
  metal_so="$metal_root/x86_64-unix/victory_metal.so"
  if [ -z "${VICTORY_METAL_DLL:-}" ]; then
    if [ ! -f "$metal_dll" ] || [ ! -f "$metal_so" ]; then
      echo "play-main-mac.sh: native Metal bridge is missing; build it with: sh tools/macos/metal-bridge.sh target/metal tools/macos/gnullvm-cc.sh" >&2
      exit 1
    fi
    windows_dll="$(printf '%s' "$metal_dll" | sed 's,/,\\,g')"
    export VICTORY_METAL_DLL="Z:${windows_dll}"
  fi
  # VICTORY_THREAD_QOS asks for a class through this library; the switch
  # reports itself and does nothing without it, so it is optional.
  qos_dll="$metal_root/x86_64-windows/victory_thread.dll"
  qos_so="$metal_root/x86_64-unix/victory_thread.so"
  if [ -z "${VICTORY_THREAD_QOS_DLL:-}" ] && [ -f "$qos_dll" ] && [ -f "$qos_so" ]; then
    windows_dll="$(printf '%s' "$qos_dll" | sed 's,/,\\,g')"
    export VICTORY_THREAD_QOS_DLL="Z:${windows_dll}"
  fi
  export WINEDLLPATH="$metal_root${WINEDLLPATH:+:$WINEDLLPATH}"
  if [ -z "${VICTORY_MSC_LIB:-}" ]; then
    for wine_root in "$repo_root/target/wine-cx" "$HOME/Library/Caches/victory-macos/target/wine-cx"; do
      converter="$wine_root/lib/external/D3DMetal.framework/Versions/A/Resources/libmetalirconverter.dylib"
      if [ -f "$converter" ]; then
        export VICTORY_MSC_LIB="$converter"
        break
      fi
    done
  fi
  if [ -z "${VICTORY_MSC_LIB:-}" ] || [ ! -f "$VICTORY_MSC_LIB" ]; then
    echo "play-main-mac.sh: native Metal needs Apple's libmetalirconverter.dylib; set VICTORY_MSC_LIB to its path" >&2
    exit 1
  fi
  d VICTORY_METAL_CACHE "$HOME/Library/Caches/MIXVI/Radicle"
  # Finished DirectStorage reads kept on the internal SSD and served from
  # there the next time (from larp; docs/reproduce-mixvi.md): 96% of a
  # replayed route's requests, the read stage 8.47 -> 0.25 busy-s per s
  # (16 GB M4, 6 December). Only with room for it: 24 GB free, or a store
  # already made. VICTORY_DSTORAGE_STORE= turns it off.
  dstorage_store="$HOME/Library/Caches/MIXVI/dstorage-store"
  free_kb="$(df -k "$HOME" 2>/dev/null | awk 'NR == 2 { print $4 }')"
  if [ -d "$dstorage_store" ] || [ "${free_kb:-0}" -ge 25165824 ]; then
    d VICTORY_DSTORAGE_STORE "Z:$(printf '%s' "$dstorage_store" | sed 's,/,\\,g')"
    # One replayed route fills about 14 GB; with room, 32 GB holds two or
    # more before the store starts over (95% full at a start).
    [ "${free_kb:-0}" -lt 41943040 ] || d VICTORY_DSTORAGE_STORE_GB 32
  fi
  # larp's code patches, when a table was written from a larp source with
  # tools/macos/larp-code-patches.py (it holds the title's code, so it stays
  # outside the repository).
  code_patches="$HOME/Library/Caches/MIXVI/larp/code-patches.txt"
  if [ -f "$code_patches" ]; then
    d VICTORY_CODE_PATCHES "Z:$(printf '%s' "$code_patches" | sed 's,/,\\,g')"
  fi
  # The shader converter without bounds checks or globally coherent views
  # (tools/macos/metal-bridge.sh): two opening replays on a 16 GB M4 cut
  # GPU time in the late prologue by 12% and 19% with no GPU errors and no
  # visible difference (docs/reproduce-mixvi.md). Their own cache folder.
  d VICTORY_METAL_IR_NO_BOUNDS 1
  d VICTORY_METAL_IR_NOT_COHERENT 1
  # larp's streamed-texture system (docs/reproduce-mixvi.md): on whenever the
  # table of the title's mip functions was written from a larp source with
  # tools/macos/larp-mips-table.py (it holds the title's code, so it stays
  # outside the repository). The build reads it (crates/victory-game/build.rs).
  mips_table="$HOME/Library/Caches/MIXVI/larp/mips-table.rs"
  if [ -f "$mips_table" ]; then
    export VICTORY_LARP_MIPS_TABLE="${VICTORY_LARP_MIPS_TABLE-$mips_table}"
    d VICTORY_LARP_MIPS 1
    # And larp's allocator in place of the title's stream pager, with its
    # table (tools/macos/larp-pager-table.py): the title's stream pool is no
    # longer mapped whole (docs/reproduce-mixvi.md).
    pager_table="$HOME/Library/Caches/MIXVI/larp/pager-table.rs"
    [ ! -f "$pager_table" ] || export VICTORY_LARP_PAGER_TABLE="${VICTORY_LARP_PAGER_TABLE-$pager_table}"
  fi
  # larp's rain height-range fix, with its table
  # (tools/macos/larp-rain-table.py): the rain height map reads the range
  # its depth was drawn with, so the ground fog no longer jumps for a frame
  # (docs/reproduce-mixvi.md).
  rain_table="$HOME/Library/Caches/MIXVI/larp/rain-table.rs"
  [ ! -f "$rain_table" ] || export VICTORY_LARP_RAIN_TABLE="${VICTORY_LARP_RAIN_TABLE-$rain_table}"
  # Preserve full resolution for textures the frame actually samples; limit
  # speculative copies to make room for sampled textures and smaller mips.
  mac_memory_bytes="$(sysctl -n hw.memsize 2>/dev/null || echo 0)"
  if [ "$mac_memory_bytes" -lt 34359738368 ]; then
    if [ "$mac_memory_bytes" -ge 21474836480 ]; then
      # 24 GB: the cache the 29 fps build was measured with.
      d VICTORY_METAL_TEXTURE_CACHE_MB 6144
      d VICTORY_METAL_TEXTURE_LOW_KB 1024
      d VICTORY_METAL_TEXTURE_FULL_PCT 75
    else
      d VICTORY_METAL_TEXTURE_FULL_PCT 25
    fi
  fi
  # The native Metal path follows the requested 600p -> 1080p MetalFX target.
  d VICTORY_METALFX spatial
  d VICTORY_METALFX_OUTPUT 1920x1080
  d VICTORY_METALFX_TRACE 1
fi
d VICTORY_PATCH_MASKED all
# Match MacBox GDK's current Rosetta default: macOS 26.x cannot safely resume
# cross-page 256-bit AVX stores after a write-guard fault. Preserve an explicit
# VICTORY_FAULT_TRACKING override; enable by default only on macOS 27+.
MACOS_MAJOR="$(sw_vers -productVersion 2>/dev/null | cut -d. -f1)"
if [ "${MACOS_MAJOR:-0}" -ge 27 ] 2>/dev/null; then
  d VICTORY_FAULT_TRACKING 1
else
  d VICTORY_FAULT_TRACKING 0
fi
d VICTORY_HALVES_LOCAL 1;          d VICTORY_HALVES_SHARED_LDS 1
d VICTORY_HALVES_EXCHANGE 1;       d VICTORY_HALVES_WALK 1
d VICTORY_GUARD_LOOKUP 1;          d VICTORY_AMBIENT estimate
d VICTORY_MAPDATA_BUDGET 40;       d VICTORY_COPY_ORDER split
d VICTORY_BATCH_CLAMPS 1;          d VICTORY_UAV_SIZE_LEVEL0 07f451a14b13fecb
d VICTORY_TEXTURE_BACK 256x256f41,256x256f16,64x64f16,128x128f36
d VICTORY_HEAP_LOCKS 1;            d VICTORY_HEAP_SYNC_THREADS 4
d VICTORY_ASYNC_SUBMIT 1;          d VICTORY_ASYNC_PREWARM 1
d VICTORY_ASYNC_HEAP_SYNC 1;       d VICTORY_ASYNC_SIGNALS 1
d VICTORY_ASYNC_SETTLE_ALL 1;      d VICTORY_ALIAS_BUFFERS 1
d VICTORY_CENSUS_FAST 1;           d VICTORY_CENSUS_BATCH 1
d VICTORY_SHADER_OPT 64;           d VICTORY_AMBIENT_FLOOR 0.1
d VICTORY_PLACED_TWIN 1;           d VICTORY_AMBIENT_REFLECT_FLOOR 0.15
d VICTORY_SKIP_PIPELINES '';      d VICTORY_HALVES_WHOLE_WAVE 1
# Tuned defaults on <32 GB unified-memory Macs (18 GB M3 Pro target: sustained 15-22+ FPS):
if [ "$(sysctl -n hw.memsize 2>/dev/null || echo 0)" -lt 34359738368 ]; then
  d VICTORY_RAY_SKIP resolve,activate,shadow
  d VICTORY_OUTPUT 1280x720
  d VICTORY_UI_SIZE 1280x720
  if [ "${VICTORY_GPU:-}" = metal ]; then
    d VICTORY_RENDER_SCALE 0.833334
  else
    d VICTORY_RENDER_SCALE 0.5
  fi
fi
d VICTORY_ALPHA_LIGHT 0;          d VICTORY_RAY_SKIP activate,shadow
d VICTORY_HALVES_WHOLE_WAVE_LDS 03e3e26783a5799b,fd8393c7f4e0e3da,7168dd781ca7efb9,d2b169b82f67ec5b,edb8e66237fc38e6,049459e0c78e0d50,11276d0c8bbe180a
d VICTORY_NULL_PAGE 1
d VICTORY_METAL_BC_CASTS 1
d VICTORY_NO_DEPTH_WRITE edc1cad8ffb79bc9
d VICTORY_DSTORAGE_ORDER 1
d VICTORY_AMBIENT_SKY 0.36,0.01,0.4
d VICTORY_HEAP_SYNC_FAST 1;       d VICTORY_EXPOSURE_REALTIME 0
d VICTORY_HALVES_LDS_ROUNDS 1;     d VICTORY_PLACED_AT_ONCE keep
d VICTORY_INPUT_LATCH 1;           d VICTORY_INPUT_REFOCUS 1
d VICTORY_INPUT_WATCH 1;           d VICTORY_STICK_DEADZONE 0.15
d VICTORY_TIME_STEP_MAX 0.25;     d VICTORY_DESCRIPTOR_AS_DATA 1
d VICTORY_PAD_REARM 1;            d VICTORY_PAD_RUMBLE 0
d VICTORY_SLOT_STEPS batch;       d VICTORY_QUAD_SWAP 1
d VICTORY_VETTED_PAGES 1;         d VICTORY_WATCH_RUNS 1
d VICTORY_VIEW_INLINE all
# Presses Enter on the first screens (20, 30 and 40 s in). Set VICTORY_KEYS= to turn it off.
d VICTORY_KEYS 20:Enter,30:Enter,40:Enter
# Series S profile (--console series-s): show the world's plane, with the subtitles drawn over it.
case " $* " in
  *" series-s "*) d VICTORY_PRESENT_PLANE 0; d VICTORY_PRESENT_COMPOSITE 1; d VICTORY_CONSOLE series-s ;;
  *" series-x "*) d VICTORY_CONSOLE series-x ;;
esac
# Faster, lower resolution: VICTORY_OUTPUT=1920x1080
# Slow state (README "Optional: the wire limit"): raising the limit needs root, so only a hint,
# and only on Macs with 48 GB or more (the only size measured).
[ "$(sysctl -n hw.memsize 2>/dev/null || echo 0)" -lt 51539607552 ] ||
  [ "$(sysctl -n vm.global_user_wire_limit 2>/dev/null || echo 0)" -ge 68719476736 ] ||
  echo "play-main-mac.sh: runs may slow down partway; see README \"Optional: the wire limit\" (needs sudo)" >&2
if [ "$prebuild" = 1 ]; then
  case "$input" in
    ?:*) pack="$input" ;;
    *) [ -f "$input" ] || [ -d "$input" ] || { echo "shader pack or directory does not exist: $input" >&2; exit 1; }
       pack_dir="$(cd "$(dirname "$input")" && pwd)" || exit 1
       pack="Z:$pack_dir/$(basename "$input")" ;;
  esac
  exec "$(dirname "$0")/victory.sh" translate "$pack" --cache --pipelines "$@"
fi
exec "$(dirname "$0")/victory.sh" run --execute "$input" "$@"
