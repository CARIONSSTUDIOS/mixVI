#!/bin/sh
# Exercise the real preparation gate with synthetic files and a fake compiler.
set -eu

root=$(cd "$(dirname "$0")/../../.." && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
mkdir -p bridge/x86_64-windows bridge/x86_64-unix title
touch bridge/x86_64-windows/mix_metal.dll bridge/x86_64-unix/mix_metal.so
touch converter.dylib mix.exe title/title.exe title/shaders.rpf
printf '# initial config\n' > mix.toml

cat > fake-wine <<'SH'
#!/bin/sh
set -eu
printf 'compile\n' >> calls
shader_dir="$MIX_METAL_CACHE/shaders/test"
archive_dir="$MIX_METAL_CACHE/metal-cache-v1-fixture"
mkdir -p "$shader_dir/00" "$archive_dir"
printf 'fixture\n' > "$shader_dir/00/entry"
printf 'fixture\n' > "$archive_dir/pipelines.metallib"
printf 'cache        %s (1 MB)\n' "$shader_dir"
printf '2 of 2 pipelines to make (100%%), 1 s; %s native Metal states resolved\n' "$FIXTURE_RESOLVED"
printf 'pipelines    2 in the pack, 1 s: %s native Metal pipeline states resolved (complete)\n' "$FIXTURE_RESOLVED"
SH
chmod +x fake-wine

export WINEPREFIX="$scratch/prefix" MIX_PREWARM_WINDOW=0
export MIX_METAL_CACHE="$scratch/cache" MIX_MSC_LIB="$scratch/converter.dylib"
export MIX_METAL_DLL="Z:$scratch/bridge/x86_64-windows/mix_metal.dll"
export FIXTURE_RESOLVED=2

prepare() {
    sh "$root/tools/macos/prewarm-metal.sh" "$scratch/fake-wine" "$scratch/mix.exe" "$scratch/title/title.exe"
}

MIX_PREWARM_LOG_FILE="$scratch/prepare.log" prepare
MIX_PREWARM_LOG_FILE="$scratch/launch.log" MIX_CONFIG="Z:$scratch/mix.toml" MIX_GAME_MODE=1 MIX_APP_NAME=mixVI prepare
test "$(wc -l < calls | tr -d ' ')" = 1
grep -qx 'mixVI prewarm reused' "$scratch/launch.log"

printf '# changed config\n' >> mix.toml
if FIXTURE_RESOLVED=1 MIX_PREWARM_LOG_FILE="$scratch/partial.log" prepare; then
    echo 'incomplete preparation unexpectedly passed' >&2
    exit 1
fi
FIXTURE_RESOLVED=2 MIX_PREWARM_LOG_FILE="$scratch/retry.log" prepare
test "$(wc -l < calls | tr -d ' ')" = 3
