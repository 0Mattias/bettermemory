"""Fixtures: the eval family's renderers, unit eval_render-1
(``eval_render.jsonl``, ``eval_render_unicode.jsonl``); unit
eval_render-3a (``eval_render_markdown.jsonl``, `generate_markdown`);
unit eval_render-3b (``eval_render_report.jsonl``, `generate_report`,
and the ``report_md`` and ``usage_text`` rows of
``eval_render_unicode.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/eval_render.rs`` and ``src/eval.rs``.
This pins it to `eval_render.render_text` with `_text`,
`_review_text_lines`, `_rate_from_dict`, `_SURFACE_RATES`,
`_surface_text_lines`, `_rule_split_text_lines`, `_format_rate`, `_bar`,
`_truncate`, `_humanize_seconds` and `_short_ts`; `eval.EvalReport` and
its `to_dict`; and Python's `format(x, '0.2f')` and `format(x, 'g')`.

The first line is a header with the count of rows, the base review and
surfaces dicts (`pv`, below), `_SURFACE_RATES`, and the base texts the
rows edit: the lines of `render_text` of the empty report
(``report_lines``), of ``json.dumps(to_dict(), indent=1)`` of it
(``dict_lines``), and of the two sections over the base dicts
(``review_lines``, ``surfaces_lines``). Then one row per case, its kind
under ``k``. An answer is ``r`` (a text, `_common.text_field`), ``ops``
(the answer's lines as one edit of the base lines, `ops`), or ``x``, the
class of the exception the reference raises (messages are not compared):

- ``report``: ``in``, a report spec (below); `render_text` split at
  ``\n`` as ``ops`` of ``report_lines``, or ``x``; and ``dict``, the
  lines of ``json.dumps(to_dict(), indent=1)`` as ``ops`` of
  ``dict_lines``, or ``dict_sha256``, the SHA-256 of that text, when the
  edit passes 1,200 bytes (a review or surfaces dict passed through);
- ``review`` and ``surfaces``: ``in``, a dict spec (below), and the lines
  of `_review_text_lines` or `_surface_text_lines` as ``ops`` of the
  base's, or ``x``;
- ``rate``: ``label`` and ``rate``, the six fields of a `RateCI`, and
  ``r``, `_format_rate`;
- ``rate_dict``: ``label`` and ``in`` (`pv`), and ``r`` or ``x``,
  `_format_rate(label, _rate_from_dict(in))`;
- ``bar``, ``fixed``, ``general``: ``v``, a float as its ``repr``, and
  ``r``: `_bar(v)`, ``format(v, '0.2f')``, ``format(v, 'g')``;
- ``humanize``: ``v``, an int; ``short_ts``: ``v``; ``truncate``: ``v``
  and ``n``.

A report spec holds what differs from a report whose thirteen required
fields are zero, None and the empty text and the rest their defaults:
``gen``, ``start``, ``end`` (`isoformat` texts or null); ``ws``,
``scope``, ``rule``; ``n``, ints by field name; ``rates``, each rate by
field name as ``[numerator, denominator, rate, lower, upper,
torn_read]``; ``ratio`` (a float's ``repr``); ``suppressed``; ``cold``,
rows ``[id, scopes, summary, retrieval_count, auto, explicit]``;
``misses``, ``[ts, session_id, top_missed_id, top_missed_relevance,
threshold_rule, recent_retrieval_count]``; ``by_model``, ``[[model,
[[key, count], ...]], ...]``; ``review`` and ``surfaces``, dict specs. A
float in a spec is its ``repr``; a text is a JSON string, or
``{"cps": [...]}`` when it holds a surrogate. A dict spec is null (None),
``{"v": pv}``, or ``{"base": "review"|"surfaces", "with": [[path, pv],
[path]]}``: the header's dict with each key along ``path`` set
(an existing key keeps its place, a new one goes last) or, without a
value, removed.

The last line of ``eval_render.jsonl`` is a sweep: ``count`` reports
drawn by `draw_report` from ``seed``, the SHA-256 of each one's
`render_text` and ``json.dumps(to_dict())`` (UTF-8) in turn.

``eval_render.jsonl`` is not gated: its texts are ASCII but for the
renderer's own characters (U+2014, U+2500, U+2265, U+2026, U+00B7 and the
bar's U+2587 and U+2581), which every Unicode release since 3.2 calls
printable; float formatting is the exact binary value's, as every
release writes it.
``eval_render_unicode.jsonl`` holds every row whose `history.printable`
escape or code-point padding reads the Unicode database: ids, models,
summaries, scopes, keys and stamps past ASCII (combining, wide, astral,
format and unassigned code points, and a character Unicode 15.1
assigned).
"""

from __future__ import annotations

import copy
import hashlib
import json
from collections.abc import Callable
from datetime import datetime, timezone
from pathlib import PurePosixPath
from typing import Any

from bettermemory import eval_render as er
from bettermemory.eval import (
    EvalReport,
    ReportDocument,
    ThresholdSweepReport,
    ToolUsageReport,
)
from bettermemory.eval_model import (
    ColdEndorsementMemoriesRow,
    RateCI,
    SilentMissCandidate,
    ThresholdSweepRow,
    ToolUsageRow,
)

from ._common import has_surrogate, jsonl, text_field

_MASK = (1 << 64) - 1
I64_MAX = (1 << 63) - 1
I64_MIN = -(1 << 63)
SWEEP_SEED = 20261125
SWEEP_COUNT = 5000
GENERATED_AT = "2026-11-25T12:00:00.123456+00:00"
NAN = float("nan")
INF = float("inf")


class _Draw:
    """`nxt` steps x = x * 6364136223846793005 + 1442695040888963407 mod
    2**64 and gives x >> 33; `pick(n)` is `nxt() % n`."""

    def __init__(self, seed: int) -> None:
        self.x = seed

    def nxt(self) -> int:
        self.x = (self.x * 6364136223846793005 + 1442695040888963407) & _MASK
        return self.x >> 33

    def pick(self, n: int) -> int:
        return self.nxt() % n


# ---------------------------------------------------------------------------
# the base dicts
# ---------------------------------------------------------------------------


def _rate_dict(k: int, n: int) -> dict[str, Any]:
    return RateCI.from_counts(k, n).to_dict()


