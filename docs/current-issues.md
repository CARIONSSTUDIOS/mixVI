# MIXVI issue report

12 December 2026. This report covers the base Apple M4 with 16 GB of unified memory, CrossOver Wine 11 under Rosetta 2, native Metal, and spatial MetalFX at 1920×1080.

**Playability is still blocked by frame pacing, late or missing materials, and motion artifacts.** The first milestone is a steady 15 rendered FPS with timely textures and clean motion through the opening, prison, bank flashback and open world. The next milestone is 20 rendered FPS. Frame generation stays enabled for these tests, and generated presents are counted separately.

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

The latest **535-second control** reached the prison cell with frame generation enabled. The transition was the slowest measured section. The batched-cleanup trial raised transition median rendered FPS to 9.66 and increased the longest gap to 670.0 ms. Cell median rendered FPS fell to 12.82. [Paired prison replay](reproduce-mixvi.md#deferred-descriptor-cleanup)

| Control checkpoint, game clock | Median rendered FPS | P95 present interval | P99 present interval | Longest present gap |
| --- | ---: | ---: | ---: | ---: |
| Opening, +60–95 s | 13.24 | 135.6 ms | 214.2 ms | 274.0 ms |
| Arrest, +105–165 s | 10.09 | 246.2 ms | 394.7 ms | 530.9 ms |
| Prison transition, +355–370 s | 7.48 | 287.2 ms | 469.7 ms | 469.7 ms |
| Prison cell, +440–475 s | 13.31 | 91.4 ms | 131.9 ms | 167.5 ms |

## Rendering and motion

| Issue | Current evidence |
| --- | --- |
| **Late or missing textures and materials** | An arrest readback found black base color on skin where streamed handles had no native texture bound. The 12 December visible diagnostic reproduced the black skin in a native capture with the compile HUD idle and zero pipeline waits in the nearby summary. The mip-preservation trial still showed black faces after exercising the corrected upload path on 13 reads. Hair, clothing and props have rendered at prison checkpoints. Faces, hair, partial shoulders, the phone display and the two characters entering the restaurant still need consistent results across cuts. Issues #34 and #154 cover missing assets and texture stutter. [Opening evidence](reproduce-mixvi.md#opening-character-pipeline-readiness) · [Mip-preservation trial](reproduce-mixvi.md#finer-reads-during-a-pending-upload) |
| **Lighting, shadows and exposure** | A dark face in the prison dayroom had nonzero base color and near-zero lighting output before compositing. At the bank, the counter and clothing were already bright in HDR before MetalFX. In the composite, 2.5% of sampled pixels had at least one RGB channel at its maximum. Ceiling lights, moving shadows, washed-out prison windows and the night-time flicker in #151 need matching captures. The contributing lighting pass and the role of ray tracing remain unverified. [Lighting readbacks](reproduce-mixvi.md#lighting-replay-after-the-five-shader-updates) |
| **Water-like warping and ghost shadows** | In the open world, a pedestrian's moving shadow and the curb broke up in the interpolated image. The same title frame's native capture showed intact edges. The moving prison guard also showed warped edges in a visible replay. Frame generation completed 11,504 extra presents with zero timing skips during that run. Clean motion with frame generation enabled remains open. [Paired captures](reproduce-mixvi.md#compare-native-and-interpolated-frames) · [Bank replay](reproduce-mixvi.md#bank-replay-with-frame-generation-and-the-upload-deadline) |
| **Black patches, blur and noise while moving** | An open-world capture pair showed a dark coat in both the generated and native images. The coat's cause, the cause of the other reported black patches, and the reported blur and noise remain open. [Open-world captures](reproduce-mixvi.md#compare-native-and-interpolated-frames) |

## Memory, Metal buffers and stability

- **Streaming bursts and high swap.** In one matched comparison, the opt-in texture deadline cut peak CPU texture staging from 4,733 to 3,744 MiB and reduced the largest five-second volume of repeated staging copies from 9,724 to 1,345 MiB. Transition p95 fell from 534.6 to 179.2 ms. The longer bank replay peaked at 9,902 MiB of system swap and 8,827 MiB of title Metal allocation. In the latest prison control, system swap rose from 3,970 to 9,097 MiB, title Metal allocation peaked at 8,275 MiB, and process RSS peaked at 4,080 MiB. These counters use different scopes and can overlap. A persistent leak still needs a long-session test. Issues #69, #90, #94 and #95 contain earlier memory or telemetry reports. [Texture deadline comparison](reproduce-mixvi.md#texture-staging-after-the-frame-deadline) · [Bank replay](reproduce-mixvi.md#bank-replay-with-frame-generation-and-the-upload-deadline)
- **Bank and flashback freezes.** Earlier tests reproduced a Metal out-of-memory failure on flashback entry, GPU address faults, discarded command buffers, and title access violations across different runs. Later replays reached the teller. The three longest gaps in the 1.93-second-stall run coincided with 324–410 ms of resource residency or retirement work and 219–237 ms of CPU encoding. These counters can overlap. Mesh and deferred material rendering was the largest measured GPU program family in a separate profiling run. [Bank timing](reproduce-mixvi.md#attachment-traffic-and-indirect-mesh-work) · [GPU profiling](reproduce-mixvi.md#gpu-time-per-pipeline)
- **Buffer residency under pressure.** The visible diagnostic compared two scans on each of 25 sweeps. The candidate-only scan protected every buffer the full scan kept and retained one additional buffer. Median scan time fell from 55.6 to 26.6 ms. A candidate-only replay reached the teller and returned to the prison office. A matched full-scan-only bank run is still needed to isolate the gameplay effect. Deferred descriptor cleanup reached 187 ms in the candidate-only bank replay. [Residency scan comparison](reproduce-mixvi.md#candidate-only-buffer-residency-scan)
- **Deferred Metal descriptor cleanup and driver recovery.** In the paired prison test, the number of cleanup events logged above 10 ms fell from 41 to 6 with batching. The longest cleanup fell from 61.44 to 22.73 ms. The driver discarded two command buffers in the control and four in the trial. The local Metal fixture verified that batched cleanup preserved rebound slots and shortened the measured batch from about 1.45 to 0.08 ms. Batching remains opt-in. [Descriptor cleanup fixture and replay](reproduce-mixvi.md#deferred-descriptor-cleanup)
- **Texture staging stalls and rejected Metal command streams.** The opt-in buffer reuse trial reduced the number of five-second reports with a staging acquisition of at least 10 ms from 19 to 7. The trial's prison-transition window had a longer frame gap, and its arrest capture still showed black skin. Both 535-second replays reported a stream decode failure while the GPU command-buffer error counter remained zero. The bridge now logs the rejected command kind, its length and which encoder was open. [Staging reuse comparison](reproduce-mixvi.md#metal-staging-acquisitions-in-the-opening-and-prison)

## Prelaunch and the compile HUD

- **Metal pipeline preparation is close to complete.** The standard configuration resolves 28,161 of 28,164 packed records. With packed graphics enabled, strict preparation resolved 28,163 with zero archive write failures. The remaining compute program writes a NaN bit pattern and halts its wave unconditionally. The visible diagnostic reused 25,709 shader container translations and reported 195 container refusals in the separate translation counter. [Standard preparation](reproduce-mixvi.md#shadow-rasterizer-coverage) · [Packed graphics preparation](reproduce-mixvi.md#prepare-packed-vertex-fetch-records)
- **Compilation accounts for some stalls.** The HUD shows active or recent shader conversion and pipeline builds. Work can also wait in the title's pipeline queue before reaching the bridge, and texture uploads have separate counters. All 35 sampled bank summaries in the 1.93-second-stall run reported zero queued pipelines and zero pipeline wait. The black arrest skin also recurred while the HUD was idle. [HUD and replay instructions](reproduce-mixvi.md#reproduce-the-flashback-failure) · [Bank timing](reproduce-mixvi.md#attachment-traffic-and-indirect-mesh-work)
- **Launcher reproducibility.** Earlier launches stalled during preparation, at the macOS file-access prompt, or during Wine startup. Recent normal launches completed preparation and displayed coverage. First-launch screens can still invalidate a scripted replay. Use the same starting save, profile and preparation state for matched comparisons. The M5 Pro headless run in #38 used a different configuration. [Reproduction setup](reproduce-mixvi.md#run-the-standard-profile)

## Controls, text and display

- **Controller input and prompts.** A Bluetooth DualSense sent buttons and both sticks in a visible world-save launch with its Wine setting. Xbox input was confirmed working after an earlier report. DualShock 4 over Bluetooth and USB and device changes during gameplay still need a fresh verification of native stick input and button prompts. [Controller setup](macos.md#game-controllers)
- **Text and fullscreen.** Jagged interaction and retry-menu text remains open in #37. Fullscreen needs a fresh check that filling the screen preserves the aspect ratio.
- **Reports needing a reproducible case.** Issues #72, #91 and #139 need a matching build, route and symptom before they can be treated as separate confirmed bugs.

## Trials and acceptance

- **Texture deadline.** The opt-in `MIX_LARP_SPENT_TIME_FAST=1` is available on private `main`. Its arrest p95 was slightly worse in the matched replay. The long bank replay used it alongside frame generation and leaves its individual bank effect unmeasured. [Texture deadline comparison](reproduce-mixvi.md#texture-staging-after-the-frame-deadline)
- **Material upload priority.** The latest visible trial promoted 151 uploads. Both the control and trial showed faces in some arrest shots. Arrest median rendered FPS was 11.12 in the control and 9.43 in the trial. The longest gap went from 434.3 to 906.5 ms, and the trial had two discarded command buffers during recovery. Different scene timing and driver recovery limit attribution. The switch remains opt-in. [Material-priority comparison](reproduce-mixvi.md#material-priority-with-frame-generation)
- **NeonFrames.** The local page-table trial reached 13.33 median rendered FPS during one prison pan as the decoded cache was warming. With the same read-only cache in both arms, the trial crashed in the opening and never reached the prison. The trial was removed from the active build. The repeat leaves the prison improvement and the crash cause unconfirmed. [NeonFrames comparison](reproduce-mixvi.md#neonframes-comparison)
- **Wine 12.** Wine 12.0-rc1 reached 12.00 rendered FPS against 12.11 for Wine 11 in the matched opening window with frame generation off. Both reproduced the same black arrest skin. Wine 11 remains the default. [Wine comparison](reproduce-mixvi.md#try-wine-12-under-rosetta-2)
- **Acceptance replay.** Pass a repeatable visible route through the opening, prison, bank flashback and open-world movement at steady 15 native FPS with timely textures, clean lighting and clean motion. Keep frame generation enabled and current image quality at 1080p MetalFX output. Record median rendered FPS, p95 and p99 present intervals, the longest gaps, Metal allocation, process RSS and system swap. Compare the same dialogue and camera angles, using paired native and interpolated images where motion breaks up.

[Measurements and reproduction](reproduce-mixvi.md) · [Current build status](../README.md)
