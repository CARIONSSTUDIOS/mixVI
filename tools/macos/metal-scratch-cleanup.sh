#!/bin/sh
# Metal leaves one disposable gpuarchiver directory per archive save.
set -eu

prune_scratch() {
    root="$1"
    minutes="$2"
    [ -d "$root" ] && [ -O "$root" ] && [ ! -L "$root" ] || return 0
    # Do not traverse a symlink in the path to the shared CrossOver cache.
    [ "$(cd "$root" && pwd -P)" = "$root" ] || return 0
    /usr/bin/find -E "$root" -maxdepth 1 -type d -user "$(id -u)" \
        -regex '.*/gpuarchiver-[0-9a-f]{6}' -mmin "+$minutes" \
        -exec /bin/rm -rf -- {} +
}

scratch_age_floor() {
    /usr/bin/awk -v uid="$1" '
    $1 == uid {
        command = tolower($NF)
        sub(/^.*[\/\\]/, "", command)
        if (command !~ /^(wine|mix\.exe$|victory\.exe$|winmac\.exe$)/) next
        elapsed = $2
        days = 0
        if (index(elapsed, "-")) {
            split(elapsed, parts, "-")
            days = parts[1]
            elapsed = parts[2]
        }
        n = split(elapsed, parts, ":")
        seconds = 0
        for (i = 1; i <= n; i++) seconds = seconds * 60 + parts[i]
        seconds += days * 86400
        if (seconds > oldest) oldest = seconds
    }
    END { print int((oldest + 59) / 60) + 2 }
    '
}

# A running Wine session may still be writing an archive. Only delete
# directories older than every such session, with two extra minutes to allow
# the compiler service to finish after Wine exits.
processes=$(/bin/ps -axo uid=,etime=,comm= 2>/dev/null) || exit 0
minutes=$(printf '%s\n' "$processes" | scratch_age_floor "$(id -u)")
user_cache=$(/usr/bin/getconf DARWIN_USER_CACHE_DIR 2>/dev/null) || exit 0
case "$user_cache" in /var/folders/*/C/|/private/var/folders/*/C/) ;; *) exit 0 ;; esac
user_cache=$(cd "$user_cache" && pwd -P) || exit 0
prune_scratch "$user_cache/com.codeweavers.CrossOver.wineloader/com.apple.gpuarchiver" "$minutes"
