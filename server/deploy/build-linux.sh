#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Both Linux packages use this executable and the same GTK and glibc ABI.
set -eu
test "$(dpkg --print-architecture)" = amd64 || { echo "Linux packages require an amd64 build host" >&2; exit 1; }
mkdir -p tmp/deb
work=$(mktemp -d "$PWD/tmp/deb/stage.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

# Link against the glibc ABI of the oldest Ubuntu with GTK 4. Even weak
# imports from a newer build machine can raise the ELF version requirement.
# Only the linker reads these files. Neither package ships libc.
libc=libc6_2.33-0ubuntu5_amd64.deb
digest=59b2d42d02981b6d8744e425fc6e0059a2d036c594ed29321d48f436ccee9cf3
if ! echo "$digest  tmp/deb/$libc" | sha256sum -c --status 2>/dev/null; then
    /usr/lib/apt/apt-helper -o Acquire::Retries=3 download-file \
        "https://old-releases.ubuntu.com/ubuntu/pool/main/g/glibc/$libc" \
        "$work/$libc" "SHA256:$digest"
    mv "$work/$libc" tmp/deb/
fi
dpkg-deb -x "tmp/deb/$libc" "$work/abi"
libs="$work/abi/lib/x86_64-linux-gnu"
for lib in libc.so.6 libdl.so.2 libm.so.6 libpthread.so.0 librt.so.1 libutil.so.1; do
    ln -s "$lib" "$libs/${lib%.*}"
done
# Keep this link separate from the native development build. GTK's own
# dependencies are resolved by the destination distribution.
cargo rustc --locked --manifest-path clients/desktop/Cargo.toml --release -p rdeclient \
    --target x86_64-unknown-linux-gnu --bin rdeclient -- \
    -L "native=$libs" -C link-arg=-Wl,--allow-shlib-undefined
client=$1
required=$(readelf -V "$client" | grep -o 'GLIBC_[0-9.]*' | sort -V | tail -1)
dpkg --compare-versions "${required#GLIBC_}" le 2.33 || { echo "Unexpected $required" >&2; exit 1; }
