"""Fixture: the carried leaves of ``handlers/update.py``
(``handler_update.jsonl``).

The native build reads it in
``native/crates/bettermemory-core/src/handler_update.rs``. It calls the
reference's own functions: `_guarded_change`, `_dropped_supersedes`,
`_words_written`, `_answer_for`, `_check_update_policy`,
`_check_update_request`, `_new_scopes` and `_new_confidence`, over stub
collaborators. `standing.guarded_anywhere` and `standing.answers` are patched
to answer from the row's script, the store's `has_memory` answers from it
too, the request's actor (`identity.current_actor`) is patched, and every
call to them and to the recorder is logged in order.

Values are written by `V` (a `str` as itself, ``{"$cps": [...]}`` when it
holds a surrogate; a dict as ``{"$d": [[key, value], ...]}`` in its
order). A record is ``ex`` (or ``up``): ``{"id", "body", "scopes",
"conf", "links": [[type, target], ...]}``. ``log`` lists the calls:
``["ids", ids]``, ``["answers", ids]``, ``["has", id]``, ``["rec", kind,
fields]``. ``o`` is the answer, or ``{"err": class, "m": text}``.

Rows by ``k``:

- ``hint``: ``o`` is `_CONTROL_TOKEN_HINT`.
- ``guarded``: `_guarded_change`; the arguments ``body``, ``scopes``,
  ``cat`` (a category value or None), ``links`` and ``p`` (the call's
  answer's probability as ``repr``, or None); the script ``g`` (what
  `guarded_anywhere` returns), ``a`` (the `answers` dict, as pairs, with the
  probability as ``repr`` or None) and ``has`` (the ids the store holds);
  ``o`` is ``[out, rule_s]``.
- ``dropped``: `_dropped_supersedes(ex, up)`.
- ``words``: `_words_written`; ``held`` is ``[door, records, quote,
  checked]`` or None, ``roster`` the rule check (`standing_review.RuleCheck`)
  as ``{"words": [quote, checked] or None, "rests": true}`` or None: a
  check that holds words always rests on them.
- ``answer_for``: `_answer_for`, with ``p`` and ``a`` as above; ``o`` is
  the ``repr`` or None.
- ``policy``: `_check_update_policy` with ``ff``, ``fa``, ``mk`` (the
  config's switches and managed keys) and ``ack`` (the four flags in the
  order credential, transient, user_claim, truncation); ``o`` is None or
  the error.
- ``request``: `_check_update_request` with ``content``, ``given`` (which
  of scopes, confidence, category, links were passed), ``standing`` (as
  ``{"t": type, "v": text}``: ``float`` as ``repr``, ``int`` as decimal,
  ``bool``, ``str``, ``list``, or absent for None), ``max`` and ``actor``
  (``[client, model]`` or None); ``o`` is ``[metadata_only, answer]`` with
  the answer ``[repr(probability), source, answered_by]`` or None.
- ``scopes``: `_new_scopes` with ``scopes`` (None for not given),
  ``max`` and ``allowed``.
- ``confidence``: `_new_confidence` with ``c``.

Not gated. Every text here is the reference's own, `repr` of a `str` or
`float`, which no Python release from 3.11 on spells otherwise, or one
of three error texts CPython itself writes, all on ``request`` rows: the
`OverflowError` ``int too large to convert to float`` (a standing answer
given as an `int` past the float range) and the `UnicodeEncodeError`
texts of the utf-8 codec for one lone surrogate and for a run of two
(content measured by `validate_content_size`). Those three reach the
model as the refusal's text (T2), so an outcome row may not stand in
for them; they stay in this file because CPython 3.11, 3.12, 3.13 and
3.14 spell each the same on every platform, and a release that rewords
one fails this file's comparison under that release. `str.strip` on
whitespace no Unicode release since 14.0 changed; nothing here follows
the platform.
"""

from __future__ import annotations

