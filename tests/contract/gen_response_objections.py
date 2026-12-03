"""Fixtures: what a record's links object to a search hit or a shown
record (``response_objections.jsonl``, not gated;
``response_objections_unicode.jsonl``, gated on the Unicode version for
summaries past ASCII).

The native build reads them in
``native/crates/bettermemory-core/src/response_objections.rs``. This pins
`_response.ResponseBuilder.attach_link_annotations`, `_admitted_ids`
and `contradicting_ids` over hand-built `Memory`
values, a scripted store (`_Store`) and a scripted admission (`_Gate`),
each of which logs every call into one list.

One JSON object per line, keys sorted, ASCII. The first line is the
header ``{"k": "header", "count": n, "errors": {...}}``. Every other line
has ``k``:

- ``"links"``: `attach_link_annotations`. ``mem`` the candidates, each
  ``[id, scopes, body, links]`` with links ``[[type, target, note], ...]``;
  ``hits`` the hit ids; ``nout`` how many rows ``out`` holds (row ``i`` is
  ``{"id": hits[i]}``, or ``{"id": "x<i>"}`` past the hits); ``st`` the
  store's script; ``adm`` the admission's script (absent: none); ``ex`` the
  excluded scopes; ``b`` ``[max_per_hit, max_total]`` (absent: the
  defaults). The answer ``o``: ``rows`` (each row `neutral`), ``map`` the
  link rows returned (each ``[id, outbound, inbound]``), or ``raise`` the
  error's key, and ``log`` the calls.
- ``"contra"``: `contradicting_ids`. ``ids``, ``st``, ``adm``, ``ex`` as
  above and ``lm`` the ``links_map`` passed (absent: none). ``o``: ``r``
  the answer (``[[id, [other, ...]], ...]``) or ``raise``, and ``log``.
- ``"sweep_links"``: ``n`` cases from the rule `_links_case` (a 64-bit
  LCG from ``seed``), each answer
  spelled by `_spell`, the lines joined by a newline; ``sha`` the SHA-256
  of that text.

The store's script ``st``: ``links``, ``lt`` (`records_linking_to`) and
``sc`` (`scopes_for`) are each ``["ok", answer]`` or ``["err", key]``
(absent: an empty answer); ``load`` maps an id to a memory or an error
key (absent: ``nf``). `records_linking_to` answers its records, filtered
through ``admit`` when one is given. `scopes_for` answers the scripted
pairs whose id was asked. The admission's script: ``no`` the ids refused,
``pe`` the indices of the `prime` calls that raise, ``ae`` the ids whose
`admits_id` raises. The log's entries: ``["links", ids]``, ``["load",
id]``, ``["lt", ids, admit given]``, ``["sc", ids]``, ``["prime", ids]``,
``["admits", id]``.
"""

from __future__ import annotations

import hashlib
import json
import sqlite3
from typing import Any

from bettermemory import _response
from bettermemory._response_links import candidate_link_rows
from bettermemory.models import LinkType, Memory, MemoryLink
from bettermemory.store_schema import MemoryNotFoundError, TombstonedError

from ._common import jsonl, neutral


class AdmissionFault(Exception):
    """What a scripted admission raises (a homes read error, say)."""


_ERRORS: dict[str, type[Exception]] = {
    "nf": MemoryNotFoundError,
    "tomb": TombstonedError,
    "os": OSError,
    "sql": sqlite3.OperationalError,
    "other": RuntimeError,
    "adm": AdmissionFault,
}


def _key_of(exc: BaseException) -> str:
    for key, cls in _ERRORS.items():
        if type(exc) is cls:
            return key
    raise TypeError(f"unscripted error {type(exc).__name__}")


def _memory(spec: list[Any]) -> Memory:
    mid, scopes, body, links = spec
    base = Memory.model_validate(
        {
            "id": "01J0000000000000000000000Z",
            "created": "2001-02-03T04:05:06.000000Z",
            "updated": "2001-02-03T04:05:06.000000Z",
            "scopes": ["global"],
            "confidence": "high",
            "source": "explicit-statement",
            "body": "b",
        }
    )
    return base.model_copy(
        update={
            "id": mid,
            "scopes": list(scopes),
            "body": body,
            "links": [
                MemoryLink.model_construct(type=LinkType(t), target_id=o, note=n)
                for t, o, n in links
            ],
        }
    )


def _edges(rows: list[Any]) -> list[tuple[str, str, str | None]]:
    return [(t, o, n) for t, o, n in rows]


