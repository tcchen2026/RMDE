#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Append a read-only AppDir to the pinned upstream type 2 runtime.
set -eu
umask 022
client=$1
src=clients/desktop/app/linux
mkdir -p tmp/appimage build/linux
work=$(mktemp -d "$PWD/tmp/appimage/stage.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

release=20251108
runtime="tmp/appimage/runtime-x86_64-$release"
digest=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
if ! echo "$digest  $runtime" | sha256sum -c --status 2>/dev/null; then
    curl -fsSL --proto '=https' --retry 3 -o "$work/runtime" \
        "https://github.com/AppImage/type2-runtime/releases/download/$release/runtime-x86_64"
    echo "$digest  $work/runtime" | sha256sum -c -
    mv "$work/runtime" "$runtime"
fi

root="$work/AppDir"
doc="$root/usr/share/doc/rmde-client"
install -Dm755 "$client" "$root/usr/bin/rmde-client"
install -m755 "$src/AppRun" "$root/AppRun"
install -m644 clients/desktop/data/rdeclient.desktop "$root/rmde-client.desktop"
install -m644 clients/desktop/data/rdeclient.svg "$root/rmde-client.svg"
ln -s rmde-client.svg "$root/.DirIcon"
install -d "$doc"
install -m644 LICENSE build/payload/NOTICE "$src/appimage-runtime.txt" "$doc/"

name=rmde-client-linux-x86_64.AppImage
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$RMDE_BUILD} \
    mksquashfs "$root" "$work/app.squashfs" -all-root -noappend -comp zstd -quiet -no-progress
cat "$runtime" "$work/app.squashfs" > "$work/$name"
chmod 755 "$work/$name"
mv "$work/$name" build/linux/
echo "build/linux/$name"
