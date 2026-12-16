#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Real X11 input and clipboard checks through the desktop client."""
import shlex
import time
from pathlib import Path

from native_checks import click, clear, key, launch, selected_text, window


def pixels(canvas, rect):
    x, y, width, height = rect
    return b''.join(canvas.desktop[(py*canvas.width+x)*4:(py*canvas.width+x+width)*4]
                    for py in range(y, y+height))


def move(harness, control, win, x, y):
    old_x, old_y, _, _ = win['rect']
    control.request('pointer', x=old_x+90, y=old_y-16, button=272, pressed=True)
    control.request('pointer', x=x+90, y=y-16)
    control.request('pointer', x=x+90, y=y-16, button=272, pressed=False)
    end = time.monotonic()+5
    while True:
        current = window(harness, win['id'])
        if current and current['rect'][:2] == [x, y]:
            return current
        assert time.monotonic() < end, ('X11 move did not configure the window', current)
        time.sleep(.02)


def close(harness, win):
    if win is None or window(harness, win['id']) is None:
        return
    pid = win['pid']
    assert pid > 1 and pid != harness.status()['pid']
    harness.remote_python(
        'import signal\n'
        f'p=Path("/proc/{pid}")\n'
        'assert p.stat().st_uid==os.getuid()\n'
        f'fd=os.pidfd_open({pid})\n'
        'signal.pidfd_send_signal(fd,signal.SIGTERM)\nos.close(fd)\nprint("null")')
    end = time.monotonic()+5
    while window(harness, win['id']) is not None:
        assert time.monotonic() < end, 'X11 acceptance fixture did not close'
        time.sleep(.02)