import math
import types
from collections.abc import Iterator
from datetime import UTC, datetime
from typing import Any
from unittest import mock

from bettermemory import identity, standing
from bettermemory.handlers import _guard, standing_review
from bettermemory.handlers import update as U
from bettermemory.models import Category, LinkType, Memory, MemoryLink
from bettermemory.store_schema import StandingAnswer

from ._common import dumps_line, has_surrogate

_T = datetime(2026, 1, 2, 3, 4, 5, tzinfo=UTC)


def V(value: Any) -> Any:
    """A value compactly, as the module text says."""
    if isinstance(value, str):
        return {"$cps": [ord(c) for c in value]} if has_surrogate(value) else value
    if isinstance(value, dict):
        return {"$d": [[V(k), V(v)] for k, v in value.items()]}
    if isinstance(value, (list, tuple)):
        return [V(v) for v in value]
    assert value is None or isinstance(value, (bool, int)), value
    return value


def ID(n: int) -> str:
    """A valid ULID numbered `n`."""
    return f"01M8A{n:021d}"


def IDZ(n: int) -> str:
    """A valid ULID that sorts after every `ID` (a letter where `ID` has a digit)."""
    return f"01M8Z{n:021d}"


R = ID(0)


def _mem(spec: dict[str, Any]) -> Memory:
    return Memory(
        id=spec["id"],
        scopes=spec.get("scopes", ["global"]),
        body=spec.get("body", "the body"),
        confidence=spec.get("conf", "high"),
        source="explicit-statement",
        created=_T,
        updated=_T,
        links=[
            MemoryLink(type=LinkType(t), target_id=i) for t, i in spec.get("links", [])
        ],
    )


def _links(pairs: list[list[str]]) -> list[MemoryLink]:
    return [MemoryLink(type=LinkType(t), target_id=i) for t, i in pairs]


def _ex(spec: dict[str, Any]) -> dict[str, Any]:
    out = {
        "id": R,
        "body": "the body",
        "scopes": ["global"],
        "conf": "high",
        "links": [],
    }
    out.update(spec)
    return out


def _pr(p: float | None) -> str | None:
    return None if p is None else repr(p)


def _err(exc: BaseException) -> dict[str, Any]:
    cls = "ValueError" if isinstance(exc, ValueError) else type(exc).__name__
    if isinstance(exc, UnicodeEncodeError):
        cls = "UnicodeEncodeError"
    return {"err": cls, "m": V(str(exc))}


class _Recorder:
    def __init__(self, log: list[Any]) -> None:
        self.log = log

    def record(self, kind: str, **fields: Any) -> None:
        self.log.append(["rec", kind, V(fields)])


class _Store:
    def __init__(self, has: list[str], log: list[Any]) -> None:
        self.has = has
        self.log = log

    def has_memory(self, memory_id: str) -> bool:
        self.log.append(["has", memory_id])
        return memory_id in self.has


def _deps(log: list[Any], has: list[str] | None = None, **config: Any) -> Any:
    return types.SimpleNamespace(
        store=_Store(has or [], log),
        recorder=_Recorder(log),
        config=types.SimpleNamespace(**config),
    )


def _patched(log: list[Any], g: list[str], a: list[list[Any]]) -> Any:
    def guarded_ids(_store: Any, ids: list[str]) -> list[str]:
        log.append(["ids", list(ids)])
        return list(g)

    def answers(_store: Any, ids: list[str]) -> dict[str, float | None]:
        log.append(["answers", list(ids)])
        return {k: (None if p is None else float(p)) for k, p in a}

    return (
        mock.patch.object(standing, "guarded_anywhere", guarded_ids),
        mock.patch.object(standing, "answers", answers),
    )