def _map_of(spelled: list[Any]) -> dict[str, Any]:
    return {mid: (_edges(o), _edges(i)) for mid, o, i in spelled}


def _spell_map(links_map: dict[str, Any]) -> list[Any]:
    return [
        [mid, [list(e) for e in o], [list(e) for e in i]]
        for mid, (o, i) in links_map.items()
    ]


class _Gate:
    def __init__(self, script: dict[str, Any], log: list[Any]) -> None:
        self.no = set(script.get("no", []))
        self.pe = set(script.get("pe", []))
        self.ae = set(script.get("ae", []))
        self.primes = 0
        self.log = log

    def prime(self, ids: Any) -> None:
        ids = list(ids)
        self.log.append(["prime", ids])
        n = self.primes
        self.primes += 1
        if n in self.pe:
            raise AdmissionFault("prime")

    def admits_id(self, record_id: str) -> bool:
        self.log.append(["admits", record_id])
        if record_id in self.ae:
            raise AdmissionFault("admits")
        return record_id not in self.no


class _Store:
    def __init__(self, script: dict[str, Any], log: list[Any]) -> None:
        self.s = script
        self.log = log

    def _answer(self, name: str, empty: Any) -> Any:
        got = self.s.get(name)
        if got is None:
            return empty
        if got[0] == "err":
            raise _ERRORS[got[1]]("scripted")
        return got[1]

    def links_for_many(self, ids: Any) -> dict[str, Any]:
        self.log.append(["links", list(ids)])
        return _map_of(self._answer("links", []))

    def load_one(self, record_id: str) -> Memory:
        self.log.append(["load", record_id])
        got = self.s.get("load", {}).get(record_id, "nf")
        if isinstance(got, str):
            raise _ERRORS[got]("scripted")
        return _memory(got)

    def records_linking_to(self, ids: Any, admit: Any = None) -> list[Memory]:
        self.log.append(["lt", list(ids), admit is not None])
        records = [_memory(m) for m in self._answer("lt", [])]
        if admit is None:
            return records
        kept = set(admit([m.id for m in records]))
        return [m for m in records if m.id in kept]

    def scopes_for(self, ids: Any) -> dict[str, list[str]]:
        asked = list(ids)
        self.log.append(["sc", asked])
        return {mid: tags for mid, tags in self._answer("sc", []) if mid in asked}


def _rows(hits: list[str], nout: int) -> list[dict[str, Any]]:
    return [{"id": hits[i] if i < len(hits) else f"x{i}"} for i in range(nout)]


def _hits(ids: list[str]) -> list[Any]:
    from types import SimpleNamespace

    return [SimpleNamespace(id=i) for i in ids]


def _run_links(case: dict[str, Any]) -> dict[str, Any]:
    log: list[Any] = []
    store = _Store(case.get("st", {}), log)
    # The scripted admission stands in for `Admission` by its two methods.
    gate: Any = _Gate(case["adm"], log) if "adm" in case else None
    out = _rows(case["hits"], case["nout"])
    if case.get("pre"):
        # Rows already holding both keys: an annotation replaces each in place.
        out = [{"contradicts": 1, "id": r["id"], "superseded_by": 2} for r in out]
    kwargs: dict[str, Any] = {}
    if "b" in case:
        kwargs = {"max_per_hit": case["b"][0], "max_total": case["b"][1]}
    answer: dict[str, Any] = {"log": log}
    try:
        got = _response.ResponseBuilder(stale_after_days=0).attach_link_annotations(
            out,
            _hits(case["hits"]),
            [_memory(m) for m in case["mem"]],
            store=store,
            admission=gate,
            excluded_scopes=set(case.get("ex", [])),
            **kwargs,
        )
        answer["map"] = _spell_map(got)
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        answer["raise"] = _key_of(exc)
    answer["rows"] = [neutral(r) for r in out]
    return answer


def _run_contra(case: dict[str, Any]) -> dict[str, Any]:
    log: list[Any] = []
    store = _Store(case.get("st", {}), log)
    # The scripted admission stands in for `Admission` by its two methods.
    gate: Any = _Gate(case["adm"], log) if "adm" in case else None
    answer: dict[str, Any] = {"log": log}
    try:
        got = _response.contradicting_ids(
            store,
            case["ids"],
            admission=gate,
            excluded_scopes=frozenset(case.get("ex", [])),
            links_map=_map_of(case["lm"]) if "lm" in case else None,
        )
        answer["r"] = [[k, v] for k, v in got.items()]
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        answer["raise"] = _key_of(exc)
    return answer


