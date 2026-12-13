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

## Changes and coverage

| Playbook item | Trial behavior and limits |
|---|---|
| pat-residency-cliff | MIX_METAL_CLAMP_BUDGET=1 caps the wrap eviction threshold at 80% of the recommended working set, preserving tighter limits. It cannot bound all Metal allocations. MIX_METAL_CB_RESIDENCY=1 attaches all 32 existing shards per primary command buffer. Shader validation keeps queue attachment. This does not select a smaller working set per draw. |
| pat-bvh-lanes | MIX_BVH_BRANCH_TYPES=1 now guards the first node read for types 6 and 7 as well as branching the intersection. Header probes retain their reads. A new cache key separates this translation. |
| pat-watch-compaction | MIX_NMT_PAGES=1 uses existing copy and view tracking reductions. The launcher rejects heaps in this profile. Tracked::drop already removes holders. Verify alias lifetime and lock growth on a long drive. |
| pat-wave64-halves | MIX_HALVES_ORDER=1 enables existing cross-half ordering. No global barrier removal. |
| pat-chip-msc-flags | MIX_METAL_BOUNDS=1 and MIX_METAL_IR_NO_BOUNDS=0 keep bounds checks. The converter already omits 0x100. |
| pat-msc-serial-and-balanced-prewarm | MIX_MSC_SERIAL=1 serializes converter misses through reflection and destruction. The disk cache tag includes converter path hash, size and modification time. Existing prewarm policy stays in place. |
| pat-bcpack-bc7-shift | mix_formats/src/bcpack.rs already reads all 32 words directly after the widths. No decoder or cache change needed. |
| pat-shared-tdp-passive-sync | WINEMSYNC already defaults to 1. Restart Wine when changing it. |

## Pending work

* pat-minimal-tex-usage is partial. The texture cache requests format views
  and reserves writes for possible aliases. Prove an upgrade preserves every
  mip and bound alias before removing those flags.
* pat-icb-indirect needs density measurements, indexed bounds tests and a
  direct fallback. No new ICB path is enabled.
* pat-console-insn-prepatch remains open. The loader has trap handlers and
  CLZERO loop handling. A general prepass needs instruction-boundary tests.
* pat-native-f16-mvk targets a different backend. Keep MIX_F16_HOST separate
  until precision and performance are measured. PS5, MoltenVK, native AOT
  and the playbook's hypotheses are outside this profile.
* Keep async residency, blanket compute ordering changes, blind eviction,
  heap unwatching and unverified readback/polling combinations out of trials.
  Check the upstream routing table, errata and exclusions before new work.

## Validation on Apple Silicon

Run the Metal reference test again for the guarded shader.

```sh
sh tools/macos/test-wine.sh -p mix_gpu --lib bvh_node_type_branches_match_the_cpu_reference_on_metal -- --nocapture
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
Record GPU MHz and wired RAM separately with Instruments and vm_stat.
Check nonzero pass timing with MIX_METAL_PASS_TIMING=1 in a separate
diagnostic run before changing pass lists. Compare lighting, foliage,
textures and RT on a one-hour drive. Stop on faults or picture differences.
A profile comparison cannot attribute a gain to one switch. Repeat with
one variable changed before promoting any default.
