#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Native app and input-method acceptance through the real client."""
import json
from pathlib import Path
import shlex
import time


def key(control, code, modifier=None):
    if modifier is not None:
        control.request('key', key=modifier, pressed=True)
    for pressed in (True, False):
        control.request('key', key=code, pressed=pressed)
    if modifier is not None:
        control.request('key', key=modifier, pressed=False)


def click(control, x, y):
    for pressed in (True, False):
        control.request('pointer', x=x, y=y, button=272, pressed=pressed)


def clear(control):
    key(control, 30, 29)
    key(control, 14)
    control.request('wait', idle_ms=200)


def selected_text(control):
    key(control, 30, 29)
    key(control, 46, 29)
    control.request('wait', idle_ms=200)
    result = control.request('clipboard_get')['text']
    key(control, 106)
    return result


def window(harness, ident):
    return next((w for w in harness.status()['scene']['windows'] if w['id'] == ident), None)


def launch(harness, argv):
    before = {w['id'] for w in harness.status()['scene']['windows']}
    start = time.monotonic()
    result = harness.ssh(harness.remote('launch') + ' ' + shlex.join(argv))
    assert result.returncode == 0, result.stderr
    end = start + 10
    while True:
        # The host's frame comes with the window; it isn't the app's.
        fresh = [w for w in harness.status()['scene']['windows']
                 if w['id'] not in before and w['app_id'] != 'shell:frame']
        if fresh:
            assert len(fresh) == 1, fresh
            return fresh[0], (time.monotonic()-start)*1000
        assert time.monotonic() < end, f'no window for {argv}'
        time.sleep(.02)


def environment(harness, pid):
    names = ('GTK_IM_MODULE', 'QT_IM_MODULE', 'QT_IM_MODULES', 'QT_QPA_PLATFORM',
             'GDK_BACKEND', 'XMODIFIERS', 'GTK_THEME', 'DISPLAY', 'XDG_SESSION_TYPE')
    code = (f"from pathlib import Path; import json; "
            f"env=dict(v.split('=',1) for v in Path('/proc/{pid}/environ').read_text().split('\\0') if '=' in v); "
            f"print(json.dumps({{k:env.get(k) for k in {names!r}}}))")
    result = harness.ssh('python3 -c ' + shlex.quote(code))
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def focus(control, win, offset):
    x, y, _, _ = win['rect']
    click(control, x+offset[0], y+offset[1])
    end = time.monotonic()+5
    while True:
        field = control.request('status')['field']
        if field is not None:
            fx, fy, _, _ = field['rect']
            if x <= fx < x+win['rect'][2] and y <= fy < y+win['rect'][3]:
                return field
        assert time.monotonic() < end, ('no focused input field', win, field)
        time.sleep(.02)


def separate(harness, control, note, gtk):
    """Keep both input fields exposed so clicks test real focus changes."""
    status = control.request('status')
    nx, ny, nw, nh = note['rect']
    gx, gy, gw, gh = gtk['rect']
    corners = [(x, y) for x in (0, status['width']-nw)
               for y in (0, status['height']-nh)]
    target = next(((x, y) for x, y in corners if x >= 0 and y >= 0 and
                   (x+nw <= gx or gx+gw <= x or y+nh <= gy or gy+gh <= y)), None)
    assert target is not None, ('no space for both test windows', status, note, gtk)
    x, y = target
    control.request('pointer', x=nx+100, y=ny+12, button=272, pressed=True)
    control.request('pointer', x=x+100, y=y+12)
    control.request('pointer', x=x+100, y=y+12, button=272, pressed=False)
    end = time.monotonic()+5
    while True:
        current = window(harness, note['id'])
        if current['rect'][:2] == [x, y]:
            return current
        assert time.monotonic() < end, ('notepad did not move', current)
        time.sleep(.02)


def rectangle_hash(canvas, rectangle):
    x, y, width, height = (rectangle[k] for k in ('x', 'y', 'width', 'height'))
    value = 0xcbf29ce484222325
    for py in range(y, y+height):
        for px in range(x, x+width):
            at = (py*canvas.width+px)*4
            for channel in (2, 1, 0):
                value = ((value ^ canvas.desktop[at+channel])*0x100000001b3) & 0xffffffffffffffff
    return f'{value:016x}'


def changed_rectangle(before, after, bounds):
    left, top, width, height = bounds
    changed = []
    for y in range(max(0, top), min(before.height, top+height)):
        for x in range(max(0, left), min(before.width, left+width)):
            at = (y*before.width+x)*4
            if before.desktop[at:at+3] != after.desktop[at:at+3]:
                changed.append((x, y))
    assert changed, 'CJK paste did not paint glyphs'
    x, y = min(p[0] for p in changed), min(p[1] for p in changed)
    box = dict(x=x, y=y, width=max(p[0] for p in changed)-x+1,
               height=max(p[1] for p in changed)-y+1)
    assert box['width']*box['height'] <= 4096, box
    return box


