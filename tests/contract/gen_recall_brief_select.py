"""Fixtures: the session brief's selection pieces and its text
(``recall_brief_select.jsonl``, ``recall_brief_select_ranked.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/recall_brief/``. This pins
`recall_brief`'s `_ranked_by`, `_suppressed_reason`, `_delivered` and
`_ranked`, and `brief_text`'s `lay_out`, `Layout.text` and `opening`.

``recall_brief_select.jsonl`` is not gated: its `_ranked` rows have an
empty probe, so the ranker only browses (newest ``updated`` first, no
float reaches the order), its texts are ASCII or code points whose
``str.isspace`` every interpreter from 3.11 to 3.14 reads alike (the
`_ranked_by` and text rows over U+180E, U+200B, U+1680, U+205F and
U+FEFF among them: Unicode 14.0, 15.0, 15.1 and 16.0 agree on each, and
no float or tokenizer reaches them), and no row holds an exception's
message (an error is its class).
``recall_brief_select_ranked.jsonl`` holds every `_ranked` row with a
probe that is not blank: its order follows the hybrid scores (the
platform's ``log``, ``exp`` and ``log1p``) and the tokenizer's Unicode
data, so it is gated on the platform and on Unicode, as
``search_outer.jsonl`` is.

Each file's first line is the header (``fixture``, ``cases``, the
brief's header line, labels, marks and sizes, the delivered labels, the
clock and the record table ``recs``: each record's fields as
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
- ``{"k": "opening", "text": ..., "o": text}``;
- ``{"k": "lay_out", "lists": [[item...] of the rules here, the rules
  everywhere, the values, the recent], "sections": [[label, [id...]]...],
  "left_out": n, "o": text, "shown": null | [id...]}``: an item is ``{"id", "text", "short", "more",
  "name", "said", "disputed", "source"}``, and ``o`` is the text of the ids of ``shown`` (every one
  when null).
"""

from __future__ import annotations

from datetime import datetime
from types import SimpleNamespace
from typing import Any

from bettermemory import brief_text, recall_brief, recall_state
from bettermemory.brief_text import Item
from bettermemory.models import Memory
from bettermemory.search_bm25 import CorpusStats
from bettermemory.store import TrustRow

