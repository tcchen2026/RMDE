#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# rdeclient supplies SSH arguments; local viewing needs only the host bridge.
set -eu
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
exec "$repo/server/rdehost/target/release/rdehost" serve-stdio
