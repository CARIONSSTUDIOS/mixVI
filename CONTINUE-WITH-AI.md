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
- Render at 600p (1066×600) and upscale at presentation with MetalFX spatial.
- Work toward 30 gameplay FPS and a roughly 10 GB Series S-class memory
  footprint. These are targets; no local gameplay run has verified them.
- User asked that this repo and its `.md` state notes be updated whenever work
  is done, then pushed so another AI can continue.

## Files added

- `tools/macos/play-mixvi.sh`: tracked, portable launcher. Uses
  `MIXVI_GAME_DIR` or defaults to the Kingston folder, prepares the Metal bridge
  when needed, sets the target resolution/upscaler, and starts under
  `/usr/bin/arch -x86_64`.
- `MIXVI.md`: project goals, run instructions, evidence, and continuation rule.
- `CONTINUE-WITH-AI.md`: this state snapshot.
- In the game folder, `Play-VIctory-mac.sh` delegates to the tracked launcher;
  `MACOS-600P-METALFX.md` and the more detailed `CONTINUE-WITH-AI.md` are local
  convenience notes.

## Setup state at last update

`./setup.sh` is running from this checkout. Homebrew has installed `rustup`,
`llvm`, `lld`, `mingw-w64`, `bison`, `flex`, `pkgconf` and their dependencies;
Rust is currently downloading the Windows target standard library. Setup then
builds x86_64 Wine. There was no GPTK `.dmg` in Downloads before setup began. If
setup stops asking for GPTK, the user must download it from [Apple Developer
Downloads](https://developer.apple.com/download/all/?q=game%20porting%20toolkit),
leave it in `~/Downloads`, and rerun setup. Do not start another setup while
the existing one is active.

The launcher has not been run. Confirm logs show MetalFX spatial enabled, a
0.555556 render scale, and a source plane smaller than the drawable. Then
capture a warm, repeatable gameplay baseline including presented FPS,
frame-time percentiles, memory pressure, GPU/process memory, shader stalls and
visual errors.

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