def _tally(deliveries: int, k: int) -> dict[str, Any]:
    return {
        "deliveries": deliveries,
        "shown": deliveries * 3,
        "opened": k,
        "used": k // 2,
        "ignored": deliveries - k,
        "deliveries_helped": k // 3,
        "shown_opened_rate": _rate_dict(k, deliveries * 3),
        "shown_used_rate": _rate_dict(k // 2, deliveries * 3),
        "ignored_rate": _rate_dict(deliveries - k, deliveries),
        "delivery_helped_rate": _rate_dict(k // 3, deliveries),
    }


REVIEW: dict[str, Any] = {
    "chains": {
        "issued": 12,
        "answered": 9,
        "unanswered": 2,
        "pending": 1,
        "closed_by_call": 4,
    },
    "pre_answered": 3,
    "pre_answered_zero": {"total": 1, "by_model": {}},
    "response_chars_p50": 412,
    "calls_per_committed_write": 1.5,
    "actions": {"accept": 7, "revise": 2, "reject": 0},
    "filings_per_100_committed": {"accept": 77.8, "revise": None},
    "by_client": {
        "claude-code": {"issued": 10, "unanswered": 1, "pre_answered_zero": 1},
        "cursor": {"issued": 2, "unanswered": 1, "pre_answered_zero": 0},
    },
    "grades": {"n": 5, "right_both": 4, "pre_answered_n": 2},
}

SURFACES: dict[str, Any] = {
    "rules": ["rc3", "rc2"],
    "brief": _tally(8, 5),
    "recall": {**_tally(0, 0), "suppressed": {"cap": 2, "seen": 1}},
    "settlements": {"brief": 6, "recall": 0},
    "segments": {"sessions": 4, "opened": 3},
    "review_unanswered": {"turns": 2, "chains": 1},
    "grades": {
        "brief": {"graded": 5, "relevant_rate": _rate_dict(4, 5)},
        "recall": {"graded": 0, "relevant_rate": _rate_dict(0, 0)},
    },
    "by_rule": {
        "rc3": {"brief": _tally(2, 1), "recall": _tally(0, 0)},
        "earlier": {
            "rules": ["rc1", "rc2"],
            "brief": _tally(0, 0),
            "recall": _tally(0, 0),
        },
    },
    "membership_delta": {
        "rows": 9,
        "rows_differing": 2,
        "delivered_not_rc3": 1,
        "rc3_not_delivered": 1,
    },
    "note": "rates over the window's show rows",
}

BASES = {"review": REVIEW, "surfaces": SURFACES}
_ABSENT = object()


def _edited(base: str, edits: list[tuple[list[str], Any]]) -> Any:
    out = copy.deepcopy(BASES[base])
    for path, value in edits:
        at = out
        for key in path[:-1]:
            at = at[key]
        if value is _ABSENT:
            del at[path[-1]]
        else:
            at[path[-1]] = value
    return out


def _dict_spec(spec: Any) -> Any:
    """``(value, spec)``: a dict spec as written, and the value it names."""
    if spec is None:
        return None, None
    if isinstance(spec, tuple):
        base, edits = spec
        written = [[p] if v is _ABSENT else [p, pv(v)] for p, v in edits]
        return _edited(base, edits), {"base": base, "with": written}
    return spec, {"v": pv(spec)}


# ---------------------------------------------------------------------------
# report specs
# ---------------------------------------------------------------------------


def _text(value: str) -> Any:
    if has_surrogate(value):
        return {"cps": [ord(ch) for ch in value]}
    return value


def _opt_text(value: str | None) -> Any:
    return None if value is None else _text(value)


def _float(value: float | None) -> str | None:
    return None if value is None else repr(value)


def _dt(text: str | None) -> datetime | None:
    return None if text is None else datetime.fromisoformat(text)


def build(spec: dict[str, Any]) -> tuple[EvalReport, dict[str, Any]]:
    """The report a spec names, and the spec as written."""
    ints = dict(spec.get("n", {}))
    required = {
        name: ints.pop(name, 0)
        for name in (
            "total_events_scanned",
            "events_in_window",
            "retrieval_occurrences",
            "explicit_endorsements_with_excerpt",
            "applied_total",
            "applied_explicit",
            "turns_audited",
            "turns_no_signal",
            "silent_misses",
        )
    }
    report = EvalReport(
        generated_at=datetime.fromisoformat(spec.get("gen", GENERATED_AT)),
        window_seconds=spec.get("ws"),
        scope_filter=spec.get("scope"),
        threshold_rule=spec.get("rule", ""),
        **required,
        **ints,
    )
    written: dict[str, Any] = {}
    if "gen" in spec:
        written["gen"] = spec["gen"]
    for key in ("ws", "suppressed", "start", "end"):
        if key in spec:
            written[key] = spec[key]
    if "scope" in spec:
        written["scope"] = _opt_text(spec["scope"])
    if "rule" in spec:
        written["rule"] = _text(spec["rule"])
    if "n" in spec:
        written["n"] = spec["n"]
    report.window_start = _dt(spec.get("start"))
    report.window_end = _dt(spec.get("end"))
    report.cold_endorsement_suppressed = spec.get("suppressed", False)
    if "rates" in spec:
        written["rates"] = {}
        for name, fields in spec["rates"].items():
            k, n, rate, lo, hi, torn = fields
            setattr(report, name, RateCI(k, n, rate, lo, hi, torn))
            written["rates"][name] = [k, n, _float(rate), _float(lo), _float(hi), torn]
    if "ratio" in spec:
        report.cold_endorsement_ratio_threshold = spec["ratio"]
        written["ratio"] = repr(spec["ratio"])
    if "cold" in spec:
        report.cold_endorsement_memories_rows = [
            ColdEndorsementMemoriesRow(
                id=i,
                scopes=list(s),
                summary=m,
                retrieval_count=r,
                auto_applied_count=a,
                explicit_applied_count=e,
            )
            for i, s, m, r, a, e in spec["cold"]
        ]
        written["cold"] = [
            [_text(i), [_text(x) for x in s], _text(m), r, a, e]
            for i, s, m, r, a, e in spec["cold"]
        ]
    if "misses" in spec:
        report.silent_miss_recent = [
            SilentMissCandidate(
                ts=t,
                session_id=s,
                top_missed_id=top,
                top_missed_relevance=rel,
                threshold_rule=rule,
                recent_retrieval_count=c,
            )
            for t, s, top, rel, rule, c in spec["misses"]
        ]
        written["misses"] = [
            [_text(t), _text(s), _opt_text(top), _opt_text(rel), _opt_text(rule), c]
            for t, s, top, rel, rule, c in spec["misses"]
        ]
    if "by_model" in spec:
        report.by_model = {m: dict(c) for m, c in spec["by_model"]}
        written["by_model"] = [
            [_text(m), [[_text(k), v] for k, v in c]] for m, c in spec["by_model"]
        ]
    for key in ("review", "surfaces"):
        if key in spec:
            value, w = _dict_spec(spec[key])
            setattr(report, key, value)
            written[key] = w
    return report, written


def _answer(fn: Callable[[], str]) -> dict[str, Any]:
    try:
        return text_field("r", fn())
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        return {"x": type(exc).__name__}


def ops(base: list[str], lines: list[str]) -> list[Any]:
    """``lines`` as edits of ``base``: each ``[keep, drop, inserted]``
    keeps that many lines of the base, drops the next ones and inserts
    the given lines; the rest of the base follows the last edit. One edit
    at most, between the longest common head and tail (no `difflib`, so
    the bytes cannot follow its release)."""
    if lines == base:
        return []
    head = 0
    while head < min(len(base), len(lines)) and base[head] == lines[head]:
        head += 1
    tail = 0
    while (
        tail < min(len(base), len(lines)) - head
        and base[len(base) - 1 - tail] == lines[len(lines) - 1 - tail]
    ):
        tail += 1
    return [
        [
            head,
            len(base) - head - tail,
            [_text(x) for x in lines[head : len(lines) - tail]],
        ]
    ]


def _ops_answer(fn: Callable[[], list[str]], base: list[str]) -> dict[str, Any]:
    try:
        lines = fn()
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        return {"x": type(exc).__name__}
    return {"ops": ops(base, lines)}


def _dump(report: EvalReport) -> str:
    return json.dumps(report.to_dict(), indent=1)


def _empty() -> EvalReport:
    return build({})[0]


def _report_row(spec: dict[str, Any]) -> dict[str, Any]:
    report, written = build(spec)
    empty = _empty()
    base_text = er.render_text(empty).split("\n")
    return {
        "k": "report",
        "in": written,
        **_ops_answer(lambda: er.render_text(report).split("\n"), base_text),
        **_dict_answer(empty, report),
    }


def _dict_answer(empty: EvalReport, report: EvalReport) -> dict[str, Any]:
    """`to_dict` as ``json.dumps(..., indent=1)``: its lines as edits of
    the empty report's (``dict``), or, past 1,200 bytes of edits (a
    review or surfaces dict passed through), the SHA-256 of the text."""
    edits = ops(_dump(empty).split("\n"), _dump(report).split("\n"))
    if len(json.dumps(edits)) <= 1200:
        return {"dict": edits}
    return {"dict_sha256": hashlib.sha256(_dump(report).encode("utf-8")).hexdigest()}


def _base_lines(kind: str) -> list[str]:
    fn = er._review_text_lines if kind == "review" else er._surface_text_lines
    return fn(copy.deepcopy(BASES[kind]))


def _lines_row(kind: str, spec: Any) -> dict[str, Any]:
    value, written = _dict_spec(spec)
    fn = er._review_text_lines if kind == "review" else er._surface_text_lines
    return {
        "k": kind,
        "in": written,
        **_ops_answer(lambda: fn(value), _base_lines(kind)),
    }


# ---------------------------------------------------------------------------
# the rows of eval_render.jsonl
# ---------------------------------------------------------------------------

_COLD = [
    ("mem-0001", ["repo:a", "global"], "a summary", 120, 4, 0),
    ("mem-0002", [], "x" * 50, 31, 0, 0),
    ("mem-0003", ["s"], "y" * 51, 30, 2, 1),
    ("mem-0004", [""], "", 0, 0, 0),
]

_MISSES = [
    ("2026-11-25T12:34:56.789Z", "sess-0123456789abcdef", "mem-0001", "0.42", "v1", 3),
    ("2026-11-25", "short", None, None, None, 0),
    ("2026-11-25 12:34:56Z", "", "", "", "", 1),
    ("2026-11-25T1", "0123456789ab", "mem-x", None, "v2", 2),
]

_RATES = {
    "memory_helped_rate": [3, 8, 0.375, 0.125, 0.005, False],
    "endorsement_rate": [1, 2, 0.5, 0.015, 2.675, False],
    "silent_miss_rate": [0, 0, None, None, None, False],
}


def _reports() -> list[dict[str, Any]]:
    counts = {
        "events_in_window": 1234,
        "total_events_scanned": 9999,
        "retrieval_occurrences": 77,
        "explicit_endorsements_with_excerpt": 5,
        "applied_total": 40,
        "applied_explicit": 9,
        "applied_model": 4,
        "applied_hook": 5,
        "turns_audited": 31,
        "turns_no_signal": 2,
        "silent_misses": 3,
        "repeat_audits": 6,
    }
    specs: list[dict[str, Any]] = [
        {},
        {"ws": 2592000, "scope": "repo:example", "n": counts, "rule": "v1"},
        {
            "ws": 3600,
            "scope": "",
            "n": {"events_in_window": -3, "applied_total": 123456},
        },
        {"ws": 90},
        {"ws": -86400},
        {
            "ws": 0,
            "n": {
                "turns_no_signal": -1,
                "repeat_audits": I64_MAX,
                "turns_audited": I64_MIN,
            },
        },
        {"ws": 86400, "end": "2026-11-25T00:00:00+00:00"},
        {
            "ws": 600,
            "start": "2026-10-01T00:00:00+02:00",
            "end": "2026-11-25T23:59:59.999999+00:00",
            "scope": "s",
        },
        {"start": "2026-10-01T00:00:00+00:00:30", "end": "2026-11-25T00:00:00-05:00"},
        {"gen": "2026-11-25T12:00:00", "end": "2026-11-25T12:00:00"},
        {"rates": _RATES},
        {
            "rates": {
                "memory_helped_rate": [9, 4, 1.0, 0.5, 1.0, True],
                "endorsement_rate": [0, 1, 0.0, 0.0, 0.79, False],
                "silent_miss_rate": [1, 1, NAN, -INF, INF, False],
            }
        },
        {"rates": {"silent_miss_rate": [5, 3, 1.0, 0.4, 1.0, True]}},
        {"rates": {"endorsement_rate": [1, 3, 1 / 3, 0.25, None, False]}},
        {
            "by_model": [
                ("b", [("audited", 3), ("misses", 1), ("no_signal", 0)]),
                ("a", [("audited", 12345), ("misses", 123456)]),
                ("B", []),
                ("aa", [("no_signal", 7)]),
                ("_", [("audited", -1), ("other", 9)]),
                ("x" * 40, [("misses", 2)]),
                ("", [("audited", 1)]),
                ("a\x1bz", [("audited", 2)]),
            ]
        },
        {"cold": _COLD, "n": {"cold_endorsement_memories_total": 4}},
        {"cold": _COLD, "n": {"cold_endorsement_memories_total": 4}, "ratio": 0.25},
        {
            "cold": _COLD[:1],
            "n": {"cold_endorsement_memories_total": 1},
            "ratio": 1e-05,
        },
        {
            "cold": _COLD[:1],
            "n": {"cold_endorsement_memories_total": 1},
            "ratio": 1234567.0,
        },
        {"cold": _COLD[:1], "ratio": 0.1 + 0.2},
        {"cold": _COLD[:1], "ratio": NAN},
        {"cold": _COLD[:1], "ratio": -0.5},
        {"cold": _COLD[:1], "ratio": INF},
        {"cold": _COLD[:1], "ratio": 5e-324},
        {
            "cold": [(f"m{i:02d}", ["s"], f"row {i}", i, i, 0) for i in range(12)],
            "n": {
                "cold_endorsement_memories_total": 15,
                "endorsement_min_retrievals": 7,
            },
        },
        {"n": {"cold_endorsement_memories_total": 3}},
        {"n": {"cold_endorsement_memories_total": -2}},
        {"n": {"cold_endorsement_memories_total": 11}, "suppressed": True},
        {"suppressed": True},
        {"cold": _COLD[:2], "suppressed": True},
        {
            "cold": [("m", ["a", "b"], "s", 30, I64_MAX, I64_MAX)],
            "ratio": 0.5,
        },
        {"misses": _MISSES},
        {"rule": "v2:relevance<0.3\n\x07"},
        {"review": ("review", [])},
        {"review": None, "surfaces": None},
        {"surfaces": ("surfaces", [])},
        {
            "ws": 604800,
            "scope": "repo:x",
            "n": counts,
            "rates": _RATES,
            "by_model": [("m1", [("audited", 3)])],
            "cold": _COLD[:2],
            "ratio": 0.25,
            "misses": _MISSES[:1],
            "rule": "v1",
            "review": ("review", []),
            "surfaces": ("surfaces", []),
        },
        {"review": ("review", [(["chains", "issued"], 0)]), "surfaces": {"rules": 1}},
        {"surfaces": ("surfaces", [(["note"], {"k": [1, 2.5, None, True]})])},
        {"rule": "ok", "review": ("review", [(["chains"], [])])},
    ]
    return [_report_row(s) for s in specs]


def _review_rows() -> list[dict[str, Any]]:
    big = 10**4301
    cases: list[Any] = [
        ("review", []),
        None,
        {},
        [],
        "",
        0,
        [1],
        "x",
        {"chains": {"issued": 0}},
        {"chains": {"issued": ""}},
        {"chains": {"issued": None}},
        {"chains": {"issued": []}},
        {"chains": {"issued": 0.0}},
        {"chains": {"issued": NAN}},
        {"chains": {}},
        {"chains": []},
        {"chains": "issued"},
        {"chains": None},
        {"x": 1},
        ("review", [(["chains", "pending"], _ABSENT)]),
        ("review", [(["chains", "issued"], True)]),
        ("review", [(["chains", "issued"], [0])]),
        ("review", [(["chains", "issued"], {"a": (1, 2)})]),
        ("review", [(["chains", "answered"], 2.5)]),
        ("review", [(["chains", "answered"], 1e16)]),
        ("review", [(["chains", "answered"], "nine")]),
        ("review", [(["chains", "answered"], None)]),
        ("review", [(["pre_answered"], _ABSENT)]),
        ("review", [(["pre_answered_zero"], 3)]),
        ("review", [(["pre_answered_zero"], {})]),
        (
            "review",
            [(["response_chars_p50"], None), (["calls_per_committed_write"], None)],
        ),
        ("review", [(["response_chars_p50"], 0.1 + 0.2)]),
        ("review", [(["actions"], {})]),
        ("review", [(["actions"], [("accept", 1)])]),
        ("review", [(["actions"], "accept")]),
        ("review", [(["actions"], None)]),
        ("review", [(["actions"], {3: 1, None: 2, 2.5: "x", True: [1]})]),
        ("review", [(["actions"], {"a\nb": 1, "c\x1b": 2})]),
        ("review", [(["actions"], {(1, "a"): 1})]),
        (
            "review",
            [(["filings_per_100_committed"], {"accept": 1e-05, "x": None, "y": 0})],
        ),
        ("review", [(["filings_per_100_committed"], 5)]),
        ("review", [(["by_client"], {})]),
        ("review", [(["by_client"], {"c": {"issued": 1}})]),
        ("review", [(["by_client"], {"c": []})]),
        (
            "review",
            [
                (
                    ["by_client"],
                    {"c": {"issued": 1, "unanswered": 0, "pre_answered_zero": None}},
                )
            ],
        ),
        ("review", [(["by_client"], [])]),
        ("review", [(["grades"], {"n": 0})]),
        ("review", [(["grades"], {"n": 0.0, "right_both": 1})]),
        ("review", [(["grades"], {"n": 1})]),
        (
            "review",
            [(["grades"], {"n": "x", "right_both": None, "pre_answered_n": -1})],
        ),
        ("review", [(["grades"], None)]),
        ("review", [(["grades"], _ABSENT)]),
        ("review", [(["chains", "issued"], big)]),
        ("review", [(["chains", "issued"], [big])]),
        ("review", [(["chains", "issued"], -(10**4299))]),
        (
            "review",
            [(["chains", "issued"], datetime(2026, 11, 25, 12, tzinfo=timezone.utc))],
        ),
        ("review", [(["chains", "issued"], PurePosixPath("/a/b"))]),
        ("review", [(["chains", "issued"], ("t",))]),
    ]
    return [_lines_row("review", c) for c in cases]


def _surface_rows() -> list[dict[str, Any]]:
    nested_rate = {**_rate_dict(1, 2)}
    cases: list[Any] = [
        ("surfaces", []),
        None,
        {},
        [],
        "x",
        ("surfaces", [(["rules"], [])]),
        ("surfaces", [(["rules"], "abc")]),
        ("surfaces", [(["rules"], ("a", "b"))]),
        ("surfaces", [(["rules"], {"k1": 1, "k2": 2})]),
        ("surfaces", [(["rules"], [1])]),
        ("surfaces", [(["rules"], None)]),
        ("surfaces", [(["rules"], ["", ""])]),
        ("surfaces", [(["rules"], ["a\x1b"])]),
        ("surfaces", [(["rules"], _ABSENT)]),
        ("surfaces", [(["brief"], _ABSENT)]),
        ("surfaces", [(["brief"], [])]),
        ("surfaces", [(["brief", "ignored_rate"], _ABSENT)]),
        ("surfaces", [(["brief", "ignored_rate", "torn_read"], _ABSENT)]),
        ("surfaces", [(["brief", "ignored_rate", "numerator"], _ABSENT)]),
        ("surfaces", [(["brief", "ignored_rate"], "r")]),
        ("surfaces", [(["brief", "shown"], _ABSENT)]),
        ("surfaces", [(["brief", "deliveries_helped"], _ABSENT)]),
        ("surfaces", [(["recall", "suppressed"], {})]),
        ("surfaces", [(["recall", "suppressed"], None)]),
        ("surfaces", [(["recall", "suppressed"], _ABSENT)]),
        ("surfaces", [(["recall", "suppressed"], [1])]),
        ("surfaces", [(["recall", "suppressed"], {1: None, "b\n": 2.0})]),
        ("surfaces", [(["settlements"], {})]),
        ("surfaces", [(["segments"], None)]),
        ("surfaces", [(["review_unanswered", "chains"], _ABSENT)]),
        ("surfaces", [(["grades"], {})]),
        ("surfaces", [(["grades"], [])]),
        ("surfaces", [(["grades"], {3: {"graded": 1, "relevant_rate": nested_rate}})]),
        ("surfaces", [(["grades"], {"g": {"graded": True}})]),
        ("surfaces", [(["grades"], {"g": {"graded": 0}})]),
        ("surfaces", [(["grades"], {"g": {}})]),
        ("surfaces", [(["grades"], {"g": {"graded": 1, "relevant_rate": {}}})]),
        ("surfaces", [(["by_rule"], _ABSENT)]),
        ("surfaces", [(["by_rule"], _ABSENT), (["membership_delta"], _ABSENT)]),
        ("surfaces", [(["by_rule"], [])]),
        ("surfaces", [(["by_rule"], None)]),
        ("surfaces", [(["by_rule"], {})]),
        ("surfaces", [(["by_rule"], {}), (["membership_delta"], [1])]),
        ("surfaces", [(["by_rule"], {}), (["membership_delta"], {})]),
        ("surfaces", [(["by_rule"], {}), (["membership_delta"], None)]),
        ("surfaces", [(["by_rule", "earlier", "rules"], [])]),
        ("surfaces", [(["by_rule", "earlier", "rules"], _ABSENT)]),
        ("surfaces", [(["by_rule", "earlier", "rules"], "xy")]),
        ("surfaces", [(["by_rule", "earlier", "rules"], [None])]),
        ("surfaces", [(["by_rule", "rc3", "rules"], [None])]),
        ("surfaces", [(["by_rule", "rc3", "recall"], _ABSENT)]),
        ("surfaces", [(["by_rule", "rc3"], [])]),
        ("surfaces", [(["by_rule", "rc3", "brief", "deliveries"], 0)]),
        ("surfaces", [(["by_rule", "rc3", "brief", "deliveries"], "")]),
        ("surfaces", [(["by_rule", "rc3", "recall", "deliveries"], 1)]),
        (
            "surfaces",
            [
                (["by_rule", "rc3", "recall", "deliveries"], 1),
                (["by_rule", "rc3", "recall", "ignored_rate"], _ABSENT),
            ],
        ),
        (
            "surfaces",
            [(["by_rule"], {5: {"brief": _tally(0, 0), "recall": _tally(0, 0)}})],
        ),
        (
            "surfaces",
            [(["by_rule"], {None: {"brief": _tally(0, 0), "recall": _tally(0, 0)}})],
        ),
        # A group other than `earlier` is spelled after `split[surface]` is
        # read: an int key past 4,300 digits over an empty split is KeyError
        # (TypeError over a list), never the ValueError of its `str()`. The
        # limit is the same on 3.11 to 3.14.
        ("surfaces", [(["by_rule"], {10**4300: {}})]),
        ("surfaces", [(["by_rule"], {10**4300: []})]),
        (
            "surfaces",
            [
                (
                    ["by_rule"],
                    {("a", 1): {"brief": _tally(0, 0), "recall": _tally(0, 0)}},
                )
            ],
        ),
        (
            "surfaces",
            [
                (
                    ["by_rule"],
                    {"earlier\x1b": {"brief": _tally(0, 0), "recall": _tally(0, 0)}},
                )
            ],
        ),
        ("surfaces", [(["membership_delta", "rows_differing"], _ABSENT)]),
        ("surfaces", [(["note"], _ABSENT)]),
        ("surfaces", [(["note"], None)]),
        ("surfaces", [(["note"], 1.0)]),
        ("surfaces", [(["note"], "a\nb")]),
    ]
    return [_lines_row("surfaces", c) for c in cases]


def _rate_rows() -> list[dict[str, Any]]:
    rates: list[tuple[str, list[Any]]] = [
        ("memory_helped_rate", [1, 8, 0.125, 0.125, 0.375, False]),
        ("x", [1, 200, 0.005, 0.015, 2.675, False]),
        ("x", [0, 0, None, None, None, False]),
        ("x", [0, 0, 0.5, None, 0.5, False]),
        ("x", [-1, I64_MIN, 0.5, 0.5, None, False]),
        ("x", [I64_MAX, 1, NAN, NAN, NAN, True]),
        ("x", [1, 1, INF, -INF, -0.0, False]),
        ("x", [1, 1, -1.0, -0.001, 0.995, False]),
        ("x", [1, 1, 2.0, 99.995, 1e300, False]),
        ("x", [1, 1, 0.25, 0.35, 0.45, False]),
        ("x", [1, 1, 0.35, 0.0, 1.0, False]),
        ("a label of more than twenty", [1, 2, 0.5, 0.2, 0.8, False]),
        ("", [1, 2, 0.05, 0.15, 0.65, False]),
    ]
    out = []
    for label, (k, n, rate, lo, hi, torn) in rates:
        out.append(
            {
                "k": "rate",
                "label": label,
                "rate": [k, n, _float(rate), _float(lo), _float(hi), torn],
                **_answer(
                    lambda: er._format_rate(label, RateCI(k, n, rate, lo, hi, torn))
                ),
            }
        )
    base = _rate_dict(1, 2)
    dicts: list[Any] = [
        base,
        {},
        [],
        "x",
        None,
        {**base, "rate": 1, "ci95_lower": True, "ci95_upper": 0},
        {**base, "rate": 0, "ci95_lower": False},
        {**base, "rate": -5, "ci95_lower": 10**300},
        {**base, "rate": 10**400},
        {**base, "ci95_lower": 10**400},
        {**base, "ci95_upper": -(10**400)},
        {**base, "rate": "0.5"},
        {**base, "ci95_lower": "0.5"},
        {**base, "rate": [0.5]},
        {**base, "ci95_upper": [0.5]},
        {**base, "ci95_lower": {"a": 1}},
        {**base, "ci95_lower": (1,)},
        {**base, "ci95_lower": datetime(2026, 1, 1)},
        {**base, "rate": datetime(2026, 1, 1)},
        {**base, "ci95_lower": PurePosixPath("/p")},
        {**base, "rate": PurePosixPath("/p")},
        {**base, "rate": None, "numerator": [1, {"a": None}], "denominator": 2.5},
        {**base, "rate": None, "numerator": 10**4301},
        {**base, "ci95_upper": None, "numerator": "k", "denominator": None},
        {**base, "torn_read": "anything"},
        {k: v for k, v in base.items() if k != "torn_read"},
        {k: v for k, v in base.items() if k != "ci95_upper"},
        {**base, "rate": NAN, "ci95_lower": -0.0},
        {**base, "rate": 0.25, "ci95_lower": 2**53 + 1},
    ]
    for d in dicts:
        out.append(
            {
                "k": "rate_dict",
                "label": "lbl",
                "in": pv(d),
                **_answer(lambda: er._format_rate("lbl", er._rate_from_dict(d))),
            }
        )
    return out


def pv(value: Any) -> Any:
    """A Python value as the fixtures spell it: JSON's own null, bool, int
    (within 64 bits), list and str (or ``{"cps": [...]}`` for a text with
    a surrogate); ``{"int": digits, "zeros": n}`` past 64 bits, the digits
    followed by ``n`` zeros (spelled without `str()`, which refuses more
    than 4,300 digits); ``{"f": repr}``;
    ``{"tuple": [...]}``; ``{"d": [[key, value], ...]}`` in insertion order;
    ``{"dt": isoformat}``; ``{"path": text}``."""
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, int):
        if I64_MIN <= value <= I64_MAX:
            return value
        chunks = []
        n = abs(value)
        while n:
            n, d = divmod(n, 10**100)
            chunks.append(d)
        top, *rest = reversed(chunks)
        digits = f"{top}" + "".join(f"{d:0100d}" for d in rest)
        body = digits.rstrip("0")
        return {
            "int": ("-" if value < 0 else "") + body,
            "zeros": len(digits) - len(body),
        }
    if isinstance(value, float):
        return {"f": repr(value)}
    if isinstance(value, str):
        return _text(value)
    if isinstance(value, list):
        return [pv(v) for v in value]
    if isinstance(value, tuple):
        return {"tuple": [pv(v) for v in value]}
    if isinstance(value, dict):
        return {"d": [[pv(k), pv(v)] for k, v in value.items()]}
    if isinstance(value, datetime):
        return {"dt": value.isoformat()}
    if isinstance(value, PurePosixPath):
        return {"path": value.as_posix()}
    raise TypeError(f"no spelling for {type(value).__name__}")


_BARS = [
    0.0,
    0.25,
    0.35,
    0.45,
    0.65,
    0.05,
    0.15,
    0.95,
    0.04999999999999999,
    1.0,
    0.9999999999999999,
    -0.0,
    -1.0,
    2.0,
    NAN,
    INF,
    -INF,
    5e-324,
    0.5,
]
_FIXED = [
    0.125,
    0.375,
    0.625,
    0.875,
    0.005,
    0.015,
    0.025,
    2.675,
    0.995,
    9.995,
    99.995,
    -0.001,
    -0.0,
    0.0,
    NAN,
    INF,
    -INF,
    1e300,
    5e-324,
    1.0,
    0.5,
    1e22,
    123456789.125,
    -2.5,
    0.1 + 0.2,
    1.7976931348623157e308,
]
_GENERAL = [
    1e-05,
    0.0001,
    9.99999e-05,
    0.000123456789,
    123456.0,
    123456.5,
    1234567.0,
    1234565.0,
    1234575.0,
    999999.5,
    999999.4,
    100000.0,
    0.1 + 0.2,
    NAN,
    -0.0,
    0.0,
    1e16,
    1e-300,
    5e-324,
    1.7976931348623157e308,
    INF,
    -INF,
    0.5,
    -1.5,
    2.5e-05,
    0.25,
    1e21,
    1e22,
]
_SECONDS = [
    0,
    1,
    59,
    60,
    61,
    90,
    120,
    3600,
    3660,
    5400,
    7200,
    86400,
    90000,
    172800,
    2592000,
    -1,
    -60,
    -90,
    -3600,
    -86400,
    -86401,
    I64_MAX,
    I64_MIN,
    I64_MIN + 1,
    86400 * 10**12,
]
_SHORT_TS = [
    "",
    "T",
    "2026-11-25T12:3",
    "2026-11-25T12:34",
    "2026-11-25T12:34:56.789Z",
    "2026-11-25 12:34:56Z",
    "T123456789012345",
    "abcdefghijklmnoT",
    "2026-11-25TT12:34:56",
    "2026-11-25T1",
    "2026-11-25X12:34:56Z",
    "2026-11-25t12:34:56Z",
    "a" * 15 + "T",
]
_TRUNCATE = [
    ("", 50),
    ("a" * 49, 50),
    ("a" * 50, 50),
    ("a" * 51, 50),
    ("abc", 1),
    ("abc", 0),
    ("ab", 2),
    ("ab", 3),
]


def _scalar_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    rows += [{"k": "bar", "v": repr(v), **text_field("r", er._bar(v))} for v in _BARS]
    rows += [{"k": "fixed", "v": repr(v), "r": format(v, "0.2f")} for v in _FIXED]
    rows += [{"k": "general", "v": repr(v), "r": format(v, "g")} for v in _GENERAL]
    rows += [{"k": "humanize", "v": s, "r": er._humanize_seconds(s)} for s in _SECONDS]
    rows += [
        {"k": "short_ts", "v": _text(t), **text_field("r", er._short_ts(t))}
        for t in _SHORT_TS
    ]
    rows += [
        {"k": "truncate", "v": _text(s), "n": n, **text_field("r", er._truncate(s, n))}
        for s, n in _TRUNCATE
    ]
    return rows


# ---------------------------------------------------------------------------
# the sweep
# ---------------------------------------------------------------------------

WORDS = ["a", "repo:x", "global", "B", "zeta", "mem", "v1", "x y"]
MODELS = ["claude", "Claude", "gpt", "_", "a", "aa", "z9"]
COUNTS = [0, 1, 7, 99999, 100000, 123456, -3, I64_MAX, I64_MIN]
SECONDS = [0, 1, 59, 60, 90, 3600, 5400, 86400, 172800, -60, -86400, 2592000]
DATES = [
    "2026-10-01T00:00:00+00:00",
    "2026-11-25T12:30:45.123456+00:00",
    "2026-11-25T12:00:00+02:00",
]
RATIOS = [0.0, 0.0, 0.25, 1e-05, 0.1 + 0.2, 1234567.0, NAN, -0.5, INF]
STAMPS = ["2026-11-25T12:34:56Z", "2026-11-25", "x" * 20, "2026-11-25T1"]
SUMMARY = "abc " * 20
COUNT_KEYS = ["audited", "misses", "no_signal"]


def _draw_count(d: _Draw) -> int:
    if d.pick(2) == 0:
        return COUNTS[d.pick(len(COUNTS))]
    return d.pick(1000)


def _draw_text(d: _Draw) -> str | None:
    """None, the empty text or a word."""
    i = d.pick(3)
    return None if i == 0 else "" if i == 1 else WORDS[d.pick(len(WORDS))]


def draw_report(d: _Draw) -> EvalReport:
    """One report of the sweep; the native test draws it by the same steps."""
    report = EvalReport(
        generated_at=datetime.fromisoformat(GENERATED_AT),
        window_seconds=None,
        scope_filter=None,
        threshold_rule="",
        total_events_scanned=d.pick(1000),
        events_in_window=_draw_count(d),
        retrieval_occurrences=_draw_count(d),
        explicit_endorsements_with_excerpt=d.pick(1000),
        applied_total=_draw_count(d),
        applied_explicit=d.pick(1000),
        turns_audited=_draw_count(d),
        turns_no_signal=_draw_count(d),
        silent_misses=d.pick(1000),
    )
    w = d.pick(3)
    if w >= 1:
        report.window_seconds = SECONDS[d.pick(len(SECONDS))]
    if w == 2:
        report.window_end = datetime.fromisoformat(DATES[d.pick(len(DATES))])
        if d.pick(2) == 1:
            report.window_start = datetime.fromisoformat(DATES[d.pick(len(DATES))])
    report.scope_filter = _draw_text(d)
    report.threshold_rule = _draw_text(d) or ""
    report.repeat_audits = _draw_count(d)
    report.applied_model = d.pick(1000)
    report.applied_hook = d.pick(1000)
    for name in ("memory_helped_rate", "endorsement_rate", "silent_miss_rate"):
        if d.pick(4) != 0:
            setattr(report, name, RateCI.from_counts(d.pick(12), d.pick(12)))
    rows = []
    for _ in range(d.pick(13)):
        rows.append(
            ColdEndorsementMemoriesRow(
                id=f"m{d.pick(100000)}",
                scopes=[WORDS[d.pick(len(WORDS))] for _ in range(d.pick(3))],
                summary=SUMMARY[: d.pick(60)],
                retrieval_count=d.pick(500),
                auto_applied_count=d.pick(50),
                explicit_applied_count=d.pick(50),
            )
        )
    report.cold_endorsement_memories_rows = rows
    t = d.pick(3)
    report.cold_endorsement_memories_total = (
        len(rows) if t == 0 else 0 if t == 1 else len(rows) + d.pick(30)
    )
    if d.pick(2) == 1:
        report.endorsement_min_retrievals = d.pick(100)
    report.cold_endorsement_ratio_threshold = RATIOS[d.pick(len(RATIOS))]
    report.cold_endorsement_suppressed = d.pick(2) == 1
    misses = []
    for _ in range(d.pick(4)):
        misses.append(
            SilentMissCandidate(
                ts=STAMPS[d.pick(len(STAMPS))],
                session_id=f"sess-{d.pick(10**9)}",
                top_missed_id=_draw_text(d),
                top_missed_relevance=_draw_text(d),
                threshold_rule=_draw_text(d),
                recent_retrieval_count=d.pick(10),
            )
        )
    report.silent_miss_recent = misses
    start = d.pick(len(MODELS))
    by_model: dict[str, dict[str, int]] = {}
    for i in range(d.pick(4)):
        counts = {}
        for key in COUNT_KEYS:
            if d.pick(3) != 0:
                counts[key] = d.pick(1000)
        by_model[MODELS[(start + i) % len(MODELS)]] = counts
    report.by_model = by_model
    if d.pick(4) == 0:
        report.review = copy.deepcopy(REVIEW)
    if d.pick(4) == 0:
        report.surfaces = copy.deepcopy(SURFACES)
    return report


def sweep_digest() -> str:
    d = _Draw(SWEEP_SEED)
    digest = hashlib.sha256()
    for _ in range(SWEEP_COUNT):
        report = draw_report(d)
        digest.update(er.render_text(report).encode("utf-8"))
        digest.update(json.dumps(report.to_dict()).encode("utf-8"))
    return digest.hexdigest()


def _header(count: int) -> dict[str, Any]:
    empty = _empty()
    return {
        "fixture": "eval_render",
        "count": count,
        "generated_at": GENERATED_AT,
        "review": pv(REVIEW),
        "surfaces": pv(SURFACES),
        "surface_rates": list(er._SURFACE_RATES),
        "report_lines": [_text(x) for x in er.render_text(empty).split("\n")],
        "dict_lines": _dump(empty).split("\n"),
        "review_lines": [_text(x) for x in _base_lines("review")],
        "surfaces_lines": [_text(x) for x in _base_lines("surfaces")],
    }


def generate() -> dict[str, bytes]:
    rows = [
        *_reports(),
        *_review_rows(),
        *_surface_rows(),
        *_rate_rows(),
        *_scalar_rows(),
    ]
    sweep = {
        "k": "sweep",
        "seed": SWEEP_SEED,
        "count": SWEEP_COUNT,
        "sha256": sweep_digest(),
    }
    return {"eval_render.jsonl": jsonl([_header(len(rows)), *rows, sweep])}


# ---------------------------------------------------------------------------
# past ASCII: eval_render_unicode.jsonl
# ---------------------------------------------------------------------------

# Combining acute, a wide CJK pair, an astral emoji, a zero-width joiner
# (a format character `printable` escapes), an unassigned code point,
# U+2FFC (assigned by Unicode 15.1), a lone surrogate, a fullwidth tilde.
_ODD = [
    "e\u0301",
    "\u8a18\u61b6",
    "\U0001f600",
    "a\u200db",
    "\U000e0080",
    "\u2ffc",
    "\ud800",
    "\uff5e",
    "\u00e9",
    "\u0378",
]


def _unicode_reports() -> list[dict[str, Any]]:
    specs: list[dict[str, Any]] = [
        {"scope": "r\u00e9po", "rule": "r\u00e8gle\u200b", "ws": 60},
        {
            "by_model": [
                (m, [("audited", i)]) for i, m in enumerate([*_ODD, "z", "Z", "\x1b"])
            ]
        },
        {
            "cold": [(m, [m, "s"], m * 30, 31, 1, 0) for m in _ODD],
            "n": {"cold_endorsement_memories_total": len(_ODD)},
            "ratio": 0.25,
        },
        {"cold": [("id", [], "\u00e9" * 49 + "\U0001f600" * 3, 30, 0, 0)]},
        {"cold": [("id", ["\u8a18\u61b6" * 5], "s", 30, 0, 0)]},
        {
            "misses": [
                ("2026-11-25T12:34\u00e9", "\u00e9" * 20, "\u8a18", "\ud800", None, 1),
                ("\u00e9" * 15 + "T", "\U0001f600" * 13, None, "e\u0301", None, 2),
                (
                    "\u00e9\u00e9\u00e9T\U0001f600\U0001f600\U0001f600\U0001f600\U0001f600\U0001f600x"
                    * 2,
                    "s",
                    "a\u200db",
                    None,
                    None,
                    3,
                ),
            ]
        },
        {"surfaces": ("surfaces", [(["rules"], _ODD), (["note"], "\u00e9\u2ffc")])},
        {"review": ("review", [(["actions"], {m: 1 for m in _ODD})])},
    ]
    return [_report_row(s) for s in specs]


def _unicode_lines() -> list[dict[str, Any]]:
    cases = [
        (
            "review",
            [
                (
                    ["by_client"],
                    {
                        m: {"issued": 1, "unanswered": 0, "pre_answered_zero": 0}
                        for m in _ODD
                    },
                )
            ],
        ),
        (
            "review",
            [(["filings_per_100_committed"], {"\u00e9": "\u8a18", "\u200d": None})],
        ),
    ]
    out = [_lines_row("review", c) for c in cases]
    surface_cases = [
        ("surfaces", [(["recall", "suppressed"], {m: 1 for m in _ODD})]),
        (
            "surfaces",
            [
                (
                    ["grades"],
                    {
                        m: {"graded": 1, "relevant_rate": _rate_dict(1, 2)}
                        for m in _ODD[:4]
                    },
                )
            ],
        ),
        ("surfaces", [(["by_rule", "earlier", "rules"], _ODD)]),
    ]
    out += [_lines_row("surfaces", c) for c in surface_cases]
    out += [
        {
            "k": "rate",
            "label": _text(label),
            "rate": [1, 2, "0.5", "0.25", "0.75", False],
            **text_field("r", er._format_rate(label, RateCI(1, 2, 0.5, 0.25, 0.75))),
        }
        for label in ["\u00e9" * 19, "\u8a18" * 21, "e\u0301" * 10, "\U0001f600"]
    ]
    out += [
        {"k": "short_ts", "v": _text(t), **text_field("r", er._short_ts(t))}
        for t in [
            "\u00e9" * 15,
            "\u00e9" * 10 + "T" + "\U0001f600" * 6,
            "\U0001f600" * 16 + "T",
        ]
    ]
    out += [
        {"k": "truncate", "v": _text(s), "n": n, **text_field("r", er._truncate(s, n))}
        for s, n in [("\U0001f600" * 51, 50), ("\u00e9" * 50, 50), ("\ud800" * 51, 50)]
    ]
    # Unit eval_render-3a: `_md_escape_cell` of model names past ASCII.
    out += [
        {"k": "md_escape", "v": _text(t), **_cell_field("r", er._md_escape_cell(t))}
        for t in [
            *_ODD,
            "\u00e9|\u200b*",
            "\ud800[\u2028]",
            "\uff3c\uff5c<\u0301",
            "\U0001f600\\\x1b",
        ]
    ]
    return out


def _unicode_report_rows() -> list[dict[str, Any]]:
    """Unit eval_render-3b: model names past ASCII in the markdown report
    (`_md_escape_cell` prints them), and tools and unmapped kinds past
    ASCII in the tool usage text (padded by code points, printed by
    `_text`); checked by `golden_eval_render_report`."""
    models = [*_ODD, "\u00e9|*", "\uff3c", "z", "Z", "\x1b"]
    out = [
        _doc_row(
            {
                "alltime": {
                    "by_model": [(m, [("audited", i)]) for i, m in enumerate(models)]
                }
            },
            "report_md",
        ),
        _doc_row({"usage": {"rows": [(m, 1, 0.5, True) for m in _ODD]}}, "report_md"),
    ]
    out += [
        _usage_row(
            {"rows": [(m, 1, 0.5, i % 2 == 0) for i, m in enumerate(_ODD)]},
            "usage_text",
        ),
        _usage_row(
            {"unmapped": [(m, i % 3) for i, m in enumerate(_ODD)]}, "usage_text"
        ),
        _usage_row(
            {
                "rows": [("\u8a18" * 16, 1, None, True)],
                "unmapped": [("\u00e9" * 31, 1)],
            },
            "usage_text",
        ),
    ]
    return out


def generate_unicode() -> dict[str, bytes]:
    """What reads the Unicode database: `printable` and padding past ASCII."""
    rows = [*_unicode_reports(), *_unicode_lines(), *_unicode_report_rows()]
    header = {"fixture": "eval_render_unicode", "count": len(rows)}
    return {"eval_render_unicode.jsonl": jsonl([header, *rows])}


# ---------------------------------------------------------------------------
# unit eval_render-3a: eval_render_markdown.jsonl
# ---------------------------------------------------------------------------

#: The window column the markdown rows edit; all time is `SURFACES`. Its
#: `by_rule` lacks the `earlier` group, so the base reads that cell empty.
WINDOW: dict[str, Any] = {
    "rules": ["rc3"],
    "brief": _tally(3, 2),
    "recall": {**_tally(1, 1), "suppressed": {}},
    "settlements": {"brief": 2, "recall": 1},
    "segments": {"sessions": 1, "opened": 1},
    "review_unanswered": {"turns": 0, "chains": 0},
    "grades": {},
    "by_rule": {"rc3": {"brief": _tally(3, 2), "recall": _tally(1, 1)}},
    "membership_delta": {
        "rows": 1,
        "rows_differing": 0,
        "delivered_not_rc3": 0,
        "rc3_not_delivered": 0,
    },
    "note": "window note",
}
BASES["window"] = WINDOW
MD_LABEL = "last 7d"
PAIRS_SEED = 20261206
PAIRS_COUNT = 3000


def _md_lines(window: Any, alltime: Any, label: str, single: bool) -> list[str]:
    return er._surface_markdown_lines(
        window, alltime, window_label=label, single_window=single
    )


def _split_lines(window: Any, alltime: Any, label: str, single: bool) -> list[str]:
    return er._rule_split_markdown_lines(
        window, alltime, window_label=label, single_window=single
    )


def _md_base(kind: str) -> list[str]:
    window, alltime = copy.deepcopy(WINDOW), copy.deepcopy(SURFACES)
    if kind == "split":
        return _split_lines(window, alltime, MD_LABEL, False)
    return _md_lines(window, alltime, MD_LABEL, kind == "single_lines")


def _cell_field(name: str, text: str) -> dict[str, Any]:
    """`text_field`, or the code points of a text holding two backslashes
    in a row, which test_no_golden_file_carries_a_host_fact reads as the
    start of a UNC path once JSON escapes them."""
    if "\\\\" in text:
        return {f"{name}_cps": [ord(ch) for ch in text]}
    return text_field(name, text)


def _escape_rows() -> list[dict[str, Any]]:
    texts = [
        "",
        "plain text",
        *list("\\|`*_~[]!<>&"),
        "\\|`*_~[]!<>&",
        "a|b",
        "[x](http://y)",
        "![i](u)",
        "<b>&amp;</b>",
        "\\n",
        "a\nb",
        "\x1b[31m",
        "\\\x1b",
        "\t\r\x00\x7f",
        "@name www.x.com a@b.c",
        "**bold** _it_ ~~s~~ `c`",
    ]
    return [
        {"k": "escape", "v": _text(t), **_cell_field("r", er._md_escape_cell(t))}
        for t in texts
    ]


def _md_rate_rows() -> list[dict[str, Any]]:
    out = []
    rates: list[list[Any]] = [
        [1, 8, 0.125, 0.125, 0.375],
        [1, 200, 0.005, 0.015, 2.675],
        [0, 0, None, None, None],
        [3, 4, 0.75, None, 0.9],
        [3, 4, 0.75, 0.5, None],
        [-1, I64_MIN, 0.5, 0.5, None],
        [I64_MAX, 1, NAN, NAN, NAN],
        [1, 1, INF, -INF, -0.0],
        [1, 1, -0.001, -0.005, 0.995],
        [1, 1, 1e300, 99.995, 0.0],
    ]
    for k, n, rate, lo, hi in rates:
        for bold in (False, True):
            out.append(
                {
                    "k": "rate",
                    "rate": [k, n, _float(rate), _float(lo), _float(hi)],
                    "bold": bold,
                    **_answer(
                        lambda: er._md_rate_cell(RateCI(k, n, rate, lo, hi), bold=bold)
                    ),
                }
            )
    base = _rate_dict(1, 2)
    dicts: list[Any] = [
        base,
        {},
        [],
        "x",
        None,
        {**base, "rate": True, "ci95_lower": False, "ci95_upper": 1},
        {**base, "rate": "0.5"},
        {**base, "rate": "0.5", "ci95_upper": None},
        {**base, "ci95_lower": [0.5]},
        {**base, "ci95_upper": {"a": 1}},
        {**base, "rate": 10**400},
        {**base, "ci95_lower": datetime(2026, 1, 1)},
        {**base, "rate": PurePosixPath("/p")},
        {**base, "numerator": 10**4301},
        {**base, "numerator": 10**4301, "rate": None},
        {**base, "numerator": 10**4301, "rate": [1]},
        {**base, "numerator": 10**4301, "ci95_lower": [1]},
        {**base, "numerator": [1, {"a": None}], "denominator": 2.5},
        {**base, "numerator": "k", "denominator": None, "ci95_lower": None},
        {**base, "rate": NAN, "ci95_lower": -0.0, "ci95_upper": 2**53 + 1},
        {k: v for k, v in base.items() if k != "torn_read"},
    ]
    for d in dicts:
        for bold in (False, True):
            out.append(
                {
                    "k": "rate_dict",
                    "in": pv(d),
                    "bold": bold,
                    **_answer(
                        lambda: er._md_rate_cell(er._rate_from_dict(d), bold=bold)
                    ),
                }
            )
    return out


def _phrase_rows() -> list[dict[str, Any]]:
    values: list[Any] = [
        0,
        1,
        2,
        -1,
        True,
        False,
        1.0,
        1.5,
        0.0,
        NAN,
        "1",
        "",
        [1],
        [],
        None,
        {"a": 1},
        (1,),
        10**30,
        10**4301,
        datetime(2026, 1, 1),
        PurePosixPath("/p"),
    ]
    return [
        {
            "k": "phrase",
            "n": pv(n),
            **_answer(lambda: er._count_phrase(n, "brief", "briefs")),
        }
        for n in values
    ]


def _note_rows() -> list[dict[str, Any]]:
    specs: list[tuple[str, dict[str, int]]] = [
        (MD_LABEL, {}),
        ("all time", {"events_in_window": 1, "total_events_scanned": 999}),
        (
            MD_LABEL,
            {
                "events_in_window": 2,
                "retrieval_occurrences": 1,
                "applied_total": 1,
                "turns_audited": 1,
            },
        ),
        (MD_LABEL, {"turns_no_signal": 1}),
        (MD_LABEL, {"turns_no_signal": 2, "repeat_audits": 1}),
        (MD_LABEL, {"repeat_audits": -1, "turns_audited": -1}),
        (MD_LABEL, {"turns_no_signal": -1}),
        ("", {"events_in_window": I64_MAX, "retrieval_occurrences": I64_MIN}),
        ("a|b", {"applied_total": 3}),
    ]
    out = []
    for label, n in specs:
        report, _ = build({"n": n})
        out.append(
            {
                "k": "note",
                "label": label,
                "n": n,
                **text_field("r", er._md_denominator_note(label, report)),
            }
        )
    return out


def _md_row(
    kind: str, w: Any, a: Any, label: str = MD_LABEL, single: bool = False
) -> dict[str, Any]:
    window, w_spec = _dict_spec(w)
    alltime, a_spec = _dict_spec(a)
    if kind == "split":
        base, fn = "split", _split_lines
    else:
        base = "single_lines" if single else "lines"
        fn = _md_lines
    return {
        "k": kind,
        "w": w_spec,
        "a": a_spec,
        "label": label,
        "single": single,
        **_ops_answer(lambda: fn(window, alltime, label, single), _md_base(base)),
    }


def _surfaces_md_rows() -> list[dict[str, Any]]:
    w: tuple[str, list[Any]] = ("window", [])
    a: tuple[str, list[Any]] = ("surfaces", [])

    def aw(*edits: tuple[list[str], Any]) -> tuple[str, list[Any]]:
        return ("surfaces", list(edits))

    def ww(*edits: tuple[list[str], Any]) -> tuple[str, list[Any]]:
        return ("window", list(edits))

    group = {"brief": _tally(1, 1), "recall": _tally(0, 0)}
    rows = [
        _md_row("surfaces", w, a),
        _md_row("surfaces", w, a, single=True),
        _md_row("surfaces", None, a),
        _md_row("surfaces", None, a, single=True),
        _md_row("surfaces", w, None),
        _md_row("surfaces", None, None),
        _md_row("surfaces", w, {}),
        _md_row("surfaces", w, []),
        _md_row("surfaces", w, "x"),
        _md_row("surfaces", {}, a),
        _md_row("surfaces", {}, a, single=True),
        _md_row("surfaces", [], a, single=True),
        _md_row("surfaces", "x", a, single=True),
        _md_row("surfaces", [], a),
        _md_row("surfaces", w, a, label="all time"),
        _md_row("surfaces", w, a, label="a|b"),
        _md_row("surfaces", w, aw((["brief"], _ABSENT))),
        _md_row("surfaces", w, aw((["recall", "ignored_rate"], _ABSENT))),
        _md_row("surfaces", w, aw((["recall", "ignored_rate", "torn_read"], _ABSENT))),
        _md_row("surfaces", w, aw((["brief", "shown_used_rate", "rate"], "0.5"))),
        _md_row("surfaces", w, aw((["brief", "shown_used_rate", "rate"], None))),
        _md_row("surfaces", ww((["brief", "ignored_rate"], [])), a),
        _md_row("surfaces", ww((["brief", "ignored_rate"], [])), a, single=True),
        _md_row("surfaces", ww((["recall", "shown_opened_rate", "rate"], 1)), a),
        _md_row("surfaces", w, aw((["brief", "shown"], True))),
        _md_row("surfaces", w, aw((["brief", "shown"], 1), (["recall", "shown"], 0))),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], 0.5), (["recall", "shown"], 0.5))
        ),
        _md_row("surfaces", w, aw((["brief", "shown"], 1.5))),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], True), (["recall", "shown"], False))
        ),
        _md_row("surfaces", w, aw((["brief", "shown"], "a"))),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], "a"), (["recall", "shown"], "b"))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], [1]), (["recall", "shown"], [2]))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], (1,)), (["recall", "shown"], ("x",)))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], [1]), (["recall", "shown"], (2,)))
        ),
        _md_row("surfaces", w, aw((["brief", "shown"], None))),
        _md_row(
            "surfaces",
            w,
            aw((["brief", "shown"], 10**30), (["recall", "shown"], 10**30)),
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], I64_MAX), (["recall", "shown"], 1))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], I64_MIN), (["recall", "shown"], -1))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], 10**400), (["recall", "shown"], 0.5))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], 10**4300), (["recall", "shown"], 1))
        ),
        _md_row(
            "surfaces", w, aw((["brief", "shown"], 2**53), (["recall", "shown"], 1.0))
        ),
        _md_row("surfaces", w, aw((["brief", "shown"], datetime(2026, 1, 1)))),
        _md_row("surfaces", w, aw((["brief", "shown"], _ABSENT))),
        _md_row("surfaces", w, aw((["settlements"], {}))),
        _md_row("surfaces", w, aw((["settlements"], []))),
        _md_row(
            "surfaces",
            w,
            aw((["settlements", "brief"], 1), (["settlements", "recall"], 0)),
        ),
        _md_row("surfaces", w, aw((["settlements", "recall"], 0.25))),
        _md_row("surfaces", w, aw((["segments", "opened"], 1.0))),
        _md_row("surfaces", w, aw((["segments"], None))),
        _md_row("surfaces", w, aw((["review_unanswered", "chains"], True))),
        _md_row("surfaces", w, aw((["review_unanswered", "chains"], _ABSENT))),
        _md_row(
            "surfaces",
            w,
            aw((["brief", "deliveries"], 1), (["recall", "deliveries"], 1)),
        ),
        _md_row("surfaces", w, aw((["brief", "deliveries"], [1, "a"]))),
        _md_row("surfaces", ww((["brief", "deliveries"], _ABSENT)), a),
        _md_row("surfaces", ww((["brief", "deliveries"], _ABSENT)), a, single=True),
        _md_row("surfaces", w, aw((["note"], _ABSENT))),
        _md_row("surfaces", w, aw((["note"], None))),
        _md_row("surfaces", w, aw((["note"], 1.0))),
        _md_row("surfaces", w, aw((["note"], ["n"]))),
        _md_row("surfaces", w, aw((["note"], "a|b\nc"))),
        _md_row("surfaces", w, aw((["note"], ""))),
        _md_row("surfaces", ww((["note"], None)), a),
        _md_row("surfaces", w, aw((["by_rule"], _ABSENT))),
        _md_row(
            "surfaces", w, aw((["by_rule"], _ABSENT), (["membership_delta"], _ABSENT))
        ),
        _md_row("surfaces", w, aw((["by_rule"], []))),
        _md_row("surfaces", w, aw((["by_rule"], None))),
        _md_row("surfaces", w, aw((["by_rule"], {}))),
        _md_row("surfaces", ww((["by_rule"], _ABSENT)), a),
        _md_row("surfaces", ww((["by_rule"], [1])), a),
        _md_row("surfaces", ww((["by_rule"], None)), a),
        _md_row("surfaces", ww((["by_rule", "earlier"], group)), a),
        _md_row("surfaces", ww((["by_rule", "earlier"], group)), a, single=True),
        _md_row("surfaces", ww((["by_rule", "rc3"], {})), a),
        _md_row("surfaces", ww((["by_rule", "rc3"], {})), a, single=True),
        _md_row("surfaces", ww((["by_rule", "rc3", "recall"], [])), a),
        _md_row("surfaces", ww((["by_rule", "rc3"], None)), a),
        _md_row("surfaces", w, aw((["by_rule", "earlier"], _ABSENT))),
        _md_row("surfaces", w, aw((["by_rule", "rc3", "brief"], _ABSENT))),
        _md_row("surfaces", w, aw((["by_rule", "rc3"], []))),
        _md_row(
            "surfaces", ww((["by_rule"], {1: group})), aw((["by_rule"], {True: group}))
        ),
        _md_row(
            "surfaces", ww((["by_rule"], {1.0: group})), aw((["by_rule"], {1: group}))
        ),
        _md_row(
            "surfaces", ww((["by_rule"], {"1": group})), aw((["by_rule"], {1: group}))
        ),
        _md_row(
            "surfaces",
            ww((["by_rule"], {("a", 1): group})),
            aw((["by_rule"], {("a", 1): group, None: group})),
        ),
        _md_row("surfaces", w, aw((["by_rule"], {10**4300: group}))),
        _md_row("surfaces", w, aw((["by_rule"], {10**4300: {}}))),
        _md_row("surfaces", w, aw((["by_rule"], {"a|b\n": group}))),
        _md_row("surfaces", w, aw((["membership_delta"], _ABSENT))),
        _md_row("surfaces", ww((["membership_delta"], _ABSENT)), a),
        _md_row("surfaces", ww((["membership_delta"], [1])), a),
        _md_row("surfaces", ww((["membership_delta"], {})), a),
        _md_row("surfaces", ww((["membership_delta"], {})), a, single=True),
        _md_row("surfaces", w, aw((["membership_delta", "rows"], 1))),
        _md_row("surfaces", w, aw((["membership_delta", "rows_differing"], _ABSENT))),
        _md_row(
            "surfaces", w, aw((["membership_delta", "rc3_not_delivered"], 10**4301))
        ),
        _md_row("surfaces", w, aw((["membership_delta"], None))),
    ]
    rows += [
        _md_row("split", w, a),
        _md_row("split", w, a, single=True),
        _md_row("split", None, a),
        _md_row("split", w, None),
        _md_row("split", w, []),
        _md_row("split", w, "x"),
        _md_row("split", w, {}),
        _md_row("split", [], a),
        _md_row("split", {}, a),
        _md_row("split", {}, {}),
        _md_row("split", [], {}),
        _md_row("split", w, {"by_rule": {}}),
        _md_row("split", w, {"by_rule": {"g": {}}}),
    ]
    return rows


