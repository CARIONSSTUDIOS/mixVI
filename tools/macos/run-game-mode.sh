#!/bin/bash
# Use a native macOS app bundle so Launch Services, Dock icon, name, and topbar
# controls work normally, and prewarm runs inline inside the same app.
# SUPPORTS_INLINE_PREWARM
set -eu
wine="$1"; app="$2"; shift 2
if [ -n "$(/usr/bin/lsappinfo find bundleID=org.mixvi.game)" ]; then
    echo 'mixVI is already running.' >&2
    exit 1
fi
script_dir="$(cd "$(dirname "$0")" && pwd -P)"
wine_root="$(cd "$(dirname "$wine")/.." && pwd -P)"
contents="$app/Contents"
host="$contents/MacOS/mixVI"
app_src="$script_dir/mixvi-app.swift"
stamp="${app}.stamp"

custom_icon=""
if [ -n "${MIX_APP_ICON:-}" ] && [ -f "$MIX_APP_ICON" ]; then
    custom_icon="$MIX_APP_ICON"
elif [ -f "$HOME/Library/Application Support/mixVI/launcher.icns" ]; then
    custom_icon="$HOME/Library/Application Support/mixVI/launcher.icns"
fi

fingerprint=$(
    # shasum prints filenames too. Use the same path for CLI and app callers.
    shasum -a 256 "$app_src" "$script_dir/run-game-mode.sh"
    if [ -n "$custom_icon" ]; then shasum -a 256 "$custom_icon"; fi
)

generate_default_icon() {
    local dest_icns="$1"
    local tmp_iconset
    tmp_iconset=$(mktemp -d /tmp/mixvi-icon.XXXXXX)
    local iconset="$tmp_iconset/mixVI.iconset"
    mkdir -p "$iconset"
    /usr/bin/swift - "$iconset" <<'SWIFT'
import AppKit
let outDir = CommandLine.arguments[1]
let sizes: [(Int, String)] = [
    (16, "icon_16x16.png"), (32, "icon_16x16@2x.png"),
    (32, "icon_32x32.png"), (64, "icon_32x32@2x.png"),
    (128, "icon_128x128.png"), (256, "icon_128x128@2x.png"),
    (256, "icon_256x256.png"), (512, "icon_256x256@2x.png"),
    (512, "icon_512x512.png"), (1024, "icon_512x512@2x.png"),
]
for (px, name) in sizes {
    let s = CGFloat(px)
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
    )!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let rect = NSRect(x: 0, y: 0, width: s, height: s)
    let pad = s * 0.08
    let bgRect = rect.insetBy(dx: pad, dy: pad)
    let path = NSBezierPath(roundedRect: bgRect, xRadius: s * 0.22, yRadius: s * 0.22)
    let grad = NSGradient(colors: [
        NSColor(calibratedRed: 0.14, green: 0.10, blue: 0.24, alpha: 1.0),
        NSColor(calibratedRed: 0.06, green: 0.05, blue: 0.11, alpha: 1.0),
    ])!
    grad.draw(in: path, angle: -90)
    NSColor(calibratedRed: 0.96, green: 0.48, blue: 0.72, alpha: 0.55).setStroke()
    path.lineWidth = max(1.0, s * 0.02)
    path.stroke()

    let title = "VI" as NSString
    let font = NSFont.systemFont(ofSize: s * 0.44, weight: .black)
    let attrs: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: NSColor(calibratedRed: 0.98, green: 0.72, blue: 0.86, alpha: 1.0),
    ]
    let tSize = title.size(withAttributes: attrs)
    title.draw(at: NSPoint(x: (s - tSize.width) / 2, y: (s - tSize.height) / 2), withAttributes: attrs)
    NSGraphicsContext.restoreGraphicsState()
    if let png = rep.representation(using: .png, properties: [:]) {
        try? png.write(to: URL(fileURLWithPath: (outDir as NSString).appendingPathComponent(name)))
    }
}
SWIFT
    /usr/bin/iconutil -c icns "$iconset" -o "$dest_icns"
    rm -rf "$tmp_iconset"
}

if [ "$(cat "$stamp" 2>/dev/null || true)" != "$fingerprint" ] || [ ! -x "$host" ] || ! codesign --verify "$app" 2>/dev/null; then
    mkdir -p "$contents/MacOS" "$contents/Resources"
    build_bin=$(mktemp "${app}.bin.XXXXXX")
    /usr/bin/swiftc -swift-version 5 -target "$(uname -m)-apple-macos14.0" "$app_src" -o "$build_bin"
    mv -f "$build_bin" "$host"
    chmod 755 "$host"
    rm -f "$contents/MacOS/wine"

    cat > "$contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>mixVI</string>
    <key>CFBundleIdentifier</key><string>org.mixvi.game</string>
    <key>CFBundleName</key><string>mixVI</string>
    <key>CFBundleDisplayName</key><string>mixVI</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>mixVI.icns</string>
    <key>CFBundleShortVersionString</key><string>1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.games</string>
    <key>LSSupportsGameMode</key><true/>
    <key>GCSupportsGameMode</key><true/>
    <key>NSDocumentsFolderUsageDescription</key><string>mixVI reads its checkout and launch configuration when you store them in Documents.</string>
    <key>NSRemovableVolumesUsageDescription</key><string>mixVI reads the game and shader caches you choose to store on an external drive.</string>
