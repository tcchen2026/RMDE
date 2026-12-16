#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Test terminal byte comparison: native DRAW versus xfce4-terminal tiles."""
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shlex
import statistics
import subprocess
import time
import traceback

from PIL import Image, ImageChops

from capture import streams
from e2e_ssh import CLIENT_BINARY, HOST_BINARY, ROOT, Harness, Viewer, developer_status, write_json
from native_checks import key, launch, rectangle_hash, window


class BenchmarkHarness(Harness):
    def remote(self, action):
        # SSH children do not inherit the local runner's CPU affinity.
        return 'taskset -c 0-3 ' + super().remote(action)


def stamp():
    return dict(time=datetime.now(timezone.utc).isoformat(), load=list(os.getloadavg()),
                uptime=subprocess.check_output(['uptime'], text=True).strip(),
                cpus=sorted(os.sched_getaffinity(0)))


def image(canvas, rect):
    x, y, width, height = rect
    return Image.frombytes('RGBA', (canvas.width, canvas.height), bytes(canvas.desktop),
                           'raw', 'BGRA').convert('RGB').crop((x, y, x+width, y+height))


def changed_box(blank, expected, rect):
    box = ImageChops.difference(image(blank, rect), image(expected, rect)).getbbox()
    assert box is not None, 'calibration did not paint glyphs'
    x, y, right, bottom = box
    assert (right-x)*(bottom-y) <= 4096, ('calibration changed more than the text', box)
    return dict(x=rect[0]+x, y=rect[1]+y, width=right-x, height=bottom-y)


def media_delta(viewer, before, after):
    counts = {name: dict(frames=0, bytes=0) for name in ('scene', 'tile', 'draw')}
    names = {12: 'scene', 13: 'tile', 18: 'draw'}
    for lane, packets in streams(viewer.directory).items():
        for _, kind, seq, payload in packets:
            if kind in names and before.get(str(lane), 0) < seq <= after.get(str(lane), 0):
                count = counts[names[kind]]
                count['frames'] += 1
                count['bytes'] += 16+len(payload)
    return counts


