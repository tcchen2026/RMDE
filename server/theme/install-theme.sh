#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
set -eu
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/themes"
mkdir -p "$DEST"
cp -R "$HERE/share/themes/RMDE" "$DEST/"
printf 'Installed: %s/RMDE\nSelect per application: GTK_THEME=RMDE <app>\n' "$DEST"
