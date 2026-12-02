# MIXVI continuation notes

Updated: 2026-12-02

## Current working base

- Primary working source: public ViMac project on Radicle, `rad:z2eMdsThVmw85DvnRgcYn5fjEAfhR`.
- Radicle Explorer: <https://radicle.network/nodes/iris.radicle.network/rad%3Az2eMdsThVmw85DvnRgcYn5fjEAfhR>
- Fetch URL: `https://iris.radicle.network/rad:z2eMdsThVmw85DvnRgcYn5fjEAfhR.git`
- Source branch: `vimac-res-fix`, fetched at `3d4e40ca2ff2722ab75df25c340e910f08c6f246`.
- Active local branch: `codex/vimac-radicle`, based on the Radicle branch.
- The repository's `radicle` Git remote is read/fetch access through the public Iris node. Do not push to the original project: its delegate owns that repository.
- The previous private GitHub MIXVI repo (`project-owner/MIXVI`) is preserved on `origin/main`. Its history is unrelated to this ViMac history; do not merge or force-push between them.
- Radicle CLI 1.10.3 is installed. A local Radicle profile/identity has not been created. Publishing a new Radicle fork will require the user to initialize their own identity with `rad auth` and choose/store its passphrase themselves.

## Current priority

Make the prologue reliably playable with clear frames, complete textures/faces, correct lighting, and working DualSense controls. The 600p internal render improved the captured scene, but visible defects remain. The latest HUD read 12 FPS, 83.1 ms/frame, and 13.2 GB RAM; the preferred memory target is at or below 11 GB, measured without a hard process cap. Defer broad performance tuning until the scene is playable.

## Project lineage and reference repositories

The Radicle ViMac checkout documents its fork lineage from `0xjohnnydev/VIctory-macOS-halfwave50`, itself based on `halfwave50/VIctory-macOS-halfwave50`. The original MIXVI plan also named these source inputs:

- Main code reference: <https://github.com/julianships/VIctory-macOS-halfwave50>
- Optimization reference: <https://github.com/fabriziodee/3r1-Native-Metal>
- Optimization/code reference: <https://github.com/Deya012/gta6-native-macos-metal-rust>
- Shader translation reference: <https://github.com/ProjectLeonida/mandy>
- Pipeline/profile reference: <https://github.com/readmet3xt-lab/foxhound>

Review licenses and provenance before carrying code over. Keep the README clear about which code has actually been integrated.

## Build and run

- Start with `README.md`, `DEVELOPING.md`, `WHATS-NEW.md`, `docs/macos.md`, and `docs/architecture.md`.
- `./setup.sh` installs/builds the Mac toolchain and builds the Windows x64 executable. It checks for Rosetta 2.
- Configure `game_dir` in `victory.toml` to the user's external game folder. Never copy game files into Git.
- Run with the documented launcher: `tools/macos/play-main-mac.sh <game executable> --console series-s`.
- An opt-in MetalFX spatial pass is in `tools/macos/metal-bridge.sh`: `VICTORY_METALFX=spatial`, optional `VICTORY_METALFX_OUTPUT=1920x1080`, and `VICTORY_METALFX_TRACE=1`. It is off by default. The first local run completed 1280×720 → 1920×1080, but the game window remained black after the Rockstar splash.

## Working rules

- Nothing from the game goes into Git: executables, shaders, textures, keys, dumps, or screenshots.
- One fix per commit, with its source at the start of the message (for this base, `from Radicle <hash>:`; otherwise `mac:`).
- Keep new behavior behind a `VICTORY_*` switch, off until measured. Keep Mac-specific code separate where possible.
- Do not run tests unless requested. When the user asks for tests, use the repository's documented commands and update `README.md` with measured results.
- Update this file and the README at each meaningful project session; commit and publish only to a user-owned Radicle fork after the user has configured their Radicle identity.

## Current session

