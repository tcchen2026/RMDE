#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Build host tests locally, then execute them over SSH as the selected account."""
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from test_accounts import current

ROOT = Path(__file__).resolve().parents[3]


def fuse_portal_child(path, account, name, uids):
    # libfuse forks a helper to add or remove the session portal's mount record.
    if name not in ('fusermount3', 'mount', 'umount') or uids != ['0'] * 4:
        return False
    try:
        status = dict(line.split(':', 1) for line in (path / 'status').read_text().splitlines())
        parent = path.parent / status['PPid'].strip()
        status = dict(line.split(':', 1) for line in (parent / 'status').read_text().splitlines())
        if status['Name'].strip() != 'fusermount3' or status['Uid'].split() != [str(account.uid), '0', '0', '0']:
            return False
        if (path / 'loginuid').read_text().strip() != str(account.uid):
            return False
        parent_args = (parent / 'cmdline').read_bytes().rstrip(b'\0').decode().split('\0')
        args = (path / 'cmdline').read_bytes().rstrip(b'\0').decode().split('\0')
        target = Path(parent_args[-1])
        scratch = Path(os.environ['RDEHOST_TEST_TMP']).resolve()
        if (not target.is_relative_to(scratch) or target.parts[-2:] != ('xdg', 'doc')
                or str(target.resolve()) != parent_args[-1]):
            return False
        if parent_args[:-1] == ['fusermount3', '--unmount', '--quiet', '--lazy', '--']:
            return ((name == 'fusermount3' and args == parent_args) or
                    (name == 'umount' and args == ['/bin/umount', '--no-canonicalize', '-i',
                                                  '--fake', str(target)]))
        # -f is essential. Only the fake portal record for this user is expected.
        options = 'rw,nosuid,nodev,fsname=portal,auto_unmount,subtype=portal'
        return (name == 'mount' and parent_args[:-1] == ['fusermount3', '-o', options, '--']
                and args == ['/bin/mount', '--no-canonicalize', '-i', '-f', '-t', 'fuse.portal',
                             '-o', f'rw,nosuid,nodev,user={account.name}', 'portal', str(target)])
    except (OSError, ValueError, KeyError):
        return False


def processes(pid, account):
    pending = [pid]
    found = {}
    while pending:
        current = pending.pop()
        try:
            path = Path(f'/proc/{current}')
            status = (path / 'status').read_text()
            name = next((line.split(':', 1)[1].strip() for line in status.splitlines()
                         if line.startswith('Name:')), '')
            uids = next((line.split()[1:] for line in status.splitlines()
                         if line.startswith('Uid:')), [])
            uid = str(account.uid)
            helper = (name == 'fusermount3' and len(uids) == 4 and uids[0] == uid
                      and set(uids[1:]) <= {uid, '0'})
            helper = helper or fuse_portal_child(path, account, name, uids)
            # A helper can exit while its parent and argv are inspected.
            ticks = (path / 'stat').read_text().rsplit(') ', 1)[1].split()
            if len(uids) != 4 or (set(uids) != {uid} and not helper):
                message = f'non-{account.name} test process {current}: name={name!r} UIDs={uids}'
                print(message, file=sys.stderr, flush=True)
                details = {'pid': current, 'parent': next((line.split()[1] for line in
                    status.splitlines() if line.startswith('PPid:')), '?')}
                parent = Path('/proc') / details['parent']
                for field in ('status', 'cmdline'):
                    try:
                        details['parent_' + field] = (parent / field).read_bytes().replace(b'\0', b' ').decode(errors='replace')[:2048]
                    except OSError as error:
                        details['parent_' + field] = str(error)
                for field in ('cmdline', 'loginuid'):
                    try:
                        details[field] = (path / field).read_bytes().replace(b'\0', b' ').decode(errors='replace')[:2048]
                    except OSError as error:
                        details[field] = str(error)
                try:
                    details['exe'] = os.readlink(path / 'exe')
                except OSError as error:
                    details['exe'] = str(error)
                print('process audit context: ' + json.dumps(details), file=sys.stderr, flush=True)
                raise RuntimeError(message)
            found[f'{current}:{ticks[19]}'] = dict(pid=current, uid=account.uid, name=name,
                uids=list(map(int, uids)),
                command=(path / 'cmdline').read_bytes().replace(b'\0', b' ').decode(errors='replace'))
            for thread in (path / 'task').iterdir():
                pending.extend(map(int, (thread / 'children').read_text().split()))
        except (FileNotFoundError, ProcessLookupError):
            pass
    return found


