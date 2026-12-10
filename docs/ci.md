# Continuous integration

CI runs on this repository's own Mac (a self-hosted GitHub Actions runner).
The account's included hosted-runner allowance is exhausted, and hosted jobs
are refused before they start, so the workflows no longer use
`windows-latest` or `ubuntu-latest` on every push. Self-hosted runners are
free and skip that billing gate. See `docs/macos.md` for building locally.

## What runs where

| Workflow | Runner | Trigger |
|----------|--------|---------|
| `CI` | `self-hosted, macOS, ARM64, mixvi` | PRs, pushes to `main`, manual |
| `Fleet CI` | same | PRs/pushes touching fleet files |
| `Fleet queue` | same | fleet issue and comment events |
| `Fleet leases` | same | hourly, manual |
| `CI (Windows)` | `windows-latest` | manual only |

`CI` runs native Clippy (default and all-features, `-D warnings`) and the
full test suite, including the serialized WARP `mix_gpu` tests.
Rustfmt is not enforced (the tree is not currently rustfmt-clean).
The Windows/WARP run is kept as `CI (Windows)` for manual use; it consumes
hosted minutes, so it will not start until the allowance resets or a payment
method is added.

## Runner

The runner is installed at `~/actions-runner-mixvi` and registered for this
repository only, with the labels `self-hosted`, `macOS`, `ARM64`, and
`mixvi`. Its LaunchAgent starts it at login. The Mac must be awake and online
before a job can start.

```sh
cd ~/actions-runner-mixvi
./svc.sh status
./svc.sh start
./svc.sh stop
```

Find the runner logs under `~/Library/Logs/` in the folder named for your runner and repository. Redact those identifiers when sharing logs.

The runner needs:

- Xcode command line tools (`git`, `clang`, the macOS SDK)
- `rustup` with the toolchain pinned in `rust-toolchain.toml` (including its
  `x86_64-pc-windows-msvc` target and `clippy`)
- `shellcheck` for the fleet scripts
- `gh`, `jq`, `shasum`, and standard macOS tools

Install missing tools with Homebrew, then restart the service. The workflow
puts the pinned toolchain's `bin` directory on `PATH` itself; the runner does
not use `~/.cargo` shims.

## Updating the runner

1. Stop the service with `./svc.sh stop`.
2. Download the latest `actions-runner-osx-arm64-*.tar.gz` from
   <https://github.com/actions/runner/releases>, and check its SHA-256
   against the release notes.
3. Extract the tarball in `~/actions-runner-mixvi`; the existing `.runner`,
   `.credentials`, and `_work` files are kept.
4. Start the service with `./svc.sh start` and confirm with `./svc.sh status` and `gh api "repos/$repo_slug/actions/runners"`, where `repo_slug` is the repository's `OWNER/REPO`.

If the runner must be registered again, choose a runner name that does not identify your machine. Run the configuration from a local shell and keep the registration token out of reports.

```sh
repo_slug="OWNER/REPO"
runner_token=$(gh api -X POST "repos/$repo_slug/actions/runners/registration-token" --jq .token)
./config.sh --url "https://github.com/$repo_slug" --token "$runner_token" \
  --name mixvi-macos-runner --labels mixvi --unattended --replace
unset runner_token
```

## Security

Keep the repository private. A self-hosted runner executes the checked-out
repository's code on this Mac, including workflow files from branches pushed
by collaborators. Do not share this runner with other repositories, and do
not make the repository public while it is attached.
