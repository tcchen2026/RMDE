#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""GTK window checks, run under xvfb-run (see `make gui-test`):

1. 1:1 window against the fake transport: the canvas equals golden.bgra.
2. Against bear: xdotool clicks and types into the window; control
   snapshots show the change and equal the replay of the received stream.
3. Askpass: host-key Connect prints yes, Cancel exits 1; a password prints.
4. Takeover: the dialog offers Reconnect and Close; Reconnect attaches again.
   Then closing the window asks first and leaves the desktop running.
   Checked with a fake that revokes once, then against bear.
5. resize-v1: HELLO carries the window's size, a burst of resizes gives one
   request after the debounce, and --fit sends none (fake). Against bear, a
   maximized terminal follows the window, and a new attach resizes again.
Also clipboard sync between two windows, wheel-v1 and ime-v1, against fakes.

Screenshots go to build/ui/. Kills only processes it starts.
"""
import json
import os
import shlex
import subprocess
import sys
import time
import traceback

from control_client import Control
from gui_common import (capture, close_request, find_window, geometry, keys, region,
                        save_screenshot, wait_for, xdotool)
from e2e_ssh import ROOT, Harness, Terminal, Viewer, CLIENT_BINARY, CLIENT_PROFILE, developer_status, persistence, stop_process, window_bytes, write_json
from reference.client import RemoteClient

TARGET = ROOT / 'clients/desktop/target/release'
CLIENT = CLIENT_BINARY
FAKE = TARGET / 'rdcore-fake-ssh'
GOLDEN = (ROOT / 'clients/apple/Tests/RDCoreTests/Fixtures/golden.bgra').read_bytes()
GOLDEN_RGB = bytes(b for i, b in enumerate(GOLDEN) if i % 4 != 3)  # xwd has no alpha
SHOTS = ROOT / 'build/ui'
HOST_KEY_PROMPT = ("The authenticity of host 'example.org (192.0.2.7)' can't be established.\n"
                   'ED25519 key fingerprint is SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU.\n'
                   'This key is not known by any other names.\n'
                   'Are you sure you want to continue connecting (yes/no/[fingerprint])? ')


def screenshot(window, name):
    return save_screenshot(window, SHOTS / f'{name}.png')


class Gui:
    """A windowed rdeclient with a control channel, by default on the fake transport."""

    def __init__(self, directory, destination, *options, ssh_program=FAKE):
        self.control = None
        self.control_path = directory / f'{destination}-{time.monotonic_ns()}.json'
        self.log = self.control_path.with_suffix('.log').open('wb')
        mode = [] if '--fullscreen' in options else ['--window']
        self.process = subprocess.Popen([str(CLIENT), *mode, *options, '--control-file', str(self.control_path),
                                         '--ssh-program', str(ssh_program), destination],
                                        stdout=self.log, stderr=self.log)
        wait_for(self.control_path.exists, 'no control file')
        self.control = Control(json.loads(self.control_path.read_text()))
        self.window = find_window(f'^{destination} - RMDE$')

    def golden(self):
        wait_for(lambda: region(capture(self.window), 0, 0, 320, 200) == GOLDEN_RGB,
                 'canvas differs from golden.bgra')

    def commands(self):
        log = self.control.request('status')['ssh_log']
        return [json.loads(line[8:]) for line in log.splitlines() if line.startswith('COMMAND ')]

    def close(self):
        if self.control:
            self.control.close()
        stop_process(self.process)
        self.log.close()


def check_window_pixels(directory):
    """Check 1: the fake transport's golden stream, shown at 1:1."""
    gui = Gui(directory, 'fixture')
    try:
        gui.golden()
        size = capture(gui.window)[:2]
        shot = screenshot(gui.window, 'window-fixture')
        xdotool('windowsize', '--sync', gui.window, 240, 180)
        time.sleep(.5)
        screenshot(gui.window, 'window-scrollbars')
        gui.control.request('close')
        assert gui.process.wait(timeout=5) == 0
    finally:
        gui.close()
    # Fit scales the desktop to the window instead of scrolling.
    gui = Gui(directory, 'fixture', '--fit')
    try:
        gui.control.request('wait', media_frames=16)
        xdotool('windowsize', '--sync', gui.window, 640, 425)
        time.sleep(.5)
        screenshot(gui.window, 'window-fit')
        gui.process.terminate()
        assert gui.process.wait(timeout=5) == 0
        assert not gui.control_path.exists()
    finally:
        gui.close()
    return dict(window_size=list(size), screenshot=str(shot))


