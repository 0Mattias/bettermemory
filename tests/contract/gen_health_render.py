"""Fixtures: health's renderers (``health_render.jsonl``), what
`health_render.render_text` prints for a `HealthReport` and what
`health_render.render_json` writes.

The native build reads them in
``native/crates/bettermemory-core/tests/golden_health_render.rs``.

The first line is a header with the count of rows and the row cap of the
dead-weight and cold buckets. Then one row per hand report, ``k``
``"render"``, ``case`` its name, ``in`` the report as
`gen_health_model._report_in` spells it (the fields a case sets; the rest
keep the constructor's defaults), ``text`` the whole of `render_text` (a
`_common.text_field`; ``{"x": class}`` where it raises) and ``json`` the
SHA-256 of `render_json`'s text (``{"x": class}`` where it raises). The
first two rows also hold ``json_text``, the whole JSON text.

The hand reports cover an empty report and every section at zero, one,
twenty and twenty-one rows; episode volume with and without prunable
sessions and at one session; dead weight suppressed by the telemetry
coverage; marker rates of 0, 1/3, 1, negative and huge counts; widths
overflowing; actors with and without models and principals; verification
debt and cold endorsements capped; silent misses with no audits, no misses
and misses, counts past 2**53 among them, where dividing two doubles
prints another rate; commit drift with unread causes and none; cross-repo
groups clean, drifted and unread; and skipped entries holding non-str
values or missing a key (KeyError), or not dicts (TypeError). The cases
are packed into as few reports as keep each section's cases apart
(`_merged`): ``case`` names the cases a report holds, joined by ``; ``,
and the empty report and each raising case stand alone.
A marker's rate cannot be NaN or infinite: `override_rate` divides two
ints and is 0.0 for a total that is not positive.

The last line is a sweep: ``count`` reports drawn by
`gen_health_model.draw_report` from ``seed``; each even-numbered draw's
skipped entries gain ``worktree_root``, the entry's ``repo`` (the drawn
entries have none, and would all raise KeyError). ``text_sha256`` is the
SHA-256 of one line per draw, `render_text` with its final newline taken
off or ``!`` and the exception's class; ``json_sha256`` the same of
`render_json`; ``text_raised`` and ``json_raised`` count the raising
draws.

No answer depends on the interpreter, its Unicode tables or the platform:
the escaped characters are C0, C1, DEL, line and paragraph separators, a
lone surrogate and Cf characters that every Unicode release since 4.0
holds (U+00AD, U+200B, U+FEFF); `str()` of a skipped value spells only
ASCII and stable letters; and the one int past CPython's digit limit
raises ValueError under 3.11 to 3.14 alike. The file is not gated.
"""

from __future__ import annotations

import hashlib
import sys
from datetime import datetime
from typing import Any

from bettermemory import health_model as hm
from bettermemory import health_render as hrender

from . import gen_health_model as ghm
from ._common import jsonl, text_field
from .gen_health_model import D1, I64_MAX, I64_MIN, _Draw, draw_report

SEED = 20261203
COUNT = 2000

_N1 = datetime(2026, 3, 1, 12, 0)
_ESC = "e\x00\x1b[31m\x7f\x85\x9f\n\r  ­​﻿\ud800\t|"


def _base(**kw: Any) -> dict[str, Any]:
    return {
        "generated_at": D1,
        "window_days": 30,
        "total_active_memories": 0,
        "total_events": 0,
        "distinct_sessions": 0,
        **kw,
    }


def _mem(i: int, **kw: Any) -> dict[str, Any]:
    return {
        "id": f"m{i}",
        "scopes": [],
        "summary": "",
        "created": D1,
        "updated": D1,
        **kw,
    }


def _mems(n: int, **kw: Any) -> list[dict[str, Any]]:
    return [_mem(i, **kw) for i in range(n)]


def _drow(i: int, **kw: Any) -> dict[str, Any]:
    return {
        "id": f"r{i}",
        "scopes": [],
        "summary": "",
        "last_verified_at": None,
        "commits_since_verify": i,
        **kw,
    }


