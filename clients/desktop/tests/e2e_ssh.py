#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Real SSH acceptance against the selected test account."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shlex
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import time
import traceback
from urllib.parse import urlsplit
import zlib

from control_client import Control, HandshakeError
from capture import ordered, MEDIA, VP8_DATA, VP8_END
from draw_reference import apply as apply_draw
from native_checks import check_input as check_native_input
from x11_checks import check_xterm

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'server/rdehost/tests'))
from test_accounts import selected
HOST_BINARY = Path(os.environ.get('RDEHOST_E2E_HOST', str(ROOT / 'server/rdehost/target/x86_64-unknown-linux-musl/release/rdehost'))).resolve()
CLIENT_BINARY = Path(os.environ.get('RDECLIENT_E2E_BINARY', str(ROOT / 'clients/desktop/target/release/rdeclient'))).resolve()
CLIENT_PROFILE = os.environ.get('RDECLIENT_E2E_PROFILE', 'medium')
if CLIENT_PROFILE not in ('low', 'medium', 'high', 'huge-latency'):
    raise ValueError('invalid RDECLIENT_E2E_PROFILE')
sys.path.insert(0, str(ROOT / 'server/tests'))
from reference import wire as W
from reference.client import RemoteClient
from reference.codec import Codec
from reference.window_client import WindowCanvas


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def stop_process(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=4)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=3)


def tee_ssh(directory):
    """The ssh-program wrapper records bytes before forwarding them to rdcore."""
    def terminated(_signum, _frame):
        raise SystemExit(143)
    signal.signal(signal.SIGTERM, terminated)
    process = subprocess.Popen(['ssh', *sys.argv[1:]], stdin=sys.stdin.buffer,
                               stdout=subprocess.PIPE, stderr=sys.stderr.buffer, bufsize=0)
    with (directory / 'spawns.jsonl').open('a') as log:
        log.write(json.dumps(dict(wrapper_pid=os.getpid(), ssh_pid=process.pid)) + '\n')
    try:
        name = f'stream-{os.getpid()}'
        with (directory / f'{name}.rdh').open('wb', buffering=0) as capture, \
             (directory / f'{name}.jsonl').open('wb', buffering=0) as index:
            pending = bytearray()
            offset = 0
            while True:
                data = os.read(process.stdout.fileno(), 65536)
                if not data:
                    break
                capture.write(data)
                pending.extend(data)
                entries = []
                received = time.monotonic()
                while len(pending) >= 16:
                    size = 16 + struct.unpack_from('!I', pending, 12)[0]
                    if len(pending) < size:
                        break
                    offset += size
                    entries.append(json.dumps(dict(time=received, end=offset)) + '\n')
                    del pending[:size]
                if entries:
                    index.write(''.join(entries).encode())
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
        raise SystemExit(process.wait(timeout=2))
    finally:
        stop_process(process)
        process.stdout.close()


def png_pixels(data):
    """Decode the app's noninterlaced RGBA8 PNG without an imaging package."""
    assert data[:8] == b'\x89PNG\r\n\x1a\n'
    position = 8
    compressed = bytearray()
    while position < len(data):
        size = struct.unpack_from('!I', data, position)[0]
        kind = data[position+4:position+8]
        body = data[position+8:position+8+size]
        crc = struct.unpack_from('!I', data, position+8+size)[0]
        assert zlib.crc32(kind + body) == crc
        position += 12 + size
        if kind == b'IHDR':
            width, height, depth, color, compression, filtering, interlace = struct.unpack('!IIBBBBB', body)
            assert (depth, color, compression, filtering, interlace) == (8, 6, 0, 0, 0)
        elif kind == b'IDAT':
            compressed.extend(body)
        elif kind == b'IEND':
            break
    stride = width * 4
    raw = zlib.decompress(compressed)
    assert len(raw) == (stride + 1) * height
    pixels = bytearray()
    previous = bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        mode = raw[start]
        row = bytearray(raw[start+1:start+1+stride])
        if mode == 2:
            row = bytearray((a + b) & 255 for a, b in zip(row, previous))
        elif mode in (1, 3, 4):
            for i in range(stride):
                left = row[i-4] if i >= 4 else 0
                above = previous[i]
                corner = previous[i-4] if i >= 4 else 0
                if mode == 1:
                    predictor = left
                elif mode == 3:
                    predictor = (left + above) // 2
                else:
                    p = left + above - corner
                    a, b, c = abs(p - left), abs(p - above), abs(p - corner)
                    predictor = left if a <= b and a <= c else above if b <= c else corner
                row[i] = (row[i] + predictor) & 255
        else:
            assert mode == 0
        pixels.extend(row)
        previous = row
    pixels[0::4], pixels[2::4] = pixels[2::4], pixels[0::4]
    return width, height, pixels


