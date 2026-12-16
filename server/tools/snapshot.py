#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Development helper: save a local desktop through rdeclient's control API."""
import argparse
import base64
import json
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'clients/desktop/tests'))
from control_client import Control

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--runtime', type=Path, help='isolated test runtime')
parser.add_argument('--output', type=Path, default=ROOT / 'build/desktop.png')
parser.add_argument('--force', action='store_true', help='replace an attached viewer')
args = parser.parse_args()
host = str(ROOT / 'server/rdehost/target/release/rdehost')
options = ['--runtime', str(args.runtime.resolve())] if args.runtime else []
status = subprocess.run([host, 'start', *options], capture_output=True, text=True, timeout=15)
if status.returncode:
    parser.exit(1, status.stderr)
if json.loads(status.stdout)['attached'] and not args.force:
    parser.exit(1, 'snapshot: a viewer is attached; use --force to replace it\n')
with tempfile.TemporaryDirectory(prefix='snapshot-') as directory:
    directory = Path(directory)
    bridge = directory / 'bridge'
    command = [host, 'serve-stdio', *options]
    bridge.write_text('#!/bin/sh\nexec ' + shlex.join(command) + '\n')
    bridge.chmod(0o700)
    control_file = directory / 'control.json'
    with (directory / 'client.log').open('w+') as log:
        client = subprocess.Popen([str(ROOT / 'clients/desktop/target/release/rdeclient'),
            '--headless', '--control-file', str(control_file), '--ssh-program', str(bridge),
            *(['--takeover'] if args.force else []),
            'localhost'], stdout=log, stderr=log)
        control = None
        try:
            deadline = time.monotonic() + 30
            while not control_file.exists():
                if client.poll() is not None or time.monotonic() >= deadline:
                    log.seek(0)
                    raise RuntimeError(log.read() or 'client startup timed out')
                time.sleep(.02)
            control = Control(json.loads(control_file.read_text()))
            control.request('wait', media_frames=1, timeout_ms=15000)
            # Keep the capture bounded even when an application keeps repainting.
            time.sleep(5)
            snapshot = control.request('snapshot')
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_bytes(base64.b64decode(snapshot['png'], validate=True))
            print(args.output)
        finally:
            if control:
                try:
                    control.request('close', timeout=5)
                except (OSError, AssertionError, EOFError):
                    pass
                finally:
                    control.close()
            try:
                client.wait(timeout=5)
            except subprocess.TimeoutExpired:
                client.kill()
                client.wait()
