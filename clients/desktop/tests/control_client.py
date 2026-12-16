#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Small standard-library WebSocket client for RemoteDE's control tests."""
import base64
import hashlib
import json
import os
import socket
import struct
import time
from urllib.parse import urlsplit


class HandshakeError(Exception):
    def __init__(self, status):
        self.status = status
        super().__init__(f"WebSocket handshake: HTTP {status}")


class Control:
    def __init__(self, info, token=True):
        url = urlsplit(info['url'])
        assert url.scheme == 'ws' and url.hostname == '127.0.0.1'
        self.sock = socket.create_connection((url.hostname, url.port), timeout=5)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.serial = 0
        self.replies = {}
        self.events = []
        key = base64.b64encode(os.urandom(16)).decode()
        path = url.path
        if token is True:
            token = info['token']
        if token is not None:
            path += '?token=' + token
        try:
            self.sock.sendall((f'GET {path} HTTP/1.1\r\nHost: {url.netloc}\r\n'
                               'Upgrade: websocket\r\nConnection: Upgrade\r\n'
                               f'Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n'
                               'Origin: https://example.org\r\n\r\n').encode())
            header = bytearray()
            while not header.endswith(b'\r\n\r\n'):
                header.extend(self._read(1))
                assert len(header) <= 16384, 'oversize upgrade response'
            lines = header.decode().split('\r\n')
            status = int(lines[0].split()[1])
            if status != 101:
                raise HandshakeError(status)
            headers = {k.lower(): v.strip() for k, v in (line.split(':', 1) for line in lines[1:] if ':' in line)}
            expected = base64.b64encode(hashlib.sha1((key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()).decode()
            assert headers['sec-websocket-accept'] == expected
        except BaseException:
            self.sock.close()
            raise

    def _read(self, size):
        data = bytearray()
        while len(data) < size:
            part = self.sock.recv(size - len(data))
            if not part:
                raise EOFError('control connection closed')
            data.extend(part)
        return bytes(data)

    def _send(self, opcode, data):
        mask = os.urandom(4)
        size = len(data)
        header = bytes([0x80 | opcode])
        if size < 126:
            header += bytes([0x80 | size])
        elif size < 65536:
            header += bytes([0x80 | 126]) + struct.pack('!H', size)
        else:
            header += bytes([0x80 | 127]) + struct.pack('!Q', size)
        self.sock.sendall(header + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def receive(self, timeout=35):
        self.sock.settimeout(timeout)
        while True:
            flags, size = self._read(2)
            assert flags & 0x80 and not flags & 0x70, 'unexpected fragmented/control extension frame'
            assert not size & 0x80, 'server frame is masked'
            size &= 0x7f
            if size == 126:
                size = struct.unpack('!H', self._read(2))[0]
            elif size == 127:
                size = struct.unpack('!Q', self._read(8))[0]
            assert size <= 64 << 20, 'oversize control reply'
            data = self._read(size)
            opcode = flags & 15
            if opcode == 8:
                raise EOFError('WebSocket close')
            if opcode == 9:
                self._send(10, data)
                continue
            if opcode == 10:
                continue
            assert opcode == 1, f'unexpected opcode {opcode}'
            value = json.loads(data)
            if 'event' in value:
                self.events.append(value)
            else:
                self.replies[value['id']] = value
            return value

    def send(self, op, **fields):
        self.serial += 1
        self._send(1, json.dumps(dict(id=self.serial, op=op, **fields)).encode())
        return self.serial

    def reply(self, ident, timeout=35):
        end = time.monotonic() + timeout
        while ident not in self.replies:
            remaining = end - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f'control request {ident}')
            self.receive(remaining)
        value = self.replies.pop(ident)
        assert value['ok'], value
        return value

    def request(self, op, timeout=35, **fields):
        return self.reply(self.send(op, **fields), timeout)

    def close(self):
        self.sock.close()
