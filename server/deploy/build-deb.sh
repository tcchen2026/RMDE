#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Run from the repository root via make deb.
set -eu
umask 022
test "$(dpkg --print-architecture)" = amd64 || { echo "make deb requires amd64" >&2; exit 1; }
mkdir -p tmp/deb build/deb
work=$(mktemp -d "$PWD/tmp/deb/stage.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' clients/desktop/app/Cargo.toml)~git$SOURCE_DATE_EPOCH

# Link against the glibc ABI of the oldest Ubuntu with GTK 4. Even weak
# imports from a newer build machine can raise the ELF version requirement.
# Only the linker reads these files. Neither package ships libc.
libc=libc6_2.33-0ubuntu5_amd64.deb
if [ ! -f "tmp/deb/$libc" ]; then
    /usr/lib/apt/apt-helper -o Acquire::Retries=3 download-file \
        "https://old-releases.ubuntu.com/ubuntu/pool/main/g/glibc/$libc" \
        "$work/$libc" SHA256:59b2d42d02981b6d8744e425fc6e0059a2d036c594ed29321d48f436ccee9cf3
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
client=clients/desktop/target/x86_64-unknown-linux-gnu/release/rdeclient
required=$(readelf -V "$client" | grep -o 'GLIBC_[0-9.]*' | sort -V | tail -1)
dpkg --compare-versions "${required#GLIBC_}" le 2.33 || { echo "Unexpected $required" >&2; exit 1; }

name=rmde-client
root="$work/$name"
doc="$root/usr/share/doc/$name"
install -Dm755 "$client" "$root/usr/bin/$name"
install -Dm644 clients/desktop/data/rdeclient.desktop "$root/usr/share/applications/$name.desktop"
install -Dm644 clients/desktop/data/rdeclient.svg "$root/usr/share/icons/hicolor/scalable/apps/$name.svg"
mkdir -p "$doc" "$root/DEBIAN"
cat LICENSE build/payload/NOTICE > "$doc/copyright"
cat > "$root/DEBIAN/control" <<EOF
Package: $name
Version: $version
Architecture: amd64
Section: net
Priority: optional
Maintainer: RMDE contributors <packages@rmde.invalid>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: openssh-client, xkb-data, libc6 (>= 2.33), libgcc-s1, libgtk-4-1 (>= 4.0), libglib2.0-0 | libglib2.0-0t64, libgraphene-1.0-0, libpango-1.0-0
Description: RMDE desktop client for GTK 4
 Includes the Linux amd64 server for per-user installation over SSH.
EOF
dpkg-deb --root-owner-group -Zxz --build "$root" "$work/${name}_amd64.deb"
mv "$work/${name}_amd64.deb" build/deb/
