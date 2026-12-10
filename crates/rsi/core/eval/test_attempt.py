import copy
import json
import unittest
from pathlib import Path

from attempt import events, model_events


def log(text, reason="stop"):
    """Fixture encoder cross-checked by the shared Rust golden below."""
    return {
        "v": 2,
        "retain_context": True,
        "records": [
            {
                "k": "event",
                "t": 10,
                "e": {"type": "content_started", "index": 0, "content": {"type": "text"}},
            },
            {
                "k": "text",
                "i": 0,
                "t0": 12,
                "s": [text],
            },
            {
                "k": "event",
                "t": 20,
                "e": {"type": "content_finished", "index": 0},
            },
            {
                "k": "event",
                "t": 22,
                "e": {"type": "finished", "reason": reason, "replay": None},
            },
        ],
    }


class AttemptEvidence(unittest.TestCase):
    def test_rust_golden_preserves_unicode_clock_and_derived_coordinate(self):
        path = (
            Path(__file__).resolve().parents[3]
            / "rsi-agent/session-protocol/tests/fixtures/model-attempt-v2.json"
        )
        golden = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(log("界🦀", "max_tokens"), golden)
        decoded = list(events(golden))
        self.assertEqual([time for time, _ in decoded], [10, 12, 20, 22])
        self.assertEqual(decoded[1][1]["delta"]["value"], "界🦀")
        fact = dict(
            type="model_attempt_settled",
            seq=19,
            turn_id="turn",
            effect_id="effect",
            purpose="conversation",
            attempt=golden,
        )
        before = copy.deepcopy(fact)
        records = list(model_events([fact]))
        self.assertEqual([record["seq"] for record in records], [19] * 4)
        self.assertEqual([record["event_index"] for record in records], list(range(4)))
        self.assertEqual(fact, before)

    def test_large_text_payload_preserves_exact_unicode(self):
        text = "界🦀" * 40000
        decoded = list(events(log(text)))
        self.assertEqual(decoded[1][1]["delta"]["value"], text)

    def test_invalid_versions_runs_and_records_fail_closed(self):
        valid = log("text")
        for change in [
            dict(v=1),
            dict(v=True),
            dict(records=[]),
            dict(records=[{"k": "unknown"}]),
            dict(records=[{"k": "text", "i": 0, "t0": 0, "s": []}]),
            dict(records=[{"k": "text", "i": 0, "t0": 0, "dt": [1], "s": ["a"]}]),
            dict(
                records=[
                    {"k": "text", "i": 0, "t0": 1, "s": ["a"]},
                    {"k": "text", "i": 0, "t0": 2, "s": ["b"]},
                    {"k": "event", "t": 3, "e": {"type": "finished", "reason": "stop", "replay": None}},
                ]
            ),
            dict(records=valid["records"][:-1]),
            dict(records=valid["records"] + [{"k": "event", "t": 23, "e": {"type": "content_finished", "index": 0}}]),
        ]:
            with self.assertRaises(ValueError):
                list(events({**valid, **change}))


if __name__ == "__main__":
    unittest.main()