def _guarded(
    ex: dict[str, Any],
    *,
    body: str | None = None,
    scopes: list[str] | None = None,
    cat: str | None = None,
    links: list[list[str]] | None = None,
    p: float | None = None,
    g: list[str] | None = None,
    a: list[list[Any]] | None = None,
    has: list[str] | None = None,
) -> dict[str, Any]:
    ex = _ex(ex)
    body = ex["body"] if body is None else body
    scopes = ex["scopes"] if scopes is None else scopes
    links = ex["links"] if links is None else links
    g, a, has = g or [], a or [], has or []
    log: list[Any] = []
    one, two = _patched(log, g, a)
    with one, two:
        out = U._guarded_change(
            _deps(log, has),
            _mem(ex),
            new_body=body,
            new_scopes=scopes,
            new_category=None if cat is None else Category(cat),
            new_links=_links(links),
            new_until=None,
            standing_answer=None if p is None else StandingAnswer(p, "update", "x/y"),
        )
    return {
        "k": "guarded",
        "ex": V(ex),
        "body": V(body),
        "scopes": V(scopes),
        "cat": cat,
        "links": V(links),
        "p": _pr(p),
        "g": V(g),
        "a": [[V(k), _pr(v)] for k, v in a],
        "has": V(has),
        "log": log,
        "o": V(list(out)),
    }


def _guarded_rows() -> Iterator[dict[str, Any]]:
    s = "supersedes"
    # Not guarded, nothing changed or added.
    yield _guarded({}, a=[[R, 0.9]])
    # Guarded: the body edited, a scope dropped, a scope only added, a
    # lower answer, the record's own answer, no answer row, ambient.
    yield _guarded({}, body="new body", p=0.9, g=[R])
    yield _guarded({"scopes": ["global", "a"]}, scopes=["global"], p=0.9, g=[R])
    yield _guarded({}, scopes=["global", "b"], p=0.9, g=[R])
    yield _guarded({}, scopes=["b"], p=0.9, g=[R])
    yield _guarded({}, p=0.1, g=[R])
    yield _guarded({}, p=0.3, g=[R])
    yield _guarded({}, p=0.29999999999999998, g=[R])
    yield _guarded({}, p=0.2999999999999999, g=[R])
    yield _guarded({}, g=[R], a=[[R, 0.5]])
    yield _guarded({}, g=[R], a=[[R, None]])
    yield _guarded({}, g=[R], a=[])
    yield _guarded({}, g=[R], a=[[ID(9), 0.9]])
    yield _guarded({}, cat="ambient", g=[R], a=[[R, None]])
    yield _guarded({}, cat="fact", g=[R], a=[[R, None]])
    yield _guarded({}, cat="user-inference", p=0.0, g=[R])
    yield _guarded({}, body="new body", cat="ambient", p=0.0, g=[R])
    # The guarded list holds the record but `answers` repeats nothing.
    yield _guarded({}, body="the body ", g=[R, R], a=[[R, 0.9]])
    # Added supersedes targets: guarded, not guarded and held, not held;
    # sorted by code point from the set difference; repeats and a kept
    # target dropped; extends links ignored.
    added = [[s, IDZ(1)], [s, ID(3)], [s, ID(2)], [s, IDZ(1)], ["extends", ID(4)]]
    yield _guarded(
        {}, links=added, p=0.9, g=[IDZ(1)], has=[ID(2), ID(3), IDZ(1), ID(4)]
    )
    yield _guarded({}, links=added, p=0.9, g=[ID(3), IDZ(1)], has=[ID(2)])
    yield _guarded({}, links=added, p=0.1, g=[IDZ(1)], has=[ID(2), ID(3)])
    yield _guarded({}, links=added, a=[[R, 0.6]], g=[], has=[ID(3)])
    yield _guarded({}, links=added, cat="ambient", a=[[R, None]], g=[], has=[ID(2)])
    yield _guarded(
        {"links": [[s, ID(3)], ["contradicts", ID(2)]]},
        links=added,
        body="edited",
        p=0.9,
        g=[R, ID(2), ID(3)],
        has=[ID(2), ID(3)],
    )
    yield _guarded(
        {"links": [[s, ID(2)], [s, ID(3)]]}, links=[[s, ID(3)]], p=0.9, g=[R], has=[]
    )
    # A guarded target the store does not hold is still guarded.
    yield _guarded({}, links=[[s, ID(5)]], p=0.9, g=[ID(5)], has=[])
    # The record itself guarded and not standing, with added targets.
    yield _guarded({}, links=[[s, ID(6)], [s, ID(5)]], p=0.0, g=[R, ID(6)], has=[ID(5)])


