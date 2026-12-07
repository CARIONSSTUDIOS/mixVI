# The open world's software ray tracing: where the GPU time goes

This is a plan. No implementation is in it. Nothing here was run against the
game (runs were held); every number comes from logs of runs that already
happened, plus the code.

The question it answers: with the bench profile (software BVH on, no ray pass
skipped), the open world was seen at 2,300 ms of GPU a frame and 0.4 fps. Where
does that go, and what is worth doing about it?

## The headline

**2,300 ms is not the steady-state cost of the software ray-tracing path.** The
two runs that measured it with per-program timings say the path costs the same
in the open world as in the prison:

| run | scene | profile | fps | frame p50 | GPU ms | `CS_RaytracingResolve` | per dispatch |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| `n-a` | prison | RT on | 24.8 (run median) | 40.3 ms | 30-52 ms | 5.5-12.5 ms, 230-790 calls | 8-16 µs |
| `n-ow` | open world | RT on | 17-27 (5 s windows) | 54.5 ms of CPU | 28-50 ms | 6.0-8.4 ms, 713-923 calls | 8.5 µs |
| `show-ow` | open world | RT on | 1.86 (run median) | 538 ms | 25 ms, then 2,100 ms | not measured | - |

`n-ow` ran the open world, the builder running, no ray pass skipped, ambient
off, at 17-27 fps. Its screenshots are black (geometry missing), which is the
separate open-world bug, but the ray-tracing machinery was working and cheap.

So "the software BVH does not scale to the open world's geometry" is not
supported by the two runs that were made to test it. What `show-ow` shows is a
70-second state, in one run, in which the whole frame's GPU work became ~50
times more expensive, and which then ended by itself.

## The cost model of one open-world frame, on this path

Everything below is `n-ow` at 44.8 ms of GPU a frame (and `n-a` in the prison
at 37 ms; the shape is the same).

Per frame:

- 58-64 command buffers, cut into 12-13 pieces of ~223 segments (`metal cb cuts
  a frame` lines), which the GPU runs as 55-68 busy intervals.
- ~1,370-1,460 dispatches, 160-380 draws.
- ~1,060-1,165 distinct programs contribute GPU time. The top 15 are 32-35 %
  of it; the rest is a long tail where no program reaches 1 ms.
- `unattributed_ms` 1.2 ms.

The programs that are the ray tracing:

| program | GPU ms | calls a frame | µs a call |
| --- | ---: | ---: | ---: |
| `CS_RaytracingResolve` (the tree walk) | 7.81 | 913 | 8.5 |
| `CS_ClearShaderBins` | 0.46 | 7 | 66 |
| `CS_ClearRayBins` | 0.39 | 4 | 98 |
| `CS_ClearRayCounts` | 0.39 | 4 | 98 |
| `CS_GenerateRayBinOffsets` | 0.39 | 4 | 98 |
| `CS_GenerateRayBins` | 0.37 | 3 | 123 |
| `CS_RayBudgeting_Accumulate` | 0.37 | 3 | 123 |
| `CS_RayBudgeting_Cull_RayBinning` | 0.37 | 3 | 123 |
| `CS_RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar` | 0.37 | 3 | 123 |

The title bins rays and dispatches the resolve once per bin: ~900 dispatches a
frame for one program, with 258 pipeline variants live.

The builder (`XboxBvhBuilder.dll`, 53 compute programs) is in the long tail and
is not separated by name in the logs. Differencing `n-a` across the frame the
builder starts (3.95 → 30.96 ms, resolve 6.58 of it) puts it at roughly
15-20 ms a frame, i.e. **the build is more expensive than the walk** — the
opposite of where the "software traversal" work has been aimed.

The trees the walk reads, from the named pages (`list/metal_bvh.rs:9-10`, roots
at dword offsets 8, 24 and 48 of table 1):

- 172,736 / 176,128 / 180,544 bytes -> ~2,700-2,820 records of 64 bytes.
- 422,784 / 446,976 / 548,096 bytes -> ~6,600-8,560 records.
- 320 bytes -> 5 records.

The sizes change frame to frame (172,736 → 172,864 → 172,608 in `show-ow`), so
the structure is written again every frame.

What one node test costs, from the instruction census of the shader round
(`gpucost/report5.md`, ray-tracing class, 8 containers, one occurrence each):

- one `image_bvh64_intersect_ray` expands to **628.8 DXIL instructions**
  (818.4 before `VICTORY_SHADER_CLEAN`).
- It is one ray against one node. The title's own loop calls it once per node
  it visits, so per-visited-node is the unit of the walk's cost.
