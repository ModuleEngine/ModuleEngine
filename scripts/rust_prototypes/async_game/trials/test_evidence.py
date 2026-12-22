"""Offline negative controls; no process, window or native compilation."""
import copy
import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from client import Client
from evidence import (EvidenceError, distribution, equal_tick_stream,
                      mutation_controls, paced_evidence, value_sha256)


class EvidenceTests(unittest.TestCase):
    def test_complete_stream_rejects_loss_repeat_and_corruption(self):
        rows = [{"attempt": 1, "input": {"x": 1}, "snapshot": {"accepted": True}},
                {"attempt": 2, "input": {"x": -1}, "snapshot": {"accepted": False}}]
        self.assertEqual(equal_tick_stream(rows, copy.deepcopy(rows))["records"], 2)
        self.assertEqual(set(mutation_controls(rows).values()), {"rejected"})
        changed = copy.deepcopy(rows)
        changed[1]["input"]["x"] = 1
        with self.assertRaises(EvidenceError):
            equal_tick_stream(rows, changed)

    def test_empty_stream_is_not_admission(self):
        with self.assertRaises(EvidenceError):
            mutation_controls([])

    def test_p50_midpoint_and_tail_nearest_rank(self):
        values = list(range(1, 101))
        row = distribution(values)
        self.assertEqual((row["p50"], row["p95"], row["p99"], row["maximum"]),
                         (50.5, 95, 99, 100))
        self.assertEqual(distribution([1, 9])["p50"], 5)

    def test_missing_invalid_or_nonfinite_samples_are_not_success(self):
        for values in ([], [None], [float("nan")], [float("inf")], [-1], [True]):
            with self.subTest(values=values), self.assertRaises(EvidenceError):
                distribution(values)

    def test_canonical_semantics_preserve_null_and_order(self):
        self.assertNotEqual(value_sha256({}), value_sha256({"x": None}))
        self.assertNotEqual(value_sha256([1, 2]), value_sha256([2, 1]))
        self.assertEqual(value_sha256({"x": 1, "y": 2}),
                         value_sha256({"y": 2, "x": 1}))

    def test_paced_liveness_rejects_slow_and_wrong_rate(self):
        nominal = [1e9 / 60] * 119
        self.assertAlmostEqual(paced_evidence(nominal)["actual_hz"], 60)
        for values in ([1e9 / 30] * 119, [*nominal[:-1], 3e9]):
            with self.assertRaises(EvidenceError):
                paced_evidence(values)
        with self.assertRaises(EvidenceError):
            paced_evidence([1e9 / 60 * 1.04] * 119, 1e9 / 60 * .98)


class WireTests(unittest.TestCase):
    @staticmethod
    def client(chunks):
        c = Client.__new__(Client)
        c.pending = bytearray()
        c.frame_header = None
        c.game_id = "fixture"
        c.session = 2
        c.messages = []
        c.states = []
        c.image_digest = hashlib.sha256()
        c.image_bytes = 0
        sequence = iter(chunks)
        def more(deadline):
            chunk = next(sequence)
            if isinstance(chunk, Exception):
                raise chunk
            c.pending.extend(chunk)
        c._more = more
        return c

    @staticmethod
    def state(**changes):
        row = dict(op="state", game_id="fixture", session=2, tick=1,
                   revision=1, paused=False, speed=1, last_applied=0,
                   frame_len=0)
        row.update(changes)
        return row

    def test_partial_frame_timeout_does_not_parse_payload_as_json(self):
        row = self.state()
        row["frame_len"] = 57600
        pixels = bytes([123]) * 57600
        c = self.client([json.dumps(row).encode() + b"\n" + pixels[:3],
                         TimeoutError("deliberate"), pixels[3:]])
        with self.assertRaises(TimeoutError):
            c.receive()
        self.assertEqual(c.receive(), row)
        self.assertEqual(c.image_bytes, 57600)
        self.assertEqual(c.states[0]["frame_sha256"], hashlib.sha256(pixels).hexdigest())

    def test_foreign_session_and_oversized_frame_rejected(self):
        for field, value in (("session", 1), ("game_id", "other"),
                             ("frame_len", 9999999)):
            row = self.state()
            row[field] = value
            c = self.client([json.dumps(row).encode() + b"\n"])
            with self.subTest(field=field), self.assertRaises(EvidenceError):
                c.receive()

    def test_state_regression_rejected(self):
        first = self.state()
        second = dict(first, tick=0)
        c = self.client([json.dumps(first).encode() + b"\n" +
                         json.dumps(second).encode() + b"\n"])
        c.receive()
        with self.assertRaises(EvidenceError):
            c.receive()


if __name__ == "__main__":
    unittest.main()