def _sweep_report(spec: dict[str, Any]) -> ThresholdSweepReport:
    n = spec.get("n", {})
    return ThresholdSweepReport(
        generated_at=datetime.fromisoformat(GENERATED_AT),
        window_seconds=spec.get("ws"),
        total_events_scanned=n.get("total_events_scanned", 0),
        events_in_window=n.get("events_in_window", 0),
        replayable_misses=n.get("replayable_misses", 0),
        skipped_legacy_event_count=n.get("skipped_legacy_event_count", 0),
        v1_drift=n.get("v1_drift", 0),
        rows=[
            ThresholdSweepRow(rule, desc, flag, delta, pct)
            for rule, desc, flag, delta, pct in spec.get("rows", [])
        ],
    )


def _sweep_text_rows() -> list[dict[str, Any]]:
    full = [
        ("v1_top1_high", "v1", 12, 0, 1.0),
        ("v2_strict", "d", 9, -3, 0.75),
        ("none_pct", "d", 0, -12, None),
        ("eighth", "d", 1, -11, 0.125),
        ("tiny", "d", 0, 0, 0.0005),
        ("negative", "d", 0, 0, -0.5),
        ("wide", "d", 99999999, 99999987, 12.345),
        ("nan", "d", 0, 0, NAN),
        ("inf", "d", 0, 0, INF),
        ("a_rule_name_of_exactly_thirty_", "d", 1, 1, 0.0),
        ("a rule name well past thirty code points", "d", 1, 1, 0.0),
        ("esc\x1b", "d", I64_MAX, I64_MIN, -0.0),
    ]
    specs: list[dict[str, Any]] = [
        {"ws": 604800},
        {"ws": None},
        {"ws": 90, "n": {"events_in_window": 7, "skipped_legacy_event_count": 3}},
        {"ws": 3600, "n": {"skipped_legacy_event_count": -1, "v1_drift": 2}},
        {
            "ws": 86400,
            "n": {"events_in_window": 20, "replayable_misses": 5, "v1_drift": -2},
            "rows": full[:2],
        },
        {
            "ws": None,
            "n": {
                "total_events_scanned": 999,
                "events_in_window": 123456,
                "replayable_misses": 12,
                "skipped_legacy_event_count": 1,
            },
            "rows": full,
        },
        {"ws": -60, "n": {"events_in_window": I64_MIN, "replayable_misses": I64_MAX}},
        {"ws": 0, "n": {"replayable_misses": -1}},
    ]
    out = []
    for spec in specs:
        written = {
            **spec,
            "rows": [
                [_text(r), d, f, delta, _float(p)]
                for r, d, f, delta, p in spec.get("rows", [])
            ],
        }
        out.append(
            {
                "k": "sweep_text",
                "in": written,
                **text_field("r", er.render_threshold_sweep_text(_sweep_report(spec))),
            }
        )
    return out