def frames(source):
    buffer = bytearray()
    while data := source.read(65536):
        buffer.extend(data)
        while len(buffer) >= W.HEADER.size:
            magic, version, kind, flags, sequence, size = W.HEADER.unpack_from(buffer)
            assert magic == W.MAGIC and version == W.VERSION and not flags and size <= W.MAX_PAYLOAD
            if len(buffer) < W.HEADER.size + size:
                break
            yield kind, sequence, bytes(buffer[W.HEADER.size:W.HEADER.size + size])
            del buffer[:W.HEADER.size + size]


def replay(directory, media_frames, size, sequences):
    """Replay the accepted prefix of every lane against the reference decoder."""
    canvas = None
    seen = 0
    accepted, waiting = {}, []
    maximum_id = 0
    def update(kind, payload):
        ident, epoch = struct.unpack_from('!II', payload)
        window = canvas.windows.get(ident)
        if window and window['epoch'] == epoch:
            if kind == W.DRAW:
                apply_draw(canvas, payload)
            else:
                canvas.apply_tile(payload)
        elif (window and epoch < window['epoch']) or (window is None and ident <= maximum_id):
            pass
        else:
            waiting.append((kind, payload))
    for lane, kind, sequence, payload in ordered(directory, sequences):
        if kind == W.WELCOME and lane == 0:
            welcome = W.obj(payload)
            canvas = WindowCanvas(welcome['width'], welcome['height'], Codec(), welcome['window_cache_bytes'], welcome['pixel_format'])
        elif kind == W.DESKTOP:
            desktop = W.obj(payload)
            canvas.resize(desktop['width'], desktop['height'])
        elif kind in MEDIA:
            assert sequence == accepted.get(lane, 0) + 1
            accepted[lane] = sequence
            if kind in (VP8_DATA, VP8_END):
                # This reference checks exact desktop pixels after repair.
                # The VP8 decoder test verifies the transient pictures.
                pass
            elif kind == W.SCENE:
                canvas.apply_scene(payload)
                maximum_id = max(maximum_id, max(canvas.windows, default=0))
                pending, waiting = waiting, []
                for pending_kind, data in pending:
                    update(pending_kind, data)
            elif lane:
                update(kind, payload)
            elif kind == W.DRAW:
                apply_draw(canvas, payload)
            else:
                canvas.apply_tile(payload)
            seen += 1
        if canvas is not None and seen == media_frames and (canvas.width, canvas.height) == size:
            break
    assert seen == media_frames, f'capture ended at {seen}, snapshot reflects {media_frames}'
    assert all(accepted.get(int(lane), 0) == seq for lane, seq in sequences.items()), (accepted, sequences)
    canvas.compose()
    return canvas


