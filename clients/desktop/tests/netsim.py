#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Weak-link emulator for tests, used as an ssh ProxyCommand.

It relays stdin/stdout to HOST:PORT and impairs each direction with a
bottleneck rate, one-way delay with jitter (bytes never reorder), TCP-like
loss stalls, blackouts and a cut. It needs no root and touches no other
traffic.

  ssh -o ProxyCommand='python3 netsim.py --profile vps-300 %h %p' ...
  python3 netsim.py --self-test
"""
import argparse
import json
import os
import signal
import socket
import statistics
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

from netsim_link import Link, SharedLink, SEGMENT
# rtt s, jitter s (per direction, uniform), down B/s, up B/s, loss per
# segment, then a periodic blackout: every s, for s. Rate 0 is unlimited.
PROFILES = {
    'lan': (0.0, 0.0, 0, 0, 0.0, 0, 0),
    'wifi': (0.010, 0.003, 6_250_000, 2_500_000, 0.002, 0, 0),
    'vps-100': (0.100, 0.010, 1_000_000, 250_000, 0.002, 0, 0),
    'vps-300': (0.300, 0.030, 1_000_000, 250_000, 0.005, 0, 0),
    'slow-300': (0.300, 0.030, 250_000, 125_000, 0.01, 0, 0),
    'slow-128': (0.300, 0.030, 128_000, 64_000, 0.01, 0, 0),
    'satellite': (0.600, 0.0, 1_250_000, 250_000, 0.005, 0, 0),
    'weak': (0.300, 0.080, 32_000, 16_000, 0.03, 60, 4),
}


def write_all(fd, data):
    view = memoryview(data)
    while view:
        view = view[os.write(fd, view):]


def save_stats(path, value):
    temporary = path + '.tmp'
    with open(temporary, 'w') as f:
        json.dump(value, f, indent=1)
    os.replace(temporary, path)


def session_connect(path, host, port):
    """Open another ordered connection through an existing session link."""
    sock = socket.socket(socket.AF_UNIX)
    try:
        sock.settimeout(15)
        sock.connect(str(path))
        hello = json.dumps(dict(host=host, port=port)).encode()
        sock.sendall(struct.pack('!H', len(hello)) + hello)
        if recvn(sock, 1) != b'1':
            raise ConnectionError('netsim could not connect to target')
        sock.settimeout(None)
        return sock
    except BaseException:
        sock.close()
        raise


class SessionProxy:
    """A harness owns one broker for all of a viewer's SSH connections."""

    def __init__(self, path, profile, seed=1, stats=None, blackout=(),
                 loss_model='fast', loss=None):
        self.path = Path(path)
        self.stats = Path(stats) if stats else self.path.with_suffix('.json')
        self.stats.unlink(missing_ok=True)
        self.log = self.path.with_suffix('.log').open('wb')
        argv = [sys.executable, '-B', str(Path(__file__).resolve()), '--listen', str(self.path),
                '--profile', profile, '--seed', str(seed), '--stats', str(self.stats),
                '--loss-model', loss_model]
        for value in blackout:
            argv += ['--blackout', value]
        if loss is not None:
            argv += ['--loss', str(loss)]
        self.process = subprocess.Popen(argv, stdin=subprocess.DEVNULL,
                                        stdout=self.log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 5
            while not self.stats.exists():
                if self.process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f'netsim broker did not start: {self.log.name}')
                time.sleep(.01)
        except BaseException:
            self.close()
            raise

    def command(self):
        return [sys.executable, '-B', str(Path(__file__).resolve()), '--session', str(self.path)]

    def connect(self, host, port):
        return session_connect(self.path, host, port)

    def close(self):
        try:
            if self.process.poll() is None:
                self.process.terminate()
                try:
                    self.process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    self.process.kill()
                    self.process.wait(timeout=5)
                    raise RuntimeError('netsim broker failed to stop cleanly')
            if self.process.returncode:
                raise RuntimeError(f'netsim broker exited {self.process.returncode}: {self.log.name}')
        finally:
            self.log.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