#: The edits a drawn pair makes: a key path, then a value (or removal).
PAIR_PATHS = [
    ["brief", "deliveries"],
    ["brief", "shown"],
    ["recall", "shown"],
    ["settlements", "brief"],
    ["settlements", "recall"],
    ["segments", "opened"],
    ["review_unanswered", "chains"],
    ["note"],
    ["by_rule"],
    ["membership_delta"],
    ["membership_delta", "rows"],
    ["brief", "shown_opened_rate", "rate"],
    ["recall", "ignored_rate", "ci95_lower"],
    ["brief", "delivery_helped_rate", "numerator"],
    ["by_rule", "rc3", "brief", "shown_used_rate", "ci95_upper"],
    ["by_rule", "earlier"],
    ["recall"],
    ["brief", "ignored_rate"],
]
PAIR_VALUES: list[Any] = [
    _ABSENT,
    0,
    1,
    2,
    -1,
    True,
    False,
    1.0,
    0.5,
    NAN,
    None,
    "s",
    "",
    [1],
    [],
    {},
    10**20,
    I64_MAX,
]
PAIR_LABELS = [MD_LABEL, "window", "a|b", ""]


def _draw_edit(root: Any, path: list[str], value: Any) -> None:
    """One edit where every key along ``path`` but the last is a dict's;
    otherwise nothing."""
    at = root
    for key in path[:-1]:
        if not isinstance(at, dict) or key not in at:
            return
        at = at[key]
    if not isinstance(at, dict):
        return
    if value is _ABSENT:
        at.pop(path[-1], None)
    else:
        at[path[-1]] = copy.deepcopy(value)


