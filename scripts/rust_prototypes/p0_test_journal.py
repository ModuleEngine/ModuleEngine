import copy
import json
import tempfile
import unittest
from pathlib import Path

from p0_journal import SCHEMA, InvalidJournal, compare, load, validate


def fixture():
    initial = {"world": {"actor": {"x": 0, "opaque": {"null": None}}}, "state": {"counter": 0}}
    after = {"world": {"actor": {"x": 1, "opaque": {"null": None}}}, "state": {"counter": 1}}
    good = {"kind": "accepted", "code": "ok"}
    refused = {"kind": "rejected", "code": "late_failure"}
    return [
        {"schema": SCHEMA, "domain": "execution", "fixture_id": "late-refusal-v1", "seed": 42,
         "fixed_dt_ns": 16666667, "initial_tick": 0, "capabilities": ["world", "state", "events", "files"],
         "initial": dict(initial, files={"slot": "original bytes"}), "expected_outcomes": [good, refused],
         "provenance": {"source_sha": "a" * 40, "source_digest": "b" * 64, "variant": "reference",
                        "profile": "test", "optimization": "release", "observer_mode": "off"}},
        {"seq": 0, "tick": 1, "input": {"move": 1}, "outcome": good, "before": initial, "after": after,
         "commands": [{"kind": "move", "id": 1}], "events": [{"id": "moved", "sequence": 1}],
         "outputs": {"speed": 7.0}, "files": {"slot": "original bytes"}},
        {"seq": 1, "tick": 1, "input": {"late_failure": True}, "outcome": refused,
         "before": after, "after": copy.deepcopy(after), "commands": [], "events": [], "outputs": {},
         "files": {"slot": "original bytes"}},
    ]


class JournalContract(unittest.TestCase):
    def test_observer_identity_and_timing_are_not_game_state(self):
        reference = fixture()
        candidate = copy.deepcopy(reference)
        candidate[0]["provenance"]["variant"] = "candidate"
        candidate[0]["provenance"]["observer_mode"] = "on"
        candidate[1]["observations"] = {"pid": 123, "elapsed_ns": 80}
        self.assertTrue(compare(reference, candidate)["equivalent"])

    def test_missing_step_duplicate_tick_or_wrong_outcome_never_pass(self):
        for mutation in (lambda r: r.pop(), lambda r: r[1].update(tick=0),
                         lambda r: r[2].update(outcome={"kind": "accepted", "code": "ok"}),
                         lambda r: r[1].update(seq=1),
                         lambda r: r[2].update(outcome={"kind": "unknown", "code": "timeout"})):
            with self.subTest(mutation=mutation):
                records = fixture()
                mutation(records)
                with self.assertRaises(InvalidJournal):
                    validate(records)

    def test_late_rejection_cannot_publish_even_if_reference_does(self):
        for key, value in (("events", [{"id": "leak"}]), ("commands", [{"id": 1}]),
                           ("outputs", {"speed": 0}), ("files", {"slot": "overwritten"}),
                           ("after", {"world": {}, "state": {}})):
            with self.subTest(field=key):
                records = fixture()
                records[2][key] = value
                with self.assertRaises(InvalidJournal):
                    compare(records, records)

    def test_changed_inputs_or_lost_events_are_not_equivalence(self):
        for key, value in (("input", {"move": 2}), ("events", []), ("outputs", {"speed": 7})):
            candidate = fixture()
            candidate[1][key] = value
            with self.assertRaises(InvalidJournal):
                compare(fixture(), candidate)

    def test_different_fixture_is_insufficient_not_success(self):
        candidate = fixture()
        candidate[0]["fixture_id"] = "different-game"
        with self.assertRaises(InvalidJournal):
            compare(fixture(), candidate)

    def test_unknown_declared_code_or_unbound_source_is_not_evidence(self):
        records = fixture()
        unknown = {"kind": "rejected", "code": "anything"}
        records[0]["expected_outcomes"][1] = unknown
        records[2]["outcome"] = unknown
        with self.assertRaises(InvalidJournal):
            validate(records)
        records = fixture()
        records[0]["provenance"]["source_sha"] = "unknown"
        with self.assertRaises(InvalidJournal):
            validate(records)

    def test_json_duplicate_keys_and_nan_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "journal.jsonl"
            for text in ('{"seq":0,"seq":1}\n', '{"value":NaN}\n'):
                file.write_text(text, encoding="utf-8")
                with self.assertRaises(InvalidJournal):
                    load(file)


if __name__ == "__main__":
    unittest.main()
