#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Windows client checks under Wine; no SSH account or test desktop.

The Make targets build the PE binaries, check their imports, run app/control
tests, and drive the Win32 UI on an isolated Wine virtual desktop. Prefixes
are reused; evidence is kept in tmp/ and screenshots in build/ui-windows/.
Only this run's private Wine server is stopped, never other Wine instances.
"""
import argparse
import fcntl
from functools import partial
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time
import traceback

from control_client import Control
from gui_common import (cancel_save_as, capture as window_capture, experience_profiles, find_window, login_config, region,
                        save_screenshot as window_screenshot, wait_for, xdotool)

# Wine can resize its child drawable between xwd's size query and GetImage.
# Read its visible rectangle through the fixed Xvfb root instead.
capture = partial(window_capture, screen=True)
save_screenshot = partial(window_screenshot, screen=True)

ROOT = Path(__file__).resolve().parents[3]
TARGET = ROOT / 'clients/desktop/target/x86_64-pc-windows-gnu/release'
CLIENT = ROOT / 'build/windows/rmde-client.exe'
FAKE = TARGET / 'rdcore-fake-ssh.exe'
SHOTS = ROOT / 'build/ui-windows'
SCREEN = (1920, 1200)
GOLDEN = (ROOT / 'clients/apple/Tests/RDCoreTests/Fixtures/golden.bgra').read_bytes()
GOLDEN_RGB = bytes(b for i, b in enumerate(GOLDEN) if i % 4 != 3)

# Windows 10 system DLLs used by Rust and the Win32 client. No third-party
# runtimes, nor a blanket api-ms-* exception that could hide a new dependency.
SYSTEM_DLLS = set('''
advapi32.dll api-ms-win-core-synch-l1-2-0.dll
api-ms-win-core-winrt-error-l1-1-0.dll bcrypt.dll bcryptprimitives.dll
comctl32.dll comdlg32.dll crypt32.dll dwmapi.dll gdi32.dll imm32.dll
kernel32.dll msvcrt.dll ntdll.dll ole32.dll oleaut32.dll rpcrt4.dll
secur32.dll shcore.dll shell32.dll shlwapi.dll user32.dll userenv.dll
uxtheme.dll version.dll winmm.dll ws2_32.dll
'''.split())


def check_imports(path):
    output = subprocess.run(['x86_64-w64-mingw32-objdump', '-p', str(path)],
                            check=True, capture_output=True, text=True, timeout=30).stdout
    if 'file format pei-x86-64' not in output:
        raise RuntimeError(f'{path}: not a Windows x86-64 PE executable')
    delay = re.search(r'Entry d\s+([0-9a-f]+)\s+[0-9a-f]+\s+Delay Import', output, re.IGNORECASE)
    if not delay or int(delay[1], 16):
        raise RuntimeError(f'{path}: cannot audit a missing or nonempty delay-import directory')
    imports = sorted(set(re.findall(r'DLL Name:\s*(\S+)', output, re.IGNORECASE)))
    if not imports:
        raise RuntimeError(f'{path}: no DLL imports found')
    unexpected = [name for name in imports if name.lower() not in SYSTEM_DLLS]
    if unexpected:
        raise RuntimeError(f'{path}: non-system DLL imports: {", ".join(unexpected)}')
    print(f'{path}: Windows system DLLs only: {", ".join(imports)}', flush=True)
    return imports


class Wine:
    """Exclusive persistent prefix, with no pre-existing server to kill."""

    def __init__(self, name, directory, graphical=False):
        self.prefix = ROOT / 'tmp' / name
        self.directory = directory
        self.graphical = graphical
        self.env = dict(os.environ, WINEPREFIX=str(self.prefix), WINEARCH='win64',
                        WINEDEBUG='-all', WINEDLLOVERRIDES='winemenubuilder.exe=d',
                        XDG_CONFIG_HOME=str(directory / 'xdg/config'),
                        XDG_DATA_HOME=str(directory / 'xdg/data'),
                        XDG_CACHE_HOME=str(directory / 'xdg/cache'))
        if not graphical:
            self.env.pop('DISPLAY', None)
            self.env.pop('WAYLAND_DISPLAY', None)
        self.lock = None
        self.log = None
        self.owned = False
        self.processes = []
        self.keepalive = None
        self.desktop = None

    def __enter__(self):
        self.lock = self.prefix.with_suffix('.lock').open('a')
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.prefix.mkdir(mode=0o700, exist_ok=True)
            try:
                subprocess.run(['wineserver', '-w'], env=self.env, check=True, timeout=2)
            except subprocess.TimeoutExpired:
                raise RuntimeError(f'{self.prefix}: a Wine server is already active; left untouched') from None
            self.owned = True
            self.log = (self.directory / 'wine.log').open('wb')
            if not (self.prefix / 'system.reg').exists():
                subprocess.run(['wineboot', '-i'], env=self.env, stdout=self.log,
                               stderr=self.log, check=True, timeout=120)
            # Warm the real client and transport before the unit tests' 5 s
            # deadline. Retain them so Wine and its desktop cannot go idle.
            self.keepalive = Client(self, '--headless', 'fixture')
            self.keepalive.connect(timeout=90).request('wait', media_frames=16)
            if self.graphical:
                self.desktop = find_window('^rmde-tests - Wine desktop$')
            print('Wine ready; retaining the warm client until cleanup', flush=True)
            return self
        except BaseException:
            self.__exit__(None, None, None)
            raise

    @staticmethod
    def path(path):
        return 'Z:' + str(path.resolve()).replace('/', '\\')

    def ready(self):
        if self.keepalive:
            assert not self.keepalive.exit_path.exists(), 'Wine warm client exited during the run'
            assert self.keepalive.control.request('status')['state'] == 'attached'
        if self.desktop:
            assert find_window('^rmde-tests - Wine desktop$') == self.desktop, 'Wine desktop changed between clients'

    def __exit__(self, *_):
        try:
            try:
                if self.keepalive:
                    self.keepalive.close()
            finally:
                if self.owned:
                    # The lock and idle check above mean this server belongs to us.
                    # -k also returns 1 when the last client already ended the server.
                    subprocess.run(['wineserver', '-k'], env=self.env, timeout=10)
                    subprocess.run(['wineserver', '-w'], env=self.env, check=True, timeout=20)
        finally:
            self.owned = False
            for process in self.processes:
                if process.poll() is None:
                    process.terminate()
                process.wait(timeout=10)
            if self.log:
                self.log.close()
            if self.lock:
                self.lock.close()


def unit_tests(directory, skips):
    with Wine('wine-client-tests', directory) as wine:
        env = dict(wine.env, CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER='wine')
        args = ['cargo', 'test', '--manifest-path', 'clients/desktop/Cargo.toml',
                '--release', '--target', 'x86_64-pc-windows-gnu', '-p', 'rdeclient',
                '--bin', 'rdeclient', '--test', 'control', '--', '--test-threads=1']
        for name in skips:
            args.extend(['--skip', name])
        subprocess.run(args, cwd=ROOT, env=env, check=True)
    return dict(excluded=skips)


class Client:
    """A fake-backed client on this run's Wine desktop, with isolated settings."""

    def __init__(self, wine, *args, ssh_program=FAKE, askpass=None):
        wine.ready()
        self.wine = wine
        self.path = wine.directory / f'client-{time.monotonic_ns()}.json'
        self.log = self.path.with_suffix('.log')
        self.exit_path = self.path.with_suffix('.exit')
        self.control = None
        self.ssh_log = ''
        config = wine.directory / 'appdata'
        config.mkdir(exist_ok=True)
        # Wine replaces APPDATA at startup. Set it inside Windows, and retain
        # the actual client's exit status rather than explorer's exit status.
        script = self.path.with_suffix('.cmd')
        command = [wine.path(CLIENT), '--control-file', wine.path(self.path)]
        if ssh_program is not None:
            command += ['--ssh-program', wine.path(ssh_program)]
        if not args:
            command += ['-F', wine.path(login_config(wine.directory))]
        if askpass:
            command = [wine.path(CLIENT), askpass]
        command = ' '.join(cmd_quote(arg) for arg in [*command, *args])
        script.write_text('@echo off\nsetlocal DisableDelayedExpansion\n'
                          f'set "RDECLIENT_ASKPASS={1 if askpass else 0}"\n'
                          f'set "APPDATA={wine.path(config).replace("%", "%%")}"\n'
                          f'{command} > {cmd_quote(wine.path(self.log))} 2>&1\n'
                          f'> {cmd_quote(wine.path(self.exit_path))} echo %errorlevel%\n', encoding='ascii')
        launcher = ['wine']
        if wine.graphical:
            launcher += ['explorer', '/desktop=rmde-tests,1920x1200']
        self.process = subprocess.Popen(
            [*launcher, 'cmd', '/d', '/c', wine.path(script)],
            env=wine.env, stdin=subprocess.DEVNULL, stdout=wine.log, stderr=wine.log)
        wine.processes.append(self.process)

    def connect(self, timeout=30):
        wait_for(self.path.exists, 'no control file', timeout=timeout)
        self.control = Control(json.loads(self.path.read_text()))
        return self.control

    def commands(self):
        self.ssh_log = self.control.request('status')['ssh_log']
        # The stderr reader may have only the beginning of the last line yet.
        return [json.loads(line[8:]) for line in self.ssh_log.splitlines(keepends=True)
                if line.startswith('COMMAND ') and line.endswith('\n')]

    def wait_exit(self, code=0):
        wait_for(lambda: self.exit_path.exists() and self.exit_path.read_text().endswith('\n'),
                 f'client did not exit: {self.log}')
        assert int(self.exit_path.read_text()) == code, self.log.read_text()
        wait_for(lambda: not self.path.exists(), 'control file survived exit')
        assert self.process.wait(timeout=30) == 0, self.log.read_text()
        if self is not self.wine.keepalive:
            self.wine.ready()

    def close(self):
        if self.wine.graphical and sys.exc_info()[0] is not None:
            subprocess.run(['import', '-window', 'root', str(self.path.with_suffix('.failure.png'))], timeout=20)
        self.path.with_suffix('.ssh.log').write_text(self.ssh_log)
        if self.control:
            try:
                if self.path.exists():
                    self.control.request('close', timeout=5)
            except (OSError, EOFError):
                pass
            self.control.close()
            self.wait_exit()
        # The warm client's launcher owns the desktop until Wine.__exit__.


