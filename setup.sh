#!/bin/zsh
# One-step setup of Mix for macOS on an Apple Silicon Mac.
#
#   ./setup.sh
#
# It installs the tools it needs with Homebrew, builds an x86_64 Wine from
# CodeWeavers' CrossOver source, adds Apple's D3DMetal from the Game Porting
# Toolkit in your Downloads folder, and builds Mix. Run it again at any
# time: finished steps are skipped. The first run takes about an hour.
set -eu
ROOT="${0:A:h}"
cd "$ROOT"
say() { print -P "%F{cyan}==>%f $*"; }
die() { print -P "%F{red}error:%f $*" >&2; exit 1; }

# 1. The Mac itself.
[[ $(uname -m) == arm64 ]] || die "this needs an Apple Silicon Mac (M1 or newer)"
(( ${$(sw_vers -productVersion)%%.*} >= 15 )) || die "this needs macOS 15 Sequoia or newer"
arch -x86_64 /usr/bin/true 2> /dev/null || die "Rosetta 2 is missing. Install it with: softwareupdate --install-rosetta"
xcode-select -p > /dev/null 2>&1 || die "the Xcode command line tools are missing. Install them with: xcode-select --install"
command -v brew > /dev/null || die "Homebrew is missing. Install it from https://brew.sh and run ./setup.sh again"
# The first run builds Wine and needs about 15 GB. Later runs reuse that build,
# so only check the space before Wine exists.
if [[ ! -x $ROOT/target/wine-cx/bin/wine ]]; then
  free_gb=$(( $(df -Pk "$ROOT" | awk 'NR == 2 { print $4 }') / 1024 / 1024 ))
  (( free_gb >= 15 )) || die "the first setup needs about 15 GB free and this disk has ${free_gb} GB. Free some space and run ./setup.sh again"
fi