def run_session(args):
    rtt, jitter, down, up, loss, every, length = PROFILES[args.profile]
    if args.loss is not None:
        loss = args.loss / 100
    start = time.monotonic()
    blackouts = [(t, length) for t in range(every, 24 * 3600, every)] if every else []
    blackouts += [tuple(map(float, b.split(':'))) for b in args.blackout]
    blackouts.sort()
    directions = [SharedLink(rate, args.buffer_ms / 1000, blackouts, start) for rate in (up, down)]
    for direction in directions:
        direction.start_worker()
    stopped = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stopped.set())
    signal.signal(signal.SIGHUP, lambda *_: stopped.set())
    connections, workers = [], []
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(args.listen)
    os.chmod(args.listen, 0o600)
    listener.listen(16)
    listener.settimeout(.1)

    def relay(record):
        local = record['local']
        remote = None
        threads = []
        links = record['links']
        try:
            local.settimeout(5)
            size = struct.unpack('!H', recvn(local, 2))[0]
            if size > 4096:
                raise ValueError('session request too large')
            hello = json.loads(recvn(local, size))
            remote = socket.create_connection((hello['host'], hello['port']), timeout=5)
            record['remote'] = remote
            if stopped.is_set():
                return
            remote.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            remote.settimeout(None)
            local.sendall(b'1')
            local.settimeout(None)

            def read(source, link):
                try:
                    while not stopped.is_set():
                        data = source.recv(65536)
                        if not data:
                            break
                        link.put(data)
                except OSError:
                    pass
                finally:
                    link.finish()

            def shutdown(target):
                try:
                    target.shutdown(socket.SHUT_WR)
                except OSError:
                    pass

            def write(target, data):
                try:
                    target.sendall(data)
                except OSError:
                    for link in links:
                        link.kill()
                    for sock in (local, remote):
                        try:
                            sock.shutdown(socket.SHUT_RDWR)
                        except OSError:
                            pass
                    raise

            for source, target, link in [(local, remote, links[0]), (remote, local, links[1])]:
                threads.extend([
                    threading.Thread(target=read, args=(source, link), daemon=True),
                    threading.Thread(target=link.drain,
                                     args=(lambda data, t=target: write(t, data), lambda t=target: shutdown(t)),
                                     daemon=True)])
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
        except (OSError, EOFError, ValueError, KeyError) as error:
            record['error'] = str(error)
            try:
                local.sendall(b'0')
            except OSError:
                pass
        finally:
            for link in links:
                link.kill()
            local.close()
            if remote:
                remote.close()

    def summary(**extra):
        entries = [dict(connection=r['id'], error=r.get('error'),
                        up=dict(r['links'][0].stats), down=dict(r['links'][1].stats)) for r in connections]
        value = dict(profile=args.profile, seed=args.seed, loss_model=args.loss_model,
                     start_monotonic=start, connections=entries, **extra)
        for name, direction in zip(('up', 'down'), directions):
            value[name] = {key: sum(e[name][key] for e in entries)
                           for key in ('bytes', 'segments', 'stalls', 'fast_retransmits', 'tail_losses')}
            value[name]['max_backlog_s'] = direction.max_backlog_s
        return value

    if args.stats:
        save_stats(args.stats, summary())
    cut = False
    try:
        while not stopped.is_set():
            if args.cut_at is not None and time.monotonic() >= start + args.cut_at:
                cut = True
                break
            try:
                local, _ = listener.accept()
            except socket.timeout:
                continue
            number = len(connections)
            links = [Link(name, direction, rtt / 2, jitter, loss, args.seed, number, args.loss_model)
                     for name, direction in zip(('up', 'down'), directions)]
            record = dict(id=number, local=local, remote=None, links=links)
            connections.append(record)
            worker = threading.Thread(target=relay, args=(record,), daemon=True)
            workers.append(worker)
            worker.start()
    finally:
        stopped.set()
        listener.close()
        os.unlink(args.listen)
        for record in connections:
            for link in record['links']:
                link.kill()
            for sock in (record['local'], record['remote']):
                if sock:
                    try:
                        sock.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
        for direction in directions:
            direction.stop()
        for worker in workers:
            worker.join(timeout=1)
        if args.stats:
            save_stats(args.stats, summary(seconds=time.monotonic() - start, cut=cut, terminated=not cut))
    return 0


def run_proxy(args):
    sock = session_connect(args.session, args.host, args.port)
    stopped = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stopped.set())
    signal.signal(signal.SIGHUP, lambda *_: stopped.set())

    def send():
        try:
            while data := os.read(0, 65536):
                sock.sendall(data)
            sock.shutdown(socket.SHUT_WR)
        except OSError:
            pass

    def receive():
        try:
            while data := sock.recv(65536):
                write_all(1, data)
        except OSError:
            pass
        finally:
            stopped.set()

    threading.Thread(target=send, daemon=True).start()
    threading.Thread(target=receive, daemon=True).start()
    stopped.wait()
    try:
        sock.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass
    sock.close()
    return 0