_ROW = _mem(
    0,
    id="m-\x1b​\ud800",
    scopes=["a", "b\n", "cé"],
    summary=_ESC,
    retrieval_count=I64_MAX,
    applied_count=I64_MIN,
    auto_applied_count=-1,
    explicit_applied_count=2,
    contradicted_count=7,
)
_VOLUME = {
    "sessions": 4,
    "episodes": 31,
    "bytes": 20480,
    "prunable_sessions": 0,
    "ttl_days": 30,
}
_SUPPRESSED = {
    "hook_telemetry_events": 0,
    "covered": False,
    "dead_weight_suppressed": True,
    "cold_endorsement_suppressed": True,
    "reason": hm._HOOKLESS_REASON,
}


def _volume(**kw: Any) -> dict[str, Any]:
    return {"episode_volume": {**_VOLUME, **kw}}


def _marker(name: str, fires: int, overrides: int) -> dict[str, Any]:
    return {"marker": name, "fire_count": fires, "override_count": overrides}


def _scope(name: str, *counts: int) -> dict[str, Any]:
    keys = ("active", "dead", "cold", "contradicted", "applied_total")
    return {"scope": name, **dict(zip(keys, counts, strict=True))}


def _actor(client: str | None, **kw: Any) -> dict[str, Any]:
    return {"client": client, **kw}


def _silent(audited: int, miss: int, unique: int, no_signal: int) -> dict[str, Any]:
    return {
        "silent_misses": {
            "audited_total": audited,
            "miss_total": miss,
            "unique_miss_memories": unique,
            "no_signal_total": no_signal,
        }
    }


def _drift(**kw: Any) -> dict[str, Any]:
    return {
        "commit_drift_debt": {
            "current_repo": "github.com/a/b",
            "current_cwd": "/w/b",
            **kw,
        }
    }


def _group(repo: str, **kw: Any) -> dict[str, Any]:
    return {"repo": repo, "worktree_root": f"/w/{repo}", **kw}


def _cross(**kw: Any) -> dict[str, Any]:
    return {"cross_repo_drift": kw}


_SKIP = {"repo": "c", "worktree_root": "/w/c", "reason": "missing"}

