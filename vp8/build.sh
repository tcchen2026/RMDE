#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Build just the VP8 entry points used by this executable, with no system codec dependency.
set -eu
: "${TARGET:?Cargo target required}"
here=$PWD
root=$(cd .. && pwd)
rev=f2402125d41c2438ee20c07f2ad33dace80eda13
sha=4ec4d5d232129d83dbc4052c8cf2ed97be61c7ae6f0498a4f3fa622cef677772
cache="$root/tmp/libvpx"
archive="$cache/$rev.tar.gz"
mkdir -p "$cache"
if [ ! -f "$archive" ]; then
    part=$(mktemp "$cache/download.XXXXXXXX")
    trap 'rm -f "$part"' EXIT
    curl -fLsS --retry 2 "https://codeload.github.com/webmproject/libvpx/tar.gz/$rev" -o "$part"
    mv "$part" "$archive"
fi
if command -v sha256sum >/dev/null; then
    printf '%s  %s\n' "$sha" "$archive" | sha256sum -c -
else
    printf '%s  %s\n' "$sha" "$archive" | shasum -a 256 -c -
fi
cd "$OUT_DIR"
src="$OUT_DIR/libvpx-$rev"
if [ ! -f "$src/.extracted" ]; then
    tar -xzf "$archive"
    touch "$src/.extracted"
fi

target=generic-gnu
CC=cc
AR="ar"
flags=
case "$TARGET" in
    x86_64-unknown-linux-gnu) target=x86_64-linux-gcc ;;
    x86_64-pc-windows-gnu)
        target=x86_64-win64-gcc
        export CROSS=x86_64-w64-mingw32-
        CC=${CROSS}gcc
        AR=${CROSS}ar ;;
    x86_64-unknown-linux-musl|arm-unknown-linux-musleabihf|aarch64-unknown-linux-musl)
        CC=clang
        AR=llvm-ar
        flags="--sysroot=$root/tmp/host-static/$TARGET/sysroot"
        case "$TARGET" in
            x86_64-*) target=x86_64-linux-gcc
                flags="$flags --target=x86_64-linux-musl" ;;
            aarch64-*) target=arm64-linux-gcc
                flags="$flags --target=aarch64-linux-musl" ;;
            arm-*) flags="$flags --target=arm-linux-musleabihf -mcpu=arm1176jzf-s -mfpu=vfp -mfloat-abi=hard" ;;
        esac
        # configure links probes before Cargo runs the final static link.
        builtins="$(rustc --print sysroot)/lib/rustlib/$TARGET/lib"
        for runtime in "$builtins"/libcompiler_builtins-*.rlib; do
            export LDFLAGS="$flags -static -fuse-ld=lld -nostdlib -Wl,-e,main -lc $runtime"
        done
        export CXX=clang++ ;;
    *-apple-darwin)
        # Unversioned arm64-darwin-gcc selects the iOS SDK in libvpx.
        case "$TARGET" in
            aarch64-*) arch=arm64; target=arm64-darwin22-gcc ;;
            *) arch=x86_64 ;;
        esac
        CC=clang
        export CXX=clang++
        flags="-target $arch-apple-macos${MACOSX_DEPLOYMENT_TARGET:-13.0}"
        case "$HOST" in
            *-apple-darwin) ;;
            *) AR=llvm-ar; flags="$flags -isysroot ${SDKROOT:?Apple SDK required}" ;;
        esac
        export LDFLAGS="$flags" ;;
    aarch64-unknown-linux-gnu) target=arm64-linux-gcc ;;
esac
export CC AR LD="$CC" CFLAGS="$flags" CXXFLAGS="$flags"
set -- --target="$target" --disable-vp9 --disable-examples --disable-tools --disable-docs \
    --disable-unit-tests --disable-shared --enable-static --enable-pic --enable-realtime-only \
    --disable-webm-io --disable-libyuv --disable-postproc --size-limit=4096x4096
defs=
if [ -n "${CARGO_FEATURE_ENCODER:-}" ]; then defs="$defs -DRMDE_ENCODER"; else set -- "$@" --disable-vp8-encoder; fi
if [ -n "${CARGO_FEATURE_DECODER:-}" ]; then defs="$defs -DRMDE_DECODER"; else set -- "$@" --disable-vp8-decoder; fi
"$src/configure" "$@"
make -j"${NUM_JOBS:-2}" libvpx.a
# Expand the same option lists that configure passes to the compiler.
set -f
# shellcheck disable=SC2086
"$CC" $flags $defs -I"$src" -O2 -std=c11 -fPIC -Wall -Wextra -Werror -c "$here/codec.c" -o codec.o
"$AR" crs librmde_vp8.a codec.o
