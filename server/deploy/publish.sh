#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# Only the manual release job may publish, after all platform jobs succeed.
set -euo pipefail
case "${MODE:-}" in
    prerelease) prerelease=true ;;
    release) prerelease=false ;;
    *) echo "Select prerelease or release to publish." >&2; exit 2 ;;
esac
: "${GH_TOKEN:?}" "${GITHUB_SHA:?}"
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
day=$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y.%m.%d)
tag="v$day-${GITHUB_SHA:0:6}"
files=(dist/rmde-client-linux-x86_64.AppImage dist/rmde-client-windows-x64.zip dist/rmde-client-macos-universal.dmg)
for file in "${files[@]}"; do test -s "$file"; done
# Check the exact image exercised in the Linux job without running it with write access.
digest=$(sha256sum "${files[0]}")
if [[ ${digest%% *} != "${APPIMAGE_SHA256:?}" ]]; then
    echo "The AppImage differs from the tested Linux build." >&2
    exit 1
fi
unzip -tq "${files[1]}"
if git show-ref --verify --quiet "refs/tags/$tag" || gh release view "$tag" >/dev/null 2>&1; then
    echo "The tag or release $tag already exists. Check the existing release before retrying." >&2
    exit 1
fi
notes="Download the client for your computer. On Linux, make the AppImage executable and run it. Connect to your Linux host over SSH and choose **Install** when prompted. [Getting started](https://github.com/${GITHUB_REPOSITORY:?}/blob/$GITHUB_SHA/README.md#try-it-now)"
gh release create "$tag" "${files[@]}" --draft --target "$GITHUB_SHA" \
    --title "RMDE $tag" --prerelease="$prerelease" --notes "$notes"

# A partial upload stays a draft.
gh release view "$tag" --json assets,isDraft,targetCommitish | python3 -c '
import json, os, sys
release = json.load(sys.stdin)
expected = {os.path.basename(path): os.stat(path).st_size for path in sys.argv[1:]}
actual = {asset["name"]: asset["size"] for asset in release["assets"]}
if not release["isDraft"] or release["targetCommitish"] != os.environ["GITHUB_SHA"] or expected != actual:
    sys.exit("Unexpected release target or assets. Inspect the draft before publishing.")
' "${files[@]}"
if [[ $prerelease == true ]]; then
    gh release edit "$tag" --draft=false --prerelease
else
    gh release edit "$tag" --draft=false --latest
fi
