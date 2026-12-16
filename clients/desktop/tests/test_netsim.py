# SPDX-License-Identifier: Apache-2.0
"""Loss timing, shared bandwidth and session isolation checks."""
import json
from pathlib import Path
import socket
import tempfile
import threading
import time
import unittest

from netsim import SessionProxy
from netsim_link import Link, SharedLink, SEGMENT

ROOT = Path(__file__).resolve().parents[3]


class LossRecovery(unittest.TestCase):
    def link(self, rtt=.3, model='fast'):
        shared = SharedLink(1_000_000, .5, [], 0)
        return Link('down', shared, rtt / 2, 0, 1, 1, loss_model=model)

    def send(self, link, at):
        link.schedule(bytes(SEGMENT), at, at, True)
        link.loss = 0

    def test_three_following_segments_use_one_rtt(self):
        for rtt in (.1, .3):
            link = self.link(rtt)
            self.send(link, 1)
            timeout = max(.2, 2 * rtt)
            self.assertAlmostEqual(link.ready_at(), 1 + rtt / 2 + timeout)
            for i in (1, 2):
                self.send(link, 1 + i * rtt / 4)
                self.assertAlmostEqual(link.ready_at(), 1 + rtt / 2 + timeout)
            self.send(link, 1 + 3 * rtt / 4)
            self.assertAlmostEqual(link.ready_at(), 1 + 1.5 * rtt)
            self.assertEqual(link.stats['fast_retransmits'], 1)
            self.assertEqual(link.stats['tail_losses'], 0)

    def test_tail_or_late_third_segment_keeps_timeout(self):
        for rtt in (.05, .3):
            for later in ([], [.01, .02], [.01, .02, rtt + .01]):
                link = self.link(rtt)
                self.send(link, 1)
                for delay in later:
                    self.send(link, 1 + delay)
                self.assertAlmostEqual(link.ready_at(), 1 + rtt / 2 + max(.2, 2 * rtt))
                self.assertEqual(link.stats['fast_retransmits'], 0)

    def test_third_segment_exactly_one_rtt_later_is_in_time(self):
        link = self.link()
        for at in (1.0, 1.1, 1.2, 1.3):
            self.send(link, at)
        self.assertAlmostEqual(link.ready_at(), 1.45)
        self.assertEqual(link.stats['fast_retransmits'], 1)

    def test_old_model_keeps_timeout_on_a_busy_connection(self):
        link = self.link(model='timeout')
        for i in range(10):
            self.send(link, 1 + i * .01)
        self.assertAlmostEqual(link.ready_at(), 1.75)
        self.assertEqual(link.stats['tail_losses'], 1)

    def test_loss_only_holds_its_own_connection(self):
        a = self.link()
        b = Link('down', a.shared, .15, 0, 0, 1, connection=1)
        self.send(a, 1)
        self.send(b, 1.01)
        self.assertAlmostEqual(a.ready_at(), 1.75)
        self.assertAlmostEqual(b.ready_at(), 1.16)

    def test_connection_seeds_do_not_depend_on_interleaving(self):
        def trial(interleave):
            shared = SharedLink(1_000_000, .5, [], 0)
            links = [Link('down', shared, .15, .03, .2, 3, connection=n) for n in range(2)]
            for n in interleave:
                link = links[n]
                link.schedule(bytes(SEGMENT), 1 + link.offset / 1_000_000, 0, False)
            return [link.stats['stall_offsets'] for link in links]
        self.assertEqual(trial([0, 1] * 100), trial([0] * 100 + [1] * 100))
        self.assertNotEqual(*trial([0, 1] * 100))