def draw_pair(d: _Draw) -> tuple[Any, Any, str, bool]:
    window = None if d.pick(4) == 0 else copy.deepcopy(WINDOW)
    alltime = None if d.pick(16) == 0 else copy.deepcopy(SURFACES)
    for _ in range(d.pick(4)):
        target = window if d.pick(2) == 0 else alltime
        path = PAIR_PATHS[d.pick(len(PAIR_PATHS))]
        value = PAIR_VALUES[d.pick(len(PAIR_VALUES))]
        _draw_edit(target, path, value)
    label = PAIR_LABELS[d.pick(len(PAIR_LABELS))]
    return window, alltime, label, d.pick(2) == 1


def pairs_digest() -> str:
    """Each drawn pair's lines joined by newlines, or ``!`` and the class
    of what the reference raises, then U+001E, in turn."""
    d = _Draw(PAIRS_SEED)
    digest = hashlib.sha256()
    for _ in range(PAIRS_COUNT):
        window, alltime, label, single = draw_pair(d)
        try:
            answer = "\n".join(_md_lines(window, alltime, label, single))
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            answer = "!" + type(exc).__name__
        digest.update((answer + "\x1e").encode("utf-8"))
    return digest.hexdigest()


def generate_markdown() -> dict[str, bytes]:
    """Unit eval_render-3a: the markdown cells, the recall surfaces
    section with its rule split, and the threshold sweep's text."""
    rows = [
        *_escape_rows(),
        *_md_rate_rows(),
        *_phrase_rows(),
        *_note_rows(),
        *_surfaces_md_rows(),
        *_sweep_text_rows(),
    ]
    header = {
        "fixture": "eval_render_markdown",
        "count": len(rows),
        "window": pv(WINDOW),
        "surfaces": pv(SURFACES),
        "label": MD_LABEL,
        "lines": _md_base("lines"),
        "single_lines": _md_base("single_lines"),
        "split": _md_base("split"),
    }
    pairs = {
        "k": "pairs",
        "seed": PAIRS_SEED,
        "count": PAIRS_COUNT,
        "sha256": pairs_digest(),
    }
    return {"eval_render_markdown.jsonl": jsonl([header, *rows, pairs])}