_CASES: list[tuple[str, dict[str, Any]]] = [
    ("empty", _base()),
    (
        "totals",
        _base(
            window_days=-1,
            total_active_memories=I64_MAX,
            total_events=I64_MIN,
            distinct_sessions=1,
        ),
    ),
    ("naive generated_at", _base(generated_at=_N1)),
    ("offset generated_at", _base(generated_at=D1.astimezone(ghm.SEC30))),
    ("episodes, none prunable", _base(**_volume())),
    ("episodes, one prunable", _base(**_volume(prunable_sessions=1))),
    ("episodes, two prunable", _base(**_volume(prunable_sessions=2, ttl_days=-7))),
    ("episodes, negative prunable", _base(**_volume(prunable_sessions=-1))),
    ("episodes, one session", _base(**_volume(sessions=1, bytes=999))),
    ("episodes, zero sessions", _base(**_volume(sessions=0, bytes=0, episodes=0))),
    ("episodes, bytes 1000", _base(**_volume(bytes=1000))),
    ("episodes, bytes negative", _base(**_volume(bytes=-1234567))),
    ("episodes, bytes min", _base(**_volume(bytes=I64_MIN, sessions=-1))),
    ("episodes, bytes max", _base(**_volume(bytes=I64_MAX, prunable_sessions=I64_MAX))),
    ("dead weight one", _base(dead_weight=[_ROW])),
    ("dead weight twenty", _base(dead_weight=_mems(20))),
    ("dead weight twenty-one", _base(dead_weight=_mems(21, scopes=["g"]))),
    ("dead weight twenty-five", _base(dead_weight=_mems(25))),
    ("dead weight suppressed", _base(telemetry_coverage=_SUPPRESSED)),
    (
        "dead weight suppressed, no reason",
        _base(telemetry_coverage={**_SUPPRESSED, "reason": None}),
    ),
    (
        "dead weight suppressed, escaped reason",
        _base(telemetry_coverage={**_SUPPRESSED, "reason": _ESC}),
    ),
    (
        "dead weight suppressed, empty reason",
        _base(telemetry_coverage={**_SUPPRESSED, "reason": ""}),
    ),
    (
        "dead weight covered",
        _base(telemetry_coverage={**_SUPPRESSED, "dead_weight_suppressed": False}),
    ),
    (
        "dead weight suppressed with rows",
        _base(dead_weight=_mems(1), telemetry_coverage=_SUPPRESSED),
    ),
    ("cold one", _base(cold_memories=[_ROW])),
    ("cold twenty", _base(cold_memories=_mems(20))),
    ("cold twenty-one", _base(cold_memories=_mems(21))),
    ("heavily used one", _base(heavily_used=[_ROW])),
    ("heavily used twenty-one", _base(heavily_used=_mems(21, applied_count=3))),
    ("contradicted one", _base(contradicted=[_ROW])),
    ("contradicted two", _base(contradicted=_mems(2, contradicted_count=-1))),
    (
        "markers",
        _base(
            marker_stats=[
                _marker("m", 3, 1),
                _marker("third", 2, 1),
                _marker("zero", 0, 0),
                _marker("all", 0, 5),
                _marker("negative fires", -5, 10),
                _marker("negative total", I64_MIN, 0),
                _marker("negative rate", 2, -1),
                _marker("tiny", 2**53, 1),
                _marker("tiny negative", 2**53 + 2, -1),
                _marker("half", I64_MAX, I64_MAX),
                _marker("near one", 1, I64_MAX),
                _marker("huge", 1 - I64_MAX, I64_MAX),
                _marker("2/3", 1, 2),
                _marker("1/7", 6, 1),
                _marker("0.05%", 1999, 1),
            ]
        ),
    ),
    (
        "marker widths",
        _base(
            marker_stats=[
                _marker("x" * 23, 1, 0),
                _marker("x" * 24, 1, 0),
                _marker("x" * 30, 1, 0),
                _marker("é\U0001f600", 1, 0),
                _marker("\x1b" * 6, 1, 0),
                _marker("\x1b" * 7, 1, 0),
                _marker("", 1, 0),
                _marker("tab\there", 1, 0),
            ]
        ),
    ),
    (
        "scope health",
        _base(
            scope_health=[
                _scope("global", 1, 2, 3, 4, 5),
                _scope("x" * 28, 999, 1000, -1, -10, -100),
                _scope("y" * 31, I64_MAX, I64_MIN, 0, 0, I64_MAX),
                _scope("s\ud800\n", 12, 123, 1234, 12, 0),
                _scope("", 0, 0, 0, 0, 0),
            ]
        ),
    ),
    (
        "actors undeclared only",
        _base(
            actor_slices={
                "undeclared": _actor(
                    None,
                    memories=40,
                    memories_in_window=2,
                    events=123456,
                    searches=I64_MAX,
                    applies=-1,
                ),
            }
        ),
    ),
    (
        "actors declared",
        _base(
            actor_slices={
                "declared": [
                    _actor(
                        "claude-code",
                        memories=3,
                        events=9,
                        models={
                            "b": 1,
                            "a": 2,
                            "é": 1,
                            "\U0001f600": 1,
                            "￿": 1,
                            "m\n": 1,
                            "": 4,
                        },
                    ),
                    _actor(None, principals={"z": 1, "a": 2}),
                    _actor("", models={"m": 1}, principals={"p\x1b": 1}),
                    _actor(
                        "c" * 25 + "\ud800",
                        memories=123456,
                        memories_in_window=-12345,
                        events=1234567,
                        searches=I64_MIN,
                        applies=I64_MAX,
                    ),
                    _actor("x" * 20, models={}, principals={}),
                ],
            }
        ),
    ),
    ("rare scopes", _base(rare_scopes=["projects:a", "", _ESC])),
    ("orphans", _base(orphan_use_events=3)),
    ("orphans negative", _base(orphan_use_events=-1)),
    ("verification none", _base(verification_debt={"stale_after_days": 30})),
    (
        "verification counts only",
        _base(
            verification_debt={
                "stale_after_days": -2,
                "never_verified_total": 4,
                "stale_total": -1,
                "fresh_count": I64_MAX,
                "never_verified_checkable": 1,
                "stale_checkable": 2,
            }
        ),
    ),
    (
        "verification rows at zero totals",
        _base(
            verification_debt={
                "stale_after_days": 30,
                "never_verified": [_ROW],
                "stale": _mems(1),
            }
        ),
    ),
    (
        "verification capped",
        _base(
            verification_debt={
                "stale_after_days": 30,
                "never_verified": _mems(2),
                "never_verified_total": 5,
                "stale": [
                    _mem(0, last_verified_at=D1),
                    _mem(1, last_verified_at=None),
                    _mem(2, last_verified_at=_N1),
                    _mem(3, last_verified_at=D1.astimezone(ghm.MICRO)),
                ],
                "stale_total": I64_MAX,
            }
        ),
    ),
    (
        "verification totals under rows",
        _base(
            verification_debt={
                "stale_after_days": 30,
                "never_verified": _mems(3),
                "never_verified_total": 1,
                "stale": _mems(2),
                "stale_total": 2,
            }
        ),
    ),
    (
        "cold endorsements none with rows",
        _base(
            cold_endorsement_memories={
                "min_retrievals": 30,
                "rows": _mems(2),
                "total": 0,
            }
        ),
    ),
    (
        "cold endorsements negative",
        _base(
            cold_endorsement_memories={
                "min_retrievals": 30,
                "rows": _mems(1),
                "total": -1,
            }
        ),
    ),
    (
        "cold endorsements one",
        _base(
            cold_endorsement_memories={
                "min_retrievals": I64_MIN,
                "rows": [_ROW],
                "total": 1,
            }
        ),
    ),
    (
        "cold endorsements capped",
        _base(
            cold_endorsement_memories={
                "min_retrievals": 30,
                "rows": _mems(2, retrieval_count=31),
                "total": I64_MAX,
            }
        ),
    ),
    (
        "cold endorsements rows past total",
        _base(
            cold_endorsement_memories={
                "min_retrievals": 30,
                "rows": _mems(3),
                "total": 2,
            }
        ),
    ),
    ("silent misses no signal", _base(**_silent(0, 0, 0, 3))),
    ("silent misses no misses", _base(**_silent(5, 0, 0, 0))),
    ("silent misses one memory", _base(**_silent(3, 1, 1, 2))),
    ("silent misses memories", _base(**_silent(7, 2, 2, 0))),
    ("silent misses no unique", _base(**_silent(4, 4, 0, 0))),
    ("silent misses negative unique", _base(**_silent(4, 1, -1, 0))),
    ("silent misses no audits", _base(**_silent(0, 2, 1, 0))),
    ("silent misses no audits, no signal", _base(**_silent(0, 2, 1, 1))),
    ("silent misses negative audits", _base(**_silent(-1, 2, 1, 0))),
    ("silent misses negative misses", _base(**_silent(3, -1, 0, 0))),
    ("silent misses all negative", _base(**_silent(-1, -1, -1, -1))),
    ("silent misses past 2**53", _base(**_silent(3, 2**53 + 1, 1, 0))),
    (
        "silent misses at the ends",
        _base(**_silent(I64_MAX, I64_MAX - 1, I64_MIN, I64_MAX)),
    ),
    ("silent misses min misses", _base(**_silent(1, I64_MIN, 0, 0))),
    ("drift none", _base(**_drift())),
    ("drift anchor none", _base(**_drift(current_repo=None))),
    ("drift anchor empty", _base(**_drift(current_repo=""))),
    ("drift anchor escaped", _base(**_drift(current_repo=_ESC))),
    (
        "drift unread with causes",
        _base(
            **_drift(
                unread=2,
                unread_causes={"timeout": 1, "error": 1, "e\x1b": -3, "": 0},
                unread_ids=["b", "a"],
            )
        ),
    ),
    ("drift unread without causes", _base(**_drift(unread=2))),
    (
        "drift unread negative",
        _base(**_drift(unread=-1, unread_causes={"shallow": I64_MAX})),
    ),
    (
        "drift rows",
        _base(
            **_drift(
                rows=[
                    _drow(
                        0, last_verified_at=D1, scopes=["projects:a", "b"], summary=_ESC
                    ),
                    _drow(1, id=_ESC, commits_since_verify=I64_MIN),
                ],
                total_drifted=40,
                unread=1,
                unread_causes={"timeout": 1},
            )
        ),
    ),
    (
        "drift rows past total",
        _base(**_drift(rows=[_drow(0), _drow(1)], total_drifted=1)),
    ),
    ("cross empty", _base(**_cross())),
    (
        "cross groups",
        _base(
            **_cross(
                groups=[
                    _group("clean", candidates=3, last_checked_at=D1),
                    _group(
                        "drifted",
                        rows=[_drow(5, last_verified_at=D1)],
                        total_drifted=2,
                        candidates=I64_MAX,
                    ),
                    _group(
                        "unread", unread=1, unread_causes={"error": 1}, candidates=-1
                    ),
                    _group(
                        "both",
                        rows=[_drow(1)],
                        total_drifted=1,
                        unread=I64_MIN,
                        last_checked_at=_N1,
                    ),
                    _group(_ESC, total_drifted=-3, rows=[_drow(2)]),
                ],
                total_drifted=3,
                unanchorable=4,
            )
        ),
    ),
    ("cross unanchorable negative", _base(**_cross(unanchorable=-1, total_drifted=-2))),
    (
        "cross skipped",
        _base(
            **_cross(
                skipped=[
                    _SKIP,
                    {**_SKIP, "last_checked_at": "2026-03-01T12:00:00+00:00"},
                    {**_SKIP, "last_checked_at": ""},
                    {**_SKIP, "last_checked_at": 0},
                    {**_SKIP, "last_checked_at": None},
                    {**_SKIP, "last_checked_at": []},
                    {**_SKIP, "last_checked_at": 0.0},
                    {**_SKIP, "last_checked_at": D1},
                    {**_SKIP, "last_checked_at": _ESC},
                    {"reason": 5, "worktree_root": None, "repo": ["a", 1, None, True]},
                    {
                        "repo": {"k": "vé", "n": [1.5, -0.0]},
                        "worktree_root": ("t",),
                        "reason": False,
                        "last_checked_at": 1e300,
                    },
                    {
                        "repo": _ESC,
                        "worktree_root": "\U0001f600",
                        "reason": "a\nb",
                        "extra": 1,
                    },
                ]
            )
        ),
    ),
    (
        "cross skipped without repo",
        _base(
            **_cross(
                skipped=[
                    _SKIP,
                    {"worktree_root": "/w", "reason": "r"},
                ]
            )
        ),
    ),
    (
        "cross skipped without worktree_root",
        _base(
            **_cross(
                skipped=[
                    {"repo": "c", "reason": "r"},
                ]
            )
        ),
    ),
    (
        "cross skipped without reason",
        _base(
            **_cross(
                skipped=[
                    {"repo": "c", "worktree_root": "/w"},
                ]
            )
        ),
    ),
    ("cross skipped not a dict", _base(**_cross(skipped=["c"]))),
    ("cross skipped a list", _base(**_cross(skipped=[["repo"]]))),
    ("cross skipped none", _base(**_cross(skipped=[None]))),
    (
        "cross skipped int past the digit limit",
        _base(
            **_cross(
                skipped=[
                    {"repo": 10**4300, "worktree_root": "/w", "reason": "r"},
                ]
            )
        ),
    ),
    (
        "to_dict raises",
        _base(
            dead_weight=[
                _mem(
                    0,
                    last_contradicted_at=D1,
                    last_verified_at=_N1,
                )
            ]
        ),
    ),
]