_RUN = {"links": _run_links, "contra": _run_contra}


def _m(
    mid: str,
    links: list[Any] | None = None,
    scopes: list[str] | None = None,
    body: str | None = None,
) -> list[Any]:
    """A memory's spelling: ``[id, scopes, body, links]``."""
    return [
        mid,
        scopes if scopes is not None else ["s"],
        body if body is not None else f"Body of {mid}. More.",
        links or [],
    ]


def _link_cases() -> list[dict[str, Any]]:
    a = _m("A", [["contradicts", "B", "n1"], ["supersedes", "C", None]])
    b = _m("B", [["contradicts", "A", None]])
    c = _m("C")
    d = _m("D", [["supersedes", "A", "newer"]], scopes=["hidden"])
    store_map = [
        [
            "A",
            [["contradicts", "B", "n1"], ["supersedes", "C", None]],
            [
                ["contradicts", "B", None],
                ["supersedes", "D", "newer"],
                ["supersedes", "E", None],
            ],
        ],
    ]
    load = {
        "B": _m("B", body="  Line one\nline two. Tail"),
        "C": _m("C"),
        "D": d,
        "E": "tomb",
        "F": "os",
        "G": "sql",
        "H": "other",
    }
    long_body = "word " * 30
    many_in = [["supersedes", f"S{i}", None] for i in range(5)] + [
        ["contradicts", f"K{i}", f"k{i}"] for i in range(5)
    ]
    loads_many = {f"S{i}": _m(f"S{i}", body=long_body) for i in range(5)}
    loads_many.update(
        {f"K{i}": _m(f"K{i}", body="e.g. this one. Next") for i in range(5)}
    )
    return [
        # No hits: the read still runs.
        {"mem": [], "hits": [], "nout": 0, "st": {}},
        # The store answers; candidates, loads, a tombstone.
        {
            "mem": [a, b, c],
            "hits": ["A"],
            "nout": 1,
            "st": {"links": ["ok", store_map], "load": load},
        },
        # An excluded scope drops D; admission refuses B, primes all others.
        {
            "mem": [a],
            "hits": ["A"],
            "nout": 1,
            "ex": ["hidden"],
            "st": {"links": ["ok", store_map], "load": load},
            "adm": {"no": ["B"]},
        },
        # An excluded scope among others drops the target; a target with no
        # scope at all is kept.
        {
            "mem": [],
            "hits": ["A"],
            "nout": 1,
            "ex": ["hidden"],
            "st": {
                "links": [
                    "ok",
                    [
                        [
                            "A",
                            [["contradicts", "D", None], ["contradicts", "N", "x"]],
                            [],
                        ]
                    ],
                ],
                "load": {
                    "D": _m("D", scopes=["s", "hidden"]),
                    "N": _m("N", scopes=[]),
                },
            },
        },
        # Admission raises at prime: propagates, rows untouched.
        {
            "mem": [a],
            "hits": ["A"],
            "nout": 1,
            "st": {"links": ["ok", store_map], "load": load},
            "adm": {"pe": [0]},
        },
        # admits_id raises inside _resolve: propagates.
        {
            "mem": [a],
            "hits": ["A"],
            "nout": 1,
            "st": {"links": ["ok", store_map], "load": load},
            "adm": {"ae": ["D"]},
        },
        # Load errors: three skipped, the other class propagates.
        {
            "mem": [],
            "hits": ["A"],
            "nout": 1,
            "st": {
                "links": [
                    "ok",
                    [
                        [
                            "A",
                            [],
                            [
                                ["supersedes", "F", None],
                                ["supersedes", "G", None],
                                ["supersedes", "E", None],
                                ["supersedes", "Z", None],
                                ["supersedes", "H", None],
                            ],
                        ]
                    ],
                ],
                "load": load,
            },
        },
        # Bounds: 3 per hit, 10 in all, over many links and several hits.
        {
            "mem": [],
            "hits": ["A", "B", "C", "D"],
            "nout": 4,
            "st": {
                "links": ["ok", [[h, [], many_in] for h in "ABCD"]],
                "load": loads_many,
            },
        },
        {
            "mem": [],
            "hits": ["A", "B"],
            "nout": 2,
            "b": [1, 2],
            "st": {
                "links": ["ok", [[h, [], many_in] for h in "AB"]],
                "load": loads_many,
            },
        },
        {
            "mem": [],
            "hits": ["A"],
            "nout": 1,
            "b": [0, 10],
            "st": {"links": ["ok", [["A", [], many_in]]], "load": loads_many},
        },
        {
            "mem": [],
            "hits": ["A"],
            "nout": 1,
            "b": [-1, -1],
            "st": {"links": ["ok", [["A", [], many_in]]], "load": loads_many},
        },
        # More rows than hits, fewer rows than hits.
        {
            "mem": [a, b],
            "hits": ["A", "B"],
            "nout": 3,
            "st": {"links": ["ok", store_map], "load": load},
        },
        {
            "mem": [a, b],
            "hits": ["A", "B"],
            "nout": 1,
            "st": {
                "links": ["ok", [["B", [], [["contradicts", "A", None]]], *store_map]],
                "load": load,
            },
        },
        # A self link and a repeated contradiction pair; a hit not in the map.
        {
            "mem": [],
            "hits": ["A", "Q"],
            "nout": 2,
            "st": {
                "links": [
                    "ok",
                    [
                        [
                            "A",
                            [["contradicts", "A", None], ["contradicts", "B", "x"]],
                            [
                                ["contradicts", "A", None],
                                ["contradicts", "B", "y"],
                                ["supersedes", "A", "self"],
                            ],
                        ]
                    ],
                ],
                "load": {"A": _m("A"), "B": _m("B")},
            },
        },
        # A loaded target whose id differs from the link's.
        {
            "mem": [],
            "hits": ["A"],
            "nout": 1,
            "st": {
                "links": [
                    "ok",
                    [
                        [
                            "A",
                            [],
                            [["supersedes", "B", None], ["contradicts", "B", None]],
                        ]
                    ],
                ],
                "load": {"B": _m("R")},
            },
        },
        # The links read fails: records_linking_to adds sources.
        {
            "mem": [a, c],
            "hits": ["A", "C"],
            "nout": 2,
            "st": {
                "links": ["err", "sql"],
                "lt": ["ok", [d, _m("A", [["extends", "C", None]])]],
                "load": load,
            },
        },
        # ... with an admission: the admit filter primes and refuses.
        {
            "mem": [a],
            "hits": ["A"],
            "nout": 1,
            "adm": {"no": ["D"]},
            "st": {"links": ["err", "other"], "lt": ["ok", [d, b]], "load": load},
        },
        # ... admission raising inside admit: swallowed, candidates alone.
        {
            "mem": [a, b],
            "hits": ["A"],
            "nout": 1,
            "adm": {"pe": [0]},
            "st": {"links": ["err", "os"], "lt": ["ok", [d]], "load": load},
        },
        # ... records_linking_to fails too: candidates alone.
        {
            "mem": [a, b, c],
            "hits": ["A"],
            "nout": 1,
            "st": {"links": ["err", "nf"], "lt": ["err", "other"], "load": load},
        },
        # Repeated candidate ids: the first place, the last value.
        {
            "mem": [_m("B", body="First."), a, _m("B", body="Second.")],
            "hits": ["A"],
            "nout": 1,
            "st": {"links": ["ok", store_map], "load": load},
        },
        # An empty answer wins over the candidates.
        {"mem": [a, b], "hits": ["A"], "nout": 1, "st": {"links": ["ok", []]}},
        # Hit rows already holding the keys.
        {
            "mem": [a, b, c],
            "hits": ["A"],
            "nout": 1,
            "st": {"links": ["ok", store_map], "load": load},
            "pre": True,
        },
    ]


