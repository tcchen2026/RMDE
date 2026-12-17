#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Run from the repository root via make deb.
set -eu
umask 022
client=$1
mkdir -p tmp/deb build/deb
work=$(mktemp -d "$PWD/tmp/deb/stage.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' clients/desktop/app/Cargo.toml)~git$SOURCE_DATE_EPOCH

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
 Includes x64, ARMv6 and ARM64 Linux servers for per-user installation over SSH.
EOF
dpkg-deb --root-owner-group -Zxz --build "$root" "$work/${name}_amd64.deb"
mv "$work/${name}_amd64.deb" build/deb/
