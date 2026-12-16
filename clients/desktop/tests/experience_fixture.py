#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""App fixtures and an unshaped resource sampler for the test baseline."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'server/rdehost/tests'))
from test_accounts import current


def runtime():
    return current().runtime / 'r4'


def usage(pid):
    fields = Path(f'/proc/{pid}/stat').read_text().rpartition(')')[2].split()
    return dict(ticks=int(fields[11]) + int(fields[12]),
                rss=int(fields[21]) * os.sysconf('SC_PAGE_SIZE'))


def terminal(name):
    config = runtime() / name / 'xfce4/terminal'
    config.mkdir(parents=True, exist_ok=True)
    (config / 'terminalrc').write_text(
        '[Configuration]\nFontName=Monospace 10\nFontUseSystem=FALSE\n'
        'MiscCursorBlinks=FALSE\nMiscMenubarDefault=FALSE\n'
        'MiscToolbarDefault=FALSE\nMiscBordersDefault=TRUE\n'
        'ColorForeground=#eeeeeeeeeeee\nColorBackground=#222222222222\n'
        'BackgroundMode=TERMINAL_BACKGROUND_SOLID\nScrollingBar=TERMINAL_SCROLLBAR_NONE\n')
    env = dict(os.environ, XDG_CONFIG_HOME=str(runtime() / name), PS1='r4$ ',
               PROMPT_COMMAND='', HISTFILE='/dev/null', LESSHISTFILE='/dev/null',
               LESS='', TERM='xterm-256color')
    command = (['bash', '--noprofile', '--norc'] if name == 'A' else
               [sys.executable, '-B', str(Path(__file__).resolve()), 'output'])
    os.execvpe('xfce4-terminal', ['xfce4-terminal', '--disable-server',
        '--title', f'R4 {name}', '--geometry=75x22', '--hide-menubar',
        '--hide-toolbar', '--execute', *command], env)


def output():
    index = 0
    active = False
    while True:
        if (runtime() / 'output').exists():
            print(f'[{index:06d}] Compiling module_{index % 97:02d}: 124 tests passed, 0 failed', flush=True)
            index += 1
            active = True
        elif active:
            print('\x1b[2J\x1b[H', end='', flush=True)
            active = False
        time.sleep(.02)


def monitor(host_pid, seconds, binary):
    start = None
    while True:
        status = subprocess.run([str(binary), 'status'], capture_output=True, text=True, timeout=5)
        sample = dict(time=time.monotonic(), host=usage(host_pid), status=json.loads(status.stdout))
        if start is None:
            start = next_sample = sample['time']
        print(json.dumps(sample), flush=True)
        if sample['time'] - start >= seconds:
            break
        # Query time must not accumulate into a slower sampling interval.
        next_sample += 1
        time.sleep(max(0, next_sample-time.monotonic()))


if __name__ == '__main__':
    current()
    if sys.argv[1] in ('A', 'B'):
        terminal(sys.argv[1])
    elif sys.argv[1] == 'output':
        output()
    elif sys.argv[1] == 'monitor':
        monitor(int(sys.argv[2]), float(sys.argv[3]), sys.argv[4])