def cmd_quote(value):
    """Quote a harness argument for its generated Windows batch file."""
    if any(c in value for c in '\r\n"'):
        raise ValueError(f'unsupported batch argument: {value!r}')
    value = re.sub(r'(\\+)$', r'\1\1', value.replace('%', '%%'))
    return f'"{value}"'


def geometry(window):
    # xdotool doubles the offset of Wine's child windows inside its desktop.
    text = subprocess.run(['xwininfo', '-id', str(window)], env=dict(os.environ, LC_ALL='C'),
                          check=True, capture_output=True, text=True, timeout=20).stdout
    labels = ('Absolute upper-left X', 'Absolute upper-left Y', 'Width', 'Height')
    return tuple(int(re.search(rf'{label}:\s*(-?\d+)', text)[1]) for label in labels)


def raise_window(window):
    desktop = find_window('^rmde-tests - Wine desktop$')
    xdotool('windowraise', desktop)
    xdotool('windowraise', window)
    xdotool('windowfocus', '--sync', desktop)


def click_in(window, x, y):
    raise_window(window)
    left, top, _, _ = geometry(window)
    # A second click at the same position has no motion event to wait for.
    xdotool('mousemove', left + x, top + y)
    xdotool('click', 1)


def shot(window, name):
    raise_window(window)
    return str(save_screenshot(window, SHOTS / f'{name}.png'))