# ---------------------------------------------------------------------------
# unit eval_render-3b: eval_render_report.jsonl
# ---------------------------------------------------------------------------

REPORT_SEED = 20261207
REPORT_COUNT = 2000
REPORT_VERSION = "9.0.0"
SAME = "same"


def _line(text: str) -> Any:
    """`_text`, or the code points of a line holding two backslashes in a
    row (`_cell_field`'s reason)."""
    if "\\\\" in text:
        return {"cps": [ord(ch) for ch in text]}
    return _text(text)


def _usage(spec: dict[str, Any]) -> tuple[ToolUsageReport, dict[str, Any]]:
    """A usage spec: ``ws``; ``n``, the three counts by field name;
    ``rows``, ``[tool, count, share, has_telemetry]``; ``unmapped``,
    ``[kind, count]`` in the dict's order."""
    n = spec.get("n", {})
    rows = spec.get("rows", [])
    unmapped = spec.get("unmapped", [])
    report = ToolUsageReport(
        generated_at=datetime.fromisoformat(GENERATED_AT),
        window_seconds=spec.get("ws"),
        total_events_scanned=n.get("total_events_scanned", 0),
        events_in_window=n.get("events_in_window", 0),
        total_tool_calls=n.get("total_tool_calls", 0),
        rows=[ToolUsageRow(t, c, s, h) for t, c, s, h in rows],
        unmapped_event_kinds=dict(unmapped),
    )
    written = {k: v for k, v in spec.items() if k in ("ws", "n")}
    if rows:
        written["rows"] = [[_text(t), c, _float(s), h] for t, c, s, h in rows]
    if unmapped:
        written["unmapped"] = [[_text(k), c] for k, c in unmapped]
    return report, written


