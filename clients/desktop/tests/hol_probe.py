#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Measure small echoes beside bulk, on one or two shared-link connections."""
import argparse
import json
import math
from pathlib import Path
import random
import signal
import socket
import struct
import threading
import time

from netsim import PROFILES, SessionProxy, recvn

HEADER = struct.Struct('!cH')


class Server:
    def __init__(self, bulk_rate):
        self.bulk_rate = bulk_rate
        self.stopped = threading.Event()
        self.listener = socket.socket()
        self.listener.bind(('127.0.0.1', 0))
        self.listener.listen()
        self.listener.settimeout(.1)
        self.port = self.listener.getsockname()[1]
        self.peers, self.workers = [], []
        self.acceptor = threading.Thread(target=self.accept, daemon=True)
        self.acceptor.start()

    def accept(self):
        while not self.stopped.is_set():
            try:
                peer, _ = self.listener.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            peer.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            self.peers.append(peer)
            worker = threading.Thread(target=self.handle, args=(peer,), daemon=True)
            self.workers.append(worker)
            worker.start()

    def handle(self, peer):
        lock = threading.Lock()
        finished = threading.Event()

        def frame(kind, body):
            with lock:
                peer.sendall(HEADER.pack(kind, len(body)) + body)

        def bulk():
            # Ten-millisecond writes keep the offered rate at 80%, without a burst at startup.
            block = b'b' * max(1, int(self.bulk_rate * .01))
            at = time.monotonic()
            try:
                while not self.stopped.is_set() and not finished.is_set():
                    frame(b'B', block)
                    at += len(block) / self.bulk_rate
                    finished.wait(max(0, at - time.monotonic()))
            except OSError:
                pass

        writer = None
        try:
            if recvn(peer, 1) == b'B':
                writer = threading.Thread(target=bulk, daemon=True)
                writer.start()
            while not self.stopped.is_set():
                data = peer.recv(256)
                if not data:
                    break
                for key in data:
                    frame(b'E', bytes([key]) * 200)
        except (OSError, EOFError):
            pass
        finally:
            finished.set()
            try:
                peer.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            if writer:
                writer.join(timeout=2)
            peer.close()

    def close(self):
        self.stopped.set()
        self.listener.close()
        self.acceptor.join(timeout=2)
        for peer in self.peers:
            try:
                peer.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        for worker in self.workers:
            worker.join(timeout=2)


def trial(directory, profile, model, connections, keys, seed):
    directory.mkdir(parents=True, exist_ok=True)
    down = PROFILES[profile][2]
    server = Server(down * .8)
    clients, readers = [], []
    received, sent, errors = {}, {}, []
    bulk_bytes = 0
    cv = threading.Condition()
    closing = threading.Event()
    try:
        with SessionProxy(directory / 'link.sock', profile, seed, loss_model=model) as proxy:
            bulk = proxy.connect('127.0.0.1', server.port)
            clients.append(bulk)
            bulk.sendall(b'B')
            echo = bulk
            if connections == 2:
                echo = proxy.connect('127.0.0.1', server.port)
                clients.append(echo)
                echo.sendall(b'E')

            def receive(client):
                nonlocal bulk_bytes
                try:
                    while not closing.is_set():
                        kind, size = HEADER.unpack(recvn(client, HEADER.size))
                        body = recvn(client, size)
                        now = time.monotonic()
                        with cv:
                            if kind == b'B':
                                bulk_bytes += size
                            elif kind == b'E' and size == 200 and body == body[:1] * 200:
                                key = body[0]
                                if key not in sent or key in received:
                                    raise ValueError('unexpected echo')
                                received[key] = (now - sent[key]) * 1000
                            else:
                                raise ValueError('invalid probe frame')
                            cv.notify_all()
                except (OSError, EOFError, ValueError) as error:
                    if not closing.is_set():
                        with cv:
                            errors.append(str(error))
                            cv.notify_all()

            for client in clients:
                worker = threading.Thread(target=receive, args=(client,), daemon=True)
                readers.append(worker)
                worker.start()
            time.sleep(2)
            rng = random.Random(seed)
            started = time.monotonic()
            with cv:
                before = bulk_bytes
            at = started
            for key in range(keys):
                time.sleep(max(0, at - time.monotonic()))
                with cv:
                    if errors:
                        raise RuntimeError(errors)
                    sent[key] = time.monotonic()
                echo.sendall(bytes([key]))
                at += rng.uniform(.2, .4)
            with cv:
                deadline = time.monotonic() + 10
                while len(received) < keys and not errors:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError(f'only {len(received)}/{keys} echoes arrived')
                    cv.wait(remaining)
                if errors:
                    raise RuntimeError(errors)
                elapsed = time.monotonic() - started
                delivered = bulk_bytes - before
            latencies = sorted(received.values())
            result = dict(profile=profile, loss_model=model, connections=connections,
                          seed=seed, keys=keys, echo_bytes=200, offered_bulk_Bps=down * .8,
                          seconds=elapsed, bulk_bytes=delivered, bulk_Bps=delivered / elapsed,
                          **{f'p{p}_ms': latencies[math.ceil(keys * p / 100) - 1] for p in (50, 95, 99)},
                          samples_ms=[received[i] for i in range(keys)])
            closing.set()
            for client in clients:
                client.shutdown(socket.SHUT_RDWR)
                client.close()
            for worker in readers:
                worker.join(timeout=2)
        result['link'] = json.loads(proxy.stats.read_text())
        (directory / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
        return result
    finally:
        closing.set()
        for client in clients:
            try:
                client.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            client.close()
        server.close()
        for worker in readers:
            worker.join(timeout=2)


def main():
    def terminate(*_):
        raise SystemExit(143)
    signal.signal(signal.SIGTERM, terminate)
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--profiles', nargs='+', choices=('vps-100', 'vps-300', 'slow-300', 'slow-128'),
                    default=['vps-100', 'vps-300', 'slow-300', 'slow-128'])
    ap.add_argument('--loss-models', nargs='+', choices=('timeout', 'fast'), default=['timeout', 'fast'])
    ap.add_argument('--keys', type=int, default=100, help='echo samples per case (default 100; about nine minutes total)')
    ap.add_argument('--seed', type=int, default=1)
    ap.add_argument('--output', type=Path, required=True)
    args = ap.parse_args()
    if not 1 <= args.keys <= 256:
        ap.error('--keys must be in 1..256')
    results = []
    for profile in args.profiles:
        for model in args.loss_models:
            for connections in (1, 2):
                directory = args.output / profile / model / str(connections)
                result = trial(directory, profile, model, connections, args.keys, args.seed)
                results.append(result)
                print(json.dumps({k: v for k, v in result.items() if k not in ('samples_ms', 'link')}), flush=True)
                (args.output / 'summary.json').write_text(json.dumps(results, indent=2) + '\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
