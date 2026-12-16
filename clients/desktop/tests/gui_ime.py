#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Real Pinyin and Hangul through GTK, with private X11, D-Bus and XDG state.

Run with `make client-ime-test`. Only the transport is fake; xdotool types
into the real client and the fake host's COMMAND log is the oracle.
Logs and private configs stay in tmp/gui-ime-*; no test account is used.
"""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from control_client import Control
from gui_common import find_window, keys, wait_for, xdotool

ROOT = Path(__file__).resolve().parents[3]
TARGET = ROOT / 'clients/desktop/target/release'
CLIENT = os.environ.get('RDECLIENT_E2E_BINARY', str(TARGET / 'rdeclient'))
ENGINES = {'fcitx': ('nihao', '你好', [49, 23, 35, 30, 24]),
           'ibus': ('gks', '한', [34, 37, 31])}
DIRECTORIES = {'XDG_CONFIG_HOME': 'config', 'XDG_DATA_HOME': 'data',
               'XDG_CACHE_HOME': 'cache', 'XDG_STATE_HOME': 'state',
               'XDG_RUNTIME_DIR': 'runtime', 'TMPDIR': 'tmp'}


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True, timeout=15).stdout.strip()


@contextmanager
def process(args, log):
    with log.open('w') as output:
        child = subprocess.Popen(args, stdout=output, stderr=output)
        try:
            yield child
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)


def configure(engine, directory):
    if engine == 'fcitx':
        config = directory / 'config/fcitx5'
        config.mkdir()
        (config / 'profile').write_text('''[Groups/0]
Name=Default
Default Layout=us
DefaultIM=pinyin

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=pinyin
Layout=

[GroupOrder]
0=Default
''')
        return ['fcitx5', '--disable=cloudpinyin']
    for schema, key, value in (
            ('general', 'preload-engines', "['hangul']"),
            ('general', 'use-system-keyboard-layout', 'true'),
            ('general', 'use-xmodmap', 'false'),
            ('engine.hangul', 'hangul-keyboard', '2'),
            ('engine.hangul', 'initial-input-mode', 'hangul')):
        run('gsettings', 'set', f'org.freedesktop.ibus.{schema}', key, value)
    return ['ibus-daemon', '--panel=disable', '--emoji-extension=disable']


def ready(engine):
    args = ['fcitx5-remote', '--check'] if engine == 'fcitx' else ['ibus', 'address']
    result = subprocess.run(args, capture_output=True, text=True, timeout=5)
    return result.returncode == 0 and (engine == 'fcitx' or result.stdout.startswith('unix:'))


def check(engine, directory):
    word, committed, codes = ENGINES[engine]
    # Hangul commits the syllable, then inserts Space; Pinyin uses it to select.
    expected_texts = [committed] if engine == 'fcitx' else [committed, ' ']
    expected_commit = [dict(generation=7, op='text', text=text) for text in expected_texts]
    command = configure(engine, directory)
    with process(command, directory / 'engine.log') as daemon:
        wait_for(lambda: ready(engine), f'{engine} did not start', timeout=20)
        path = directory / 'control.json'
        args = [CLIENT, '--window', '--fit',
                '--control-file', str(path), '--ssh-program', str(TARGET / 'rdcore-fake-ssh'), 'ime']
        with process(args, directory / 'client.log') as client:
            wait_for(path.exists, 'no control file', timeout=20)
            control = Control(json.loads(path.read_text()))
            try:
                control.request('wait', media_frames=16)
                window = find_window('^ime - RMDE$')
                xdotool('windowfocus', '--sync', window)
                steps = []
                previous_log = ''

                def commands(label):
                    nonlocal previous_log
                    log = control.request('status')['ssh_log']
                    assert log.startswith(previous_log), 'COMMAND log was truncated'
                    previous_log = log[:log.rfind('\n') + 1]
                    result = [json.loads(line[8:]) for line in previous_log.splitlines()
                              if line.startswith('COMMAND ')]
                    steps.append(dict(step=label, commands=result))
                    (directory / 'commands.json').write_text(json.dumps(steps, ensure_ascii=False, indent=2) + '\n')
                    return [c for c in result if c['op'] in ('key', 'text')]

                def field(name):
                    key, purpose = {'text': ('F1', 'text'), 'password': ('F2', 'password'),
                                    'none': ('F3', None)}[name]
                    keys(window, key)
                    expected = None if purpose is None else dict(rect=[245, 126, 2, 16], purpose=purpose)
                    wait_for(lambda: control.request('status')['field'] == expected, f'no {name} field')
                    time.sleep(.2)  # GTK applies the host's field after the core.

                def type_word():
                    xdotool('type', '--clearmodifiers', '--delay', 80, word)
                    time.sleep(.3)

                field('text')
                if engine == 'fcitx':
                    run('fcitx5-remote', '-s', 'pinyin')
                    run('fcitx5-remote', '-o')
                    assert run('fcitx5-remote', '-n') == 'pinyin'
                else:
                    run('ibus', 'engine', 'hangul')
                    assert run('ibus', 'engine') == 'hangul'
                time.sleep(.3)
                before = commands('text field ready')
                type_word()
                assert commands('preedit') == before, 'preedit or composing keys reached the host'
                keys(window, 'space')
                time.sleep(.4)
                composed = commands('committed')[len(before):]
                assert composed == expected_commit, composed

                for name in ('password', 'none'):
                    field(name)
                    before = commands(f'{name} ready')
                    type_word()
                    keys(window, 'space')
                    time.sleep(.3)
                    raw = commands(f'{name} raw')[len(before):]
                    expected = [(code, state) for code in [*codes, 57] for state in (1, 0)]
                    assert [(c.get('key'), c.get('state')) for c in raw] == expected, raw

                # Control injects only the fake's F2/F3 cue, changing remote focus
                # without first asking the input method to handle a function key.
                for name, code in (('password', 60), ('none', 61)):
                    field('text')
                    before = commands(f'before switch to {name}')
                    type_word()
                    assert commands(f'pending switch to {name}') == before
                    control.request('key', key=code, pressed=True)
                    control.request('key', key=code, pressed=False)
                    purpose = None if name == 'none' else dict(rect=[245, 126, 2, 16], purpose=name)
                    wait_for(lambda: control.request('status')['field'] == purpose, 'field did not change')
                    time.sleep(.3)
                    after = commands(f'switched to {name}')
                    expected = [dict(generation=7, op='key', key=code, state=state) for state in (1, 0)]
                    assert after[len(before):] == expected, after[len(before):]
                    field('text')
                    before = commands(f'returned from {name}')
                    expected = [dict(generation=7, op='key', key=59, state=state) for state in (1, 0)]
                    assert before[len(after):] == expected, before[len(after):]
                    type_word()
                    assert commands(f'new preedit after {name}') == before
                    keys(window, 'space')
                    time.sleep(.3)
                    after = commands(f'new commit after {name}')[len(before):]
                    assert after == expected_commit, after

                assert daemon.poll() is None, 'input method exited'
                control.request('close')
                assert client.wait(timeout=10) == 0
                assert not path.exists(), 'client left its control file'
                version = run('fcitx5', '--version') if engine == 'fcitx' else run('ibus', 'version')
                (directory / 'result.json').write_text(json.dumps(dict(
                    engine=engine, version=version, checks=5, text=expected_texts,
                    config=os.environ['XDG_CONFIG_HOME'], display=os.environ['DISPLAY'],
                    bus=os.environ['DBUS_SESSION_BUS_ADDRESS']), ensure_ascii=False, indent=2) + '\n')
                print(f'PASS {engine}: compose, password, no field, two pending focus changes', flush=True)
            finally:
                control.close()


def private_environment(directory, engine):
    env = dict(os.environ)
    for key in ('DBUS_SESSION_BUS_ADDRESS', 'DBUS_SESSION_BUS_PID', 'DBUS_SESSION_BUS_WINDOWID',
                'IBUS_ADDRESS', 'WAYLAND_DISPLAY', 'DISPLAY', 'SESSION_MANAGER'):
        env.pop(key, None)
    for key, name in DIRECTORIES.items():
        path = directory / name
        path.mkdir(mode=0o700)
        env[key] = str(path)
    env.update(GTK_IM_MODULE=engine, GDK_BACKEND='x11', GTK_A11Y='none',
               XMODIFIERS=f'@im={engine}', GSETTINGS_BACKEND='dconf')
    return env


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engine', choices=ENGINES, help=argparse.SUPPRESS)
    parser.add_argument('--directory', type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.engine:
        # Refuse a direct worker invocation in the user's desktop environment.
        if (args.directory is None
                or any(os.environ.get(key) != str(args.directory / name) for key, name in DIRECTORIES.items())
                or not os.environ.get('DBUS_SESSION_BUS_ADDRESS') or not os.environ.get('DISPLAY')):
            raise SystemExit('IME worker needs the launcher\'s private XDG, D-Bus and Xvfb session')
        check(args.engine, args.directory)
        return
    directory = Path(tempfile.mkdtemp(prefix='gui-ime-', dir=ROOT / 'tmp'))
    print(f'IME evidence: {directory}', flush=True)
    for engine in ENGINES:
        path = directory / engine
        path.mkdir(mode=0o700)
        env = private_environment(path, engine)
        argv = ['xvfb-run', '-a', '-s', '-screen 0 1280x800x24', '/usr/bin/dbus-run-session', '--',
                sys.executable, '-B', __file__, '--engine', engine, '--directory', str(path)]
        with (path / 'session.log').open('w') as log:
            child = subprocess.Popen(argv, env=env, stdout=log, stderr=log, start_new_session=True)
            try:
                status = child.wait(timeout=120)
            finally:
                try:
                    os.killpg(child.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait(timeout=5)
        log = (path / 'session.log').read_text()
        print('\n'.join(line for line in log.splitlines() if line.startswith('PASS ')) if status == 0
              else '\n'.join(log.splitlines()[-30:]), flush=True)
        assert status == 0, f'{engine} failed; see {path}'
    print('PASS real input methods 2/2', flush=True)


if __name__ == '__main__':
    def terminated(signum, _frame):
        raise SystemExit(128 + signum)
    signal.signal(signal.SIGTERM, terminated)
    main()
