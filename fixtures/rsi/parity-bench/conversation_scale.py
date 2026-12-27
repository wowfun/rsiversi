"""Paired 200-turn/500k process folding and 100k live streaming benchmark."""
import sys

from suite import FEATURE_RATIO
from paired_evidence import evaluate_timings

SUB_MODES = (
    "fold_compact",
    "fold_standard",
    "fold_verbose",
    "stream_100k",
)


def evaluate_report(runs, *, target_ratio=FEATURE_RATIO, platform=None):
    medians_ms, ratios, work_equivalent, sub_modes_passed = evaluate_timings(runs, SUB_MODES, target_ratio)

    passed = all(sub_modes_passed.values())
    return {
        "workload": "conversation_scale",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
        "ratios": ratios,
        "work_equivalent": work_equivalent,
        "sub_modes_passed": sub_modes_passed,
        "runs": runs,
        "passed": passed,
    }
