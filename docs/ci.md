# Continuous integration

GitHub Actions runs the MIXVI workflows on standard GitHub-hosted runners
under the `mixVITeam` organization. The private repository uses the
organization's GitHub Actions allowance.

| Workflow | Runner | Trigger |
|----------|--------|---------|
| `CI` | `macos-15` (Apple Silicon) | PRs, pushes to `dev` and `main`, manual |
| `Fleet CI` | `ubuntu-24.04` | PRs and pushes to `dev` and `main` touching fleet files, manual |
| `Fleet queue` | `ubuntu-24.04` | fleet issue and comment events |
| `Fleet leases` | `ubuntu-24.04` | hourly, manual |
| `CI (Windows)` | `windows-latest` | manual only |

`CI` installs the Rust toolchain pinned in `rust-toolchain.toml`, runs Clippy
on the default and all-features builds, and runs the native test suite with
the `mix_gpu` tests serialized. The manual Windows workflow covers D3D12 WARP.
For PRs targeting `main`, the `check` job also verifies that the source is
this repository's `dev` branch. See the [review and release workflow](../DEVELOPING.md#pull-requests).

The hosted workflows use the repository source and test fixtures. See
[macOS port status](macos.md) for local runtime setup.

The hosted fleet workflows lint and test the scripts, process issue events,
and expire leases. Fleet participants still run the hardware-specific tests
described in the [Mac test fleet guide](fleet.md) on their own Macs.
