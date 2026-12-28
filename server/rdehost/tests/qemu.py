#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Run the ARM host, bridge and Wayland app with a native headless rdeclient."""
import base64
import io
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from PIL import Image

from test_support import scratch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'clients/desktop/tests'))
sys.path.insert(0, str(ROOT / 'server/tests'))
from control_client import Control
from reference import look


def memory(pid):
    # Fix qemu's guest base so PIE and mmap residency can be counted separately.
    guest = process = 0
    selected = False
    for line in Path(f'/proc/{pid}/smaps').read_text().splitlines():
        fields = line.split()
        if '-' in fields[0] and len(fields) >= 5:
            start, end = (int(value, 16) for value in fields[0].split('-'))
            selected = 0x100000000 <= start < end <= 0x200000000
        elif fields[0] == 'Rss:':
            size = int(fields[1]) * 1024
            process += size
            if selected:
                guest += size
    assert guest > 0, 'no mappings in the reserved guest address range'
    return dict(guest_rss_bytes=guest, qemu_process_rss_bytes=process)


def main():
    runtime = Path(tempfile.mkdtemp(prefix='h1s-qemu-', dir=scratch()))
    arm = ROOT / 'server/rdehost/target/arm-unknown-linux-musleabihf/release'
    host_binary = arm / 'rdehost'
    qemu = [shutil.which('qemu-arm'), '-cpu', 'arm1176', '-B', '0x100000000']
    assert qemu[0], 'qemu-arm is required'
    config = runtime / 'config.json'
    config.write_text(json.dumps(dict(demo=False, width=640, height=480)))
    config.chmod(0o600)
    options = ['--runtime', str(runtime), '--config', str(config)]
    environment = dict(os.environ, HOME=str(runtime / 'home'), XDG_CONFIG_HOME=str(runtime / 'config'),
        XDG_RUNTIME_DIR=str(runtime / 'xdg'), TMPDIR=str(runtime),
        XKB_CONFIG_ROOT=str(runtime / 'no-xkb'), XKB_CONFIG_EXTRA_PATH=str(runtime / 'no-extra-xkb'))
    bridge = runtime / 'bridge'
    bridge.write_text('#!/bin/sh\nexec ' + shlex.join([*qemu, str(host_binary), 'serve-stdio', *options]) + '\n')
    bridge.chmod(0o700)
    control_file = runtime / 'control.json'
    host = app = client = control = None
    result = dict(runtime=str(runtime), host_binary_bytes=host_binary.stat().st_size)

    def status():
        return json.loads(subprocess.check_output([*qemu, str(host_binary), 'status', *options],
            env=environment, timeout=10))

    def wait_for(predicate, process, label):
        end = time.monotonic() + 15
        while not predicate():
            assert process.poll() is None, f'{label} exited; see {runtime}'
            assert time.monotonic() < end, f'{label} timed out; see {runtime}'
            time.sleep(.02)

    def pixels(colors, name):
        control.request('wait', idle_ms=500, timeout_ms=10000)
        snapshot = control.request('snapshot')
        png = base64.b64decode(snapshot['png'], validate=True)
        (runtime / name).write_bytes(png)
        image = Image.open(io.BytesIO(png)).convert('RGB')
        state = status()
        assert image.size == (state['width'], state['height'])
        dock = next(w['rect'] for w in state['scene']['windows'] if w['app_id'] == 'shell:taskbar')
        assert dock[0] == 0 and dock[2] == state['width'] and dock[1] + dock[3] == state['height']
        window = next(w for w in state['scene']['windows'] if w['pid'] == app.pid)
        x, y, width, height = window['rect']
        assert (width, height) == (64, 32)
        # Snapshots include the floating window's rounded corners over the wallpaper.
        bounds = (x, y, x + width, y + height)
        row = b''.join(bytes((*color[::-1], 255)) * 32 for color in colors)
        layer = dict(x=x, y=y, w=width, h=height, bgra=row * height, glass=None, alpha=False)
        desktop = look.compose(*image.size, [(layer, (bounds, window['focused'], True))])
        expected = Image.frombytes('RGB', image.size, bytes(desktop), 'raw', 'BGRX')
        assert image.crop(bounds).tobytes() == expected.crop(bounds).tobytes()
        return snapshot['media_frames']

    with (runtime / 'host.log').open('wb') as host_log, (runtime / 'app.log').open('wb') as app_log, \
            (runtime / 'client.log').open('wb') as client_log:
        try:
            host = subprocess.Popen([*qemu, str(host_binary), 'daemon', *options], env=environment,
                stdin=subprocess.DEVNULL, stdout=host_log, stderr=host_log)
            wait_for(lambda: (runtime / 'attach.sock').exists(), host, 'host')
            client = subprocess.Popen([str(ROOT / 'clients/desktop/target/release/rdeclient'),
                '--headless', '--control-file', str(control_file), '--ssh-program', str(bridge), 'local'],
                env=environment, stdin=subprocess.DEVNULL, stdout=client_log, stderr=client_log)
            wait_for(control_file.exists, client, 'client')
            control = Control(json.loads(control_file.read_text()))
            control.request('wait', media_frames=1, timeout_ms=10000)
            app = subprocess.Popen([*qemu, str(arm / 'examples/qemu_client')],
                env=dict(environment, XDG_RUNTIME_DIR=str(runtime / 'xdg'), WAYLAND_DISPLAY='wayland-0'),
                stdin=subprocess.DEVNULL, stdout=app_log, stderr=app_log)
            wait_for(lambda: 'released\n' in (runtime / 'app.log').read_text(), app, 'Wayland app')
            first = pixels([(255, 0, 0), (0, 255, 0)], 'first.png')
            control.request('key', key=30, pressed=True)
            control.request('key', key=30, pressed=False)
            control.request('wait', media_frames=first + 1, timeout_ms=10000)
            pixels([(0, 0, 255), (255, 255, 255)], 'after-key.png')
            assert 'Keyboard configuration' not in (runtime / 'apps.log').read_text()
            result['host'] = memory(host.pid)
            result['app'] = memory(app.pid)
            result['status'] = status()
            result['passed'] = True
        finally:
            if control:
                try:
                    control.request('close', timeout=5)
                except (OSError, AssertionError, EOFError):
                    pass
                finally:
                    control.close()
            for process in (client, app):
                if process:
                    if process is app and process.poll() is None:
                        process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
            if host:
                try:
                    if host.poll() is None:
                        subprocess.run([*qemu, str(host_binary), 'stop', *options], env=environment,
                            capture_output=True, timeout=12, check=True)
                finally:
                    try:
                        host.wait(timeout=12)
                    except subprocess.TimeoutExpired:
                        host.kill()
                        host.wait()
                        raise
                if result.get('passed'):
                    assert host.returncode == 0, 'host did not exit cleanly'
                    assert not (runtime / 'attach.sock').exists(), 'host socket remains after stop'
            if client and result.get('passed'):
                assert client.returncode == 0, 'headless client did not exit cleanly'
            (runtime / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
