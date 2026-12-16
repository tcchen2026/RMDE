#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# Sign only the completed universal build. No credentials are needed at compile time.
set -euo pipefail
umask 077
: "${MACOS_DEVELOPER_ID_P12:?}" "${MACOS_DEVELOPER_ID_PASSWORD:?}"
: "${ASC_KEY_ID:?}" "${ASC_ISSUER_ID:?}" "${ASC_KEY_P8:?}"
[[ $(uname -s) == Darwin ]] || { echo "Signing requires macOS." >&2; exit 1; }

out="$PWD/build/macos"
name=rmde-client-macos-universal
test -s "$out/$name.zip"
temp=$(mktemp -d "${RUNNER_TEMP:?}/rmde-sign.XXXXXXXX")
keychain="$temp/release.keychain-db"
previous=()
cleanup() {
    if (( ${#previous[@]} )); then
        security list-keychains -d user -s "${previous[@]}" || true
    fi
    security delete-keychain "$keychain" >/dev/null 2>&1 || true
    rm -rf "$temp"
}
trap cleanup EXIT
printf '%s' "$MACOS_DEVELOPER_ID_P12" | base64 --decode > "$temp/identity.p12"
printf '%s\n' "$ASC_KEY_P8" > "$temp/key.p8"
unset MACOS_DEVELOPER_ID_P12 ASC_KEY_P8
# Retain pre-existing keychains, including paths containing spaces.
keychains=$(security list-keychains -d user)
while IFS='"' read -r _ path _; do
    if [[ -n "$path" ]]; then previous+=("$path"); fi
done <<< "$keychains"
password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$temp/identity.p12" -P "$MACOS_DEVELOPER_ID_PASSWORD" -k "$keychain" -T /usr/bin/codesign
unset MACOS_DEVELOPER_ID_PASSWORD
rm "$temp/identity.p12"
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
unset password
security list-keychains -d user -s "$keychain" ${previous[@]+"${previous[@]}"}
identity=$(security find-identity -v -p codesigning "$keychain" | awk '/"Developer ID Application: / {print $2}')
if [[ ! $identity =~ ^[[:xdigit:]]{40}$ ]]; then
    echo "The certificate must contain one valid Developer ID Application identity." >&2
    exit 1
fi

# Keep credentials private and the contents of the mounted volume readable.
umask 022
stage="$temp/volume"
mkdir -m 755 "$stage"
app="$stage/RMDE.app"
dmg="$temp/$name.dmg"
ditto -x -k "$out/$name.zip" "$stage"
lipo "$app/Contents/MacOS/rmde-client" -verify_arch arm64 x86_64
codesign --force --timestamp --options runtime --sign "$identity" "$app"
codesign --verify --strict --verbose=2 "$app"
"$app/Contents/MacOS/rmde-client" --version
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname RMDE -srcfolder "$stage" -format UDZO "$dmg"
codesign --timestamp --identifier org.rmde.client.dmg --sign "$identity" "$dmg"
codesign --verify --strict "$dmg"

auth=(--key "$temp/key.p8" --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID")
result="$temp/notarization.json"
if ! xcrun notarytool submit "$dmg" "${auth[@]}" --wait --timeout 45m --output-format json > "$result" ||
   [[ $(plutil -extract status raw -o - "$result") != Accepted ]]; then
    if id=$(plutil -extract id raw -o - "$result" 2>/dev/null); then
        xcrun notarytool log "$id" "${auth[@]}" >&2 || true
    fi
    echo "Apple did not accept the DMG." >&2
    exit 1
fi
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
hdiutil verify "$dmg"
mv "$dmg" "$out/$name.dmg"