# 2. Tools from Homebrew.
BREW="$(brew --prefix)"
wanted=(rustup llvm lld mingw-w64 bison flex pkgconf)
missing=()
for f in $wanted; do brew list --formula "$f" > /dev/null 2>&1 || missing+=("$f"); done
if (( ${#missing} )); then
  say "installing ${missing[*]} with Homebrew"
  # brew exits with an error when a post-install step fails, even if the
  # formula itself installed (rustup's can fail on a completion link it may
  # not write). Ask Homebrew what is installed instead of trusting the exit.
  brew install "${missing[@]}" || true
  failed=()
  for f in $missing; do brew list --formula "$f" > /dev/null 2>&1 || failed+=("$f"); done
  (( ${#failed} == 0 )) || die "Homebrew could not install ${failed[*]}. See its output above, fix that and run ./setup.sh again"
fi
export PATH="$BREW/opt/rustup/bin:$PATH"

# 3. Rust with the Windows target Mix is built for on a Mac.
say "setting up Rust"
rustup show active-toolchain > /dev/null 2>&1 || rustup toolchain install "$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)" --profile minimal
rustup target add x86_64-pc-windows-gnullvm > /dev/null

# Wine's build breaks on paths with spaces, so the large build folders live
# under a space-free link in the cache folder. There is one link for every
# checkout, so it names whichever checkout ran setup last (a fleet task's
# too): the build goes through it, and tools/macos/mix.sh and
# test-wine.sh take this checkout's own target/wine-cx first.
ALIAS="$HOME/Library/Caches/mix-macos"
mkdir -p "$ALIAS" "$ROOT/target"
ln -sfn "$ROOT/target" "$ALIAS/target"
WINE_DIR="$ALIAS/target/wine-cx"

# 4. x86_64 libraries for Wine.
say "building the x86_64 libraries Wine needs (about 10 minutes the first time)"
tools/macos/build-deps.sh "$ALIAS/target/deps-x86"

# 5. CrossOver Wine with the patches in tools/macos/patches and SDL2 for
# controllers. Older installs get their server, ntdll and HID bus rebuilt.
wine_stamp="$WINE_DIR/.mix-patches"
[[ -f $wine_stamp ]] || wine_stamp="$WINE_DIR/.victory-patches"
if [[ -x $WINE_DIR/bin/wine && "$(cat "$wine_stamp" 2> /dev/null)" == "$(tools/macos/build-crossover-wine.sh --stamp)" ]]; then
  say "Wine already built"
elif [[ -x $WINE_DIR/bin/wine ]]; then
  # The server, ntdll and the HID bus are what an incremental install can
  # replace over D3DMetal's DLLs. A patch that changes anything else, the
  # Dock's name and icon in winemac today, needs a fresh Wine, and an installed
  # Wine without it runs the game as it stands, so one line says so instead of
  # a rebuild that would refuse to start.
  if tools/macos/build-crossover-wine.sh --incremental; then
    say "rebuilding Wine's server, ntdll and HID bus (a few minutes)"
    DEPS="$ALIAS/target/deps-x86" tools/macos/build-crossover-wine.sh
  else
    say "Wine already built: the newest patch (the Dock's name and icon) needs a fresh Wine, so remove $WINE_DIR and run ./setup.sh again for it"
  fi
else
  say "building CrossOver Wine (about 30 minutes the first time)"
  DEPS="$ALIAS/target/deps-x86" tools/macos/build-crossover-wine.sh
fi

# 6. D3DMetal from Apple's Game Porting Toolkit.
toolkit_resources=external/D3DMetal.framework/Versions/A/Resources
if [[ -f $WINE_DIR/lib/$toolkit_resources/libmetalirconverter.dylib ]]; then
  say "D3DMetal already added"
elif [[ -n ${GPTK_REDIST_LIB:-} ]]; then
  [[ -f $GPTK_REDIST_LIB/$toolkit_resources/libmetalirconverter.dylib ]] \
    || die "GPTK_REDIST_LIB must point to the local toolkit's redist/lib directory"
  say "adding D3DMetal from the local toolkit"
  ditto "$GPTK_REDIST_LIB/" "$WINE_DIR/lib/" || {
    rm -rf "$WINE_DIR/lib/external/D3DMetal.framework"
    die "copying D3DMetal into Wine failed. Check the free space on this disk and run ./setup.sh again"
  }
else
  # (N) keeps zsh quiet when nothing matches, (om) puts the newest first.
  downloads=("$HOME"/Downloads/Game_Porting_Toolkit*.dmg(Nom))
  dmg="${GPTK_DMG:-${downloads[1]:-}}"
  if [[ -z $dmg || ! -f $dmg ]]; then
    print
    print -P "%F{yellow}One manual step is left.%f Apple only gives D3DMetal to people who sign in, so you have to download it yourself:"
    print "  1. Open https://developer.apple.com/download/all/?q=game%20porting%20toolkit"
    print "  2. Sign in with any Apple account (a free one works) and download the newest Game Porting Toolkit .dmg"
    print "  3. Leave it in your Downloads folder and run ./setup.sh again"
    exit 1
  fi
  say "adding D3DMetal from ${dmg:t}"
  outer="$(mktemp -d)"; inner="$(mktemp -d)"
  # Detach both images however this step ends, so a failed run does not leave
  # the toolkit mounted for the next one.
  unmount() {
    hdiutil detach -quiet "$inner" 2> /dev/null || true
    hdiutil detach -quiet "$outer" 2> /dev/null || true
    rmdir "$inner" "$outer" 2> /dev/null || true
  }
  trap unmount EXIT
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$outer" "$dmg" \
    || die "could not open ${dmg:t}. It may be an incomplete download: delete it, download it again and run ./setup.sh again"
  eval_dmg=("$outer"/Evaluation*.dmg(N))
  (( ${#eval_dmg} )) || die "${dmg:t} has no Evaluation .dmg inside. Check that it is Apple's Game Porting Toolkit"
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$inner" "$eval_dmg[1]" \
    || die "could not open ${eval_dmg[1]:t} inside ${dmg:t}"
  [[ -d $inner/redist/lib/external/D3DMetal.framework ]] \
    || die "${dmg:t} has no D3DMetal.framework where setup expects it (redist/lib/external). Download the newest Game Porting Toolkit and run ./setup.sh again"
  # A half-copied framework would make the next run skip this step, so remove
  # it if the copy fails.
  ditto "$inner/redist/lib/" "$WINE_DIR/lib/" || {
    rm -rf "$WINE_DIR/lib/external/D3DMetal.framework"
    die "copying D3DMetal into Wine failed. Check the free space on this disk and run ./setup.sh again"
  }
  unmount
  trap - EXIT
fi

# 7. Build the Metal and thread QoS bridges before the Windows runtime.
build_bridge() {
  local script=$1 stem=$2
  local so="target/metal/x86_64-unix/mix_$stem.so"
  local dll="target/metal/x86_64-windows/mix_$stem.dll"
  local cc="tools/macos/gnullvm-cc.sh"
  if [[ ! -f $so || ! -f $dll || $script -nt $so || $script -nt $dll ||
        $cc -nt $so || $cc -nt $dll ]]; then
    say "building the $stem bridge"
    sh "$script" target/metal "$cc"
  fi
}
build_bridge tools/macos/metal-bridge.sh metal
build_bridge tools/macos/thread-qos.sh thread

[[ -f mix.toml || -f victory.toml ]] || cp mix.example.toml mix.toml
# The normal launcher builds with the Toolkit's DXC helper. --version then
# checks that Wine can start Mix before a title directory has been configured.
say "building and checking Mix under Wine"
tools/macos/mix.sh --version || die "Mix did not build or start under Wine"

print
print -P "%F{green}Setup finished.%f"
print "Put your own copy of the game in a folder, set game_dir in mix.toml, check it with"
print "  tools/macos/mix.sh config"
print "and start it with:"
print "  tools/macos/mix.sh run --execute <the game's executable>"