def check_wheel(directory):
    """wheel-v1, which this fake accepts: a notch is 120 at the pointer. The
    fake also checks HELLO, including keymap-v1 with Xvfb's us layout."""
    gui = Gui(directory, 'extensions')
    try:
        gui.control.request('wait', media_frames=16)
        click(gui.window, 100, 50)
        xdotool('click', 5)
        xdotool('click', 4)
        axis = [{'op': 'pointer', 'kind': 'axis', 'x': 100, 'y': 50, 'dx': 0, 'dy': dy, 'generation': 7}
                for dy in (120, -120)]
        wait_for(lambda: [c for c in gui.commands() if c.get('kind') == 'axis'] == axis, 'no wheel-v1 axis')
        return dict(axis=[c['dy'] for c in axis])
    finally:
        gui.close()


def check_resize_fake(directory):
    """resize-v1 against a fake host that answers desktop_size with DESKTOP."""
    gui = Gui(directory, 'resize')
    try:
        gui.control.request('wait', media_frames=16)
        status = gui.control.request('status')
        hello = [line for line in status['ssh_log'].splitlines() if line.startswith('HELLO desktop_size')]
        # 80% of the 1920x1200 screen, less the status line.
        assert geometry(gui.window)[2:] == (1536, 960), geometry(gui.window)
        assert hello == [f"HELLO desktop_size {status['width']} {status['height']}"], hello
        assert status['width'] == 1536 and 900 < status['height'] < 960, status
        for width, height in ((1000, 700), (1010, 710), (1021, 721)):
            xdotool('windowsize', '--sync', gui.window, width, height)
            time.sleep(.1)
        time.sleep(1)
        requests = [c for c in gui.commands() if c['op'] == 'desktop_size']
        assert len(requests) == 1 and requests[0]['width'] == 1020 and requests[0]['height'] % 2 == 0, requests
        snapshot = gui.control.request('snapshot')
        assert (snapshot['width'], snapshot['height']) == (requests[0]['width'], requests[0]['height'])
        gui.golden()
        screenshot(gui.window, 'window-resized')
    finally:
        gui.close()
    gui = Gui(directory, 'resize', '--fit')
    try:
        gui.control.request('wait', media_frames=16)
        xdotool('windowsize', '--sync', gui.window, 800, 600)
        time.sleep(1)
        assert not [c for c in gui.commands() if c['op'] == 'desktop_size'], '--fit resized the desktop'
    finally:
        gui.close()
    return dict(hello=hello[0], request=requests[0])


def check_ime(directory):
    """ime-v1 against a fake host that focuses a text field on F1, a
    password on F2 and nothing on F3. GTK's simple input method stands in
    for a real one: it commits each printable key, and leaves the rest."""
    gui = Gui(directory, 'ime')
    try:
        gui.control.request('wait', media_frames=16)
        seen = 0

        def typed(*names):
            nonlocal seen
            keys(gui.window, *names)
            time.sleep(.3)
            commands = gui.commands()
            new, seen = commands[seen:], len(commands)
            return [c.get('key', c.get('text')) for c in new
                    if c['op'] == 'text' or c['op'] == 'key' and c['state'] == 1]

        def field(expected):
            wait_for(lambda: gui.control.request('status')['field'] == expected, f'no field {expected}')

        assert typed('a') == [30]
        assert typed('F1') == [59]
        field({'rect': [245, 126, 2, 16], 'purpose': 'text'})
        composed = typed('b', 'Return', 'ctrl+a', 'alt+x')
        assert composed == ['b', 28, 29, 30, 56, 45], composed
        gui.control.request('text', text='中文')
        assert typed() == ['中文']
        assert typed('F2') == [60]
        field({'rect': [245, 126, 2, 16], 'purpose': 'password'})
        assert typed('c') == [46]
        assert typed('F3') == [61]
        field(None)
        assert typed('d') == [32]
        return dict(composed=composed)
    finally:
        gui.close()