- Of those instructions, from the code: the four-box slab test including the
  NaN/plane selects (`lower/bvh.rs:413-494`) is the largest part, the triangle
  test (`:496-645`) the second, the node's loads and the title-memory page
  lookup (`:355-411`, `lower.rs:5570-5786`) the third.
- Both the box test and the triangle test are computed for **every** node and
  the result is selected (`:244-245`) — so a triangle node pays for four boxes
  and a box node pays for a triangle.

## The 2,300 ms window, measured

`show-ow`, frames 1914 → 2003 (about 70 s of wall clock):

- Before: GPU 23-32 ms a frame, and the frame was **CPU-bound**: present
  interval p50 522 ms with 25 ms of GPU busy. (In `n-ow` the same page reads
  54 ms, with the GPU at 45 ms, so the two are balanced there.)
- Frame 1919-1921: `metal named screen-probe BVH pages` for the three trees.
- Same second: 12 `[metal-shaderconverter] Warning: Undefined: Shader might
  rely on forward progress/persistent thread` lines — the first compilations of
  those programs' Metal libraries.
- Then, per frame: 131.7 → 284.9 → 383.4 → 525.5 → 641.3 → 567.9 → 1222.4 →
  1601.1 → 2127.5 → 2162.3 ms, longest single command buffer 220 → 1,409 ms.
- Then a plateau: 2,117-2,456 ms a frame for ~10 frames, each frame's longest
  command buffer 1.29-1.41 s. The frame's 12 pieces average ~175 ms each, so it
  is not one bad dispatch: the whole frame is ~50x slower.
- Frame 2003: back to 43.6 ms, longest buffer 6.6 ms, on its own.
- Through it the picture is black (frame 1934) then an interior that is 90 %
  garbage (frame 1990, GPU 920.1 ms).
- No lost submissions, no `gpu_intervals_lost`, no builder trip.

The growth over ten frames and the sudden recovery look like the title's own
ray budgeting (`CS_RayBudgeting_*`, `CS_GenerateRayBins`) throttling down until
the cost collapses, not like a fixed extra cost.

## Ranked fixes

### 1. Compute only the path a node's type asks for, and take the NaN chain out of the slab test

- Where: `crates/victory-shader/src/emit/lower/bvh.rs:244-245` (guard the box
  and triangle tests, one per node type); `:413-494` (the slab test's per-axis
  NaN/plane selects); `crates/victory-shader/src/emit/bitcode/opt.rs` (loop
  invariant hoisting and immutable-handle CSE, which the fork also needed).
- Why: it is the only lever on the unit of cost the walk actually pays — 629
  instructions a node.
- Saving: roughly 629 → 300-350 instructions a node (the type it is not pays
  nothing; a box node loses the whole triangle path; the slab test's 168-op
  select chain becomes multiply-add plus max/min). On the resolve's 7-8 ms that
  is ~4 ms a frame; every other program that reads title memory gains a little.
- Risk: low for the branch guard (same values, fewer of them). Medium for the
  slab test: the NaN and ray-in-plane rules are deliberate
  (`bvh.rs:1-64`) and a faster form must keep them; put it behind a switch that
  is on by default and A/B it on the prison's ray corruption. Medium for the
  `opt.rs` passes, which touch every program.
- This is `report-srt.md` item 1 (`977f78b`, `78666b3`, `2754ed6`, `cc27c4c`),
  and its final state matters: `2754ed6` removed a box16 branch that spilled.

### 2. Measure and then decide about the 64-bit image atomic lock loop

- Where: `crates/victory-gpu/src/shader_cache.rs:123` (`atomic_locks`, on
  whenever we run under Wine — and both runs print
  `VICTORY_ATOMIC_LOCK_WRITERS: ... stay out of the lock loop of 64-bit image
  atomics helpers=true keys=true`), `emit` "Atomic locks".
- Why: the code's own note records what this loop costs: a world frame 7.9 →
  2.5 s on an M2 Max, 5.29 → 0.71 s on an M4 Pro, 2.9 → 0.88 s on an M4, with
  the rounds that are already the default. Those are the same seconds as the
  window we are chasing, and a spin loop is exactly what makes
  `metal-shaderconverter` print "might rely on forward progress/persistent
  thread" — the 12 lines that appear in the frame the cost starts.
- Saving: unknown, possibly the whole 2.3 s in that state, possibly nothing.
- Risk: the locks exist because the atomics were silently dropped somewhere.
  Turning them off is an experiment (`VICTORY_ATOMIC_LOCKS=0`), not a fix: it
  must be judged on the picture.