class TerminalRun:
    def __init__(self, harness, viewer, name):
        self.h, self.viewer, self.name = harness, viewer, name
        self.c = viewer.control
        self.win = None
        self.number = 0
        self.remote_dir = str(harness.runtime / (harness.directory.name + '-' + name))

    def command(self, text):
        self.c.request('type', text=text+'\n')
        self.c.request('wait', idle_ms=250)

    def snapshot(self, label):
        self.number += 1
        name = f'{self.name}-{self.number:02d}-{label}'
        canvas = self.viewer.snapshot(name)
        meta = json.loads((self.viewer.directory/(name+'.json')).read_text())
        return canvas, meta['media_sequences']

    def blank(self):
        key(self.c, 22, 29)
        self.c.request('wait', idle_ms=100)
        self.command("printf '\\033[2J\\033[H'")

    def grid(self):
        self.command('stty size > ' + shlex.quote(self.remote_dir+'/size'))
        size = self.h.ssh('cat '+shlex.quote(self.remote_dir+'/size'))
        assert size.returncode == 0, size.stderr
        return tuple(map(int, size.stdout.split()))

    def resize(self, dx, dy):
        before = window(self.h, self.win['id'])
        x, y, width, height = before['rect']
        # GTK's resize border lies just outside its xdg-window geometry.
        x, y = x+width, y+height
        self.c.request('pointer', x=x, y=y)
        time.sleep(.1)
        self.c.request('pointer', x=x, y=y, button=272, pressed=True)
        end = time.monotonic()+5
        while not self.h.status()['input_grab']:
            assert time.monotonic() < end, 'GTK did not start a resize grab'
            time.sleep(.02)
        time.sleep(.1)
        self.c.request('pointer', x=x+dx, y=y+dy)
        end = time.monotonic()+5
        while True:
            self.win = window(self.h, self.win['id'])
            if self.win['rect'][2:] != before['rect'][2:]:
                self.c.request('pointer', x=x+dx, y=y+dy, button=272, pressed=False)
                self.c.request('wait', idle_ms=200)
                self.win = window(self.h, self.win['id'])
                return
            assert time.monotonic() < end, ('terminal did not resize', before, self.win)
            time.sleep(.02)

    def fit_grid(self):
        rows, cols = self.grid()
        if (rows, cols) != (24, 80):
            before = window(self.h, self.win['id'])['rect']
            self.resize(-80, -80)
            smaller = self.grid()
            dw = before[2]-self.win['rect'][2]
            dh = before[3]-self.win['rect'][3]
            cw, ch = dw/(cols-smaller[1]), dh/(rows-smaller[0])
            assert cw.is_integer() and ch.is_integer() and cw > 0 and ch > 0, (before, self.win, smaller)
            self.resize((80-smaller[1])*int(cw), (24-smaller[0])*int(ch))
        assert self.grid() == (24, 80), self.win

    def start(self):
        config = Path(self.remote_dir)/'xfce4/terminal/terminalrc'
        settings = ('[Configuration]\nFontName=Monospace 10\nFontUseSystem=FALSE\n'
                    'MiscCursorBlinks=FALSE\nMiscMenubarDefault=FALSE\nMiscToolbarDefault=FALSE\n'
                    'ScrollingBar=TERMINAL_SCROLLBAR_NONE\n'
                    'ColorForeground=#eeeeeeeeeeee\nColorBackground=#222222222222\n')
        code = (f'from pathlib import Path; p=Path({str(config)!r}); '
                f'p.parent.mkdir(parents=True); p.write_text({settings!r})')
        result = self.h.ssh('python3 -c '+shlex.quote(code))
        assert result.returncode == 0, result.stderr
        argv = ['builtin:terminal'] if self.name == 'native' else [
            '/usr/bin/env', 'XDG_CONFIG_HOME='+self.remote_dir,
            '/usr/bin/xfce4-terminal', '--disable-server', '--geometry=80x24',
            '--hide-menubar', '--hide-toolbar', '--title=NV terminal tiles',
            '--execute', 'bash', '--noprofile', '--norc']
        self.win, _ = launch(self.h, argv)
        self.command('unset HISTFILE; exec bash --noprofile --norc')
        self.command('PS1=; unset HISTFILE PROMPT_COMMAND')
        self.fit_grid()
        self.blank()

    def run(self):
        self.start()
        rect = self.win['rect']
        # Equal cursor positions leave only the output glyphs in the difference.
        self.command("printf '\\033[2J\\033[H\\n  \\n'")
        blank_hi, _ = self.snapshot('blank-hi')
        self.command("printf '\\033[2J\\033[H\\nhi\\n'")
        expected_hi, _ = self.snapshot('expected-hi')
        hi_box = changed_box(blank_hi, expected_hi, rect)
        hi_hash = rectangle_hash(expected_hi, hi_box)

        self.blank()
        blank_line, _ = self.snapshot('blank-line')
        prefixes = []
        for char in 'echo hi':
            self.c.request('type', text=char)
            self.c.request('wait', idle_ms=150)
            canvas, _ = self.snapshot('echo-prefix')
            prefixes.append(canvas)
        echo_box = changed_box(blank_line, prefixes[-1], rect)
        self.blank()
        _, begin = self.snapshot('echo-start')
        echoes = []
        for char, expected in zip('echo hi', prefixes):
            expected_hash = rectangle_hash(expected, echo_box)
            assert expected_hash != rectangle_hash(blank_line, echo_box)
            before = self.c.request('status')['bytes_received']
            watch = self.c.send('rect_wait', **echo_box, hash=expected_hash, timeout_ms=5000)
            self.c.request('type', text=char)
            observed = self.c.reply(watch)
            self.c.request('wait', idle_ms=150)
            after = self.c.request('status')['bytes_received']
            echoes.append(dict(key=char, bytes=after-before, observation=observed))
        echo_canvas, echo_end = self.snapshot('echo-measured')
        assert rectangle_hash(echo_canvas, hi_box) != hi_hash
        before = self.c.request('status')['bytes_received']
        watch = self.c.send('rect_wait', **hi_box, hash=hi_hash, timeout_ms=5000)
        key(self.c, 28)
        hi_observed = self.c.reply(watch)
        self.c.request('wait', idle_ms=250)
        hi_bytes = self.c.request('status')['bytes_received']-before
        self.snapshot('hi-measured')

        # At 80x24, 1000 is on row 22, with the empty prompt on row 23.
        prefix = "printf '\\033[2J\\033[H'; printf '\\n%.0s' {1..22}; "
        self.command(prefix+"printf '    \\n'")
        blank_seq, _ = self.snapshot('blank-1000')
        self.command(prefix+"printf '1000\\n'")
        expected_seq, _ = self.snapshot('expected-1000')
        seq_box = changed_box(blank_seq, expected_seq, rect)
        self.blank()
        self.c.request('type', text='seq 1 1000')
        self.c.request('wait', idle_ms=250)
        seq_canvas, seq_start = self.snapshot('seq-start')
        seq_hash = rectangle_hash(expected_seq, seq_box)
        assert rectangle_hash(seq_canvas, seq_box) != seq_hash
        before = self.c.request('status')['bytes_received']
        watch = self.c.send('rect_wait', **seq_box, hash=seq_hash, timeout_ms=10000)
        key(self.c, 28)
        seq_observed = self.c.reply(watch)
        self.c.request('wait', idle_ms=250)
        seq_bytes = self.c.request('status')['bytes_received']-before
        _, seq_end = self.snapshot('seq-measured')
        echo_media = media_delta(self.viewer, begin, echo_end)
        seq_media = media_delta(self.viewer, seq_start, seq_end)
        draws = echo_media['draw']['frames']+seq_media['draw']['frames']
        assert (draws > 0) == (self.name == 'native'), (self.name, echo_media, seq_media)
        self.h.record(self.name+'-terminal-bytes', grid=[80, 24], echoes=echoes,
                      bytes_per_echo=statistics.mean(item['bytes'] for item in echoes),
                      echo_media=echo_media,
                      echo_hi_output=dict(bytes=hi_bytes, observation=hi_observed),
                      seq_1_1000=dict(bytes=seq_bytes, observation=seq_observed,
                                      media=seq_media),
                      accounting='received RDH1 bytes including headers/control; seq starts at Enter after command echo')

    def close(self):
        if self.win is None or window(self.h, self.win['id']) is None:
            return
        key(self.c, 22, 29)
        self.c.request('type', text='exit\n')
        end = time.monotonic()+5
        while window(self.h, self.win['id']) is not None:
            assert time.monotonic() < end, 'terminal did not close after exit'
            time.sleep(.02)


