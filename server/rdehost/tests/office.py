#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Optional Firefox, Writer and Calc workflow. Run via bear_tests.py exec."""
import argparse
import base64
from contextlib import contextmanager
import json
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
import zipfile

from test_support import scratch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'clients/desktop/tests'))
from control_client import Control
from native_checks import click, key

HOST = ROOT / 'server/rdehost/target/x86_64-unknown-linux-musl/release/rdehost'
CLIENT = ROOT / 'clients/desktop/target/release/rdeclient'
NOTE = 'North hub shipped all priority orders on time.'


def document(path):
    """Start with editable private documents so Ctrl+S exercises real writes."""
    sheet = path.suffix == '.ods'
    kind = 'spreadsheet' if sheet else 'text'
    mime = 'application/vnd.oasis.opendocument.' + kind
    body = ('<table:table table:name="Dispatch"><table:table-column/><table:table-row>'
            '<table:table-cell office:value-type="string"><text:p>Orders</text:p>'
            '</table:table-cell></table:table-row></table:table>' if sheet else
            '<text:p>Weekly operations report</text:p><text:p/>')
    with zipfile.ZipFile(path, 'w') as archive:
        archive.writestr('mimetype', mime)
        archive.writestr('META-INF/manifest.xml', f'''
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
<manifest:file-entry manifest:media-type="{mime}" manifest:full-path="/"/>
<manifest:file-entry manifest:media-type="text/xml" manifest:full-path="content.xml"/>
</manifest:manifest>''')
        archive.writestr('content.xml', f'''
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
 xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" office:version="1.3">
<office:body><office:{kind}>{body}</office:{kind}></office:body></office:document-content>''')


def paragraphs(path):
    with zipfile.ZipFile(path) as archive:
        xml = ET.fromstring(archive.read('content.xml'))
    return '\n'.join(''.join(p.itertext()) for p in xml.iterfind('.//{*}p'))


def wait(condition, description, timeout=10):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        result = condition()
        if result:
            return result
        time.sleep(.05)
    raise AssertionError(f'Timed out waiting for {description}')


