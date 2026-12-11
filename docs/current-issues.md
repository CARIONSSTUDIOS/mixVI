# MIXVI issue report

12 December 2026. This report covers the base Apple M4 with 16 GB of unified memory, CrossOver Wine 11 under Rosetta 2, native Metal, and spatial MetalFX at 1920×1080. The first playability target is a steady 15 rendered FPS with timely textures and clean motion. The next target is 20 rendered FPS. Frame generation stays enabled for playability tests, and generated frames are counted separately.

## Frame rate and pacing

| Checkpoint | Median rendered FPS | P95 present interval | Evidence |
| --- | ---: | ---: | --- |
| Opening | 14.85 | 113.4 ms | A separate short run reached 15.18 FPS with a 122.6 ms p95. |
| Arrest | 11.52 | 135.6 ms | The prison transition later in the same run stalled for 753 ms. |
| Prison cell | 12.62 | 102.9 ms | The longest gap in the cell was 360 ms. |
| Bank flashback | 3.58 | 730.4 ms | The longest gap in this bank run was 1.43 seconds. |
| Bank teller | 10.90 | 270.1 ms | A later replay reached the teller at this rate and had a 1.93-second gap in the wider bank window. |
| Bank teller with candidate-only residency | 11.33 | 122.0 ms | The wider bank window measured 10.77 FPS, with a 755.5 ms longest gap. |
| Open-world walk | 7.92–9.94 | 251.1–325.8 ms | Two windows from the same 200-second walk from an open-world save. |

