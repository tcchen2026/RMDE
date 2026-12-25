#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""R5 UI checks under xvfb-run (see `make gui-test`), against the fake
transport, so no account is needed:

1. Connection dialog: the compact view and each Options tab. Connect, with
   Window chosen, opens the session window at 1:1; the recent list keeps the
   connection (mode 0600, no secrets), and the next start connects to it
   with Enter.
2. Progress: Cancel returns to the dialog. Error: Details holds ssh's
   messages, OK returns to the dialog; from the command line, exit 1.
   Closing the dialog without connecting removes the control file.
3. Full screen under xfwm4 uses a 150% virtual desktop. Ctrl+Alt+Break
   and the bar's restore button keep its size. Check pointer mapping, key
   routing, scrolling and the Disconnect prompt.
4. HiDPI (GDK_SCALE=2) halves the automatic resolution. Windows are 1:1.
5. BBR advice: after a session whose host reported another TCP congestion
   control, a message follows the session window; hidden, it stays away
   for that computer for 30 days.

Screenshots go to build/ui/. Kills only processes it starts.
"""
import json
import os
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

from control_client import Control
from e2e_ssh import ROOT, stop_process
from gui_common import cancel_save_as, experience_profiles, login_config, shows_golden
from gui_xvfb import (CLIENT, FAKE, capture, find_window, geometry, keys, region,
                      screenshot, wait_for, xdotool)

SCREEN = (1920, 1200)
REFUSED = 'ssh: connect to host nohost port 22: Connection refused'


class Client:
    """rdeclient with a control file; the control channel serves once a
    session exists."""

    def __init__(self, directory, *args, env=None, ssh_program=FAKE):
        self.path = directory / f'client-{time.monotonic_ns()}.json'
        self.log = self.path.with_suffix('.log')
        self.output = self.log.open('wb')
        if not args:
            args = ('-F', str(login_config(directory)))
        self.process = subprocess.Popen([str(CLIENT), '--control-file', str(self.path),
                                         '--ssh-program', str(ssh_program), *args],
                                        env=env, stdout=self.output, stderr=self.output)
        wait_for(self.path.exists, 'no control file')
        self.control = None

    def connect(self):
        self.control = Control(json.loads(self.path.read_text()))
        return self.control

    def ssh_log(self):
        return self.control.request('status')['ssh_log'].splitlines()

    def commands(self):
        return [json.loads(line[8:]) for line in self.ssh_log() if line.startswith('COMMAND ')]

    def hello_size(self):
        sizes = [line.split()[2:] for line in self.ssh_log() if line.startswith('HELLO desktop_size')]
        assert len(sizes) == 1, sizes
        return tuple(map(int, sizes[0]))

    def wait_exit(self, code=0):
        assert self.process.wait(timeout=10) == code, self.log.read_text()

    def close(self):
        if self.control:
            self.control.close()
        stop_process(self.process)
        self.output.close()


def press(window, *names):
    """Keys with a pause after each, so the dialog can map what a key shows."""
    for name in names:
        keys(window, name)
        time.sleep(.2)


def click_in(window, x, y):
    """A click relative to the window; xfwm4 skews getwindowgeometry's position."""
    xdotool('mousemove', '--sync', '--window', window, x, y)
    xdotool('click', 1)


def environment(directory, **extra):
    return dict(os.environ, XDG_CONFIG_HOME=str(directory / 'config'), **extra)


def golden(window, **options):
    wait_for(lambda: shows_golden(capture(window), **options), 'canvas differs from golden.bgra')


