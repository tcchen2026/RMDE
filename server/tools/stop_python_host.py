#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""End the retired Python desktop before starting rdehost."""
import argparse
import json
import os
from pathlib import Path
import socket
import stat
import struct
import sys


def request(runtime, action):
    info = runtime.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError('unsafe runtime directory: requires own UID, mode 0700 and no symlink')
    header = struct.Struct('!4sBBHII')
    payload = json.dumps({'version': 1, 'action': action}).encode()
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(5)
        connection.connect(str(runtime / 'attach.sock'))
        if struct.unpack('3i', connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[1] != os.getuid():
            raise PermissionError('peer UID mismatch')
        connection.sendall(header.pack(b'RDH1', 1, 1, 0, 0, len(payload)) + payload)
        with connection.makefile('rb') as stream:
            magic, version, kind, flags, seq, size = header.unpack(stream.read(header.size))
            if (magic, version, kind, flags, seq) != (b'RDH1', 1, 6, 0, 0) or size > 131072:
                raise ValueError('unexpected management reply')
            reply = json.loads(stream.read(size))
            if not isinstance(reply, dict):
                raise ValueError('management reply must be an object')
            return reply


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--runtime', type=Path, default=Path(f'/tmp/rdhost-{os.getuid()}'))
    parser.add_argument('--check', action='store_true', help='refuse while the old desktop answers')
    args = parser.parse_args()
    try:
        status = request(args.runtime, 'status')
        if args.check:
            raise ValueError('a desktop is running in the old runtime; run make stop-python before starting rdehost')
        if status.get('backend') not in ('wayland-shim', 'shim+x11-core-experimental'):
            raise ValueError(f"refusing to stop backend {status.get('backend')!r}")
        print(json.dumps(request(args.runtime, 'stop'), indent=2))
        return 0
    except (FileNotFoundError, ConnectionRefusedError) as error:
        if args.check:
            return 0
        message = 'desktop socket is missing' if isinstance(error, FileNotFoundError) else 'desktop connection refused'
    except TimeoutError:
        message = 'desktop request timed out'
    except (OSError, ValueError, struct.error) as error:
        message = str(error)
    print('stop-python: ' + ' '.join(message.splitlines()), file=sys.stderr)
    return 1


if __name__ == '__main__':
    sys.exit(main())