def _try(fn: Any) -> Any:
    try:
        return fn()
    except Exception as exc:  # the class is the answer
        return exc


def _text(report: hm.HealthReport) -> dict[str, Any]:
    out = _try(lambda: hrender.render_text(report))
    if isinstance(out, Exception):
        return {"x": type(out).__name__}
    return text_field("v", out)


def _json(report: hm.HealthReport) -> tuple[dict[str, Any], str | None]:
    out = _try(lambda: hrender.render_json(report))
    if isinstance(out, Exception):
        return {"x": type(out).__name__}, None
    return {"sha256": hashlib.sha256(out.encode("ascii")).hexdigest()}, out


def _spelled(c: dict[str, Any]) -> dict[str, Any]:
    """`_report_in`, with CPython's limit on writing an int lifted while
    it spells: one skipped entry holds an int past it, which `render_text`
    and `render_json` meet under the default limit."""
    limit = sys.get_int_max_str_digits()
    sys.set_int_max_str_digits(0)
    try:
        return ghm._report_in(c)
    finally:
        sys.set_int_max_str_digits(limit)


# Cases that stand alone: the empty report, and each that raises (its
# text is the exception, which would hide the other cases' lines).
_SOLO = {
    "empty",
    "cross skipped without repo",
    "cross skipped without worktree_root",
    "cross skipped without reason",
    "cross skipped not a dict",
    "cross skipped a list",
    "cross skipped none",
    "cross skipped int past the digit limit",
    "to_dict raises",
}
# Fields one section reads together: the coverage line depends on the
# dead-weight list.
_CLASS = {"telemetry_coverage": "dead_weight"}