def check_dialog(directory):
    """Check 1: the dialog, its tabs, Connect, and the recent list."""
    env = environment(directory)
    client = Client(directory, env=env)
    try:
        dialog = find_window('^RMDE Connection$')
        xdotool('windowfocus', '--sync', dialog)
        xdotool('type', '--delay', 10, 'alice@vps.example.org')
        screenshot(dialog, 'connection-compact')
        press(dialog, 'alt+o')
        for key, name in (('alt+g', 'general'), ('alt+d', 'display'), ('alt+r', 'local-resources'),
                          ('alt+e', 'experience'), ('alt+a', 'advanced')):
            keys(dialog, key)
            time.sleep(.3)
            screenshot(dialog, f'options-{name}')
        press(dialog, 'alt+d', 'alt+w', 'alt+o', 'alt+m', 'ctrl+a')
        xdotool('type', 'fixture')
        keys(dialog, 'alt+c')
        window = find_window('^fixture - RMDE$')
        client.connect().request('wait', media_frames=16)
        golden(window)
        assert geometry(window)[2] < SCREEN[0], 'Window was chosen, not full screen'
        client.control.request('close')
        client.wait_exit()
    finally:
        client.close()
    path = directory / 'config/rdeclient/connections.json'
    assert path.stat().st_mode & 0o777 == 0o600 and path.parent.stat().st_mode & 0o777 == 0o700
    saved = json.loads(path.read_text())['recent']
    expected = dict(computer='fixture', identity=None, port=None,
                    remote_command='~/.rmde/rmde-server serve-stdio',
                    fullscreen=False, resolution='auto', scale='auto', glass=False, vp8=True, connection_bar=True, keys='fullscreen', clipboard=True)
    assert saved == [expected], saved
    # The next start offers the last connection; Enter connects to it.
    client = Client(directory, env=env)
    try:
        dialog = find_window('^RMDE Connection$')
        keys(dialog, 'Return')
        window = find_window('^fixture - RMDE$')
        client.connect().request('wait', media_frames=16)
        golden(window)
    finally:
        client.close()
    return dict(saved=saved[0])


def refusing_ssh(directory):
    path = directory / 'refuse'
    path.write_text(f'#!/bin/sh\necho "{REFUSED}" >&2\nexit 255\n')
    path.chmod(0o700)
    return path


def check_login(directory):
    env = environment(directory)
    recent = directory / 'config/rdeclient/connections.json'
    saved = recent.read_text()
    client = Client(directory, env=env)
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', '--delay', 20, 'demo.example.org:2222')
        press(dialog, 'Return')
        prompt = find_window('^RMDE$')
        screenshot(prompt, 'login-username')
        press(prompt, 'Escape')
        assert recent.read_text() == saved
        press(dialog, 'Return')
        prompt = find_window('^RMDE$')
        xdotool('windowfocus', '--sync', prompt)
        xdotool('type', '--delay', 20, 'alice')
        keys(prompt, 'Return')
        find_window('^alice@demo[.]example[.]org - RMDE$')
        client.connect().request('wait', media_frames=16)
        client.control.request('close')
        client.wait_exit()
    finally:
        client.close()
    history = json.loads(recent.read_text())['recent']
    assert [(row['computer'], row['port']) for row in history[:2]] == [('alice@demo.example.org', 2222), ('fixture', None)]
    client = Client(directory, env=env)
    try:
        dialog = find_window('^RMDE Connection$')
        screenshot(dialog, 'login-address')
        keys(dialog, 'Return')
        find_window('^alice@demo[.]example[.]org - RMDE$')
        client.connect().request('wait', media_frames=16)
    finally:
        client.close()
    client = Client(directory, env=env)
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m')
        click_in(dialog, 465, 98)
        popup = find_window('^RMDE$')
        # The last row is an SSH alias without a saved connection.
        click_in(popup, 150, geometry(popup)[3] - 27)
        screenshot(dialog, 'login-config')
        keys(dialog, 'Return')
        find_window('^home-lab - RMDE$')
        client.connect().request('wait', media_frames=16)
    finally:
        client.close()
    return dict(username=True, inline_port=2222, alias='home-lab')


def check_file_dialog(directory):
    # Keep the native chooser on this Xvfb display and out of the user's portal.
    home = directory / 'file-dialog'
    home.mkdir(mode=0o700)
    env = environment(home, HOME=str(home), XDG_RUNTIME_DIR=str(home),
                      DBUS_SESSION_BUS_ADDRESS='unix:path=' + str(home / 'no-bus'),
                      GSETTINGS_BACKEND='memory', GIO_USE_VFS='local')
    client = Client(home, '--window', 'file-prompt', env=env)
    try:
        return cancel_save_as(client, press, screenshot)
    finally:
        client.close()


def check_glass(directory):
    env = environment(directory)
    for first in (True, False):
        client = Client(directory, env=env)
        try:
            dialog = find_window('^RMDE Connection$')
            if first:
                press(dialog, 'alt+m', 'ctrl+a')
                xdotool('type', 'alice@glass-test')
                press(dialog, 'alt+o')
                wait_for(lambda: geometry(dialog)[3] > 400, 'Show Options did not open')
                time.sleep(.3)
                press(dialog, 'alt+d', 'alt+t')
                screenshot(dialog, 'options-glass')
            keys(dialog, 'alt+c')
            find_window('^alice@glass-test - RMDE$')
            client.connect().request('wait', media_frames=16)
            client.control.request('close')
            client.wait_exit()
        finally:
            client.close()
    return dict(restored=True)