- This is one run, and it is the cheapest thing in this document.

### 3. Hardware ray tracing (the fork's experimental backend)

- Where: `report-srt.md` §12 — hook `XboxBvhBuilder.dll`'s four exports, build
  Metal acceleration structures with `PERFORM_UPDATE` refit, rewrite the 7 ray
  programs to DXIL `RayQuery`.
- Why: it removes both halves at once — the 629-instruction node emulation and
  the per-frame full build — and it is the only fix that can take the path from
  ~25-30 ms to a few ms.
- Saving: the walk's 7-8 ms to under 1; the build's ~15-20 ms to a refit; the
  open world's 45 ms frame to the mid-30s. Plus a chance at the prison's ray
  corruption.
- Risk: high and measured — on an M4 Pro the fork saw +30-207 ms of
  `metal-shaderconverter` overhead from the candidate loops and +41 ms even with
  single-call opaque lowering, and it still has to run the software build
  (`orig()`) unless every ray program is converted. M5 Pro's RT cores are much
  faster, so it needs its own measurement per program before any port decision.

## Bugs and waste, with where they are

1. `lower/bvh.rs:244-245`: the box test and the triangle test both run for every
   node; one select throws one away. Half the instruction stream of the walk is
   work for the wrong node type.
2. `lower/bvh.rs:439-473`: the four-box slab test builds a NaN flag and two
   plane selects per axis per box before the compare, 168 instructions of the
   629, and it does this for all four children even when the first is a miss.
3. `lower/bvh.rs:461-481`: the four children are sorted by distance with a
   15-select network even when none or one is a hit. The title's loop then walks
   them in order; ordering three misses is waste.
4. `lower.rs:5570-5786`: every node read does its own title-memory page lookup
   (a page-table load, the entry pair, a heap handle). A node is 64-128 bytes
   and 64-byte aligned, so it never crosses a page, yet the whole lookup chain
   is rebuilt per node — three or four loads of the 629 instructions. It cannot
   be hoisted per ray (each node has its own page), but the entry's address
   arithmetic and the null compare can be shared.
5. `pipeline/builder.rs:263` `runs()`: the decision is once per frame, which is
   right, but the result is that the whole structure is rebuilt every frame: the
   named tree sizes change frame to frame (see above). Nothing reuses unchanged
   geometry across frames. The console expects a refit; we never ask for one
   because the DLL decides, and its exports are what fix 3 hooks.
6. Not a bug, but the model: the frame carries ~1,400 dispatches and ~1,060
   programs. Any fixed per-dispatch cost is multiplied by all of them; that is
   what the `encfence` and inline-copy work is for.

## What one run settles

One open-world run, the bench profile, plus:

- `VICTORY_GPU_PASS_STATS=1` and `VICTORY_METAL_PROFILE_LABELS=1` — per-program
  and per-encoder GPU time (this is what `n-ow` already did successfully).
- `VICTORY_ATOMIC_LOCKS=0` in a second run of the same save and the same input
  script, to answer fix 2.

Checks, in this order:

1. `metal frame summary ... gpu_ms=... gpu_longest_ms=...` — is the longest
   single command buffer back under 10 ms, or is it 1.3 s again?
2. `VICTORY_GPU_PASS_STATS: program rank=1 program=CS_RaytracingResolve ...
   gpu_ms=... calls=...` — in the bad state this is the line that names it. In
   `n-ow` it reads 6.0-8.4 ms over 713-923 calls; a few hundred ms over ~900
   calls means the walk itself; a few hundred ms over ~9,000 calls means the
   title asked for ten times the rays.
3. If the spike is back and the lock run is flat, fix 2 is the answer; if both
   runs spike and the resolve is the program, fix 1 is the answer.

Nothing in the logs gives the number of rays, the number of node visits, or the
thread-group counts of the ray dispatches. A three-line log of the last of those
(dispatch, group counts, group size, for the ray programs) would turn the walk's
cost from "8.5 µs a dispatch" into "X node tests a dispatch", which is what a
saving has to be argued in.

## Acceptance, when someone implements this

- Test-first, per the house rules: a test that fails on the old code. For the
  branch guard, a translation test that counts the box-test instruction class in
  a program whose node type is a triangle; for the slab test, the existing
  edge cases (ray in a plane, NaN extent, zero-area triangle) must keep their
  answers.
- `cargo test -p victory-shader --lib`, the Windows-target clippy for that
  crate, `cargo xtask policy`.
- A switch that is on by default plus one that turns it off, and the two runs
  that compare them.
- The picture: the prison route first (its ray corruption is the reference), then
  the open world.