def press(window, *names):
    # Keep X focus on the virtual desktop; Wine routes to its active HWND.
    click_in(window, geometry(window)[2] // 2, 12)
    for name in names:
        xdotool('key', '--clearmodifiers', name)
        time.sleep(.2)


def check_dialog(wine):
    """Compact view, all options tabs, Enter, and the saved recent connection."""
    client = Client(wine)
    try:
        dialog = find_window('^RMDE Connection$', timeout=30)
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', '--delay', 10, 'fixture')
        compact = geometry(dialog)[2:]
        shot(dialog, 'connection-compact')
        press(dialog, 'alt+o')
        expanded = geometry(dialog)[2:]
        assert expanded[1] > compact[1], (compact, expanded)
        # The native tabs have no GTK-style label mnemonics.
        click_in(dialog, 44, 112)
        pages = []
        for index, name in enumerate(('general', 'display', 'local-resources', 'experience', 'advanced')):
            if index:
                xdotool('key', '--clearmodifiers', 'Right')
            time.sleep(.2)
            shot(dialog, f'options-{name}')
            pages.append(hashlib.sha256(region(capture(dialog), 18, 126, 464, 260)).hexdigest())
        assert len(set(pages)) == 5, 'an options tab did not change the page'
        # Display: choose a window, then collapse and use the default button.
        click_in(dialog, 98, 112)
        press(dialog, 'alt+w', 'alt+o', 'Return')
        window = find_window('^fixture - RMDE$')
        client.connect().request('wait', media_frames=16)
        assert geometry(window)[2] < SCREEN[0], 'Window choice was ignored'
        client.control.request('close')
        client.wait_exit()
    finally:
        client.close()
    saved = json.loads((wine.directory / 'appdata/rdeclient/connections.json').read_text())['recent']
    expected = dict(computer='fixture', identity=None, port=None,
                    remote_command='~/.rmde/rmde-server serve-stdio',
                    fullscreen=False, resolution='auto', scale='auto', glass=False, vp8=True, connection_bar=True,
                    keys='fullscreen', clipboard=True)
    assert saved == [expected], saved
    client = Client(wine)
    try:
        dialog = find_window('^RMDE Connection$')
        shot(dialog, 'connection-recent')
        press(dialog, 'Return')
        find_window('^fixture - RMDE$')
        client.connect().request('wait', media_frames=16)
    finally:
        client.close()
    return dict(compact=list(compact), expanded=list(expanded), pages=pages, recent=saved)


def check_progress_and_error(wine):
    client = Client(wine)
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', 'silent')
        press(dialog, 'Return')
        progress = find_window('^RMDE$')
        shot(progress, 'progress')
        press(progress, 'Escape')
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'Escape')
        client.wait_exit()
    finally:
        client.close()
    missing = wine.directory / 'missing-ssh.exe'
    client = Client(wine, ssh_program=missing)
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', 'nohost')
        press(dialog, 'Return')
        error = find_window('^RMDE$')
        before = geometry(error)[3]
        shot(error, 'error')
        press(error, 'alt+d')
        after = geometry(error)[3]
        assert after > before + 100, 'Show Details did not open'
        shot(error, 'error-details')
        press(error, 'Return')
        press(find_window('^RMDE Connection$'), 'Escape')
        client.wait_exit()
    finally:
        client.close()
    client = Client(wine, '--window', 'nohost', ssh_program=missing)
    try:
        press(find_window('^RMDE$'), 'Return')
        client.wait_exit(1)
        assert 'cannot connect to nohost' in client.log.read_text()
        assert 'Optional features' not in client.log.read_text()
    finally:
        client.close()
    recent = json.loads((wine.directory / 'appdata/rdeclient/connections.json').read_text())['recent']
    assert [c['computer'] for c in recent] == ['fixture'], 'failed/cancelled connection was remembered'
    return dict(details_height=[before, after], cli_exit=1)