class Viewer:
    def __init__(self, harness, name, config=None, mode='--headless', resolution=None, vp8=True, glass=False):
        self.directory = harness.directory / name
        self.directory.mkdir()
        self.control_path = self.directory / 'control.json'
        wrapper = self.directory / 'ssh-tee'
        wrapper.write_text('#!/usr/bin/python3\nimport sys\nfrom pathlib import Path\n'
                           f'sys.path.insert(0, {str(Path(__file__).parent)!r})\n'
                           'from e2e_ssh import tee_ssh\n'
                           f'tee_ssh(Path({str(self.directory)!r}))\n')
        wrapper.chmod(0o700)
        self.log = (self.directory / 'client.log').open('wb')
        self.started = time.monotonic()
        self.process = subprocess.Popen([str(CLIENT_BINARY),
            mode, *([] if vp8 else ['--no-vp8']), *(['--glass'] if glass else []),
            *(['--resolution', resolution] if resolution else []), '--profile', CLIENT_PROFILE,
            '--control-file', str(self.control_path), '-F', str(config or harness.config),
            '--remote-command', harness.remote('serve-stdio'), '--ssh-program', str(wrapper), harness.destination],
            stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        harness.viewers.append(self)
        self.control = None
        end = time.monotonic() + 5
        while True:
            try:
                self.info = json.loads(self.control_path.read_text())
                break
            except (FileNotFoundError, json.JSONDecodeError):
                assert self.process.poll() is None, (self.directory / 'client.log').read_text()
                assert time.monotonic() < end, 'no control file'
                time.sleep(.01)

    def connect(self):
        self.control = Control(self.info)
        return self.control

    def snapshot(self, name):
        snapshot = self.control.request('snapshot')
        data = base64.b64decode(snapshot.pop('png'), validate=True)
        (self.directory / f'{name}.png').write_bytes(data)
        write_json(self.directory / f'{name}.json', snapshot)
        width, height, pixels = png_pixels(data)
        assert (width, height) == (snapshot['width'], snapshot['height'])
        canvas = replay(self.directory, snapshot['media_frames'], (width, height), snapshot['media_sequences'])
        assert canvas.pixel_format == ('RGB332' if CLIENT_PROFILE == 'low' else 'RGB565')
        assert pixels == canvas.desktop, f'{name}: snapshot differs from exact media replay'
        return canvas

    def spawns(self):
        return [json.loads(line) for line in (self.directory / 'spawns.jsonl').read_text().splitlines()]

    def lanes_ready(self):
        end = time.monotonic() + 15
        while True:
            lanes = self.control.request('lanes')
            if len(lanes['connected']) == 2:
                return lanes
            assert time.monotonic() < end, lanes
            time.sleep(.02)

    def close(self):
        if self.control and self.process.poll() is None:
            self.control.request('close', timeout=5)
            self.process.wait(timeout=5)
            assert self.process.returncode == 0
        if self.control:
            self.control.close()
            self.control = None
        stop_process(self.process)
        self.log.close()
        assert not self.control_path.exists(), 'control file survived exit'


class Harness:
    def __init__(self):
        self.account = selected()
        self.destination = self.account.destination
        self.runtime = self.account.runtime
        (ROOT / 'tmp').mkdir(exist_ok=True)
        self.directory = Path(tempfile.mkdtemp(prefix='r3-e2e-', dir=ROOT / 'tmp'))
        self.identity = Path(os.environ.get('RDEHOST_E2E_IDENTITY', str(Path.home() / '.ssh/id_ed25519'))).expanduser().resolve()
        self.viewers = []
        self.reference = None
        self.checks = []
        self.fixture_config = None
        self.original_config = None
        self.known_hosts = self.directory / 'known_hosts'
        keys = [p.read_text().split()[:2] for p in sorted(Path('/etc/ssh').glob('ssh_host_*_key.pub'))]
        assert keys, 'no sshd public keys available'
        self.known_hosts.write_text(''.join('localhost ' + ' '.join(k) + '\n' for k in keys))
        self.config = self.make_config('ssh_config', self.known_hosts)
        self.check_account()

    def check_account(self):
        uid = self.remote_python('print(os.getuid())')
        if uid != self.account.uid:
            raise RuntimeError(f'test destination {self.destination} must have UID {self.account.uid}, got {uid}')

    def make_config(self, name, hosts):
        def quote(path):
            return '"' + str(path).replace('\\', '\\\\').replace('"', '\\"') + '"'
        path = self.directory / name
        path.write_text('Host *\n'
                        f'  IdentityFile {quote(self.identity)}\n  IdentitiesOnly yes\n'
                        '  BatchMode yes\n  StrictHostKeyChecking yes\n  HostKeyAlias localhost\n'
                        f'  UserKnownHostsFile {quote(hosts)}\n  GlobalKnownHostsFile /dev/null\n'
                        '  UpdateHostKeys no\n  ConnectTimeout 15\n')
        path.chmod(0o600)
        return path

    def remote(self, *action):
        return shlex.join([str(HOST_BINARY), *action])

    def argv(self, command):
        return ['ssh', '-T', '-a', '-x', '-S', 'none', '-o', 'Compression=no', '-F', str(self.config), '--', self.destination, command]

    def ssh(self, command):
        return subprocess.run(self.argv(command), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=20)

    def status(self, missing=False):
        result = self.ssh(self.remote('status'))
        absent = f'{HOST_BINARY.name}: no desktop is running for this user; `{HOST_BINARY.name} start` starts one'
        if missing and result.returncode == 1 and result.stderr.startswith(absent):
            return None
        assert result.returncode == 0, result.stderr
        status = json.loads(result.stdout)
        if status['uid'] != self.account.uid:
            raise RuntimeError(f'refusing a desktop not owned by {self.account.name}')
        return status

    def record(self, name, **details):
        self.checks.append(dict(name=name, passed=True, **details))
        print('PASS', name, json.dumps(details), flush=True)

    def remote_python(self, code):
        code = ('import os,json,base64,time,sys\nfrom pathlib import Path\n'
                f'sys.path.insert(0, {str(ROOT / "server/rdehost/tests")!r})\n'
                'from test_accounts import current\n'
                'current()\n' + code)
        result = self.ssh(shlex.join(['python3', '-B', '-c', code]))
        if result.returncode != 0:
            raise RuntimeError(result.stderr)
        return json.loads(result.stdout)

    def stop_desktop(self):
        status = self.status(missing=True)
        if status is None:
            return
        assert not status['attached'], 'another test viewer attached; refusing to stop it'
        result = self.ssh(self.remote('stop'))
        assert result.returncode == 0, result.stderr
        self.remote_python("\nend=time.monotonic()+12\n"
            f"while Path({str(self.runtime / 'attach.sock')!r}).exists():\n"
            " assert time.monotonic()<end, 'test desktop did not finish stopping'\n"
            " time.sleep(.02)\nprint('null')")

    def prepare_gtk(self):
        self.original_config = self.remote_python(
            "p=Path.home()/'.config/rdehost/session.json'; "
            "print(json.dumps(dict(data=base64.b64encode(p.read_bytes()).decode(), "
            "mode=p.stat().st_mode&0o777) if p.exists() else None))")
        backup = self.directory / 'original-config.json'
        write_json(backup, self.original_config)
        backup.chmod(0o600)
        self.stop_desktop()
        config = dict(demo=False, width=1920, height=1080, server_max_bps=10000000,
                      autostart=[[str(ROOT/'server/build/gtk-eight')]])
        self.fixture_config = base64.b64encode((json.dumps(config)+'\n').encode()).decode()
        self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            "p.parent.mkdir(parents=True,exist_ok=True); "
            f"p.write_bytes(base64.b64decode({self.fixture_config!r})); p.chmod(0o600); print('null')")
        result = self.ssh('nice -n 19 taskset -c 4-7 '+self.remote('start'))
        assert result.returncode == 0, result.stderr
        end = time.monotonic()+15
        while True:
            windows = self.status()['scene']['windows']
            if sum(w['app_id'] == 'gtk-eight' for w in windows) == 2:
                break
            assert time.monotonic() < end, ('gtk-eight did not start', windows)
            time.sleep(.05)
        self.record('fixture-config', autostart=config['autostart'])

    def restore_config(self):
        if self.fixture_config is None:
            return
        self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            f"assert base64.b64encode(p.read_bytes()).decode()=={self.fixture_config!r}, "
            "'test config changed during the test'; print('null')")
        self.stop_desktop()
        self.remote_python("p=Path.home()/'.config/rdehost/session.json'; " +
            (f"p.write_bytes(base64.b64decode({self.original_config['data']!r})); "
             f"p.chmod({self.original_config['mode']}); " if self.original_config else 'p.unlink(); ') +
            "print('null')")
        self.fixture_config = None
        result = self.ssh('nice -n 19 taskset -c 4-7 '+self.remote('start'))
        assert result.returncode == 0, result.stderr
        restored = self.remote_python("p=Path.home()/'.config/rdehost/session.json'; "
            "print(json.dumps(dict(data=base64.b64encode(p.read_bytes()).decode(), "
            "mode=p.stat().st_mode&0o777) if p.exists() else None))")
        assert restored == self.original_config, 'test config restoration differed from backup'
        self.record('config-restored', uid=self.status()['uid'])

    def cleanup(self):
        errors = []
        for viewer in self.viewers:
            try:
                viewer.close()
            except Exception as error:
                errors.append(str(error))
                stop_process(viewer.process)
                if viewer.control:
                    viewer.control.close()
                viewer.log.close()
        if self.reference:
            self.reference.close()
        try:
            self.restore_config()
        except Exception as error:
            errors.append(str(error))
        if errors:
            raise RuntimeError('; '.join(errors))


