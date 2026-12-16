#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Exercise native apps through the Rust host in isolated temporary desktops."""
import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'server/tests'))
sys.path.insert(0, str(REPO / 'server/rdehost/tests'))
from test_support import scratch
from reference.client import RemoteClient
from reference import wire as W


def resources(pid):
    proc = Path('/proc') / str(pid)
    status = dict(line.split(':', 1) for line in (proc / 'status').read_text().splitlines() if ':' in line)
    memory = dict(line.split(':', 1) for line in (proc / 'smaps_rollup').read_text().splitlines() if ':' in line)
    return dict(rss_bytes=int(status['VmRSS'].split()[0]) * 1024,
                private_bytes=sum(int(memory.get(key, '0').split()[0]) * 1024
                                  for key in ('Private_Clean', 'Private_Dirty')),
                fds=len(list((proc / 'fd').iterdir())),
                mappings=len((proc / 'maps').read_text().splitlines()),
                threads=int(status['Threads']))


def probe(app, binary, output, timeout):
    runtime = Path(tempfile.mkdtemp(prefix='h1-app-' + app['name'] + '-', dir=scratch()))
    home = runtime / 'home'
    home.mkdir(mode=0o700)
    terminal = runtime / 'terminal'
    terminal.write_text('#!/bin/sh\nseq 1 150\nprintf "Ready for input: "\nexec /bin/sh\n')
    terminal.chmod(0o700)
    argv = [s.format(repo=REPO, home=home, terminal=terminal) for s in app['argv']]
    launch = ['/usr/bin/env', 'LMS_TEST_INPUT_LOG=1', *argv]
    config = runtime / 'config.json'
    config.write_text(json.dumps(dict(demo=False, width=1920, height=1080,
                                     server_max_bps=1000000, app_argv=launch)))
    config.chmod(0o600)
    options = ['--runtime', str(runtime), '--config', str(config)]
    result = dict(app=app['name'], argv=argv, runtime=str(runtime), passed=False)
    client = None
    output.mkdir(parents=True, exist_ok=True)
    with (runtime / 'daemon.log').open('wb') as log, (output / 'stream.rdh').open('wb') as capture:
        host = subprocess.Popen([str(binary), 'daemon', *options], stdin=subprocess.DEVNULL,
                                stdout=log, stderr=log)
        def status():
            return json.loads(subprocess.check_output([str(binary), 'status', *options]))
        def pump(seconds):
            end = time.monotonic() + seconds
            while time.monotonic() < end:
                client.pump(min(.03, end-time.monotonic()))
                if client.closed:
                    raise RuntimeError(client.reason)
        def settle():
            end = time.monotonic() + timeout
            while True:
                pump(.15)
                state = status()
                if state['window_stream']['pending_tiles'] == state['window_stream']['hidden_dirty_tiles']:
                    return state
                if time.monotonic() >= end:
                    raise TimeoutError('window delivery did not settle')
        def keys(sequence):
            for key, state in sequence:
                client.cmd('key', key=key, state=state)
        def click(x, y):
            for state in (1, 0):
                client.cmd('pointer', kind='button', button=272, state=state, x=x, y=y)
        try:
            end = time.monotonic() + timeout
            while not (runtime / 'attach.sock').exists():
                assert host.poll() is None, (runtime / 'daemon.log').read_text()
                assert time.monotonic() < end, 'daemon startup timeout'
                time.sleep(.02)
            client = RemoteClient.process([str(binary), 'serve-stdio', *options])
            original_recv = client.recv
            def recv(delay):
                data = original_recv(delay)
                if data:
                    capture.write(data)
                return data
            client.recv = recv
            client.expected_mode = 'windows-v1'
            client.window_cache_limit = 192 * 1024 * 1024
            client.send(W.message(W.HELLO, dict(version=1, action='attach', render_mode='windows-v1',
                max_bps=1000000, credit_bytes=65536, window_cache_bytes=client.window_cache_limit,
                extensions=['wheel-v1', 'keymap-v1'], keyboard=dict(layout='de'))))
            client.until(lambda: client.welcome is not None, 5)
            client.until(lambda: client.tiles > 0, timeout)
            client.until(lambda: any(w['pid'] is not None for w in status()['scene']['windows']), timeout)
            pump(3)
            state = status()
            assert any(w['pid'] is not None for w in state['scene']['windows']), 'no mapped native window'
            client.image().save(output / 'initial.png')
            if app['input']:
                state = settle()
                if app['input'] == 'entry':
                    win = next(w for w in state['scene']['windows'] if w['title'] == 'Session properties')
                    metrics = json.loads((runtime / 'gtk-metrics.json').read_text())
                    click(win['rect'][0] + 20, win['rect'][1] + 10)
                    pump(.1)
                    x = win['rect'][0] + metrics['entry'][0] + 20
                    y = win['rect'][1] + metrics['entry'][1] + 10
                    click(x, y)
                    keys([(29,1),(30,1),(30,0),(29,0),(14,1),(14,0)])
                else:
                    win = next(w for w in state['scene']['windows'] if w['pid'] is not None)
                    x, y, w, h = win['rect']
                    click(x+w//2, y+h-25)
                settle()
                before = client.image().tobytes()
                keys([(21,1),(21,0)])
                settle()
                result['typing_changed_pixels'] = before != client.image().tobytes()
                assert result['typing_changed_pixels'], 'typed key did not change pixels'
                client.image().save(output / 'typed.png')
                if app['input'] == 'entry':
                    assert 'ENTRY_CHANGED z\n' in (runtime / 'apps.log').read_text()
                    result['german_evdev_21'] = 'z'
                else:
                    before = client.image().tobytes()
                    client.cmd('pointer', kind='axis', x=x+w//2, y=y+h//2, dx=0, dy=-1200)
                    settle()
                    result['wheel_changed_pixels'] = before != client.image().tobytes()
                    assert result['wheel_changed_pixels'], 'wheel did not move scrollback'
                    client.image().save(output / 'scrolled.png')
            result.update(passed=True, windows=status()['scene']['windows'], tiles=client.tiles,
                          host=resources(host.pid), bridge=resources(client.process_handle.pid))
        except Exception as error:
            result['error'] = str(error)
        finally:
            if client:
                client.close()
            stopped = subprocess.run([str(binary), 'stop', *options], capture_output=True, timeout=12)
            try:
                host.wait(timeout=12)
            except subprocess.TimeoutExpired:
                host.kill(); host.wait(); raise
            result['host_exit'] = host.returncode
            result['stop_exit'] = stopped.returncode
            result['stderr_tail'] = (runtime / 'apps.log').read_text(errors='replace')[-4000:] if (runtime / 'apps.log').exists() else ''
            (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--app', help='Name in server/tests/apps.json; default: all apps')
    parser.add_argument('--host-binary', type=Path, default=REPO / 'server/rdehost/target/release/rdehost')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--timeout', type=float, default=20)
    args = parser.parse_args()
    if args.output is None:
        args.output = scratch() / 'apps'
    apps = json.loads((REPO / 'server/tests/apps.json').read_text())
    if args.app:
        apps = [a for a in apps if a['name'] == args.app]
        if not apps:
            parser.error('unknown app')
    results = [probe(app, args.host_binary.resolve(), args.output / app['name'], args.timeout) for app in apps]
    print(json.dumps([dict(app=r['app'], passed=r['passed'], error=r.get('error'), runtime=r['runtime']) for r in results], indent=2))
    return 0 if all(r['passed'] for r in results) else 1


if __name__ == '__main__':
    raise SystemExit(main())