def _column(spec: dict[str, Any]) -> tuple[EvalReport, dict[str, Any]]:
    """A column is a report spec (`build`) of ``n``, ``rates``,
    ``by_model`` and ``surfaces`` (a dict spec over ``surfaces`` or
    ``window``)."""
    assert set(spec) <= {"n", "rates", "by_model", "surfaces"}, spec
    return build(spec)


def _sweep_written(spec: dict[str, Any]) -> dict[str, Any]:
    return {
        **spec,
        "rows": [
            [_text(r), d, f, delta, _float(p)]
            for r, d, f, delta, p in spec.get("rows", [])
        ],
    }


def doc(spec: dict[str, Any]) -> tuple[ReportDocument, dict[str, Any]]:
    """A document spec: ``gen`` (an `isoformat` text), ``ws``,
    ``version``, ``shape`` (the active memory, event and session counts),
    ``alltime`` and ``window`` (column specs; a window absent, or
    ``same``, is the all-time report itself), ``sweep`` (`_sweep_report`'s
    spec) and ``usage``; each absent key its default."""
    alltime, a_written = _column(spec.get("alltime", {}))
    window_spec = spec.get("window", SAME)
    w_written: Any
    if window_spec == SAME:
        window, w_written = alltime, SAME
    else:
        window, w_written = _column(window_spec)
    usage, u_written = _usage(spec.get("usage", {}))
    shape = spec.get("shape", [0, 0, 0])
    document = ReportDocument(
        generated_at=datetime.fromisoformat(spec.get("gen", GENERATED_AT)),
        window_seconds=spec.get("ws"),
        version=spec.get("version", REPORT_VERSION),
        active_memory_count=shape[0],
        total_events=shape[1],
        distinct_session_count=shape[2],
        window_eval=window,
        alltime_eval=alltime,
        sweep=_sweep_report(spec.get("sweep", {})),
        tool_usage=usage,
    )
    written: dict[str, Any] = {k: spec[k] for k in ("gen", "ws", "shape") if k in spec}
    if "version" in spec:
        written["version"] = _text(spec["version"])
    if "alltime" in spec:
        written["alltime"] = a_written
    if "window" in spec:
        written["window"] = w_written
    if "sweep" in spec:
        written["sweep"] = _sweep_written(spec["sweep"])
    if "usage" in spec:
        written["usage"] = u_written
    return document, written


def _report_base() -> list[str]:
    return er.render_report_markdown(doc({})[0]).split("\n")


def _doc_row(spec: dict[str, Any], kind: str = "report") -> dict[str, Any]:
    """The markdown split at ``\n`` as one edit of the base document's
    lines, or ``x``."""
    document, written = doc(spec)
    try:
        lines = er.render_report_markdown(document).split("\n")
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        return {"k": kind, "in": written, "x": type(exc).__name__}
    edits = [
        [keep, drop, [_line(x) for x in new]]
        for keep, drop, new in _raw_ops(_report_base(), lines)
    ]
    return {"k": kind, "in": written, "ops": edits}


def _raw_ops(base: list[str], lines: list[str]) -> list[Any]:
    """`ops` with the inserted lines as plain texts."""
    if lines == base:
        return []
    [[keep, drop, _]] = ops(base, lines)
    return [[keep, drop, lines[keep : len(lines) - (len(base) - keep - drop)]]]


def _usage_row(spec: dict[str, Any], kind: str = "usage") -> dict[str, Any]:
    report, written = _usage(spec)
    return {
        "k": kind,
        "in": written,
        **_cell_field("r", er.render_tool_usage_text(report)),
    }


def _rates(*torn_at: str, base: tuple[int, int] = (3, 8)) -> dict[str, list[Any]]:
    out = {}
    for name in ("memory_helped_rate", "endorsement_rate", "silent_miss_rate"):
        k, n = base
        r = RateCI.from_counts(k + 9 if name in torn_at else k, n)
        out[name] = [r.numerator, r.denominator, r.rate, r.lower, r.upper, r.torn_read]
    return out


_SWEEP_FULL = [
    ("v1_top1_high", "v1", 12, 0, 1.0),
    ("v2_strict", "d", 9, -3, 0.75),
    ("none_pct", "d", 0, -12, None),
    ("tiny", "d", 0, 0, 0.0005),
    ("half_up", "d", 0, 0, 0.00125),
    ("negative", "d", 0, 0, -0.5),
    ("negative_zero", "d", 0, 0, -0.0),
    ("nan", "d", 0, 0, NAN),
    ("inf", "d", 0, 0, INF),
    ("big", "d", I64_MAX, I64_MIN, 1e300),
    ("a|b`c", "d", 1, 1, 0.0),
]

#: Fourteen tools, the third, twelfth and fourteenth without telemetry.
_TOOLS14 = [
    (f"memory_t{i:02d}", 100 - i, (100 - i) / 1000, i not in (2, 11, 13))
    for i in range(14)
]


