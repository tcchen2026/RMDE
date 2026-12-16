#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Run from the repository root. Build a local test bundle without developer credentials.
set -eu
root="$PWD/build/macos"
target="$PWD/clients/desktop/target"
stage=$(mktemp -d "$TMPDIR/rmde-macos.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/RMDE.app"
bin="$app/Contents/MacOS/rmde-client"
resources="$app/Contents/Resources"
mkdir -p "$app/Contents/MacOS" "$resources" "$root"
cp clients/desktop/app/macos/Info.plist "$app/Contents/"
cp LICENSE "$resources/"
cp build/payload/NOTICE "$resources/"
cargo run --locked --release --manifest-path clients/desktop/Cargo.toml -p rdeclient \
    --example macos_icon -- "$resources/RMDE.icns"
lipo -create "$target/aarch64-apple-darwin/release/rdeclient" \
    "$target/x86_64-apple-darwin/release/rdeclient" -output "$bin"
chmod 755 "$bin"
if [ "$(uname -s)" = Darwin ]; then
    codesign --force --sign - "$app"
    codesign --verify --strict "$app"
else
    # rcodesign verify expects a CMS signature even for ad hoc builds.
    rcodesign sign -C /dev/null "$app"
fi
lipo "$bin" -verify_arch arm64 x86_64
(cd "$stage" && zip -qr rmde-client-macos-universal.zip RMDE.app)
mv "$stage/rmde-client-macos-universal.zip" "$root/"
echo "$root/rmde-client-macos-universal.zip"
