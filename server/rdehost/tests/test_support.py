# SPDX-License-Identifier: Apache-2.0
"""Safety boundary for tests that start a host or a Wayland application."""
import os
from pathlib import Path
import stat
from test_accounts import current


def scratch():
    account = current()
    path = Path(os.environ['RDEHOST_TEST_TMP'])
    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != account.uid or metadata.st_mode & 0o077:
        raise RuntimeError(f'test scratch must be a private {account.name}-owned directory')
    return path