def check_login(wine):
    """Config users skip the prompt in check_dialog. A bare host needs one."""
    client = Client(wine)
    try:
        dialog = find_window('^RMDE Connection$')
        press(dialog, 'alt+m', 'ctrl+a')
        xdotool('type', '--delay', 20, 'demo.example.org:2222')
        press(dialog, 'Return')
        prompt = find_window('^RMDE$')
        shot(prompt, 'login-username')
        press(prompt, 'Escape')
        press(dialog, 'Return')
        prompt = find_window('^RMDE$')
        xdotool('type', '--delay', 20, 'alice')
        press(prompt, 'Return')
        find_window('^alice@demo[.]example[.]org - RMDE$')
        client.connect().request('wait', media_frames=16)
    finally:
        client.close()
    history = json.loads((wine.directory / 'appdata/rdeclient/connections.json').read_text())['recent']
    assert [(row['computer'], row['port']) for row in history[:2]] == [('alice@demo.example.org', 2222), ('fixture', None)]
    client = Client(wine)
    try:
        dialog = find_window('^RMDE Connection$')
        shot(dialog, 'login-address')
        press(dialog, 'Return')
        find_window('^alice@demo[.]example[.]org - RMDE$')
        client.connect().request('wait', media_frames=16)
    finally:
        client.close()
    # The saved address leads the list. The last entry is a Host alias
    # with a User directive and no history of its own.
    client = Client(wine)
    try:
        dialog = find_window('^RMDE Connection$')
        click_in(dialog, 478, 119)
        left, top, _, _ = geometry(dialog)
        # The sixth row in Wine's 96-DPI combo is home-lab.
        xdotool('mousemove', left + 250, top + 203)
        save_screenshot(dialog, SHOTS / 'login-servers.png')
        xdotool('click', 1)
        press(dialog, 'alt+c')
        find_window('^home-lab - RMDE$')
        client.connect().request('wait', media_frames=16)
    finally:
        client.close()
    client = Client(wine, askpass="alice@demo.example.org's password:")
    try:
        prompt = find_window('^RMDE$')
        xdotool('type', '--delay', 12, 'test-only')
        shot(prompt, 'login-password')
        press(prompt, 'Return')
        client.wait_exit()
        assert client.log.read_text().strip() == 'test-only'
    finally:
        client.close()
    return dict(username=True, inline_port=2222, alias='home-lab', password=True)


def check_glass(wine):
    for first in (True, False):
        client = Client(wine)
        try:
            dialog = find_window('^RMDE Connection$')
            if first:
                press(dialog, 'alt+m', 'ctrl+a')
                xdotool('type', 'alice@glass-test')
                press(dialog, 'alt+o')
                click_in(dialog, 98, 112)
                press(dialog, 'alt+w', 'alt+t')
                shot(dialog, 'options-glass')
            press(dialog, 'alt+c')
            find_window('^alice@glass-test - RMDE$')
            client.connect().request('wait', media_frames=16)
        finally:
            client.close()
    return dict(restored=True)


