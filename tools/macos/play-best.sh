#!/bin/sh
# Starts the game with the settings that measured 29.4-29.9 fps median on the
# opening route (M5 Pro, 24 GB, 2026-12-07; see docs/reproduce-mixvi.md,
# "Reproduce the 29 fps build"). Usage: tools/macos/play-best.sh <the game's executable>
# Any switch you set yourself before running this wins.
d() { eval "[ -n \"\${$1+x}\" ]" || export "$1=$2"; }
d VICTORY_LARP_MIPS_LINGER 1        # replaced larp textures stay until the new one is shown
d VICTORY_LARP_MIPS_IN_PLACE 1      # larp textures grow in place
d VICTORY_LARP_MIPS_CHAIN_CAP 0     # ...holding only the levels that arrived
d VICTORY_GPU_RO_SKIP 1             # GPU-read-only memory left out of write tracking
d VICTORY_SAMPLE_MASK 1             # the console's quad sample mask (ghosting)
d VICTORY_THREAD_QOS 1              # macOS thread classes (needs tools/macos/thread-qos.sh built)
d VICTORY_METAL_KEEP_STALE 1        # a slot keeps its last picture instead of black
d VICTORY_METAL_UPLOAD_MB 32        # per-frame texture upload budget
d VICTORY_METAL_EARLY_COMMIT 1      # the GPU starts on a frame before it is fully encoded
d VICTORY_METAL_TEXTURE_CACHE_MB 6144
d VICTORY_METAL_TEXTURE_LOW_KB 1024
d VICTORY_METAL_TEXTURE_FULL_PCT 75
d VICTORY_METAL_FIGURE_TEXTURES 1   # character shaders get their own texture indices
d VICTORY_DOF_SKIP 0                # keep the title's depth of field
d VICTORY_EXPOSURE_REALTIME 0
d VICTORY_HAIR_FIX 1
d VICTORY_METAL_STANDIN_FIX 1       # missing copies are asked again, at a bounded rate
d VICTORY_METAL_ASYNC_UPLOAD 1      # texture uploads off the frame's thread
exec "$(dirname "$0")/play-main-mac.sh" "$@" --console series-s