def check_takeover_and_close(directory):
    """Check 4 without bear: the fake revokes the first attachment only."""
    wrapper = directory / 'revoke-once'
    spawns = directory / 'revoke-once.spawns'
    wrapper.write_text('#!/usr/bin/python3\nimport os, sys\n'
                       f'spawns = {str(spawns)!r}\n'
                       'again = os.path.exists(spawns)\n'
                       'open(spawns, "a").write("spawn\\n")\n'
                       'args = ["fixture" if again and a == "revoked" else a for a in sys.argv[1:]]\n'
                       f'os.execv({str(FAKE)!r}, [{str(FAKE)!r}, *args])\n')
    wrapper.chmod(0o700)
    count = lambda: len(spawns.read_text().splitlines())
    gui = Gui(directory, 'revoked', ssh_program=wrapper)
    try:
        dialog = find_window('^RMDE$')
        while not any(e.get('state') == 'closed' for e in gui.control.events):
            gui.control.receive(5)
        closed = next(e for e in gui.control.events if e.get('state') == 'closed')
        assert closed['reason'] == 'replaced_by_new_login', closed
        screenshot(dialog, 'takeover')
        time.sleep(2)
        assert count() == 1, 'reconnected without the user'
        keys(dialog, 'alt+r')
        wait_for(lambda: gui.control.request('status')['state'] == 'attached', 'Reconnect did not attach')
        assert count() == 2
        gui.control.request('wait', media_frames=16)
        gui.golden()
        close_request(gui.window)
        keys(find_window('^RMDE$'), 'Escape')
        time.sleep(.5)
        assert gui.process.poll() is None and gui.control.request('status')['state'] == 'attached'
        close_request(gui.window)
        keys(find_window('^RMDE$'), 'Return')
        assert gui.process.wait(timeout=10) == 0
        assert not gui.control_path.exists(), 'control file survived exit'
        return dict(spawns=count())
    finally:
        gui.close()


def check_clipboard(directory):
    """One remote copy updates X. Only a paste on the second sends text."""
    first = Gui(directory, 'clipboard-source')
    second = None
    try:
        first.control.request('wait', media_frames=16)
        second = Gui(directory, 'clipboard-target')
        second.control.request('wait', media_frames=16)
        xdotool('windowfocus', '--sync', first.window)
        # The fake copies on F1. The second viewer does not have focus.
        keys(first.window, 'F1')
        offers = lambda: [c for c in second.commands() if c['op'] == 'clipboard_offer' and c['available']]
        wait_for(offers, 'no offer after remote copy')
        xdotool('windowfocus', '--sync', second.window)
        time.sleep(.25)
        for gui in (first, second):
            assert not any(c['op'] in ('clipboard_set', 'clipboard_get', 'clipboard_paste') for c in gui.commands())
        assert all('text' not in c for c in offers())
        # A duplicate request for the same clipboard version cannot read it twice.
        keys(second.window, 'F2')
        replies = lambda: [c for c in second.commands() if c['op'] == 'clipboard_paste']
        wait_for(replies, 'paste did not request local text')
        keys(second.window, 'F2')
        time.sleep(.2)
        assert replies() == [dict(op='clipboard_paste', generation=7, version=offers()[-1]['version'], text='hello')]
        return dict(pushed='hello')
    finally:
        first.close()
        if second:
            second.close()


