#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
set -eu
out=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
case ${out##*/} in
    x86_64-unknown-linux-musl) target=x86_64-linux-musl ;;
    arm-unknown-linux-musleabihf) target=arm-linux-musleabihf ;;
    *) echo "unknown static target directory: $out" >&2; exit 1 ;;
esac
crt=crt1.o
for arg do
    case "$arg" in -pie|-static-pie) crt=rcrt1.o ;; esac
done
# Use our musl startup objects, not GCC's crtbegin or Rust's bundled libc.
exec clang --target="$target" -fuse-ld=lld --sysroot="$out/sysroot" \
    -nostartfiles "$out/sysroot/usr/lib/$crt" "$out/sysroot/usr/lib/crti.o" \
    -L"$out/lib" "$@" "$out/sysroot/usr/lib/crtn.o"