class Terminal:
    """A maximized GTK 3 terminal, resizable unlike gtk-eight."""

    def __init__(self, harness):
        self.harness = harness
        self.title = f'rz-terminal-{os.getpid()}-{time.monotonic_ns()}'
        # With the environment the desktop gives its apps (cursor blink off, ...).
        pid = next(w['pid'] for w in harness.status()['scene']['windows'] if w['app_id'] == 'gtk-eight')
        started = harness.ssh(f"xargs -0 -a /proc/{pid}/environ sh -c 'exec env -i \"$@\" /usr/bin/setsid -f "
                              f"/usr/bin/xfce4-terminal --disable-server --maximize --hide-menubar --title={self.title} "
                              "</dev/null >/dev/null 2>&1' sh")
        assert started.returncode == 0, started.stderr

    def rect(self, status):
        return next((w['rect'] for w in status['scene']['windows'] if w['title'] == self.title), None)

    def follow(self, width, height, timeout=15):
        """Waits until the desktop has this size and the terminal fills the
        space above the taskbar, below the title bar the host draws for it."""
        end = time.monotonic() + timeout
        while True:
            status = self.harness.status()
            bar = next(w['rect'] for w in status['scene']['windows'] if w['app_id'] == 'shell:taskbar')
            rect = self.rect(status)
            if ((status['width'], status['height']) == (width, height) and rect and rect[1] > 0
                    and rect[0] == 0 and rect[2] == width and rect[1] + rect[3] == bar[1]):
                return status
            assert time.monotonic() < end, f'terminal did not follow {width}x{height}: {self.rect(status)}'
            time.sleep(.05)

    def close(self):
        # [r] keeps pkill from matching its own shell.
        self.harness.ssh(f"pkill -f -- '--title=[r]{self.title[1:]}'")
        end = time.monotonic() + 10
        while self.rect(self.harness.status()) is not None:
            assert time.monotonic() < end, 'terminal window remains'
            time.sleep(.05)