def check_install(directory):
    env = environment(directory)
    history = directory / 'config/rdeclient/connections.json'
    before = history.read_bytes()
    for mode, key in [('install-test', 'Return'), ('occupied', 'Return'), ('newer', 'Return'),
                      ('logoff', 'Return'), ('occupied', 'alt+t'), ('inactive', 'alt+c'),
                      ('logoff', 'alt+l'), ('newer', 'alt+t'), ('install-test', 'alt+i'),
                      ('install-arm64', 'alt+i'), ('update-test', 'alt+u')]:
        client = Client(directory, '--window', mode, env=env)
        try:
            find_window('^RMDE$')
            wait_for(lambda: len(xdotool('search', '--onlyvisible', '--name', '^RMDE$').splitlines()) == 2,
                     f'no confirmation dialog for {mode}')
            prompt = find_window('^RMDE$')
            screenshot(prompt, 'takeover-confirm' if mode == 'occupied' else 'server-' + mode.split('-')[0])
            if mode == 'logoff':
                keys(prompt, 'alt+l')
                wait_for(lambda: find_window('^RMDE$') != prompt, 'no logoff confirmation')
                prompt = find_window('^RMDE$')
                screenshot(prompt, 'session-logoff-confirm')
            keys(prompt, key)
            if key == 'Return':
                client.wait_exit()
                assert history.read_bytes() == before
            else:
                find_window(f'^{mode} - RMDE$')
                client.connect().request('wait', media_frames=16)
                client.control.request('close')
                client.wait_exit()
        finally:
            client.close()
    subprocess.run([CLIENT, '--window', '--ssh-program', FAKE, 'disconnect'],
                   env=env, timeout=10, check=True)
    return dict(install=True, update=True, default_cancel=True, takeover=True, disconnect=True)


def error_dialog():
    """The error dialog, after the progress dialog of the same title closed."""
    time.sleep(.5)
    return find_window('^RMDE$')


def check_progress_and_error(directory):
    """Check 2: Cancel while connecting, then a refused connection."""
    env = environment(directory)
    client = Client(directory, env=env)
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', 'silent')  # this fake never answers
        keys(dialog, 'alt+c')
        progress = find_window('^RMDE$')
        screenshot(progress, 'progress')
        keys(progress, 'Escape')
        find_window('^RMDE Connection$')
        keys(dialog, 'Escape')
        client.wait_exit()
    finally:
        client.close()
    client = Client(directory, env=env, ssh_program=refusing_ssh(directory))
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', 'nohost')
        keys(dialog, 'alt+c')
        error = error_dialog()
        keys(error, 'alt+d')
        time.sleep(.3)
        screenshot(error, 'error-details')
        keys(error, 'Return')
        find_window('^RMDE Connection$')
        keys(dialog, 'Escape')
        client.wait_exit()
    finally:
        client.close()
    # Started with a destination, a failure ends the client.
    client = Client(directory, '--window', 'nohost', env=env, ssh_program=refusing_ssh(directory))
    try:
        keys(error_dialog(), 'Return')
        client.wait_exit(1)
        assert 'cannot connect to nohost' in client.log.read_text()
    finally:
        client.close()
    recent = json.loads((directory / 'config/rdeclient/connections.json').read_text())['recent']
    assert [c['computer'] for c in recent] == ['fixture'], 'a failed connection was saved'
    # Closing the dialog without connecting removes the control file too.
    client = Client(directory, env=env)
    try:
        keys(find_window('^RMDE Connection$'), 'Escape')
        client.wait_exit()
        assert not client.path.exists(), 'control file survived exit'
    finally:
        client.close()
    return dict(refused=REFUSED)


def key_commands(client, key):
    return [c for c in client.commands() if c['op'] == 'key' and c['key'] == key]