def _dropped_rows() -> Iterator[dict[str, Any]]:
    s = "supersedes"
    for old, new in (
        ([], []),
        ([[s, ID(1)], ["extends", ID(2)], [s, ID(3)], [s, ID(1)]], [[s, ID(3)]]),
        ([[s, ID(1)]], [[s, ID(1)], [s, ID(2)]]),
        ([[s, IDZ(1)], [s, ID(1)]], [["extends", ID(1)]]),
        ([["depends_on", ID(1)]], []),
    ):
        ex, up = _ex({"links": old}), _ex({"links": new})
        out = U._dropped_supersedes(_mem(ex), _mem(up))
        yield {"k": "dropped", "ex": V(ex), "up": V(up), "o": V(out)}


def _words_rows() -> Iterator[dict[str, Any]]:
    helds: list[Any] = [
        None,
        ["memory_update", [R], "keep it short", True],
        ["memory_update", [R, ID(2)], "drop the \udc80 rule", False],
    ]
    rosters: list[Any] = [
        None,
        {"words": None, "rests": True},
        {"words": ["as said", True], "rests": True},
        {"words": ["as said", False], "rests": True},
    ]
    for held in helds:
        for roster in rosters:
            log: list[Any] = []
            h = (
                None
                if held is None
                else _guard.Held(
                    held[0], tuple(held[1]), _guard.Words(held[2], held[3])
                )
            )
            check = (
                None
                if roster is None
                else standing_review.RuleCheck(
                    words=None
                    if roster["words"] is None
                    else _guard.Words(*roster["words"])
                )
            )
            out = U._words_written(_deps(log), h, check)
            yield {
                "k": "words",
                "held": V(held),
                "roster": V(roster),
                "log": log,
                "o": V(out),
            }


def _answer_rows() -> Iterator[dict[str, Any]]:
    cases: tuple[tuple[float | None, list[list[Any]]], ...] = (
        (0.4, [[R, 0.9]]),
        (0.0, []),
        (None, [[R, 0.7]]),
        (None, [[R, None]]),
        (None, []),
        (None, [[ID(1), 0.7]]),
    )
    for p, a in cases:
        log: list[Any] = []
        one, two = _patched(log, [], a)
        with one, two:
            out = U._answer_for(
                _deps(log),
                _mem(_ex({})),
                None if p is None else StandingAnswer(p, "update", "x/y"),
            )
        yield {
            "k": "answer_for",
            "p": _pr(p),
            "a": [[V(k), _pr(v)] for k, v in a],
            "log": log,
            "o": _pr(out),
        }


def _policy_rows() -> Iterator[dict[str, Any]]:
    every = ["credential", "transient", "scope_mismatch", "user_claim", "truncation"]
    for ff, fa, mk, ack in (
        (False, [], [], [True, True, True, True]),
        (True, [], [], [True, True, True, True]),
        (True, [], ["policy.forbid_force"], [False, False, False, False]),
        (False, ["credential"], [], [True, False, False, False]),
        (False, ["credential"], [], [False, True, True, True]),
        (
            False,
            ["credential"],
            ["policy.forbid_acknowledge"],
            [True, True, False, False],
        ),
        (False, every, [], [True, True, True, True]),
        (
            True,
            every,
            ["policy.forbid_force", "policy.forbid_acknowledge"],
            [False, True, False, True],
        ),
        (False, ["scope_mismatch"], [], [True, True, True, True]),
        (False, ["truncation", "user_claim"], [], [False, False, True, True]),
    ):
        log: list[Any] = []
        deps = _deps(
            log,
            policy=types.SimpleNamespace(forbid_force=ff, forbid_acknowledge=tuple(fa)),
            managed_keys=frozenset(mk),
        )
        try:
            U._check_update_policy(
                deps,
                R,
                acknowledge_credential=ack[0],
                acknowledge_transient=ack[1],
                acknowledge_user_claim=ack[2],
                acknowledge_truncation=ack[3],
            )
            out = None
        except ValueError as exc:
            out = _err(exc)
        yield {
            "k": "policy",
            "ff": ff,
            "fa": fa,
            "mk": mk,
            "ack": ack,
            "log": log,
            "o": out,
        }


