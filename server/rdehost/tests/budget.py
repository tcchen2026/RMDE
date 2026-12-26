#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Measure the H1 two-app RSS and idle budgets using the shipped binaries."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

from test_support import scratch

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'clients/desktop/tests'))
sys.path.insert(0, str(REPO / 'server/tools'))
from control_client import Control
from app_probe import resources


def memory(pid):
    """What the process holds and what it held at most, in bytes."""
    status = dict(line.split(':', 1) for line in Path(f'/proc/{pid}/status').read_text().splitlines() if ':' in line)
    return {name: int(status[field].split()[0]) * 1024 for name, field in
            dict(anonymous='RssAnon', file='RssFile', shared='RssShmem', peak_rss='VmHWM').items()}


def scheduler(pid):
    values = dict(line.split(':', 1) for line in Path(f'/proc/{pid}/status').read_text().splitlines() if ':' in line)
    ticks = Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1].split()
    return dict(voluntary=int(values['voluntary_ctxt_switches']),
                involuntary=int(values['nonvoluntary_ctxt_switches']),
                cpu_ticks=int(ticks[11])+int(ticks[12]))


def descendants(pid):
    children = []
    pending = [pid]
    while pending:
        parent = pending.pop()
        try:
            pids = Path(f'/proc/{parent}/task/{parent}/children').read_text().split()
        except FileNotFoundError:
            continue
        for child in map(int, pids):
            try:
                name = Path(f'/proc/{child}/comm').read_text().strip()
            except FileNotFoundError:
                continue
            children.append(dict(pid=child, name=name))
            pending.append(child)
    return children


def main():
    runtime = Path(tempfile.mkdtemp(prefix='h1-budget-', dir=scratch()))
    (runtime / 'home').mkdir(mode=0o700)
    binary = REPO / 'server/rdehost/target/x86_64-unknown-linux-musl/release/rdehost'
    environment = ['/usr/bin/env', f'HOME={runtime}/home', f'XDG_CONFIG_HOME={runtime}/home/.config']
    apps = [environment + [str(REPO / 'server/build/gtk-eight')],
            environment + ['/usr/bin/xfce4-terminal', '--disable-server', '--hide-menubar', '--title=H1 budget terminal']]
    config = runtime / 'config.json'
    config.write_text(json.dumps(dict(demo=False, width=1920, height=1080, server_max_bps=1000000, autostart=apps)))
    config.chmod(0o600)
    options = ['--runtime', str(runtime), '--config', str(config)]
    wrapper = runtime / 'bridge'
    wrapper.write_text('#!/bin/sh\nexec ' + shlex.join([str(binary), 'serve-stdio', *options]) + '\n')
    wrapper.chmod(0o700)
    def status():
        return json.loads(subprocess.check_output([str(binary), 'status', *options]))
    control = client = None
    with (runtime / 'daemon.log').open('wb') as log, (runtime / 'client.log').open('wb') as client_log:
        host = subprocess.Popen([str(binary), 'daemon', *options], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        try:
            end = time.monotonic() + 10
            while not (runtime / 'attach.sock').exists():
                assert host.poll() is None
                assert time.monotonic() < end
                time.sleep(.02)
            client = subprocess.Popen([str(REPO / 'clients/desktop/target/release/rdeclient'),
                '--headless', '--control-file', str(runtime / 'control.json'), '--ssh-program', str(wrapper), 'local'],
                stdin=subprocess.DEVNULL, stdout=client_log, stderr=client_log)
            while not (runtime / 'control.json').exists():
                assert client.poll() is None and time.monotonic() < end
                time.sleep(.02)
            control = Control(json.loads((runtime / 'control.json').read_text()))
            control.request('wait', idle_ms=2000, timeout_ms=15000)
            state = status()
            apps = [w for w in state['scene']['windows'] if not w['app_id'].startswith('shell:')]
            assert len(apps) == 3, state
            bridges = []
            for child in Path(f'/proc/{client.pid}/task/{client.pid}/children').read_text().split():
                if Path(f'/proc/{child}/comm').read_text().strip() == 'rdehost':
                    bridges.append(int(child))
            assert len(bridges) == 1, bridges
            result = dict(runtime=str(runtime), host=resources(host.pid), bridge=resources(bridges[0]), windows=state['scene']['windows'])
            result['host']['memory'] = memory(host.pid)
            assert result['host']['rss_bytes'] <= 24_000_000, result
            assert result['bridge']['private_bytes'] <= 2_000_000, result
            for pid in state['app_pids']:
                env = Path(f'/proc/{pid}/environ').read_bytes().split(b'\0')
                for value in [b'GSK_RENDERER=cairo', b'QT_QUICK_BACKEND=software']:
                    assert value in env, (pid, value)
            result['app_processes'] = descendants(host.pid)
            assert all('python' not in app['name'].lower() for app in result['app_processes']), result
            control.request('close'); control.close(); control = None
            client.wait(timeout=5)
            time.sleep(2)
            # The taskbar's clock wakes the host once a minute.
            if time.time() % 60 > 53:
                time.sleep(9)
            before = scheduler(host.pid)
            time.sleep(5)
            after = scheduler(host.pid)
            result['idle_before'] = before
            result['idle_after'] = after
            assert before == after, result
            result['passed'] = True
            (runtime / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
            print(json.dumps(result, indent=2))
        finally:
            if control:
                control.close()
            if client and client.poll() is None:
                client.terminate(); client.wait(timeout=5)
            subprocess.run([str(binary), 'stop', *options], capture_output=True, timeout=12, check=True)
            host.wait(timeout=12)


if __name__ == '__main__':
    main()
