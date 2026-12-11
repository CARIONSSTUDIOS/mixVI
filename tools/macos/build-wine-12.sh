#!/bin/zsh
# Build an opt-in upstream Wine 12 runtime for the MIXVI native Metal profile.
set -eu

root="${0:A:h:h:h}"
version=12.0-rc1
source_sha=1ed95bd2335f6c8d576132bdb7b8c98db389085cf56d718ca875a8c3b2381508
if [[ $# -ne 2 || $1 != /* || $2 != /* || "$1$2" == *[[:space:]]* ]]; then
  print -u2 'Usage: build-wine-12.sh <absolute build directory> <absolute install directory without spaces>'
  exit 2
fi
work="${1:A}"
prefix="${2:A}"
reference="${MIX_WINE_REFERENCE_DIR:-$root/target/wine-cx}"
dependencies="${DEPS:-$root/target/deps}"
[[ "$work" != "$prefix" && "$prefix" != "${reference:A}" && "$prefix" != "$root/target/wine-cx" ]] || {
  print -u2 'Choose a separate install directory for Wine 12.'
  exit 2
}
[[ -d "$reference/lib/external/D3DMetal.framework" && -f "$dependencies/include/SDL2/SDL.h" ]] || {
  print -u2 'Run setup.sh to build the x86-64 dependencies and install the local Game Porting Toolkit.'
  exit 1
}
mkdir -p "$work" "$prefix"

archive="$work/wine-$version.tar.xz"
verify_archive() {
  printf '%s  %s\n' "$source_sha" "$1" | shasum -a 256 -c --quiet
}
if [[ ! -f "$archive" ]] || ! verify_archive "$archive"; then
  (
    partial=$(mktemp "$archive.part.XXXXXXXX")
    trap '[[ ! -f "$partial" ]] || unlink "$partial"' EXIT
    curl -fL --retry 3 -o "$partial" "https://dl.winehq.org/wine/source/12.0/wine-$version.tar.xz"
    verify_archive "$partial"
    mv -f "$partial" "$archive"
  )
fi

source="$work/wine-$version"
if [[ ! -f "$source/configure" ]]; then
  tar -xJf "$archive" -C "$work"
fi
patch_dir="$root/tools/macos/patches"
for port in "$patch_dir/ntdll-skip-host-mappings.patch" "$patch_dir"/wine12/*.patch; do
  if patch --dry-run --fuzz=0 -R -f -p1 -d "$source" < "$port" >/dev/null 2>&1; then continue; fi
  patch --dry-run --fuzz=0 --batch --forward -p1 -d "$source" < "$port" >/dev/null
  patch --fuzz=0 --batch --forward -p1 -d "$source" < "$port"
done

build="$work/build"
mkdir -p "$build"
deps="$work/deps"
if [[ ! -L "$deps" ]]; then
  ln -s "${dependencies:A}" "$deps"
fi
[[ "${deps:A}" = "${dependencies:A}" ]] || { print -u2 'This build directory uses a different dependency prefix.'; exit 1; }
. "$root/tools/macos/native-build-tools.sh"
brew="${BREW:-/opt/homebrew}"
x86() {
  arch -x86_64 /usr/bin/env PATH="$NATIVE_TOOLS:$brew/opt/bison/bin:$brew/opt/flex/bin:$brew/bin:/usr/bin:/bin:/usr/sbin:/sbin" "$@"
}

cd "$build"
if [[ ! -f Makefile ]] || ! grep -Fxq "prefix = $prefix" Makefile; then
  print "Configuring Wine $version for x86-64 macOS"
  CONFIG_SITE=/dev/null x86 "$source/configure" --prefix="$prefix" --enable-archs=x86_64 \
    --disable-tests ac_cv_func_pipe2=no CC='clang -arch x86_64' CXX='clang++ -arch x86_64' \
    CFLAGS="-O2 -g0 -I$deps/include -Wno-error=incompatible-function-pointer-types -Wno-error=int-conversion" \
    LDFLAGS="-L$deps/lib -Wl,-rpath,@loader_path/../.." PKG_CONFIG_PATH="$deps/lib/pkgconfig" \
    FREETYPE_CFLAGS="-I$deps/include/freetype2" FREETYPE_LIBS="-L$deps/lib -lfreetype" \
    GNUTLS_CFLAGS="-I$deps/include" GNUTLS_LIBS="-L$deps/lib -lgnutls" \
    SDL2_CFLAGS="-I$deps/include/SDL2 -D_THREAD_SAFE" SDL2_LIBS="-L$deps/lib -lSDL2" \
    --without-gstreamer --without-cups --without-sane --without-krb5 \
    --without-netapi --without-pcap --without-usb --without-v4l2 --without-capi \
    --without-gphoto --without-x --without-wayland --without-pulse --without-alsa \
    --without-oss --without-udev --without-inotify --without-vulkan --without-opencl \
    --without-ffmpeg > "$work/configure.log" 2>&1 || { tail -30 "$work/configure.log"; exit 1; }
fi
for library in FREETYPE GNUTLS SDL2; do
  grep -q "^#define SONAME_LIB${library} " include/config.h || { print -u2 "Configure did not find $library"; exit 1; }
done

print "Building Wine $version"
x86 make -j"${MIX_WINE12_JOBS:-8}" > "$work/make.log" 2>&1 || { tail -30 "$work/make.log"; exit 1; }
x86 make install > "$work/install.log" 2>&1 || { tail -30 "$work/install.log"; exit 1; }
for name in gmp.10 nettle.8 hogweed.6 gnutls.30 freetype.6 SDL2-2.0.0 usb-1.0.0; do
  install -m 755 "$reference/lib/lib$name.dylib" "$prefix/lib/"
done
cp -Rp "$reference/lib/external" "$prefix/lib/"
"$root/tools/macos/build-crossover-wine.sh" --relink-runtime "$prefix"
arch -x86_64 "$prefix/bin/wine" --version