def _contra_cases() -> list[dict[str, Any]]:
    lm = [
        [
            "A",
            [["contradicts", "B", None], ["contradicts", "C", None]],
            [
                ["contradicts", "B", None],
                ["contradicts", "A", None],
                ["contradicts", "D", None],
            ],
        ],
        ["B", [["contradicts", "A", None]], [["supersedes", "C", None]]],
    ]
    sc = [["A", ["s"]], ["B", ["s"]], ["C", ["hidden"]], ["D", ["s", "t"]]]
    return [
        {"ids": [], "st": {}},
        {"ids": ["A", "B", "A"], "st": {"links": ["ok", lm], "sc": ["ok", sc]}},
        {
            "ids": ["A", "B"],
            "ex": ["hidden"],
            "st": {"links": ["ok", lm], "sc": ["ok", sc]},
        },
        {
            "ids": ["A", "B"],
            "ex": ["t"],
            "adm": {"no": ["B"]},
            "st": {"links": ["ok", lm], "sc": ["ok", sc]},
        },
        # links_map given: no read, no prime.
        {"ids": ["A", "Q"], "lm": lm, "adm": {"no": ["C"]}, "st": {"sc": ["ok", sc]}},
        {"ids": ["Q"], "lm": lm, "st": {}},
        # Admission raises at prime, at admits_id.
        {
            "ids": ["A"],
            "adm": {"pe": [0]},
            "st": {"links": ["ok", lm], "sc": ["ok", sc]},
        },
        {
            "ids": ["A"],
            "adm": {"ae": ["C"]},
            "st": {"links": ["ok", lm], "sc": ["ok", sc]},
        },
        # Every candidate refused: no scopes read.
        {
            "ids": ["B"],
            "adm": {"no": ["A"]},
            "st": {"links": ["ok", lm], "sc": ["ok", sc]},
        },
        # scopes_for errors: two caught, others propagate.
        {"ids": ["A"], "st": {"links": ["ok", lm], "sc": ["err", "os"]}},
        {"ids": ["A"], "st": {"links": ["ok", lm], "sc": ["err", "sql"]}},
        {"ids": ["A"], "st": {"links": ["ok", lm], "sc": ["err", "nf"]}},
        {"ids": ["A"], "st": {"links": ["ok", lm], "sc": ["err", "other"]}},
        # A removed record: absent from scopes_for.
        {"ids": ["A"], "st": {"links": ["ok", lm], "sc": ["ok", [["B", ["s"]]]]}},
        # The links read fails: loads, then records_linking_to.
        {
            "ids": ["A", "B", "C", "E", "F", "G"],
            "st": {
                "links": ["err", "other"],
                "load": {
                    "A": _m("A", [["contradicts", "B", None]]),
                    "B": "tomb",
                    "C": "os",
                    "E": "sql",
                    "F": _m("F", [["contradicts", "D", None]]),
                },
                "lt": [
                    "ok",
                    [_m("D", [["contradicts", "A", "d"], ["contradicts", "G", None]])],
                ],
                "sc": ["ok", sc],
            },
        },
        {
            "ids": ["A", "H"],
            "adm": {"no": ["D"]},
            "st": {
                "links": ["err", "os"],
                "load": {"A": _m("A", [["contradicts", "B", None]]), "H": "other"},
                "lt": ["ok", [_m("D", [["contradicts", "A", None]])]],
                "sc": ["ok", sc],
            },
        },
        {
            "ids": ["A"],
            "adm": {"no": ["D"]},
            "st": {
                "links": ["err", "os"],
                "load": {"A": _m("A", [["contradicts", "B", None]])},
                "lt": ["ok", [_m("D", [["contradicts", "A", None]])]],
                "sc": ["ok", sc],
            },
        },
        # Admission raising inside admit is swallowed; at the bare prime it is not.
        {
            "ids": ["A"],
            "adm": {"pe": [0]},
            "st": {
                "links": ["err", "os"],
                "load": {"A": _m("A", [["contradicts", "B", None]])},
                "lt": ["ok", [_m("D", [["contradicts", "A", None]])]],
                "sc": ["ok", sc],
            },
        },
        {
            "ids": ["A"],
            "adm": {"ae": ["D"]},
            "st": {
                "links": ["err", "os"],
                "load": {"A": _m("A", [["contradicts", "B", None]])},
                "lt": ["ok", [_m("D", [["contradicts", "A", None]])]],
                "sc": ["ok", sc],
            },
        },
        {
            "ids": ["A"],
            "st": {
                "links": ["err", "os"],
                "load": {"A": _m("A")},
                "lt": ["err", "sql"],
            },
        },
    ]


