# SPDX-License-Identifier: Apache-2.0
"""Checks that the baseline observes glyphs and counts the intended window."""
from pathlib import Path
import io
import json
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

from PIL import Image, ImageDraw

from experience import Baseline, MeasurementFailure, ROOT, delivered_area, glyph_boxes, main, rgb_hash, summary
import experience_fixture


def load_tests(loader, tests, _pattern):
    tests.addTests(loader.loadTestsFromName('test_netsim'))
    tests.addTests(loader.loadTestsFromName('test_capture'))
    return tests


class Measurements(unittest.TestCase):
    def test_settle_waits_for_visible_work_and_acknowledgements_but_not_hidden_tiles(self):
        baseline = Baseline.__new__(Baseline)
        baseline.rtt, baseline.busy = 0, False
        baseline.c, baseline.h = Mock(), Mock()
        baseline.h.status.side_effect = [
            dict(in_flight=0, window_stream=dict(pending_tiles=4, hidden_dirty_tiles=3)),
            dict(in_flight=100, window_stream=dict(pending_tiles=3, hidden_dirty_tiles=3)),
            dict(in_flight=0, window_stream=dict(pending_tiles=3, hidden_dirty_tiles=3)),
        ]
        with patch('experience.time.sleep'):
            baseline.settle()
        self.assertEqual(baseline.h.status.call_count, 3)
        self.assertEqual(baseline.c.request.call_count, 3)

    def test_settle_bounds_pending_delivery_wait(self):
        baseline = Baseline.__new__(Baseline)
        baseline.rtt, baseline.busy = 0, False
        baseline.c, baseline.h = Mock(), Mock()
        baseline.h.status.return_value = dict(
            in_flight=1, window_stream=dict(pending_tiles=0, hidden_dirty_tiles=0))
        with patch('experience.time.sleep'), \
             patch('experience.time.monotonic', side_effect=[0, 0, 31]), \
             self.assertRaisesRegex(MeasurementFailure, 'delivery did not settle'):
            baseline.settle()

    def test_scroll_references_wait_for_changed_application_pixels(self):
        baseline = Baseline.__new__(Baseline)
        baseline.desktop_box = (0, 0, 1, 1)
        baseline.less, baseline.leave_less, baseline.key, baseline.c = Mock(), Mock(), Mock(), Mock()
        images = [Image.new('RGB', (1, 2), (n, 0, 0)) for n in range(31)]
        tray_only = images[1].copy()
        tray_only.putpixel((0, 1), (255, 255, 255))
        baseline.final = Mock(side_effect=[*images[:2], tray_only, *images[2:]])
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='hp-scroll-reference-') as directory:
            references = baseline.scroll_references(Path(directory))
        self.assertEqual(references, images)
        self.assertEqual(baseline.final.call_count, 32)
        self.assertEqual(baseline.key.call_count, 30)

    def test_reference_comparison_ignores_the_tray_but_keeps_application_pixels(self):
        baseline = Baseline.__new__(Baseline)
        baseline.desktop_box = (0, 0, 3, 2)
        reference = Image.new('RGB', (3, 3), 'white')
        changed = reference.copy()
        changed.paste('blue', (0, 2, 3, 3))
        self.assertEqual(baseline.desktop_pixels(reference), baseline.desktop_pixels(changed))
        changed.putpixel((1, 1), (0, 0, 0))
        self.assertNotEqual(baseline.desktop_pixels(reference), baseline.desktop_pixels(changed))

    def test_layout_ignores_shell_windows(self):
        baseline = Baseline.__new__(Baseline)
        baseline.h = Mock()
        baseline.h.status.return_value = {'scene': {'windows': [
            {'title': 'Taskbar', 'minimized': False},
            {'title': '', 'minimized': False},
            {'title': 'R4 A', 'minimized': False},
            {'title': 'Notes - Text editor', 'minimized': False},
        ]}}
        baseline.minimize_storm = Mock()
        baseline.focus = Mock()
        baseline.move = Mock()
        baseline.layout()
        self.assertEqual([c.args for c in baseline.focus.call_args_list], [('A',), ('notes',)])

    def test_title_point_uses_the_host_frame_for_a_decorated_window(self):
        baseline = Baseline.__new__(Baseline)
        baseline.h = Mock()
        baseline.h.status.return_value = {'scene': {'windows': [
            {'title': 'R4 A', 'app_id': 'xfce4-terminal', 'rect': [100, 100, 300, 200],
             'decoration': 'server-side', 'minimized': False},
            {'title': '', 'app_id': 'shell:frame', 'rect': [100, 68, 300, 32], 'minimized': False},
        ]}}
        x, y = baseline.title_point('A')
        self.assertTrue(100 < x < 400 and 68 < y < 100, (x, y))

    def test_resource_monitor_keeps_its_cadence_when_status_takes_time(self):
        clock = [10.0]

        def status(*_args, **_kwargs):
            clock[0] += .08
            return Mock(stdout='{}')

        def sleep(seconds):
            self.assertGreaterEqual(seconds, 0)
            clock[0] += seconds

        output = io.StringIO()
        with patch('experience_fixture.time.monotonic', side_effect=lambda: clock[0]), \
             patch('experience_fixture.time.sleep', side_effect=sleep), \
             patch('experience_fixture.subprocess.run', side_effect=status), \
             patch('experience_fixture.usage', return_value={}), patch('sys.stdout', output):
            experience_fixture.monitor(123, 60, Path('/fixture/rdehost'))
        samples = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertGreaterEqual(len(samples), 58)
        self.assertGreaterEqual(samples[-1]['time']-samples[0]['time'], 60)
        self.assertLessEqual(clock[0]-10, 61)

    @staticmethod
    def baseline():
        baseline = Mock(original=None, viewer=None, attached_at=0)
        baseline.final.return_value = Image.new('RGB', (1, 1))
        baseline.attach.return_value = 0
        baseline.await_pixels.return_value = {'ms': 3500}
        baseline.configure.return_value = {}
        baseline.calibrate.return_value = []
        baseline.typing.return_value = {'samples': []}
        baseline.storm.return_value = {'typing': {}, 'seconds': 60}
        baseline.received_bytes.return_value = 0
        baseline.measure.side_effect = lambda phase, action: Baseline.measure(baseline, phase, action)
        return baseline

    def test_failed_measurements_keep_elapsed_time_bytes_and_warmup_evidence(self):
        baseline = self.baseline()
        baseline.received_bytes.side_effect = [100, 1670100]
        details = dict(error='warm-up did not converge', ms=None, snapshots=55, bytes=1670000)
        action = Mock(side_effect=MeasurementFailure(details, 'warmup'))
        with patch('experience.time.monotonic', side_effect=[10, 35]):
            result = baseline.measure('W6', action)
        self.assertEqual(result['phase'], 'warmup')
        self.assertEqual(result['elapsed_ms'], 25000)
        self.assertEqual(result['bytes'], 1670000)
        self.assertEqual(result['details'], details)
        self.assertIsNone(result['ms'])

    def test_harness_bugs_abort_but_observation_timeouts_are_results(self):
        baseline = self.baseline()
        for error in (KeyError('bad field'), TypeError('bad call'), AssertionError('bad invariant'),
                      AssertionError(dict(error='unknown op'))):
            with self.assertRaises(type(error)):
                baseline.measure('W1', Mock(side_effect=error))
        for error in (TimeoutError('stalled'), EOFError('closed'),
                      AssertionError(dict(error='timed out'))):
            result = baseline.measure('W1', Mock(side_effect=error))
            self.assertTrue(result['error'])
            self.assertIn('bytes', result)
            self.assertIn('elapsed_ms', result)

    def test_storm_failure_does_not_skip_antialias_or_later_runs(self):
        baseline = self.baseline()
        baseline.storm.side_effect = [MeasurementFailure(dict(error='warm-up timed out', snapshots=55), 'warmup'), {}]
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='hp-failed-storm-') as directory:
            output = Path(directory)
            with patch('experience.Baseline', return_value=baseline), patch('experience.signal.signal'):
                main(['--profiles', 'lan', '--runs', '2', '--workloads', 'W1', 'W2', 'W4', 'W6', '--output', directory])
            records = list(output.glob('lan/run-*/W*.json'))
            self.assertEqual(len(records), 12)
            failure = json.loads((output/'lan/run-1-aa-off/W6.json').read_text())
            self.assertEqual(failure['phase'], 'warmup')
            self.assertEqual(failure['details']['snapshots'], 55)
            self.assertIn('elapsed_ms', failure)
            for path in records:
                self.assertEqual('error' in json.loads(path.read_text()), path.name == 'W6.json' and path.parent.name == 'run-1-aa-off')
            baseline.restore.assert_called()

    def test_attach_target_starts_at_welcome_and_keeps_total_time(self):
        baseline = self.baseline()
        baseline.attach.return_value = 10
        baseline.attached_at = 13
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='hp2-attach-') as directory:
            with patch('experience.Baseline', return_value=baseline), patch('experience.signal.signal'):
                main(['--profiles', 'lan', '--runs', '1', '--antialias', 'off',
                      '--workloads', 'W4', '--output', directory])
            result = json.loads((Path(directory)/'lan/run-1-aa-off/W4.json').read_text())
        self.assertEqual(result['ms'], 500)
        self.assertEqual(result['total_ms'], 3500)
        self.assertEqual(result['welcome_ms'], 3000)

    def test_failed_attach_or_workload_recovers_before_the_next_workload(self):
        for stage in ('attach', 'workload'):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='hp-recover-') as directory:
                baseline = self.baseline()
                if stage == 'attach':
                    baseline.await_pixels.side_effect = [dict(ms=None, error='attach timed out', bytes=6000), {'ms': 3500}]
                    failed_workload, recovered = 'W4', 'W1'
                else:
                    baseline.typing.side_effect = [MeasurementFailure('glyph timed out', 'warmup'), {'samples': []}]
                    failed_workload, recovered = 'W1', 'W2'
                with patch('experience.Baseline', return_value=baseline), patch('experience.signal.signal'):
                    main(['--profiles', 'lan', '--runs', '1', '--antialias', 'off',
                          '--workloads', 'W1', 'W2', 'W4', '--output', directory])
                output = Path(directory)/'lan/run-1-aa-off'
                self.assertEqual(len(list(output.glob('W*.json'))), 3)
                failure = json.loads((output/f'{failed_workload}.json').read_text())
                self.assertTrue(failure['error'])
                result = json.loads((output/f'{recovered}.json').read_text())
                self.assertNotIn('error', result)
                self.assertIn(f'recovery-{recovered}', result['references'])
                self.assertEqual(baseline.configure.call_count, 2)
                self.assertTrue((output/'references/attach.png').exists())

    def test_calibration_keeps_the_initial_block_cursor_in_its_readiness_reference(self):
        blank = Image.new('RGB', (180, 24), 'white')
        cleared = blank.copy()
        ImageDraw.Draw(cleared).rectangle((0, 2, 7, 20), fill='grey')
        typed = blank.copy()
        for n in range(20):
            ImageDraw.Draw(typed).rectangle((n*8+1, 5, n*8+5, 15), fill='black')
        baseline = Baseline.__new__(Baseline)
        baseline.clear = Mock()
        baseline.c = Mock()
        baseline.window = Mock(return_value={'rect': [0, 0, 180, 24]})
        baseline.final = Mock(side_effect=[cleared, blank, typed])
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='hp-calibrate-') as directory:
            glyphs = baseline.calibrate('A', Path(directory))
        box, expected, initial = glyphs[0]
        self.assertEqual(initial, cleared.crop(box).tobytes())
        self.assertNotEqual(initial, blank.crop(box).tobytes())
        self.assertNotEqual(initial, expected)
        self.assertEqual(len(glyphs), 20)

    def test_typing_uses_the_latched_client_clock_without_png(self):
        baseline = Baseline.__new__(Baseline)
        baseline.clear = Mock()
        baseline.window = Mock(return_value={'rect': [10, 20, 100, 80]})
        baseline.key = Mock(return_value={'queued_ms': 100.0})
        baseline.snapshot = Mock(side_effect=AssertionError('PNG observer used'))
        baseline.c = Mock()
        baseline.c.request.return_value = {'bytes_received': 500}
        baseline.c.reply.return_value = dict(frame_ms=100.375, media_frames=19,
                                           bytes_received=750, hash=rgb_hash(b'abc'))
        measured = baseline.typing('A', [((1, 2, 2, 3), b'abc', b'   ')]*20)
        self.assertEqual(measured['latency_ms']['p95'], .375)
        self.assertEqual(len(measured['samples']), 20)
        self.assertEqual(measured['samples'][0]['bytes'], 250)
        baseline.c.send.assert_called_with('rect_wait', x=11, y=22, width=1, height=1,
                                          hash='e71fa2190541574b', timeout_ms=25000)
        baseline.snapshot.assert_not_called()

    def test_resume_preserves_completed_records_and_prior_evidence(self):
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='r4-resume-test-') as temporary:
            output = Path(temporary)
            (output/'original-config.json').write_text('null\n')
            (output/'environment.json').write_text('{"harness":"original"}\n')
            for run, aa in ((1, 'off'), (1, 'on'), (2, 'off')):
                directory = output/'lan'/f'run-{run}-aa-{aa}'
                (directory/'references').mkdir(parents=True)
                (directory/'W1.json').write_text('{"completed":true}\n')
                (directory/'references/attach.png').write_bytes(b'original reference')
            before = {p: p.read_bytes() for p in output.rglob('*') if p.is_file()}
            baseline = self.baseline()
            with patch('experience.Baseline', return_value=baseline) as constructor, patch('experience.signal.signal'):
                main(['--resume', '--profiles', 'lan', '--workloads', 'W1', '--output', str(output)])
            baseline.configure.assert_called_once_with(True)
            self.assertEqual(baseline.typing.call_count, 2)
            self.assertEqual(constructor.call_args.args[0].parent, output)
            self.assertTrue(constructor.call_args.args[0].name.startswith('resume-'))
            for path, data in before.items():
                self.assertEqual(path.read_bytes(), data)
            result = json.loads((output/'lan/run-2-aa-on/W1.json').read_text())
            self.assertEqual((result['run'], result['antialias']), (2, 'on'))
            baseline.restore.assert_called()

    def test_netsim_records_counters_when_ssh_terminates_it(self):
        for signum in (signal.SIGHUP, signal.SIGTERM)*5:
            with socket.socket() as listener, tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='r4-proxy-') as directory:
                listener.bind(('127.0.0.1', 0))
                listener.listen()
                closed = []
                def echo():
                    conn, _ = listener.accept()
                    with conn:
                        conn.settimeout(5)
                        conn.sendall(conn.recv(1))
                        closed.append(conn.recv(1))
                worker = threading.Thread(target=echo)
                worker.start()
                stats = Path(directory)/'stats.json'
                process = subprocess.Popen([sys.executable, '-B', str(Path(__file__).with_name('netsim.py')),
                    '--profile', 'lan', '--stats', str(stats), '127.0.0.1', str(listener.getsockname()[1])],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                try:
                    process.stdin.write(b'x')
                    process.stdin.flush()
                    self.assertEqual(process.stdout.read(1), b'x')
                    process.send_signal(signum)
                    self.assertEqual(process.wait(timeout=5), 0)
                    result = json.loads(stats.read_text())
                    self.assertTrue(result['terminated'])
                    self.assertEqual(result['up']['bytes'], 1)
                    self.assertEqual(result['down']['bytes'], 1)
                finally:
                    if process.poll() is None:
                        process.kill()
                        process.wait()
                    process.stdin.close()
                    process.stdout.close()
                    worker.join(timeout=5)
                self.assertEqual(closed, [b''])

    def test_glyph_masks_exclude_the_cursor_and_spaces(self):
        blank = Image.new('RGB', (180, 24), 'white')
        ImageDraw.Draw(blank).rectangle((165, 2, 165, 20), fill='black')
        typed = blank.copy()
        draw = ImageDraw.Draw(typed)
        for n in range(20):
            draw.rectangle((n*8+1, 5, n*8+5, 15), fill='black')
        boxes = glyph_boxes(blank, typed)
        self.assertEqual(len(boxes), 20)
        for n, box in enumerate(boxes):
            self.assertGreaterEqual(box[0], n*8)
            self.assertLessEqual(box[2], n*8+8)
            self.assertNotEqual(blank.crop(box).tobytes(), typed.crop(box).tobytes())
        # The AA case has no empty column between neighbouring glyphs.
        joined = blank.copy()
        ImageDraw.Draw(joined).rectangle((1, 5, 160, 15), fill='grey')
        self.assertEqual(len(glyph_boxes(blank, joined)), 20)
        with self.assertRaises(MeasurementFailure):
            glyph_boxes(blank, blank)

    def test_storm_video_counts_only_complete_frames_but_charges_every_fragment(self):
        rect = [0, 0, 640, 360]
        scene = struct.pack('!IIIIiiHHB', 1, 1, 7, 1, *rect, 0)
        def fragment(index, offset):
            return struct.pack('!IIIIHHHHHHII', 7, 1, 3, index, 64, 0, 320, 192, 160, 96, 24, offset) + bytes(12)
        packets = {0: [(0, 12, 1, scene)], 1: [(0, 22, 1, fragment(1, 0)),
            (1, 22, 2, fragment(1, 12)), (2, 22, 3, fragment(2, 0))]}
        with patch('experience.streams', return_value=packets):
            result = delivered_area(None, {}, None, rect)
        self.assertEqual(result['pixels'], 320 * 192)
        self.assertEqual(result['video_frames'], 1)
        self.assertEqual(result['bytes'], 3 * (16 + 36 + 12))

    def test_storm_area_uses_scene_id_and_complete_frames_in_the_interval(self):
        from test_capture import frame, write_stream
        rect = [640, 40, 1280, 757]
        scene = frame(12, 1, struct.pack('!II', 1, 2) + struct.pack('!IIiiHHB', 7, 1, *rect, 1)
                      + struct.pack('!IIiiHHB', 9, 1, 16, 40, 794, 600, 1))
        tile = lambda seq, ident: frame(13, seq, struct.pack('!IIHHHHB', ident, 1, 0, 0, 64, 32, 0))
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='r4-count-') as directory:
            path = Path(directory)
            write_stream(path, 0, [(0, frame(2, 0, b'{"generation":7}')), (1, scene)])
            write_stream(path, 1, [(0, frame(2, 0, b'{"generation":7,"lane":1}')),
                         (2, tile(1, 7)), (3, tile(2, 9)), (4, tile(3, 7)), (5, tile(4, 7))],
                         partial=tile(5, 7)[:20])
            result = delivered_area(path, {'0':1, '1':1}, {'0':1, '1':3}, rect)
        self.assertEqual(result['tiles'], 1)
        self.assertEqual(result['pixels'], 2048)
        self.assertEqual(result['bytes'], len(tile(3, 7)))
        self.assertAlmostEqual(result['full_window_equivalents'], 2048/(1280*757))

    def test_p95_is_nearest_rank_and_missing_samples_remain_missing(self):
        self.assertEqual(summary([dict(ms=n) for n in range(1, 21)], 'ms')['p95'], 19)
        self.assertIsNone(summary([dict(ms=None, error='closed')], 'ms'))

    def test_packed_cells_count_as_what_they_show_of_the_present_epoch(self):
        rect = [0, 0, 384, 64]
        scene = struct.pack('!IIIIiiHHB', 1, 1, 2, 4, *rect, 0)
        def tile(epoch, encoding, body):
            return struct.pack('!IIHHHHB', 2, epoch, *rect, encoding) + body
        # Joint cells give their count less 1 in the second byte, whatever is in the first.
        joint = bytes([0xb9, 6]) + bytes(20)
        # Cells 0, 1, 2, 4 and 5, which the viewer keeps and then gets back.
        kept = bytes.fromhex('7db907bb10cd87324b')
        packets = {0: [(0, 2, 0, b'{"pixel_format":"RGB565"}'), (0, 12, 1, scene)],
                   1: [(0, 13, 1, tile(3, 8, joint)), (1, 13, 2, tile(4, 8, joint)),
                       (2, 13, 3, tile(4, 9, kept)), (3, 13, 4, tile(4, 10, kept))]}
        with patch('experience.streams', return_value=packets):
            result = delivered_area(None, {}, None, rect)
        self.assertEqual(result['tiles'], 3)
        self.assertEqual(result['pixels'], (7 + 5) * 64 * 32)

    def test_delivery_time_keeps_the_full_pixel_check_and_snapshot_duration(self):
        baseline = Baseline.__new__(Baseline)
        baseline.c = Mock()
        baseline.c.request.return_value = dict(state='attached', bytes_received=42, media_frames=1)
        baseline.snapshot = Mock(return_value=('pixels', 1, 338.25))
        with patch('experience.time.monotonic', side_effect=[1, 1.34, 1.38]):
            result = baseline.await_pixels(lambda image: image == 'pixels', 1, 0, queued_ms=20)
        self.assertAlmostEqual(result['delivery_ms'], 318.25)
        self.assertAlmostEqual(result['ms'], 380)
        self.assertAlmostEqual(result['snapshot_ms'], 40)


if __name__ == '__main__':
    unittest.main()