def _merged() -> list[tuple[str, dict[str, Any]]]:
    """The cases packed into as few reports as keep each section's cases
    apart: a case joins the first report that sets none of its fields
    (each field by its class); a solo case stands alone."""
    base = _base()
    packs: list[tuple[list[str], dict[str, Any], set[str]]] = []
    for name, c in _CASES:
        delta = {k: v for k, v in c.items() if k not in base or v != base[k]}
        if name in _SOLO:
            packs.append(([name], delta, {"*"}))
            continue
        keys = {_CLASS.get(k, k) for k in delta}
        for names, fields, used in packs:
            if "*" not in used and not keys & used:
                names.append(name)
                fields.update(delta)
                used.update(keys)
                break
        else:
            packs.append(([name], delta, keys))
    return [("; ".join(names), _base(**fields)) for names, fields, _ in packs]


def _rows() -> list[dict[str, Any]]:
    rows = []
    for n, (name, c) in enumerate(_merged()):
        report = ghm._report(c)
        digest, whole = _json(report)
        row: dict[str, Any] = {
            "k": "render",
            "case": name,
            "in": _spelled(c),
            "text": _text(report),
            "json": digest,
        }
        if n < 2:
            assert whole is not None
            row["json_text"] = whole
        rows.append(row)
    return rows


