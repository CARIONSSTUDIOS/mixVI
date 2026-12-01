# MIXVI continuation note

Updated: 2026-12-01

## Project

- Private GitHub repo: project-owner/MIXVI
- Repo visibility: private; first source snapshot is on `main` at commit `20d29f2`.
- In the current working checkout, `origin` is MIXVI and `upstream` is the
  public Halfwave repo; local `main` tracks private `origin/main`.
- Base runtime: [VIctory macOS halfwave50](https://github.com/julianships/VIctory-macOS-halfwave50)
- User game folder: `/Volumes/KINGSTON/GTAXbox.v1.0.2.1` (keep all game files
  outside this repo)
- Machine: Apple Silicon, Mac16,1, 16 GB RAM, macOS 26.7.3; Rosetta 2 works.

Read `MIXVI.md` for target, benchmark rules and other optimization references.
Read the base repo's `AGENTS.md`, `README.md`, `DEVELOPING.md` and `docs/macos.md`
before changing VIctory runtime code.

## User goals

- Rosetta 2 must run the x86_64 game and shader path.
- Render at 600p by default or select 720p for an A/B run, then upscale with
  MetalFX spatial to a 1080p presentation target. Keep Rosetta 2 for the game
  and shader path.
- Work toward 30 gameplay FPS and keep gameplay unified-memory use around the
  Xbox Series S 10 GB class. These are targets; no local gameplay run has
  verified them.
- User asked that this repo and its `.md` state notes be updated whenever work
  is done, then pushed so another AI can continue.

## Files added

- `tools/macos/play-mixvi.sh`: tracked, portable launcher. Uses
  `MIXVI_GAME_DIR` or defaults to the Kingston folder, prepares the Metal bridge
  when needed, defaults to 600p, supports `MIXVI_RENDER_PRESET=720p`, targets
  1080p output, and starts under `/usr/bin/arch -x86_64`. It can build the
  bridge with the installed MinGW GCC if MinGW Clang is unavailable.
- `README.md`: new MIXVI overview and lineage, identifies Halfwave as the base
  and 3r1 / Rust-Metal as donors, and has a results table to update after tests.
- `MIXVI.md`: project goals, run instructions, evidence, and continuation rule.
- `CONTINUE-WITH-AI.md`: this state snapshot.
- In the game folder, `Play-VIctory-mac.sh` delegates to the tracked launcher;
  `MACOS-600P-METALFX.md` and the more detailed `CONTINUE-WITH-AI.md` are local
  convenience notes.

## Setup state at last update

`./setup.sh` finished successfully. Homebrew installed `rustup`, `llvm`, `lld`,
`mingw-w64`, `bison`, `flex`, `pkgconf` and their dependencies; the Rust Windows
target and x86_64 GMP, Nettle, GnuTLS, FreeType and SDL2 libraries are ready.
CrossOver Wine is built at `target/wine-cx/bin/wine`. The user downloaded
`Game_Porting_Toolkit_4.0_beta_3.dmg` from Apple Developer Downloads; `hdiutil
verify` reported a valid checksum, and setup installed its D3DMetal framework
into `target/wine-cx/lib/external/D3DMetal.framework`. VIctory then built
successfully. The x86_64 native Metal bridge has also built successfully at
`target/metal`. The launcher can rebuild it with either MinGW Clang or GCC; this
Mac has MinGW GCC.

## Startup and rendering diagnostics

- The 600p Kingston launcher reached the setup menus under Rosetta 2 with
  MetalFX spatial initialized. At inspected startup frames the 1920×1080
  and 3840×2160 display planes were presented into a 1504×816 drawable.
  The spatial scaler did not run on those frames.
- Setup screenshots show intact headings with missing letters in the smaller
  prompts. Other captures show large blocks of color during the transition.
  Boot/menu presentation samples near 30 FPS are separate from gameplay.
- The native Metal path hit insufficient GPU memory during the transition.
  The baseline logged 13.3 GiB of device allocations with an 11.8 GiB
  recommended working set. A later run failed at lower allocations as well.
  Wine reached 16 GB in `top` during a failing run. The Codex desktop app and
  its renderer processes also use memory. Continue all diagnostics from the CLI.
- The two-plane check and original resolution comparison did not produce a
  verified intro fix. `VICTORY_METAL_MEDIA_REFRESH=1` adapts the Rust/Metal
  donor's CPU-written texture refresh for Halfwave's upload queue. It matched
  one font atlas and nine video planes on this Mac. The color blocks and
  memory errors continued with the option enabled.
- The D3DMetal comparison under Rosetta 2 showed the intro and loading screen
  according to the user, then exited 133 with Rosetta's `EmulateForward`
  error. The launcher selects that backend with `MIXVI_GPU=d3dmetal`.
- The retry with Halfwave's documented `VICTORY_PATCH_WIDE` workaround
  applied 117,413 patches with zero refusals. The previous crash address was
  within a patched range. The process advanced to scene draws. Early scene
  samples were 0.5–1.3 FPS, with 13 GB reported for Wine in one `top` sample
  and hundreds of pipelines still being prepared. The user asked to verify
  the world image against the upstream launch settings.
- The list was generated with `cargo xtask wide-stores` from the cached main
  image, following [Halfwave's instructions](docs/macos.md#plain-256-bit-stores-into-protected-pages-stop-rosetta-too).
  The local list is `../mixvi-run-logs/wide-sites.ooZ9axEi` relative to this
  checkout. To repeat the test from the checkout:

  ```sh
  list="$(cd ../mixvi-run-logs && pwd)/wide-sites.ooZ9axEi"
  MIXVI_GPU=d3dmetal VICTORY_PATCH_WIDE="Z:$list" tools/macos/play-mixvi.sh
  ```
- A second D3DMetal run used the upstream 1280×720 output settings and the
  diagnostic frame capture. The opening artwork was visible in the capture,
  but the first 3D scene frame and the capture ten frames later were black.
  Early scene samples were about 0.2–0.7 FPS. Wine reached 14 GB and
  D3DMetal reported insufficient GPU memory. The run was stopped.
- Compare the Rust/Metal donor's published 16 GB profile on the same Mac
  under Rosetta 2. It uses a different runtime and can establish a reference
  for picture and memory without D3DMetal. Investigate Halfwave's native
  Metal global residency set once that comparison is available. Its source
  checkout at `../gta6-native-macos-metal-rust` built successfully as x86_64
  from `d15ca7a`. The published profile started with per-heap residency sets
  and reached initial 3D draw submissions at about 10 GB process footprint.
  The user reported no picture. The log showed dropped draws while shaders
  were translating. Its documented offline cache warm-up translated 17,007
  additional shader pieces. A warm donor run was started and then stopped at
  the user's request to build and run the complete MIXVI path first.
- `VICTORY_METALFX_OUTPUT=1920x1080` fixes the native spatial drawable at
  1080p. `VICTORY_METALFX_TRACE=1` confirmed a completed 1280×720 to
  1920×1080 MetalFX command buffer on the first frame with
  `VICTORY_OUTPUT=1280x720 VICTORY_RENDER_SCALE=1.0`. The first completion
  establishes scaling at startup. It does not establish picture correctness
  in the world or the gameplay performance target. That run showed menu
  text and then hit GPU out of memory with 11.8 GiB allocated at the scene
  transition. It was stopped to free memory.
- `VICTORY_METAL_SMALL_HEAPS=1` now enables smaller Metal heap pools and
  drops empty pools. A complete `./setup.sh` and bridge rebuild succeeded.
  With the fixed 1080p drawable, wide-store patch, and the small pools
  enabled, startup completed a 720p-to-1080p MetalFX frame. The scene
  transition still ran out of GPU memory: 12.3 GiB allocated versus an
  11.8 GiB working set, with about 183 MiB unused in the sampled, target,
  and shared heap pools combined. This limits what heap size tuning alone
  can recover. The run was stopped.
- Keep captures, raw logs and generated patch lists outside Git.

Record gameplay results in `README.md` when a repeatable scene is available.
Include presented FPS, frame-time percentiles, memory pressure, GPU/process
memory, shader stalls, and visual errors.

## Optimization references

- `3r1-Native-Metal`: an experimental native ARM64 research path; public notes
  say its latest candidate is compile-only and do not claim controlled
  sustained-FPS gains. Use its A/B measurement discipline, not as a replacement
  for the requested Rosetta route.
- `gta6-native-macos-metal-rust`: its separate 16 GB profile explores
  residency and disk-backed shader prewarming, but reports 2–4 FPS and about
  8.8 GB GPU memory on its own route. Its flags are not drop-in Halfwave flags.
- Halfwave's README reports 27.35 FPS at 720p on an M5 Pro with 64 GB; this
  does not predict results on the current 16 GB Mac.

Do not claim the 30 FPS or memory goals until matched runtime measurements
support them. Preserve the upstream license and never commit game data, saves,
shaders, captures, or keys.
