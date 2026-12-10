"""Read bounded version-2 packed JSON attempt evidence without changing canonical Fact bytes."""

import json

STREAM_BYTES = 32 * 1024 * 1024 - 4096
STRUCTURAL_TYPES = {
    "content_started",
    "content_finished",
    "usage",
    "source",
    "warning",
    "finished",
    "failed",
}
DELTA_KINDS = {
    "text": "text",
    "reasoning": "reasoning",
    "tool_args": "tool_arguments",
}


def events(attempt):
    if (
        not isinstance(attempt, dict)
        or not ({"v", "retain_context", "records"} <= set(attempt) <= {"v", "retain_context", "scheduled_retry", "records"})
        or type(attempt["v"]) is not int
        or attempt["v"] != 2
        or type(attempt["retain_context"]) is not bool
        or not isinstance(attempt["records"], list)
        or not attempt["records"]
    ):
        raise ValueError("invalid compact attempt envelope")
    encoded = len(json.dumps(attempt, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))
    if encoded > STREAM_BYTES:
        raise ValueError("compact attempt exceeds capacity")

    elapsed = 0
    terminal = False
    previous_delta_key = None

    for record in attempt["records"]:
        if not isinstance(record, dict) or not isinstance(record.get("k"), str):
            raise ValueError("invalid attempt record")
        kind = record["k"]
        if kind in DELTA_KINDS:
            if not ({"k", "i", "t0", "s"} <= set(record) <= {"k", "i", "t0", "dt", "s"}):
                raise ValueError("invalid delta record fields")
            index = record["i"]
            t0 = record["t0"]
            fragments = record["s"]
            gaps = record.get("dt", [])
            if (
                type(index) is not int
                or not (0 <= index <= 2**32 - 1)
                or type(t0) is not int
                or not (0 <= t0 <= 2**64 - 1)
                or not isinstance(fragments, list)
                or not fragments
                or not isinstance(gaps, list)
                or len(gaps) != len(fragments) - 1
            ):
                raise ValueError("malformed delta run")
            delta_key = (kind, index)
            if previous_delta_key == delta_key:
                raise ValueError("noncanonical uncoalesced delta run")
            if terminal or t0 < elapsed:
                raise ValueError("event follows terminal or clock moved backwards")
            elapsed = t0
            delta_type = DELTA_KINDS[kind]
            for frag_idx, text in enumerate(fragments):
                if not isinstance(text, str):
                    raise ValueError("delta fragment must be a string")
                if frag_idx > 0:
                    gap = gaps[frag_idx - 1]
                    if type(gap) is not int or gap < 0:
                        raise ValueError("invalid delta gap")
                    elapsed += gap
                    if elapsed > 2**64 - 1:
                        raise ValueError("attempt clock overflow")
                yield elapsed, {
                    "type": "content_delta",
                    "index": index,
                    "delta": {"type": delta_type, "value": text},
                }
            previous_delta_key = delta_key
        elif kind == "event":
            if set(record) != {"k", "t", "e"}:
                raise ValueError("invalid structural record fields")
            t = record["t"]
            event = record["e"]
            if (
                type(t) is not int
                or not (0 <= t <= 2**64 - 1)
                or not isinstance(event, dict)
                or event.get("type") not in STRUCTURAL_TYPES
            ):
                raise ValueError("noncanonical attempt event")
            if terminal or t < elapsed:
                raise ValueError("event follows terminal or clock moved backwards")
            elapsed = t
            terminal = event["type"] in ("finished", "failed")
            previous_delta_key = None
            yield elapsed, event
        else:
            raise ValueError("unknown attempt record kind")

    if not terminal:
        raise ValueError("attempt has no terminal")


def model_events(facts):
    """Derived coordinates retain seq; they never participate in Fact hashing."""
    for fact in facts:
        if fact.get("type") != "model_attempt_settled":
            continue
        for index, (elapsed, event) in enumerate(events(fact["attempt"])):
            yield {
                "type": "attempt_event",
                "seq": fact["seq"],
                "turn_id": fact["turn_id"],
                "effect_id": fact["effect_id"],
                "purpose": fact["purpose"],
                "event_index": index,
                "elapsed_ms": elapsed,
                "event": event,
            }
