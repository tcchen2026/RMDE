# SPDX-License-Identifier: Apache-2.0
"""Runner guards, including optimized Python and scoped scratch removal."""
import os
import contextlib
import io
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import bear_tests
from test_support import scratch


class RunnerGuards(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix='runner-guards-', dir=scratch()))
        self.addCleanup(shutil.rmtree, self.root)
        self.enterContext(patch.dict(os.environ))
        self.enterContext(patch.object(bear_tests, 'ROOT', self.root))
        (self.root / 'tmp').mkdir()

    def fuse_child(self):
        account = bear_tests.current()
        proc = self.root / 'proc'
        child, parent = proc / '200', proc / '100'
        child.mkdir(parents=True)
        parent.mkdir()
        target = str(self.root / 'runtime/xdg/doc')
        parent_args = ['fusermount3', '--unmount', '--quiet', '--lazy', '--', target]
        (child / 'status').write_text('PPid: 100\n')
        (child / 'loginuid').write_text(str(account.uid))
        (child / 'cmdline').write_bytes(('\0'.join(['/bin/umount', '--no-canonicalize', '-i', '--fake', target]) + '\0').encode())
        (parent / 'status').write_text(f'Name: fusermount3\nUid: {account.uid} 0 0 0\n')
        (parent / 'cmdline').write_bytes(('\0'.join(parent_args) + '\0').encode())
        os.environ['RDEHOST_TEST_TMP'] = str(self.root)
        return child, parent, account

    def test_portal_cleanup_child_requires_the_test_accounts_parent_and_scratch(self):
        child, parent, account = self.fuse_child()
        accepts = lambda: bear_tests.fuse_portal_child(child, account, 'umount', ['0'] * 4)
        self.assertTrue(accepts())
        for path, bad in [(child / 'loginuid', b'1000'),
                          (parent / 'status', b'Name: fusermount3\nUid: 1000 0 0 0\n'),
                          (parent / 'status', b'Name: unrelated\nUid: 0 0 0 0\n'),
                          (child / 'cmdline', b'/bin/umount\0--all\0'),
                          (child / 'status', b'PPid: 999\n'),
                          (parent / 'cmdline', b'fusermount3\0--unmount\0--quiet\0--lazy\0--\0/tmp/rdehost-1000/xdg/doc\0')]:
            original = path.read_bytes()
            with self.subTest(path=path.name, bad=bad):
                path.write_bytes(bad)
                self.assertFalse(accepts())
            path.write_bytes(original)
        self.assertFalse(bear_tests.fuse_portal_child(child, account, 'rdehost', ['0'] * 4))
        self.assertFalse(bear_tests.fuse_portal_child(child, account, 'umount', ['1000'] * 4))
        (child / 'cmdline').write_bytes((parent / 'cmdline').read_bytes())
        self.assertTrue(bear_tests.fuse_portal_child(child, account, 'fusermount3', ['0'] * 4))
        os.environ['RDEHOST_TEST_TMP'] = str(self.root / 'other-run')
        self.assertFalse(bear_tests.fuse_portal_child(child, account, 'fusermount3', ['0'] * 4))

    def test_portal_setup_accepts_only_the_fake_record_for_this_run(self):
        child, parent, account = self.fuse_child()
        target = self.root / 'runtime/xdg/doc'
        options = 'rw,nosuid,nodev,fsname=portal,auto_unmount,subtype=portal'
        mount = ['/bin/mount', '--no-canonicalize', '-i', '-f', '-t', 'fuse.portal',
                 '-o', f'rw,nosuid,nodev,user={account.name}', 'portal']

        def accepts(args=mount, path=target, opts=options):
            for process, argv in [(parent, ['fusermount3', '-o', opts, '--']), (child, args)]:
                (process / 'cmdline').write_bytes(('\0'.join([*argv, str(path)]) + '\0').encode())
            return bear_tests.fuse_portal_child(child, account, 'mount', ['0'] * 4)

        self.assertTrue(accepts())
        self.assertFalse(accepts([arg for arg in mount if arg != '-f']))
        self.assertFalse(accepts(mount[:7] + ['rw,nosuid,nodev,user=other', 'portal']))
        self.assertFalse(accepts(opts=options + ',allow_other'))
        self.assertFalse(accepts(path=self.root.parent / 'xdg/doc'))
        self.assertFalse(accepts(path=target.parent / 'other'))
        self.assertFalse(accepts(path=self.root / 'other/../runtime/xdg/doc'))
        (child / 'loginuid').write_text('1000')
        self.assertFalse(accepts())

    def run_path(self, name='bt-run'):
        path = self.root / 'tmp' / name / 'r'
        path.mkdir(parents=True, mode=0o700)
        return path

    def test_exited_helper_is_not_a_live_account_violation(self):
        child, parent, account = self.fuse_child()
        (child / 'status').write_text('Name: umount\nUid: 0 0 0 0\nPPid: 100\n')
        (child / 'cmdline').write_bytes(b'/bin/umount\0--all\0')
        real_path = Path
        with patch.object(bear_tests, 'Path', side_effect=lambda value:
                          child if value == '/proc/200' else real_path(value)):
            # The process exited after its status was read, before stat.
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bear_tests.processes(200, account), {})
                (child / 'stat').write_text(Path('/proc/self/stat').read_text())
                with self.assertRaisesRegex(RuntimeError, 'non-.* test process'):
                    bear_tests.processes(200, account)

    def test_cleanup_removes_only_the_run_and_does_not_follow_contents(self):
        path = self.run_path()
        outside = self.root / 'keep.log'
        outside.write_text('keep')
        (path / 'link').symlink_to(outside)
        (path / 'test.log').write_text('collected')
        bear_tests.cleanup(path)
        self.assertFalse(path.exists())
        self.assertTrue(path.parent.is_dir())
        self.assertEqual(outside.read_text(), 'keep')

    def test_cleanup_rejects_other_paths_and_symlinked_parents(self):
        path = self.run_path()
        other = self.run_path('other')
        alias = self.root / 'tmp' / 'bt-alias'
        alias.symlink_to(path.parent, target_is_directory=True)
        for rejected in (path.parent, other, alias / 'r', path / 'child'):
            with self.subTest(path=rejected), self.assertRaises(SystemExit):
                bear_tests.cleanup(rejected)
        self.assertTrue(path.is_dir())
        self.assertTrue(other.is_dir())

    def test_cleanup_requires_private_scratch_and_rejects_a_symlink(self):
        path = self.run_path()
        path.chmod(0o755)
        with self.assertRaises(RuntimeError):
            bear_tests.cleanup(path)
        path.rmdir()
        outside = self.root / 'runtime'
        outside.mkdir()
        path.symlink_to(outside, target_is_directory=True)
        with self.assertRaises(SystemExit):
            bear_tests.cleanup(path)
        self.assertTrue(outside.is_dir())

if __name__ == '__main__':
    unittest.main()