def _standing_value(spec: dict[str, Any] | None) -> Any:
    if spec is None:
        return None
    t = spec["t"]
    v: Any = spec.get("v")
    return {
        "float": lambda: float(v),
        "int": lambda: int(v),
        "bool": lambda: bool(v),
        "str": lambda: str(v),
        "list": lambda: [],
    }[t]()


def _request_rows() -> Iterator[dict[str, Any]]:
    nothing = [False, False, False, False]

    def f(x: float) -> dict[str, Any]:
        return {"t": "float", "v": repr(x)}

    cases: list[tuple[Any, list[bool], Any, int, Any]] = [
        (None, nothing, None, 100, None),
        (None, nothing, {"t": "bool", "v": True}, 100, None),
        (None, nothing, f(0.5), 100, None),
        (None, nothing, f(0.5), 100, ["claude-code", "opus"]),
        (None, nothing, f(1.0), 100, ["", "m"]),
        (None, nothing, f(0.0), 100, ["c", None]),
        (None, nothing, f(-0.0), 100, None),
        (None, nothing, f(1e-300), 100, None),
        (None, nothing, f(math.nan), 100, None),
        (None, nothing, f(math.inf), 100, None),
        (None, nothing, f(-math.inf), 100, None),
        (None, nothing, f(1.5), 100, None),
        (None, nothing, f(-0.1), 100, None),
        (None, nothing, f(1.0000000000000002), 100, None),
        (None, nothing, {"t": "int", "v": "1"}, 100, None),
        (None, nothing, {"t": "int", "v": "0"}, 100, None),
        (None, nothing, {"t": "int", "v": "2"}, 100, None),
        (None, nothing, {"t": "int", "v": "-1"}, 100, None),
        (None, nothing, {"t": "int", "v": "1" + "0" * 400}, 100, None),
        (None, nothing, {"t": "bool", "v": False}, 100, None),
        (None, nothing, {"t": "str", "v": "0.5"}, 100, None),
        (None, nothing, {"t": "list"}, 100, None),
        (None, [True, False, False, False], None, 100, None),
        (None, [False, True, False, False], None, 100, None),
        (None, [False, False, True, False], None, 100, None),
        (None, [False, False, False, True], {"t": "bool", "v": True}, 100, None),
        ("", nothing, None, 100, None),
        ("", nothing, f(2.0), 100, None),
        (" \t\n\u3000\u0085", nothing, f(0.5), 100, None),
        ("\u200b", nothing, None, 100, None),
        ("x" * 10, nothing, None, 10, None),
        ("x" * 11, nothing, None, 10, None),
        ("\u00e9" * 6, nothing, f(0.5), 11, None),
        ("x" * 11, nothing, None, 0, None),
        ("x" * 11, nothing, None, -1, None),
        ("a\udc80b", nothing, None, 100, None),
        ("a" + chr(0xD800) + chr(0xDC80) + "b", nothing, None, 100, None),
        ("a\udc80b", nothing, None, 0, None),
    ]
    for content, given, st, max_bytes, actor in cases:
        deps = _deps([], behavior=types.SimpleNamespace(max_content_bytes=max_bytes))
        who = (
            None
            if actor is None
            else types.SimpleNamespace(client=actor[0], model=actor[1])
        )
        try:
            with mock.patch.object(identity, "current_actor", lambda who=who: who):
                metadata_only, answer = U._check_update_request(
                    deps,
                    content=content,
                    scopes=["global"] if given[0] else None,
                    confidence="high" if given[1] else None,
                    category="fact" if given[2] else None,
                    links=[] if given[3] else None,
                    standing=_standing_value(st),
                    until=None,
                )
            out: Any = [
                metadata_only,
                None
                if answer is None
                else [
                    repr(answer.probability),
                    V(answer.source),
                    V(answer.answered_by),
                ],
            ]
        except (ValueError, OverflowError) as exc:
            out = _err(exc)
        row = {
            "k": "request",
            "content": V(content),
            "given": given,
            "max": max_bytes,
            "actor": V(actor),
            "o": out,
        }
        if st is not None:
            row["standing"] = st
        yield row