def _report_specs() -> list[dict[str, Any]]:
    rates = _rates()
    col = {"rates": rates, "n": {"events_in_window": 5, "turns_audited": 2}}
    specs: list[dict[str, Any]] = [
        {},
        {"ws": 604800},
        {"ws": 604800, "window": {}},
        {"ws": 604800, "window": col},
        {"ws": 604800, "window": {}, "alltime": col},
        {"ws": 604800, "window": col, "alltime": col},
        {"window": col},
        {"window": {"rates": _rates("silent_miss_rate")}},
        {"alltime": col},
        {"ws": 90, "alltime": col},
        {"ws": 0, "window": col},
        {"ws": -60, "window": col},
        {"ws": 3600, "window": col},
        {"ws": 5400, "window": col},
        {"ws": 172800, "window": col},
    ]
    for name in ("memory_helped_rate", "endorsement_rate", "silent_miss_rate"):
        specs.append({"ws": 86400, "window": {"rates": _rates(name)}})
        specs.append({"ws": 86400, "window": {}, "alltime": {"rates": _rates(name)}})
    specs += [
        {"ws": 86400, "alltime": {"rates": _rates("endorsement_rate")}},
        {
            "alltime": {
                "rates": {
                    "memory_helped_rate": [0, 0, None, None, None, False],
                    "endorsement_rate": [1, 1, NAN, -INF, INF, False],
                    "silent_miss_rate": [5, 3, 0.5, None, 0.9, True],
                }
            }
        },
        {
            "ws": 60,
            "window": {"rates": _rates(base=(0, 0))},
            "alltime": {"rates": _rates(base=(1, 200))},
        },
        {
            "alltime": {
                "n": {
                    "events_in_window": 1,
                    "total_events_scanned": 999,
                    "retrieval_occurrences": 1,
                    "applied_total": 1,
                    "turns_audited": 1,
                    "turns_no_signal": 1,
                    "repeat_audits": 1,
                }
            }
        },
        {
            "ws": 60,
            "window": {"n": {"turns_no_signal": 2, "repeat_audits": -1}},
            "alltime": {"n": {"events_in_window": I64_MAX, "applied_total": I64_MIN}},
        },
        {"shape": [1, 1, 1]},
        {"shape": [2, 0, 1]},
        {"shape": [-1, I64_MAX, I64_MIN]},
        {"gen": "2026-11-25T12:00:00+00:00"},
        {"gen": "2026-11-25T12:00:00.000001+00:00"},
        {"gen": "2026-11-25T12:00:00.500000+05:30"},
        {"gen": "2026-11-25T12:00:00-08:00"},
        {"gen": "2026-11-25T12:00:00+05:30:15"},
        {"gen": "2026-11-25T12:00:00"},
        {"gen": "0001-01-01T00:00:00+00:00", "ws": 60},
        {"version": ""},
        {"version": "9.0.0rc1+a|b"},
        {"alltime": {"by_model": [("claude", [("audited", 3)])]}},
        {
            "alltime": {
                "by_model": [
                    ("zeta", [("audited", 1), ("no_signal", 2), ("misses", 3)]),
                    ("Zeta", [("misses", I64_MAX)]),
                    ("_", []),
                    ("a", [("audited", I64_MIN), ("other", 5)]),
                    ("aa", [("no_signal", -1)]),
                    ("", [("audited", 0)]),
                ]
            }
        },
        {
            "alltime": {
                "by_model": [
                    ("a|b", [("audited", 1)]),
                    ("*bold*", [("audited", 1)]),
                    ("`code`", [("audited", 1)]),
                    ("[x](y)", [("audited", 1)]),
                    ("<b>&amp;", [("audited", 1)]),
                    ("esc\x1b[0m", [("audited", 1)]),
                    ("back\\slash", [("audited", 1)]),
                    ("tab\tnew\nline", [("audited", 1)]),
                ]
            }
        },
        {"ws": 60, "window": {"by_model": [("w", [("audited", 1)])]}},
        {"sweep": {"n": {"replayable_misses": 0}, "rows": _SWEEP_FULL[:2]}},
        {"sweep": {"n": {"replayable_misses": 1}, "rows": _SWEEP_FULL[:1]}},
        {"sweep": {"n": {"replayable_misses": 12}, "rows": _SWEEP_FULL}},
        {"sweep": {"n": {"replayable_misses": 2, "skipped_legacy_event_count": 1}}},
        {"sweep": {"n": {"replayable_misses": -1, "skipped_legacy_event_count": 3}}},
        {
            "sweep": {
                "n": {"replayable_misses": I64_MAX, "skipped_legacy_event_count": -1}
            }
        },
        {"sweep": {"n": {"skipped_legacy_event_count": 5}}},
        {
            "usage": {
                "n": {"total_tool_calls": 1},
                "rows": [("memory_search", 1, 1.0, True)],
            }
        },
        {
            "usage": {
                "n": {"total_tool_calls": 0},
                "rows": [
                    ("memory_search", 0, None, True),
                    ("memory_health", 0, None, False),
                    ("a|b", -1, -0.0, True),
                    ("tiny", 0, 0.00125, True),
                    ("nan", 0, NAN, True),
                ],
            }
        },
        {"usage": {"n": {"total_tool_calls": 12}, "rows": _TOOLS14[:12]}},
        {"usage": {"n": {"total_tool_calls": 2}, "rows": _TOOLS14}},
        {
            "usage": {
                "n": {"total_tool_calls": I64_MIN},
                "rows": [(t, c, s, False) for t, c, s, _ in _TOOLS14],
            }
        },
        {
            "usage": {"unmapped": [("x", 1)], "ws": 60, "n": {"events_in_window": 9}},
        },
        {"alltime": {"surfaces": ("surfaces", [])}},
        {"ws": 604800, "alltime": {"surfaces": ("surfaces", [])}},
        {
            "ws": 604800,
            "window": {"surfaces": ("window", [])},
            "alltime": {"surfaces": ("surfaces", [])},
        },
        {
            "window": {"surfaces": ("window", [])},
            "alltime": {"surfaces": ("surfaces", [])},
        },
        {"ws": 604800, "window": {}, "alltime": {"surfaces": ("surfaces", [])}},
        {"ws": 604800, "window": {"surfaces": ("window", [])}},
        {"alltime": {"surfaces": {}}},
        {
            "ws": 60,
            "window": {"surfaces": []},
            "alltime": {"surfaces": ("surfaces", [])},
        },
        {
            "ws": 60,
            "window": {"surfaces": ("window", [(["note"], None)])},
            "alltime": {"surfaces": ("surfaces", [(["note"], 1)])},
        },
        {
            "ws": 2592000,
            "shape": [12, 3456, 7],
            "window": {**col, "by_model": [("claude", [("audited", 2)])]},
            "alltime": {
                "rates": _rates("memory_helped_rate", base=(40, 90)),
                "n": {"events_in_window": 3456, "retrieval_occurrences": 90},
                "by_model": [("claude", [("audited", 9), ("misses", 1)])],
                "surfaces": ("surfaces", []),
            },
            "sweep": {
                "n": {"replayable_misses": 12, "skipped_legacy_event_count": 2},
                "rows": _SWEEP_FULL[:3],
            },
            "usage": {"n": {"total_tool_calls": 2}, "rows": _TOOLS14},
        },
    ]
    return specs


_UNMAPPED_TIED = [("zeta", 2), ("alpha", 2), ("mid", 5), ("b", 1), ("Alpha", 2)]


def _usage_specs() -> list[dict[str, Any]]:
    shares = [None, 0.0, -0.0, 0.5, 1.0, 1.5, -0.5, 0.04, 0.05, 0.15, NAN, INF, 1e-9]
    return [
        {},
        {"ws": 604800},
        {"ws": 90, "n": {"events_in_window": 7, "total_tool_calls": 3}},
        {"ws": -60, "n": {"events_in_window": I64_MIN, "total_tool_calls": I64_MAX}},
        {"ws": 0, "n": {"total_events_scanned": 999}},
        {"rows": [("memory_search", 3, s, True) for s in shares]},
        {"rows": [("memory_health", 0, None, False), ("memory_x", 0, 0.5, False)]},
        {
            "rows": [
                ("a_tool_name_of_exactly_thirty", 1, 0.5, True),
                ("a tool name well past thirty code points", 1, 0.5, True),
                ("esc\x1b", -5, None, True),
                ("", I64_MIN, 0.25, True),
                ("big", I64_MAX, 0.75, True),
            ]
        },
        {"rows": _TOOLS14},
        {"unmapped": _UNMAPPED_TIED},
        {
            "unmapped": [
                ("a_kind_of_exactly_thirty_cps_", 1),
                ("a kind well past thirty code points long", 1),
                ("esc\x1b[31m", 3),
                ("", 0),
                ("neg", -2),
                ("max", I64_MAX),
                ("min", I64_MIN),
            ]
        },
        {
            "ws": 3600,
            "n": {"events_in_window": 40, "total_tool_calls": 14},
            "rows": _TOOLS14[:4],
            "unmapped": _UNMAPPED_TIED,
        },
    ]


DOC_DATES = [
    GENERATED_AT,
    "2026-11-25T12:00:00+00:00",
    "2026-11-25T12:00:00.000010-03:30",
    "2026-11-25T12:00:00",
]
VERSIONS = ["9.0.0", "", "9.1.0.dev3"]
SWEEP_POOL = [r for r in _SWEEP_FULL if r[0] != "big"]
SHARE_POOL: list[float | None] = [None, 0.0, 0.5, 1.0, 0.125, NAN, -0.0]
KIND_POOL = ["k_a", "k_b", "K", "_", "zz", "a", "esc\x1b"]
NOTE_FIELDS = [
    "events_in_window",
    "retrieval_occurrences",
    "applied_total",
    "turns_audited",
    "turns_no_signal",
    "repeat_audits",
]


def _draw_column(d: _Draw) -> EvalReport:
    report = _empty()
    for name in NOTE_FIELDS:
        setattr(report, name, _draw_count(d))
    for name in ("memory_helped_rate", "endorsement_rate", "silent_miss_rate"):
        if d.pick(4) != 0:
            setattr(report, name, RateCI.from_counts(d.pick(12), d.pick(12)))
    start = d.pick(len(MODELS))
    by_model: dict[str, dict[str, int]] = {}
    for i in range(d.pick(4)):
        counts = {}
        for key in COUNT_KEYS:
            if d.pick(3) != 0:
                counts[key] = _draw_count(d)
        by_model[MODELS[(start + i) % len(MODELS)]] = counts
    report.by_model = by_model
    s = d.pick(8)
    if s == 0:
        report.surfaces = copy.deepcopy(SURFACES)
    elif s == 1:
        report.surfaces = copy.deepcopy(WINDOW)
    return report


def draw_doc(d: _Draw) -> ReportDocument:
    """One document of the sweep; the native test draws it by the same
    steps."""
    gen = datetime.fromisoformat(DOC_DATES[d.pick(len(DOC_DATES))])
    ws = None if d.pick(3) == 0 else SECONDS[d.pick(len(SECONDS))]
    alltime = _draw_column(d)
    window = alltime if d.pick(2) == 0 else _draw_column(d)
    version = VERSIONS[d.pick(len(VERSIONS))]
    shape = [_draw_count(d), _draw_count(d), _draw_count(d)]
    sweep_rows = []
    for _ in range(d.pick(5)):
        rule, desc, _, _, _ = SWEEP_POOL[d.pick(len(SWEEP_POOL))]
        pct = SHARE_POOL[d.pick(len(SHARE_POOL))]
        sweep_rows.append(
            ThresholdSweepRow(rule, desc, _draw_count(d), _draw_count(d), pct)
        )
    sweep = _sweep_report({})
    sweep.replayable_misses = 0 if d.pick(3) == 0 else _draw_count(d)
    sweep.skipped_legacy_event_count = 0 if d.pick(2) == 0 else _draw_count(d)
    sweep.rows = sweep_rows
    usage, _ = _usage({})
    usage.window_seconds = None if d.pick(2) == 0 else SECONDS[d.pick(len(SECONDS))]
    usage.events_in_window = _draw_count(d)
    usage.total_tool_calls = _draw_count(d)
    usage.rows = [
        ToolUsageRow(
            f"memory_t{i:02d}",
            _draw_count(d),
            SHARE_POOL[d.pick(len(SHARE_POOL))],
            d.pick(4) != 0,
        )
        for i in range(d.pick(15))
    ]
    start = d.pick(len(KIND_POOL))
    usage.unmapped_event_kinds = {
        KIND_POOL[(start + i) % len(KIND_POOL)]: d.pick(3) for i in range(d.pick(5))
    }
    return ReportDocument(
        generated_at=gen,
        window_seconds=ws,
        version=version,
        active_memory_count=shape[0],
        total_events=shape[1],
        distinct_session_count=shape[2],
        window_eval=window,
        alltime_eval=alltime,
        sweep=sweep,
        tool_usage=usage,
    )


def report_digest() -> str:
    """Each drawn document's markdown (or ``!`` and the class of what the
    reference raises), U+001E, its tool usage text, U+001E, in turn."""
    d = _Draw(REPORT_SEED)
    digest = hashlib.sha256()
    for _ in range(REPORT_COUNT):
        document = draw_doc(d)
        try:
            answer = er.render_report_markdown(document)
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            answer = "!" + type(exc).__name__
        answer += "\x1e" + er.render_tool_usage_text(document.tool_usage) + "\x1e"
        digest.update(answer.encode("utf-8"))
    return digest.hexdigest()


def generate_report() -> dict[str, bytes]:
    """Unit eval_render-3b: `render_report_markdown` with its sections
    over document specs, and `render_tool_usage_text`.

    The header holds the base surfaces dicts (``window``, ``surfaces``),
    the default ``version`` and the default document's markdown split at
    ``\n`` (``report_lines``). A ``report`` row holds ``in``, a document
    spec (`doc`), and ``ops``, the markdown's lines as one edit of
    ``report_lines``, or ``x``, the class of what the reference raises; a
    ``usage`` row holds ``in``, a usage spec (`_usage`), and ``r``, the
    whole text. A line holding two backslashes in a row is written as its
    code points. The last row draws ``count`` documents by `draw_doc`
    from ``seed`` and pins the SHA-256 of their answers in turn
    (`report_digest`). The file is not gated: its texts are ASCII but for
    the renderer's own characters, which every Unicode release calls
    printable, and floats format from the exact binary value."""
    rows = [
        *[_doc_row(s) for s in _report_specs()],
        *[_usage_row(s) for s in _usage_specs()],
    ]
    header = {
        "fixture": "eval_render_report",
        "count": len(rows),
        "generated_at": GENERATED_AT,
        "version": REPORT_VERSION,
        "window": pv(WINDOW),
        "surfaces": pv(SURFACES),
        "report_lines": [_line(x) for x in _report_base()],
    }
    sweep = {
        "k": "sweep",
        "seed": REPORT_SEED,
        "count": REPORT_COUNT,
        "sha256": report_digest(),
    }
    return {"eval_render_report.jsonl": jsonl([header, *rows, sweep])}