def persistence(status):
    return {key: status[key] for key in ('pid', 'session_id', 'app_pids')}


def developer_status():
    if os.getuid() != 1000:
        raise SystemExit('this harness only reads UID 1000 desktop metadata')
    # Read both namespaces without connecting to or starting the developer's desktop.
    desktops = []
    for runtime in ('rdhost-1000', 'rdehost-1000'):
        path = Path('/tmp') / runtime / 'session.json'
        if path.exists():
            value = json.loads(path.read_text())
            desktops.append((runtime, value))
    return dict(pid=[(r, v['pid']) for r, v in desktops],
                session_id=[(r, v['session_id']) for r, v in desktops],
                app_pids=[(r, v.get('app_pids', v.get('apps', []))) for r, v in desktops])


def denied(info, token, expected):
    try:
        connection = Control(info, token)
    except HandshakeError as error:
        assert error.status == expected, error
    else:
        connection.close()
        raise AssertionError(f'expected HTTP {expected}')


def check_listener(viewer):
    port = urlsplit(viewer.info['url']).port
    inodes = set()
    for fd in Path(f'/proc/{viewer.process.pid}/fd').iterdir():
        try:
            link = fd.readlink().as_posix()
        except FileNotFoundError:
            continue
        if link.startswith('socket:['):
            inodes.add(link[8:-1])
    listeners = []
    for filename in ('tcp', 'tcp6'):
        for line in Path(f'/proc/net/{filename}').read_text().splitlines()[1:]:
            fields = line.split()
            if fields[3] == '0A' and fields[9] in inodes:
                listeners.append((filename, fields[1]))
    assert listeners == [('tcp', f'0100007F:{port:04X}')], listeners