def check_install(wine):
    history = wine.directory / 'appdata/rdeclient/connections.json'
    before = history.read_bytes()
    for mode, key in [('install-test', 'Return'), ('occupied', 'Return'), ('newer', 'Return'),
                      ('logoff', 'Return'), ('occupied', 'alt+t'), ('inactive', 'alt+c'),
                      ('logoff', 'alt+l'), ('newer', 'alt+t'), ('install-test', 'alt+i'),
                      ('install-arm64', 'alt+i'), ('update-test', 'alt+u')]:
        client = Client(wine, '--window', mode)
        try:
            find_window('^RMDE$')
            wait_for(lambda: len(xdotool('search', '--onlyvisible', '--name', '^RMDE$').splitlines()) == 2,
                     f'no confirmation dialog for {mode}')
            prompt = find_window('^RMDE$')
            shot(prompt, 'takeover-confirm' if mode == 'occupied' else 'server-' + mode.split('-')[0])
            if mode == 'logoff':
                press(prompt, 'alt+l')
                wait_for(lambda: find_window('^RMDE$') != prompt, 'no logoff confirmation')
                prompt = find_window('^RMDE$')
                shot(prompt, 'session-logoff-confirm')
            press(prompt, key)
            if key == 'Return':
                client.wait_exit()
                assert history.read_bytes() == before
            else:
                find_window(f'^{mode} - RMDE$')
                client.connect().request('wait', media_frames=16)
        finally:
            client.close()
    client = Client(wine, '--window', 'disconnect')
    try:
        client.wait_exit()
    finally:
        client.close()
    return dict(install=True, update=True, default_cancel=True, takeover=True, disconnect=True)


def check_file_dialog(wine):
    client = Client(wine, '--window', 'file-prompt')
    try:
        return cancel_save_as(client, press, shot)
    finally:
        client.close()


def check_system_ssh(wine):
    """Wine has no Windows OpenSSH feature. Simulate its arrival after the prompt."""
    folder = wine.prefix / 'drive_c/windows/system32/OpenSSH'
    program = folder / 'ssh.exe'
    assert folder.resolve().is_relative_to(wine.prefix.resolve())
    assert not program.exists()
    for args in [('--headless', 'fixture'), ()]:
        client = Client(wine, *args, ssh_program=None)
        try:
            if not args:
                prompt = find_window('^RMDE$')
                shot(prompt, 'missing-openssh')
                press(prompt, 'Escape')
            client.wait_exit(1)
            message = client.log.read_text()
            assert 'OpenSSH Client' in message and 'Optional features' in message, message
        finally:
            client.close()

    client = Client(wine, '--window', 'fixture', ssh_program=None)
    try:
        prompt = find_window('^RMDE$')
        folder.mkdir(exist_ok=True)
        os.link(FAKE, program)
        try:
            press(prompt, 'alt+r')
            window = find_window('^fixture - RMDE$')
            client.connect().request('wait', media_frames=16)
            golden(window)
        finally:
            program.unlink()
    finally:
        client.close()
    return dict(prompt=True, headless=True, retry=True)


def golden(window, x=4, y=30):
    # The private prefix uses Wine's default 96 DPI: 4 px frame, 26 px caption.
    raise_window(window)
    wait_for(lambda: region(capture(window), x, y, 320, 200) == GOLDEN_RGB,
             'canvas differs from golden.bgra at the client origin')


def fullscreen_pixels(window):
    """A smaller desktop must fill the monitor with exact integer magnification."""
    raise_window(window)
    def matches():
        width, height, pixels = capture(window)
        if (width, height) != SCREEN:
            return False
        # The top edge can have the connection bar over it.
        for row in (8, 37, 99, 162, 199):
            for y in (row * 6, row * 6 + 5):
                for x in range(320):
                    i = (row * 320 + x) * 4
                    j = (y * width + x * 6) * 4
                    color = GOLDEN[i:i+3]
                    if pixels[j:j+3] != color or pixels[j+20:j+23] != color:
                        return False
        return True
    wait_for(matches, 'full screen did not scale 320x200 to 1920x1200')