def askpass(prompt, *actions):
    environment = dict(os.environ, RDECLIENT_ASKPASS='1')
    process = subprocess.Popen([str(CLIENT), prompt], env=environment, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True)
    try:
        window = find_window('^RMDE$')
        for action in actions:
            action(window)
        out, err = process.communicate(timeout=10)
        return process.returncode, out, err
    finally:
        stop_process(process)


def check_askpass():
    """Check 3: both askpass dialogs."""
    code, out, _ = askpass(HOST_KEY_PROMPT, lambda w: screenshot(w, 'askpass-host-key'),
                           lambda w: keys(w, 'alt+n'))
    assert (code, out) == (0, 'yes\n'), (code, out)
    code, out, _ = askpass(HOST_KEY_PROMPT, lambda w: keys(w, 'Escape'))
    assert (code, out) == (1, ''), (code, out)
    code, out, _ = askpass(HOST_KEY_PROMPT, lambda w: keys(w, 'Return'))
    assert (code, out) == (1, ''), 'Enter must not trust a host key'

    def type_password(window):
        xdotool('windowfocus', '--sync', window)
        xdotool('type', '--delay', 20, 's3cret pass')
        time.sleep(.3)
        screenshot(window, 'askpass-password')
        xdotool('key', 'Return')
    code, out, _ = askpass("bear@localhost's password: ", type_password)
    assert (code, out) == (0, 's3cret pass\n'), (code, out)
    code, out, _ = askpass('Enter passphrase for key: ', lambda w: keys(w, 'Escape'))
    assert (code, out) == (1, ''), (code, out)
    return dict(host_key='Connect printed yes; Cancel and Enter exit 1', password='printed')


def click(window, x, y):
    left, top, _, _ = geometry(window)
    xdotool('mousemove', '--sync', left + x, top + y)
    xdotool('click', 1)


def choose_desktop(key):
    find_window('^RMDE$')
    wait_for(lambda: len(xdotool('search', '--onlyvisible', '--name', '^RMDE$').splitlines()) == 2,
             'no existing desktop prompt')
    keys(find_window('^RMDE$'), key)


