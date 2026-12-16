# SPDX-License-Identifier: Apache-2.0
"""Local account-guard tests: simulated identities, no SSH or desktops."""
from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import shlex
import stat
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import bear_tests
import test_accounts
from test_accounts import ACCOUNTS, current, selected
from test_support import scratch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'clients/desktop/tests'))
from e2e_ssh import Harness
import experience_fixture


class AccountGuards(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=ROOT / 'tmp')))
        self.enterContext(patch.dict(os.environ, RDEHOST_E2E_DEST='bear2@localhost'))
        self.enterContext(patch('subprocess.Popen', side_effect=AssertionError('unexpected process')))

    def harness(self, account):
        harness = object.__new__(Harness)
        harness.account = account
        harness.destination = account.destination
        harness.runtime = account.runtime
        harness.config = self.root / 'ssh'
        return harness

    def identities(self, real, effective):
        self.enterContext(patch('os.getuid', return_value=real))
        self.enterContext(patch('os.geteuid', return_value=effective))

    def test_one_list_and_the_default(self):
        self.assertEqual({a.name: a.uid for a in ACCOUNTS.values()}, {'bear': 1001, 'bear2': 1002})
        os.environ.pop('RDEHOST_E2E_DEST')
        self.assertEqual(selected(), ACCOUNTS['bear'])

    def test_each_account_requires_both_matching_uids(self):
        for destination in ('bear@localhost', 'bear2@localhost', 'developer@localhost', ''):
            for real in (0, 1000, 1001, 1002, 1003):
                for effective in (0, 1000, 1001, 1002, 1003):
                    with self.subTest(destination=destination, real=real, effective=effective), \
                         patch.dict(os.environ, RDEHOST_E2E_DEST=destination), \
                         patch('os.getuid', return_value=real), patch('os.geteuid', return_value=effective):
                        if real == effective and real in (1001, 1002):
                            self.assertEqual(current().uid, real)
                        else:
                            with self.assertRaises(RuntimeError):
                                current()

    def test_python_parser_rejects_a_malformed_line_after_a_valid_account(self):
        for line in ('bear 1001', 'RDEHOST_TEST_ACCOUNT(bear, 1001', 'RDEHOST_TEST_ACCOUNT(, 1001)',
                     'RDEHOST_TEST_ACCOUNT(Bear, 1001)', 'RDEHOST_TEST_ACCOUNT(bear, -1)',
                     'RDEHOST_TEST_ACCOUNT(bear, 1001x)', 'RDEHOST_TEST_ACCOUNT(bear, 1001) extra'):
            source = 'RDEHOST_TEST_ACCOUNT(bear, 1001)\n' + line + '\n'
            with self.subTest(line=line), patch.object(Path, 'read_text', return_value=source), \
                 self.assertRaises(RuntimeError):
                test_accounts._accounts()

    def test_invalid_destinations_fail_before_ssh_or_scratch(self):
        with patch('e2e_ssh.ROOT', self.root), patch.object(Harness, 'ssh') as ssh:
            for destination in ('', 'localhost', 'developer@localhost', 'root@localhost', '1001@localhost',
                                'bear@elsewhere', 'bear2@localhost.evil', 'bear2@localhost\n', '-l bear'):
                with self.subTest(destination=destination), \
                     patch.dict(os.environ, RDEHOST_E2E_DEST=destination), self.assertRaises(RuntimeError):
                    Harness()
            ssh.assert_not_called()
        self.assertEqual(list(self.root.iterdir()), [])

    def test_remote_runtime_uses_its_uid_without_environment_plumbing(self):
        for account in ACCOUNTS.values():
            harness = self.harness(account)
            with patch.dict(os.environ, RDEHOST_E2E_DEST='developer@localhost'), \
                 patch('os.getuid', return_value=account.uid), patch('os.geteuid', return_value=account.uid):
                self.assertEqual(experience_fixture.runtime(), account.runtime / 'r4')
            self.assertEqual(harness.runtime, Path(f'/tmp/rdehost-{account.uid}'))
            command = "printf '%s\\n' 'literal; command'"
            argv = harness.argv(command)
            self.assertEqual(argv[-2], account.destination)
            self.assertEqual(argv[-1], command)
            self.assertEqual(shlex.split(harness.remote('serve-stdio'))[-1], 'serve-stdio')
            self.assertNotIn('RDEHOST_E2E_DEST', harness.remote('serve-stdio'))

    def test_remote_python_checks_real_and_effective_uids_before_the_body(self):
        for account in ACCOUNTS.values():
            harness = self.harness(account)
            for real, effective in ((0, 0), (1000, 1000), (1001, 1002), (1002, 1001), (1001, 1001), (1002, 1002)):
                def ssh(command):
                    output = io.StringIO()
                    with patch('os.getuid', return_value=real), patch('os.geteuid', return_value=effective), \
                         redirect_stdout(output):
                        exec(shlex.split(command)[-1], {})
                    return subprocess.CompletedProcess([], 0, output.getvalue(), '')

                with self.subTest(account=account, real=real, effective=effective), \
                     patch.object(harness, 'ssh', side_effect=ssh):
                    if real == effective and real in (1001, 1002):
                        self.assertEqual(harness.remote_python('print("42")'), 42)
                    else:
                        with self.assertRaisesRegex(RuntimeError, 'matching real and effective UIDs'):
                            harness.remote_python('raise AssertionError("body ran")')

    def test_login_rejects_a_failed_remote_guard(self):
        reply = subprocess.CompletedProcess([], 1, '', 'wrong UID')
        with patch('e2e_ssh.ROOT', self.root), patch.object(Harness, 'ssh', return_value=reply), \
             self.assertRaisesRegex(RuntimeError, 'wrong UID'):
            Harness()

    def test_local_preflight_requires_the_uid_of_the_selected_destination(self):
        for account in ACCOUNTS.values():
            harness = self.harness(account)
            for uid in (0, 1000, 1001, 1002):
                with self.subTest(account=account, uid=uid), \
                     patch.object(harness, 'remote_python', return_value=uid):
                    if uid == account.uid:
                        harness.check_account()
                    else:
                        with self.assertRaises(RuntimeError):
                            harness.check_account()

    def test_status_rejects_the_other_account_and_developer(self):
        for account in ACCOUNTS.values():
            harness = self.harness(account)
            for uid in (0, 1000, 1001, 1002):
                reply = subprocess.CompletedProcess([], 0, json.dumps({'uid': uid}), '')
                with self.subTest(account=account, uid=uid), patch.object(harness, 'ssh', return_value=reply):
                    if uid == account.uid:
                        self.assertEqual(harness.status()['uid'], uid)
                    else:
                        with self.assertRaises(RuntimeError):
                            harness.status()

    def test_scratch_requires_matching_owner_private_directory_and_real_uid(self):
        os.environ['RDEHOST_TEST_TMP'] = str(self.root)
        for account in ACCOUNTS.values():
            with patch.dict(os.environ, RDEHOST_E2E_DEST=account.destination), \
                 patch('os.getuid', return_value=account.uid), patch('os.geteuid', return_value=account.uid):
                for uid in (1000, 1001, 1002):
                    for mode in (stat.S_IFDIR | 0o700, stat.S_IFDIR | 0o755, stat.S_IFLNK | 0o700):
                        with self.subTest(account=account, uid=uid, mode=mode), \
                             patch.object(Path, 'lstat', return_value=SimpleNamespace(st_mode=mode, st_uid=uid)):
                            if uid == account.uid and mode == stat.S_IFDIR | 0o700:
                                self.assertEqual(scratch(), self.root)
                            else:
                                with self.assertRaises(RuntimeError):
                                    scratch()
        self.identities(1000, 1000)
        with patch.object(Path, 'lstat') as lstat, self.assertRaises(RuntimeError):
            scratch()
        lstat.assert_not_called()

    def test_unlisted_uid_cannot_create_collect_or_remove_remote_scratch(self):
        self.identities(1000, 1000)
        with patch.object(bear_tests, 'ROOT', self.root):
            path = self.root / 'tmp/bt-guard/r'
            with self.assertRaises(RuntimeError):
                bear_tests.remote(path)
            self.assertFalse(path.exists())
            path.mkdir(parents=True)
            marker = path / 'keep.log'
            marker.write_text('keep')
            for operation in (bear_tests.logs, bear_tests.cleanup):
                with self.subTest(operation=operation.__name__), self.assertRaises(RuntimeError):
                    operation(path)
                self.assertEqual(marker.read_text(), 'keep')

    def test_process_audit_checks_all_four_uids_against_the_target(self):
        proc = self.root / 'proc/123'
        proc.mkdir(parents=True)
        (proc / 'stat').write_text('123 (fixture) ' + ' '.join(['0'] * 20))
        (proc / 'cmdline').write_bytes(b'fixture\0')
        (proc / 'task').mkdir()
        for account in ACCOUNTS.values():
            for bad in (None, 0, 1000, 1001, 1002):
                for position in range(4):
                    uids = [account.uid] * 4
                    if bad is not None:
                        uids[position] = bad
                    (proc / 'status').write_text('Name:\tfixture\nUid:\t' + '\t'.join(map(str, uids)) + '\n')
                    with self.subTest(account=account, uids=uids), \
                         patch.object(bear_tests, 'Path', side_effect=lambda p: self.root / p.lstrip('/')):
                        if all(uid == account.uid for uid in uids):
                            self.assertEqual(bear_tests.processes(123, account)['123:0']['uid'], account.uid)
                        else:
                            with self.assertRaises(RuntimeError):
                                bear_tests.processes(123, account)

    def test_process_audit_allows_only_the_accounts_fusermount3_helper(self):
        from itertools import product
        from contextlib import redirect_stderr
        proc = self.root / 'proc/123'
        proc.mkdir(parents=True)
        (proc / 'stat').write_text('123 (fixture) ' + ' '.join(['0'] * 20))
        (proc / 'cmdline').write_bytes(b'fusermount3\0')
        (proc / 'task').mkdir()
        for account in ACCOUNTS.values():
            for name in ('fusermount3', 'fusermount', 'fusermount3-extra', 'fixture', ''):
                cases = [[account.uid, *tail] for tail in product((0, account.uid), repeat=3)]
                cases += [[uid, 0, 0, 0] for uid in (0, 1000, 1001, 1002)]
                cases += [[account.uid, uid, 0, 0] for uid in (1000, 1001, 1002)]
                cases += [[], [account.uid], [account.uid] * 5]
                for uids in cases:
                    (proc / 'status').write_text(f'Name:\t{name}\nUid:\t' + '\t'.join(map(str, uids)) + '\n')
                    with self.subTest(account=account, name=name, uids=uids), \
                         patch.object(bear_tests, 'Path', side_effect=lambda p: self.root / p.lstrip('/')):
                        allowed = (len(uids) == 4 and uids[0] == account.uid
                                   and (set(uids) == {account.uid} or
                                        (name == 'fusermount3' and set(uids[1:]) <= {account.uid, 0})))
                        if allowed:
                            record = bear_tests.processes(123, account)['123:0']
                            self.assertEqual((record['name'], record['uids']), (name, uids))
                        else:
                            errors = io.StringIO()
                            with redirect_stderr(errors), self.assertRaises(RuntimeError):
                                bear_tests.processes(123, account)
                            self.assertIn(f'name={name!r}', errors.getvalue())
                            self.assertIn(f'UIDs={list(map(str, uids))}', errors.getvalue())


