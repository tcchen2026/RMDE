#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Verify every bundled Linux server and each desktop package before signing."""
import argparse
import gzip
import os
from pathlib import Path
import struct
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


# Rust target, ELF class, machine and optional version-test emulator.
SERVERS = {
    'x64': ('x86_64-unknown-linux-musl', 2, 62, []),
    'armv6': ('arm-unknown-linux-musleabihf', 1, 40, ['qemu-arm', '-cpu', 'arm1176']),
    'arm64': ('aarch64-unknown-linux-musl', 2, 183, ['qemu-aarch64']),
}


def check(platform, smoke_servers=False):
    bundle = Path('build/payload')
    strike = Path('build/fonts/rmde-mono-14.rdf').read_bytes()
    assert strike.startswith(b'RDF2'), 'invalid shared font'
    notice = (bundle / 'NOTICE').read_bytes()
    for name in (b'RMDE Mono', b'Droid Sans Mono', b'Droid Sans Fallback', b'libvpx'):
        assert name in notice, f'missing attribution for {name!r}'
    revision, epoch = (bundle / 'version').read_text().split()
    assert revision == subprocess.check_output(['git', 'rev-parse', '--short=12', 'HEAD'], text=True).strip()
    assert epoch == subprocess.check_output(['git', 'log', '-1', '--format=%ct'], text=True).strip()
    stamp = f'({revision}) build {epoch} protocol '.encode()

    servers = {}
    version = None
    for arch, (target, elf_class, machine, runner) in SERVERS.items():
        payload = bundle / arch
        servers[arch] = (payload / 'rmde-server.gz').read_bytes()
        raw = gzip.decompress(servers[arch])
        assert raw.startswith(b'\x7fELF' + bytes((elf_class, 1, 1))), f'{arch} ELF header mismatch'
        assert int.from_bytes(raw[18:20], 'little') == machine, f'{arch} machine mismatch'
        if arch == 'armv6':
            assert int.from_bytes(raw[36:40], 'little') & 0x400, 'ARM hard-float ABI required'
        checksum = subprocess.check_output(['cksum'], input=raw).split()
        assert checksum == (payload / 'cksum').read_bytes().split(), f'{arch} checksum mismatch'
        assert raw.count(strike) == 1, f'{arch} font mismatch'
        if platform in ('linux', 'deb') or smoke_servers:
            host = Path('server/rdehost/target') / target / 'release/rdehost'
            assert raw == host.read_bytes(), f'{arch} binary differs from the shared build'
            if not runner or smoke_servers:
                report = subprocess.check_output([*runner, host, '--version'], timeout=30)
                assert stamp in report and (version is None or report == version), (arch, report)
                version = report
    if platform == 'payload':
        print(f'Verified x64, ARMv6 and ARM64 servers, font and notices for {revision}')
        return
    if platform in ('linux', 'deb'):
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
    slices = {platform: code}
    if platform == 'macos':
        # Both Mach-O slices must work independently of the other.
        assert struct.unpack_from('>II', code) == (0xcafebabe, 2), 'expected a universal Mac client'
        slices = {}
        for index in range(2):
            cpu, _, offset, size, _ = struct.unpack_from('>IIIII', code, 8 + 20 * index)
            assert offset + size <= len(code)
            slices[hex(cpu)] = code[offset:offset + size]
        assert set(slices) == {'0x1000007', '0x100000c'}, 'expected x86_64 and arm64'
    for name, executable in slices.items():
        for arch, server in servers.items():
            assert executable.count(server) == 1, f'{name} missing or duplicate {arch} server'
        assert executable.count(strike) == 1, f'{name} wrong client font strike'
        assert revision.encode() in executable, f'{name} wrong client revision'
    print(f'{platform} package verified for {revision} including all three servers, font and notices')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('platform', choices=['payload', 'linux', 'deb', 'windows', 'macos'])
    parser.add_argument('--smoke-servers', action='store_true', help='run all three servers with --version on Linux')
    if not __debug__:
        parser.error('run this check without Python optimizations')
    check(**vars(parser.parse_args()))