def check_bear(harness, results):
    """Checks 2 and 4 against the selected test desktop."""
    preflight = harness.status(missing=True)
    assert preflight is None or not preflight['attached'], 'test desktop already has a viewer; refusing takeover'
    harness.prepare_gtk()
    viewer = Viewer(harness, 'gui', mode='--window')
    control = viewer.connect()
    choose_desktop('alt+c')
    control.request('wait', media_frames=1)
    control.request('wait', idle_ms=2000)
    viewer.snapshot('attached')
    baseline = harness.status()
    assert baseline['attached'] and baseline['app_pids']
    window = find_window(f'^{harness.destination} - RMDE$')
    xdotool('windowfocus', '--sync', window)  # earlier checks moved the X focus
    metrics = json.loads(harness.ssh(shlex.join(['cat', str(harness.runtime / 'gtk-metrics.json')])).stdout)
    rect = next(w for w in baseline['scene']['windows'] if w['title'] == 'Session properties')['rect']
    x, y = rect[:2]
    ex, ey, _ew, eh = metrics['entry']
    # The canvas starts at the window's origin and is not scrolled.
    click(window, x + 100, y + 12)
    click(window, x + ex + 10, y + ey + eh // 2)
    xdotool('key', 'ctrl+a', 'BackSpace')
    control.request('wait', idle_ms=2000)
    before = viewer.snapshot('before-x')
    count = control.request('status')['media_frames']
    xdotool('type', 'x')
    control.request('wait', media_frames=count + 1)
    control.request('wait', idle_ms=2000)
    typed = viewer.snapshot('typed-x')
    assert window_bytes(before, rect) != window_bytes(typed, rect), 'typing did not change the window'
    # The window's tiles show the same pixels as the core's canvas. The
    # taskbar's clock may tick between the two, so each try snapshots anew.
    def shown():
        canvas = viewer.snapshot('shown')
        pixels = bytes(b for i, b in enumerate(canvas.desktop) if i % 4 != 3)  # BGRA to xwd's BGR
        return region(capture(window), 0, 0, canvas.width, canvas.height) == pixels
    wait_for(shown, 'the window differs from the canvas', timeout=30)
    screenshot(window, 'window')
    xdotool('key', 'ctrl+a', 'ctrl+c')
    control.request('wait', idle_ms=1000)
    copied = control.request('clipboard_get')['text']
    assert copied == 'x', f'typing x in the window produced {copied!r}'
    count = control.request('status')['media_frames']
    xdotool('key', 'Right', 'BackSpace')
    control.request('wait', media_frames=count + 1)
    control.request('wait', idle_ms=2000)
    restored = viewer.snapshot('backspace')
    assert window_bytes(restored, rect) == window_bytes(before, rect), 'BackSpace did not restore the window'
    results.append(dict(name='gui_input', copied_text=copied))
    print('PASS gui_input', flush=True)

    spawns = viewer.spawns()
    reference = RemoteClient.process(harness.argv(harness.remote('serve-stdio')))
    harness.reference = reference
    welcome = reference.hello(max_bps=10000000, credit_bytes=65536, timeout=10, profile=CLIENT_PROFILE, takeover=True)
    assert welcome['profile'] == CLIENT_PROFILE
    end = time.monotonic() + 5
    while not any(event.get('state') == 'closed' for event in control.events):
        reference.pump(.01)
        control.receive(max(.01, end - time.monotonic()))
        assert time.monotonic() < end, 'no takeover state event'
    closed = next(event for event in control.events if event.get('state') == 'closed')
    assert closed['reason'] == 'replaced_by_new_login', closed
    dialog = find_window('^RMDE$')
    end = time.monotonic() + 3
    while time.monotonic() < end:
        reference.pump(.02)
    assert viewer.spawns() == spawns, 'reconnected without the user'
    screenshot(dialog, 'takeover')
    control.events.clear()
    keys(dialog, 'alt+r')
    wait_for(lambda: find_window('^RMDE$') != dialog, 'no takeover confirmation on reconnect')
    prompt = find_window('^RMDE$')
    screenshot(prompt, 'takeover-confirm-reconnect')
    assert harness.status()['generation'] == welcome['generation']
    keys(prompt, 'alt+t')
    end = time.monotonic() + 15
    while not reference.closed:
        reference.pump(.02)
        assert time.monotonic() < end, 'Reconnect did not take over again'
    while control.request('status')['state'] != 'attached':
        assert time.monotonic() < end, 'Reconnect did not attach'
        time.sleep(.05)
    control.request('wait', idle_ms=2000)
    viewer.lanes_ready()
    viewer.snapshot('reconnected')
    again = harness.status()
    assert again['attached'] and again['generation'] > welcome['generation'], again
    assert len(viewer.spawns()) == len(spawns) + 3
    assert persistence(again) == persistence(baseline)
    results.append(dict(name='gui_takeover', generation=again['generation']))
    print('PASS gui_takeover', flush=True)

    close_request(window)
    dialog = find_window('^RMDE$')
    screenshot(dialog, 'close')
    keys(dialog, 'Escape')
    time.sleep(.5)
    assert viewer.process.poll() is None and control.request('status')['state'] == 'attached'
    close_request(window)
    keys(find_window('^RMDE$'), 'Return')
    assert viewer.process.wait(timeout=10) == 0
    assert not viewer.control_path.exists(), 'control file survived exit'
    end = time.monotonic() + 5
    while (final := harness.status())['attached']:
        assert time.monotonic() < end, 'closing the window did not detach'
        time.sleep(.05)
    assert persistence(final) == persistence(baseline)
    results.append(dict(name='gui_close', **persistence(final)))
    print('PASS gui_close', flush=True)


def check_bear_resize(harness, results):
    """resize-v1 against bear: the window's size, then a resize, then a new
    attach of another size; a maximized terminal follows each time."""
    assert not harness.status()['attached'], 'test desktop already has a viewer; refusing takeover'
    terminal = Terminal(harness)
    viewers = []
    try:
        viewers.append(Viewer(harness, 'resize-first', mode='--window'))
        control = viewers[0].connect()
        choose_desktop('alt+c')
        control.request('wait', media_frames=1)
        window = find_window(f'^{harness.destination} - RMDE$')
        status = control.request('status')
        first = (status['width'], status['height'])
        assert first[0] == 1536 and 900 < first[1] < 960, first
        terminal.follow(*first)
        control.request('wait', idle_ms=1000)
        viewers[0].snapshot('attached')
        xdotool('windowsize', '--sync', window, 1200, 800)
        end = time.monotonic() + 10
        while (status := control.request('status'))['width'] != 1200:
            assert time.monotonic() < end, 'the desktop did not follow the window'
            time.sleep(.05)
        resized = (status['width'], status['height'])
        assert abs(resized[1] - (800 - (960 - first[1]))) <= 1, resized
        terminal.follow(*resized)
        control.request('wait', idle_ms=1000)
        viewers[0].snapshot('resized')
        # A new window, at 80% of the screen again, takes over and resizes.
        viewers.append(Viewer(harness, 'resize-second', mode='--window'))
        second = viewers[1].connect()
        choose_desktop('alt+t')
        second.request('wait', media_frames=1)
        status = second.request('status')
        assert (status['width'], status['height']) == first, status
        terminal.follow(*first)
        second.request('wait', idle_ms=1000)
        viewers[1].snapshot('second')
        results.append(dict(name='gui_resize', attached=list(first), resized=list(resized)))
        print('PASS gui_resize', flush=True)
    finally:
        terminal.close()
        for viewer in viewers:
            viewer.close()


def main():
    assert os.environ.get('DISPLAY'), 'run under xvfb-run'
    harness = Harness()
    print('Evidence:', harness.directory, flush=True)
    # The windows keep their recent list away from the user's.
    os.environ['XDG_CONFIG_HOME'] = str(harness.directory / 'config')
    # The ime check needs a known input method: GTK's own.
    os.environ['GTK_IM_MODULE'] = 'gtk-im-context-simple'
    before = developer_status()
    results = []
    passed = False
    try:
        results.append(dict(name='gui_pixels', **check_window_pixels(harness.directory)))
        print('PASS gui_pixels', flush=True)
        results.append(dict(name='askpass', **check_askpass()))
        print('PASS askpass', flush=True)
        results.append(dict(name='takeover_fake', **check_takeover_and_close(harness.directory)))
        print('PASS takeover_fake', flush=True)
        results.append(dict(name='clipboard', **check_clipboard(harness.directory)))
        print('PASS clipboard', flush=True)
        results.append(dict(name='wheel', **check_wheel(harness.directory)))
        print('PASS wheel', flush=True)
        results.append(dict(name='resize_fake', **check_resize_fake(harness.directory)))
        print('PASS resize_fake', flush=True)
        results.append(dict(name='ime', **check_ime(harness.directory)))
        print('PASS ime', flush=True)
        check_bear(harness, results)
        check_bear_resize(harness, results)
        passed = True
    except BaseException:
        traceback.print_exc()
    finally:
        try:
            harness.cleanup()
            after = developer_status()
            assert (before['pid'], before['session_id']) == (after['pid'], after['session_id']), 'Developer desktop changed'
        except BaseException:
            traceback.print_exc()
            passed = False
        write_json(harness.directory / 'summary.json', dict(passed=passed, checks=results,
                   screenshots=sorted(str(p) for p in SHOTS.glob('*.png'))))
    return 0 if passed else 1


if __name__ == '__main__':
    sys.exit(main())