def run(args):
    rtt, jitter, down, up, loss, every, length = PROFILES[args.profile]
    if args.loss is not None:
        loss = args.loss / 100
    start = time.monotonic()
    horizon = 24 * 3600
    blackouts = [(t, length) for t in range(every, horizon, every)] if every else []
    blackouts += [tuple(map(float, b.split(':'))) for b in args.blackout]
    blackouts.sort()
    seed = args.seed
    shared = [SharedLink(rate, args.buffer_ms / 1000, blackouts, start) for rate in (up, down)]
    for direction in shared:
        direction.start_worker()
    upl = Link('up', shared[0], rtt / 2, jitter, loss, seed, loss_model=args.loss_model)
    downl = Link('down', shared[1], rtt / 2, jitter, loss, seed, loss_model=args.loss_model)
    sock = socket.create_connection((args.host, args.port))
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    if args.stats:
        save_stats(args.stats, dict(profile=args.profile, seed=seed, start_monotonic=start))
    finished = threading.Event()
    terminated = False
    def terminate(_signum, _frame):
        nonlocal terminated
        terminated = True
    # ssh terminates its ProxyCommand when the session closes.
    signal.signal(signal.SIGTERM, terminate)
    signal.signal(signal.SIGHUP, terminate)
    closed = {'up': False, 'down': False}

    def closer(which):
        def done():
            closed[which] = True
            try:
                if which == 'up':
                    sock.shutdown(socket.SHUT_WR)
                else:
                    os.close(1)
            except OSError:
                pass
            if closed['up'] and closed['down']:
                finished.set()
        return done

    def read_stdin():
        while True:
            data = os.read(0, 65536)
            if not data:
                break
            upl.put(data)
        upl.finish()

    def read_sock():
        while True:
            try:
                data = sock.recv(65536)
            except OSError:
                data = b''
            if not data:
                break
            downl.put(data)
        downl.finish()

    threads = [threading.Thread(target=read_stdin, daemon=True),
               threading.Thread(target=read_sock, daemon=True),
               threading.Thread(target=upl.drain, args=(sock.sendall, closer('up')), daemon=True),
               threading.Thread(target=downl.drain, args=(lambda b: write_all(1, b), closer('down')), daemon=True)]
    for t in threads:
        t.start()
    while not terminated and not finished.wait(.1):
        if args.cut_at is not None and time.monotonic() >= start + args.cut_at:
            break
    cut = not terminated and not finished.is_set()
    if cut or terminated:
        upl.kill()
        downl.kill()
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        # The downlink alone closes stdout; a second close could hit the stats fd.
    for direction in shared:
        direction.stop()
    if args.stats:
        out = dict(loss_model=args.loss_model, profile=args.profile, seed=seed, start_monotonic=start, seconds=round(time.monotonic() - start, 3),
                   cut=cut, terminated=terminated, up=upl.stats, down=downl.stats)
        save_stats(args.stats, out)
    return 0


# Self-test: a local server with three modes, driven through netsim subprocesses.

def serve(listener):
    def handle(conn):
        with conn:
            mode = conn.recv(1)
            if mode == b'E':
                while True:
                    b = conn.recv(65536)
                    if not b:
                        return
                    conn.sendall(b)
            elif mode == b'S':
                n = struct.unpack('!I', recvn(conn, 4))[0]
                block = os.urandom(65536)
                while n:
                    k = min(n, len(block))
                    conn.sendall(block[:k])
                    n -= k
            elif mode == b'K':
                total = 0
                while True:
                    b = conn.recv(65536)
                    if not b:
                        break
                    total += len(b)
                conn.sendall(struct.pack('!Q', total))
    while True:
        c, _ = listener.accept()
        threading.Thread(target=handle, args=(c,), daemon=True).start()


def recvn(conn, n):
    out = b''
    while len(out) < n:
        b = conn.recv(n - len(out))
        if not b:
            raise EOFError
        out += b
    return out


def readn(fd, n):
    out = b''
    while len(out) < n:
        b = os.read(fd, n - len(out))
        if not b:
            raise EOFError
        out += b
    return out


def spawn(profile, port, seed, stats, *extra):
    return subprocess.Popen([sys.executable, os.path.abspath(__file__), '--profile', profile, '--seed', str(seed),
                             '--stats', stats, *extra, '127.0.0.1', str(port)],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)


