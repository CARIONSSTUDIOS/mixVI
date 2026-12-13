# MetalWatch v3.7 on mixVI

This branch tests a subset of the [December 13 playbook](https://metalwatch-vi.github.io/playbook/).
The target is the Xbox runtime on Wine with direct Metal. The baseline is
`dev` at fccfd776. No Apple Silicon measurement has been made for this branch.
The standard launcher keeps its measured defaults. To try the profile after
the usual Mac setup, use the same flags for preparation and play.

```sh
export MIX_PLAYBOOK=1
tools/macos/play-main-mac.sh --prepare "$EXE" --console series-s
tools/macos/play-main-mac.sh "$EXE" --console series-s
```

Unset MIX_PLAYBOOK to return to the normal profile. Explicit individual
settings take precedence. Rebuild prepared caches separately for each arm
if changing shader options. Keep game material, captures and logs outside git.

The indirect stream uses bridge ABI 32. Rebuild the Windows runtime and
Metal bridge together. The normal launcher checks the bridge build receipt.
Remove any explicit path to an older bridge before testing.

## Changes and coverage

| Playbook item | Trial behavior and limits |
|---|---|
| pat-residency-cliff | MIX_METAL_CLAMP_BUDGET=1 caps the wrap eviction threshold at 80% of the recommended working set, preserving tighter limits. It cannot bound all Metal allocations. MIX_METAL_CB_RESIDENCY=1 attaches all 32 existing shards per primary command buffer. Shader validation keeps queue attachment. This does not select a smaller working set per draw. |
| pat-writable-tex-and-mtl4-sparse, trap-depth-mtlheap | MIX_METAL_DEDICATED_WRITES=1 gives private render targets (including depth) and shader-writable textures dedicated allocations. Explicit transient aliases retain the recycling pool. Check allocation counts and wired memory for regressions. No Metal 4 sparse remapping changes. |
| pat-neonframes-stutter-16gb, err-kk-wa8-rosetta-heap | MIX_METAL_TIGHT_HEAPS=1 uses 8 MiB shared heaps on hosts with up to 18 GiB. Larger eligible sections stay whole. Texture heap sizes round up to 16 KiB. |
| pat-minimal-tex-usage | MIX_METAL_MINIMAL_USAGE=1 uses the scaler's required output flags plus shader read. Typed null SRVs use separate read-only storage from null UAVs. Neither needs format views. Ambiguous fallback slots retain write access. |
| guest-placed-view-padding | MIX_PLACED_VIEW_PADDING=1 clears unused resource and SRV/UAV words before lookup. Explicit placed-view creation refreshes a Metal slot even if its key matches. Array LOD clamps, UAV counters and addresses stay intact. |
| pat-icb-indirect, err-kk-wa13-14-oob-nan | MIX_METAL_INDIRECT_BOUNDS=1 validates argument and count ranges against guest buffer sizes. The GPU zeros out-of-view indexed records before drawing or charging the work budget, including geometry emulation. This guard runs on the existing indirect path. |
| pat-console-insn-prepatch | The known-build loader already translates wait sites and clear loops before execution unless MIX_NATIVE_WAITS or MIX_NATIVE_CLEAR_LOOPS is disabled. The trap handler remains a fallback. |
| pat-bvh-lanes | MIX_BVH_BRANCH_TYPES=1 now guards the first node read for types 6 and 7 as well as branching the intersection. Header probes retain their reads. A new cache key separates this translation. |
| pat-watch-compaction | MIX_NMT_PAGES=1 uses existing copy and view tracking reductions. The launcher rejects heaps in this profile. Tracked::drop already removes holders. Verify alias lifetime and lock growth on a long drive. |
| pat-wave64-halves | MIX_HALVES_ORDER=1 enables existing cross-half ordering. No global barrier removal. |
| pat-chip-msc-flags | MIX_METAL_BOUNDS=1 and MIX_METAL_IR_NO_BOUNDS=0 keep bounds checks. The converter already omits 0x100. |
| pat-msc-serial-and-balanced-prewarm | MIX_MSC_SERIAL=1 serializes converter misses through reflection and destruction. The disk cache tag includes converter path hash, size and modification time. Existing prewarm policy stays in place. |
| pat-bcpack-bc7-shift | mix_formats/src/bcpack.rs already reads all 32 words directly after the widths. No decoder or cache change needed. |
| pat-shared-tdp-passive-sync | WINEMSYNC already defaults to 1. Restart Wine when changing it. |

## Pending work

* With MIX_METAL_MINIMAL_USAGE=1, BC textures omit PixelFormatView because
  the cache permits only identical formats and linear/sRGB twins. Committed
  2D color targets without UAV access omit ShaderWrite when storage matches.
  Partial and exact integer clears use a writable tile up to 256×256 per
  format per segment, blitted into the selected mip, slices and rectangles.
  No bound handle is replaced. Placed aliases, packed conversions and volumes
  retain their existing write policy. Uncompressed reinterpretations keep
  PixelFormatView. Validate the two minimal_usage tests on Metal with both
  switch values before comparing GPU times and wired memory.
* pat-icb-indirect needs density measurements, indexed bounds tests and a
  direct fallback. No new ICB path is enabled.
* A general console instruction prepass beyond the known sites still needs
  instruction-boundary tests. Avoid raw byte scans.
* pat-native-f16-mvk targets a different backend. Keep MIX_F16_HOST separate
  until precision and performance are measured. PS5, MoltenVK, native AOT
  and the playbook's hypotheses are outside this profile.
* Keep async residency, blanket compute ordering changes, blind eviction,
  heap unwatching and unverified readback/polling combinations out of trials.
  Check the upstream routing table, errata and exclusions before new work.

## Validation on Apple Silicon

Run the Metal reference tests on the matching bridge. The indexed test
compares draws with and without a shorter guest view inside a larger wrap.

```sh
sh tools/macos/test-wine.sh -p mix_gpu --lib bvh_node_type_branches_match_the_cpu_reference_on_metal -- --nocapture
sh tools/macos/test-wine.sh -p mix_gpu --lib indirect_draws_run_their_records_up_to_the_count -- --nocapture
MIX_METAL_MINIMAL_USAGE=0 sh tools/macos/test-wine.sh -p mix_gpu --lib minimal_usage -- --nocapture
MIX_METAL_MINIMAL_USAGE=1 sh tools/macos/test-wine.sh -p mix_gpu --lib minimal_usage -- --nocapture
MIX_METAL_MINIMAL_USAGE=1 sh tools/macos/test-wine.sh -p mix_gpu --lib null_views_name_a_texture_of_their_type_and_kind -- --nocapture
python3 tools/macos/bench/playbook.py --start "$T0" "$EXE"
```

Set T0 to the calibrated start second after GameInputCreate for a settled
five-second report before the idle camera change. This is a log clock,
so loading time matters. Keep the app foregrounded, use the same camera
and RT settings, and run fixed-camera loops separately. The runner warms
both arms, then runs A/B/B/A with frame generation disabled, a requested
two-thirds scale and binary archives read-only during play. It checks the
reported render request and drawable, commit, OS and chip. Verify actual
internal pixel dimensions independently if the title overrides the request.
The parser requires one report, exact samples spanning 5 s ±250 ms, positive
GPU busy time, zero reported pipeline waits and no GPU errors.

Inspect p50/p95/p99, CPU encode and GPU busy times in the JSON output.
The bench runner samples system wired RAM about once a second in wired.tsv.
The JSON reports the peak during the selected frame report. Missing samples
or a missing populated read-only archive invalidate the trial. Record GPU MHz
separately with Instruments. System wired memory includes other processes.
Check nonzero pass timing with MIX_METAL_PASS_TIMING=1 in a separate
diagnostic run before changing pass lists. Compare lighting, foliage,
textures and RT on a one-hour drive. Stop on faults or picture differences.
A profile comparison cannot attribute a gain to one switch. Repeat with
one variable changed before promoting any default.