def check_xterm(harness, viewer):
    control = viewer.control
    root = Path(__file__).resolve().parents[3]
    terminal = gtk = None
    paste_path = harness.runtime / (harness.directory.name+'-x11-paste.txt')
    try:
        terminal, first_ms = launch(harness, ['/usr/bin/xterm', '-title', 'H3 xterm clipboard',
            '-geometry', '60x8', '-xrm', 'XTerm*selectToClipboard:true',
            '-xrm', 'XTerm*internalBorder:0', '-xrm', 'XTerm*cursorBlink:false',
            '-e', '/bin/sh', '-c', "printf 'x11copy\\n'; IFS= read -r text; printf %s \"$text\" > "
            + shlex.quote(str(paste_path)) + '; exec /bin/cat'])
        assert terminal['decoration'] == 'server-side', terminal
        terminal = move(harness, control, terminal, 800, 180)
        control.request('wait', idle_ms=300)
        blank = viewer.snapshot('x11-before-copy')
        x, y, width, height = terminal['rect']
        # The first line is a single word; a double click selects that word.
        for _ in range(2):
            click(control, x+width//60, y+height//16)
        control.request('wait', idle_ms=300)
        selected = viewer.snapshot('x11-click-selection')
        assert pixels(blank, terminal['rect']) != pixels(selected, terminal['rect']), 'X11 clicks did not change pixels'
        assert control.request('clipboard_get')['text'] == 'x11copy'

        gtk, _ = launch(harness, [str(root/'server/build/gtk4-entry')])
        gx, gy, _, gh = gtk['rect']
        click(control, gx+40, gy+gh//2)
        key(control, 47, 29)
        control.request('wait', idle_ms=300)
        assert selected_text(control) == 'x11copy', 'X11 selection did not paste into Wayland'
        viewer.snapshot('x11-to-wayland')
        clear(control)
        control.request('type', text='waylandcopy')
        assert selected_text(control) == 'waylandcopy'

        click(control, x+90, y-16)
        control.request('wait', idle_ms=300)
        before_paste = viewer.snapshot('x11-before-paste')
        for pressed in (True, False):
            control.request('pointer', x=x+width//2, y=y+height//2, button=274, pressed=pressed)
        control.request('wait', idle_ms=300)
        pasted = viewer.snapshot('wayland-to-x11')
        assert pixels(before_paste, terminal['rect']) != pixels(pasted, terminal['rect']), 'Wayland paste did not paint in X11'
        # Read the terminal's actual input, without selecting its padded blank rows.
        key(control, 28)
        end = time.monotonic()+5
        while True:
            copied = harness.remote_python(f'p=Path({str(paste_path)!r}); print(json.dumps(p.read_text() if p.exists() else None))')
            if copied is not None:
                break
            assert time.monotonic() < end, 'xterm did not receive the pasted line'
            time.sleep(.02)
        assert copied == 'waylandcopy', repr(copied)
        click(control, x+90, y-16)
        control.request('wait', idle_ms=300)
        before_key = viewer.snapshot('x11-before-key')
        key(control, 45)
        control.request('wait', idle_ms=300)
        typed = viewer.snapshot('x11-typed-x')
        assert pixels(before_key, terminal['rect']) != pixels(typed, terminal['rect']), 'X11 key did not change pixels'
        harness.record('x11-xterm-input-clipboard', first_window_ms=first_ms,
                       directions=['x11copy to Wayland', 'waylandcopy to X11'])
    finally:
        close(harness, gtk)
        close(harness, terminal)
        harness.remote_python(f'Path({str(paste_path)!r}).unlink(missing_ok=True); print("null")')
        end = time.monotonic()+8
        while True:
            pids = harness.status()['app_pids']
            running = harness.remote_python(
                f'live=[]\nfor pid in {pids!r}:\n'
                ' try:\n'
                '  if Path(f"/proc/{pid}/comm").read_text().strip()=="Xwayland": live.append(pid)\n'
                ' except FileNotFoundError: pass\nprint(json.dumps(live))')
            if not running:
                break
            assert time.monotonic() < end, 'idle Xwayland did not exit'
            time.sleep(.1)


def check_swing(harness, viewer):
    root = Path(__file__).resolve().parents[3]
    win = None
    control = viewer.control
    try:
        win, _ = launch(harness, ['/usr/bin/java', '-cp', str(root/'server/build/h3-swing'), 'SwingProbe'])
        control.request('wait', idle_ms=300)
        win = window(harness, win['id'])
        before = viewer.snapshot('swing-before-click')
        x, y, width, height = win['rect']
        click(control, x+width//2, y+27)
        control.request('wait', idle_ms=300)
        clicked = viewer.snapshot('swing-clicked')
        assert pixels(before, win['rect']) != pixels(clicked, win['rect']), 'Swing click did not paint'
        click(control, x+40, y+height-26)
        control.request('wait', idle_ms=300)
        before_key = viewer.snapshot('swing-before-key')
        key(control, 45)
        control.request('wait', idle_ms=300)
        typed = viewer.snapshot('swing-typed-x')
        assert pixels(before_key, win['rect']) != pixels(typed, win['rect']), 'Swing key did not paint'
        log = harness.ssh('tail -c 65536 ' + shlex.quote(str(harness.runtime/'apps.log')))
        assert log.returncode == 0 and 'clicks=1\n' in log.stdout and 'text=x\n' in log.stdout, log.stdout
        harness.record('x11-swing-input', click='Clicks: 1', typed='x')
    finally:
        close(harness, win)


def check_kolf(harness, viewer):
    win = None
    try:
        win, _ = launch(harness, ['/usr/bin/env', 'QT_QPA_PLATFORM=xcb', '/usr/games/kolf'])
        viewer.control.request('wait', idle_ms=500)
        win = window(harness, win['id'])
        viewer.snapshot('kolf-initial')
        key(viewer.control, 49, 29)
        end = time.monotonic()+8
        while True:
            dialogs = [w for w in harness.status()['scene']['windows'] if w['pid'] == win['pid'] and w['id'] != win['id']]
            if dialogs:
                break
            assert time.monotonic() < end, 'Kolf New Game did not open'
            time.sleep(.02)
        viewer.control.request('wait', idle_ms=300)
        dialog = window(harness, dialogs[0]['id'])
        x, y, width, _ = dialog['rect']
        before = viewer.snapshot('kolf-new-game')
        count = viewer.control.request('status')['media_frames']
        click(viewer.control, x+width-150, y+53)
        viewer.control.request('wait', media_frames=count+1)
        viewer.control.request('wait', idle_ms=300)
        clicked = viewer.snapshot('kolf-new-player')
        assert pixels(before, dialog['rect']) != pixels(clicked, dialog['rect']), 'Kolf click did not paint'
        click(viewer.control, x+375, y+103)
        clear(viewer.control)
        before_key = viewer.snapshot('kolf-before-key')
        key(viewer.control, 45)
        viewer.control.request('wait', idle_ms=300)
        typed = viewer.snapshot('kolf-typed-x')
        assert pixels(before_key, dialog['rect']) != pixels(typed, dialog['rect']), 'Kolf key did not paint'
        assert selected_text(viewer.control) == 'x'
        harness.record('x11-kolf-input', click='New Player', typed='x')
    finally:
        close(harness, win)
