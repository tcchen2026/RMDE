# SPDX-License-Identifier: Apache-2.0
"""Shared bottleneck scheduling and per-connection ordered loss recovery."""
import collections
from dataclasses import dataclass, field
import random
import threading
import time

SEGMENT = 1448


@dataclass
class Request:
    link: object
    data: bytes
    pos: int = 0
    done: threading.Event = field(default_factory=threading.Event)


class SharedLink:
    """One directional rate, buffer and departure clock for a session."""

    def __init__(self, rate, buffer_s, blackouts, start):
        self.rate, self.buffer_s = rate, buffer_s
        self.blackouts, self.start = blackouts, start
        self.depart = start
        self.pending = collections.deque()
        self.cv = threading.Condition()
        self.dead = False
        self.worker = None
        self.max_backlog_s = 0.0

    def blackout_end(self, at):
        for begin, length in self.blackouts:
            if self.start + begin <= at < self.start + begin + length:
                at = self.start + begin + length
        return at

    def submit(self, link, data):
        request = Request(link, data)
        with self.cv:
            if self.dead or link.dead or not data:
                request.done.set()
            else:
                self.pending.append(request)
                if self.rate:
                    self.cv.notify_all()
                else:
                    # Unlimited links need no admission wait or scheduler hop.
                    while self.pending:
                        self.advance(time.monotonic())
        return request

    def advance(self, now):
        """Schedule one segment; return the earliest next admission time."""
        if not self.pending:
            return None
        if self.rate and self.depart - now > self.buffer_s:
            return self.depart - self.buffer_s
        request = self.pending.popleft()
        link = request.link
        if link.dead:
            request.done.set()
            return now
        take = min(SEGMENT - link.offset % SEGMENT, len(request.data) - request.pos)
        data = request.data[request.pos:request.pos + take]
        start = self.blackout_end(max(now, self.depart))
        self.depart = start + (take / self.rate if self.rate else 0)
        self.max_backlog_s = max(self.max_backlog_s, self.depart - now)
        link.schedule(data, self.depart, now, request.pos == 0)
        request.pos += take
        if request.pos == len(request.data):
            request.done.set()
        else:
            self.pending.append(request)
        return now

    def run(self):
        with self.cv:
            while not self.dead:
                now = time.monotonic()
                next_at = self.advance(now)
                if next_at is None:
                    self.cv.wait()
                elif next_at > now:
                    self.cv.wait(next_at - now)
                else:
                    # Let another connection submit while this one fills the buffer.
                    self.cv.release()
                    self.cv.acquire()

    def start_worker(self):
        self.worker = threading.Thread(target=self.run, daemon=True)
        self.worker.start()

    def stop(self):
        with self.cv:
            self.dead = True
            for request in self.pending:
                request.done.set()
            self.pending.clear()
            self.cv.notify_all()
        if self.worker:
            self.worker.join(timeout=2)


@dataclass
class Packet:
    sent: float
    jitter: float
    delay: float
    following: int = 0


class Link:
    """A connection's loss state and arrival queue, sharing a bottleneck."""

    def __init__(self, name, shared, one_way, jitter, loss, seed, connection=0,
                 loss_model='fast'):
        self.name, self.shared = name, shared
        self.one_way, self.jitter, self.loss = one_way, jitter, loss
        self.rtt, self.rto = 2 * one_way, max(.2, 4 * one_way)
        self.loss_model = loss_model
        # Connection zero keeps the original single-connection seed.
        self.rng = random.Random(f'{seed}:{name}' + (f':{connection}' if connection else ''))
        self.q = collections.deque()
        self.losses = collections.deque()
        self.cv = threading.Condition()
        self.offset = 0
        self.last_depart = shared.start
        self.last_arrival = shared.start
        self.packet = None
        self.eof = False
        self.dead = False
        self.stats = dict(bytes=0, segments=0, stalls=0, fast_retransmits=0,
                          tail_losses=0, stall_offsets=[], max_backlog_s=0.0)

    def put(self, data):
        self.shared.submit(self, data).done.wait()

    def schedule(self, data, departure, now, first_write):
        with self.cv:
            if self.dead:
                return
            first = self.offset % SEGMENT == 0 or (first_write and now > self.last_depart + .001)
            if first:
                if self.loss_model == 'fast':
                    while self.losses and departure > self.losses[0].sent + self.rtt:
                        self.losses.popleft()
                    for packet in self.losses:
                        packet.following += 1
                        if packet.following == 3:
                            packet.delay = self.rtt
                            self.stats['fast_retransmits'] += 1
                            self.stats['tail_losses'] -= 1
                    while self.losses and self.losses[0].following >= 3:
                        self.losses.popleft()
                jitter = self.rng.uniform(-self.jitter, self.jitter) if self.jitter else 0.0
                lost = bool(self.loss) and self.rng.random() < self.loss
                self.packet = Packet(departure, jitter, self.rto if lost else 0.0)
                self.stats['segments'] += 1
                if lost:
                    self.stats['stalls'] += 1
                    self.stats['tail_losses'] += 1
                    if len(self.stats['stall_offsets']) < 1000:
                        self.stats['stall_offsets'].append(self.offset)
                    if self.loss_model == 'fast':
                        self.losses.append(self.packet)
            self.q.append((departure + self.one_way + self.packet.jitter, self.packet, data))
            self.offset += len(data)
            self.last_depart = departure
            self.stats['bytes'] += len(data)
            self.stats['max_backlog_s'] = max(self.stats['max_backlog_s'], departure - now)
            self.cv.notify_all()

    def ready_at(self):
        at, packet, _ = self.q[0]
        return self.shared.blackout_end(max(at + packet.delay, self.last_arrival))

    def finish(self):
        with self.cv:
            self.eof = True
            self.cv.notify_all()

    def kill(self):
        with self.cv:
            self.dead = True
            self.q.clear()
            self.losses.clear()
            self.cv.notify_all()
        with self.shared.cv:
            self.shared.cv.notify_all()

    def drain(self, write, done):
        try:
            while True:
                with self.cv:
                    while not self.q and not (self.eof or self.dead):
                        self.cv.wait()
                    if self.dead or (not self.q and self.eof):
                        break
                    arrival = self.ready_at()
                    wait = arrival - time.monotonic()
                    if wait > 0:
                        self.cv.wait(wait)
                        continue
                    _, _, data = self.q.popleft()
                    self.last_arrival = arrival
                write(data)
        except OSError:
            pass
        finally:
            done()