def window_bytes(canvas, rect):
    matches = [w for w in canvas.windows.values() if [w['x'], w['y'], w['w'], w['h']] == rect]
    assert len(matches) == 1, rect
    return bytes(matches[0]['bgra'])


def check_resize(harness, viewer, control):
    """resize-v1 through control: DESKTOP keeps the replay exact, and a
    maximized terminal follows. Measures 1280x720 to 1920x1080."""
    original = (harness.status()['width'], harness.status()['height'])
    terminal = Terminal(harness)
    try:
        terminal.follow(*original)
        control.request('desktop_size', width=1280, height=720)
        terminal.follow(1280, 720)
        control.request('wait', idle_ms=2000)
        viewer.snapshot('resized-1280x720')
        before = control.request('status')
        start = time.monotonic()
        control.request('desktop_size', width=1920, height=1080)
        last = (start, before['media_frames'], before['bytes_received'])
        while time.monotonic() - last[0] < 2:
            assert time.monotonic() - start < 30, 'no idle after the resize'
            status = control.request('status')
            if status['media_frames'] != last[1]:
                last = (time.monotonic(), status['media_frames'], status['bytes_received'])
            time.sleep(.005)
        terminal.follow(1920, 1080)
        assert (status['width'], status['height']) == (1920, 1080), status
        viewer.snapshot('resized-1920x1080')
        harness.record('resize', final_frame_ms=round((last[0] - start) * 1000, 1),
                       bytes_received=last[2] - before['bytes_received'], media_frames=last[1] - before['media_frames'])
    finally:
        terminal.close()
    control.request('desktop_size', width=original[0], height=original[1])
    end = time.monotonic() + 10
    while (harness.status()['width'], harness.status()['height']) != original:
        assert time.monotonic() < end, 'desktop size not restored'
        time.sleep(.05)


def check_glass(harness):
    """Built-in windows on glass: the host paints them with alpha, and the
    client frosts what is behind them as the reference does."""
    for app in ('files', 'notepad'):
        started = harness.ssh(harness.remote('launch', f'builtin:{app}'))
        assert started.returncode == 0, started.stderr
    viewer = Viewer(harness, 'glass', glass=True)
    control = viewer.connect()
    control.request('wait', media_frames=1)
    control.request('wait', idle_ms=2000)
    windows = viewer.snapshot('glass').windows.values()
    materials = [w['glass'] for w in windows]
    assert materials.count('light') >= 2 and materials.count('dark') >= 1, materials
    harness.record('glass', windows=len(windows), materials=materials,
                   bytes_received=control.request('status')['bytes_received'])
    viewer.close()