- Installed Radicle CLI 1.10.3 via Homebrew.
- Resolved the project through the public Iris HTTP API and verified its public `vimac-res-fix` branch.
- Added the `radicle` read remote and fetched both `vimac-res-fix` and `m3-no-flat-flags`.
- Created local branch `codex/vimac-radicle` from the Radicle default branch.
- Ported the opt-in spatial MetalFX pass from the earlier MIXVI bridge work; built `victory_metal.so` as x86_64 and confirmed MetalFX is weak-linked. This is compile evidence only, not a working-game result.
- Removed the upstream 2.16 MB gameplay screenshot from this derivative because the repository asset policy forbids screenshots; updated the README embed and confirmed `cargo xtask policy` passes.
- Completed `./setup.sh`: rebuilt x64 dependencies and CrossOver Wine, copied GPTK D3DMetal, built the Windows x64 `victory.exe`, and confirmed its `--version` check under Wine/Rosetta 2. The x86_64 Metal bridge was built separately with MetalFX weak-linked.
- Warmed the external game shader pack into `~/Library/Caches/MIXVI/Radicle/shaders`: 25,422 translated, 467 refused, 0 previously cached; 1,264 MB cache. No D3D12 pipeline library was built because that prebuild is not the native Metal pipeline cache.
- Generated the 1.0.2.1 wide-store list outside the repo: 117,413 sites. The first corrected run patched all 117,413 with 0 refused and avoided the earlier Rosetta exception.
- First corrected run used `VICTORY_RENDER_SCALE=0.833334` (1066×600 internal), 1280×720 title output, fixed 1920×1080 drawable, native Metal, and Rosetta 2. MetalFX logged `1280x720 -> 1920x1080`; startup reached 30 fps / 33.3 ms with about 6.3 GiB Metal device allocations, `gpu_errors=0`, and 7.1 GiB RAM in the HUD. The game window showed the Rockstar splash, then black with the HUD, and never showed the loading screen or world during this run. Do not report 30 fps as gameplay performance.
- Captures and logs stayed outside Git: `/tmp/mixvi-vimac-radicle-first-run.png`, `/tmp/mixvi-vimac-radicle-game-window.png`, and `/tmp/mixvi-vimac-radicle-run-corrected.log`.
- No game assets, game run logs, or captures were added to the repository.
- Ported MacBox GDK's MetalFX isolation pattern from commit `67beea2`: spatial scaling now runs in its own retained Metal command buffer, its completion/error is logged separately, and final presentation follows it on the same queue. The x86_64 Metal bridge compiled successfully; no game launch was performed to verify pixels.
- Applied MacBox GDK's Rosetta/macOS 26 default from commit `f816a81`: `play-main-mac.sh` now leaves `VICTORY_FAULT_TRACKING` off by default on macOS 26.x, preserves an explicit override, and enables it by default on macOS 27+. The prior black-frame run log said fault tracking was on under macOS 26.7.3.
- Verification run with fault tracking off, the bridge loaded, and `VICTORY_MSC_LIB` set: the game's setup UI/text appeared and audio played, but it did not reach a visible game scene. After roughly a minute, the window showed a blank loading screen. MetalFX logged one completed 1280×720 → 1920×1080 frame. Logs show three dropped indirect geometry draws and shader-converter forward-progress warnings; these are leads, not a proven cause.
- Verification capture: `/tmp/mixvi-confirm-30s.png` shows the setup warning/background; `/tmp/mixvi-confirm-first-scene.png` was taken after the window returned to a blank loading screen (desktop was foreground by capture time). Run log: `/tmp/mixvi-confirm-run-final.log`. The process was stopped after inspection; do not claim the first world scene is visible.
- Latest scene capture: `/tmp/mixvi-prologue-textures.png`; log `/tmp/mixvi-ongoing-run.log`. The prologue hallway is visible and subtitle text is readable, but facial detail, geometry/textures, and lighting remain faulty. HUD sample: 4.5 FPS, 220 ms/frame, 13.6 GB RAM. Game is stopped.
- Added a native Metal route to `translate --cache --pipelines`: pipeline records now resolve through `MetalPipeline::new`, temporary states release immediately, and bridge ABI 23 adds an archive flush on completion. The external Metal archive remains compatible with unified-memory game resources. Built the x86_64 Windows CLI and Metal bridge successfully; no tests were run.
- Completed the native Metal prebuild of external `shaders.rpf`: 27,145/27,145 queued, 26,873 states resolved in 1,144 seconds. Of all 28,164 pack records, 1,019 were skipped for missing metadata: 852 rasterizer states, 139 depth-stencil states, 3 blend states, 23 missing shaders and 2 unsupported stages. Another 272 compute pipelines were skipped because shader translation failed; the warnings include unsupported wave64 cross-half operations on the 32-lane Metal host. Archive/cache remains outside Git at `~/Library/Caches/MIXVI/Radicle/metal-cache-v1-f1009`. Full log: `/tmp/mixvi-metal-pipeline-prebuild.log`.
- Foxhound is a useful prewarm/profile design reference, but its README says the title profile is external to the repository; it does not provide these pack-specific records. Its pipeline prewarm compiles pipelines observed in earlier runs.
- Mandy reports translating all 26,503 title shaders to SPIR-V and emulating wave64 for compute/mesh on 32-wide hosts; its documented cross-half vertex/pixel/geometry operations remain approximate. Its generated title data is built from the user's local game files, not included as a ready-made pack of the 1,019 missing records. It is a shader-translation reference, not a direct state-metadata source.
- Unified memory keeps game buffers and textures in shared allocations; it does not change SIMD execution width. Apple documents `threadExecutionWidth` as the GPU's simultaneous execution width; Apple GPUs use 32-wide SIMD groups. Wave64 therefore needs correct shader emulation across two 32-lane halves. Reference: <https://developer.apple.com/documentation/Metal/MTLComputePipelineState/threadExecutionWidth>.
- Bounded post-prebuild run at `VICTORY_RENDER_SCALE=0.5` showed a soft 360p-internal scene at 8.4 FPS / 118.9 ms and 11.9 GB HUD RAM. Repeating at `VICTORY_RENDER_SCALE=0.833334` (about 1066x600 internal), Series S, Rosetta 2, native Metal and MetalFX output 1920x1080 produced a clearer prologue hallway. A capture showed 12 FPS / 83.1 ms, CPU 79%, and 13.2 GB HUD RAM. Subtitle text was readable; lighting, face/texture detail and other rendering artifacts remain. Screenshot: `/tmp/mixvi-600p-scene-final.png`; run log: `/tmp/mixvi-600p-scene-test.log`.
- Memory samples for that 600p run are in `/tmp/mixvi-600p-memory.log`: process RSS fluctuated roughly 7.3–9.3 GB across the run rather than rising monotonically; the game's HUD reported 12.0–13.2 GB. After stopping, system memory availability returned to 84%. This short run is insufficient to rule out a leak; keep sampling future runs. Earlier run log: `/tmp/mixvi-game-memory-monitor.log`.
- Closed idle Safari and Spotify before testing to reduce background use.
- Configured the user's active Wine prefix (`target/wineprefix-play`) with `HKLM\\System\\CurrentControlSet\\Services\\winebus\\DisableHidraw=1`. macOS sees DualSense `054c:0ce6`; Wine's SDL trace reports it as controller 0, creates a non-HIDRAW gamepad, and publishes `WINEXINPUT\\VID_054C&PID_0CE6&XI_00`. Trace: `/tmp/mixvi-dualsense-run.log`. Device routing is confirmed; a physical button/movement check is still pending.
- Reference check: the main repo's pipeline prebuild creates a D3D12 library; MacBox GDK has runtime Metal archive caching; 3r1 reports shader prewarming. No full native Metal shader-pack prebuilder was found in the provided references, so this branch adds one.
