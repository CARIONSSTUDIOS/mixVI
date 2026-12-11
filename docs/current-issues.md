# MIXVI issue report

11 December 2026. This report covers the base Apple M4 with 16 GB of unified memory, CrossOver Wine 11 under Rosetta 2, native Metal, and spatial MetalFX at 1920×1080. The first release target is a steady 15 rendered FPS with on-time textures and clean motion. The next target is 20 rendered FPS. Generated frames are tracked separately.

## Blocking playability

| Issue | Current evidence |
| --- | --- |
| **Low native FPS and stutter** | The matched texture-deadline replay measured around 11 median rendered FPS in the arrest and prison-cell windows. The cell ran at 11.36 FPS with a 123.1 ms p95 frame interval. The transition still had a 611 ms hitch. In the cell, median GPU busy time was 89.4 ms per frame with an empty ready-upload queue. Reaching 15 FPS there requires reducing GPU work as well as upload stalls. |
| **Late or missing textures and materials** | The arrest character's face and arms appeared in one capture and went dark in the next. An earlier readback found the affected skin was already black in the base-color surface, with a streamed texture handle present and no native texture bound. Prison hair, clothing and props have rendered at matched checkpoints. Their visibility across scene cuts, the phone screen and the restaurant entrances remains inconsistent or lacks a current repeat. Issues #34 and #154 cover missing assets and texture stutter. |
| **Lighting, shadows and exposure** | The bank teller and counter highlights still clip. Prison window lighting can wash out detail, and some corridor or dayroom characters have appeared dark. Ceiling lighting, shadow motion and the night-time light flicker reported in #151 still need matched scene captures. |
| **Frame-generation artifacts** | Removing the FPS cutoff kept generation active in the opening. The first run showed distorted edges on the hat and shoulder. The color check reduced the obvious tearing in a matching dialogue capture and logged 2,779 extra presents with zero timing skips. Residual edge artifacts remain, and arrest p95 worsened from 130.5 to 171.7 ms between the two runs. Continuous motion through prison and the bank still needs validation. |

## Memory and stability

- **High swap during scene changes.** The matched deadline replay peaked at 8,527 MiB of title Metal allocation and 8,441 MiB of system swap. Swap is machine-wide. The opt-in change cut peak CPU texture staging from 4,733 to 3,744 MiB and the largest five-second total of repeated staging copies from 9,724 to 1,345 MiB. Transition p95 fell from 534.6 to 179.2 ms. These measurements establish memory pressure and repeated copying. A persistent leak still needs a long-session test. Issues #69, #90, #94 and #95 contain prior memory or telemetry reports.
- **Bank and flashback freezes.** Earlier replays reproduced Metal out-of-memory failures on entry to a flashback, GPU address faults or discarded command buffers in other trials, and Windows access violations. Some bank runs reached the teller and returned to the prison office. The latest 515-second matched pair reached the prison cell with zero logged Metal command errors and ended before the bank. The latest opt-in needs a bank-length replay before the flashback issue can be closed.

## Startup, UI and test coverage

- **One remaining pipeline record.** Recent prelaunch runs resolved 28,163 of 28,164 packed pipelines with zero archive write failures. The remaining compute record uses a wave halt. Shader container refusals are a separate count. Full pipeline coverage is still incomplete.
- **Launcher reliability and reproducibility.** Earlier macOS launches stalled at the preparation screen, file-access prompt or Wine startup. Recent normal launches visibly completed preparation. Fresh profiles can stop at the first-launch screens and invalidate a replay, so comparisons use isolated copies of the same starting save. The M5 Pro headless numbers in #38 describe a different configuration.
- **Text, fullscreen and controls.** Jagged interaction and retry-menu text is open in #37. Fullscreen sizing, prompt changes and controller input should be checked on a fresh launch. The user confirmed Xbox input worked after the earlier report. DualShock 4 and DualSense input still need current USB and Bluetooth verification before claiming controller coverage.
- **Reports that need a reproducible case.** Issues #72, #91 and #139 describe a configuration concern, a general MacBook Air failure and a planned test. They need a matching build, route and symptom before they can be treated as separate confirmed bugs.

## Current decisions

- The texture-deadline change is on private `main` as `MIX_LARP_SPENT_TIME_FAST=1`. Its arrest p95 was slightly worse and its benefit through the bank is unverified.
- The fixed 1,024-entry texture-drain trial and command-stream cleanup remain off by default after regressions in the cell or arrest. The NeonFrames page-table trial was reverted after the matched run crashed in the opening.
- The remaining acceptance test is a repeatable visible route through the opening, prison and bank with stable rendered FPS, timely asset delivery, clean lighting and motion, and no memory-related freezes.

[Measurements and reproduction](reproduce-mixvi.md) · [Current build status](../README.md)