def main():
    h = BenchmarkHarness()
    before, developer = stamp(), developer_status()
    print('Evidence:', h.directory, before['uptime'], flush=True)
    passed = False
    try:
        assert set(before['cpus']) <= {0, 1, 2, 3}, before
        status = h.status()
        assert not status['attached'], 'test desktop already has a viewer'
        result = h.ssh('taskset -pc '+str(status['pid']))
        assert result.returncode == 0 and result.stdout.strip().endswith(': 0-3'), result.stdout
        viewer = Viewer(h, 'native-bytes')
        c = viewer.connect()
        c.request('wait', idle_ms=500)
        viewer.lanes_ready()
        welcome = json.loads(streams(viewer.directory)[0][0][3])
        assert 'draw-v1' in welcome['extensions'], 'DRAW was not negotiated: rebuild both peers with the same strike'
        h.record('draw-negotiation', extensions=welcome['extensions'],
                 strike_sha256=hashlib.sha256((ROOT/'build/fonts/vibeoffice-mono-14.rdf').read_bytes()).hexdigest(),
                 host_sha256=hashlib.sha256(HOST_BINARY.read_bytes()).hexdigest(),
                 client_sha256=hashlib.sha256(CLIENT_BINARY.read_bytes()).hexdigest())
        for name in ('native', 'tiles'):
            terminal = TerminalRun(h, viewer, name)
            try:
                terminal.run()
            finally:
                terminal.close()
        passed = True
    except BaseException:
        traceback.print_exc()
    finally:
        try:
            h.cleanup()
            assert developer_status() == developer, 'Developer desktop changed'
            assert not h.status()['attached']
        except BaseException:
            traceback.print_exc()
            passed = False
        after = stamp()
        report = dict(passed=passed, checks=h.checks, start=before, end=after,
                      load_above_4=any(v>4 for s in (before, after) for v in s['load']))
        write_json(h.directory/'native-summary.json', report)
        print(after['uptime'], 'load_above_4:', report['load_above_4'], flush=True)
    return 0 if passed else 1


if __name__ == '__main__':
    raise SystemExit(main())
