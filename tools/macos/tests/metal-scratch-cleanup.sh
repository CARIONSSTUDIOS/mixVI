#!/bin/sh
# Exercise the deletion rules on a fixture, never on the user's cache.
set -eu
script=$(dirname "$0")/../metal-scratch-cleanup.sh
eval "$(sed -n '/^prune_scratch() {$/,/^}$/p; /^scratch_age_floor() {$/,/^}$/p' "$script")"
fixture=$(mktemp -d "${TMPDIR:-/tmp}/mixvi-scratch-test.XXXXXXXX")
trap 'rm -rf "$fixture"' EXIT
fixture=$(cd "$fixture" && pwd -P)
cache="$fixture/com.apple.gpuarchiver"
mkdir -p "$cache/gpuarchiver-123abc" "$cache/gpuarchiver-fedcba" \
    "$cache/other/gpuarchiver-456abc" "$fixture/archives"
ln -s "$fixture/archives" "$cache/gpuarchiver-aabbcc"
ln -s "$cache" "$fixture/linked-cache"
touch "$fixture/archives/pipelines.metallib" "$cache/gpuarchiver-123abc/PersistentState"
touch -t 200001010000 "$cache/gpuarchiver-123abc" "$cache/other/gpuarchiver-456abc"

age=$(scratch_age_floor 501 <<'PS'
  501  1-02:04:10 /Applications/CrossOver.app/bin/wineserver
  501  03:30:25 C:\windows\system32\winedevice.exe
  501  12:35 mix.exe
  502  2-00:00:00 /opt/bin/wine
  501  3-00:00:00 /bin/zsh
PS
)
[ "$age" = 1567 ]
[ "$(printf '  501 00:10 /bin/zsh\n' | scratch_age_floor 501)" = 2 ]
prune_scratch "$fixture/linked-cache" 2
[ -d "$cache/gpuarchiver-123abc" ]
prune_scratch "$cache" 2
[ ! -e "$cache/gpuarchiver-123abc" ]
[ -d "$cache/gpuarchiver-fedcba" ]
[ -d "$cache/other/gpuarchiver-456abc" ]
[ -L "$cache/gpuarchiver-aabbcc" ]
[ -f "$fixture/archives/pipelines.metallib" ]
printf 'Metal scratch cleanup checks passed\n'
