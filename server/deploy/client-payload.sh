#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Use the same Linux executable and notices for every desktop client.
set -eu
server=server/rdehost/target/x86_64-unknown-linux-musl/release/rdehost
mkdir -p build/payload
work=$(mktemp -d "$TMPDIR/rmde-payload.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
gzip -n -c "$server" > "$work/rmde-server.gz"
cksum < "$server" > "$work/cksum"
printf '%s\n' 'RMDE and its embedded VibeOffice Mono font use the Apache License 2.0.' \
    'VibeOffice Mono derives from Droid Sans Mono and Droid Sans Fallback' \
    '(Copyright 2006-2010 Google Corp.), renamed, subset and rasterized.' > "$work/NOTICE"
cat server/NOTICE server/theme/share/themes/RMDE/NOTICE \
    server/rdehost/THIRD_PARTY_NOTICES tmp/host-static/musl-1.2.6/COPYRIGHT >> "$work/NOTICE"
printf '%s %s\n' "$RMDE_REVISION" "$RMDE_BUILD" > "$work/version"
for name in rmde-server.gz cksum NOTICE version; do
    if ! cmp -s "$work/$name" "build/payload/$name"; then
        mv "$work/$name" "build/payload/$name"
    fi
done
