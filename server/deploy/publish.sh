#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# Only the manual release job may publish, after all platform jobs succeed.
set -euo pipefail
case "${MODE:-}" in
    prerelease) prerelease=true; latest=false ;;
    release) prerelease=false; latest=true ;;
    *) echo "Select prerelease or release to publish." >&2; exit 2 ;;
esac
: "${GH_TOKEN:?}" "${GITHUB_SHA:?}" "${GITHUB_REPOSITORY:?}"
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
day=$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y.%m.%d)
tag="v$day-${GITHUB_SHA:0:6}"
files=(dist/rmde-client-linux-x86_64.AppImage dist/rmde-client-windows-x64.zip dist/rmde-client-macos-universal.dmg)
digests=("${APPIMAGE_SHA256:?}" "${WINDOWS_X64_SHA256:?}" "${DMG_SHA256:?}")

# Check every download against its producing job before using write access.
shopt -s nullglob dotglob
downloads=(dist/*)
if (( ${#downloads[@]} != ${#files[@]} )); then
    echo "Expected exactly the three RMDE packages." >&2
    exit 1
fi
for i in "${!files[@]}"; do
    file=${files[i]}
    [[ -f $file && -s $file && ! -L $file ]] || { echo "Invalid package $file" >&2; exit 1; }
    digest=$(sha256sum "$file")
    [[ ${digest%% *} == "${digests[i]}" ]] || { echo "Digest mismatch for $file" >&2; exit 1; }
done
unzip -tq "${files[1]}"

# A draft may exist without its tag. Stop on API errors as well as duplicates.
repo="repos/$GITHUB_REPOSITORY"
refs=$(gh api "$repo/git/matching-refs/tags/$tag" --jq '.[].ref')
releases=$(gh api "$repo/releases?per_page=100" --paginate --jq '.[].tag_name')
if grep -Fxq "refs/tags/$tag" <<< "$refs" || grep -Fxq "$tag" <<< "$releases"; then
    echo "The tag or release $tag already exists. Inspect it before retrying." >&2
    exit 1
fi
notes="Download the client for your computer. On Linux, make the AppImage executable and run it. Connect to your Linux host over SSH and choose **Install** when prompted. [Getting started](https://github.com/$GITHUB_REPOSITORY/blob/$GITHUB_SHA/README.md#try-it-now)"
id=$(gh api "$repo/releases" --method POST -f tag_name="$tag" -f target_commitish="$GITHUB_SHA" \
    -f name="RMDE $tag" -f body="$notes" -F draft=true -F prerelease="$prerelease" --jq '.id')
[[ $id =~ ^[0-9]+$ ]]
gh release upload "$tag" "${files[@]}" --repo "$GITHUB_REPOSITORY"

# Inspect and publish the exact draft we created. A partial upload stays a draft.
endpoint="$repo/releases/$id"
gh api "$endpoint" | python3 -I -c '
import json, os, sys
draft = json.load(sys.stdin)
tag, *files = sys.argv[1:]
if (not draft["draft"] or draft["tag_name"] != tag or
        draft["target_commitish"] != os.environ["GITHUB_SHA"] or
        draft["prerelease"] != (os.environ["MODE"] == "prerelease")):
    sys.exit("Unexpected release target. Inspect the draft before publishing.")
expected = {os.path.basename(path): (os.stat(path).st_size, "sha256:" + digest)
            for path, digest in zip(files[:3], files[3:], strict=True)}
assets = draft["assets"]
uploaded = {a["name"]: (a["size"], a.get("digest")) for a in assets if a["state"] == "uploaded"}
if len(assets) != len(expected) or uploaded != expected:
    sys.exit("Unexpected release assets. Inspect the draft before publishing.")
' "$tag" "${files[@]}" "${digests[@]}"
gh api "$endpoint" --method PATCH -F draft=false -f make_latest="$latest" --jq '.html_url'
