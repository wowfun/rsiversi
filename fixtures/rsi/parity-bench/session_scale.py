"""Paired 3,000-session list and 1,000-session cold/warm FTS5 search benchmark."""
import sys

from suite import FEATURE_RATIO
from paired_evidence import evaluate_timings

SUB_MODES = (
    "list_3000_first_screen",
    "list_3000_scroll_bottom",
    "search_1000_cold",
    "search_1000_warm",
)

SEARCH_INVARIANTS = (
    "post_revocation_invisibility",
    "external_source_invalidation",
    "unfinished_index_resumption",
)


def evaluate_report(runs, *, target_ratio=FEATURE_RATIO, platform=None):
    medians_ms, ratios, work_equivalent, sub_modes_passed = evaluate_timings(runs, SUB_MODES, target_ratio)

    raw_invariants = runs["native"].get("search_invariants") or {}
    search_invariants = {name: raw_invariants.get(name) is True for name in SEARCH_INVARIANTS}
    search_invariants_passed = all(search_invariants.values())


    passed = all(sub_modes_passed.values()) and search_invariants_passed
    return {
        "workload": "session_scale",
        "platform": platform or sys.platform,
        "target_ratio": target_ratio,
        "medians_ms": medians_ms,
        "ratios": ratios,
        "work_equivalent": work_equivalent,
        "sub_modes_passed": sub_modes_passed,
        "search_invariants": search_invariants,
        "search_invariants_passed": search_invariants_passed,
        "runs": runs,
        "passed": passed,
    }
