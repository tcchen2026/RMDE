#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# Run on a Mac with full Xcode, CMake, Perl and verified upstream source trees.
# No automatic downloads; review and verify the source release checksums first.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
: "${LIBSSH2_SRC:?Set LIBSSH2_SRC to a verified libssh2 source directory}"
: "${OPENSSL_SRC:?Set OPENSSL_SRC to a verified OpenSSL source directory}"
[[ "$(uname -s)" == Darwin ]] || { echo "Requires macOS and full Xcode" >&2; exit 1; }
LIBSSH2_SRC="$(cd "$LIBSSH2_SRC" && pwd)"; OPENSSL_SRC="$(cd "$OPENSSL_SRC" && pwd)"
[[ -f "$LIBSSH2_SRC/include/libssh2.h" && -f "$OPENSSL_SRC/Configure" ]] || exit 1
for t in xcodebuild xcrun cmake perl make /usr/bin/libtool /usr/bin/lipo; do command -v "$t" >/dev/null; done
JOBS="${JOBS:-$(sysctl -n hw.logicalcpu)}"
WORK="${DEPS_BUILD_DIR:-$ROOT/.deps-build}"; mkdir -p "$WORK" "$ROOT/Frameworks/licenses"
# OpenSSL source checkouts must be clean / not configured in-tree. Separate build
# folders isolate targets. Do NOT combine iOS and Simulator archives with lipo.
build_one(){
  local platform="$1" arch="$2" sdk="$3" target="$4" minimum="$5" system="$6"
  local name="$platform-$arch" dir="$WORK/$platform-$arch"
  local sdkpath cc prefix flags
  sdkpath="$(xcrun --sdk "$sdk" --show-sdk-path)"; cc="$(xcrun --sdk "$sdk" --find clang)"
  prefix="$dir/openssl-install"; mkdir -p "$dir/openssl-build" "$dir/ssh-build" "$dir/include"
  case "$platform" in
    macos) flags="-mmacosx-version-min=$minimum" ;;
    ios) flags="-miphoneos-version-min=$minimum" ;;
    simulator) flags="-mios-simulator-version-min=$minimum" ;;
  esac
  echo "==> $name (OpenSSL $target)"
  (
    cd "$dir/openssl-build"
    # ios*-xcrun targets use CROSS_TOP/CROSS_SDK in their upstream configuration.
    export CROSS_TOP="$(dirname "$(dirname "$sdkpath")")" CROSS_SDK="$(basename "$sdkpath")"
    export CC="$cc" AR="$(xcrun --sdk "$sdk" --find ar)" RANLIB="$(xcrun --sdk "$sdk" --find ranlib)"
    export SDKROOT="$sdkpath"
    perl "$OPENSSL_SRC/Configure" "$target" no-shared no-tests no-module no-dso no-zlib \
      --prefix="$prefix" --libdir=lib -isysroot "$sdkpath" "$flags"
    make -j "$JOBS" build_libs
    make install_dev
  ) >"$dir/openssl.log" 2>&1
  cmake -S "$LIBSSH2_SRC" -B "$dir/ssh-build" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER="$cc" \
    -DCMAKE_SYSTEM_NAME="$system" -DCMAKE_OSX_SYSROOT="$sdkpath" \
    -DCMAKE_OSX_ARCHITECTURES="$arch" -DCMAKE_OSX_DEPLOYMENT_TARGET="$minimum" \
    -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY -DCMAKE_INSTALL_PREFIX="$dir/ssh-install" \
    -DBUILD_SHARED_LIBS=OFF -DBUILD_STATIC_LIBS=ON -DBUILD_EXAMPLES=OFF -DBUILD_TESTING=OFF \
    -DCRYPTO_BACKEND=OpenSSL -DOPENSSL_USE_STATIC_LIBS=TRUE \
    -DOPENSSL_ROOT_DIR="$prefix" -DOPENSSL_INCLUDE_DIR="$prefix/include" \
    -DOPENSSL_CRYPTO_LIBRARY="$prefix/lib/libcrypto.a" \
    -DOPENSSL_SSL_LIBRARY="$prefix/lib/libssl.a" \
    -DCMAKE_DISABLE_FIND_PACKAGE_ZLIB=TRUE >"$dir/ssh-cmake.log" 2>&1
  cmake --build "$dir/ssh-build" --parallel "$JOBS" >"$dir/ssh-build.log" 2>&1
  cmake --install "$dir/ssh-build" >>"$dir/ssh-build.log" 2>&1
  local sshlib
  sshlib="$(find "$dir/ssh-install" -name libssh2.a -type f -print -quit)"
  [[ -n "$sshlib" ]] || { echo "No static libssh2 archive ($name)" >&2; exit 1; }
  /usr/bin/libtool -static -o "$dir/libCLibSSH2.a" "$sshlib" "$prefix/lib/libcrypto.a"
  cp "$LIBSSH2_SRC/include/libssh2.h" "$dir/include/"
  cat > "$dir/include/module.modulemap" <<'MAP'
module CLibSSH2 {
  header "libssh2.h"
  export *
}
MAP
}
build_one macos arm64 macosx darwin64-arm64 13.0 Darwin
build_one macos x86_64 macosx darwin64-x86_64 13.0 Darwin
build_one ios arm64 iphoneos ios64-xcrun 16.0 iOS
build_one simulator arm64 iphonesimulator iossimulator-arm64-xcrun 16.0 iOS
build_one simulator x86_64 iphonesimulator iossimulator-x86_64-xcrun 16.0 iOS
mkdir -p "$WORK/macos" "$WORK/simulator"
/usr/bin/lipo -create "$WORK/macos-arm64/libCLibSSH2.a" "$WORK/macos-x86_64/libCLibSSH2.a" -output "$WORK/macos/libCLibSSH2.a"
/usr/bin/lipo -create "$WORK/simulator-arm64/libCLibSSH2.a" "$WORK/simulator-x86_64/libCLibSSH2.a" -output "$WORK/simulator/libCLibSSH2.a"
rm -rf "$ROOT/Frameworks/CLibSSH2.xcframework"
xcodebuild -create-xcframework \
  -library "$WORK/macos/libCLibSSH2.a" -headers "$WORK/macos-arm64/include" \
  -library "$WORK/ios-arm64/libCLibSSH2.a" -headers "$WORK/ios-arm64/include" \
  -library "$WORK/simulator/libCLibSSH2.a" -headers "$WORK/simulator-arm64/include" \
  -output "$ROOT/Frameworks/CLibSSH2.xcframework"
cp "$LIBSSH2_SRC/COPYING" "$ROOT/Frameworks/licenses/libssh2-COPYING.txt"
cp "$OPENSSL_SRC/LICENSE.txt" "$ROOT/Frameworks/licenses/OpenSSL-LICENSE.txt"
{ echo "Built: $(date -u +%FT%TZ)";xcodebuild -version;grep '^#define LIBSSH2_VERSION ' "$LIBSSH2_SRC/include/libssh2.h";shasum -a 256 "$WORK"/*/libCLibSSH2.a; } > "$ROOT/Frameworks/BUILD_PROVENANCE.txt"
echo "Built XCFramework. Next: python3 tools/generate_xcode_project.py && tools/check_apple.sh"
