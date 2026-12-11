#!/bin/zsh
# Builds CodeWeavers' CrossOver Wine (GPL source, published by CodeWeavers)
# for x86_64 under Rosetta and installs it into target/wine-cx. D3DMetal is
# made for this Wine, and its memory APIs are new enough for Mix.
#
# DEPS names an x86_64 prefix with FreeType, GnuTLS and SDL2, as
# tools/macos/build-deps.sh builds it.
#
# The patches in tools/macos/patches are applied to the source. A Wine that
# is already installed gets its server, ntdll and HID bus rebuilt, and
#   tools/macos/build-crossover-wine.sh --stamp
# prints the patch/SDL2 stamp that setup.sh compares with the install's.
#   tools/macos/build-crossover-wine.sh --incremental
# succeeds when that rebuild would take every patch, and fails when one
# changes a file it does not install (the Dock's winemac source does), which
# setup.sh reads before promising a rebuild.
# `--relink-runtime <prefix>` makes the installed dependency libraries use
# paths relative to their own directory after moving a Wine installation.
set -eu
VERSION="${CROSSOVER_VERSION:-26.3.0}"
ROOT="${0:A:h:h:h}"
PATCHES=("${0:A:h}"/patches/*.patch(N))
# Include SDL2, its patches and libusb so setup.sh upgrades Wine installs
# built without them.
stamp() { { cat "${PATCHES[@]}" "${0:A:h}"/patches/sdl2/*.patch(N) /dev/null; print 'with SDL2 and libusb'; } | shasum -a 256 | cut -c1-64; }
if [[ ${1-} == --stamp ]]; then stamp; exit 0; fi

relink_runtime() {
  local prefix="$1" name lib dep previous
  local -a libraries=(gmp.10 nettle.8 hogweed.6 gnutls.30 freetype.6 SDL2-2.0.0 usb-1.0.0)
  local -a edits dependencies
  [[ -x "$prefix/bin/wine" ]] || { echo "Wine is missing from the runtime prefix" >&2; return 1; }
  for name in "${libraries[@]}"; do
    [[ -f "$prefix/lib/lib$name.dylib" ]] || { echo "Wine runtime library missing: lib$name.dylib" >&2; return 1; }
  done
  for name in "${libraries[@]}"; do
    lib="$prefix/lib/lib$name.dylib"
    edits=()
    previous=$(otool -D "$lib" | sed -n '2p')
    if [[ "$previous" != "@loader_path/${lib:t}" ]]; then
      edits+=(-id "@loader_path/${lib:t}")
    fi
    dependencies=("${(@f)$(otool -L "$lib" | sed -n '3,$s/^[[:space:]]*\(.*\) (compatibility version.*$/\1/p')}")
    for dep in "${dependencies[@]}"; do
      # Leave system frameworks and libraries at their original install names.
      case "$dep" in /usr/lib/*|/System/Library/*) continue ;; esac
      if [[ "$dep" == /* && -f "$prefix/lib/${dep:t}" ]]; then
        edits+=(-change "$dep" "@loader_path/${dep:t}")
      fi
    done
    if (( ${#edits[@]} != 0 )); then
      install_name_tool "${edits[@]}" "$lib"
      codesign --force --sign - "$lib"
    fi
    codesign --verify "$lib"
  done
}

if [[ ${1-} == --relink-runtime ]]; then
  if [[ $# -ne 2 || "$2" != /* ]]; then
    echo 'Usage: build-crossover-wine.sh --relink-runtime <absolute Wine prefix>' >&2
    exit 2
  fi
  relink_runtime "$2"
  exit 0
fi

# The paths the patches change that the incremental rebuild installs: an
# installed Wine can take a patch that stays inside them, and needs a fresh
# build for one that does not.
outside_paths() {
  grep -h '^+++ ' "${PATCHES[@]}" /dev/null | awk '{sub(/^b\//, "", $2); print $2}' \
    | grep -v -e '^server/' -e '^dlls/ntdll/unix/' -e '^dlls/winebus.sys/' || true
}
# `--incremental` answers whether an installed Wine can be brought up to date,
# for setup.sh: it would otherwise announce a few-minute rebuild that the guard
# below refuses to make, because a patch like the Dock's changes a file the
# incremental install does not touch.
if [[ ${1-} == --incremental ]]; then
  outside=($(outside_paths))
  if (( ${#outside} == 0 )); then exit 0; else exit 1; fi
fi
DEPS_REAL="${DEPS:?set DEPS to an x86_64 prefix with FreeType, GnuTLS and SDL2}"
# Wine's build splits flags at spaces, and both the project and the deps
# can live under folders with spaces in their names. Space-free links to
# them keep every path in the build free of spaces.
ALIAS="$HOME/Library/Caches/mix-macos"
mkdir -p "$ALIAS" "$ROOT/target"
ln -sfn "$ROOT/target" "$ALIAS/target"
# The deps are copied, and each library's recorded path is pointed at the
# copy, because a prefix built elsewhere may record a folder that is gone.
DEPS="$ALIAS/target/deps"
# Refresh a dependency copy made before SDL2 or libusb was added.
if [[ ! -f $DEPS/.relinked || ! -f $DEPS/lib/libSDL2-2.0.0.dylib || ! -f $DEPS/lib/libusb-1.0.0.dylib ]]; then
  rm -rf "$DEPS"
  ditto "$DEPS_REAL" "$DEPS"
  for lib in "$DEPS"/lib/*.dylib(.N); do
    old_dir="$(otool -D "$lib" | sed -n 2p)"
    old_dir="${old_dir:h}"
    install_name_tool -id "$DEPS/lib/${lib:t}" "$lib" 2> /dev/null
    for ref in $(otool -L "$lib" | awk 'NR > 2 {print $1}' | grep -F "$old_dir/" || true); do
      install_name_tool -change "$ref" "$DEPS/lib/${ref:t}" "$lib" 2> /dev/null
    done
    codesign -f -s - "$lib" 2> /dev/null || true
  done
  touch "$DEPS/.relinked"
fi
[[ -f $DEPS/lib/libSDL2-2.0.0.dylib && -f $DEPS/lib/libusb-1.0.0.dylib ]] || { echo "$DEPS_REAL has no SDL2 or libusb: build them with tools/macos/build-deps.sh" >&2; exit 1; }
WORK="$ALIAS/target/crossover"
OBJ="$WORK/build"
PREFIX="$ALIAS/target/wine-cx"
BREW="${BREW:-/opt/homebrew}"
. "${0:A:h}/native-build-tools.sh"
x86() { arch -x86_64 /usr/bin/env PATH="$NATIVE_TOOLS:$BREW/opt/bison/bin:$BREW/opt/flex/bin:$BREW/bin:/usr/bin:/bin:/usr/sbin:/sbin" "$@"; }

mkdir -p "$WORK" "$OBJ"
TAR="$WORK/crossover-sources-$VERSION.tar.gz"
verify_source_tar() {
  [[ $VERSION != 26.3.0 ]] ||
    printf '%s  %s\n' ac99c8ca4b3848f3e81784135f023df266b61c2345726ea55a50b3e030dd6872 "$1" | shasum -a 256 -c --quiet
}
if [[ ! -d $WORK/sources/wine ]]; then
  if [[ ! -f $TAR ]] || ! verify_source_tar "$TAR"; then
    (
      partial="$(mktemp "$TAR.part.XXXXXX")"
      trap 'rm -f "$partial"' EXIT
      curl -fL --retry 3 -o "$partial" "https://media.codeweavers.com/pub/crossover/source/crossover-sources-$VERSION.tar.gz"
      verify_source_tar "$partial" || { echo "checksum mismatch for ${TAR:t}" >&2; exit 1; }
      mv "$partial" "$TAR"
    )
  fi
  tar -xzf "$TAR" -C "$WORK"
fi
SRC="$WORK/sources/wine"

# CrossOver's win32u names libvulkan even when Wine is built without
# Vulkan. A fallback name lets it compile, and loading it then fails
# cleanly at run time. D3DMetal does not use Vulkan.
VK="$SRC/dlls/win32u/vulkan.c"
if ! grep -Eq '(mix|victory)-macos fallback' "$VK"; then
  printf '%s\n' '/* mix-macos fallback */' '#ifndef SONAME_LIBVULKAN' '#define SONAME_LIBVULKAN "libvulkan.1.dylib"' '#endif' | cat - "$VK" > "$VK.new"
  mv "$VK.new" "$VK"
fi

# An installed Wine has D3DMetal's DLLs copied over Wine's own. Limit the
# incremental install to the patched server, ntdll, and WineBus driver.
installed=0
if [[ -x $PREFIX/bin/wine ]]; then
  installed=1
  outside=($(outside_paths))
  (( ${#outside} == 0 )) || { echo "the patches change ${outside[*]}: remove $PREFIX and build Wine again" >&2; exit 1; }
fi

# Each patch goes in once: one that already reverses cleanly is in. A patch
# is applied only after a dry run shows all of it applies, and one that
# neither applies nor reverses stops the build.
for p in $PATCHES; do
  patch -d "$SRC" -p1 -R -f -s --dry-run < "$p" > /dev/null 2>&1 && continue
  patch -d "$SRC" -p1 -f -s --dry-run < "$p" > /dev/null 2>&1 || { echo "${p:t} does not apply to CrossOver $VERSION" >&2; exit 1; }
  echo "applying ${p:t}"
  patch -d "$SRC" -p1 -f -s < "$p"
done

cd "$OBJ"
# Reconfigure a cached build that was made without SDL2.
if [[ ! -f Makefile ]] || ! grep -q '^#define SONAME_LIBSDL2 ' include/config.h 2> /dev/null; then
  echo "configuring CrossOver Wine"
  # The prefix has spaces in it, so autoconf's default site file path would
  # be split at the first one. No site file is needed.
  # pipe2 is new in macOS 27. With a macOS 27 SDK configure finds it, and
  # on macOS 26 Wine then calls a missing pipe2 and crashes at its first
  # start (#50). Wine's fallback, pipe and fcntl, works on every macOS.
  CONFIG_SITE=/dev/null x86 "$SRC/configure" --prefix="$PREFIX" --enable-archs=x86_64 \
    ac_cv_func_pipe2=no \
    CC="clang -arch x86_64" CXX="clang++ -arch x86_64" \
    CFLAGS="-g -O2 -I$DEPS/include -Wno-error=incompatible-function-pointer-types -Wno-error=int-conversion" \
    LDFLAGS="-L$DEPS/lib -Wl,-rpath,@loader_path/../.." \
    PKG_CONFIG_PATH="$DEPS/lib/pkgconfig" \
    FREETYPE_CFLAGS="-I$DEPS/include/freetype2" FREETYPE_LIBS="-L$DEPS/lib -lfreetype" \
    GNUTLS_CFLAGS="-I$DEPS/include" GNUTLS_LIBS="-L$DEPS/lib -lgnutls" \
    SDL2_CFLAGS="-I$DEPS/include/SDL2 -D_THREAD_SAFE" SDL2_LIBS="-L$DEPS/lib -lSDL2" \
    --without-gstreamer --without-cups --without-sane --without-krb5 \
    --without-netapi --without-pcap --without-usb --without-v4l2 --without-capi \
    --without-gphoto --without-x --without-wayland --without-pulse --without-alsa \
    --without-oss --without-udev --without-inotify --without-vulkan --without-opencl \
    --without-ffmpeg > configure.log 2>&1 || { tail -20 configure.log; exit 1; }
  grep -q '^#define SONAME_LIBSDL2 ' include/config.h || { echo "configure did not find SDL2 in $DEPS, see $OBJ/configure.log" >&2; exit 1; }
fi
if (( installed )); then
  echo "rebuilding the server, ntdll and HID bus of the installed CrossOver Wine"
  x86 make -j"$(sysctl -n hw.ncpu)" server/wineserver dlls/ntdll/ntdll.so \
    dlls/winebus.sys/winebus.so dlls/winebus.sys/x86_64-windows/winebus.sys > make.log 2>&1 || { grep -E 'error:|\*\*\*' make.log | grep -v Wno-error | head -5; exit 1; }
  install -m 755 server/wineserver "$PREFIX/bin/wineserver"
  install -m 755 dlls/ntdll/ntdll.so "$PREFIX/lib/wine/x86_64-unix/ntdll.so"
  install -m 755 dlls/winebus.sys/winebus.so "$PREFIX/lib/wine/x86_64-unix/winebus.so"
  install -m 755 dlls/winebus.sys/x86_64-windows/winebus.sys "$PREFIX/lib/wine/x86_64-windows/winebus.sys"
  # Replace the inode so Rosetta cannot retain an old cached code signature.
  # SDL2 loads libusb from its own folder (@loader_path).
  install -m 755 "$DEPS/lib/libSDL2-2.0.0.dylib" "$DEPS/lib/libusb-1.0.0.dylib" "$PREFIX/lib/"
else
  echo "building CrossOver Wine"
  x86 make -j"$(sysctl -n hw.ncpu)" > make.log 2>&1 || { grep -E 'error:|\*\*\*' make.log | grep -v Wno-error | head -5; exit 1; }
  x86 make install > install.log 2>&1
  for lib in gmp.10 nettle.8 hogweed.6 gnutls.30 freetype.6 SDL2-2.0.0 usb-1.0.0; do
    install -m 755 "$DEPS/lib/lib$lib.dylib" "$PREFIX/lib/"
  done
fi
stamp > "$PREFIX/.mix-patches"
echo "installed in $PREFIX"
