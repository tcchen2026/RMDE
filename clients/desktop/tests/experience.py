#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Programmer baseline through netsim on the selected test account."""
import argparse
import base64
from collections import deque
import hashlib
import io
import json
import math
import os
from pathlib import Path
import shlex
import signal
import statistics
import struct
import subprocess
import tempfile
import threading
import time
import traceback

from PIL import Image, ImageChops

from e2e_ssh import Harness, Viewer, ROOT, HOST_BINARY, CLIENT_BINARY, CLIENT_PROFILE, write_json
from experience_fixture import usage
from netsim import PROFILES, SessionProxy
from capture import streams, VP8_DATA, VP8_END
from reference.codec import Codec

FIXTURE = Path(__file__).with_name('experience_fixture.py').resolve()
TITLES = {'A': 'R4 A', 'B': 'R4 B', 'notes': 'Notes - Text editor',
          'properties': 'Session properties', 'storm': 'Storm'}


class MeasurementFailure(Exception):
    def __init__(self, details, phase='workload'):
        self.details = details
        self.phase = phase
        super().__init__(details.get('error', str(details)) if isinstance(details, dict) else str(details))


def require_measurement(condition, details, phase='workload'):
    if not condition:
        raise MeasurementFailure(details, phase)


def failed(result):
    if isinstance(result, dict):
        return bool(result.get('error')) or any(failed(value) for value in result.values())
    return isinstance(result, list) and any(failed(value) for value in result)


def summary(samples, field):
    values = sorted(s[field] for s in samples if s.get(field) is not None)
    return dict(median=statistics.median(values), p95=values[math.ceil(.95 * len(values)) - 1],
                maximum=max(values)) if values else None


def glyph_boxes(blank, typed):
    diff = ImageChops.difference(blank.convert('RGB'), typed.convert('RGB'))
    bounds = diff.getbbox()
    require_measurement(bounds, 'typing did not change pixels', 'calibration')
    left, top, right, bottom = bounds
    advance = (right-left)/20
    require_measurement(advance >= 4, dict(error='glyphs too narrow', bounds=bounds), 'calibration')
    # Antialiased monospace glyphs can touch; their middles exclude neighbours.
    boxes = [(round(left+(i+.25)*advance), top,
              round(left+(i+.75)*advance), bottom) for i in range(20)]
    require_measurement(all(diff.crop(box).getbbox() for box in boxes), 'missing glyph in calibration', 'calibration')
    return boxes