class Office:
    def __init__(self, x11):
        self.work = Path(tempfile.mkdtemp(prefix='office-', dir=scratch()))
        self.runtime = ['--runtime', str(self.work)]
        self.env = ['LC_ALL=C.UTF-8', 'GSETTINGS_BACKEND=memory',
                    'http_proxy=http://127.0.0.1:1', 'https_proxy=http://127.0.0.1:1']
        if x11:
            self.env += ['MOZ_ENABLE_WAYLAND=0', 'GDK_BACKEND=x11']
        self.bridge = self.work / 'bridge'
        self.bridge.write_text('#!/bin/sh\nexec ' + shlex.join([str(HOST), 'serve-stdio', *self.runtime]) + '\n')
        self.bridge.chmod(0o700)

    def command(self, op, *args):
        return subprocess.check_output([HOST, op, *self.runtime, *args], timeout=15)

    @contextmanager
    def desktop(self):
        config = self.work / 'config.json'
        config.write_text(json.dumps(dict(demo=False, width=1440, height=900, autostart=[])))
        config.chmod(0o600)
        with (self.work / 'daemon.log').open('wb') as log:
            host = subprocess.Popen([HOST, 'daemon', *self.runtime, '--config', config],
                                    stdout=log, stderr=log)
            try:
                wait((self.work / 'attach.sock').exists, 'private desktop')
                yield
            finally:
                if host.poll() is None:
                    self.command('stop')
                assert host.wait(timeout=15) == 0

    @contextmanager
    def viewer(self, name):
        path = self.work / (name + '.control')
        with (self.work / (name + '.log')).open('wb') as log:
            client = subprocess.Popen([CLIENT, '--headless', '--control-file', path,
                                       '--ssh-program', self.bridge, 'localhost'], stdout=log, stderr=log)
            try:
                wait(path.exists, 'control file')
                self.control = Control(json.loads(path.read_text()))
                try:
                    self.control.request('wait', media_frames=1)
                    yield
                except Exception:
                    self.snapshot('failure')
                    raise
                finally:
                    try:
                        self.control.request('close', timeout=5)
                    finally:
                        self.control.close()
                assert client.wait(timeout=8) == 0
            finally:
                if client.poll() is None:
                    client.kill()
                    client.wait()

    def snapshot(self, name):
        image = self.control.request('snapshot')
        (self.work / (name + '.png')).write_bytes(base64.b64decode(image['png']))

    def windows(self):
        status = json.loads(self.command('status'))
        assert status['attached'] and status['window_stream']['vp8_errors'] == 0
        windows = status['scene']['windows']
        assert not any(w['app_id'] == 'shell:popup' for w in windows), windows
        return [w for w in windows if not w['app_id'].startswith('shell:')]

    def focus(self, **match):
        def check():
            return next((w for w in self.windows() if w['focused'] and not w['minimized']
                         and all(w[k] == v for k, v in match.items())), None)
        return wait(check, f'focus {match}')

    def launch(self, title, *argv):
        self.command('launch', '/usr/bin/env', *self.env, *argv)
        window = wait(lambda: next((w for w in self.windows() if w['focused'] and title in w['title']), None),
                      title, 20)
        self.control.request('wait', idle_ms=300, timeout_ms=8000)
        return window['id']

    def close(self, ident, *, prompt=False):
        window = self.focus(id=ident)
        assert window['decoration'] == 'server-side', window
        x, y, width, _ = window['rect']
        # A maximized caption should reach the very corner of the desktop.
        position = (1439, 0) if window['maximized'] else (x + width - 23, y - 15)
        click(self.control, *position)
        if prompt:
            return self.focus(parent=ident)
        wait(lambda: all(w['id'] != ident for w in self.windows()), 'close ' + window['title'])

    def cancel(self, parent, dialog, *, chooser=False):
        if dialog['decoration'] == 'server-side':
            self.close(dialog['id'])
        else:
            # GTK's file chooser and save prompt have a Cancel action and no X.
            x, y, width, height = dialog['rect']
            pos = (x + 46, y + 19) if chooser else (x + width // 2, y + height - 20)
            click(self.control, *pos)
        self.focus(id=parent)
        assert all(w['id'] != dialog['id'] for w in self.windows())

    def copy(self, expected):
        key(self.control, 46, 29)
        def read():
            text = self.control.request('clipboard_get')['text']
            return text if expected in text else None
        return wait(read, 'clipboard contents')

    def type_text(self, text):
        for char in text:
            self.control.request('type', text=char)
            time.sleep(.06)

    def run(self):
        report = self.work / 'Weekly report.odt'
        totals = self.work / 'Dispatch.ods'
        document(report)
        document(totals)
        page = self.work / 'dispatch.html'
        page.write_text(f'<title>Weekly dispatch</title><p>Monday 12, Tuesday 22, Wednesday 17</p>'
                        f'<textarea autofocus readonly>{NOTE}</textarea>')
        profile = self.work / 'firefox'
        profile.mkdir()
        prefs = {'browser.shell.checkDefaultBrowser': False, 'browser.aboutwelcome.enabled': False,
                 'browser.startup.homepage_override.mstone': 'ignore', 'browser.startup.page': 0,
                 'network.proxy.type': 1, 'network.proxy.http': '127.0.0.1', 'network.proxy.http_port': 1,
                 'network.proxy.ssl': '127.0.0.1', 'network.proxy.ssl_port': 1,
                 'network.captive-portal-service.enabled': False, 'network.connectivity-service.enabled': False}
        (profile / 'user.js').write_text(''.join(
            f'user_pref({json.dumps(k)}, {json.dumps(v)});\n' for k, v in prefs.items()))
        office = ['libreoffice', '-env:UserInstallation=' + (self.work / 'office').as_uri(),
                  '--nologo', '--nofirststartwizard', '--norestore']
        with self.viewer('work'):
            c = self.control
            browser = self.launch('Weekly dispatch', 'firefox', '-no-remote', '-profile', str(profile), page.as_uri())
            key(c, 30, 29)  # Ctrl+A
            self.copy(NOTE)
            writer = self.launch(report.name, *office, str(report))
            key(c, 107, 29)  # Ctrl+End
            key(c, 47, 29)  # Ctrl+V
            c.request('wait', idle_ms=200)
            key(c, 28)
            self.type_text('Orders processed')
            dialog = self.close(writer, prompt=True)
            self.snapshot('confirmation')
            self.cancel(writer, dialog)
            assert NOTE not in paragraphs(report), 'Cancel wrote the document'
            self.type_text(' this week ')
            key(c, 24, 29)  # Ctrl+O
            self.cancel(writer, self.focus(parent=writer), chooser=True)
            calc = self.launch(totals.name, *office, str(totals))
            key(c, 102, 29)  # Ctrl+Home
            key(c, 108)
            for value in ['12', '22', '17', '=SUM(A2:A4)']:
                self.type_text(value)
                key(c, 28)
            key(c, 103)
            assert self.copy('51').strip() == '51'
            key(c, 31, 29)  # Ctrl+S
            wait(lambda: '51' in paragraphs(totals), 'saved formula result')
            key(c, 1)
            key(c, 15, 56)  # Alt+Tab
            self.focus(id=writer)
            for modifier in (29, 42, 56):
                c.request('key', key=modifier, pressed=True)
            key(c, 47)  # Paste unformatted
            for modifier in (56, 42, 29):
                c.request('key', key=modifier, pressed=False)
            c.request('wait', idle_ms=200)
            self.type_text(' orders.')
            self.snapshot('draft')

        wait(lambda: not json.loads(self.command('status'))['attached'], 'detach')
        with self.viewer('resume'):
            c = self.control
            assert {w['id'] for w in self.windows()} == {browser, writer, calc}
            self.focus(id=writer)
            key(c, 107, 29)
            self.type_text(' Checked.')
            key(c, 31, 29)
            wait(lambda: 'Checked.' in paragraphs(report), 'saved report')
            saved = paragraphs(report)
            assert NOTE in saved and 'Orders processed this week 51 orders. Checked.' in saved, saved
            self.close(writer)
            self.close(calc)
            self.focus(id=browser)
            reopened = self.launch(report.name, *office, str(report))
            key(c, 30, 29)
            assert self.copy('Checked.').strip() == saved.strip()
            self.snapshot('reopened')
            self.close(reopened)
            self.close(browser)
            assert not self.windows()
            print('PASS copy, cancel, formula, unsaved resume, save, reopen and close')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--x11', action='store_true', help='run the applications through Xwayland')
    test = Office(parser.parse_args().x11)
    with test.desktop():
        test.run()