class CompiledGuards(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.directory = tempfile.TemporaryDirectory(dir=ROOT / 'tmp')
        cls.addClassCleanup(cls.directory.cleanup)
        root = Path(cls.directory.name)
        tests = Path(__file__).resolve().parent
        c = root / 'guard.c'
        c.write_text('''#define getuid probe_getuid
#define geteuid probe_geteuid
#include "test_accounts.h"
static uid_t real_uid, effective_uid;
uid_t probe_getuid(void) { return real_uid; }
uid_t probe_geteuid(void) { return effective_uid; }
int main(int argc, char **argv) {
    if (argc != 3) return 2;
    real_uid = (uid_t)strtoul(argv[1], NULL, 10);
    effective_uid = (uid_t)strtoul(argv[2], NULL, 10);
    test_require_account();
    puts("accepted");
    return 0;
}
''')
        cls.c = root / 'guard-c'
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-DNDEBUG',
                        '-I', str(tests), str(c), '-o', str(cls.c)], check=True)
        rust = root / 'guard.rs'
        rust.write_text(f'#[path = {json.dumps(str(tests / "support/account.rs"))}]\nmod account;\n' + '''
fn main() {
    let args: Vec<String> = std::env::args().collect();
    account::require_uid(args[1].parse().unwrap(), args[2].parse().unwrap());
    println!("accepted");
}
''')
        cls.rust = root / 'guard-rust'
        subprocess.run(['rustc', '--edition=2021', '-C', 'opt-level=2', str(rust), '-o', str(cls.rust)], check=True)
        cls.rust_parser = root / 'account-parser'
        subprocess.run(['rustc', '--edition=2021', '--test', str(tests / 'support/account.rs'),
                        '-o', str(cls.rust_parser)], check=True)

    def check_guard(self, binary):
        for destination in (None, 'bear@localhost', 'bear2@localhost', 'developer@localhost', 'root@localhost', ''):
            env = dict(os.environ)
            if destination is None:
                env.pop('RDEHOST_E2E_DEST', None)
            else:
                env['RDEHOST_E2E_DEST'] = destination
            for real, effective in ((0, 0), (1000, 1000), (1001, 1001), (1002, 1002), (1001, 1002), (1002, 1001)):
                with self.subTest(destination=destination, real=real, effective=effective):
                    result = subprocess.run([str(binary), str(real), str(effective)], env=env,
                                            capture_output=True, text=True, timeout=5)
                    if real == effective and real in (1001, 1002):
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual(result.stdout, 'accepted\n')
                    else:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertEqual(result.stdout, '')

    def test_c_guard_with_ndebug(self):
        self.check_guard(self.c)

    def test_rust_guard_optimized(self):
        self.check_guard(self.rust)

    def test_rust_account_parser(self):
        result = subprocess.run([str(self.rust_parser)], capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == '__main__':
    unittest.main()