def _check_rates() -> None:
    """The pinned silent-miss rate past 2**53 is one two doubles miss."""
    m, a = 2**53 + 1, 3
    assert round(m / a * 100, 1) != round(float(m) / float(a) * 100, 1)


def sweep_report(d: _Draw, i: int) -> hm.HealthReport:
    """`draw_report`, and on an even draw each skipped entry given its
    repo as `worktree_root`."""
    report = draw_report(d, i)
    if i % 2 == 0 and report.cross_repo_drift is not None:
        for skip in report.cross_repo_drift.skipped:
            skip["worktree_root"] = skip["repo"]
    return report


def _line(fn: Any) -> str:
    out = _try(fn)
    if isinstance(out, Exception):
        return "!" + type(out).__name__
    assert out.endswith("\n")
    return str(out[:-1])


def _sweep() -> dict[str, Any]:
    d = _Draw(SEED)
    texts, jsons = [], []
    for i in range(COUNT):
        report = sweep_report(d, i)
        texts.append(_line(lambda r=report: hrender.render_text(r)))
        jsons.append(_line(lambda r=report: hrender.render_json(r)))

    def digest(lines: list[str]) -> str:
        return hashlib.sha256("\n".join(lines).encode("utf-8")).hexdigest()

    return {
        "k": "sweep",
        "seed": SEED,
        "count": COUNT,
        "text_sha256": digest(texts),
        "text_raised": sum(t.startswith("!") for t in texts),
        "json_sha256": digest(jsons),
        "json_raised": sum(t.startswith("!") for t in jsons),
    }


def generate() -> dict[str, bytes]:
    _check_rates()
    rows = _rows()
    header = {"fixture": "health_render", "count": len(rows), "row_cap": 20}
    return {"health_render.jsonl": jsonl([header, *rows, _sweep()])}
