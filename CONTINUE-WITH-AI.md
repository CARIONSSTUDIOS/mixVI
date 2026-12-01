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
- Next CLI step: apply Halfwave's documented `VICTORY_PATCH_WIDE` workaround
  from [docs/macos.md](docs/macos.md#plain-256-bit-stores-into-protected-pages-stop-rosetta-too).
  The generator `cargo xtask wide-stores` was started against the cached main
  image. Its local output is `../mixvi-run-logs/wide-sites.ooZ9axEi` relative
  to this checkout. Confirm the generator completed and the list is populated,
  then use the Wine path for the list and retry the D3DMetal run.
- Investigate the native Metal backend's global residency set and compare
  the same text screen and movie interval with matched input. Do not put
  captures, raw logs or generated patch lists in Git.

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
