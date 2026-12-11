# MIXVI issue report

11 December 2026. This report covers the base Apple M4 with 16 GB of unified memory, CrossOver Wine 11 under Rosetta 2, native Metal, and spatial MetalFX at 1920×1080. The first release target is a steady 15 rendered FPS with on-time textures and clean motion. The next target is 20 rendered FPS. Generated frames are tracked separately.

## Blocking playability

| Issue | Current evidence |
| --- | --- |
| **Low native FPS and stutter** | The longer replay measured 14.85 median rendered FPS in the opening, 12.62 in the prison cell and 3.58 in the bank. The bank's p95 frame interval was 730.4 ms. The prison transition still had a 753 ms hitch, with 735 ms between the title's present requests. A separate matched replay found 89.4 ms median GPU busy time in the cell even with an empty ready-upload queue. |
| **Late or missing textures and materials** | The arrest character's face and arms appeared in one capture and went dark in the next. An earlier readback found the affected skin was already black in the base-color surface, with a streamed texture handle present and no native texture bound. Prison hair, clothing and props have rendered at matched checkpoints. Their visibility across scene cuts, the phone screen and the restaurant entrances remains inconsistent or lacks a current repeat. Issues #34 and #154 cover missing assets and texture stutter. |
| **Lighting, shadows and exposure** | The later bank replay still clipped the counter and clothing highlights. Prison window lighting can wash out detail, and some corridor or dayroom characters have appeared dark. Ceiling lighting, shadow motion and the night-time light flicker reported in #151 still need matched scene captures. |
| **Frame-generation artifacts** | The longer replay kept frame generation active through the bank, with 11,504 extra presents and zero timing skips. The moving guard still showed warped edges in the prison corridor and the bank capture showed artifacts around the character. The color check reduced tearing in one opening capture, while arrest p95 rose from 130.5 to 171.7 ms between the two short runs. |

## Memory and stability

- **High swap during scene changes.** The matched deadline replay peaked at 8,527 MiB of title Metal allocation and 8,441 MiB of system swap. Swap is machine-wide. The opt-in change cut peak CPU texture staging from 4,733 to 3,744 MiB and the largest five-second total of repeated staging copies from 9,724 to 1,345 MiB. Transition p95 fell from 534.6 to 179.2 ms. These measurements establish memory pressure and repeated copying. A persistent leak still needs a long-session test. Issues #69, #90, #94 and #95 contain prior memory or telemetry reports.
- **Bank and flashback freezes.** Earlier replays reproduced Metal out-of-memory failures on flashback entry, GPU address faults or discarded command buffers in other trials, and Windows access violations. A 1,120-second unprofiled replay reached the teller without a Metal error. It ran at 3.58 median rendered FPS in the bank window, with a 1.43-second longest gap and 9,902 MiB peak system swap. The subsequent profiling retry reached the teller at 7.38 median rendered FPS over +960–1,000 game seconds, with a 199.9 ms p95 interval and 139.2 ms median GPU busy time. The aim prompt remained visible. [GPU time per pipeline](reproduce-mixvi.md#gpu-time-per-pipeline)
- **Intermittent GPU hang before the bank.** The first profiling attempt stopped at 226 seconds wall time. macOS logged a GPU hang in Wine before the counter window opened. The retry recovered from discarded buffers and captured GPU timings at the teller. The largest measured program family was mesh and deferred material rendering at an estimated 25.71 ms per rendered frame. The command buffer that first triggered the hang remains unidentified.

## Startup, UI and test coverage

- **One remaining pipeline record.** Recent prelaunch runs resolved 28,163 of 28,164 packed pipelines with zero archive write failures. The remaining compute record uses a wave halt. Shader container refusals are a separate count. Full pipeline coverage is still incomplete.
- **Launcher reliability and reproducibility.** Earlier macOS launches stalled at the preparation screen, file-access prompt or Wine startup. Recent normal launches visibly completed preparation. Fresh profiles can stop at the first-launch screens and invalidate a replay, so comparisons use isolated copies of the same starting save. The M5 Pro headless numbers in #38 describe a different configuration.
- **Text, fullscreen and controls.** Jagged interaction and retry-menu text is open in #37. Fullscreen sizing, prompt changes and controller input should be checked on a fresh launch. The user confirmed Xbox input worked after the earlier report. DualShock 4 and DualSense input still need current USB and Bluetooth verification before claiming controller coverage.
- **Reports that need a reproducible case.** Issues #72, #91 and #139 describe a configuration concern, a general MacBook Air failure and a planned test. They need a matching build, route and symptom before they can be treated as separate confirmed bugs.

## Current decisions

- The texture-deadline change is on private `main` as `MIX_LARP_SPENT_TIME_FAST=1`. Its arrest p95 was slightly worse in the matched replay. The bank replay measured frame generation and the deadline together. The deadline's individual effect at the bank remains unmeasured.
- The fixed 1,024-entry texture-drain trial and command-stream cleanup remain off by default after regressions in the cell or arrest. The NeonFrames page-table trial was reverted after the matched run crashed in the opening.
- The remaining acceptance test is a repeatable visible route through the opening, prison and bank with stable rendered FPS, timely asset delivery, clean lighting and motion, and no memory-related freezes.

[Measurements and reproduction](reproduce-mixvi.md) · [Current build status](../README.md)
