# MIXVI

Private working copy for the Kingston GTA Xbox folder and its macOS VIctory
runtime setup.

The initial source snapshot is based on the linked Halfwave checkout at commit
`d86782735f988a39289b1ab71d1f455adb882db8`; the private repo preserves the
upstream license and notices.

To continue from another AI or machine, authenticate that environment to the
GitHub account and clone this private repo:

```sh
git clone MIXVI
```

Private GitHub access is not automatic for every AI product; that environment
must be authorized to the account or use a local clone.

## Target

- Run the Xbox Series game folder with the `series-s` profile.
- Use a 600p or 720p internal render, selected by measured A/B runs, and
  upscale with MetalFX spatial to a 1080p presentation target.
- Run the x86_64 VIctory/Wine game and shader path under Rosetta 2.
- Work toward 30 real gameplay FPS while keeping gameplay unified-memory use
  around the Xbox Series S 10 GB class; record actual peak use during each run.

The Series S has 10 GB GDDR6 split between two bandwidth regions. That number
does not directly equal a Mac's unified-memory working set or the amount a game
can use while macOS and other apps are running.

## Run

The Kingston game dump stays outside this Git repository. On the current Mac:

```sh
/Volumes/KINGSTON/GTAXbox.v1.0.2.1/Play-VIctory-mac.sh
```

Or, from a clone of this private repository:

```sh
MIXVI_GAME_DIR="/Volumes/KINGSTON/GTAXbox.v1.0.2.1" tools/macos/play-mixvi.sh
```

Set `MIXVI_RENDER_PRESET=720p` before that command to compare 1280×720 internal
rendering. Both presets target 1920×1080 presentation with MetalFX spatial.

The launcher currently sets `VICTORY_OUTPUT=1920x1080`,
`VICTORY_RENDER_SCALE=0.555556` (1066×600 render targets),
`VICTORY_UI_SIZE=auto`, `VICTORY_GPU=metal`, and `VICTORY_METALFX=spatial`, then
forces the runner through `/usr/bin/arch -x86_64`. A 720p internal render is an
alternative for measured A/B runs. The MetalFX presentation scaler only runs
when the drawable is larger than its source plane; confirm this from runtime
logs before claiming the output is being upscaled.

## Setup prerequisite

Run `./setup.sh` once from this repository. It installs the project's Homebrew
toolchain, builds an x86_64 Wine runtime, and adds D3DMetal from Apple's Game
Porting Toolkit. Apple requires an Apple Developer sign-in to download GPTK;
leave the downloaded `.dmg` in `~/Downloads` and rerun setup if it stops there.
The launcher builds the native Metal bridge when its artifacts are missing.

## Performance and memory evidence

- The linked Halfwave README reports 27.35 FPS in Mission 1 at 720p on an M5 Pro
  with 64 GB; this does not establish performance on the current 16 GB Mac.
- The separate `gta6-native-macos-metal-rust` repository reports 2–4 FPS and
  about 8.8 GB GPU memory on its own runtime. Its memory flags are not drop-in
  settings for Halfwave.
- The separate `3r1-Native-Metal` project reports no controlled sustained-FPS
  gain and marks its latest ARM64 runtime candidate compile-only.

These repos are research references, not proof of the 30 FPS / 10 GB target.
Use the same warm gameplay scene for each A/B change. Record real presented
FPS, frame-time percentiles, process/GPU memory, system memory pressure, shader
stalls, and visual errors. Change one supported setting at a time; compare 600p
and 720p renders with the same 1080p MetalFX presentation target. Update
`README.md` with MIXVI results after each test.

## Continuation rule

At the end of each MIXVI work session, update `MIXVI.md` and
`CONTINUE-WITH-AI.md` with changes, setup/runtime status, evidence, and the next
step. Commit and push the current project state to the private `project-owner/MIXVI`
repository so another AI session can resume from GitHub.

## Guardrails

- Do not add the game executable, archives, shaders, saves, keys, captures, or
  other proprietary game content to this repository.
- Keep the upstream Halfwave license and notices intact.
- Do not transplant settings from the other runtime forks without confirming
  the setting exists and has the same meaning here.
- No runtime launch has yet verified the 600p/720p targets, MetalFX
  source/drawable sizes, visual output, FPS, or memory footprint.
