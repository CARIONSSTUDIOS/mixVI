#!/bin/sh
# Builds the mixVI Launcher app from tools/macos/launcher/*.swift into
# target/mixVI Launcher.app and opens it. Only the Xcode command line tools
# are needed; the sources also open in Xcode as plain Swift files.
#
#   tools/macos/launcher.sh            build if changed, then open
#   tools/macos/launcher.sh --build    build only
#   tools/macos/launcher.sh --check    print the checks the window shows
#
# The app keeps no game data. It edits game_dir in mix.toml and starts
# tools/macos/play-main-mac.sh with MIX_MIXVI_PROFILE=1. An icon at
# ~/Library/Application Support/mixVI/launcher.icns (or MIXVI/launcher.icns)
# is used when present.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd -P)
src="$root/tools/macos/launcher"
app="$root/target/mixVI Launcher.app"
bin="$app/Contents/MacOS/MIXVILauncher"
icon="$HOME/Library/Application Support/mixVI/launcher.icns"
[ -f "$icon" ] || icon="$HOME/Library/Application Support/MIXVI/launcher.icns"

stale=0
[ -x "$bin" ] && [ -f "$app/Contents/Resources/mixVI.icns" ] || stale=1
for f in "$src"/*.swift "$0" "$icon"; do
    [ -f "$f" ] && [ "$f" -nt "$bin" ] && stale=1
done

if [ "$stale" = 1 ]; then
    echo "launcher.sh: building $app" >&2
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    build=$(mktemp "$root/target/mixvi-launcher.XXXXXXXX")
    if ! swiftc -O -swift-version 5 -parse-as-library -target arm64-apple-macos15.0 \
        "$src"/*.swift -o "$build"; then
        rm -f "$build"
        echo "launcher.sh: the Swift build failed" >&2
        exit 1
    fi
    mv "$build" "$bin"
    cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>MIXVILauncher</string>
    <key>CFBundleIdentifier</key><string>org.mixvi.launcher</string>
    <key>CFBundleName</key><string>mixVI</string>
    <key>CFBundleDisplayName</key><string>mixVI</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>1.1</string>
    <key>CFBundleVersion</key><string>2</string>
    <key>LSMinimumSystemVersion</key><string>15.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.games</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
    if [ -f "$icon" ]; then
        install -m 644 "$icon" "$app/Contents/Resources/mixVI.icns"
    elif [ -f "$app/Contents/Resources/mixVI.icns" ] && [ "$app/Contents/Resources/mixVI.icns" -nt "$src/Icon.swift" ]; then
        : # reuse existing generated .icns when Icon.swift has not changed
    else
        # The icon the app draws itself, at every size an .icns holds.
        set_dir=$(mktemp -d "$root/target/mixvi-icon.XXXXXXXX")
        trap 'rm -rf "$set_dir"' EXIT
        iconset="$set_dir/mixVI.iconset"
        mkdir "$iconset"
        "$bin" --write-icon "$set_dir/1024.png"
        for s in 16 32 128 256 512; do
            sips -z $s $s "$set_dir/1024.png" --out "$iconset/icon_${s}x${s}.png" > /dev/null
            d=$((s * 2))
            sips -z $d $d "$set_dir/1024.png" --out "$iconset/icon_${s}x${s}@2x.png" > /dev/null
        done
        iconutil -c icns "$iconset" -o "$app/Contents/Resources/mixVI.icns"
        rm -rf "$set_dir"
        trap - EXIT
    fi
    /usr/libexec/PlistBuddy -c 'Add :CFBundleIconFile string mixVI.icns' "$app/Contents/Info.plist"
    plutil -lint -s "$app/Contents/Info.plist"
    codesign --force --sign - "$app"
    touch "$app"
fi

case "${1:-}" in
    --build) ;;
    --check) shift; exec "$bin" --check "$@" ;;
    *) open "$app" ;;
esac