def self_test(tmpdir):
    listener = socket.socket()
    listener.bind(('127.0.0.1', 0))
    listener.listen(16)
    port = listener.getsockname()[1]
    threading.Thread(target=serve, args=(listener,), daemon=True).start()
    results, ok = {}, True
    for profile in ('lan', 'vps-100', 'slow-128', 'satellite'):
        rtt, _, down, up, *_ = PROFILES[profile]
        r = {}
        # RTT and rate are measured with loss off; loss stalls are checked separately.
        p = spawn(profile, port, 1, os.path.join(tmpdir, f'{profile}-rtt.json'), '--loss', '0')
        write_all(p.stdin.fileno(), b'E')
        samples = []
        for _ in range(15):
            t = time.monotonic()
            write_all(p.stdin.fileno(), b'x')
            readn(p.stdout.fileno(), 1)
            samples.append(time.monotonic() - t)
        p.stdin.close()
        p.wait(10)
        r['rtt_ms'] = round(statistics.median(samples) * 1000, 1)
        # Downstream rate: the source sends about 3 s worth of bytes.
        n = (down or 20_000_000) * 3 if profile != 'lan' else 20_000_000
        p = spawn(profile, port, 7, os.path.join(tmpdir, f'{profile}-rate.json'), '--loss', '0')
        write_all(p.stdin.fileno(), b'S' + struct.pack('!I', n))
        first = None
        got = 0
        while got < n:
            b = os.read(p.stdout.fileno(), 65536)
            if not b:
                break
            first = first or time.monotonic()
            got += len(b)
        last = time.monotonic()
        p.stdin.close()
        p.wait(10)
        r['down_Bps'] = round(got / max(last - first, 1e-6))
        # Determinism: with the profile's loss, the same seed stalls at the same byte offsets.
        offsets = []
        for run_no in (1, 2):
            stats = os.path.join(tmpdir, f'{profile}-loss{run_no}.json')
            p = spawn(profile, port, 7, stats)
            write_all(p.stdin.fileno(), b'S' + struct.pack('!I', min(n, 600_000)))
            while os.read(p.stdout.fileno(), 65536):
                pass
            p.stdin.close()
            p.wait(30)
            offsets.append(json.load(open(stats))['down']['stall_offsets'])
        r['down_stalls'] = len(offsets[0])
        checks = {'deterministic': offsets[0] == offsets[1], 'loss_active': (len(offsets[0]) > 0) == (PROFILES[profile][4] > 0)}
        if profile != 'lan':
            checks['rtt'] = abs(r['rtt_ms'] / 1000 - rtt) <= 0.1 * rtt + 0.005
            checks['down_rate'] = abs(r['down_Bps'] - down) <= 0.1 * down
        else:
            checks['rtt'] = r['rtt_ms'] < 5
        r['checks'] = checks
        ok &= all(checks.values())
        results[profile] = r
        print(profile, json.dumps(r), flush=True)
    print('PASS' if ok else 'FAIL')
    return 0 if ok else 1


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--profile', choices=sorted(PROFILES), default='lan')
    ap.add_argument('--seed', type=int, default=1)
    ap.add_argument('--loss', type=float, metavar='PERCENT', help="override the profile's loss per segment")
    ap.add_argument('--loss-model', choices=('fast', 'timeout'), default='fast',
                    help='fast retransmit when three segments follow; timeout retains the old penalty')
    session = ap.add_mutually_exclusive_group()
    session.add_argument('--listen', metavar='PATH', help='own a shared session link on a private Unix socket')
    session.add_argument('--session', metavar='PATH', help='join a shared session link as a ProxyCommand')
    ap.add_argument('--buffer-ms', type=float, default=500, help='bottleneck buffer as queueing delay (default 500)')
    ap.add_argument('--blackout', action='append', default=[], metavar='T:N', help='no bytes for N s from T s')
    ap.add_argument('--cut-at', type=float, metavar='T', help='close both sides at T s')
    ap.add_argument('--stats', help='write counters to this JSON file on exit')
    ap.add_argument('--self-test', action='store_true')
    ap.add_argument('host', nargs='?')
    ap.add_argument('port', nargs='?', type=int)
    args = ap.parse_args()
    if args.self_test:
        import tempfile
        with tempfile.TemporaryDirectory(prefix='netsim-') as d:
            return self_test(d)
    if args.listen:
        return run_session(args)
    if not args.host or not args.port:
        ap.error('host and port are required')
    if args.session:
        return run_proxy(args)
    return run(args)


if __name__ == '__main__':
    sys.exit(main())