</dict>
</plist>
PLIST
    if [ -n "$custom_icon" ]; then
        install -m 644 "$custom_icon" "$contents/Resources/mixVI.icns"
    else
        generate_default_icon "$contents/Resources/mixVI.icns"
    fi
    plutil -lint -s "$contents/Info.plist"
    codesign --force --sign - "$app"
    touch "$app"
    printf '%s\n' "$fingerprint" > "$stamp"
fi
[ "$#" -gt 0 ] || exit 0

# Wine resolves its support files from its original installation.
export WINEDLLPATH="${WINEDLLPATH:+$WINEDLLPATH:}$wine_root/lib/wine"
export WINESERVER="${WINESERVER:-$wine_root/bin/wineserver}"
export MIX_GAME_MODE=1
export MIX_APP_NAME="mixVI"
export MIX_APP_ICON="$contents/Resources/mixVI.icns"
export MIXVI_WINE="$wine"
export MIXVI_EXE="$1"
config="${MIX_CONFIG:-mix.toml}"
if [ -f "$config" ]; then
    export MIX_CONFIG="Z:$(cd "$(dirname "$config")" && pwd -P)/$(basename "$config")"
fi

log_dir=$(mktemp -d /tmp/mixvi-play.XXXXXX)
printf 'mixVI logs at %s\n' "$log_dir" >&2
touch "$log_dir/stdout.log" "$log_dir/game.log" "$log_dir/launcher.log"
export MIXVI_LOG_DIR="$log_dir"

env_args=()
while IFS= read -r key; do
    case "$key" in
        MIX_*|MIXVI_*|WINE*|ROSETTA_*|MTL_*|SDL_*|RUST_LOG|DXC_LIB|TMPDIR)
            env_args+=(--env "$key=${!key}") ;;
    esac
done < <(compgen -e)

if [ "${MIX_LOG_WINDOW:-0}" = 1 ]; then
    /usr/bin/osascript \
        -e 'on run argv' \
        -e 'set logDir to item 1 of argv' \
        -e 'tell application "Terminal"' \
        -e 'activate' \
        -e 'do script "printf '\''\\033]0;mixVI Live Log\\007'\''; tail -q -n +1 -F " & quoted form of (logDir & "/launcher.log") & " " & quoted form of (logDir & "/stdout.log") & " " & quoted form of (logDir & "/game.log")' \
        -e 'end tell' \
        -e 'end run' \
        "$log_dir" >/dev/null 2>&1 || true
fi

tail -q -n +1 -F "$log_dir/launcher.log" "$log_dir/stdout.log" "$log_dir/game.log" &
log_reader=$!
finish_launch() {
    printf '\n--- mixVI exited ---\n' >> "$log_dir/stdout.log" 2>/dev/null || true
    kill "$log_reader" 2>/dev/null || true
    if [ "${MIX_METAL_PRUNE_SCRATCH:-0}" = 1 ]; then
        sh "$script_dir/metal-scratch-cleanup.sh" || true
    fi
}
trap finish_launch EXIT
/usr/bin/open -n -W -a "$app" "${env_args[@]}" --args "$@" &
launch=$!
stop() {
    app_pid=$(/usr/bin/lsappinfo info -only pid org.mixvi.game | sed -n 's/^"pid"=\([0-9][0-9]*\)$/\1/p')
    if [ -n "$app_pid" ]; then
        kill -TERM "$app_pid" 2>/dev/null || true
    fi
    kill "$launch" 2>/dev/null || true
    exit 130
}
trap stop INT TERM
wait "$launch" || exit "$?"
# Launch Services reports whether it opened the app, even if the app's
# child then fails. The app hands the child's exit status back here.
app_status=""
if [ -r "$log_dir/exit-status" ]; then
    IFS= read -r app_status < "$log_dir/exit-status" || app_status=""
fi
case "$app_status" in
    ''|*[!0-9]*) echo 'mixVI exited without a valid child status. See the launcher log.' >&2; exit 1 ;;
esac
if [ "${#app_status}" -gt 3 ] || [ "$app_status" -gt 255 ]; then
    echo 'mixVI exited with an invalid child status. See the launcher log.' >&2
    exit 1
fi
exit "$app_status"