The rows cover different replay windows and builds. Use them to locate slow sections. A steady 15 FPS would give a frame interval of about 66.7 ms. Each recorded p95 exceeds 100 ms. [Opening-to-bank replay](reproduce-mixvi.md#bank-replay-with-frame-generation-and-the-upload-deadline) · [Later bank timing](reproduce-mixvi.md#attachment-traffic-and-indirect-mesh-work) · [Candidate-only replay](reproduce-mixvi.md#candidate-only-buffer-residency-scan) · [Open-world timing](reproduce-mixvi.md#compare-native-and-interpolated-frames)

## Rendering and motion

| Issue | Current evidence |
| --- | --- |
| **Late or missing textures and materials** | An arrest readback found black base color on skin where streamed handles had no native texture bound. The 12 December visible diagnostic reproduced the black skin in a native capture with the compile HUD idle and zero pipeline waits in the nearby summary. A later mip-preservation trial still showed black faces. Hair, clothing and props have rendered at prison checkpoints. Faces, hair, partial shoulders, the phone display and the two characters entering the restaurant still need consistent results across cuts. Issues #34 and #154 cover missing assets and texture stutter. [Opening evidence](reproduce-mixvi.md#opening-character-pipeline-readiness) · [Mip-preservation trial](reproduce-mixvi.md#finer-reads-during-a-pending-upload) |
| **Lighting, shadows and exposure** | A dark face in the prison dayroom had nonzero base color and near-zero lighting output before compositing. At the bank, the counter and clothing were already bright in HDR before MetalFX. In the composite, 2.5% of sampled pixels had at least one RGB channel at its maximum. The contributing lights or shaders still need isolation. Ceiling lights, moving shadows, washed-out prison windows and the night-time flicker in #151 need matching captures. [Lighting readbacks](reproduce-mixvi.md#lighting-replay-after-the-five-shader-updates) |
| **Water-like warping and ghost shadows** | In the open world, a pedestrian's moving shadow and the curb broke up in the interpolated image. The same title frame's native capture showed intact edges. The moving prison guard also showed warped edges in a visible replay. Frame generation completed 11,504 extra presents with zero timing skips during that run. Clean motion with frame generation enabled remains open. [Paired captures](reproduce-mixvi.md#compare-native-and-interpolated-frames) · [Bank replay](reproduce-mixvi.md#bank-replay-with-frame-generation-and-the-upload-deadline) |
| **Black patches, blur and noise while moving** | An open-world capture pair showed a dark coat in both the generated and native images. The coat's cause, the cause of the other reported black patches, and the reported blur and noise remain open. [Open-world captures](reproduce-mixvi.md#compare-native-and-interpolated-frames) |

## Memory, Metal buffers and stability

- **Streaming bursts and high swap.** In one matched comparison, the opt-in texture deadline cut peak CPU texture staging from 4,733 to 3,744 MiB and reduced the largest five-second volume of repeated staging copies from 9,724 to 1,345 MiB. Transition p95 fell from 534.6 to 179.2 ms. The longer bank replay peaked at 9,902 MiB of system swap and 8,827 MiB of title Metal allocation. Swap is machine-wide, and a persistent leak still needs a long-session test. Issues #69, #90, #94 and #95 contain earlier memory or telemetry reports. [Texture deadline comparison](reproduce-mixvi.md#texture-staging-after-the-frame-deadline) · [Bank replay](reproduce-mixvi.md#bank-replay-with-frame-generation-and-the-upload-deadline)
- **Bank and flashback freezes.** Earlier tests reproduced a Metal out-of-memory failure on flashback entry, GPU address faults, discarded command buffers, and title access violations across different runs. Later replays reached the teller. The three longest gaps in the 1.93-second-stall run coincided with 324–410 ms of resource residency or retirement work and 219–237 ms of CPU encoding. These counters can overlap. Mesh and deferred material rendering was the largest measured GPU program family in a separate profiling run. [Bank timing](reproduce-mixvi.md#attachment-traffic-and-indirect-mesh-work) · [GPU profiling](reproduce-mixvi.md#gpu-time-per-pipeline)
- **Buffer residency under pressure.** The visible diagnostic compared two scans on each of 25 sweeps. The candidate-only scan protected every buffer the full scan kept and retained one additional buffer. Median scan time fell from 55.6 to 26.6 ms. A candidate-only replay reached the teller and returned to the prison office. A run with only the full scan is still needed to isolate the gameplay effect. Deferred descriptor cleanup reached 187 ms in the candidate-only replay. [Residency scan comparison](reproduce-mixvi.md#candidate-only-buffer-residency-scan)

## Prelaunch and the compile HUD

- **One Metal pipeline record remains unresolved.** The packed-graphics profile prepared 28,163 of 28,164 records with zero archive write failures. The remaining compute program writes a NaN bit pattern and halts its wave unconditionally. The latest visible diagnostic reused 25,709 shader container translations and reported 195 container refusals separately. [Preparation results](reproduce-mixvi.md#prepare-packed-vertex-fetch-records)
- **Compilation accounts for some stalls.** The HUD shows active or recent shader conversion and pipeline builds. Work can also wait in the title's pipeline queue before reaching the bridge, and texture uploads have separate counters. All 35 sampled bank summaries in the 1.93-second-stall run reported zero queued pipelines and zero pipeline wait. The black arrest skin also recurred while the HUD was idle. [HUD and replay instructions](reproduce-mixvi.md#reproduce-the-flashback-failure) · [Bank timing](reproduce-mixvi.md#attachment-traffic-and-indirect-mesh-work)
- **Launcher reproducibility.** Earlier launches stalled during preparation, at the macOS file-access prompt, or during Wine startup. Recent normal launches completed preparation and displayed coverage. First-launch screens can still invalidate a scripted replay. Use the same starting save, profile and preparation state for matched comparisons. The M5 Pro headless run in #38 used a different configuration. [Reproduction setup](reproduce-mixvi.md#run-the-standard-profile)

## Controls, text and display

- **Controller input and prompts.** A Bluetooth DualSense sent buttons and both sticks in a visible world-save launch with its Wine setting. Xbox input was confirmed working after an earlier report. DualShock 4 over Bluetooth and USB and device changes during gameplay still need a fresh verification of native stick input and button prompts. [Controller setup](macos.md#game-controllers)
- **Text and fullscreen.** Jagged interaction and retry-menu text remains open in #37. Fullscreen needs a fresh check that filling the screen preserves the aspect ratio.
- **Reports needing a reproducible case.** Issues #72, #91 and #139 need a matching build, route and symptom before they can be treated as separate confirmed bugs.

## Trials and acceptance

- **Texture deadline.** The opt-in `MIX_LARP_SPENT_TIME_FAST=1` is available on private `main`. Its arrest p95 was slightly worse in the matched replay. The long bank replay used it alongside frame generation and leaves its individual bank effect unmeasured. [Texture deadline comparison](reproduce-mixvi.md#texture-staging-after-the-frame-deadline)
- **NeonFrames.** The local page-table trial reached 13.33 median rendered FPS during one prison pan as the decoded cache was warming. With the same read-only cache in both arms, the trial crashed in the opening and never reached the prison. The trial was removed from the active build. The repeat leaves the prison improvement and the crash cause unconfirmed. [NeonFrames comparison](reproduce-mixvi.md#neonframes-comparison)
- **Acceptance replay.** Pass a repeatable visible route through the opening, prison, bank flashback and open-world movement at steady 15 native FPS with timely textures, clean lighting and clean motion. Keep frame generation enabled, maintain the current image quality and 1080p MetalFX output, and record long gaps, Metal allocation, process memory and system swap.

[Measurements and reproduction](reproduce-mixvi.md) · [Current build status](../README.md)
