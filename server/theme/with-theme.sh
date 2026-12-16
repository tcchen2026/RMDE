#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Per-application theme selection. Does not change system GTK config or the shim.
set -eu
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ "$#" -eq 0 ]; then
    printf 'Usage: %s <GTK3 application> [args...]\n' "$0" >&2
    exit 2
fi
export XDG_DATA_DIRS="$HERE/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export GTK_THEME=RMDE
export GTK_OVERLAY_SCROLLING=0
exec "$@"
