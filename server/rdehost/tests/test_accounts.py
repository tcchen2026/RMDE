# SPDX-License-Identifier: Apache-2.0
"""Local destination selection and the remote test account's identity."""
from dataclasses import dataclass
import os
from pathlib import Path
import re


@dataclass(frozen=True)
class Account:
    name: str
    uid: int

    @property
    def destination(self):
        return self.name + '@localhost'

    @property
    def runtime(self):
        return Path(f'/tmp/rdehost-{self.uid}')

def _accounts():
    result = {}
    for line in Path(__file__).with_suffix('.inc').read_text().splitlines():
        if not line or line.startswith('//'):
            continue
        match = re.fullmatch(r'RDEHOST_TEST_ACCOUNT\(([a-z][a-z0-9]*), ([0-9]+)\)', line)
        if match is None:
            raise RuntimeError('invalid test account list')
        name, uid = match.groups()
        result[name] = Account(name, int(uid))
    return result


ACCOUNTS = _accounts()


def current():
    uid = os.getuid()
    if uid == os.geteuid():
        for account in ACCOUNTS.values():
            if uid == account.uid:
                return account
    raise RuntimeError('tests require matching real and effective UIDs from the test account list')


def selected(destination=None):
    if destination is None:
        destination = os.environ.get('RDEHOST_E2E_DEST', 'bear@localhost')
    for account in ACCOUNTS.values():
        if destination == account.destination:
            return account
    raise RuntimeError('test destination must be a listed account at localhost')