def rgb_hash(pixels):
    value = 0xcbf29ce484222325
    for byte in pixels:
        value = ((value ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return f'{value:016x}'


def packed_cells(body, encoding, y, width, height):
    """How many cells of these rows a WINDOW_TILE shows. Those at the edges can be smaller."""
    columns, rows = (width+63) // 64, (height+31) // 32
    if encoding == 8:
        return body[1] + 1
    if encoding == 9:
        return 0  # the viewer keeps them for later
    if encoding == 10:
        return len(Codec().slots(body, y//32 * columns, (y//32 + rows) * columns))
    return columns * rows


def delivered_area(directory, begin, end, rect):
    """v1 has no frame IDs; count delivered pixels as full-window equivalents."""
    targets = set()
    area = tiles = wire_bytes = video_frames = 0
    captured = streams(directory)
    for _, kind, sequence, payload in captured.get(0, []):
        if kind == 12 and (end is None or sequence <= end.get('0', 0)):
            count = struct.unpack_from('!I', payload, 4)[0]
            for index in range(count):
                ident, epoch, x, y, width, height, flags = struct.unpack_from('!IIiiHHB', payload, 8+index*21)
                if [x, y, width, height] == rect:
                    targets.add((ident, epoch))
    for lane, packets in captured.items():
        for _, kind, sequence, payload in packets:
            if sequence <= begin.get(str(lane), 0) or (end is not None and sequence > end.get(str(lane), 0)):
                continue
            if kind in (VP8_DATA, VP8_END) and struct.unpack_from('!II', payload) in targets:
                wire_bytes += 16 + len(payload)
                if kind == VP8_DATA:
                    total, offset = struct.unpack_from('!II', payload, 28)
                    if offset + len(payload) - 36 == total:
                        width, height = struct.unpack_from('!HH', payload, 20)
                        area += width * height
                        video_frames += 1
            if kind == 13 and struct.unpack_from('!II', payload) in targets:
                y, width, height, encoding = struct.unpack_from('!HHHB', payload, 10)
                area += min(width * height, 64 * 32 * packed_cells(payload[17:], encoding, y, width, height))
                tiles += 1
                wire_bytes += 16 + len(payload)
    assert targets, 'storm was absent from the wire scene'
    return dict(tiles=tiles, video_frames=video_frames, pixels=area, bytes=wire_bytes, full_window_equivalents=area/(rect[2]*rect[3]))


class Baseline:
    def __init__(self, output, vp8=True, no_loss=False):
        self.vp8 = vp8
        self.no_loss = no_loss
        self.h = Harness()
        self.output = output
        self.output.mkdir(parents=True, exist_ok=True)
        self.viewer = None
        self.proxy_session = None
        self.busy = False
        self.rtt = 0
        self.serial = 0
        self.installed = None
        self.original = self.remote_python(
            "p=Path.home()/'.config/rdehost/session.json'; "
            "print(json.dumps(dict(data=base64.b64encode(p.read_bytes()).decode(), "
            "mode=p.stat().st_mode&0o777) if p.exists() else None))")
        write_json(self.output / 'original-config.json', self.original)
        (self.output / 'original-config.json').chmod(0o600)
        write_json(self.output / 'environment.json', dict(
            git=subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
            source_sha256=hashlib.sha256((ROOT/'server/rdehost/src/daemon.rs').read_bytes()).hexdigest(),
            harness=str(self.h.directory), target=self.h.destination,
            client_profile=CLIENT_PROFILE, vp8=vp8, no_loss=no_loss,
            host_binary=str(HOST_BINARY), client_binary=str(CLIENT_BINARY),
            host_sha256=hashlib.sha256(HOST_BINARY.read_bytes()).hexdigest(),
            client_sha256=hashlib.sha256(CLIENT_BINARY.read_bytes()).hexdigest(),
            netsim_sha256=hashlib.sha256(Path(__file__).with_name('netsim.py').read_bytes()).hexdigest(),
            link_sha256=hashlib.sha256(Path(__file__).with_name('netsim_link.py').read_bytes()).hexdigest()))

    def ssh(self, command):
        result = self.h.ssh(command)
        assert result.returncode == 0, result.stderr
        return result.stdout

    def remote_python(self, code):
        return self.h.remote_python('import signal\n' + code)

    def available(self):
        status = self.h.status(missing=True)
        return not status or not status['attached']

    def received_bytes(self):
        return sum(path.stat().st_size for path in self.h.directory.glob('viewer-*/stream-*.rdh'))

    def measure(self, phase, action):
        started, before = time.monotonic(), self.received_bytes()
        try:
            result = action()
        except MeasurementFailure as error:
            result = dict(ms=None, error=str(error), phase=error.phase, details=error.details)
        except (TimeoutError, EOFError, ConnectionError, subprocess.TimeoutExpired) as error:
            result = dict(ms=None, error=str(error), phase=phase)
        except AssertionError as error:
            # Validation failures and coding mistakes must still abort the harness.
            reply = error.args[0] if error.args else None
            if not isinstance(reply, dict) or not str(reply.get('error', '')).startswith(
                    ('timed out', 'closed:', 'not attached')):
                raise
            result = dict(ms=None, error=reply['error'], phase=phase, details=reply)
        if failed(result) and not result.get('error'):
            result['error'] = 'one or more observations failed'
        if failed(result):
            result.setdefault('phase', phase)
        result['elapsed_ms'] = (time.monotonic()-started)*1000
        result.setdefault('bytes', self.received_bytes()-before)
        return result

    def configure(self, antialias):
        assert self.available(), 'another viewer attached before restart'
        config = dict(demo=False, width=1920, height=1080, server_max_bps=10000000,
                      text_antialias=antialias, autostart=[
                          [str(ROOT/'server/build/gtk-eight')],
                          ['/usr/bin/python3', '-B', str(FIXTURE), 'A'],
                          ['/usr/bin/python3', '-B', str(FIXTURE), 'B'],
                          [str(ROOT/'server/build/storm')]])
        self.h.stop_desktop()
        data = base64.b64encode((json.dumps(config) + '\n').encode()).decode()
        self.installed = data
        self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            "p.parent.mkdir(parents=True,exist_ok=True); "
            f"p.write_bytes(base64.b64decode({data!r})); p.chmod(0o600); print('null')")
        self.ssh(self.h.remote('start'))
        end = time.monotonic() + 15
        while True:
            titles = [w['title'] for w in self.h.status()['scene']['windows']]
            if all(t in titles for t in TITLES.values()):
                break
            require_measurement(time.monotonic() < end, dict(error='apps did not map their windows', titles=titles), 'prepare')
            time.sleep(.1)
        bar = next(w for w in self.h.status()['scene']['windows'] if w['app_id'] == 'shell:taskbar')
        self.desktop_box = (0, 0, config['width'], bar['rect'][1])
        return config

    def restore(self):
        errors = []
        for cleanup in (self.close, self.h.cleanup):
            try:
                cleanup()
            except Exception as error:
                errors.append(str(error))
        if self.installed is None:
            if errors:
                raise RuntimeError('; '.join(errors))
            return
        while not self.available():
            print('Waiting for the other test viewer before restoring the config.', flush=True)
            time.sleep(5)
        self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            f"assert base64.b64encode(p.read_bytes()).decode()=={self.installed!r}, 'config changed during R4'; print('null')")
        self.h.stop_desktop()
        self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            + (f"p.write_bytes(base64.b64decode({self.original['data']!r})); p.chmod({self.original['mode']}); "
               if self.original else "p.unlink(); ") + "print('null')")
        self.installed = None
        self.ssh(self.h.remote('start'))
        restored = self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            "print(json.dumps(dict(data=base64.b64encode(p.read_bytes()).decode(), "
            "mode=p.stat().st_mode&0o777) if p.exists() else None))")
        assert restored == self.original, 'configuration restoration differed from the backup'
        status = self.h.status()
        write_json(self.output/'restore.json', dict(config_restored=True, uid=status['uid'],
                   pid=status['pid'], session_id=status['session_id']))
        if errors:
            raise RuntimeError('; '.join(errors))

    def attach(self, profile='lan', seed=1, blackout=None):
        self.close()
        assert self.available(), 'another viewer attached before measurement'
        self.serial += 1
        name = f'viewer-{self.serial:03d}'
        config = self.h.directory / f'{name}.ssh'
        stats = self.h.directory / f'{name}-netsim.json'
        self.proxy_stats = stats
        self.proxy_session = SessionProxy(self.h.directory / f'{name}.sock', profile, seed, stats,
                                          loss=0 if self.no_loss else None,
                                          blackout=[f'12:{blackout}'] if blackout is not None else [])
        argv = self.proxy_session.command()
        config.write_text(self.h.config.read_text() + '  ProxyCommand ' + shlex.join(argv) + ' %h %p\n')
        self.viewer = Viewer(self.h, name, config=config, vp8=self.vp8)
        self.rtt = PROFILES[profile][0]
        self.c = self.viewer.connect()
        self.ready()
        self.attached_at = time.monotonic()
        return self.viewer.started

    def close(self):
        if not self.viewer and self.proxy_session:
            self.proxy_session.close()
            self.proxy_session = None
        if self.viewer:
            try:
                self.viewer.close()
            finally:
                if self.proxy_session:
                    self.proxy_session.close()
                    self.proxy_session = None
            end = time.monotonic()+3
            while True:
                stats = json.loads(self.proxy_stats.read_text())
                if 'down' in stats:
                    break
                assert time.monotonic() < end, 'proxy did not save its final counters'
                time.sleep(.01)
            links = self.output/'links'
            links.mkdir(exist_ok=True)
            stats['capture'] = str(self.viewer.directory)
            write_json(links/self.proxy_stats.name, stats)
            self.h.viewers.remove(self.viewer)
            self.viewer = None

    def ready(self):
        end = time.monotonic() + 35
        while True:
            status = self.c.request('status')
            if status['state'] == 'attached':
                return status
            require_measurement(status['state'] != 'closed' and time.monotonic() < end,
                                dict(error=status.get('reason') or 'attachment timed out', status=status), 'attach')
            time.sleep(.02)

    def snapshot(self):
        reply = self.c.request('snapshot')
        image = Image.open(io.BytesIO(base64.b64decode(reply['png']))).convert('RGB')
        return image, reply['media_frames'], reply['frame_ms']

    def settle(self):
        time.sleep(self.rtt * 3 + .1)
        if not self.busy:
            end = time.monotonic() + 30
            while True:
                remaining = end - time.monotonic()
                require_measurement(remaining > 0, 'delivery did not settle', 'prepare')
                self.c.request('wait', idle_ms=150, timeout_ms=max(1, int(remaining * 1000)))
                status = self.h.status()
                stream = status['window_stream']
                # Pacing can leave visible work pending while the client is idle.
                if status['in_flight'] == 0 and stream['pending_tiles'] == stream['hidden_dirty_tiles']:
                    return
                time.sleep(.05)

    def final(self):
        self.settle()
        return self.snapshot()[0]

    def desktop_pixels(self, image):
        # The tray's RTT and clock differ between reference and measured links.
        return image.crop(self.desktop_box).tobytes()

    def await_pixels(self, match, started, before, timeout=25, queued_ms=None):
        end = started + timeout
        frames = -1
        snapshots = 0
        snapshot_ms = 0
        while time.monotonic() < end:
            status = self.c.request('status')
            if status['state'] != 'attached':
                return dict(ms=None, elapsed_ms=(time.monotonic()-started)*1000,
                            bytes=status['bytes_received']-before, error=status['reason'])
            if status['bytes_received'] > before and status['media_frames'] != frames:
                t = time.monotonic()
                image, frames, frame_ms = self.snapshot()
                received = time.monotonic()
                snapshot_ms += (received-t)*1000
                snapshots += 1
                if match(image):
                    result = dict(ms=(received-started)*1000,
                                  sample_started_ms=(t-started)*1000,
                                  bytes=self.c.request('status')['bytes_received']-before,
                                  snapshots=snapshots, snapshot_ms=snapshot_ms)
                    if queued_ms is not None:
                        require_measurement(frame_ms >= queued_ms, 'matched before input', 'observation')
                        result.update(queued_ms=queued_ms, frame_ms=frame_ms, delivery_ms=frame_ms-queued_ms)
                    return result
            time.sleep(.005)
        return dict(ms=None, bytes=self.c.request('status')['bytes_received']-before,
                    elapsed_ms=(time.monotonic()-started)*1000,
                    error=f'pixels did not reach the reference within {timeout} s', snapshots=snapshots)

    def window(self, name):
        return next(w for w in self.h.status()['scene']['windows'] if w['title'] == TITLES[name])

    def key(self, key):
        pressed = self.c.request('key', key=key, pressed=True)
        self.c.request('key', key=key, pressed=False)
        return pressed

    def chord(self, key):
        self.c.request('key', key=29, pressed=True)
        self.key(key)
        self.c.request('key', key=29, pressed=False)

    def click(self, x, y):
        self.c.request('pointer', x=x, y=y, button=272, pressed=True)
        self.c.request('pointer', x=x, y=y, button=272, pressed=False)

    def title_point(self, name):
        windows = self.h.status()['scene']['windows']
        target = next(w for w in windows if w['title'] == TITLES[name])
        x, y, width, _ = target['rect']
        py = y + 12
        if target['decoration'] == 'server-side':
            frame = next(w for w in windows if w['app_id'] == 'shell:frame'
                         and w['rect'][0] <= x and w['rect'][0]+w['rect'][2] >= x+width
                         and w['rect'][1] < y <= w['rect'][1]+w['rect'][3])
            py = frame['rect'][1] + frame['rect'][3]//2
        for px in range(x+16, x+width-100, 12):
            if not any(not w['minimized'] and w['rect'][0]-16 <= px < w['rect'][0]+w['rect'][2]+16
                       and w['rect'][1]-16 <= py < w['rect'][1]+w['rect'][3]+16
                       for w in windows[:windows.index(target)]):
                return px, py
        raise MeasurementFailure(f'covered title: {name}, {windows}', 'prepare')

    def focus(self, name):
        self.click(*self.title_point(name))
        self.settle()
        require_measurement(self.window(name)['focused'], f'title click did not focus {name}')

    def move(self, name, x, y):
        px, py = self.title_point(name)
        original = self.window(name)['rect']
        self.c.request('pointer', x=px, y=py, button=272, pressed=True)
        end = time.monotonic()+10
        # GTK starts a move after its drag threshold and a Wayland round trip.
        while True:
            px += 10
            self.c.request('pointer', x=px, y=py)
            time.sleep(self.rtt+.1)
            current = self.window(name)['rect']
            if current[:2] != original[:2]:
                break
            require_measurement(time.monotonic() < end, f'GTK did not begin moving {name}', 'prepare')
        target = (px+x-current[0], py+y-current[1])
        self.c.request('pointer', x=target[0], y=target[1])
        while self.window(name)['rect'][:2] != [x, y]:
            require_measurement(time.monotonic() < end, dict(error=f'{name} did not move', window=self.window(name)), 'prepare')
            time.sleep(.05)
        self.c.request('pointer', x=target[0], y=target[1], button=272, pressed=False)
        self.settle()
        require_measurement(self.window(name)['rect'][:2] == [x, y], dict(error=f'{name} moved to the wrong position', window=self.window(name)), 'prepare')

    def minimize_storm(self):
        pid = self.window('storm')['pid']
        self.remote_python(f"os.kill({pid},signal.SIGUSR2); print('null')")
        time.sleep(.3)
        require_measurement(self.window('storm')['minimized'], 'storm did not minimize', 'prepare')
        self.settle()

    def layout(self):
        self.minimize_storm()
        # Move the topmost windows first so every title stays reachable.
        names = [next(k for k, title in TITLES.items() if title == w['title'])
                 for w in self.h.status()['scene']['windows']
                 if not w['minimized'] and w['title'] in TITLES.values()]
        for name in names:
            self.focus(name)
            destinations = {'A': (16, 650), 'notes': (700, 650),
                            'properties': (850, 40), 'B': (1120, 300)}
            self.move(name, *destinations[name])
        self.move('A', 16, 40)

    def clear(self, name):
        self.focus(name)
        x, y, _, _ = self.window(name)['rect']
        self.click(x+50, y+150)
        if name == 'A':
            self.chord(22)
            self.type_setup("printf '\\033[2J\\033[H'\n")
        else:
            self.chord(30)
            self.key(14)
        self.settle()

    def type_setup(self, text):
        self.c.request('type', text=text)
        # This reply follows queued keys; media-idle alone can precede them.
        self.c.request('clipboard_get')

    def calibrate(self, name, directory):
        self.clear(name)
        cleared = self.final()
        self.type_setup(' '*20)
        blank = self.final()
        self.clear(name)
        self.type_setup('x'*20)
        typed = self.final()
        x, y, width, height = self.window(name)['rect']
        box = (x, y, x+width, y+height)
        blank, typed = blank.crop(box), typed.crop(box)
        cleared = cleared.crop(box)
        boxes = glyph_boxes(blank, typed)
        typed.save(directory/f'{name}-glyphs.png')
        cleared.save(directory/f'{name}-cleared.png')
        write_json(directory/f'{name}-glyphs.json', boxes)
        self.clear(name)
        # Readiness includes the terminal's block cursor at the first blank cell.
        return [(b, typed.crop(b).tobytes(), cleared.crop(b).tobytes()) for b in boxes]

    def typing(self, name, glyphs):
        self.clear(name)
        x, y, _, _ = self.window(name)['rect']
        def rectangle(box):
            return dict(x=box[0]+x, y=box[1]+y, width=box[2]-box[0], height=box[3]-box[1])
        for box, _, blank in glyphs:
            self.c.request('rect_wait', **rectangle(box), hash=rgb_hash(blank), timeout_ms=25000)
        samples = []
        for box, pixels, _ in glyphs:
            before = self.c.request('status')['bytes_received']
            # Register before the key so a transient match cannot escape the observer.
            watch = self.c.send('rect_wait', **rectangle(box), hash=rgb_hash(pixels), timeout_ms=25000)
            queued = self.key(45)['queued_ms']  # x
            try:
                observed = self.c.reply(watch)
                elapsed = observed['frame_ms']-queued
                assert elapsed >= 0, 'glyph already matched before its key was queued'
                result = dict(ms=elapsed, bytes=observed['bytes_received']-before,
                              queued_ms=queued, **{k: observed[k] for k in ('frame_ms', 'media_frames', 'hash')})
            except AssertionError as error:
                if not isinstance(error.args[0], dict) or 'error' not in error.args[0]:
                    raise
                result = dict(ms=None, error=error.args[0]['error'])
            samples.append(result)
            if result.get('error'):
                break
        return dict(samples=samples, latency_ms=summary(samples, 'ms'), expected=20, observer='rect_wait')

    def output_on(self, enabled):
        self.remote_python(f"p=Path({str(self.h.runtime/'r4/output')!r}); " +
            ("p.touch(); " if enabled else "p.unlink(missing_ok=True); ") + "print('null')")

    def maximize(self):
        wanted = not self.window('A')['maximized']
        self.focus('A')
        # Loss can separate GTK's double-click pair; this is untimed setup.
        for _ in range(3):
            point = self.title_point('A')
            self.click(*point)
            time.sleep(.07)
            self.click(*point)
            end = time.monotonic()+10
            while time.monotonic() < end:
                if self.window('A')['maximized'] == wanted:
                    self.final()
                    return
                time.sleep(.1)
        raise MeasurementFailure(f'terminal did not reach maximized={wanted}', 'prepare')

    def less(self):
        self.clear('A')
        self.maximize()
        assert self.window('A')['maximized']
        self.type_setup('less ' + str(ROOT/'server/rdehost/src/daemon.rs') + '\n')
        self.final()

    def leave_less(self):
        self.key(16)  # q
        self.final()
        self.maximize()
        assert not self.window('A')['maximized']
        self.clear('A')

    def scroll_references(self, directory):
        self.less()
        images = [self.final()]
        for key in [108]*20 + [109]*10:
            self.key(key)
            self.c.request('clipboard_get')
            previous = self.desktop_pixels(images[-1])
            end = time.monotonic() + 30
            while True:
                image = self.final()
                if self.desktop_pixels(image) != previous:
                    images.append(image)
                    break
                require_measurement(time.monotonic() < end, 'scroll reference did not change', 'calibration')
        for index, image in enumerate(images):
            image.save(directory/f'scroll-{index:02d}.png')
        self.leave_less()
        return images

    def scroll(self, references):
        self.less()
        ready = self.await_pixels(lambda image: self.desktop_pixels(image) == self.desktop_pixels(references[0]),
                                  time.monotonic(), 0)
        require_measurement(not ready.get('error'), ready, 'warmup')
        samples = []
        for key, expected in zip([108]*20 + [109]*10, references[1:]):
            before = self.c.request('status')['bytes_received']
            started = time.monotonic()
            queued = self.key(key)['queued_ms']
            result = self.await_pixels(lambda image: self.desktop_pixels(image) == self.desktop_pixels(expected),
                                       started, before, queued_ms=queued)
            samples.append(dict(key=key, **result))
            if result.get('error'):
                break
        self.leave_less()
        return {name: dict(samples=rows, latency_ms=summary(rows, 'ms'), bytes=summary(rows, 'bytes'),
                           delivery_ms=summary(rows, 'delivery_ms'))
                for name, rows in [('line', samples[:20]), ('page', samples[20:])]}

    def switch_references(self, directory):
        names = ('properties', 'B', 'notes', 'A')
        for name in names:
            self.focus(name)
        images = {}
        for name in names:
            self.focus(name)
            images[name] = self.final()
            images[name].save(directory/f'switch-{name}.png')
        return images

    def switching(self, references):
        samples = []
        for measured in (False, True):
            for name, expected in references.items():
                point = self.title_point(name)
                before = self.c.request('status')['bytes_received']
                started = time.monotonic()
                self.click(*point)
                result = self.await_pixels(lambda image: self.desktop_pixels(image) == self.desktop_pixels(expected), started, before)
                if measured:
                    samples.append(dict(window=name, **result))
        return dict(samples=samples, latency_ms=summary(samples, 'ms'), bytes=summary(samples, 'bytes'))

    def storm(self, glyphs, profile, seed):
        self.attach()
        self.move('notes', 16, 650)
        pid = self.window('storm')['pid']
        self.remote_python(f"os.kill({pid},signal.SIGUSR1); print('null')")
        self.busy = True
        time.sleep(self.rtt*3 + .5)
        require_measurement(not self.window('storm')['minimized'], 'storm did not unminimize', 'warmup')
        self.move('storm', 640, 40)
        rect = self.window('storm')['rect']
        assert rect[2] == 1280 and rect[3] >= 720, rect
        for name in ('A', 'notes'):
            self.clear(name)
        reference = self.snapshot()[0]
        boxes = []
        for name in ('A', 'notes'):
            x, y, width, height = self.window(name)['rect']
            boxes.append((x+8, y+50, x+width-8, y+height-8))
        started = self.attach(profile, seed)
        warmup = self.await_pixels(lambda image: all(image.crop(b).tobytes() == reference.crop(b).tobytes()
                                   for b in boxes), started, 0)
        require_measurement(not warmup.get('error'), warmup, 'warmup')
        stream = self.viewer.directory
        # Measure steady storage, after the first noise image and PNG allocation.
        while delivered_area(stream, {}, None, rect)['full_window_equivalents'] < 1:
            require_measurement(time.monotonic()-started < 180, 'storm did not fill its first frame', 'warmup')
            self.ready()
            time.sleep(1)
        boundary_start = self.c.request('snapshot')
        transfer_started = time.monotonic()
        warmup['storm_frame_ms'] = (time.monotonic()-started)*1000
        host_pid = self.h.status()['pid']
        samples, errors = [], []
        command = shlex.join(['/usr/bin/python3', '-B', str(FIXTURE), 'monitor', str(host_pid), '60', str(HOST_BINARY)])
        monitor = subprocess.Popen(self.h.argv(command), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

        def collect():
            try:
                for line in monitor.stdout:
                    sample = json.loads(line)
                    sample.update(client=usage(self.viewer.process.pid), offset=self.received_bytes())
                    samples.append(sample)
            except Exception:
                errors.append(traceback.format_exc())

        worker = threading.Thread(target=collect)
        worker.start()
        try:
            typed = {name: self.typing(name, glyphs[name]) for name in ('A', 'notes')}
            monitor.wait(timeout=65)
        finally:
            if monitor.poll() is None:
                monitor.terminate()
                monitor.wait(timeout=5)
            worker.join(timeout=5)
            monitor.stdout.close()
            stderr = monitor.stderr.read()
            monitor.stderr.close()
        assert not errors and monitor.returncode == 0, (errors, stderr)
        assert len(samples) >= 58, len(samples)
        elapsed = samples[-1]['time']-samples[0]['time']
        assert elapsed >= 60, elapsed
        boundary_end = self.c.request('snapshot')
        transfer_seconds = time.monotonic() - transfer_started
        rates = delivered_area(stream, boundary_start['media_sequences'], boundary_end['media_sequences'], rect)
        rates['seconds'] = transfer_seconds
        rates['begin_sequences'] = boundary_start['media_sequences']
        rates['end_sequences'] = boundary_end['media_sequences']
        rates['full_window_fps'] = rates['full_window_equivalents']/transfer_seconds
        rates['bytes_per_second'] = rates['bytes']/transfer_seconds
        resources = {}
        for name in ('host', 'client'):
            rss = [s[name]['rss'] for s in samples]
            resources[name] = dict(cpu_percent=(samples[-1][name]['ticks']-samples[0][name]['ticks'])
                                  /os.sysconf('SC_CLK_TCK')/elapsed*100,
                                  rss_min=min(rss), rss_max=max(rss),
                                  rss_delta=rss[-1]-rss[0], rss_delta_per_second=(rss[-1]-rss[0])/elapsed)
        result = dict(typing=typed, seconds=elapsed, warmup=warmup, delivered=rates, resources=resources,
                      max_queue=max(s['status']['max_queue'] for s in samples),
                      max_unapplied_bytes=max(s['status']['max_unapplied_bytes'] for s in samples),
                      bw=summary([s['status'] for s in samples], 'bw'),
                      queue_ms=summary([s['status'] for s in samples], 'queue_ms'),
                      samples=samples)
        self.busy = False
        self.minimize_storm()
        return result

    def blackout(self, profile, seed, seconds):
        self.output_on(False)
        self.attach(profile, seed, blackout=seconds)
        start = json.loads(self.proxy_stats.read_text())['start_monotonic'] + 12
        assert time.monotonic() < start, 'SSH attachment missed the blackout start'
        before = self.h.status()
        samples = []
        while time.monotonic() < start:
            time.sleep(min(.1, start-time.monotonic()))
        frames = self.c.request('status')['media_frames']
        self.output_on(True)
        resumed = None
        while time.monotonic() < start+seconds+5:
            host = self.h.status()
            client = self.c.request('status')
            now = time.monotonic()-start
            samples.append(dict(seconds=now, host_attached=host['attached'],
                                client_state=client['state'], reason=client['reason'],
                                media_frames=client['media_frames']))
            if now >= seconds and host['attached'] and client['state'] == 'attached' and client['media_frames'] > frames:
                resumed = resumed or now
            time.sleep(.25)
        self.output_on(False)
        after = self.h.status()
        persistent = all(before[k] == after[k] for k in ('pid', 'session_id', 'generation', 'app_pids'))
        result = dict(blackout_seconds=seconds, persistent=persistent, resumed_seconds=resumed,
                      capture=str(self.viewer.directory),
                      host_detached_seconds=next((s['seconds'] for s in samples if not s['host_attached']), None),
                      client_closed_seconds=next((s['seconds'] for s in samples if s['client_state'] == 'closed'), None),
                      samples=samples, before=before, after=after)
        self.close()
        return result


def main(argv=None):
    def terminate(signum, _frame):
        raise SystemExit(128 + signum)
    signal.signal(signal.SIGTERM, terminate)
    signal.signal(signal.SIGINT, terminate)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--profiles', nargs='+', choices=PROFILES, default=list(PROFILES))
    parser.add_argument('--runs', type=int, default=2)
    parser.add_argument('--no-vp8', action='store_true', help='measure exact delivery only')
    parser.add_argument('--no-loss', action='store_true', help='keep profile RTT, jitter and rate without loss stalls')
    parser.add_argument('--output', type=Path, default=ROOT/'server/results/netsim'/time.strftime('%Y%m%d-%H%M%S'))
    parser.add_argument('--calibrate-only', action='store_true')
    parser.add_argument('--workloads', nargs='+', choices=[f'W{i}' for i in range(1, 8)],
                        default=[f'W{i}' for i in range(1, 8)])
    parser.add_argument('--antialias', nargs='+', choices=['off', 'on'], default=['off', 'on'])
    parser.add_argument('--resume', action='store_true', help='record only missing workloads in an existing output')
    args = parser.parse_args(argv)
    # Keep the original captures, references and restoration evidence intact.
    output = Path(tempfile.mkdtemp(prefix='resume-', dir=args.output)) if args.resume else args.output
    baseline = Baseline(output, vp8=not args.no_vp8, no_loss=args.no_loss)
    calibration = {}
    try:
        if args.resume:
            assert baseline.original == json.loads((args.output/'original-config.json').read_text()), 'restore the original config before resuming'
        pending = deque((profile, run) for run in range(1, args.runs+1) for profile in args.profiles)
        while pending:
            profile, run = pending.popleft()
            workloads = {aa: [w for w in args.workloads if (aa == 'off' or w in ('W1', 'W2', 'W3'))
                             and (not args.resume or not (args.output/profile/f'run-{run}-aa-{aa}'/f'{w}.json').exists())]
                         for aa in args.antialias}
            if not any(workloads.values()):
                continue
            if not baseline.available():
                pending.append((profile, run))
                print(f'{profile} run {run}: test desktop has another viewer; retrying later.', flush=True)
                time.sleep(5)
                continue
            for aa in args.antialias:
                selected = workloads[aa]
                if not selected:
                    continue
                directory = args.output / profile / f'run-{run}-aa-{aa}'
                directory.mkdir(parents=True, exist_ok=True)
                artifacts = output / profile / f'run-{run}-aa-{aa}'
                state = {}
                def save(workload, result):
                    assert not args.resume or not (directory/f'{workload}.json').exists(), 'completed record changed while resuming'
                    write_json(directory/f'{workload}.json', dict(profile=profile, client_profile=CLIENT_PROFILE, run=run, antialias=aa,
                               workload=workload, capture=str(baseline.viewer.directory) if baseline.viewer else None,
                               references=str(refs),
                               **result))
                    outcome = f'failed ({result["phase"]})' if failed(result) else 'recorded'
                    print(f'{profile} run {run} AA {aa}: {workload} {outcome}', flush=True)

                def prepare():
                    print(f'{profile} run {run} AA {aa}: prepare desktop and references', flush=True)
                    baseline.close()
                    baseline.busy = False
                    baseline.output_on(False)
                    write_json(refs.parent/'config.json', baseline.configure(aa == 'on'))
                    baseline.attach()
                    baseline.layout()
                    if aa not in calibration:
                        glyphs = {name: baseline.calibrate(name, refs) for name in ('A', 'notes')}
                        scroll = baseline.scroll_references(refs) if 'W3' in args.workloads else None
                        calibration[aa] = (glyphs, scroll, str(refs))
                    else:
                        glyphs, scroll, source = calibration[aa]
                        write_json(refs/'reused.json', dict(references=source))
                        baseline.clear('A')
                        baseline.clear('notes')
                    expected = baseline.final()
                    expected.save(refs/'attach.png')
                    state.update(glyphs=glyphs, scroll=scroll, expected=expected)
                    return {}

                def attach():
                    started = baseline.attach(profile, seed=run)
                    result = baseline.await_pixels(
                        lambda image: baseline.desktop_pixels(image) == baseline.desktop_pixels(state['expected']), started, 0)
                    result['welcome_ms'] = (baseline.attached_at-started)*1000
                    result['total_ms'] = result['ms']
                    if result['ms'] is not None:
                        result['ms'] = max(0, result['total_ms'] - result['welcome_ms'])
                    return result

                def output_typing():
                    baseline.busy = True
                    baseline.output_on(True)
                    try:
                        result = dict(A=baseline.typing('A', state['glyphs']['A']))
                    finally:
                        baseline.output_on(False)
                        baseline.busy = False
                    baseline.final()
                    return result

                def switch():
                    baseline.attach()
                    baseline.clear('A')
                    baseline.clear('notes')
                    # GTK decoration rounding can differ between desktop instances.
                    switching = baseline.switch_references(refs)
                    baseline.attach(profile, seed=run)
                    return baseline.switching(switching)

                actions = {
                    'W1': lambda: {name: baseline.typing(name, state['glyphs'][name]) for name in ('A', 'notes')},
                    'W2': output_typing,
                    'W3': lambda: baseline.scroll(state['scroll']),
                    'W5': switch,
                    'W6': lambda: baseline.storm(state['glyphs'], profile, run),
                    'W7': lambda: dict(blackouts=[baseline.blackout(profile, run, seconds) for seconds in (5, 15)]),
                }
                prepared = False
                attempts = 0
                for workload in [w for w in ('W4', 'W1', 'W2', 'W3', 'W5', 'W6', 'W7') if w in selected]:
                    if not prepared:
                        # A failed workload must not poison the next one's desktop or references.
                        refs = (artifacts if attempts == 0 else artifacts/f'recovery-{workload}')/'references'
                        refs.mkdir(parents=True)
                        attempts += 1
                        preparation = baseline.measure('prepare', prepare)
                        if failed(preparation):
                            save(workload, preparation)
                            continue
                        if args.calibrate_only:
                            for name in ('A', 'notes'):
                                write_json(directory/f'{name}-typing.json', baseline.typing(name, state['glyphs'][name]))
                            baseline.final().save(directory/'desktop.png')
                            baseline.restore()
                            return
                        attached = baseline.measure('attach', attach)
                        if failed(attached):
                            save(workload, attached)
                            continue
                        prepared = True
                    result = attached if workload == 'W4' else baseline.measure(workload, actions[workload])
                    save(workload, result)
                    prepared = not failed(result)
                baseline.close()
            baseline.restore()
    finally:
        baseline.restore()


if __name__ == '__main__':
    main()
