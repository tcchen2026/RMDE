#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Verify each desktop package against the same Linux build, before signing."""
import argparse
import gzip
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZipFile


def check(platform):
    bundle = Path('build/payload')
    server = (bundle / 'rmde-server.gz').read_bytes()
    raw = gzip.decompress(server)
    strike = Path('build/fonts/vibeoffice-mono-14.rdf').read_bytes()
    assert strike.startswith(b'RDF1') and raw.count(strike) == 1, 'font strike differs from the server'
    notice = (bundle / 'NOTICE').read_bytes()
    revision, epoch = (bundle / 'version').read_text().split()
    assert revision == subprocess.check_output(['git', 'rev-parse', '--short=12', 'HEAD'], text=True).strip()
    assert epoch == subprocess.check_output(['git', 'log', '-1', '--format=%ct'], text=True).strip()
    stamp = f'({revision}) build {epoch} protocol '.encode()

    if platform == 'linux':
        host = Path('server/rdehost/target/x86_64-unknown-linux-musl/release/rdehost')
        assert raw == host.read_bytes()
        version = subprocess.check_output([host, '--version'])
        assert stamp in version
        with tempfile.TemporaryDirectory(dir='tmp') as temp:
            subprocess.run(['dpkg-deb', '-x', 'build/deb/rmde-client_amd64.deb', temp], check=True)
            client = Path(temp) / 'usr/bin/rmde-client'
            assert subprocess.check_output([client, '--version']) == version.replace(b'rmde-server', b'rmde-client')
            assert notice in (Path(temp) / 'usr/share/doc/rmde-client/copyright').read_bytes()
            code = client.read_bytes()
    elif platform == 'windows':
        with ZipFile('build/windows/rmde-client-windows-x64.zip') as archive:
            assert archive.testzip() is None
            assert archive.read('NOTICE') == notice
            code = archive.read('rmde-client.exe')
            assert code == Path('build/windows/rmde-client.exe').read_bytes()
    else:
        with ZipFile('build/macos/rmde-client-macos-universal.zip') as archive:
            assert archive.testzip() is None
            assert archive.read('RMDE.app/Contents/Resources/NOTICE') == notice
            code = archive.read('RMDE.app/Contents/MacOS/rmde-client')
    copies = 2 if platform == 'macos' else 1
    assert code.count(server) == copies, 'wrong bundled server'
    assert code.count(strike) == copies, 'wrong client font strike'
    assert revision.encode() in code, 'wrong client revision'
    print(f'{platform} package verified for {revision} including the server, font and notices')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('platform', choices=['linux', 'windows', 'macos'])
    if not __debug__:
        parser.error('run this check without Python optimizations')
    check(parser.parse_args().platform)