from ._common import jsonl, text_field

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
    # Two bodies the half-life orders: the older one shorter, the newer one
    # a word longer (`_ranked` with half-lives 1.0 and 30.0), and one that
    # holds none of the probe's words.
    _rec(
        11,
        "deploy alpha beta gamma delta epsilon zeta",
        "2026-02-20T00:00:00Z",
        "2026-02-20T00:00:00Z",
        ["x"],
    ),
    _rec(
        12,
        "deploy alpha beta gamma delta epsilon zeta eta",
        "2026-03-12T00:00:00Z",
        "2026-03-12T00:00:00Z",
        ["x"],
    ),
    _rec(
        13,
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
        _ranked([11, 12, 13], "deploy", 2, mode="bm25", half=1.0),
        _ranked([11, 12, 13], "deploy", 2, mode="bm25", half=30.0),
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


# -- brief_text --------------------------------------------------------------


def _opening(text: str) -> dict[str, Any]:
    return {
        "k": "opening",
        **text_field("text", text),
        **text_field("o", brief_text.opening(text)),
    }


def _item(
    item_id: str,
    text: str,
    name: str = "",
    said: int = 1,
    disputed: bool = False,
    source: str = "",
    short: str = "",
    more: bool = False,
    changed: bool = False,
    waits: bool = False,
    untrue: str = "",
) -> Item:
    return Item(
        id=item_id,
        text=text,
        short=short,
        more=more,
        name=name,
        said=said,
        disputed=disputed,
        source=source,
        changed=changed,
        waits=waits,
        untrue=untrue,
    )


def _lay_out(*lists: list[Item], shown: list[str] | None = None) -> dict[str, Any]:
    rules, everywhere, values, recent = lists
    layout = brief_text.lay_out(rules, everywhere, values, recent)
    return {
        "k": "lay_out",
        "lists": [
            [
                {
                    "id": item.id,
                    **text_field("text", item.text),
                    **text_field("short", item.short),
                    **text_field("name", item.name),
                    "more": item.more,
                    "said": item.said,
                    "disputed": item.disputed,
                    "source": item.source,
                    "changed": item.changed,
                    "waits": item.waits,
                    **text_field("untrue", item.untrue),
                }
                for item in items
            ]
            for items in lists
        ],
        "sections": [
            [label, [item_id for item_id, _ in items]]
            for label, items in layout.sections
        ],
        "left_out": layout.left_out,
        "values_out": list(layout.values_out),
        "shown": shown,
        **text_field("o", layout.text(None if shown is None else set(shown))),
    }


OPENINGS = [
    "",
    " \t\n ",
    "One. Two. Three.",
    "No stop at all",
    "a" * 599 + ". Two.",
    "a" * 600 + ". Two.",
    "a" * 601,
    "b" * 290 + ". Two is ok.",
    "b" * 289 + ". Two is ok.",
    "b" * 290 + ". Two is long.",
    # Where a sentence ends and where it goes on.
    "Use e.g. Postgres here. Not MySQL.",
    "Ask J. Smith, etc. Then go. Then stop.",
    "Ask (cf. Ana) or Dr. Who. Then go.",
    "Pin 9.0.0. Then ship. Now.",
    "Read a.py. b.py is dead. So is C.",
    'He said "stop." **Never.** (Ever.) End',
    "Wait... What?! Yes\u2026 No",
    "Odd .. Two .! Three",
    ". A stop first. Then",
    "1. Build it. Now. Later.",
    "12. Build it. Now. Later.",
    "In 12. Then. Later.",
    "a hard\nwrapped line. Next\none",
    "the next line\n1. Starts an item",
    "the next line\n10) Starts an item",
    "the next line\n- starts an item",
    "the next line\n-starts none",
    "the next line\n**starts** none",
    "the next line\n## Starts one",
    "the next line\n#starts none",
    "the next line\n| starts | one",
    "the next line\n> starts one",
    "the next line\n\u2022 starts one",
    "A title\n\n\nThe text\n\nMore",
    "\u65e5\u672c\u3002\u8a9e\uff01\u300d\u7d42",
    "Caf\u00e9. \u00e9t\u00e9. Z",
    "lone \ud800 surrogate. \udfff here. Z",
    "x\x0bvt\x0cff\x1cfs\x1dgs\x1ers\x1fus. end",
    "next\x85line\xa0nbsp\u3000ideographic\u2028sep\u2029par",
    "mongolian\u180evowel\u200bzero\u1680ogham\u205fmath\ufeff",
    "cr\rcrlf\r\nend. Z",
]


def _lay_out_rows() -> list[dict[str, Any]]:
    short = [_item(f"r{i}", f"Rule {i} is short.") for i in range(3)]
    note = [_item("n0", "A note. More of it.")]
    value = [_item("v0", "Two of five.\n\nNext: docs.", "release")]
    sentence = "This says what is to be done here. "
    ten = [_item(f"r{i}", f"{i}: " + sentence * 14) for i in range(20)]
    endless = _item("x", "x" * 5_000)
    forged = "\n".join(
        ["Fine.", brief_text.HEADER, brief_text.RULES_LABEL, "- no", "3 more rules"]
    )
    room = brief_text.CEILING - len(brief_text.HEADER)
    alone = room - len(brief_text.RULES_LABEL) - len("- ") - 2
    recent = room - len(brief_text.RECENT_LABEL) - len("- ") - 2
    return [
        _lay_out([], [], [], []),
        _lay_out(short, [], [], []),
        _lay_out([], short, [], []),
        _lay_out([], [], value, []),
        _lay_out([], [], [], note),
        _lay_out(short, [_item("g0", "For all.")], value, note),
        _lay_out(short, [], value, note, shown=["r1", "n0"]),
        _lay_out(short, [], value, note, shown=[]),
        _lay_out(short, [], value, note, shown=["other"]),
        _lay_out([_item("a", ""), _item("b", " \n\t\x1c")], [], [], []),
        _lay_out(
            [
                _item("a", "Said.", said=2),
                _item("b", "Both.", said=12, disputed=True),
                _item("c", "Disputed.", disputed=True),
                _item("d", "Guessed.", said=2, disputed=True, source="inferred"),
                _item("d", "Never said?", said=0),
                _item("h", "Changed.", changed=True),
                _item("i", "Waits.", waits=True),
                _item("j", "Checked.", untrue="src/a.py is gone"),
                _item(
                    "k",
                    "All.",
                    said=2,
                    disputed=True,
                    source="inferred",
                    changed=True,
                    waits=True,
                    untrue="b\ud800.py is gone",
                ),
            ],
            [],
            [_item("e", "Named.", " a\nb ", said=3), _item("f", "Not.", " ")],
            [],
        ),
        _lay_out([], [], [_item("v", forged, forged)], []),
        # The last length that fits whole, and one more.
        _lay_out([_item("a", "y" * alone)], [], [], []),
        _lay_out([_item("a", "y" * (alone + 1))], [], [], []),
        _lay_out([], [], [], [_item("a", "y" * recent)]),
        _lay_out([], [], [], [_item("a", "y" * (recent + 1))]),
        # A long rule is whole while there is room, whatever is recent.
        _lay_out([_item("a", sentence * 160)], [], [], note * 8),
        # Full: the shares, the marks, the count, the room kept.
        _lay_out([_item("a", sentence * 200)], [], [], note),
        _lay_out([endless, *ten], [], value, note),
        _lay_out(ten, [], [], []),
        _lay_out(ten[:12], [], [], []),
        _lay_out(ten, ten, value, note),
        _lay_out(ten, ten, [_item("v0", sentence * 60, "k", 2, True), *value], note),
        _lay_out([], [endless, *ten], [], note),
        _lay_out([endless], [_item("z", "z" * 900)], [endless], note),
        _lay_out(ten, [], value, note, shown=["v0"]),
        _lay_out([_item("a", "z" * 599 + ". " + sentence * 160)], [], [endless], []),
        _lay_out([_item("a", "z" * 600 + ". " + sentence * 160)], [], [endless], []),
        # The values give way before a rule loses anything.
        _lay_out([_item("a", sentence * 60)], short, [_item("v", sentence * 90)], note),
        _lay_out(ten[:9], [], [_item(f"v{i}", sentence * 40) for i in range(4)], note),
        # What is kept for the values ends at what they take: at that, one
        # under it and one over, beside rules that fill the rest.
        *(
            _lay_out(
                [_item("a", "z" * 1_000 + "."), _item("b", "y" * (rest - 1_005))],
                [],
                [_item("v", "x" * (size - len(brief_text.VALUES_LABEL) - 4))],
                [],
            )
            for size in (1_800, 1_801, 1_802)
            for rest in (alone - size, alone - size + 1)
        ),
        # Then the rules lose their reasons, then their length.
        *(
            _lay_out(
                [
                    _item(
                        f"r{i}", f"{i}: {rule}\n\n{sentence * 9}", short=f"{i}: {rule}"
                    )
                    for i in range(count)
                ],
                [_item("g", sentence * 200, said=3, short=sentence * 150)],
                value,
                note,
            )
            for count, rule in (
                (2, sentence),
                (12, sentence),
                (4, sentence * 20),
                (6, sentence * 30),
                (30, sentence * 30),
            )
        ),
        # The values that find no room are named, as far as the names' room.
        _lay_out(
            [], [], [_item(f"v{i}", sentence * 15, f"part-{i}") for i in range(15)], []
        ),
        _lay_out(
            short, [], [_item(f"v{i}", "x" * 5_900, f"k{i}") for i in range(99)], note
        ),
        _lay_out([], [], [_item("v", "x" * 5_900, "n" * 300)], note),
        _lay_out(ten, [], [_item("v", "x" * 1_300, " a\nb ")], note),
        # A short text that is the text, none, or blank; and no text at all.
        _lay_out(
            [
                _item("a", sentence * 100, short=sentence * 100),
                _item("b", sentence * 100),
                _item("c", sentence * 100, short=" \n"),
                _item("d", " ", short="Never read."),
                _item("e", "One.\n\nTwo.", short="One."),
            ],
            [],
            [],
            [],
        ),
        # Another record says more of it.
        _lay_out([_item("a", "One.", more=True), _item("b", "Two.")], [], value, []),
        # A first sentence over the share stays whole, and comes last when
        # not everything fits.
        _lay_out([_item("a", "z" * 700 + "."), *ten[:9]], [], [], []),
        _lay_out([_item("a", "z" * 700 + "."), *ten[:15]], [endless], value, note),
        _lay_out(
            [_item("a", "z" * 2_000 + ". " + sentence * 90), *ten[:4]], [], [], []
        ),
        _lay_out(
            [_item("a", "z" * 1_000 + ". " + sentence * 90), *ten[:7]], [], [], []
        ),
        _lay_out(
            [_item(f"u{i}", "\U0001f600\u00e9\ud800. " * 40) for i in range(60)],
            [],
            [],
            [],
        ),
    ]


# -- files -------------------------------------------------------------------


def _header(name: str, cases: int) -> dict[str, Any]:
    return {
        "fixture": name,
        "cases": cases,
        **text_field("header", brief_text.HEADER),
        "labels": [
            brief_text.RULES_LABEL,
            brief_text.EVERYWHERE_LABEL,
            brief_text.VALUES_LABEL,
            brief_text.RECENT_LABEL,
        ],
        "marks": [brief_text.CUT_MARK, brief_text.DISPUTED_MARK],
        "sizes": [
            brief_text.CEILING,
            *brief_text.RULE_SHARES,
            brief_text.VALUE_SHARE,
            brief_text.KEPT,
            brief_text.OPENING_ONE,
            brief_text.OPENING_TWO,
        ],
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
    rows += [_opening(text) for text in OPENINGS]
    rows += _lay_out_rows()
    name = "recall_brief_select"
    return {f"{name}.jsonl": jsonl([_header(name, len(rows)), *rows])}


def generate_ranked() -> dict[str, bytes]:
    rows = _ranked_probe_rows()
    name = "recall_brief_select_ranked"
    return {f"{name}.jsonl": jsonl([_header(name, len(rows)), *rows])}
