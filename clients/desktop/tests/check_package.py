#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Verify each desktop package against the same Linux build, before signing."""
import argparse
import gzip
import os
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZipFile


def appimage(temp, version):
    image = Path('build/linux/rmde-client-linux-x86_64.AppImage').resolve()
    with image.open('rb') as stream:
        header = stream.read(20)
    assert header[:11] == b'\x7fELF\x02\x01\x01\x00AI\x02' and header[18:20] == b'\x3e\x00'
    assert os.access(image, os.X_OK)
    env = dict(os.environ, TMPDIR=str(temp), RDECLIENT_ASKPASS='0')
    subprocess.run([image, '--appimage-extract'], cwd=temp, env=env, check=True,
                   stdout=subprocess.DEVNULL, timeout=30)
    root = temp / 'squashfs-root'
    app = Path('clients/desktop/app/linux')
    data = Path('clients/desktop/data')
    doc = root / 'usr/share/doc/rmde-client'
    assert (root / 'AppRun').read_bytes() == (app / 'AppRun').read_bytes()
    assert os.access(root / 'AppRun', os.X_OK)
    assert (root / 'rmde-client.desktop').read_bytes() == (data / 'rdeclient.desktop').read_bytes()
    assert (root / 'rmde-client.svg').read_bytes() == (data / 'rdeclient.svg').read_bytes()
    assert (root / '.DirIcon').samefile(root / 'rmde-client.svg')
    assert (doc / 'LICENSE').read_bytes() == Path('LICENSE').read_bytes()
    assert (doc / 'appimage-runtime.txt').read_bytes() == (app / 'appimage-runtime.txt').read_bytes()
    # CI and rootless containers can run this path without /dev/fuse.
    assert subprocess.check_output([image, '--appimage-extract-and-run', '--version'],
                                   env=env, timeout=30) == version
    return root


def check(platform):
    bundle = Path('build/payload')
    server = (bundle / 'rmde-server.gz').read_bytes()
    raw = gzip.decompress(server)
    strike = Path('build/fonts/rmde-mono-14.rdf').read_bytes()
    assert strike.startswith(b'RDF1') and raw.count(strike) == 1, 'font strike differs from the server'
    notice = (bundle / 'NOTICE').read_bytes()
    for name in (b'RMDE Mono', b'Droid Sans Mono', b'Droid Sans Fallback'):
        assert name in notice, f'missing font attribution for {name!r}'
    revision, epoch = (bundle / 'version').read_text().split()
    assert revision == subprocess.check_output(['git', 'rev-parse', '--short=12', 'HEAD'], text=True).strip()
    assert epoch == subprocess.check_output(['git', 'log', '-1', '--format=%ct'], text=True).strip()
    stamp = f'({revision}) build {epoch} protocol '.encode()

    if platform in ('linux', 'deb'):
        host = Path('server/rdehost/target/x86_64-unknown-linux-musl/release/rdehost')
        assert raw == host.read_bytes()
        version = subprocess.check_output([host, '--version'])
        assert stamp in version
        version = version.replace(b'rmde-server', b'rmde-client')
        with tempfile.TemporaryDirectory(dir='tmp') as temp:
            root = Path(temp).resolve()
            if platform == 'linux':
                root = appimage(root, version)
                assert (root / 'usr/share/doc/rmde-client/NOTICE').read_bytes() == notice
            else:
                package = 'build/deb/rmde-client_amd64.deb'
                subprocess.run(['dpkg-deb', '-x', package, root], check=True)
                assert notice in (root / 'usr/share/doc/rmde-client/copyright').read_bytes()
            client = root / 'usr/bin/rmde-client'
            assert subprocess.check_output([client, '--version']) == version
            code = client.read_bytes()
            binary = Path('clients/desktop/target/x86_64-unknown-linux-gnu/release/rdeclient')
            assert code == binary.read_bytes(), 'package differs from the Linux release binary'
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
    parser.add_argument('platform', choices=['linux', 'deb', 'windows', 'macos'])
    if not __debug__:
        parser.error('run this check without Python optimizations')
    check(parser.parse_args().platform)
