#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Captures the codec lab's corpus: real apps in a private Xvfb, with the
fonts, theme and settings the host gives its apps, driven by xdotool.

Each scenario is a list of settled RGB565 frames of one 1920x1080 window,
saved as tmp/codec-lab/corpus/<name>.npz with a label per frame. A settled
frame is the screen once it stops changing, so animations a real session
would also send are not in the corpus.

    server/tools/codec_lab/capture.py [--aa] [scenario ...]

Starts and kills only its own processes; its HOME, D-Bus and X display
are private.
"""
import argparse
import html
import json
import os
import shutil
import struct
import subprocess
import sys
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[3]
LAB = ROOT / 'tmp/codec-lab'
W, H = 1920, 1080
PHOTOS = ['/usr/share/gimp/3.0/help/sv/images/tutorials/tone-mapping/apple-orchard-truck-tone-mapped-with-Exposur.jpg',
          '/usr/share/gimp/3.0/help/sv/images/tutorials/tone-mapping/tree-exposed-for-sky-ground-is-dark.jpg',
          '/usr/share/backgrounds/xfce/xfce-blue.jpg']


def rgb565(bgrx):
    """Nearest RGB565 level per channel, as the host's capture rounds."""
    b, g, r = (bgrx[..., i].astype(np.uint32) for i in range(3))
    return ((((r * 31 + 127) // 255) << 11) | (((g * 63 + 127) // 255) << 5) | ((b * 31 + 127) // 255)).astype(np.uint16)


class Screen:
    def __init__(self, run, antialias):
        self.run, self.procs, self.frames, self.labels = run, [], [], []
        home = Path(os.environ['HOME'])
        for version in ('gtk-3.0', 'gtk-4.0'):
            (home / '.config' / version).mkdir(parents=True, exist_ok=True)
        aa = int(antialias)
        for version in ('gtk-3.0', 'gtk-4.0'):
            (home / '.config' / version / 'settings.ini').write_text(
                '[Settings]\ngtk-cursor-blink=false\ngtk-enable-animations=false\n'
                f'gtk-theme-name=RMDE\ngtk-xft-antialias={aa}\ngtk-xft-hinting=1\ngtk-xft-hintstyle=hintfull\n'
                'gtk-xft-rgba=none\ngtk-font-name=VibeOffice Mono 10\n')
        # As server/rdehost/src/fonts.rs writes it.
        (run / 'fonts.conf').write_text(
            '<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd"><fontconfig>\n'
            '<include>/etc/fonts/fonts.conf</include>\n'
            f'<dir>{ROOT}/build/fonts</dir><cachedir>{home}/.cache/fontconfig</cachedir>\n'
            '<alias binding="strong"><family>monospace</family><prefer><family>VibeOffice Mono</family></prefer></alias>\n'
            '<alias><family>sans-serif</family><default><family>VibeOffice Mono</family></default></alias>\n'
            '<alias><family>serif</family><default><family>VibeOffice Mono</family></default></alias>\n'
            f'<match target="font"><edit name="antialias" mode="assign"><bool>{"true" if antialias else "false"}</bool></edit>'
            '<edit name="hinting" mode="assign"><bool>true</bool></edit>'
            '<edit name="hintstyle" mode="assign"><const>hintfull</const></edit>'
            '<edit name="rgba" mode="assign"><const>none</const></edit></match>\n</fontconfig>\n')
        read, write = os.pipe()
        self.xvfb = subprocess.Popen(['Xvfb', '-displayfd', str(write), '-screen', '0', f'{W}x{H}x24', '-nolisten', 'tcp', '-noreset'],
                                     pass_fds=[write], stderr=(run / 'Xvfb.log').open('wb'))
        os.close(write)
        # The server writes the number and the newline separately; the pipe stays open.
        number = b''
        while not number.endswith(b'\n'):
            number += os.read(read, 16)
        display = ':' + number.decode().strip()
        self.env = {
            'DISPLAY': display, 'HOME': str(home), 'XDG_RUNTIME_DIR': os.environ['XDG_RUNTIME_DIR'],
            'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_CACHE_HOME': str(home / '.cache'),
            'XDG_DATA_DIRS': f'{ROOT}/server/theme/share:/usr/local/share:/usr/share',
            'PATH': '/usr/local/bin:/usr/bin:/bin', 'LANG': 'C.UTF-8', 'SHELL': '/bin/bash', 'TERM': 'xterm-256color',
            'GTK_THEME': 'RMDE', 'GTK_OVERLAY_SCROLLING': '0', 'GDK_BACKEND': 'x11', 'GSK_RENDERER': 'cairo',
            'QT_QPA_PLATFORM': 'xcb', 'QT_QUICK_BACKEND': 'software', 'FONTCONFIG_FILE': str(run / 'fonts.conf'),
            'DBUS_SESSION_BUS_ADDRESS': os.environ['DBUS_SESSION_BUS_ADDRESS'], 'NO_AT_BRIDGE': '1',
            'PS1': r'\u@host:\w\$ ', 'MOZ_ENABLE_WAYLAND': '0',
        }
        for attempt in range(50):
            if subprocess.run(['xsetroot', '-solid', '#1e3a5c'], env=self.env, capture_output=True).returncode == 0:
                break
            time.sleep(0.1)
        else:
            raise SystemExit(f'no X server on {display}: {(run / "Xvfb.log").read_text()}')
        # Without a settings daemon, GTK on X11 takes its font options from here.
        subprocess.run(['xrdb', '-nocpp', '-merge'], env=self.env, check=True, text=True,
                       input=f'Xft.antialias: {aa}\nXft.rgba: none\nXft.lcdfilter: lcdnone\nXft.hinting: 1\n'
                             'Xft.hintstyle: hintfull\nXft.dpi: 96\n')
        # A window manager, so that windows take focus and fill the screen.
        self.start('xfwm4', '--compositor=off')
        time.sleep(1.5)

    def x(self, *argv, check=True):
        return subprocess.run(argv, env=self.env, check=check, capture_output=True, text=True).stdout

    def start(self, *argv, cwd=None):
        log = (self.run / f'{Path(argv[0]).name}.log').open('ab')
        self.procs.append(subprocess.Popen(argv, env=self.env, cwd=cwd, stdout=log, stderr=log, start_new_session=True))

    def window(self, name, timeout=60):
        """Waits for the largest window of class `name`, and maximizes it."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            ids = self.x('xdotool', 'search', '--onlyvisible', '--class', name, check=False).split()
            sizes = []
            for wid in ids:
                geometry = self.x('xdotool', 'getwindowgeometry', '--shell', wid, check=False)
                fields = dict(line.split('=') for line in geometry.split())
                sizes.append((int(fields.get('WIDTH', 0)) * int(fields.get('HEIGHT', 0)), wid))
            if sizes and max(sizes)[0] > 10000:
                wid = max(sizes)[1]
                # xfwm4's default key maximizes the active window.
                self.x('xdotool', 'windowactivate', '--sync', wid, 'key', 'alt+F10', 'mousemove', str(W // 2), str(H // 2))
                time.sleep(1.0)
                return wid
            time.sleep(0.25)
        raise SystemExit(f'no window of class {name!r}')

    def grab(self):
        data = subprocess.run(['xwd', '-root', '-silent'], env=self.env, check=True, capture_output=True).stdout
        head = struct.unpack('>25I', data[:100])
        bpp, line = head[11] // 8, head[12]
        # Blue, green, red, least significant first, in three or four bytes (xwd
        # packs three when windows have their own visuals). The pixels are the
        # file's tail, after the header and the colour map.
        assert (head[4], head[5], head[7]) == (W, H, 0) and bpp in (3, 4) and line >= W * bpp, head
        pixels = np.frombuffer(data, np.uint8, H * line, len(data) - H * line).reshape(H, line)[:, :W * bpp]
        return rgb565(pixels.reshape(H, W, bpp))

    def settle(self, quiet=0.12, timeout=2.5):
        """The screen once two grabs `quiet` apart agree."""
        deadline = time.monotonic() + timeout
        last = self.grab()
        while True:
            time.sleep(quiet)
            now = self.grab()
            if np.array_equal(now, last) or time.monotonic() > deadline:
                return now
            last = now

    def shot(self, label, settle=True):
        self.frames.append(self.settle() if settle else self.grab())
        self.labels.append(label)

    def key(self, *keys, label=None, wait=0.0):
        self.x('xdotool', 'key', '--delay', '30', *keys)
        time.sleep(wait)
        self.shot(label or keys[-1])

    def type(self, text, label='type', each=True):
        if each:
            for c in text:
                self.x('xdotool', 'type', '--delay', '0', c)
                self.shot(label)
        else:
            self.x('xdotool', 'type', '--delay', '8', text)
            self.shot(label)

    def wheel(self, notches, label, down=True):
        for _ in range(notches):
            self.x('xdotool', 'click', '5' if down else '4')
            self.shot(label)

    def save(self, name):
        out = LAB / 'corpus'
        out.mkdir(parents=True, exist_ok=True)
        frames = np.stack(self.frames)
        # Keep the window: the box of pixels that ever differ from the bare root.
        used = (frames != frames[0, -1, -1]).any(axis=0)
        rows, cols = np.flatnonzero(used.any(axis=1)), np.flatnonzero(used.any(axis=0))
        frames = frames[:, rows[0]:rows[-1] + 1, cols[0]:cols[-1] + 1]
        np.savez_compressed(out / f'{name}.npz', frames=frames, labels=json.dumps(self.labels))
        print(f'{name}: {len(self.frames)} frames, {frames.shape[2]}x{frames.shape[1]}', flush=True)

    def close(self):
        for p in self.procs + [self.xvfb]:
            try:
                os.killpg(p.pid, 15) if p is not self.xvfb else p.terminate()
            except ProcessLookupError:
                pass
        for p in self.procs + [self.xvfb]:
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()


def terminal(s):
    """A shell session: typing, command output, line scrolls, a pager, a full-screen editor."""
    s.start('xfce4-terminal', '--disable-server', '--title', 'labterm', cwd=ROOT)
    s.window('xfce4-terminal')
    s.shot('open')
    s.type('ls -l server/rdehost/src')
    s.key('Return', label='output')
    s.type('git log --oneline | head -50')
    s.key('Return', label='output')
    for _ in range(12):
        s.key('Return', label='scroll1')
    s.type('less server/rdehost/src/daemon.rs', each=False)
    s.key('Return', label='altscreen')
    for _ in range(15):
        s.key('j', label='scroll1')
    for _ in range(6):
        s.key('space', label='page')
    for _ in range(3):
        s.key('b', label='pageback')
    s.key('q', label='altexit')
    s.type('nano README.md', each=False)
    s.key('Return', label='altscreen')
    s.type('typing into nano', label='type')
    for _ in range(4):
        s.key('ctrl+v', label='page')
    s.key('ctrl+x', label='prompt')
    s.key('n', label='altexit')
    s.type('clear', each=False)
    s.key('Return', label='clear')
    s.type('seq 1 300', each=False)
    s.key('Return', label='flood')
    s.type('cat docs/NATIVE.md', each=False)
    s.key('Return', label='flood')


def flood(s):
    """Output faster than the screen: unsettled frames every 100 ms."""
    s.start('xfce4-terminal', '--disable-server', '--title', 'labterm', cwd=ROOT)
    s.window('xfce4-terminal')
    s.shot('open')
    s.x('xdotool', 'type', '--delay', '5', 'while sleep 0.02; do head -c 4000 /dev/urandom | base64; done\n')
    for _ in range(30):
        time.sleep(0.1)
        s.shot('storm', settle=False)
    s.key('ctrl+c', label='calm')


def editor(s):
    """Kate with two source files: typing, wheel and page scrolls, tab switches."""
    # Copies: the scenario types into one of them, and Kate keeps a swap file beside it.
    sources = [shutil.copy(ROOT / path, s.run) for path in ('server/rdehost/src/delivery.rs', 'server/rdapps/src/files.rs')]
    s.start('kate', '-n', '-b', *sources)
    s.window('kate', timeout=90)
    time.sleep(3)
    s.shot('open')
    s.wheel(12, 'wheel')
    s.x('xdotool', 'mousemove', '900', '500', 'click', '1')
    s.shot('click')
    s.key('End', label='caret')
    s.key('Return', label='newline')
    s.type('let total = bytes.len() + 16; // typed in the lab')
    for _ in range(6):
        s.key('Next', label='page')
    for _ in range(8):
        s.key('Down', label='caret')
    for _ in range(3):
        s.key('alt+Left', label='tab', wait=0.3)
        s.key('alt+Right', label='tab', wait=0.3)
    s.key('ctrl+z', label='undo')


def pages(run):
    """A long document and an app-like page, from this repository's own text."""
    site = run / 'site'
    site.mkdir(exist_ok=True)
    for i, photo in enumerate(PHOTOS):
        shutil.copy(photo, site / f'photo{i}.jpg')
    paragraphs = (ROOT / 'server/docs/HOST.md').read_text().split('\n\n')
    body = ''.join(f'<h2>{html.escape(p[3:])}</h2>' if p.startswith('## ') else
                   f'<pre>{html.escape(p)}</pre>' if p.startswith(('```', '|', '    ')) else
                   f'<p>{html.escape(p)}</p>' for p in paragraphs)
    (site / 'doc.html').write_text(
        '<!doctype html><meta charset="utf-8"><title>labdoc</title><style>body{max-width:60em;margin:2em auto;'
        'font:16px/1.5 sans-serif;color:#222;background:#fff}pre{background:#f4f4f4;padding:8px;font:13px monospace}'
        'h2{color:#1e3a5c;border-bottom:1px solid #ccc}img{width:100%}</style>'
        f'<h1>Host design</h1><img src="photo0.jpg">{body}')
    rows = ''.join(f'<tr><td>job-{i:03}</td><td>{"running" if i % 3 else "done"}</td><td>{i * 37 % 100}%</td>'
                   f'<td>worker-{i % 7}</td><td>2026-11-{1 + i % 28:02} 0{i % 10}:1{i % 6}</td></tr>' for i in range(60))
    cards = ''.join(f'<div class="card"><b>{t}</b><span>{v}</span></div>' for t, v in
                    [('Builds', '1,284'), ('Failures', '17'), ('Queue', '42'), ('Uptime', '99.93%')])
    (site / 'app.html').write_text(
        '<!doctype html><meta charset="utf-8"><title>labapp</title><style>body{margin:0;font:14px sans-serif;background:#eef1f5}'
        'header{background:linear-gradient(90deg,#1e3a5c,#3a7bd5);color:#fff;padding:16px 24px;font-size:20px}'
        '.cards{display:flex;gap:16px;padding:16px 24px}.card{background:#fff;border:1px solid #d5dbe3;border-radius:6px;'
        'padding:16px;flex:1;display:flex;flex-direction:column}.card span{font-size:28px;color:#1e3a5c}'
        'main{display:flex;gap:16px;padding:0 24px}table{border-collapse:collapse;background:#fff;flex:2}'
        'td,th{border-bottom:1px solid #e3e7ee;padding:6px 12px;text-align:left}tr:nth-child(even){background:#f7f9fc}'
        'aside{flex:1}aside img{width:100%;border-radius:6px}.bar{height:24px;background:linear-gradient(90deg,#e33,#fc3,#3c6,#39f)}'
        '</style><header>Build dashboard</header>'
        f'<div class="cards">{cards}</div><main><table><tr><th>Job</th><th>State</th><th>Progress</th><th>Worker</th>'
        f'<th>Started</th></tr>{rows}</table><aside><img src="photo1.jpg"><p>Nightly capacity</p><div class="bar"></div>'
        '<img src="photo2.jpg"></aside></main>')
    return site


def firefox(s, *urls):
    profile = s.run / 'firefox'
    profile.mkdir(exist_ok=True)
    (profile / 'user.js').write_text(''.join(f'user_pref("{k}", {v});\n' for k, v in {
        'browser.shell.checkDefaultBrowser': 'false', 'browser.aboutwelcome.enabled': 'false',
        'browser.startup.homepage_override.mstone': '"ignore"', 'datareporting.policy.dataSubmissionEnabled': 'false',
        'datareporting.policy.dataSubmissionPolicyBypassNotification': 'true', 'browser.tabs.warnOnClose': 'false',
        'toolkit.telemetry.reportingpolicy.firstRun': 'false', 'app.update.enabled': 'false',
        'browser.startup.page': '0', 'general.smoothScroll': 'false', 'gfx.webrender.software': 'true',
        'browser.newtabpage.enabled': 'false', 'trailhead.firstrun.didSeeAboutWelcome': 'true',
        'browser.sessionstore.resume_from_crash': 'false', 'network.captive-portal-service.enabled': 'false',
        'app.normandy.enabled': 'false', 'extensions.update.enabled': 'false',
        'sidebar.revamp': 'false', 'browser.translations.automaticallyPopup': 'false',
    }.items()))
    s.start('firefox', '--no-remote', '--profile', str(profile), '--width', str(W), '--height', str(H), *urls)
    s.window('firefox', timeout=120)
    time.sleep(4)


def browser(s):
    """Firefox: a long document and an app page, wheel and page scrolls, tab switches."""
    site = pages(s.run)
    firefox(s, f'file://{site}/doc.html', f'file://{site}/app.html')
    s.key('alt+1', label='open', wait=0.5)
    s.wheel(15, 'wheel')
    for _ in range(5):
        s.key('space', label='page')
    s.wheel(6, 'wheelback', down=False)
    for _ in range(3):
        s.key('alt+2', label='tab', wait=0.5)
        s.key('alt+1', label='tab', wait=0.5)
    s.key('alt+2', label='tab', wait=0.5)
    s.wheel(8, 'wheel')
    s.key('ctrl+f', label='findbar')
    s.type('worker-3')
    s.key('Escape', label='findbar')


def photo(s):
    """Photographs filling the window, then scrolled."""
    site = pages(s.run)
    firefox(s, f'file://{site}/photo0.jpg', f'file://{site}/photo1.jpg', f'file://{site}/photo2.jpg')
    for tab in '123':
        s.key(f'alt+{tab}', label='photo', wait=0.8)
    s.key('alt+1', label='photo', wait=0.8)
    s.x('xdotool', 'click', '1')
    s.shot('zoom')
    s.wheel(6, 'photowheel')


def files(s):
    """Thunar: folder lists, scrolling, going into a folder and back."""
    s.start('thunar', '/usr/share/icons/Adwaita/symbolic')
    s.window('thunar')
    s.shot('open')
    s.x('xdotool', 'mousemove', '1100', '500')
    for name in ('actions', 'apps'):
        s.x('xdotool', 'type', '--delay', '20', name)
        time.sleep(0.5)
        s.key('Return', label='folder', wait=0.5)
        s.wheel(6, 'wheel')
        s.key('alt+Up', label='back', wait=0.5)
    for x in range(700, 1300, 150):
        s.x('xdotool', 'mousemove', str(x), '300')
        s.shot('hover')


SCENARIOS = {f.__name__: f for f in (terminal, flood, editor, browser, photo, files)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--aa', action='store_true', help='text antialiasing on, as the high profile')
    parser.add_argument('scenarios', nargs='*', default=list(SCENARIOS))
    args = parser.parse_args()
    if not os.environ.get('CODEC_LAB_INNER'):
        # The bus and everything it starts get a private home and runtime.
        home = LAB / 'run/home'
        shutil.rmtree(LAB / 'run', ignore_errors=True)
        for d in (home / '.config', home / '.cache', LAB / 'run/runtime'):
            d.mkdir(parents=True)
        (LAB / 'run/runtime').chmod(0o700)
        env = {'CODEC_LAB_INNER': '1', 'HOME': str(home), 'XDG_RUNTIME_DIR': str(LAB / 'run/runtime'),
               'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_CACHE_HOME': str(home / '.cache'),
               'PATH': os.environ['PATH'], 'LANG': 'C.UTF-8'}
        os.execvpe('dbus-run-session', ['dbus-run-session', '--', sys.executable, *sys.argv], env)
    for name in args.scenarios:
        run = LAB / 'run' / (name + ('-aa' if args.aa else ''))
        run.mkdir()
        screen = Screen(run, args.aa)
        try:
            SCENARIOS[name](screen)
            screen.save(name + ('-aa' if args.aa else ''))
        finally:
            screen.close()


if __name__ == '__main__':
    main()
