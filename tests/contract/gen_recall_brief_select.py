"""Fixtures: the session brief's selection pieces and its render
(``recall_brief_select.jsonl``, ``recall_brief_select_ranked.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/recall_brief/``. This pins
`recall_brief`'s `_ranked_by`, `_suppressed_reason`, `_delivered`,
`_ranked`, `_brief_line` (through `render_brief`) and `render_brief`.

``recall_brief_select.jsonl`` is not gated: its `_ranked` rows have an
empty probe, so the ranker only browses (newest ``updated`` first, no
float reaches the order), its texts are ASCII or code points whose
``str.isspace`` every interpreter from 3.11 to 3.14 reads alike (the
`_ranked_by` and render rows over U+180E, U+200B, U+1680, U+205F and
U+FEFF among them: Unicode 14.0, 15.0, 15.1 and 16.0 agree on each, and
no float or tokenizer reaches them), and no row holds an exception's
message (an error is its class).
``recall_brief_select_ranked.jsonl`` holds every `_ranked` row with a
probe that is not blank: its order follows the hybrid scores (the
platform's ``log``, ``exp`` and ``log1p``) and the tokenizer's Unicode
data, so it is gated on the platform and on Unicode, as
``search_outer.jsonl`` is.

Each file's first line is the header (``fixture``, ``cases``, the
brief's header line, labels and summary length, the delivered labels,
the clock and the record table ``recs``: each record's fields as
`models.Memory` takes them, the body through ``text_field``). Every
other line is one of:

- ``{"k": "ranked_by", "probe": ..., "o": word}``;
- ``{"k": "suppressed", "home": null | "!raise" | {"unresolved": bool},
  "rel": name, "log": calls, "o": reason | {"err": class}}``, over a
  scripted admission (``["home", id]``, ``["relation", unresolved]``);
- ``{"k": "delivered", "ids": [...], "trust": null | {id: label},
  "raise": bool, "log": calls, "o": null | ids | {"err": class}}``, over
  a scripted store (``["trust", ids]``);
- ``{"k": "ranked", "recs": [index...], "probe": ..., "limit": n,
  "mode": text, "half": float, "conv": bool, "stats": bool, "deny":
  scope, "log": calls, "o": ids | {"err": class}}``, over a scripted
  admission (``["prime", n, homes, admits]``: the ids primed, then how
  many `home` and `admits_row` calls followed) and a scripted pool provider
  (``["stats", terms]``; with ``stats`` it answers `CorpusStats` of size
  40, every term at body frequency 3 and scope frequency 4, ``avgdl``
  12.5; else None). The admission admits every record whose scopes do
  not hold ``deny``;
- ``{"k": "render", "standing": [index...], "work": [index...],
  "marks": null | [[id, mark]...], "o": output(text), "ids": [...]}``.
"""

from __future__ import annotations

from datetime import datetime
from types import SimpleNamespace
from typing import Any

from bettermemory import recall_brief, recall_state
from bettermemory.models import Memory
from bettermemory.search_bm25 import CorpusStats
from bettermemory.store import TrustRow

from ._common import jsonl, output, text_field

NOW = "2026-03-12T09:30:00+00:00"
DENY = "private"


def _id(n: int) -> str:
    return f"01JA{n:022d}"


def _rec(
    n: int,
    body: str,
    created: str,
    updated: str,
    scopes: list[str],
    source: str = "inferred",
) -> dict[str, Any]:
    return {
        "id": _id(n),
        "created": created,
        "updated": updated,
        "scopes": scopes,
        "confidence": "high",
        "source": source,
        "body": body,
    }


