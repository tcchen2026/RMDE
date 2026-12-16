# SPDX-License-Identifier: Apache-2.0
"""Snapshot takeover checks against the Rust host and headless Rust client."""
import json
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
import xml.etree.ElementTree as ET

from PIL import Image

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'server/tests'))
from reference.client import RemoteClient
from reference import scene_wire as SW
from test_support import scratch

HOST = ROOT / 'server/rdehost/target/release/rdehost'


class Snapshot(unittest.TestCase):
    def test_snapshot_requires_force_only_for_an_attached_viewer(self):
        directory = tempfile.mkdtemp(prefix='h1b-snapshot-', dir=scratch())
        runtime = Path(directory)
        config = runtime / 'config.json'
        config.write_text(json.dumps(dict(demo=False, width=640, height=480)))
        config.chmod(0o600)
        options = ['--runtime', directory]
        client = None
        with (runtime / 'daemon.log').open('wb') as log:
            host = subprocess.Popen([str(HOST), 'daemon', *options, '--config', str(config)],
                stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            try:
                end = time.monotonic() + 5
                while not (runtime / 'attach.sock').exists():
                    self.assertIsNone(host.poll(), (runtime / 'daemon.log').read_text())
                    self.assertLess(time.monotonic(), end)
                    time.sleep(.02)

                def status():
                    return json.loads(subprocess.check_output([str(HOST), 'status', *options], timeout=5))

                client = RemoteClient.process([str(HOST), 'serve-stdio', *options])
                client.hello()
                client.until(lambda: client.seq > 0, 5)
                before = status()
                output = runtime / 'snapshot.png'
                snapshot = [sys.executable, '-B', str(ROOT / 'server/tools/snapshot.py'),
                            *options, '--output', str(output)]
                result = subprocess.run(snapshot, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn('use --force', result.stderr)
                self.assertFalse(output.exists())
                after = status()
                for key in ('pid', 'session_id', 'generation', 'attached'):
                    self.assertEqual(before[key], after[key])
                client.state()

                result = subprocess.run([*snapshot, '--force'], capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                client.until(lambda: client.closed, 3)
                after = status()
                self.assertEqual(after['generation'], before['generation'] + 1)
                self.assertFalse(after['attached'])
                self.assertEqual(after['pid'], before['pid'])
                self.assertEqual(after['session_id'], before['session_id'])
                self.assertTrue(output.read_bytes().startswith(b'\x89PNG\r\n\x1a\n'))
                result = subprocess.run(snapshot, capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertFalse(status()['attached'])
            finally:
                if client:
                    client.close()
                    client.process_handle.stdout.close()
                    client.process_handle.stderr.close()
                stopped = subprocess.run([str(HOST), 'stop', *options], capture_output=True, timeout=12)
                try:
                    host.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    host.kill()
                    host.wait()
                    raise
                self.assertEqual(stopped.returncode, 0, stopped.stderr)


class Fonts(unittest.TestCase):
    def test_gtk_cjk_matches_original_fonts_without_system_fonts(self):
        reference = None
        for kind in ('reference', 'generic'):
            runtime = Path(tempfile.mkdtemp(prefix='n5-cjk-'+kind+'-', dir=scratch()))
            config = runtime/'config.json'
            # Leave room for the host's initial 800x600 window and its position.
            config.write_text(json.dumps(dict(demo=False, width=1024, height=768,
                                             text_antialias=False, autostart=[])))
            config.chmod(0o600)
            options = ['--runtime', str(runtime), '--config', str(config)]
            client = None
            with (runtime/'daemon.log').open('wb') as log:
                host = subprocess.Popen([str(HOST), 'daemon', *options],
                                        stdin=subprocess.DEVNULL, stdout=log, stderr=log)
                try:
                    end = time.monotonic()+10
                    while not all((runtime/name).exists() for name in ('attach.sock', 'fonts.conf')):
                        self.assertIsNone(host.poll(), (runtime/'daemon.log').read_text())
                        self.assertLess(time.monotonic(), end)
                        time.sleep(.02)
                    client = RemoteClient.process([str(HOST), 'serve-stdio', *options])
                    client.hello(max_bps=1000000, credit_bytes=65536)
                    # Attachment applies profile defaults before the isolated font config.
                    fonts = (runtime/'reference-fonts' if kind == 'reference'
                             else runtime/'home/.cache/rdehost/fonts').resolve()
                    if kind == 'reference':
                        # Only the two built files: build/fonts may hold others.
                        fonts.mkdir(exist_ok=True)
                        for name in ('vibeoffice-mono.ttf', 'vibeoffice-mono-cjk.ttf'):
                            shutil.copyfile(ROOT/'build/fonts'/name, fonts/name)
                    fc = runtime/'fonts.conf'
                    tree = ET.fromstring(fc.read_text())
                    for include in tree.findall('include'):
                        tree.remove(include)
                    tree.find('dir').text = str(fonts)
                    font_config = ET.tostring(tree, encoding='unicode')
                    fc.write_text(font_config)
                    env = dict(os.environ, FONTCONFIG_FILE=str(fc), HOME=str(runtime/'home'))
                    listed = subprocess.check_output(['fc-list', '-f', '%{file}\n'], env=env, text=True)
                    files = set(listed.splitlines())
                    self.assertEqual(len(files), 2, listed)
                    self.assertTrue(all(Path(p).parent == fonts for p in files), listed)
                    matched = subprocess.check_output(['fc-match', '-f', '%{file}',
                                                       'monospace:charset=4e2d'], env=env, text=True)
                    self.assertEqual(Path(matched), fonts/'vibeoffice-mono-cjk.ttf')
                    charset = subprocess.check_output(['fc-query', '-f', '%{charset}', matched],
                                                      env=env, text=True)
                    ranges = [tuple(int(n, 16) for n in item.split('-')) for item in charset.split()]
                    for character in '中文测试':
                        self.assertTrue(any(r[0] <= ord(character) <= r[-1] for r in ranges), character)

                    subprocess.run([str(HOST), 'launch', *options,
                                    str(ROOT/'server/build/gtk-churn'), 'cjk', kind],
                                   check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10)
                    window = None
                    end = time.monotonic()+15
                    while window is None:
                        client.pump(.05)
                        status = json.loads(subprocess.check_output([str(HOST), 'status', *options], timeout=5))
                        target = next((w for w in status['scene']['windows'] if w['title'] == 'N5 CJK'), None)
                        if target and client.canvas:
                            window = next((w for w in client.canvas.windows.values()
                                           if [w['x'], w['y'], w['w'], w['h']] == target['rect']
                                           and len(w['seen']) == ((w['w']+SW.TW-1)//SW.TW)*((w['h']+SW.TH-1)//SW.TH)), None)
                        self.assertFalse(client.closed, client.reason)
                        self.assertLess(time.monotonic(), end, dict(target=target,
                            windows=[dict(rect=[w['x'], w['y'], w['w'], w['h']], seen=len(w['seen']))
                                     for w in client.canvas.windows.values()] if client.canvas else []))
                    pixels = bytes(window['bgra'])
                    self.assertEqual(fc.read_text(), font_config)
                    self.assertGreater(len(set(pixels[i:i+4] for i in range(0, len(pixels), 4))), 1)
                    Image.frombytes('RGBA', (window['w'], window['h']), pixels, 'raw', 'BGRA').save(runtime/'cjk.png')
                    (runtime/'cjk.json').write_text(json.dumps(dict(fonts=sorted(files),
                        pixel_sha256=hashlib.sha256(pixels).hexdigest(), width=window['w'], height=window['h']), indent=2)+'\n')
                    if kind == 'reference':
                        reference = pixels
                    else:
                        self.assertEqual(pixels, reference)
                finally:
                    if client:
                        client.close()
                        client.process_handle.stdout.close()
                        client.process_handle.stderr.close()
                    stopped = subprocess.run([str(HOST), 'stop', *options], capture_output=True, timeout=12)
                    try:
                        host.wait(timeout=12)
                    except subprocess.TimeoutExpired:
                        host.kill()
                        host.wait()
                        raise
                    self.assertEqual(stopped.returncode, 0, stopped.stderr)

if __name__ == "__main__":
    unittest.main()