def check_fullscreen(directory):
    """Check 3, under a window manager, which full screen needs."""
    env = environment(directory)
    manager = subprocess.Popen(['xfwm4', '--compositor=off', '--sm-client-disable'], env=env,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    client = None
    try:
        time.sleep(1)
        xdotool('mousemove', 900, 600)
        client = Client(directory, '--fullscreen', '--scale', '150%', 'resize', env=env)
        window = find_window('^resize - RMDE$')
        control = client.connect()
        control.request('wait', media_frames=16)
        wait_for(lambda: geometry(window) == (0, 0, *SCREEN), 'not full screen')
        assert client.hello_size() == (1280, 800), client.hello_size()
        click_in(window, 150, 75)
        wait_for(lambda: any(c.get('kind') == 'button' and (c['x'],c['y']) == (100,50)
                             for c in client.commands()), 'scaled pointer missed its desktop pixel')
        # The bar hides; the top edge brings it back.
        slate = bytes([0x29, 0x1c, 0x18])  # the shell's, #181c29
        bar = lambda: region(capture(window), SCREEN[0] // 2 - 100, 4, 1, 1) == slate
        wait_for(lambda: not bar(), 'the connection bar stays', timeout=5)
        xdotool('mousemove', SCREEN[0] // 2, 0)
        wait_for(bar, 'the top edge does not show the bar')
        screenshot(window, 'fullscreen-bar')
        # Full screen sends Alt+Tab to the remote desktop.
        keys(window, 'alt+Tab')
        wait_for(lambda: len(key_commands(client, 15)) == 2, 'Alt+Tab did not reach the remote desktop')
        xdotool('mousemove', 900, 600)
        keys(window, 'ctrl+alt+Pause')
        wait_for(lambda: geometry(window)[2] == 1280, 'Ctrl+Alt+Break did not restore the 1:1 window')
        width, height = geometry(window)[2:]
        golden(window, resized=True)
        assert not key_commands(client, 119), 'Ctrl+Alt+Break reached the remote desktop'
        screenshot(window, 'window-resize')
        # A window leaves Alt+Tab to the window manager.
        keys(window, 'alt+Tab')
        time.sleep(.5)
        assert len(key_commands(client, 15)) == 2, 'Alt+Tab reached the remote desktop from a window'
        keys(window, 'ctrl+alt+Pause')
        wait_for(lambda: geometry(window) == (0, 0, *SCREEN), 'Ctrl+Alt+Break did not go full screen')
        assert not any(c['op'] == 'desktop_size' for c in client.commands())
        # The bar's restore button, next to its close button at the right end.
        xdotool('mousemove', SCREEN[0] // 2, 0)
        wait_for(bar, 'the top edge does not show the bar')
        xdotool('mousemove', SCREEN[0] // 2 + 137, 12)
        xdotool('click', 1)
        wait_for(lambda: geometry(window)[2] == width, 'restore did not leave full screen')
        xdotool('windowsize', '--sync', window, 1200, 720)
        time.sleep(.6)
        assert not any(c['op'] == 'desktop_size' for c in client.commands())
        golden(window, resized=True)
        screenshot(window, 'window-scrollbars')
        click_in(window, 1200 - 16, 720 - 10)
        time.sleep(.3)
        xdotool('key', 'd')
        keys(find_window('^RMDE$'), 'Return')
        client.wait_exit()
        return dict(hello=[1280,800], restored=[width, height])
    finally:
        if client:
            client.close()
        stop_process(manager)


def check_hidpi(directory):
    """Check 4: GDK_SCALE=2. X11 windows are in device pixels."""
    env = environment(directory, GDK_SCALE='2')
    client = Client(directory, '--window', 'fixture', env=env)
    try:
        window = find_window('^fixture - RMDE$')
        client.connect().request('wait', media_frames=16)
        golden(window)
        screenshot(window, 'window-hidpi')
        size = geometry(window)[2:]
        assert size[0] == 320, f'the window should be 320 device pixels wide for 1:1: {size}'
    finally:
        client.close()
    client = Client(directory, '--window', 'resize', env=env)
    try:
        window = find_window('^resize - RMDE$')
        client.connect().request('wait', media_frames=16)
        width, height = client.hello_size()
        assert (width, height) == (960, 600), (width, height)
        assert geometry(window)[2] == 960, geometry(window)
        golden(window, resized=True)
    finally:
        client.close()
    return dict(hello=[width, height])


def disconnect(window):
    """The window menu's Disconnect, at the status line's right end, and OK."""
    width, height = geometry(window)[2:]
    click_in(window, width - 16, height - 10)
    time.sleep(.3)
    xdotool('key', 'd')
    confirm = find_window('^RMDE$')
    keys(confirm, 'Return')
    return confirm


def check_bbr(directory):
    """Check 5: after the session, a host without BBR gets the advice,
    which the user can hide for that computer for 30 days."""
    env = environment(directory)
    client = Client(directory, '--window', 'faraway', env=env)
    try:
        window = find_window('^faraway - RMDE$')
        client.connect().request('wait', media_frames=16)
        confirm = disconnect(window)
        wait_for(lambda: find_window('^RMDE$') != confirm, 'no advice after the session')
        advice = find_window('^RMDE$')
        assert subprocess.run(['xdotool', 'search', '--onlyvisible', '--name', '^faraway - RMDE$'],
                              capture_output=True).returncode != 0, 'the session window stays'
        screenshot(advice, 'bbr-advice')
        press(advice, 'alt+d')
        screenshot(advice, 'bbr-advice-hidden')
        keys(advice, 'Return')
        client.wait_exit()
    finally:
        client.close()
    hidden = json.loads((directory / 'config/rdeclient/bbr.json').read_text())['hidden']
    days = (hidden['faraway'] - time.time()) / 86400
    assert list(hidden) == ['faraway'] and 29.9 < days <= 30, hidden
    # Hidden now: the client ends right after the session window.
    client = Client(directory, '--window', 'faraway', env=env)
    try:
        window = find_window('^faraway - RMDE$')
        client.connect().request('wait', media_frames=16)
        disconnect(window)
        client.wait_exit()
    finally:
        client.close()
    return dict(days=round(days, 3))


def check_vp8(directory):
    from gui_common import vp8_toggle
    def show(dialog):
        wait_for(lambda: geometry(dialog)[3] > 400, 'no options')
        press(dialog, 'alt+e')
    return vp8_toggle(lambda: Client(directory, env=environment(directory)),
                      press, show, directory / 'config/rdeclient/connections.json')


def check_experience(directory):
    def choose_high(dialog):
        press(dialog, 'alt+o')
        wait_for(lambda: geometry(dialog)[3] > 400, 'no options')
        time.sleep(.3)
        press(dialog, 'alt+e')
        click_in(dialog, 225, 175)
        time.sleep(.25)
        for key in ('Home', 'Down', 'Down', 'Return'):
            xdotool('key', key)
        time.sleep(.3)
        screenshot(dialog, 'experience-before-address')

    return experience_profiles(lambda: Client(directory, env=environment(directory)),
                               press, choose_high, directory / 'config/rdeclient/connections.json')


def check_display(directory):
    """Select fractional DPI and a fixed resolution, then reconnect from history."""
    for first in (True, False):
        client = Client(directory, env=environment(directory))
        try:
            dialog = find_window('^RMDE Connection$')
            if first:
                press(dialog, 'alt+m', 'ctrl+a')
                xdotool('type', '--delay', 10, 'fixture')
                press(dialog, 'alt+o')
                wait_for(lambda: geometry(dialog)[3] > 400, 'Show Options did not open')
                time.sleep(.3)
                press(dialog, 'alt+d', 'alt+w')
                for row, steps in [(216, 3), (175, 2)]:
                    click_in(dialog, 220, row)
                    time.sleep(.25)
                    for key in ['Home', *(['Down'] * steps), 'Return']:
                        xdotool('key', key)
                    time.sleep(.3)
                screenshot(dialog, 'options-resolution')
            keys(dialog, 'alt+c')
            find_window('^fixture - RMDE$')
            client.connect().request('wait', media_frames=16)
            assert client.hello_size() == (1280, 720), client.hello_size()
        finally:
            client.close()
        recent = json.loads((directory / 'config/rdeclient/connections.json').read_text())['recent'][0]
        assert recent['resolution'] == '1280x720' and recent['scale'] == '150%', recent
    return dict(resolution=recent['resolution'], scale=recent['scale'])


def main():
    assert os.environ.get('DISPLAY'), 'run under xvfb-run'
    (ROOT / 'tmp').mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix='gui-ui-', dir=ROOT / 'tmp'))
    print('Evidence:', directory, flush=True)
    results = []
    passed = False
    try:
        for name, check in (('dialog', check_dialog), ('progress_error', check_progress_and_error), ('login', check_login),
                            ('install', check_install), ('files', check_file_dialog), ('glass', check_glass),
                            ('fullscreen', check_fullscreen),
                            ('hidpi', check_hidpi), ('bbr', check_bbr), ('display', check_display),
                            ('experience', check_experience), ('vp8', check_vp8)):
            results.append(dict(name=name, **check(directory)))
            print('PASS', name, flush=True)
        passed = True
    except BaseException:
        traceback.print_exc()
    (directory / 'summary.json').write_text(json.dumps(dict(passed=passed, checks=results), indent=2) + '\n')
    return 0 if passed else 1


if __name__ == '__main__':
    sys.exit(main())