def remote(path):
    from test_support import scratch
    account = current()
    path.mkdir(mode=0o700)  # A new run must never reuse another run's runtime.
    os.environ['RDEHOST_TEST_TMP'] = str(path)
    os.environ['TMPDIR'] = str(path)
    scratch()
    commands = json.load(sys.stdin)
    observed, results = {}, []
    started = time.monotonic()
    code = 0
    try:
        for command in commands:
            print(account.name, 'RUN', shlex.join(command), flush=True)
            begin = time.monotonic()
            code = 1
            with subprocess.Popen(command, stdin=subprocess.DEVNULL, cwd=ROOT) as child:
                while True:
                    observed.update(processes(child.pid, account))
                    code = child.poll()
                    if code is not None:
                        break
                    time.sleep(.1)
            results.append(dict(command=command, seconds=time.monotonic()-begin, returncode=code))
            if code:
                break
    finally:
        summary = dict(seconds=time.monotonic()-started, results=results,
                       processes=list(observed.values()), uid=account.uid, destination=account.destination)
        (path / 'run.json').write_text(json.dumps(summary, indent=2)+'\n')
        print(account.name, 'RESULT', json.dumps(dict(seconds=summary['seconds'],
            commands=len(results), processes_checked=len(observed), returncode=code)), flush=True)
    return code


def logs(path):
    from test_support import scratch
    os.environ['RDEHOST_TEST_TMP'] = str(path)
    scratch()
    with tarfile.open(fileobj=sys.stdout.buffer, mode='w|') as archive:
        for file in sorted(path.rglob('*')):
            if file.is_file() and not file.is_symlink() and (
                    file.suffix in ('.log', '.json', '.maps', '.png') or '.log.' in file.name):
                archive.add(file, arcname=str(file.relative_to(path)), recursive=False)


def cleanup(path):
    from test_support import scratch
    if (path.name != 'r' or path.parent.parent != ROOT / 'tmp'
            or not path.parent.name.startswith('bt-') or path.parent.name == 'bt-'
            or path.resolve() != path):
        raise SystemExit('refusing cleanup outside ROOT/tmp/bt-*/r')
    os.environ['RDEHOST_TEST_TMP'] = str(path)
    scratch()
    shutil.rmtree(path)


def build(arguments):
    # Preserve Cargo's test selection and pass only harness arguments to binaries.
    split = arguments.index('--') if '--' in arguments else len(arguments)
    cargo, tests = arguments[:split], arguments[split+1:]
    commands = []
    child = subprocess.Popen(['cargo', 'test', *cargo, '--no-run', '--message-format=json'],
                             stdout=subprocess.PIPE, text=True, cwd=ROOT)
    for line in child.stdout:
        value = json.loads(line)
        if value.get('reason') == 'compiler-message':
            print(value['message'].get('rendered', ''), end='', file=sys.stderr)
        if value.get('reason') == 'compiler-artifact' and value.get('executable') and value['profile']['test']:
            commands.append([value['executable'], *tests])
    if child.wait():
        raise SystemExit(child.returncode)
    assert commands, 'Cargo produced no test binaries'
    return commands


def main(arguments):
    if arguments[0] == '--remote':
        return remote(Path(arguments[1]))
    if arguments[0] == '--logs':
        logs(Path(arguments[1]))
        return 0
    if arguments[0] == '--cleanup':
        cleanup(Path(arguments[1]))
        return 0
    qemu = {'--qemu-arm': ['qemu-arm', '-cpu', 'arm1176'],
            '--qemu-aarch64': ['qemu-aarch64']}.get(arguments[0])
    if qemu:
        arguments = arguments[1:]
    if arguments[0] == 'cargo':
        commands = build(arguments[1:])
    else:
        assert arguments[0] == 'exec', 'usage: bear_tests.py [--qemu-arm] cargo|exec ARGS...'
        commands = [arguments[1:]]
    if qemu:
        commands = [[*qemu, *command] for command in commands]
    sys.path.insert(0, str(ROOT / 'clients/desktop/tests'))
    from e2e_ssh import Harness
    harness = Harness()
    parent = Path(tempfile.mkdtemp(prefix='bt-', dir=ROOT / 'tmp'))
    parent.chmod(0o1733)
    path = parent / 'r'
    command = ['nice', '-n', '19', 'taskset', '-c', '4-7', 'python3', '-B',
               str(Path(__file__).resolve()), '--remote', str(path)]
    print(harness.account.name, 'test evidence:', harness.directory, 'scratch:', path, flush=True)
    started = time.monotonic()
    code = 1
    try:
        with (harness.directory / 'host-tests.log').open('w') as log:
            with subprocess.Popen(harness.argv(shlex.join(command)), stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) as child:
                json.dump(commands, child.stdin)
                child.stdin.close()
                for line in child.stdout:
                    print(line, end='', flush=True)
                    log.write(line)
                code = child.wait()
    finally:
        command = ['python3', '-B', str(Path(__file__).resolve()), '--logs', str(path)]
        with (harness.directory / 'host-logs.tar').open('wb') as log:
            result = subprocess.run(harness.argv(shlex.join(command)), stdout=log)
        if result.returncode:
            print('Could not collect test logs; scratch retained at', path, file=sys.stderr)
            code = code or result.returncode
        else:
            command = ['python3', '-B', str(Path(__file__).resolve()), '--cleanup', str(path)]
            subprocess.run(harness.argv(shlex.join(command)), check=True)
            parent.rmdir()
    print('Test SSH execution and log collection: %.3f s' % (time.monotonic()-started), flush=True)
    return code


if __name__ == '__main__':
    raise SystemExit(main(sys.argv[1:]))
