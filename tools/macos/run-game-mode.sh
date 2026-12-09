#!/bin/bash
# Use an app bundle so Launch Services can identify the existing Wine process as mixVI.
set -eu
wine="$1"; app="$2"; shift 2
if [ -n "$(/usr/bin/lsappinfo find bundleID=org.mixvi.game)" ]; then
    echo 'mixVI is already running.' >&2
    exit 1
fi
wine_root="$(cd "$(dirname "$wine")/.." && pwd -P)"
contents="$app/Contents"
host="$contents/MacOS/wine"
stamp="${app}.stamp"
icon="$HOME/Library/Application Support/mixVI/launcher.icns"
fingerprint=$(
    shasum -a 256 "$wine" "$0"
    if [ -f "$icon" ]; then shasum -a 256 "$icon"; fi
)
if [ "$(cat "$stamp" 2>/dev/null || true)" != "$fingerprint" ] || ! codesign --verify "$app" 2>/dev/null; then
    mkdir -p "$contents/MacOS"
    install -m 755 "$wine" "$host"
    cat > "$contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>wine</string>
    <key>CFBundleIdentifier</key><string>org.mixvi.game</string>
    <key>CFBundleName</key><string>mixVI</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.games</string>
    <key>LSSupportsGameMode</key><true/>
    <key>GCSupportsGameMode</key><true/>
</dict>
</plist>
PLIST
    if [ -f "$icon" ]; then
        mkdir -p "$contents/Resources"
        install -m 644 "$icon" "$contents/Resources/mixVI.icns"
        /usr/libexec/PlistBuddy -c 'Add :CFBundleIconFile string mixVI.icns' "$contents/Info.plist"
    elif [ -f "$contents/Resources/mixVI.icns" ]; then
        unlink "$contents/Resources/mixVI.icns"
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
export VICTORY_GAME_MODE=1
config="${VICTORY_CONFIG:-victory.toml}"
if [ -f "$config" ]; then
    export VICTORY_CONFIG="Z:$(cd "$(dirname "$config")" && pwd -P)/$(basename "$config")"
fi

# A direct exec leaves Wine anonymous in RunningBoard, even in fullscreen.
# Launch the signed bundle with Launch Services and forward runtime settings.
log_dir=$(mktemp -d /tmp/mixvi-play.XXXXXX)
printf 'mixVI logs at %s\n' "$log_dir" >&2
touch "$log_dir/stdout.log" "$log_dir/game.log"
env_args=()
while IFS= read -r key; do
    case "$key" in
        VICTORY_*|WINE*|ROSETTA_*|MTL_*|SDL_*|RUST_LOG|DXC_LIB|TMPDIR)
            env_args+=(--env "$key=${!key}") ;;
    esac
done < <(compgen -e)

if [ "${VICTORY_LOG_WINDOW:-0}" = 1 ]; then
    /usr/bin/osascript \
        -e 'on run argv' \
        -e 'set logDir to item 1 of argv' \
        -e 'tell application "Terminal"' \
        -e 'activate' \
        -e 'do script "printf '\''\\033]0;mixVI Live Log\\007'\''; tail -q -n +1 -F " & quoted form of (logDir & "/stdout.log") & " " & quoted form of (logDir & "/game.log")' \
        -e 'end tell' \
        -e 'end run' \
        "$log_dir" >/dev/null 2>&1 || true
fi

tail -q -n +1 -F "$log_dir/stdout.log" "$log_dir/game.log" &
log_reader=$!
trap 'printf "\n--- mixVI exited ---\n" >> "$log_dir/stdout.log" 2>/dev/null || true; kill "$log_reader" 2>/dev/null || true' EXIT
/usr/bin/open -n -W --arch x86_64 -a "$app" --stdout "$log_dir/stdout.log" \
    --stderr "$log_dir/game.log" "${env_args[@]}" --args "$@" &
launch=$!
stop() {
    # This invocation checked that no mixVI process was running before launch.
    app_pid=$(/usr/bin/lsappinfo info -only pid org.mixvi.game | sed -n 's/^"pid"=\([0-9][0-9]*\)$/\1/p')
    if [ -n "$app_pid" ]; then
        kill -TERM "$app_pid" 2>/dev/null || true
    fi
    kill "$launch" 2>/dev/null || true
    exit 130
}
trap stop INT TERM
wait "$launch"