def _scopes_rows() -> Iterator[dict[str, Any]]:
    held = ["global", "imported-from-claude-code"]
    for scopes, max_scopes, allowed in (
        (None, 64, []),
        (None, 64, ["other"]),
        ([], 64, []),
        ([], 0, ["global"]),
        (["a", "b", "c"], 2, []),
        (["a", "b"], 2, []),
        (["a", "b", "c"], 0, []),
        (["a", "b", "c"], -5, []),
        (["Bad", "x"], 1, []),
        (["ok", "Bad"], 64, []),
        (["it's"], 64, []),
        (["a\"b'c"], 64, []),
        (["a\udc80"], 64, []),
        (["a::b"], 64, []),
        (["a-"], 64, []),
        ([""], 64, []),
        (["x"], 64, ["y"]),
        (["Bad"], 64, ["y"]),
        (["projects:a", "zeta", "beta"], 64, ["projects:a", "omega", "alpha", "omega"]),
        (["global", "imported-from-claude-code"], 64, ["projects:a"]),
        (["imported-from-claude-code", "projects:a", "projects:b"], 64, ["projects:a"]),
        (["global", "global"], 64, ["global"]),
    ):
        ex = _ex({"scopes": held})
        deps = _deps(
            [],
            behavior=types.SimpleNamespace(max_scopes_per_write=max_scopes),
            scopes=types.SimpleNamespace(allowed=allowed),
        )
        try:
            out: Any = V(U._new_scopes(deps, _mem(ex), scopes))
        except ValueError as exc:
            out = _err(exc)
        yield {
            "k": "scopes",
            "ex": V(ex),
            "scopes": V(scopes),
            "max": max_scopes,
            "allowed": V(allowed),
            "o": out,
        }


def _confidence_rows() -> Iterator[dict[str, Any]]:
    for conf, c in (
        ("medium", None),
        ("low", None),
        ("high", "low"),
        ("low", "medium"),
        ("low", "high"),
        ("high", "HIGH"),
        ("high", ""),
        ("high", " low"),
        ("high", "\udc80"),
    ):
        ex = _ex({"conf": conf})
        try:
            out: Any = U._new_confidence(_mem(ex), c).value
        except ValueError as exc:
            out = _err(exc)
        yield {"k": "confidence", "ex": V(ex), "c": V(c), "o": out}


def _rows() -> Iterator[dict[str, Any]]:
    yield {"k": "hint", "o": U._CONTROL_TOKEN_HINT}
    yield from _guarded_rows()
    yield from _dropped_rows()
    yield from _words_rows()
    yield from _answer_rows()
    yield from _policy_rows()
    yield from _request_rows()
    yield from _scopes_rows()
    yield from _confidence_rows()


def generate() -> dict[str, bytes]:
    rows = list(_rows())
    header = {"fixture": "handler_update", "cases": len(rows)}
    lines = [dumps_line(header)] + [dumps_line(r) for r in rows]
    return {"handler_update.jsonl": ("\n".join(lines) + "\n").encode("ascii")}
