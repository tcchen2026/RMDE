#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Start the release under xvfb-run without FUSE or a live SSH account."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from gui_common import find_window, keys, xdotool


IMAGE = Path('build/linux/rmde-client-linux-x86_64.AppImage').resolve()


def dialog(env, title, *args, password=None):
    with subprocess.Popen([IMAGE, '--appimage-extract-and-run', *args],
                          env=env, stdout=subprocess.PIPE, text=True) as client:
        try:
            window = find_window(title)
            if password:
                xdotool('windowfocus', '--sync', window)
                xdotool('type', '--delay', 15, password)
                keys(window, 'Return')
            else:
                keys(window, 'Escape')
            out, _ = client.communicate(timeout=15)
            assert client.returncode == 0, client.returncode
            assert out.strip() == (password or ''), 'unexpected output from AppRun'
        finally:
            if client.poll() is None:
                client.kill()


def main():
    with tempfile.TemporaryDirectory(dir='tmp') as directory:
        home = Path(directory).resolve()
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / 'config'),
                   GDK_BACKEND='x11', GTK_A11Y='none', GSK_RENDERER='cairo',
                   TMPDIR=str(home), RDECLIENT_ASKPASS='0')
        dialog(env, '^RMDE Connection$', '-F', 'none')
        dialog(dict(env, RDECLIENT_ASKPASS='1'), '^RMDE$', "user@example.org's password: ",
               password='fixture-only')
        # Hide ssh and capture the native error message in a private directory.
        for tool in ('dirname', 'readlink'):
            (home / tool).symlink_to(shutil.which(tool))
        env['PATH'] = str(home)
        helper = home / 'zenity'
        helper.write_text('#!/bin/sh\nprintf "%s" "$*" > "$HOME/message"\n')
        helper.chmod(0o700)
        message = home / 'message'
        command = [IMAGE, '--appimage-extract-and-run']
        result = subprocess.run(command, env=env, capture_output=True, timeout=15)
        assert result.returncode != 0 and b'OpenSSH' in result.stderr, result
        assert 'OpenSSH' in message.read_text()
        message.unlink()
        result = subprocess.run([*command, '--headless', '--control-file', 'control', 'example.org'],
                                env=env, capture_output=True, timeout=15)
        assert result.returncode != 0 and b'OpenSSH' in result.stderr and not message.exists()
        help_text = subprocess.check_output([*command, '--help'], env=env, timeout=15)
        assert b'GTK 4.' in help_text
    print('PASS AppImage login, askpass, missing OpenSSH and help')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Run this check without Python optimizations')
    main()