def run(harness):
    preflight = harness.status(missing=True)
    assert preflight is None or not preflight['attached'], 'test desktop already has a viewer; refusing takeover'
    write_json(harness.directory / f'{harness.account.name}-before.json', preflight)
    harness.record('preflight', desktop_present=preflight is not None)
    harness.prepare_gtk()

    viewer = Viewer(harness, 'viewer')
    assert stat.S_IMODE(viewer.control_path.stat().st_mode) == 0o600
    assert viewer.info['pid'] == viewer.process.pid
    assert len(viewer.info['token']) == 64 and all(c in '0123456789abcdef' for c in viewer.info['token'])
    check_listener(viewer)
    denied(viewer.info, None, 401)
    denied(viewer.info, 'wrong', 401)
    token = viewer.info['token']
    denied(viewer.info, ('1' if token[0] == '0' else '0') + token[1:], 401)
    denied(dict(viewer.info, url=viewer.info['url'] + 'x'), token, 401)
    control = viewer.connect()
    denied(viewer.info, viewer.info['token'], 409)
    control.request('wait', media_frames=1)
    first_frame_ms = (time.monotonic() - viewer.started) * 1000
    control.request('wait', idle_ms=2000)
    idle_ms = (time.monotonic() - viewer.started) * 1000
    status = control.request('status')
    viewer.snapshot('attached')
    check_xterm(harness, viewer)
    baseline = harness.status()
    assert baseline['attached'] and baseline['app_pids']
    write_json(harness.directory / f'{harness.account.name}-baseline.json', baseline)
    harness.record('attach', first_frame_ms=round(first_frame_ms, 2), idle_ms=round(idle_ms, 2),
                   bytes_received=status['bytes_received'], media_frames=status['media_frames'])
    lanes = viewer.lanes_ready()
    assert len(viewer.spawns()) == 3, viewer.spawns()
    host_lanes = harness.status()['lanes']
    assert set(lanes['connected']) == {host_lanes['active'], host_lanes['spare']}, (lanes, host_lanes)
    harness.record('lanes', client=lanes, host=host_lanes, ssh_connections=3)

    metrics_result = harness.ssh(shlex.join(['cat', str(harness.runtime / 'gtk-metrics.json')]))
    assert metrics_result.returncode == 0, metrics_result.stderr
    metrics = json.loads(metrics_result.stdout)
    assert metrics['cursor_blink'] is False
    window = next(w for w in baseline['scene']['windows'] if w['title'] == 'Session properties')
    rect = window['rect']
    x, y = rect[:2]
    def click(px, py):
        for pressed in (True, False):
            control.request('pointer', x=px, y=py, button=272, pressed=pressed)
    click(x + 100, y + 12)
    ex, ey, _ew, eh = metrics['entry']
    click(x + ex + 10, y + ey + eh // 2)
    control.request('key', key=29, pressed=True)
    for pressed in (True, False):
        control.request('key', key=30, pressed=pressed)
    control.request('key', key=29, pressed=False)
    for pressed in (True, False):
        control.request('key', key=14, pressed=pressed)
    control.request('wait', idle_ms=2000)
    before = viewer.snapshot('before-x')
    before_count = control.request('status')['media_frames']
    control.request('type', text='x')
    control.request('wait', media_frames=before_count + 1)
    control.request('wait', idle_ms=2000)
    typed = viewer.snapshot('typed-x')
    assert window_bytes(before, rect) != window_bytes(typed, rect), 'typing did not change the window'
    control.request('key', key=29, pressed=True)
    for key in (30, 46):
        for pressed in (True, False):
            control.request('key', key=key, pressed=pressed)
    control.request('key', key=29, pressed=False)
    control.request('wait', idle_ms=2000)
    copied = control.request('clipboard_get')['text']
    assert copied == 'x', f'type x produced {copied!r}'
    for pressed in (True, False):
        control.request('key', key=106, pressed=pressed)
    typed_count = control.request('status')['media_frames']
    for pressed in (True, False):
        control.request('key', key=14, pressed=pressed)
    control.request('wait', media_frames=typed_count + 1)
    control.request('wait', idle_ms=2000)
    restored = viewer.snapshot('backspace')
    assert window_bytes(restored, rect) == window_bytes(before, rect), 'BackSpace did not restore exact window pixels'
    harness.record('input', copied_text=copied, restored_sha256=hashlib.sha256(window_bytes(restored, rect)).hexdigest())
    check_resize(harness, viewer, control)
    check_native_input(harness, viewer)

    control.request('wait', idle_ms=2000)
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
    end = time.monotonic() + 3
    while time.monotonic() < end:
        reference.pump(.02)
        assert not reference.closed
    assert viewer.spawns() == spawns, 'unexpected reconnect'
    assert viewer.process.poll() is None, 'headless client exited before close'
    takeover = harness.status()
    assert takeover['attached'] and takeover['generation'] == welcome['generation']
    harness.record('takeover', reason=closed['reason'], reconnects=0)
    assert persistence(takeover) == persistence(baseline)

    # An unrelated random public key is enough; no private test key is needed.
    key_type = b'ssh-ed25519'
    wrong_blob = struct.pack('!I', len(key_type)) + key_type + struct.pack('!I', 32) + os.urandom(32)
    wrong_hosts = harness.directory / 'wrong_known_hosts'
    wrong_hosts.write_text('localhost ssh-ed25519 ' + base64.b64encode(wrong_blob).decode() + '\n')
    bad = Viewer(harness, 'wrong-key', harness.make_config('wrong_ssh_config', wrong_hosts))
    bad_control = bad.connect()
    end = time.monotonic() + 15
    while True:
        reference.pump(.01)
        failed = bad_control.request('status')
        if failed['state'] == 'closed' and 'Host key verification failed' in failed['ssh_log']:
            break
        assert time.monotonic() < end, failed
        time.sleep(.01)
    after_bad_key = harness.status()
    assert after_bad_key['generation'] == takeover['generation'] and after_bad_key['attached']
    assert persistence(after_bad_key) == persistence(baseline)
    harness.record('host_key', generation=after_bad_key['generation'], reason=failed['reason'])
    write_json(harness.directory / 'wrong-key-status.json', failed)
    bad.close()
    viewer.close()
    harness.record('control_security', missing_token=401, wrong_token=401, second_connection=409,
                   mode='0600', bind='127.0.0.1', files_removed=True)
    reference.close()
    end = time.monotonic() + 5
    while True:
        final = harness.status()
        if not final['attached']:
            break
        assert time.monotonic() < end, 'reference did not detach'
        time.sleep(.05)
    assert persistence(final) == persistence(baseline)
    write_json(harness.directory / f'{harness.account.name}-after.json', final)
    harness.record('persistence', **persistence(final))
    check_glass(harness)


def main():
    def terminated(signum, _frame):
        raise SystemExit(128+signum)
    signal.signal(signal.SIGTERM, terminated)
    harness = Harness()
    print('Evidence:', harness.directory, flush=True)
    before = developer_status()
    write_json(harness.directory / 'developer-before.json', before)
    passed = False
    try:
        run(harness)
        passed = True
    except BaseException:
        traceback.print_exc()
    finally:
        try:
            harness.cleanup()
            after = developer_status()
            write_json(harness.directory / 'developer-after.json', after)
            assert (before['pid'], before['session_id']) == (after['pid'], after['session_id']), 'Developer desktop changed'
            for viewer in harness.viewers:
                for entry in viewer.spawns():
                    for key in ('ssh_pid', 'wrapper_pid'):
                        assert not Path(f'/proc/{entry[key]}').exists(), f'test process remains: {entry}'
        except BaseException:
            traceback.print_exc()
            passed = False
        write_json(harness.directory / 'summary.json', dict(passed=passed, checks=harness.checks,
            timing='process spawn to first applied media and to 2000 ms idle; bytes are RDH1, not SSH/IP',
            developer=dict(pid=before['pid'], session_id=before['session_id'])))
    return 0 if passed else 1


if __name__ == '__main__':
    sys.exit(main())