def _lcg(state: int) -> int:
    return (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)


class _Draw:
    def __init__(self, state: int) -> None:
        self.state = state

    def __call__(self, m: int) -> int:
        self.state = _lcg(self.state)
        return (self.state >> 33) % m


_POOL = "abcdef"
_KINDS = ("supersedes", "contradicts", "extends", "depends_on")
_LOAD_ERRORS = ("nf", "tomb", "os", "sql", "other")


def _links_case(draw: _Draw) -> list[dict[str, Any]]:
    """One random graph, an attach and a contradicting_ids over it."""
    mems: list[list[Any]] = []
    for mid in _POOL:
        if draw(4) == 0:
            continue
        links = [
            [_KINDS[draw(4)], _POOL[draw(6)], [None, "n"][draw(2)]]
            for _ in range(draw(4))
        ]
        mems.append([mid, [f"s{draw(2)}"], f"B{mid}. more", links])
    hits = [_POOL[draw(6)] for _ in range(draw(3) + 1)]
    cands = [m for m in mems if draw(2) == 0]
    load: dict[str, Any] = {}
    for m in mems:
        load[m[0]] = _LOAD_ERRORS[draw(5)] if draw(4) == 0 else m
    links_ok = draw(3) != 0
    lt_ok = draw(4) != 0
    sc_ok = draw(5) != 0
    adm: dict[str, Any] | None = None
    if draw(3) != 0:
        adm = {"no": [p for p in _POOL if draw(4) == 0]}
        if draw(6) == 0:
            adm["pe"] = [draw(2)]
        if draw(8) == 0:
            adm["ae"] = [_POOL[draw(6)]]
    ex = ["s1"] if draw(3) == 0 else []
    bounds = [1, 2] if draw(4) == 0 else None
    pass_map = draw(2) == 0
    memories = [_memory(m) for m in mems]
    st: dict[str, Any] = {
        "links": ["ok", _spell_map(candidate_link_rows(memories, hits))]
        if links_ok
        else ["err", "other"],
        "load": load,
        "lt": ["ok", [m for m in mems if any(link[1] in hits for link in m[3])]]
        if lt_ok
        else ["err", "os"],
        "sc": ["ok", [[m[0], m[1]] for m in mems]] if sc_ok else ["err", "sql"],
    }
    case: dict[str, Any] = {
        "mem": cands,
        "hits": hits,
        "nout": len(hits),
        "st": st,
        "ex": ex,
    }
    if adm is not None:
        case["adm"] = adm
    if bounds is not None:
        case["b"] = bounds
    answer = _run_links(case)
    contra: dict[str, Any] = {"ids": hits, "st": st, "ex": ex}
    if adm is not None:
        contra["adm"] = adm
    if pass_map and "map" in answer:
        contra["lm"] = answer["map"]
    return [answer, _run_contra(contra)]


