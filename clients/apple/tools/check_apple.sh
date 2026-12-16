#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
cd "$(dirname "$0")/.."
[[ -d Frameworks/CLibSSH2.xcframework ]] || { echo 'Run tools/build_xcframework.sh first'; exit 1; }
mkdir -p results/apple
python3 tools/generate_xcode_project.py
swift test 2>&1 | tee results/apple/swift-tests.log
xcodebuild -project RDHostApple.xcodeproj -scheme RDHost-macOS \
 -configuration Release -destination 'generic/platform=macOS' \
 CODE_SIGNING_ALLOWED=NO build 2>&1 | tee results/apple/macos-build.log
xcodebuild -project RDHostApple.xcodeproj -scheme RDHost-iOS \
 -configuration Release -destination 'generic/platform=iOS Simulator' \
 CODE_SIGNING_ALLOWED=NO build 2>&1 | tee results/apple/ios-simulator-build.log
xcodebuild -project RDHostApple.xcodeproj -scheme RDHost-iOS \
 -configuration Release -destination 'generic/platform=iOS' \
 CODE_SIGNING_ALLOWED=NO build 2>&1 | tee results/apple/ios-device-build.log
# This only builds. Run the manual Metal/Keychain/background checks on real devices.