def ime_text(harness, viewer, win, offset, name):
    """Calibrate by clipboard paste; match the same glyphs after IME commit."""
    control = viewer.control
    focus(control, win, offset)
    clear(control)
    field = focus(control, win, offset)
    _, y, _, height = field['rect']
    wx, wy, width, wh = win['rect']
    blank_canvas = viewer.snapshot(name+'-blank')
    control.request('clipboard_set', text='中文')
    key(control, 47, 29)
    assert selected_text(control) == '中文'
    control.request('wait', idle_ms=200)
    paste_canvas = viewer.snapshot(name+'-paste')
    # GTK may report the whole tall entry as its cursor rectangle; measure
    # the actual glyph change instead of assuming text sits at its top.
    top, bottom = max(wy, y-2), min(wy+wh, y+height+2)
    box = changed_rectangle(blank_canvas, paste_canvas, (wx, top, width, bottom-top))
    blank = rectangle_hash(blank_canvas, box)
    expected = rectangle_hash(paste_canvas, box)
    assert expected != blank, 'CJK paste did not paint glyphs'
    clear(control)
    control.request('rect_wait', **box, hash=blank, timeout_ms=5000)
    watch = control.send('rect_wait', **box, hash=expected, timeout_ms=5000)
    control.request('text', text='中文')
    observed = control.reply(watch)
    assert selected_text(control) == '中文'
    viewer.snapshot(name+'-ime')
    harness.record(name, text='中文', rectangle=box, observation=observed)


# In Notepad's text, below the title and the tools.
TEXT = (40, 100)


def check_input(harness, viewer):
    """GTK 4 and notepad commits, plus clipboard transfers in both directions."""
    control = viewer.control
    root = Path(__file__).resolve().parents[3]
    gtk = note = None
    document = str(harness.runtime / (harness.directory.name + '-notepad.txt'))
    try:
        gtk, first_ms = launch(harness, [str(root/'server/build/gtk4-entry')])
        ime_text(harness, viewer, gtk, (20, 60), 'ime-gtk4')
        result = harness.ssh(shlex.join(['tail', '-c', '65536', str(harness.runtime / 'apps.log')]))
        assert result.returncode == 0 and 'GTK4_ENTRY 中文\n' in result.stdout, result.stderr
        clear(control)
        control.request('type', text='gtk4 keys')
        assert selected_text(control) == 'gtk4 keys'
        harness.record('gtk4-plain-keys', first_window_ms=first_ms,
                       environment=environment(harness, gtk['pid']))

        note, _ = launch(harness, ['builtin:notepad', document])
        note = separate(harness, control, note, gtk)
        ime_text(harness, viewer, note, TEXT, 'ime-notepad')
        clear(control)
        control.request('type', text='native to gtk')
        assert selected_text(control) == 'native to gtk'
        focus(control, gtk, (20, 60))
        clear(control)
        key(control, 47, 29)
        assert selected_text(control) == 'native to gtk'
        clear(control)
        control.request('type', text='gtk to native')
        assert selected_text(control) == 'gtk to native'
        focus(control, note, TEXT)
        clear(control)
        key(control, 47, 29)
        assert selected_text(control) == 'gtk to native'
        key(control, 31, 29)
        end = time.monotonic()+5
        while True:
            result = harness.ssh('cat ' + shlex.quote(document))
            if result.returncode == 0 and result.stdout == 'gtk to native':
                break
            assert time.monotonic() < end, ('notepad did not save pasted text', result.stdout)
            time.sleep(.05)
        harness.record('native-gtk-focus-clipboard', saved_text=result.stdout,
                       directions=['native to gtk', 'gtk to native'])
    finally:
        if note is not None and (current := window(harness, note['id'])):
            focus(control, current, TEXT)
            key(control, 31, 29)
            control.request('wait', idle_ms=200)
            x, y, width, _ = current['rect']
            click(control, x+width-20, y+12)
        if gtk is not None:
            # Only the newly launched fixture's PID, never the host or an old app.
            pid = gtk['pid']
            assert pid != harness.status()['pid'] and pid > 1
            result = harness.ssh('kill -TERM ' + str(pid))
            assert result.returncode == 0, result.stderr
        end = time.monotonic()+5
        owned = {w['id'] for w in (gtk, note) if w is not None}
        while owned & {w['id'] for w in harness.status()['scene']['windows']}:
            assert time.monotonic() < end, 'native acceptance left a window behind'
            time.sleep(.02)


def check_toolkits(harness, viewer):
    """Exercise the installed GTK 3, Qt 5 and Qt 6 Wayland stacks."""
    root = Path(__file__).resolve().parents[3]
    control = viewer.control
    for name, binary in [('gtk3', 'gtk-client'), ('qt5', 'qt5-entry'), ('qt6', 'qt6-entry')]:
        win = None
        try:
            win, first_ms = launch(harness, [str(root/'server/build'/binary)])
            env = environment(harness, win['pid'])
            assert env['GTK_IM_MODULE'] is None, env
            assert env['QT_IM_MODULE'] == 'compose', env
            assert env['QT_IM_MODULES'] == 'wayland;compose', env
            assert env['QT_QPA_PLATFORM'] == env['XDG_SESSION_TYPE'] == 'wayland', env
            assert env['GDK_BACKEND'] == ('wayland,x11' if env['DISPLAY'] else 'wayland'), env
            assert env['GTK_THEME'] == 'RMDE', env
            key(control, 30, 29)
            control.request('type', text=name+' keys')
            assert selected_text(control) == name+' keys'
            viewer.snapshot(name+'-plain-keys')
            if name == 'gtk3':
                assert first_ms < 1000, ('GTK 3 first window exceeds 1 s', first_ms)
            harness.record(name+'-plain-keys', environment=env, first_window_ms=first_ms,
                           timing='SSH launch request to first host status containing the window')
        finally:
            if win is not None and window(harness, win['id']) is not None:
                assert win['pid'] != harness.status()['pid'] and win['pid'] > 1
                result = harness.ssh('kill -TERM ' + str(win['pid']))
                assert result.returncode == 0, result.stderr
                end = time.monotonic()+5
                while window(harness, win['id']) is not None:
                    assert time.monotonic() < end, f'{name} fixture did not close'
                    time.sleep(.02)