def _spell(answer: Any) -> str:
    return json.dumps(answer, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def _sweep(kind: str, seed: int, n: int) -> dict[str, Any]:
    draw = _Draw(seed)
    lines = []
    for _ in range(n):
        lines.append(_spell(_links_case(draw)))
    sha = hashlib.sha256("\n".join(lines).encode("ascii")).hexdigest()
    return {"k": kind, "seed": seed, "n": n, "sha": sha}


def _with_answer(kind: str, case: dict[str, Any]) -> dict[str, Any]:
    return {"k": kind, **case, "o": _RUN[kind](case)}


def _cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for kind, cases in (
        ("links", _link_cases()),
        ("contra", _contra_cases()),
    ):
        out.extend(_with_answer(kind, c) for c in cases)
    out.append(_sweep("sweep_links", 20261203, 2000))
    return out


def _unicode_cases() -> list[dict[str, Any]]:
    """Summaries past ASCII: `str.strip` and the sentence pattern."""
    bodies = [
        "　Café au lait. Then more",
        "Ångström units second line. End",
        "中文句子。第二句",
        "é" * 100,
        "Emoji \U0001f600 here! And more",
    ]
    mems = [_m(f"U{i}", body=b) for i, b in enumerate(bodies)]
    links = [["contradicts", f"U{i}", "été"] for i in range(len(bodies))]
    cases = [
        {
            "mem": mems[:2],
            "hits": ["A"],
            "nout": 1,
            "b": [5, 5],
            "st": {
                "links": ["ok", [["A", links, []]]],
                "load": {m[0]: m for m in mems[2:]},
            },
        },
    ]
    return [_with_answer("links", c) for c in cases]


def _header(cases: list[dict[str, Any]]) -> dict[str, Any]:
    return {
        "k": "header",
        "count": len(cases),
        "errors": {k: c.__name__ for k, c in _ERRORS.items()},
    }


def generate() -> dict[str, bytes]:
    """``response_objections.jsonl``: not gated."""
    cases = _cases()
    return {"response_objections.jsonl": jsonl([_header(cases), *cases])}


def generate_unicode() -> dict[str, bytes]:
    """``response_objections_unicode.jsonl``: gated on the Unicode version."""
    cases = _unicode_cases()
    return {"response_objections_unicode.jsonl": jsonl([_header(cases), *cases])}
