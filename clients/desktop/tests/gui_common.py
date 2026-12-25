# SPDX-License-Identifier: Apache-2.0
"""X11 input and capture helpers shared by the GTK and Wine GUI checks."""
import ctypes
import ctypes.util
import struct
import subprocess
import time
from pathlib import Path

GOLDEN = (320, 200, (Path(__file__).resolve().parents[1] / 'core/tests/support/golden.bgra').read_bytes())


def xdotool(*args):
    return subprocess.run(['xdotool', *map(str, args)], check=True, capture_output=True, text=True, timeout=20).stdout


def find_window(name, timeout=10):
    end = time.monotonic() + timeout
    while True:
        found = subprocess.run(['xdotool', 'search', '--onlyvisible', '--name', name], capture_output=True, text=True)
        ids = found.stdout.split()
        if ids:
            return int(ids[-1])
        assert time.monotonic() < end, f'no window {name!r}'
        time.sleep(.05)


def geometry(window):
    values = dict(line.split('=') for line in xdotool('getwindowgeometry', '--shell', window).split())
    return int(values['X']), int(values['Y']), int(values['WIDTH']), int(values['HEIGHT'])


def xwd(window, screen=False):
    args = ['xwd', '-silent', '-id', str(window)]
    if screen:
        args.append('-screen')
    result = subprocess.run(args, capture_output=True, timeout=20)
    if result.returncode:
        raise RuntimeError(f'xwd {window}: {result.stderr.decode(errors="replace").strip()}')
    return result.stdout


def capture(window, *, screen=False):
    """Returns (width, height, BGRX bytes) of an X window, decoded from xwd."""
    data = xwd(window, screen)
    header = struct.unpack('>25I', data[:100])
    size, version, image_format, depth, width, height = header[:6]
    byte_order, bits, line, colors = header[7], header[11], header[12], header[19]
    # GTK creates its first window before GL picks a 32-bit visual; xwd
    # reports such depth-24 windows as 24 bits per pixel, in 4 bytes each.
    assert (version, image_format, byte_order) == (7, 2, 0) and depth in (24, 32), header
    assert bits in (24, 32) and line == width * 4, header
    start = size + colors * 12
    rows = [data[start + y * line:start + y * line + width * 4] for y in range(height)]
    return width, height, b''.join(rows)


def region(image, x, y, width, height):
    image_width, _, pixels = image
    rows = [pixels[((y + row) * image_width + x) * 4:((y + row) * image_width + x + width) * 4] for row in range(height)]
    # xwd's fourth byte is padding; the client's canvas is opaque.
    return bytes(b for i, b in enumerate(b''.join(rows)) if i % 4 != 3)


def shows_golden(image, x=0, y=0, *, resized=False):
    """Whether the fake host's picture is at (x, y). The wallpaper follows the
    desktop's size, so at another size only the first window compares."""
    width, height = (128, 96) if resized else GOLDEN[:2]
    return region(image, x, y, width, height) == region(GOLDEN, 0, 0, width, height)


def save_screenshot(window, path, *, screen=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    end = time.monotonic() + 5
    while len(set(capture(window, screen=screen)[2])) < 3:  # not drawn yet
        assert time.monotonic() < end, f'{path.name}: window stays blank'
        time.sleep(.05)
    time.sleep(.2)
    subprocess.run(['convert', 'xwd:-', str(path)], input=xwd(window, screen), check=True, timeout=20)
    return path


def close_request(window):
    """Sends WM_DELETE_WINDOW, as a window manager's close button does."""
    x11 = ctypes.CDLL(ctypes.util.find_library('X11'))
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    x11.XInternAtom.restype = ctypes.c_ulong
    x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]

    class ClientMessage(ctypes.Structure):
        _fields_ = [('type', ctypes.c_int), ('serial', ctypes.c_ulong), ('send_event', ctypes.c_int),
                    ('display', ctypes.c_void_p), ('window', ctypes.c_ulong), ('message_type', ctypes.c_ulong),
                    ('format', ctypes.c_int), ('data', ctypes.c_long * 5)]

    class Event(ctypes.Union):
        _fields_ = [('xclient', ClientMessage), ('pad', ctypes.c_long * 24)]

    x11.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.POINTER(Event)]
    # Without argtypes, ctypes passes the display pointer as a 32-bit int.
    x11.XFlush.argtypes = x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    display = x11.XOpenDisplay(None)
    assert display
    event = Event()
    event.xclient.type = 33  # ClientMessage
    event.xclient.window = window
    event.xclient.message_type = x11.XInternAtom(display, b'WM_PROTOCOLS', 0)
    event.xclient.format = 32
    event.xclient.data[0] = x11.XInternAtom(display, b'WM_DELETE_WINDOW', 0)
    x11.XSendEvent(display, window, 0, 0, ctypes.byref(event))
    x11.XFlush(display)
    x11.XCloseDisplay(display)


