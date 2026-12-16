#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Run the native app probe and check the passwd home for writes."""
import argparse
import json
import os
from pathlib import Path
import pwd
import sys
import tempfile
import time

from test_support import scratch

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'server/tools'))
from app_probe import probe


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host-binary', type=Path, required=True)
    args = parser.parse_args()
    output = Path(tempfile.mkdtemp(prefix='h1-home-isolation-', dir=scratch()))
    home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    # The harness's build files and the agents' transcripts are independent writes.
    excluded = {REPO, home / '.codex', home / '.claude'}
    started = time.time_ns()
    apps = json.loads((REPO / 'server/tests/apps.json').read_text())
    results = [probe(app, args.host_binary.resolve(), output / app['name'], 30) for app in apps]
    ended = time.time_ns()
    changed, errors = [], []
    count = 0
    for directory, children, files in os.walk(home, onerror=lambda e: errors.append(str(e))):
        path = Path(directory)
        children[:] = [name for name in children if (path / name).resolve() not in excluded]
        for name in ['.', *files]:
            file = path / name
            try:
                stamp = file.lstat().st_mtime_ns
            except FileNotFoundError:
                continue
            count += 1
            if started <= stamp <= ended:
                changed.append(str(file))
    result = dict(apps=[dict(app=r['app'], passed=r['passed']) for r in results],
                  real_home=str(home), entries_checked=count, changed=changed,
                  scan_errors=errors, excluded=sorted(map(str, excluded)),
                  started_ns=started, ended_ns=ended)
    (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(dict(output=str(output), **result), indent=2), flush=True)
    return 0 if all(r['passed'] for r in results) and not changed and not errors else 1


if __name__ == '__main__':
    raise SystemExit(main())
