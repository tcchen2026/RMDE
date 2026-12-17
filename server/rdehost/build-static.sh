#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
set -eu
cd "$(dirname "$0")/../.."
repo=$(pwd)
export TMPDIR="$repo/tmp"
build="$TMPDIR/host-static"
mkdir -p "$build"
mode=${1:-build}
case "$mode" in build|test|amd64|armv6|arm64) ;; *) echo 'usage: build-static.sh [build|test|amd64|armv6|arm64]' >&2; exit 2;; esac
fetch() {
    file="$build/$1"
    if [ ! -f "$file" ]; then
        curl -fLsS --retry 2 "$2" -o "$file.part"
        mv "$file.part" "$file"
    fi
    printf '%s  %s\n' "$3" "$file" | sha256sum -c -
}
fetch musl-1.2.6.tar.gz https://musl.libc.org/releases/musl-1.2.6.tar.gz d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a
fetch libxkbcommon-1.7.0.tar.xz https://xkbcommon.org/download/libxkbcommon-1.7.0.tar.xz 65782f0a10a4b455af9c6baab7040e2f537520caa2ec2092805cdfd36863b247
fetch meson-1.8.5.tar.gz https://github.com/mesonbuild/meson/releases/download/1.8.5/meson-1.8.5.tar.gz aa8082004d5a60568987efecc2fab0506bf2a15a23181fe57eb0699fac3275a4
if [ ! -d "$build/musl-1.2.6" ]; then tar -xzf "$build/musl-1.2.6.tar.gz" -C "$build"; fi
if [ ! -d "$build/libxkbcommon-1.7.0" ]; then tar -xJf "$build/libxkbcommon-1.7.0.tar.xz" -C "$build"; fi
if [ ! -d "$build/meson-1.8.5" ]; then tar -xzf "$build/meson-1.8.5.tar.gz" -C "$build"; fi
build_target() { # rust target, clang target, C flags, CPU family, CPU
    target=$1
    out="$build/$target"
    sysroot="$out/sysroot"
    mkdir -p "$out/musl" "$out/lib"
    if [ ! -f "$out/musl/config.mak" ]; then
        (cd "$out/musl" && CC="clang --target=$2 $3" AR=llvm-ar RANLIB=llvm-ranlib CFLAGS=-O2 \
            "$build/musl-1.2.6/configure" --target="$2" --prefix=/usr --disable-shared)
    fi
    make -C "$out/musl" -j"$(nproc)"
    make -C "$out/musl" DESTDIR="$sysroot" install
    rustlibs="$(rustc --print sysroot)/lib/rustlib/$target/lib"
    set -- "$@" "$rustlibs"/libcompiler_builtins-*.rlib
    builtins=$6
    compiler="'clang', '--target=$2'"
    for flag in $3; do compiler="$compiler, '$flag'"; done
    cat > "$out/cross.ini" <<CROSS
[binaries]
c = [$compiler, '--sysroot=$sysroot']
ar = 'llvm-ar'
strip = 'llvm-strip'
[built-in options]
c_link_args = ['-fuse-ld=lld', '-static', '-nostartfiles', '-nodefaultlibs', '$sysroot/usr/lib/crt1.o', '$sysroot/usr/lib/crti.o', '-lc', '$builtins', '$sysroot/usr/lib/crtn.o']
[host_machine]
system = 'linux'
cpu_family = '$4'
cpu = '$5'
endian = 'little'
CROSS
    if [ ! -f "$out/xkb/build.ninja" ]; then
        python3 "$build/meson-1.8.5/meson.py" setup "$out/xkb" "$build/libxkbcommon-1.7.0" \
            --cross-file "$out/cross.ini" --buildtype release --default-library static \
            -Denable-x11=false -Denable-wayland=false -Denable-tools=false -Denable-docs=false \
            -Denable-xkbregistry=false -Denable-bash-completion=false \
            -Dxkb-config-root=/usr/share/X11/xkb -Dx-locale-root=/usr/share/X11/locale
    fi
    ninja -C "$out/xkb" libxkbcommon.a
    cp "$out/xkb/libxkbcommon.a" "$out/lib/"
    cp "$rustlibs/self-contained/libunwind.a" "$out/lib/"
    cp server/rdehost/static/linker.sh "$out/linker"
    chmod +x "$out/linker"
    flags="-C target-feature=+crt-static -C link-self-contained=no"
    if [ "$4" = arm ]; then
        # Rust emits -no-pie for ARMv6; clang rejects it with -static-pie.
        # Plain static loses executable-image ASLR on this target only.
        flags="$flags -C relocation-model=static -C target-cpu=arm1176jzf-s"
    else
        flags="$flags -C relocation-model=pic -C link-arg=-static-pie"
    fi
    linker_key=$(printf '%s' "$target" | tr 'a-z-' 'A-Z_')
    env "CARGO_TARGET_${linker_key}_LINKER=$out/linker" RUSTFLAGS="$flags" \
        cargo build --locked --manifest-path server/rdehost/Cargo.toml --target "$target" --release
    binary="$repo/server/rdehost/target/$target/release/rdehost"
    file "$binary"
    if readelf -l "$binary" | grep -q INTERP || readelf -d "$binary" | grep -q NEEDED; then
        echo "unexpected runtime library dependency: $binary" >&2
        exit 1
    fi
    printf '%s: %s bytes\n' "$target" "$(stat -c %s "$binary")"
    if [ "$mode" = test ]; then
        test_runner=
        case "$4" in
            arm) test_runner=--qemu-arm ;;
            aarch64) test_runner=--qemu-aarch64 ;;
        esac
        env "CARGO_TARGET_${linker_key}_LINKER=$out/linker" RUSTFLAGS="$flags" \
            python3 -B server/rdehost/tests/bear_tests.py $test_runner cargo \
            --locked --manifest-path server/rdehost/Cargo.toml \
            --target "$target" --release --lib -- --test-threads=1
        if [ "$4" = arm ]; then
            env "CARGO_TARGET_${linker_key}_LINKER=$out/linker" RUSTFLAGS="$flags" \
                cargo build --locked --manifest-path server/rdehost/Cargo.toml \
                --target "$target" --release --example qemu_client
        fi
    fi
}
case "$mode" in
    build|test|amd64)
        rustup target add x86_64-unknown-linux-musl
        build_target x86_64-unknown-linux-musl x86_64-linux-musl '' x86_64 x86_64 ;;
esac
case "$mode" in
    build|test|armv6)
        rustup target add arm-unknown-linux-musleabihf
        build_target arm-unknown-linux-musleabihf arm-linux-musleabihf '-march=armv6 -mfpu=vfp -mfloat-abi=hard' arm armv6 ;;
esac
case "$mode" in
    build|test|arm64)
        rustup target add aarch64-unknown-linux-musl
        build_target aarch64-unknown-linux-musl aarch64-linux-musl '' aarch64 armv8-a ;;
esac
if [ "$mode" = test ]; then
    python3 -B server/rdehost/tests/bear_tests.py exec python3 -B server/rdehost/tests/qemu.py
fi