def keys(window, *names):
    xdotool('windowfocus', '--sync', window)
    for name in names:
        xdotool('key', '--clearmodifiers', name)


def cancel_save_as(client, press, screenshot):
    """The fake peer requests a download immediately after WELCOME."""
    picker = find_window('^Save from file-prompt')
    screenshot(picker, 'files-save-as')
    press(picker, 'Escape')
    client.connect().request('wait', media_frames=16)
    done = lambda: [c for c in client.commands() if c['op'] == 'file_done']
    wait_for(done, 'cancelling Save As did not close the file request')
    assert done() == [dict(op='file_done', generation=7, id=1)]
    return dict(cancelled=True)


def vp8_toggle(start, press, show_experience, history):
    """Disable VP8 and verify that a fresh process makes the same HELLO."""
    import json
    for first in (True, False):
        client = start()
        try:
            dialog = find_window('^RMDE Connection$')
            if first:
                press(dialog, 'alt+m', 'ctrl+a')
                xdotool('type', '--delay', 10, 'alice@vp8-off-test')
                press(dialog, 'alt+o')
                show_experience(dialog)
                press(dialog, 'alt+v')
            press(dialog, 'alt+c')
            find_window('^alice@vp8-off-test - RMDE$')
            client.connect().request('wait', media_frames=16)
            assert json.loads(history.read_text())['recent'][0]['vp8'] is False
        finally:
            client.close()
    return dict(disabled=True, restored=True)


def experience_profiles(start, press, choose_high, history):
    """The fake peer checks the actual HELLO profile, SSH port and default command."""
    import json
    for address, expected in [('alice@profile-test:2222', 'high'),
                              ('bob@profile-test', 'medium'),
                              ('bob@profile-test:2222', 'high')]:
        client = start()
        try:
            dialog = find_window('^RMDE Connection$')
            press(dialog, 'alt+m', 'ctrl+a', 'BackSpace')
            if address.startswith('alice@'):
                before = history.read_bytes() if history.exists() else None
                choose_high(dialog)
                press(dialog, 'alt+o', 'alt+m')
                xdotool('type', '--delay', 12, 'cancelled-host')
                press(dialog, 'alt+c')
                press(find_window('^RMDE$'), 'Escape')
                assert (history.read_bytes() if history.exists() else None) == before
                press(dialog, 'alt+m', 'ctrl+a')
            xdotool('type', '--delay', 12, address)
            press(dialog, 'alt+c')
            find_window('^' + address.split(':')[0] + ' - RMDE$')
            client.connect().request('wait', media_frames=16)
            settings = json.loads(history.read_text())
            saved = settings['recent'][0]
            assert saved['computer'] == address.split(':')[0]
            assert saved['port'] == (2222 if ':' in address else None)
            server = 'profile-test:' + str(saved['port'] or 22)
            assert settings['profiles'].get(server, 'medium') == expected, settings
            assert 'profile' not in saved and all('@' not in k for k in settings['profiles'])
            assert saved['remote_command'] == '~/.rmde/rmde-server serve-stdio'
        finally:
            client.close()
    return dict(before_address=True, cancelled=True, separate_ports=True, shared_users=True)


def login_config(directory):
    """Avoid the real user's SSH configuration in login window tests."""
    config = directory / 'ssh-config'
    config.write_text('Host fixture silent nohost\n  User tester\n'
                      'Host work-vps home-lab\n  User alice\n'
                      'Host *.invalid\n  User test\n')
    config.chmod(0o600)
    return config


def wait_for(condition, message, timeout=10):
    end = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < end, message
        time.sleep(.05)