def menu(window, item):
    # Alt and F10 belong to the remote desktop; open the native title-bar menu.
    left, top, width, _ = geometry(window)
    x, y = left + width // 2, top + 12
    # After a menu closes Wine needs a left click to activate the HWND again.
    click_in(window, width // 2, 12)
    xdotool('click', 3)
    time.sleep(.2)
    # Wine's 96-DPI menu adds About Wine after Close; click the named rows.
    row = {'fullscreen': 115, 'refresh': 132, 'disconnect': 150}[item]
    xdotool('mousemove', '--sync', x + 40, y + row)
    xdotool('click', 1)


def check_session(wine):
    client = Client(wine, '--window', 'extensions')
    try:
        window = find_window('^extensions - RMDE$')
        control = client.connect()
        control.request('wait', media_frames=16)
        wait_for(lambda: geometry(window)[2:] == (328, 234), '1:1 window has the wrong client size')
        golden(window)
        shot(window, 'window-1to1')
        click_in(window, 104, 80)
        for key in ('a', 'Return', 'Left', 'Right'):
            xdotool('key', '--clearmodifiers', key)
        expected = [(key, state) for key in (30, 28, 105, 106) for state in (1, 0)]
        received = lambda: [(c['key'], c['state']) for c in client.commands() if c['op'] == 'key']
        wait_for(lambda: received() == expected, 'scan codes did not arrive as the expected evdev keys')
        xdotool('click', 5)
        xdotool('click', 4)
        axis = lambda: [c for c in client.commands() if c.get('kind') == 'axis']
        expected_axis = [dict(op='pointer', kind='axis', x=100, y=50, dx=0, dy=dy, generation=7)
                         for dy in (120, -120)]
        wait_for(lambda: axis() == expected_axis, 'wheel sign or desktop coordinates differ')

        click_in(window, 12, 12)
        save_screenshot(find_window('^rmde-tests - Wine desktop$'), SHOTS / 'window-menu.png')
        xdotool('key', 'Escape')
        menu(window, 'refresh')
        wait_for(lambda: any(c['op'] == 'refresh' for c in client.commands()), 'Refresh sent no command')
        golden(window)
        menu(window, 'fullscreen')
        wait_for(lambda: geometry(window) == (0, 0, *SCREEN), 'Full screen did not fill the monitor')
        fullscreen_pixels(window)
        shot(window, 'fullscreen')
        xdotool('key', '--clearmodifiers', 'ctrl+alt+Pause')
        wait_for(lambda: geometry(window)[2:] == (328, 234), 'Ctrl+Alt+Break did not restore the window')

        # Resize by dragging the native border, so Wine delivers WM_SIZE.
        raise_window(window)
        x, y, width, height = geometry(window)
        xdotool('mousemove', '--sync', x + width - 2, y + height - 2)
        xdotool('mousedown', 1)
        xdotool('mousemove', '--sync', x + width + 198, y + height + 98)
        xdotool('mouseup', 1)
        wait_for(lambda: geometry(window)[2] > width + 100, 'window border did not resize')
        golden(window)
        assert not any(c['op'] == 'desktop_size' for c in client.commands())
        shot(window, 'window-resized')
        menu(window, 'disconnect')
        confirm = find_window('^RMDE$')
        shot(confirm, 'disconnect-confirm')
        press(confirm, 'Escape')
        assert control.request('status')['state'] == 'attached'
        click_in(window, geometry(window)[2] - 14, 12)
        confirm = find_window('^RMDE$')
        press(confirm, 'Escape')
        assert control.request('status')['state'] == 'attached'
        click_in(window, geometry(window)[2] - 14, 12)
        press(find_window('^RMDE$'), 'Return')
        client.wait_exit()
    finally:
        client.close()
    return dict(keys=expected, wheel=expected_axis, fullscreen=list(SCREEN))


def check_fullscreen_bar(wine):
    client = Client(wine, '--fullscreen', '--scale', '150%', 'resize')
    try:
        window = find_window('^resize - RMDE$')
        control = client.connect()
        control.request('wait', media_frames=16)
        wait_for(lambda: geometry(window) == (0, 0, *SCREEN), 'full-screen start has the wrong monitor size')
        status = control.request('status')
        assert (status['width'], status['height']) == (1280, 800)
        click_in(window, 150, 75)
        wait_for(lambda: any(c.get('kind') == 'button' and (c['x'],c['y']) == (100,50)
                             for c in client.commands()), 'scaled pointer missed its desktop pixel')
        shown = lambda: bool(subprocess.run(
            ['xdotool', 'search', '--onlyvisible', '--name', '^resize$'], capture_output=True).stdout)
        xdotool('mousemove', 500, 400)
        wait_for(lambda: not shown(), 'connection bar did not hide', timeout=5)
        xdotool('mousemove', SCREEN[0] // 2, 0)
        bar = find_window('^resize$')
        left, top, width, height = geometry(bar)
        assert (left, top, width, height) == (780, 0, 360, 24)
        save_screenshot(bar, SHOTS / 'connection-bar.png')
        # Pin survives the normal hide delay; unpin restores auto-hide.
        xdotool('mousemove', left + 15, 12)
        xdotool('click', 1)
        xdotool('mousemove', 500, 400)
        time.sleep(2)
        assert shown(), 'pinned connection bar hid'
        xdotool('mousemove', left + 15, 12)
        xdotool('click', 1)
        xdotool('mousemove', 500, 400)
        wait_for(lambda: not shown(), 'unpin did not restore auto-hide', timeout=5)
        start = len(client.commands())
        for key in ('Super_L', 'alt+Tab', 'ctrl+Escape'):
            xdotool('key', '--clearmodifiers', key)
        def hook_keys():
            events = [c for c in client.commands()[start:] if c['op'] == 'key']
            return {key: [c['state'] for c in events if c['key'] == key] for key in (125, 56, 15, 29, 1)}
        expected = {key: [1, 0] for key in (125, 56, 15, 29, 1)}
        wait_for(lambda: hook_keys() == expected, 'full-screen key combinations did not reach the host')
        xdotool('mousemove', SCREEN[0] // 2, 0)
        find_window('^resize$')
        xdotool('mousemove', left + width - 45, 12)
        xdotool('click', 1)
        wait_for(lambda: geometry(window)[2:] == (1288, 834), 'Restore should use a 1:1 client area')
        time.sleep(.5)
        assert not any(c['op'] == 'desktop_size' for c in client.commands())
        status = control.request('status')
        assert (status['width'], status['height']) == (1280, 800)
        golden(window)
        shot(window, 'bar-restored')
    finally:
        client.close()
    return dict(bar=[left, top, width, height], hook_keys=expected, restored=[1280, 800])


def check_letterbox(wine):
    """A mismatched aspect ratio only leaves margins on one axis."""
    client = Client(wine, '--fullscreen', '--resolution', '1280x720', 'resize')
    try:
        window = find_window('^resize - RMDE$')
        control = client.connect()
        control.request('wait', media_frames=16)
        wait_for(lambda: geometry(window) == (0, 0, *SCREEN), 'full-screen size')
        # A 16:9 picture on this 16:10 screen has a 60-pixel margin above it.
        click_in(window, 200, 20)
        click_in(window, 150, 135)
        def buttons():
            return [(c['x'], c['y'], c['state']) for c in client.commands()
                    if c.get('kind') == 'button']
        wait_for(lambda: len(buttons()) >= 2, 'missing desktop click')
        time.sleep(.2)
        assert buttons() == [(100, 50, 1), (100, 50, 0)], buttons()
    finally:
        client.close()
    return dict(margin=60, scale=1.5)


def check_fullscreen_dialog(wine):
    client = Client(wine, '--fullscreen', 'extensions')
    try:
        window = find_window('^extensions - RMDE$')
        control = client.connect()
        control.request('wait', media_frames=16)
        wait_for(lambda: geometry(window) == (0, 0, *SCREEN), 'full-screen start did not fill the monitor')
        fullscreen_pixels(window)
        click_in(window, 400, 300)
        # Raising the session covers an already-visible bar in Wine. Let it
        # hide, then summon it above the session before clicking its buttons.
        xdotool('mousemove', 500, 400)
        wait_for(lambda: not subprocess.run(
            ['xdotool', 'search', '--onlyvisible', '--name', '^extensions$'],
            capture_output=True).stdout, 'connection bar did not hide', timeout=5)
        xdotool('mousemove', SCREEN[0] // 2, 0)
        bar = find_window('^extensions$')
        left, top, width, height = geometry(bar)
        # Pin the bar so its disabled Restore button can be checked too.
        xdotool('mousemove', left + 15, 12)
        xdotool('click', 1)
        xdotool('mousemove', left + width - 15, 12)
        xdotool('click', 1)
        confirm = find_window('^RMDE$')
        shot(confirm, 'fullscreen-confirm')
        start = len(client.commands())
        press(confirm, 'Super_L')
        time.sleep(.5)
        assert not any(c['op'] == 'key' and c['key'] == 125 for c in client.commands()[start:]), \
            'confirmation dialog left the session keyboard hook active'
        xdotool('mousemove', left + width - 45, 12)
        xdotool('click', 1)
        time.sleep(.5)
        assert geometry(window) == (0, 0, *SCREEN), 'bar Restore acted through the confirmation dialog'
        assert control.request('status')['state'] == 'attached'
        press(confirm, 'Escape')
        click_in(window, 400, 300)
        start = len(client.commands())
        xdotool('key', '--clearmodifiers', 'Super_L')
        def windows_key():
            return [c['state'] for c in client.commands()[start:] if c['op'] == 'key' and c['key'] == 125]
        wait_for(lambda: windows_key() == [1, 0], 'keyboard hook did not resume after the dialog closed')
        xdotool('key', '--clearmodifiers', 'ctrl+alt+Pause')
        wait_for(lambda: geometry(window)[2:] == (328, 234), 'full-screen start lost the 1:1 restored size')
        golden(window)
        shot(window, 'fullscreen-start-restored')
    finally:
        client.close()
    return dict(dialog_keeps_keys=True, bar_disabled=True, restored=[320, 200])


def takeover_dialog(previous=None):
    # Wine can replace a newly mapped dialog's X window during activation.
    # Wait for the same visible ID twice before addressing it with xdotool.
    current = None
    def stable():
        nonlocal current
        found = find_window('^RMDE$')
        ready = found != previous and found == current
        current = found
        return ready
    wait_for(stable, 'The takeover dialog did not settle')
    return current


def check_takeover(wine):
    client = Client(wine, '--window', 'revoked')
    try:
        control = client.connect()
        wait_for(lambda: control.request('status')['state'] == 'closed', 'takeover did not close the session')
        find_window(r'^revoked \(disconnected\) - RMDE$')
        dialog = takeover_dialog()
        shot(dialog, 'takeover')
        time.sleep(.5)
        assert control.request('status')['reason'] == 'replaced_by_new_login'
        press(dialog, 'alt+r')
        # This fake revokes each login, so a second takeover proves a new attach.
        second = takeover_dialog(dialog)
        shot(second, 'takeover-reconnected')
        press(second, 'Return')  # Close is the safe default.
        client.wait_exit()
    finally:
        client.close()
    return dict(reconnected=True)


def check_vp8(wine):
    from gui_common import vp8_toggle
    return vp8_toggle(lambda: Client(wine), press, lambda dialog: click_in(dialog, 251, 112),
                      wine.directory / 'appdata/rdeclient/connections.json')


def check_experience(wine):
    def choose_high(dialog):
        press(dialog, 'alt+o')
        click_in(dialog, 251, 112)
        press(dialog, 'alt+s', 'Home', 'Down', 'Down')
        shot(dialog, 'experience-before-address')

    return experience_profiles(lambda: Client(wine), press, choose_high,
                               wine.directory / 'appdata/rdeclient/connections.json')


def check_display(wine):
    """The display tab saves both choices. A preset ignores the saved DPI."""
    for first in (True, False):
        client = Client(wine)
        try:
            dialog = find_window('^RMDE Connection$')
            if first:
                press(dialog, 'alt+m', 'ctrl+a')
                xdotool('type', '--delay', 10, 'fixture')
                press(dialog, 'alt+o')
                click_in(dialog, 98, 112)
                press(dialog, 'alt+w', 'alt+s', 'Home', 'Down', 'Down', 'Down')
                press(dialog, 'alt+r', 'Home', 'Down', 'Down')
                shot(dialog, 'options-resolution')
            press(dialog, 'alt+c')
            find_window('^fixture - RMDE$')
            control = client.connect()
            control.request('wait', media_frames=16)
            assert 'HELLO desktop_size 1280 720' in control.request('status')['ssh_log']
        finally:
            client.close()
        recent = json.loads((wine.directory / 'appdata/rdeclient/connections.json').read_text())['recent'][0]
        assert recent['resolution'] == '1280x720' and recent['scale'] == '150%', recent
    return dict(resolution=recent['resolution'], scale=recent['scale'])


def gui_tests(directory):
    with Wine('wine-client-gui', directory, graphical=True) as wine:
        try:
            checks = {}
            for name, check in (('connection', check_dialog), ('progress_error', check_progress_and_error),
                                ('login', check_login), ('install', check_install), ('files', check_file_dialog),
                                ('glass', check_glass),
                                ('system_ssh', check_system_ssh),
                                ('session', check_session), ('fullscreen_bar', check_fullscreen_bar),
                                ('fullscreen_dialog', check_fullscreen_dialog), ('takeover', check_takeover),
                                ('display', check_display), ('letterbox', check_letterbox),
                                ('experience', check_experience), ('vp8', check_vp8)):
                checks[name] = check(wine)
                print(f'PASS {name}', flush=True)
                (directory / 'checks.json').write_text(json.dumps(checks, indent=2) + '\n')
            return checks
        except BaseException:
            subprocess.run(['import', '-window', 'root', str(directory / 'failure.png')], timeout=20)
            raise


def terminated(*_):
    raise SystemExit('terminated')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--check-imports', type=Path, metavar='EXE')
    mode.add_argument('--unit-tests', action='store_true')
    parser.add_argument('--skip', action='append', default=[])
    args = parser.parse_args()
    if args.skip and not args.unit_tests:
        parser.error('--skip is only for --unit-tests')
    if args.check_imports:
        check_imports(args.check_imports)
        return
    (ROOT / 'tmp').mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix='wine-unit-' if args.unit_tests else 'gui-wine-', dir=ROOT / 'tmp'))
    print(f'Evidence: {directory}', flush=True)
    result = {}
    try:
        result['checks'] = unit_tests(directory, args.skip) if args.unit_tests else gui_tests(directory)
        result['ok'] = True
    except BaseException:
        result['ok'] = False
        result['error'] = traceback.format_exc()
        raise
    finally:
        (directory / 'summary.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, terminated)
    main()