class SharedBandwidth(unittest.TestCase):
    def run_link(self, counts):
        shared = SharedLink(10_000, .5, [], 0)
        links = [Link('down', shared, .15, 0, 0, 1, connection=n) for n in range(len(counts))]
        for link, count in zip(links, counts):
            shared.submit(link, bytes(count * SEGMENT))
        now = 0
        while shared.pending:
            now = max(now, shared.advance(now))
        return shared, links

    def test_two_busy_connections_split_one_rate_and_buffer(self):
        shared, links = self.run_link([100, 100])
        self.assertAlmostEqual(shared.depart, 200 * SEGMENT / 10_000)
        # Adjacent packets alternate; neither connection gets a second link's rate.
        for a, b in zip(links[0].q, links[1].q):
            self.assertAlmostEqual(b[0] - a[0], SEGMENT / 10_000)
        self.assertLessEqual(shared.max_backlog_s, .5 + SEGMENT / 10_000 + 1e-9)

    def test_lone_connection_gets_the_full_rate(self):
        shared, links = self.run_link([100])
        self.assertAlmostEqual(shared.depart, 100 * SEGMENT / 10_000)
        self.assertEqual(links[0].stats['bytes'], 100 * SEGMENT)

    def test_remaining_connection_uses_capacity_when_peer_finishes(self):
        shared, links = self.run_link([10, 100])
        arrivals = [entry[0] for entry in links[1].q]
        for a, b in zip(arrivals[10:], arrivals[11:]):
            self.assertAlmostEqual(b - a, SEGMENT / 10_000)
        self.assertAlmostEqual(shared.depart, 110 * SEGMENT / 10_000)

    def test_blackout_moves_departures_and_arrivals_for_both_connections(self):
        shared = SharedLink(10_000, .5, [(1, 1)], 0)
        links = [Link('down', shared, .15, 0, 0, 1, n) for n in range(2)]
        for link in links:
            shared.submit(link, b'x')
        shared.advance(1.1)
        shared.advance(2)
        for link in links:
            self.assertGreaterEqual(link.ready_at(), 2.15)

    def test_broker_shares_connections_and_removes_its_socket_on_close(self):
        with socket.socket() as listener, tempfile.TemporaryDirectory(dir=ROOT / 'tmp', prefix='t1-link-') as directory:
            listener.bind(('127.0.0.1', 0))
            listener.listen()
            peers = []
            def echo():
                for _ in range(2):
                    conn, _ = listener.accept()
                    peers.append(conn)
                    conn.sendall(conn.recv(100))
            listener.settimeout(3)
            worker = threading.Thread(target=echo, daemon=True)
            worker.start()
            path = Path(directory) / 'session.sock'
            with SessionProxy(path, 'lan') as proxy:
                clients = [proxy.connect('127.0.0.1', listener.getsockname()[1]) for _ in range(2)]
                try:
                    for n, client in enumerate(clients):
                        client.settimeout(3)
                        client.sendall(bytes([n]))
                        self.assertEqual(client.recv(1), bytes([n]))
                finally:
                    for client in clients:
                        client.close()
                    worker.join(timeout=3)
                    for peer in peers:
                        peer.close()
            self.assertFalse(path.exists())
            stats = json.loads(proxy.stats.read_text())
            self.assertEqual(len(stats['connections']), 2)
            self.assertEqual(stats['up']['bytes'], 2)
            self.assertEqual(stats['down']['bytes'], 2)

    def test_real_connections_share_rate_and_a_lone_one_uses_it_all(self):
        for count in (1, 2):
            with socket.socket() as listener, tempfile.TemporaryDirectory(dir=ROOT / 'tmp', prefix='t1-rate-') as directory:
                listener.bind(('127.0.0.1', 0))
                listener.listen()
                start = threading.Barrier(count)
                total = 384_000
                errors, rates = [], []

                def source():
                    try:
                        peer, _ = listener.accept()
                        with peer:
                            start.wait(timeout=5)
                            peer.sendall(b'x' * total)
                    except Exception as error:
                        errors.append(error)

                def receive(client):
                    try:
                        with client:
                            client.settimeout(10)
                            received = 0
                            first = None
                            while data := client.recv(65536):
                                self.assertEqual(data, b'x' * len(data))
                                first = first or time.monotonic()
                                received += len(data)
                            rates.append(received / (time.monotonic() - first))
                            self.assertEqual(received, total)
                    except Exception as error:
                        errors.append(error)

                sources = [threading.Thread(target=source, daemon=True) for _ in range(count)]
                for worker in sources:
                    worker.start()
                with SessionProxy(Path(directory) / 'rate.sock', 'slow-128', loss=0) as proxy:
                    clients = [proxy.connect('127.0.0.1', listener.getsockname()[1]) for _ in range(count)]
                    readers = [threading.Thread(target=receive, args=(client,), daemon=True) for client in clients]
                    for worker in readers:
                        worker.start()
                    for worker in sources + readers:
                        worker.join(timeout=12)
                        self.assertFalse(worker.is_alive(), 'rate check did not finish')
                self.assertEqual(errors, [])
                self.assertEqual(len(rates), count)
                for rate in rates:
                    self.assertAlmostEqual(rate, 128_000 / count, delta=128_000 / count * .2)


if __name__ == '__main__':
    unittest.main()
