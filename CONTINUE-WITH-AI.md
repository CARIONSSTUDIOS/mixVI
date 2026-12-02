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

## Project goal

Run the Xbox x64 game process under Wine and Rosetta 2 on the user's 16 GB Apple Silicon Mac, render internally at 600p or 720p, upscale to 1080p with MetalFX, reach sustained 30 fps, and keep unified-memory use comparable to Xbox Series S. These are targets, not achieved results.

ViMac's current README reports 15–23 fps and about 10.4–10.8 GB steady GPU device memory on a different 18 GB M3 Pro. Do not present that as a result for the user's machine. Validate every target with local runs and update the main README with measured results after tests.

## Project lineage and reference repositories

The Radicle ViMac checkout documents its fork lineage from `0xjohnnydev/VIctory-macOS-halfwave50`, itself based on `halfwave50/VIctory-macOS-halfwave50`. The original MIXVI plan also named these source inputs:

- Main code reference: <https://github.com/julianships/VIctory-macOS-halfwave50>
- Optimization reference: <https://github.com/fabriziodee/3r1-Native-Metal>
- Optimization/code reference: <https://github.com/Deya012/gta6-native-macos-metal-rust>

Review licenses and provenance before carrying code over. Keep the README clear about which code has actually been integrated.

## Build and run

- Start with `README.md`, `DEVELOPING.md`, `WHATS-NEW.md`, `docs/macos.md`, and `docs/architecture.md`.
- `./setup.sh` installs/builds the Mac toolchain and builds the Windows x64 executable. It checks for Rosetta 2.
- Configure `game_dir` in `victory.toml` to the user's external game folder. Never copy game files into Git.
- Run with the documented launcher: `tools/macos/play-main-mac.sh <game executable> --console series-s`.
- An opt-in MetalFX spatial pass has been ported into `tools/macos/metal-bridge.sh`: `VICTORY_METALFX=spatial`, optional `VICTORY_METALFX_OUTPUT=1920x1080`, and `VICTORY_METALFX_TRACE=1`. It is off by default. The x86_64 bridge compiles and weak-links MetalFX, but the feature and visible output have not been validated in a game run from this base. Do not infer success from compilation or a completed MetalFX command buffer alone; inspect output and confirm visible game frames.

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
- Started `./setup.sh` to rebuild the Wine x64 toolchain after clearing the old build outputs. It has built the x64 dependency libraries and is compiling CrossOver Wine; progress log is `/tmp/mixvi-vimac-radicle-setup.log`.
- No game assets, game run logs, or captures were added to the repository.
- Next: let `./setup.sh` finish, then wire and run the complete x64 shader/game pipeline using the user's external game folder. Validate visible frames, the 600p/720p-to-1080p MetalFX path, performance, and memory. Set up a user-owned Radicle identity before publishing a fork.
