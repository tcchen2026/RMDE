#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# All desktop clients embed the same three Linux executables and notices.
set -eu
mkdir -p build/payload
work=$(mktemp -d "$TMPDIR/rmde-payload.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
prepare_server() {
    server="server/rdehost/target/$2/release/rdehost"
    mkdir -p "$work/$1" "build/payload/$1"
    gzip -n -c "$server" > "$work/$1/rmde-server.gz"
    cksum < "$server" > "$work/$1/cksum"
}
prepare_server x64 x86_64-unknown-linux-musl
prepare_server armv6 arm-unknown-linux-musleabihf
prepare_server arm64 aarch64-unknown-linux-musl
printf '%s\n' 'RMDE and its embedded RMDE Mono font use the Apache License 2.0.' \
    'RMDE Mono derives from Droid Sans Mono and Droid Sans Fallback' \
    '(Copyright 2006-2010 Google Corp.), renamed, subset and rasterized.' > "$work/NOTICE"
cat server/NOTICE server/theme/share/themes/RMDE/NOTICE \
    server/rdehost/THIRD_PARTY_NOTICES tmp/host-static/musl-1.2.6/COPYRIGHT >> "$work/NOTICE"
printf '%s %s\n' "$RMDE_REVISION" "$RMDE_BUILD" > "$work/version"
for name in x64/rmde-server.gz x64/cksum armv6/rmde-server.gz armv6/cksum \
            arm64/rmde-server.gz arm64/cksum NOTICE version; do
    if ! cmp -s "$work/$name" "build/payload/$name"; then
        mv "$work/$name" "build/payload/$name"
    fi
done