_LONG = "a" * 77
RECS: list[dict[str, Any]] = [
    _rec(
        0,
        "deploy pipeline uses blue green rollout",
        "2026-02-01T00:00:00Z",
        "2026-03-01T00:00:00Z",
        ["ops"],
    ),
    _rec(
        1,
        "the deploy script lives in tools/deploy.sh",
        "2026-02-02T00:00:00Z",
        "2026-03-05T00:00:00Z",
        ["ops", "tools"],
    ),
    _rec(
        2,
        "database migrations run before every deploy",
        "2026-01-03T00:00:00Z",
        "2026-02-10T00:00:00Z",
        ["db"],
    ),
    _rec(
        3,
        "prefer tabs over spaces in makefiles",
        "2026-02-04T00:00:00Z",
        "2026-03-05T00:00:00Z",
        ["style"],
    ),
    _rec(
        4,
        "release notes are written by hand",
        "2026-01-05T00:00:00Z",
        "2026-01-20T00:00:00Z",
        ["release"],
    ),
    _rec(
        5,
        "cache warmup after deploy takes five minutes",
        "2026-03-01T00:00:00Z",
        "2026-03-10T00:00:00Z",
        ["ops"],
    ),
    _rec(
        6,
        "tests run offline with cargo",
        "2026-02-06T00:00:00Z",
        "2026-03-05T00:00:00Z",
        ["rust"],
    ),
    _rec(
        7,
        "yesterday the deploy rollback was fixed",
        "2026-03-09T00:00:00Z",
        "2026-03-11T08:00:00Z",
        ["ops"],
    ),
    _rec(
        8,
        "secret deploy key rotation every quarter",
        "2026-03-02T00:00:00Z",
        "2026-03-11T12:00:00Z",
        [DENY],
    ),
    # The same id as record 1, another body and stamp.
    _rec(
        1,
        "a second record under the deploy script's id",
        "2026-02-02T00:00:00Z",
        "2026-03-06T00:00:00Z",
        ["ops"],
    ),
    # A naive ``updated`` (the browse's sort cannot compare it).
    _rec(
        10,
        "a record stamped without an offset",
        "2026-02-01T00:00:00",
        "2026-03-01T00:00:00",
        ["ops"],
    ),
    # Render bodies: 79, 80 and 81 code points after the collapse, one of
    # each source (the user's own statement prints no source).
    _rec(
        11,
        "b" * 79,
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
        "explicit-statement",
    ),
    _rec(
        12,
        "c" * 80,
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
        "user-correction",
    ),
    _rec(13, "d" * 81, "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z", ["x"]),
    _rec(
        14,
        "  spaced \t out\n\nbody \r\n",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
    _rec(
        15,
        "lone \ud800 surrogate \udfff here",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
    _rec(
        16,
        "stable\x0bspace\x0cand\x1cseparators\x1d\x1e\x1fend",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
    _rec(
        17,
        "next\x85line\xa0nbsp　ideographic sep par",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
    _rec(
        18,
        _LONG + " word after the cut",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
    _rec(19, "", "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z", ["x"]),
    _rec(20, " \t\n ", "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z", ["x"]),
    _rec(
        21, "e" * 79 + " \ud800", "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z", ["x"]
    ),
    # Code points past ASCII whose `str.isspace` holds from 3.11 to 3.14:
    # U+180E (not whitespace since Unicode 6.3), U+200B (never), U+1680
    # and U+205F (whitespace).
    _rec(
        22,
        "mongolian᠎vowel​zero ogham math",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
    # Two bodies the half-life orders: the older one shorter, the newer one
    # a word longer (`_ranked` with half-lives 1.0 and 30.0), and one that
    # holds none of the probe's words.
    _rec(
        23,
        "deploy alpha beta gamma delta epsilon zeta",
        "2026-02-20T00:00:00Z",
        "2026-02-20T00:00:00Z",
        ["x"],
    ),
    _rec(
        24,
        "deploy alpha beta gamma delta epsilon zeta eta",
        "2026-03-12T00:00:00Z",
        "2026-03-12T00:00:00Z",
        ["x"],
    ),
    _rec(
        25,
        "unrelated words here",
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
        ["x"],
    ),
]


def _records() -> list[Memory]:
    return [Memory(**r) for r in RECS]


def _rec_form(r: dict[str, Any]) -> dict[str, Any]:
    out = {k: v for k, v in r.items() if k != "body"}
    out.update(text_field("body", r["body"]))
    return out


def _now() -> datetime:
    return datetime.fromisoformat(NOW)


# -- _ranked_by -------------------------------------------------------------


def _ranked_by(probe: str) -> dict[str, Any]:
    return {
        "k": "ranked_by",
        **text_field("probe", probe),
        "o": recall_brief._ranked_by(probe),
    }


STABLE_PROBES = [
    "",
    " ",
    "\t\n\x0b\x0c\r",
    "\x1c\x1d\x1e\x1f",
    "\x85\xa0　  ",
    "deploy",
    "  deploy  ",
    "\x00",
    "\ud800",
    " \udfff ",
]
UNICODE_PROBES = ["᠎", "​", "     ", "﻿"]


# -- _suppressed_reason ------------------------------------------------------


class _Admission:
    def __init__(self, home: Any, rel: str) -> None:
        self.home_answer = home
        self.rel = rel
        self.log: list[Any] = []

    def home(self, record_id: str) -> Any:
        self.log.append(["home", record_id])
        if self.home_answer == "!raise":
            raise LookupError("homes read failed")
        if self.home_answer is None:
            return None
        return SimpleNamespace(unresolved=self.home_answer["unresolved"])

    def relation(self, home: Any) -> str:
        self.log.append(["relation", home.unresolved])
        return self.rel


RELATIONS = [
    "unknown",
    "global_named",
    "global",
    "other_tenant",
    "same_project",
    "sub_project",
    "other_project",
]


def _suppressed(home: Any, rel: str) -> dict[str, Any]:
    adm = _Admission(home, rel)
    try:
        o: Any = recall_brief._suppressed_reason(adm, _id(3))  # type: ignore[arg-type]
    except LookupError as e:
        o = {"err": type(e).__name__}
    return {"k": "suppressed", "home": home, "rel": rel, "log": adm.log, "o": o}


# -- _delivered --------------------------------------------------------------


class _Store:
    def __init__(self, trust: dict[str, str] | None, fail: bool) -> None:
        self.trust = trust
        self.fail = fail
        self.log: list[Any] = []

    def trust_rows(self, ids: Any) -> Any:
        self.log.append(["trust", list(ids)])
        if self.fail:
            raise OSError("store read failed")
        if self.trust is None:
            return None
        return {i: TrustRow(self.trust[i], None) for i in ids if i in self.trust}


def _delivered(
    ids: list[str], trust: dict[str, str] | None, fail: bool = False
) -> dict[str, Any]:
    store = _Store(trust, fail)
    memories = [SimpleNamespace(id=i) for i in ids]
    try:
        got = recall_brief._delivered(store, memories)  # type: ignore[arg-type]
        o: Any = None if got is None else [m.id for m in got]
    except OSError as e:
        o = {"err": type(e).__name__}
    return {
        "k": "delivered",
        "ids": ids,
        "trust": trust,
        "raise": fail,
        "log": store.log,
        "o": o,
    }


def _delivered_rows() -> list[dict[str, Any]]:
    a, b, c, d = _id(0), _id(1), _id(2), _id(3)
    return [
        _delivered([], {a: "local"}),
        _delivered([], None, fail=True),
        _delivered([a, b], None),
        _delivered([a, b, c], {a: "local", c: "imported"}),
        _delivered([a, b, c], {a: "synced", b: "unaccounted", c: "local"}),
        _delivered([a, b, c, d], {a: "foreign", b: "unverified", c: "LOCAL", d: ""}),
        _delivered(
            [d, c, b, a], {a: "local", b: "imported", c: "local", d: "imported"}
        ),
        _delivered([a, a, b], {a: "imported", b: "remote"}),
        _delivered([a], {}),
        _delivered([a], {b: "local"}),
        _delivered([a, b], {a: "local"}, fail=True),
        _delivered([a, b], {a: "local ", b: " imported"}),
    ]


# -- _ranked -----------------------------------------------------------------


class _RankAdmission:
    def __init__(self, log: list[Any]) -> None:
        self.log = log

    def prime(self, ids: Any) -> None:
        self.log.append(["prime", len(list(ids)), 0, 0])

    def home(self, record_id: str) -> Any:
        self.log[-1][2] += 1
        return SimpleNamespace(recorded_project="proj")

    def admits_row(self, scopes: Any, recorded: Any) -> bool:
        self.log[-1][3] += 1
        return DENY not in scopes


def _ranked(
    recs: list[int],
    probe: str,
    limit: int,
    *,
    mode: str = "",
    half: float = 30.0,
    conv: bool = True,
    stats: bool = False,
) -> dict[str, Any]:
    pool = _records()
    log: list[Any] = []

    def provider(terms: list[str]) -> CorpusStats | None:
        log.append(["stats", list(terms)])
        if not stats:
            return None
        return CorpusStats(
            size=40,
            body_df={t: 3 for t in terms},
            scope_df={t: 4 for t in terms},
            avgdl=12.5,
        )

    cfg = SimpleNamespace(
        behavior=SimpleNamespace(
            search_mode=mode,
            recency_boost_half_life_days=half,
            conversational=conv,
        )
    )
    try:
        got = recall_brief._ranked(
            [pool[i] for i in recs],
            probe,
            limit=limit,
            admission=_RankAdmission(log),  # type: ignore[arg-type]
            pool=SimpleNamespace(corpus_stats_provider=provider),  # type: ignore[arg-type]
            cfg=cfg,  # type: ignore[arg-type]
            now=_now(),
        )
        # Which record of a repeated id answered: its body's first word.
        o: Any = [[m.id, m.body.split()[0] if m.body.split() else ""] for m in got]
    except (ValueError, TypeError) as e:
        o = {"err": type(e).__name__}
    return {
        "k": "ranked",
        "recs": recs,
        **text_field("probe", probe),
        "limit": limit,
        **text_field("mode", mode),
        "half": half,
        "conv": conv,
        "stats": stats,
        "deny": DENY,
        "log": log,
        "o": o,
    }


BROWSE = list(range(9))


def _ranked_browse_rows() -> list[dict[str, Any]]:
    return [
        _ranked([], "", 5),
        _ranked([], "deploy", 5),
        _ranked(BROWSE, "", 3),
        _ranked(BROWSE, "", 20),
        _ranked(BROWSE, "", 8),
        _ranked(BROWSE, "", 0),
        _ranked(BROWSE, "", -1),
        _ranked(BROWSE, "", -3),
        _ranked([1, 3, 6], "", 2),
        _ranked([6, 3, 1], "", 3),
        _ranked(BROWSE, " \t\n", 4),
        # A blank probe with nothing to fill runs no search, so no mode is
        # read: an unknown mode raises nothing.
        _ranked(BROWSE, " \t\n", 0, mode="fuzzy"),
        _ranked(BROWSE, " \t\n", -1, mode="fuzzy"),
        _ranked(BROWSE, "", 4, mode="keyword"),
        _ranked(BROWSE, "", 4, mode="bm25", conv=False, half=7.5),
        _ranked(BROWSE, "", 4, stats=True),
        _ranked(BROWSE, "", 4, mode="fuzzy"),
        _ranked(BROWSE, "", 0, mode="fuzzy"),
        _ranked(BROWSE, "", 4, mode="Hybrid"),
        _ranked(BROWSE, "", 4, mode="\ud800"),
        _ranked([1, 9, 0], "", 5),
        # The fill browses every record, not `limit` of them: the browse's
        # first two hold one id twice, and the third id still fills.
        _ranked([1, 9, 0], "", 2),
        _ranked([9, 1, 0], "", 5),
        _ranked([8], "", 3),
        _ranked([0, 10], "", 2),
        _ranked([10], "", 2),
    ]


def _ranked_probe_rows() -> list[dict[str, Any]]:
    return [
        _ranked(BROWSE, "deploy", 2),
        _ranked(BROWSE, "deploy", 3, stats=True),
        _ranked(BROWSE, "deploy", 10),
        _ranked(BROWSE, "deploy rollout", 9),
        _ranked(BROWSE, "cargo offline", 3),
        _ranked(BROWSE, "cargo offline", 3, mode="keyword"),
        _ranked(BROWSE, "cargo offline", 3, mode="bm25"),
        _ranked(BROWSE, "what did we fix yesterday", 4),
        _ranked(BROWSE, "what did we fix yesterday", 4, conv=False),
        _ranked(BROWSE, "deploy", 4, half=1.0),
        # The half-life orders two bodies whose scores are close.
        _ranked([23, 24, 25], "deploy", 2, mode="bm25", half=1.0),
        _ranked([23, 24, 25], "deploy", 2, mode="bm25", half=30.0),
        # The temporal reading of "in march" reranks only in the
        # conversational lane.
        _ranked(BROWSE, "in march deploy", 9),
        _ranked(BROWSE, "in march deploy", 9, conv=False),
        _ranked(BROWSE, "the and of", 4),
        _ranked(BROWSE, "!!!", 3),
        _ranked(BROWSE, "nothing matches zebra", 3),
        _ranked(BROWSE, "secret key", 2),
        _ranked(BROWSE, "deploy", 0),
        _ranked(BROWSE, "deploy", -1),
        _ranked(BROWSE, "deploy", -20),
        _ranked(BROWSE, "deploy", 4, mode="fuzzy"),
        _ranked([1, 9, 0], "deploy script", 5),
        _ranked([9, 1, 0], "deploy script", 1),
        _ranked(BROWSE, "déployé café", 3),
        _ranked(BROWSE, "᠎deploy", 3),
        _ranked(BROWSE, "deploy \ud800", 3),
    ]


# -- render_brief ------------------------------------------------------------


def _render(
    standing: list[int], work: list[int], marks: list[tuple[str, str]] | None = None
) -> dict[str, Any]:
    pool = _records()
    text, ids = recall_brief.render_brief(
        [pool[i] for i in standing],
        [pool[i] for i in work],
        None if marks is None else dict(marks),
    )
    return {
        "k": "render",
        "standing": standing,
        "work": work,
        "marks": None if marks is None else [[k, text_field("m", v)] for k, v in marks],
        "o": output(text),
        "ids": ids,
    }


def _render_rows() -> list[dict[str, Any]]:
    a, b, c = _id(11), _id(12), _id(13)
    return [
        _render([], []),
        _render([], [], [(a, "(disputed)")]),
        _render([11], []),
        _render([], [11]),
        _render([11, 12, 13], [14]),
        _render([18], [19, 20]),
        _render([15, 21], [16]),
        _render([17], [0, 1]),
        _render([11], [12], [(a, "(disputed)"), (b, "")]),
        _render([11], [12], [(c, "never shown")]),
        _render([11, 12], [13], []),
        _render([13], [11], [(c, "in force \ud800 note"), (a, "  spaced  ")]),
        _render([11], [11], [(a, "twice")]),
        _render([1, 9], [], [(_id(1), "same id")]),
    ]


def _render_unicode_rows() -> list[dict[str, Any]]:
    return [_render([22], [17]), _render([], [22], [(_id(22), "᠎")])]


# -- files -------------------------------------------------------------------


def _header(name: str, cases: int) -> dict[str, Any]:
    return {
        "fixture": name,
        "cases": cases,
        **text_field("header", recall_brief.BRIEF_HEADER),
        "standing_label": recall_brief.BRIEF_STANDING_LABEL,
        "work_label": recall_brief.BRIEF_WORK_LABEL,
        "summary_chars": recall_brief.BRIEF_SUMMARY_CHARS,
        "delivered": sorted(recall_state._DELIVERED_PROVENANCE),
        "now": NOW,
        "recs": [_rec_form(r) for r in RECS],
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_ranked_by(p) for p in STABLE_PROBES]
    rows += [_ranked_by(p) for p in UNICODE_PROBES]
    rows += [_suppressed(None, "global")]
    rows += [_suppressed({"unresolved": True}, "same_project")]
    rows += [_suppressed({"unresolved": False}, r) for r in RELATIONS]
    rows += [_suppressed("!raise", "global")]
    rows += _delivered_rows()
    rows += _ranked_browse_rows()
    rows += _render_rows()
    rows += _render_unicode_rows()
    name = "recall_brief_select"
    return {f"{name}.jsonl": jsonl([_header(name, len(rows)), *rows])}


def generate_ranked() -> dict[str, bytes]:
    rows = _ranked_probe_rows()
    name = "recall_brief_select_ranked"
    return {f"{name}.jsonl": jsonl([_header(name, len(rows)), *rows])}
