# SPDX-License-Identifier: Apache-2.0
"""Independent SSH captures, indexed before bytes reach the client."""
import json
import struct

VP8_DATA, VP8_END = 22, 23
MEDIA = (12, 13, 18, VP8_DATA, VP8_END)
LANE = 20


def streams(directory):
    captures = []
    for path in sorted(directory.glob('stream-*.rdh')):
        index = path.with_suffix('.jsonl')
        lines = index.read_bytes().splitlines(keepends=True)
        packets = []
        with path.open('rb') as source:
            for line in lines:
                if not line.endswith(b'\n'):
                    break
                entry = json.loads(line)
                header = source.read(16)
                assert len(header) == 16 and header[:4] == b'RDH1', path
                sequence, size = struct.unpack_from('!II', header, 8)
                payload = source.read(size)
                assert len(payload) == size and source.tell() == entry['end'], path
                if not packets and header[5] == 6 and sequence == 0:
                    choice = json.loads(payload)
                    assert 'takeover' in choice or choice.get('logged_out') is True, path
                    continue
                packets.append((entry['time'], header[5], sequence, payload))
        if not packets:
            continue
        assert packets[0][1] == 2, path
        welcome = json.loads(packets[0][3])
        lane = welcome.get('lane', 0)
        captures.append((lane, welcome['generation'], packets))
    control = [capture for capture in captures if capture[0] == 0]
    if not control:
        return {}
    generation = max(control, key=lambda capture: capture[2][0][0])[1]
    result = {}
    for lane, current, packets in captures:
        if current != generation:
            continue
        assert lane not in result, f'duplicate lane {lane}'
        result[lane] = packets
    return result


def ordered(directory, sequences):
    """Merge accepted prefixes; a replaced screen precedes its successor."""
    lanes = streams(directory)
    for lane, packets in lanes.items():
        for index, event in enumerate(packets):
            if event[1] in MEDIA and event[2] > sequences.get(str(lane), 0):
                lanes[lane] = packets[:index]
                break
    positions = {lane: 0 for lane in lanes}
    while True:
        candidates = []
        for lane, packets in lanes.items():
            index = positions[lane]
            if index == len(packets):
                continue
            event = packets[index]
            if lane and any(other and other < lane and positions[other] < len(lanes[other])
                            for other in lanes):
                continue
            candidates.append((event[0], lane, event))
        if not candidates:
            return
        _, lane, event = min(candidates)
        positions[lane] += 1
        if lane == 0 and event[1] == LANE:
            # The client applied whatever it accepted of a closed lane
            # before LANE, and nothing after.
            closed = json.loads(event[3])['closed']
            for late in lanes.get(closed, [])[positions.get(closed, 0):]:
                yield closed, late[1], late[2], late[3]
            positions[closed] = len(lanes.get(closed, []))
        yield lane, event[1], event[2], event[3]
