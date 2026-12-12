# Contributing to Mix for macOS

mixVI runs the Xbox Series title on Apple Silicon using a local copy supplied by the player. Contributions to performance, rendering, compatibility, documentation and reproducible testing are welcome.

## Asset policy

Nothing from the game is ever committed. That covers executables, DLLs, shaders, textures, audio, keys, dumps, decrypted files and screenshots of game content. Everything is built from files that the user supplies on their own machine. A check called `cargo xtask policy` enforces this on every commit, and pull requests that break it are closed. Please also do not post or link game files in issues.

D3DMetal and anything else from Apple's Game Porting Toolkit stays out of the repository too, because Apple's licence does not allow sharing it.

## Getting started

Follow [Setup](README.md#set-up) to build the project from source. Use the [reproduction guide](docs/reproduce-mixvi.md) to compare gameplay changes under the same profile.

```bash
cargo test --workspace
```

```bash
WINEDLLOVERRIDES="d3d12,d3d12core,dxgi=b" tools/macos/test-wine.sh --workspace --no-fail-fast
cargo xtask policy
```

Run the [native Metal tests](docs/reproduce-mixvi.md#verify-the-native-metal-build) for changes to the Metal backend. The Wine suite skips bridge-dependent tests when it cannot load the bridge.

Read [docs/macos.md](docs/macos.md) for how the port works and what was already found, and [docs/architecture.md](docs/architecture.md) for Mix itself.

## Where help is needed

These are the open areas, roughly from most to least useful.

- **World rendering.** Track late textures, missing geometry, and lighting or shadow errors with matched captures of the same scene. A fix should preserve the other passes and survive a fresh shader and pipeline build.
- **D3DMetal differences.** Metal and the console GPU disagree in small ways, as `sin(NaN)` showed. A test that passes on Windows and fails under D3DMetal usually points at one of these. Find it, fix it in the translator or the GPU layer, and add a test.
- **Speed.** Measure frame pacing and unified memory as well as FPS. The priority is the native Metal path on the base M4 with 16 GB, including the opening and the flashback transition.
- **A native Mac host.** The long-term route replaces Wine with a native macOS host and a Metal backend. It is described at the end of `docs/macos.md`, and design discussion in an issue is welcome before any code.
- **Setup and packaging.** Making `setup.sh` faster or more robust, or turning it into a Mac app, helps everyone who is not a developer.
- **Testing on other Macs.** Results from M1, M2 and M3 machines, and from different macOS versions, help a lot. Open an issue with your Mac model, your macOS version and the output of both test runs. The [Mac test fleet](docs/fleet.md) does this for you: it takes a task from the issues, runs both suites and posts the counts.

## Making a change

1. Create a feature branch from the upstream `dev` branch. Use a fork if you need one.
2. Keep each commit small, with a short subject line that says what it changes, such as `fix(gpu): keep the clamp's budget per list`.
3. Add or update a test when you change behaviour. GPU behaviour is best tested under Wine with D3DMetal, as in the second command above.
4. Run `cargo fmt`, `cargo clippy` and both test runs.
5. Open a pull request with `dev` as the base. Include what changed, why, and how you tested the current revision. A repository owner reviews it and merges it after the applicable checks pass.

## Review and release

Use pull requests for all changes to `dev` and `main`. Only repository owners merge into those branches.

For a release, open a PR from this repository's `dev` into `main`. The owner merging it must confirm that the current revision has an approval, passing CI, and recorded results for any applicable Mac runtime or gameplay checks. Use a merge commit to preserve the shared branch history. See the [maintainer workflow](DEVELOPING.md#pull-requests).

## Reporting a problem

Include the commit, Mac model, unified memory, macOS version, toolkit version, and the relevant settings. Share the smallest log excerpt that shows the failure, with usernames, machine names, local paths, credentials, identifiers and title data redacted. Report the scene and elapsed time for visual or frame-pacing fixes. Keep screenshots and complete runtime logs local.

For upstream ports, name the project, author, commit and licence in the pull request. Retain the source notices and update [Credits](CREDITS.md) when incorporating work from a new source.

## Licence

This project is licensed under GPL-3.0, like VIctory, which it is built on. By contributing, you agree that your work is shared under the same licence.
