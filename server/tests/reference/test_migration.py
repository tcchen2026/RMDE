# SPDX-License-Identifier: Apache-2.0
"""Migration guards use temporary sockets, never the current UID's desktop."""
from contextlib import contextmanager
import importlib.util
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch
from reference import wire as W

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / 'server/tools/stop_python_host.py'


@contextmanager
def desktop(runtime, backend='wayland-shim', silent=False):
    requests, errors, stopped = [], [], threading.Event()
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(runtime / 'attach.sock'))
        listener.listen(1)
        listener.settimeout(.05)

        def serve():
            try:
                while not stopped.is_set():
                    try:
                        connection, _ = listener.accept()
                    except TimeoutError:
                        continue
                    with connection:
                        connection.settimeout(2)
                        parser, messages = W.Parser(), []
                        while not messages:
                            data = connection.recv(4096)
                            if not data:
                                raise EOFError('management request was not sent')
                            messages.extend(parser.feed(data))
                        kind, seq, payload = messages[0]
                        assert (kind, seq) == (W.HELLO, 0)
                        request = W.obj(payload)
                        assert request['version'] == 1
                        requests.append(request['action'])
                        if silent:
                            stopped.wait(7)
                            continue
                        reply = {'backend': backend} if request['action'] == 'status' else {'stopping': True}
                        for byte in W.message(W.REPLY, reply):
                            connection.sendall(bytes([byte]))
            except BaseException as error:
                errors.append(error)

        thread = threading.Thread(target=serve)
        thread.start()
        try:
            yield requests
        finally:
            stopped.set()
            thread.join(timeout=8)
            assert not thread.is_alive(), 'management stand-in did not exit'
            if errors:
                raise errors[0]


class Migration(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix='h1b-migration-', dir=ROOT / 'tmp')
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name)

    def run_script(self, *args, runtime=None):
        return subprocess.run([sys.executable, '-B', str(SCRIPT), '--runtime', str(runtime or self.path),
                               *args], capture_output=True, text=True, timeout=8)

    def refused(self, result, message):
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(len(result.stderr.splitlines()), 1, result.stderr)
        self.assertIn(message, result.stderr)

    def test_stop_checks_both_python_backends_and_reads_fragmented_replies(self):
        for backend in ('wayland-shim', 'shim+x11-core-experimental'):
            with self.subTest(backend=backend), desktop(self.path, backend) as requests:
                result = self.run_script()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout), {'stopping': True})
                self.assertEqual(requests, ['status', 'stop'])
            (self.path / 'attach.sock').unlink()

    def test_other_backends_are_never_stopped(self):
        for backend in ('smithay-shm', 'python', None):
            with self.subTest(backend=backend), desktop(self.path, backend) as requests:
                self.refused(self.run_script(), 'refusing to stop backend')
                self.assertEqual(requests, ['status'])
            (self.path / 'attach.sock').unlink()

    def test_check_refuses_without_stopping(self):
        with desktop(self.path) as requests:
            self.refused(self.run_script('--check'), 'make stop-python')
            self.assertEqual(requests, ['status'])

    def test_missing_and_refused_sockets_have_one_line_errors_and_allow_check(self):
        for runtime in (self.path / 'missing', self.path):
            self.refused(self.run_script(runtime=runtime), 'socket is missing')
            self.assertEqual(self.run_script('--check', runtime=runtime).returncode, 0)
        with socket.socket(socket.AF_UNIX) as stale:
            stale.bind(str(self.path / 'attach.sock'))
        self.refused(self.run_script(), 'connection refused')
        self.assertEqual(self.run_script('--check').returncode, 0)

    def test_stalled_host_times_out_without_a_stop(self):
        for args in ((), ('--check',)):
            with self.subTest(args=args), desktop(self.path, silent=True) as requests:
                self.refused(self.run_script(*args), 'request timed out')
                self.assertEqual(requests, ['status'])
            (self.path / 'attach.sock').unlink()

    def test_unsafe_directories_are_rejected_before_connecting(self):
        alias = self.path / 'alias'
        alias.symlink_to(self.path, target_is_directory=True)
        file = self.path / 'file'
        file.touch()
        with desktop(self.path) as requests:
            for runtime in (alias, file):
                for args in ((), ('--check',)):
                    self.refused(self.run_script(*args, runtime=runtime), 'unsafe runtime directory')
            self.path.chmod(0o750)
            self.refused(self.run_script(), 'unsafe runtime directory')
            self.path.chmod(0o700)
            self.assertEqual(requests, [])

    def test_directory_owner_is_checked_before_connecting(self):
        spec = importlib.util.spec_from_file_location('stop_python_host', SCRIPT)
        migration = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(migration)
        with patch.object(migration.os, 'getuid', return_value=os.getuid() + 1):
            with self.assertRaisesRegex(ValueError, 'unsafe runtime directory'):
                migration.request(self.path, 'status')

    def test_make_launchers_check_before_starting_and_pass_snapshot_force(self):
        marker = self.path / 'launched'
        wrapper = self.path / 'runner'
        wrapper.write_text(f'''#!{sys.executable}
import os, sys
from pathlib import Path
if sys.argv[1:] == ['-B', 'server/tools/stop_python_host.py', '--check']:
    os.execv(sys.executable, [sys.executable, *sys.argv[1:], '--runtime', {str(self.path)!r}])
Path({str(marker)!r}).write_text(repr(sys.argv[1:]))
''')
        wrapper.chmod(0o700)
        overrides = self.path / 'Makefile'
        overrides.write_text('host-build client-payload client-build test-tools:\n\t@:\n')
        command = ['make', '-s', '-f', str(ROOT / 'Makefile'), '-f', str(overrides),
                   f'PYTHON={wrapper}', f'RDEHOST={wrapper}', f'RDECLIENT={wrapper}',
                   'SNAPSHOT_ARGS=--force']
        with desktop(self.path) as requests:
            for target in ('start', 'view', 'snapshot'):
                result = subprocess.run([*command, target], cwd=ROOT, capture_output=True, text=True, timeout=8)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('make stop-python', result.stderr)
                self.assertFalse(marker.exists(), target)
            self.assertEqual(requests, ['status'] * 3)
        (self.path / 'attach.sock').unlink()
        for target in ('start', 'view', 'snapshot'):
            result = subprocess.run([*command, target], cwd=ROOT, capture_output=True, text=True, timeout=8)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(marker.exists(), target)
            if target == 'snapshot':
                self.assertIn('--force', marker.read_text())
            marker.unlink()
