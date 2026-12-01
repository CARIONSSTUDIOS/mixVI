# MIXVI

MIXVI is a private macOS performance fork and integration project for running
the Xbox Series build through VIctory on Apple Silicon. It combines the
Halfwave VIctory runtime with selected optimization ideas and, when compatible
and license-cleared, code from two related projects. The target is a playable
1080p presentation under Rosetta 2, using a 600p or 720p internal render and
MetalFX spatial upscaling.

## Project lineage

MIXVI brings together these three projects:

1. **Main/base project:** [VIctory macOS halfwave50](https://github.com/julianships/VIctory-macOS-halfwave50)
   supplies the runtime, macOS/Wine/D3DMetal path, native Metal backend, and
   starting point for this fork.
2. **Optimization donor:** [3r1-Native-Metal](https://github.com/fabriziodee/3r1-Native-Metal)
   is a source of native Metal, memory, and performance investigation ideas.
3. **Optimization donor:** [gta6-native-macos-metal-rust](https://github.com/Deya012/gta6-native-macos-metal-rust)
   is a source of Rust/Metal, memory-residency, and shader-cache ideas.

Halfwave is the primary codebase. MIXVI will adapt donor work into that runtime
where the architecture and license permit. The current checkout is based on
Halfwave; no donor code has been merged yet. Donor claims and measurements are
not MIXVI results. Any imported code must retain its author credit, license,
and notices. The Halfwave GPL-3.0 license and notices remain in this repository.

## Goal

- Run the x86_64 game and shader path under **Rosetta 2**.
- Render at **600p or 720p**, chosen from repeatable visual and performance
  measurements, then upscale to **1080p with MetalFX spatial**.
- Work toward **30 FPS** in real gameplay.
- Keep gameplay's unified-memory use around the **Xbox Series S 10 GB class**.

The current launcher defaults to 600p internal rendering (1066×600) and a
1920×1080 presentation target. Select 720p (1280×720) for an A/B run with
`MIXVI_RENDER_PRESET=720p`. MetalFX upscaling is only confirmed when runtime
evidence shows the actual source and drawable dimensions and an enabled MetalFX
path.

## Current status

- Private repository: project-owner/MIXVI
- Main branch: `main`; `origin` is the private MIXVI repository and `upstream`
  is the public Halfwave repository.
- Rosetta 2 availability has been confirmed on the development Mac.
- A MIXVI launcher configures the Rosetta 2 path, Metal backend, 600p render
  scale, and 1080p output target.
- MIXVI starts under Rosetta 2 and reaches setup menus. The startup tests
  reproduced missing letters and the user reported flashing colors and an
  invisible intro. See the test results below.
- The x86_64 CrossOver Wine runtime and D3DMetal from Apple's GPTK are
  installed, and VIctory has built successfully.
- The x86_64 native Metal bridge is built. The launcher can rebuild it with
  either MinGW Clang or GCC if its artifacts are absent.

## Machine and game files

The current development machine is an Apple Silicon Mac16,1 with 16 GB of
unified memory. User-supplied game files are at
`/Volumes/KINGSTON/GTAXbox.v1.0.2.1` and must remain outside this Git repository.
Do not commit game executables, archives, assets, shaders, saves, keys, dumps,
or captures.

## Setup and launch

Install the VIctory toolchain once from this repository:

```sh
./setup.sh
```

The setup builds the x86_64 Wine runtime and requires Apple's Game Porting
Toolkit (GPTK) download for D3DMetal. If setup requests GPTK, download it from
[Apple Developer Downloads](https://developer.apple.com/download/all/?q=game%20porting%20toolkit),
put the `.dmg` in `~/Downloads`, and rerun the setup.

Launch from the Kingston game folder:

```sh
/Volumes/KINGSTON/GTAXbox.v1.0.2.1/Play-VIctory-mac.sh
```

Or point a repository clone to the game folder:

```sh
MIXVI_GAME_DIR="/Volumes/KINGSTON/GTAXbox.v1.0.2.1" tools/macos/play-mixvi.sh
```

For a 720p internal render upscaled to 1080p:

```sh
MIXVI_RENDER_PRESET=720p MIXVI_GAME_DIR="/Volumes/KINGSTON/GTAXbox.v1.0.2.1" tools/macos/play-mixvi.sh
```

For the D3DMetal comparison path under Rosetta 2, which showed the intro and
loading screen before the observed loading crash:

```sh
MIXVI_GPU=d3dmetal /Volumes/KINGSTON/GTAXbox.v1.0.2.1/Play-VIctory-mac.sh
```

This mode uses the game's existing upscaler as configured by Halfwave. The
MIXVI MetalFX path is available in the default `metal` mode.

The launcher forces x86_64 through `/usr/bin/arch -x86_64`, selects the Metal
backend, and targets a 1080p presentation from 600p by default or 720p when
selected. Check runtime output before treating any of these settings as
effective. Record which preset was used in every test result.

## Test results

Update this section and [CONTINUE-WITH-AI.md](CONTINUE-WITH-AI.md) after each
MIXVI test. Record date, machine and OS, commit, render mode, test scene and
duration, presented FPS, frame-time percentiles, memory use/pressure, shader
stalls, and visual issues. Keep failed and incomplete runs in the history too.

| Date | Build / scene | Render → output | FPS / frame time | Memory / pressure | Result |
|---|---|---|---|---|---|
| 2026-12-01 | `56a4bef`, 16 GB Mac16,1, macOS 26.7.3, startup and menus | 600p configured; 1504×816 actual window drawable | About 30 presents/s in later menu samples; about 33 ms average | About 9.9 GB in macOS `top` at startup; later Metal OOM at 13.3 GiB allocated against 11.8 GiB recommended | Missing glyphs captured, intro reported invisible, and GPU work failed during the later transition |
| 2026-12-01 | Native Metal with experimental media refresh | 600p configured | About 30 presents/s in menu samples | Metal ran out of memory near the loading transition | Matched the font atlas and nine video textures. Color blocks persisted. |
| 2026-12-01 | D3DMetal comparison, Series S | 600p configured, 1080p presentation cap | About 30 FPS at several startup intervals | No GPU OOM recorded in this run | User saw the intro and loading screen. Rosetta 2 then aborted with `EmulateForward`. |

Native Metal initialized MetalFX in spatial mode. The inspected early frames
submitted full-size display planes into a smaller window, so those frames did
not use MetalFX spatial upscaling. The 30 FPS gameplay and memory targets
remain unverified.

Do not claim the 30 FPS or roughly 10 GB unified-memory targets are met until
repeatable, matched gameplay runs support them. Change one supported
optimization at a time.

## Donor project evidence

These are statements from the separate projects, not results from MIXVI:

- Halfwave's upstream README reports 27.35 FPS in Mission 1 at 720p on an M5
  Pro with 64 GB. It does not predict results on this 16 GB machine.
- `gta6-native-macos-metal-rust` describes an experimental Rosetta 2 path and
  reports 2–4 FPS and roughly 8.8 GB GPU memory on its own runtime. Its settings
  are not drop-in Halfwave settings.
- `3r1-Native-Metal` describes an experimental native ARM64 route. Its published
  notes do not establish a controlled, sustained FPS gain. MIXVI keeps the
  user's Rosetta 2 requirement.

Review donor code, compatibility, and licensing before porting it. Preserve
source attribution and notices for all code that is adapted.

## Continuing with another AI

Clone the private project after signing in to an account authorized to access
it:

```sh
git clone MIXVI
```

Read [CONTINUE-WITH-AI.md](CONTINUE-WITH-AI.md), [MIXVI.md](MIXVI.md), and the
upstream agent notes in `AGENTS.md` before changing runtime code. At the end of
each work session, update this README and the continuation notes, commit the
project changes, and push them to the private repository. Never add the game
folder or its contents to Git.

## License

The Halfwave source is distributed under GPL-3.0; see [LICENSE](LICENSE).
This project retains upstream license and notices. Check each donor's license
and preserve its notices before copying or adapting code. MIXVI-specific work
is subject to the repository's applicable licensing terms.
