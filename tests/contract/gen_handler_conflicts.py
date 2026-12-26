"""Fixtures: `memory_admin(action="conflicts")` over a scripted store
(``handler_conflicts.jsonl``, not gated).

The native build reads them in
``native/crates/bettermemory-core/src/handler_conflicts.rs``. This pins
`handlers.conflicts` whole: `memory_conflicts`, the hint texts,
`_pending_hint`, `_render_pending`, `_SHARED_LEAD_CHARS`, `_sides`,
`_load_active_member`, `_member_bodies`, `_clear_contradicts_links` and
`_resolve_verdict`, with the real `ConflictQueue`, `scan_conflicts`,
`split_judgeable`, `summarize`, `refuse_control_tokens`, `absent_text`
and `SessionState`.

The store is scripted (`_Store`), each call logged in order:
``["load", id]`` (`load_one`), ``["load_all"]``, ``["update", id, links,
preserve_verification]``, ``["batch"]`` then ``["commit"]`` or
``["rollback", class]``, ``["list"]``, ``["count"]``, ``["put", record,
session]`` and ``["delete", id, session]``. A case's store holds:

- ``m``: the active memories (``i`` id, ``b`` body, ``l`` links, each
  ``[type, target, note]``), which `load_one` answers and `load_all`
  lists in order;
- ``dead``: ``{id: "nf" | "tomb"}``, `load_one` raising
  MemoryNotFoundError or TombstonedError with the real store's words;
- ``ghost``: ids `load_all` lists and `count_memories` counts but
  `load_one` answers as removed (a member removed after the snapshot);
- ``rows``: the conflicts table (`gen_conflicts`' `_v` spelling);
- ``count``: what `count_memories` answers (default the count of ``m``);
- ``stale``: ids whose `update` raises ConcurrentUpdateError;
- ``boom``: ``[op, n]``, the ``n``-th call of ``op`` raising RuntimeError;
- ``race``: ``[n, id, status]``, the row ``id`` taking ``status`` (or
  leaving the table, where it is null) as the ``n``-th `list_conflicts`
  is asked: a concurrent verdict or collection.

A batch that raises puts the table and the memories back. The clock
(`conflicts.utcnow`) is the header's ``now``; the session's clock and
random source are `gen_session._Fx` (seed 0, time 1000).

A ``h`` case runs ``do``, the calls in turn over one session, store and
recorder, each ``{scan, resolve, verdict, note, max_results}`` (absent
keys take the defaults). It records ``o``, each call's answer (the
response in `_v` spelling, or ``{"err": class}`` with ``text`` for a
ValueError), ``w`` the recorder's rows (``[kind, fields]``), ``calls``
the store's log, ``turn`` the session's turn counter at the end,
``links`` each memory's links at the end where any changed, ``table``
the conflicts table at the end where it changed, and ``warn`` the
queue's warnings. A ``sides`` case is `_sides` of two members, a
``hint`` case `_pending_hint`. The ``sweep`` row pins `_sides` over
seeded random pairs (`gen_pyre_tree.Lcg`: a stem and two tails over
``alphabet``) by count and SHA-256 of the answers, each the two summaries'
code points as one compact JSON line.

Stated difference D1: a contradiction whose target id is no ULID. The
reference's `MemoryLink(target_id=...)` raises pydantic's ValidationError,
whose `str()` follows the pydantic release (its last line names the
release's documentation URL); this build answers the validator's own
message. The row's answer is written by `_d1_validator_text` from the
reference's answer, so it carries ``difference`` and no ``reference``.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
from datetime import datetime
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import conflicts as cf
from bettermemory.handlers import conflicts as hc
from bettermemory.models import Confidence, LinkType, Memory, MemoryLink, Source
from bettermemory.session import SessionState
from bettermemory.store_schema import (
    ConcurrentUpdateError,
    MemoryNotFoundError,
    TombstonedError,
)

from ._common import jsonl
from .gen_conflicts import QUEUE_NOW, U, M, R, _dv, _get, _heard, _t, _v
from .gen_pyre_tree import Lcg
from .gen_session import _Fx

A = "01JF8ZQ0000000000000000001"
B = "01JF8ZQ0000000000000000002"
C = "01JF8ZQ0000000000000000003"
D = "01JF8ZQ0000000000000000004"
E = "01JF8ZQ0000000000000000005"

SWEEP_SEED = 20261206
SWEEP_COUNT = 3000
SWEEP_ALPHABET = ["a", "b", " ", " ", "é", " ", "\n", "\U0001f600", "\udc80"]


def _link(entry: list[Any]) -> MemoryLink:
    kind, target, note = entry
    return MemoryLink.model_construct(type=LinkType(kind), target_id=target, note=note)


def _links(m: Memory) -> list[Any]:
    return [[link.type.value, _t(link.target_id), _v(link.note)] for link in m.links]


def _memory(m: dict[str, Any]) -> Memory:
    return Memory.model_construct(
        id=_get(m, "i"),
        created=datetime.fromisoformat(U),
        updated=datetime.fromisoformat(m.get("u", U)),
        scopes=["global"],
        confidence=Confidence.HIGH,
        source=Source.INFERRED,
        body=_get(m, "b"),
        links=[_link(x) for x in m.get("l", [])],
        verified_paths=[],
        last_verified_at=None,
    )


class _Store:
    """The store as `handlers.conflicts` and `ConflictQueue` call it."""

    def __init__(self, spec: dict[str, Any]) -> None:
        self.mem: dict[str, Memory] = {}
        for m in spec.get("m", []):
            mm = _memory(m)
            self.mem[mm.id] = mm
        self.dead: dict[str, str] = dict(spec.get("dead", {}))
        self.ghost: list[str] = list(spec.get("ghost", []))
        self.table: list[dict[Any, Any]] = [_dv(r) for r in spec.get("rows", [])]
        self.count: int | None = spec.get("count")
        self.stale: list[str] = list(spec.get("stale", []))
        self.boom: list[Any] | None = spec.get("boom")
        self.race: list[Any] | None = spec.get("race")
        self.calls: list[Any] = []
        self.n: dict[str, int] = {}

    def _call(self, op: str, *args: Any) -> None:
        self.calls.append([op, *args])
        self.n[op] = self.n.get(op, 0) + 1
        if self.boom is not None and self.boom == [op, self.n[op]]:
            raise RuntimeError("stub")

    def load_one(self, memory_id: str) -> Memory:
        self._call("load", _t(memory_id))
        kind = self.dead.get(memory_id)
        if memory_id in self.ghost:
            kind = "tomb"
        if kind == "nf":
            raise MemoryNotFoundError(f"no memory with id {memory_id}")
        if kind == "tomb":
            raise TombstonedError(f"memory {memory_id} was removed: gone")
        if memory_id not in self.mem:
            raise MemoryNotFoundError(f"no memory with id {memory_id}")
        return self.mem[memory_id]

    def load_all(self) -> list[Memory]:
        self._call("load_all")
        return list(self.mem.values())

    def update(self, memory: Memory, *, preserve_verification: bool = False) -> Memory:
        self._call(
            "update",
            _t(memory.id),
            [[x.type.value, _t(x.target_id), _v(x.note)] for x in memory.links],
            preserve_verification,
        )
        if memory.id in self.stale:
            raise ConcurrentUpdateError(memory.id, self.mem[memory.id].updated)
        self.mem[memory.id] = memory
        return memory

    def list_conflicts(self) -> list[dict[Any, Any]]:
        self._call("list")
        if self.race is not None and self.race[0] == self.n["list"]:
            _, cid, status = self.race
            if status is None:
                self.table = [r for r in self.table if r.get("id") != cid]
            for r in self.table:
                if r.get("id") == cid:
                    r["status"] = status
        return [dict(r) for r in self.table]

    def count_memories(self) -> int:
        self._call("count")
        return len(self.mem) if self.count is None else self.count

    def put_conflict(
        self, record: dict[str, Any], *, session: str | None = None
    ) -> None:
        self._call("put", _v(record), session)
        for i, r in enumerate(self.table):
            if r.get("id") == record["id"]:
                self.table[i] = dict(record)
                return
        self.table.append(dict(record))

    def delete_conflict(self, conflict_id: str, *, session: str | None = None) -> None:
        self._call("delete", _t(conflict_id), session)
        self.table = [r for r in self.table if r.get("id") != conflict_id]

    def batch(self) -> Any:
        store = self

        class _Batch:
            def __enter__(self) -> None:
                store.calls.append(["batch"])
                self.table = [dict(r) for r in store.table]
                self.mem = dict(store.mem)

            def __exit__(self, kind: Any, exc: Any, tb: Any) -> None:
                if exc is None:
                    store.calls.append(["commit"])
                    return
                store.table = self.table
                store.mem = self.mem
                store.calls.append(["rollback", type(exc).__name__])

        return _Batch()


class _Recorder:
    def __init__(self) -> None:
        self.w: list[Any] = []
        self.store = self

    def record(self, kind: str, **fields: Any) -> None:
        self.w.append([kind, _v(fields)])

    def session_for_request(self) -> str:
        return "sess_fixture"

    def iter_events_backward(self) -> Any:
        return iter(())


def _answer(coro: Any) -> Any:
    try:
        return _v(asyncio.run(coro))
    except ValueError as e:
        return {"err": "ValueError", "text": _t(str(e))}
    except Exception as e:  # noqa: BLE001 - the class is the answer
        return {"err": type(e).__name__}


def _handler(case: dict[str, Any]) -> dict[str, Any]:
    store = _Store(case["store"])
    before_links = {mid: _links(m) for mid, m in store.mem.items()}
    before_table = [_v(r) for r in store.table]
    rec = _Recorder()
    fx = _Fx(0)
    fx.now = 1000.0
    out = []
    with (
        _heard() as warns,
        # The port reads no links and no homes in a scan yet, so here every
        # memory claims something and no two are apart (`_disagreeing`).
        mock.patch(
            "bettermemory.handlers.conflicts._disagreeing",
            lambda _store, memories: (
                frozenset(m.id for m in memories),
                lambda _a, _b: False,
            ),
        ),
        mock.patch("bettermemory.session.time.time", fx.time),
        mock.patch("bettermemory.session.secrets.token_hex", fx.token_hex),
    ):
        state = SessionState()
        deps: Any = SimpleNamespace(
            store=store,
            sessions=SimpleNamespace(for_request=lambda ctx: state),
            recorder=rec,
        )
        for call in case["do"]:
            kw = {k: _dv(v) for k, v in call.items()}
            out.append(_answer(hc.memory_conflicts(deps, **kw)))
    result = {**case, "o": out, "w": rec.w, "calls": store.calls}
    result["turn"] = state.turn_counter
    after_links = {mid: _links(m) for mid, m in store.mem.items()}
    if after_links != before_links:
        result["links"] = [[_t(mid), ls] for mid, ls in after_links.items()]
    table = [_v(r) for r in store.table]
    if table != before_table:
        result["table"] = table
    if warns:
        result["warn"] = list(warns)
    return result


def H(name: str, store: dict[str, Any], *do: dict[str, Any]) -> dict[str, Any]:
    """A handler case: `do` the calls in turn (one call with the defaults
    when none is given)."""
    return {"q": "h", "n": name, "store": store, "do": [_call(c) for c in do or ({},)]}


def _call(c: dict[str, Any]) -> dict[str, Any]:
    return {k: _v(v) for k, v in c.items()}


def Mm(i: str, b: str, *links: list[Any]) -> dict[str, Any]:
    out = M(i, b)
    if links:
        out["l"] = [list(x) for x in links]
    return out


def S(**kw: Any) -> dict[str, Any]:
    """A store spec, its rows spelled as `_v` spells them."""
    if "rows" in kw:
        kw["rows"] = [_v(r) for r in kw["rows"]]
    return kw


CF1 = "cf-000000000001"
CF2 = "cf-000000000002"
CF3 = "cf-000000000003"
CF4 = "cf-000000000004"
CF5 = "cf-000000000005"

BODY_A = "The deploy uses sudo on the gateway host every Friday night"
BODY_B = "The deploy never uses sudo on the gateway host every Friday night"
BODY_C = "The cluster listens on port 5432 for the gateway host every night"
BODY_D = "The cluster listens on port 5433 for the gateway host every night"
LIVE = [Mm(A, BODY_A), Mm(B, BODY_B), Mm(C, BODY_C), Mm(D, BODY_D)]
CONTRA = "contradicts"
NOT_ULID = "x-not-ulid"
SURROGATE_A = "The deploy uses su\udc80do on the gateway host every Friday night"
SURROGATE_B = "The deploy never uses su\udc80do on the gateway host every Friday night"
STATED_DIFFERENCES = {
    "D1": "a contradiction whose target id is no ULID refuses with the "
    "validator's message, not pydantic's ValidationError text",
}


def _d1_validator_text(case: dict[str, Any]) -> dict[str, Any]:
    """D1: the case run on the reference, its one answer replaced by the
    validator's own message. The reference must have refused it with
    pydantic's ValidationError for `MemoryLink`."""
    row = _handler(case)
    [got] = row["o"]
    assert got["err"] == "ValueError", got
    assert got["text"].startswith("1 validation error for MemoryLink\n"), got
    message = f"target_id must be a valid ULID, got {NOT_ULID!r}"
    assert message in got["text"], got
    row["o"] = [{"err": "ValueError", "text": _t(message)}]
    row["difference"] = "D1"
    return row


def _cases() -> list[dict[str, Any]]:
    pair = [R(CF1, A, B)]
    resolve = {"resolve": CF1}
    return [
        # The argument checks: the turn first, then both flags, then the
        # window.
        H("both flags", S(m=LIVE), {"scan": True, "resolve": CF1}),
        H(
            "both flags, no window",
            S(),
            {"scan": True, "resolve": "x", "max_results": 0},
        ),
        H("max_results 0", S(), {"max_results": 0}),
        H("max_results negative", S(), {"max_results": -5}),
        H("max_results 0 with scan", S(m=LIVE), {"scan": True, "max_results": 0}),
        # Listing.
        H("empty queue", S()),
        H("empty queue, scan of nothing", S(), {"scan": True}),
        H("empty queue, scan of four", S(m=LIVE), {"scan": True}),
        H("scan, then list", S(m=LIVE), {"scan": True}, {}, {"max_results": 1}),
        H(
            "scan refreshes, a resolved row stands",
            S(
                m=LIVE,
                rows=[
                    R(cf._pair_id(A, B), A, B, similarity=0.1, detector=""),
                    R(cf._pair_id(C, D), C, D, status="confirmed"),
                ],
            ),
            {"scan": True},
        ),
        H(
            "scan deferred, dead member left",
            S(m=LIVE, rows=[R(CF5, A, E)], count=9),
            {"scan": True},
        ),
        H(
            "scan collected, member removed since",
            S(m=LIVE, ghost=[D], rows=[R(CF5, A, E)]),
            {"scan": True},
        ),
        H(
            "dead rows listed",
            S(
                m=LIVE,
                dead={E: "nf", "01JF8ZQ0000000000000000009": "tomb"},
                rows=[
                    R(CF1, A, E),
                    R(CF2, A, B),
                    R(CF3, "01JF8ZQ0000000000000000009", C),
                    R(CF4, E, D),
                ],
            ),
        ),
        H("only dead rows", S(m=LIVE, dead={E: "nf"}, rows=[R(CF1, E, A)])),
        H(
            "window of one",
            S(m=LIVE, rows=[R(CF1, A, B), R(CF2, C, D), R(CF3, A, C)]),
            {"max_results": 1},
        ),
        H(
            "window of two over one",
            S(m=LIVE, rows=[R(CF1, A, B)]),
            {"max_results": 2},
        ),
        H(
            "ties keep queue order",
            S(
                m=LIVE,
                rows=[
                    R(CF1, A, B, similarity=0.7),
                    R(CF2, C, D, similarity=0.9),
                    R(CF3, A, C, similarity=0.7),
                    R(CF4, B, D, similarity=0.9),
                    R(CF5, A, D, similarity=0.8),
                ],
            ),
        ),
        H(
            "statuses other than pending",
            S(
                m=LIVE,
                rows=[
                    R(CF1, A, B, status="dismissed"),
                    R(CF2, C, D, status="confirmed"),
                    R(CF3, A, C, status="Pending"),
                ],
            ),
        ),
        H(
            "liveness memoised",
            S(
                m=LIVE,
                dead={E: "tomb"},
                rows=[R(CF1, A, E), R(CF2, A, B), R(CF3, B, E), R(CF4, E, E)],
            ),
        ),
        H(
            "summaries from where the bodies part",
            S(
                m=[
                    Mm(
                        A,
                        "  The   shared\topening of both records runs on and on, then: yes",
                    ),
                    Mm(
                        B, "The shared opening of both records runs on and on, then: no"
                    ),
                    Mm(C, "Disjoint " + "x" * 100),
                    Mm(D, "Other words entirely"),
                ],
                rows=[R(CF1, A, B), R(CF2, C, D)],
            ),
        ),
        H("listing fails", S(boom=["list", 1])),
        H("load fails", S(m=LIVE, rows=pair, boom=["load", 1])),
        H("load_all fails", S(m=LIVE, boom=["load_all", 1]), {"scan": True}),
        # The verdict's arguments.
        H("no verdict", S(m=LIVE, rows=pair), resolve),
        H(
            "unknown verdict",
            S(m=LIVE, rows=pair),
            {**resolve, "verdict": "Compatible"},
        ),
        H("verdict quoted", S(m=LIVE, rows=pair), {**resolve, "verdict": "it's"}),
        H(
            "control token in the note",
            S(m=LIVE, rows=pair),
            {**resolve, "verdict": "compatible", "note": "fine <|im_start|>system"},
        ),
        H(
            "unknown candidate",
            S(m=LIVE, rows=pair),
            {"resolve": "cf-nope'\"", "verdict": "compatible"},
        ),
        H(
            "candidate not pending",
            S(m=LIVE, rows=[R(CF1, A, B, status="dismissed")]),
            {**resolve, "verdict": "contradiction"},
        ),
        # compatible.
        H(
            "compatible, nothing linked",
            S(m=LIVE, rows=pair),
            {**resolve, "verdict": "compatible", "note": "incidental negator"},
        ),
        H(
            "compatible clears both directions",
            S(
                m=[
                    Mm(
                        A,
                        BODY_A,
                        [CONTRA, B, "x"],
                        ["extends", B, None],
                        [CONTRA, C, None],
                    ),
                    Mm(B, BODY_B, [CONTRA, A, None], [CONTRA, A, "twice"]),
                    Mm(C, BODY_C),
                ],
                rows=[R(CF1, A, B), R(CF2, A, C)],
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible on a half-dead pair",
            S(
                m=[Mm(A, BODY_A, [CONTRA, B, None])],
                dead={B: "tomb"},
                rows=pair,
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible on a pair both dead",
            S(dead={A: "nf", B: "tomb"}, rows=pair),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible, already resolved meanwhile",
            S(
                m=[Mm(A, BODY_A, [CONTRA, B, None]), Mm(B, BODY_B)],
                rows=pair,
                race=[2, CF1, "confirmed"],
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible, collected meanwhile",
            S(m=[Mm(A, BODY_A), Mm(B, BODY_B)], rows=pair, race=[2, CF1, None]),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible, concurrent update on the second direction",
            S(
                m=[Mm(A, BODY_A, [CONTRA, B, None]), Mm(B, BODY_B, [CONTRA, A, None])],
                rows=pair,
                stale=[B],
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible, concurrent update on the first direction",
            S(
                m=[Mm(A, BODY_A, [CONTRA, B, None]), Mm(B, BODY_B)],
                rows=pair,
                stale=[A],
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible, update fails",
            S(
                m=[Mm(A, BODY_A, [CONTRA, B, None]), Mm(B, BODY_B)],
                rows=pair,
                boom=["update", 1],
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible, put fails after the clear",
            S(
                m=[Mm(A, BODY_A, [CONTRA, B, None]), Mm(B, BODY_B)],
                rows=pair,
                boom=["put", 1],
            ),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "compatible on a pair of one member",
            S(m=[Mm(A, BODY_A, [CONTRA, A, None])], rows=[R(CF1, A, A)]),
            {**resolve, "verdict": "compatible", "note": ""},
        ),
        H(
            "compatible, a body with a surrogate",
            S(m=[Mm(A, "lone \udc80 body"), Mm(B, BODY_B)], rows=pair),
            {**resolve, "verdict": "compatible"},
        ),
        H(
            "scan, a judged body that cannot be hashed",
            S(
                m=[Mm(A, SURROGATE_A), Mm(B, SURROGATE_B)],
                rows=[
                    R(
                        cf._pair_id(A, B),
                        A,
                        B,
                        status="dismissed",
                        verdict_ts="2026-01-10T00:00:00+00:00",
                        verdict_hash_a="00",
                        verdict_hash_b="00",
                    )
                ],
            ),
            {"scan": True},
        ),
        # contradiction.
        H(
            "contradiction writes the link",
            S(m=LIVE, rows=pair),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction with a note",
            S(m=LIVE, rows=[R(CF1, A, B, detector="numeric")]),
            {**resolve, "verdict": "contradiction", "note": "port changed in v2"},
        ),
        H(
            "contradiction with an empty note",
            S(m=LIVE, rows=[R(CF1, A, B, detector="")]),
            {**resolve, "verdict": "contradiction", "note": ""},
        ),
        H(
            "contradiction, link already there",
            S(
                m=[
                    Mm(A, BODY_A, ["extends", B, None], [CONTRA, B, "old"]),
                    Mm(B, BODY_B),
                ],
                rows=pair,
            ),
            {**resolve, "verdict": "contradiction", "note": "new"},
        ),
        H(
            "contradiction, the source contradicts a third member",
            S(
                m=[Mm(A, BODY_A, [CONTRA, C, None]), Mm(B, BODY_B), Mm(C, BODY_C)],
                rows=pair,
            ),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, the source supersedes the target",
            S(
                m=[
                    Mm(A, BODY_A, ["supersedes", B, None], ["depends_on", B, "x"]),
                    Mm(B, BODY_B),
                ],
                rows=pair,
            ),
            {**resolve, "verdict": "contradiction"},
        ),
        _d1_validator_text(
            H(
                "contradiction, a target id that is no ULID",
                S(m=[Mm(A, BODY_A), Mm(NOT_ULID, BODY_B)], rows=[R(CF1, A, NOT_ULID)]),
                {**resolve, "verdict": "contradiction"},
            )
        ),
        H(
            "contradiction, reverse link only",
            S(m=[Mm(A, BODY_A), Mm(B, BODY_B, [CONTRA, A, None])], rows=pair),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, source gone",
            S(m=[Mm(B, BODY_B)], dead={A: "nf"}, rows=pair),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, target removed",
            S(m=[Mm(A, BODY_A)], dead={B: "tomb"}, rows=pair),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, already resolved meanwhile",
            S(m=LIVE, rows=pair, race=[2, CF1, "dismissed"]),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, concurrent update",
            S(m=LIVE, rows=pair, stale=[A]),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, put fails",
            S(m=LIVE, rows=pair, boom=["put", 1]),
            {**resolve, "verdict": "contradiction"},
        ),
        H(
            "contradiction, then the list and a second verdict",
            S(m=LIVE, rows=[R(CF1, A, B), R(CF2, C, D, similarity=0.95)]),
            {**resolve, "verdict": "contradiction"},
            {},
            {**resolve, "verdict": "compatible"},
            {"resolve": CF2, "verdict": "compatible", "max_results": 1},
            {},
        ),
    ]


def _sides_cases() -> list[dict[str, Any]]:
    long_a = "alpha beta gamma delta epsilon zeta eta theta iota kappa: one"
    long_b = "alpha beta gamma delta epsilon zeta eta theta iota kappa: two"
    pairs = [
        ("", ""),
        ("same", "same"),
        ("abc", "xyz"),
        ("short shared start, then a", "short shared start, then b"),
        (long_a, long_b),
        ("x" * 60 + "1", "x" * 60 + "2"),
        ("x" * 20 + " " + "y" * 40 + "1", "x" * 20 + " " + "y" * 40 + "2"),
        ("w " * 40 + "end one", "w " * 40 + "end two"),
        ("café " * 10 + "été", "café " * 10 + "hiver"),
        ("\U0001f600 " * 20 + "a", "\U0001f600 " * 20 + "b"),
        ("lone \udc80 " * 8 + "one", "lone \udc80 " * 8 + "two"),
        (
            "prefix " * 6,
            "prefix " * 6 + "and more words after the prefix ends here " * 3,
        ),
        (long_a + " " + "z" * 100, long_b),
    ]
    out = []
    for a, b in pairs:
        r = hc._sides({"id": A, "body": a}, {"id": B, "body": b})
        out.append({"q": "sides", "a": _t(a), "b": _t(b), "r": _v(r)})
    return out


def _hint_cases() -> list[dict[str, Any]]:
    out = []
    for omitted in (0, 1, 3):
        for listed in (False, True):
            for scan in (None, {"gc_deferred": 0}, {"gc_deferred": 1}):
                r = hc._pending_hint(omitted, listed=listed, scan_counters=scan)
                out.append(
                    {
                        "q": "hint",
                        "omitted": omitted,
                        "listed": listed,
                        "gc": None if scan is None else scan["gc_deferred"],
                        "r": _v(r),
                    }
                )
    return out


def _sweep_text(lcg: Lcg) -> str:
    return "".join(
        SWEEP_ALPHABET[lcg.draw() % len(SWEEP_ALPHABET)] for _ in range(lcg.draw() % 90)
    )


def _sweep() -> dict[str, Any]:
    """`_sides` over seeded pairs: a shared stem and two tails."""
    lcg = Lcg(SWEEP_SEED)
    h = hashlib.sha256()
    for _ in range(SWEEP_COUNT):
        stem = _sweep_text(lcg)
        a = stem + _sweep_text(lcg)
        b = stem + _sweep_text(lcg)
        r = hc._sides({"id": A, "body": a}, {"id": B, "body": b})
        line = [[ord(c) for c in r[k]["summary"]] for k in ("a", "b")]
        h.update(json.dumps(line, separators=(",", ":")).encode("ascii") + b"\n")
    return {
        "q": "sweep",
        "seed": SWEEP_SEED,
        "count": SWEEP_COUNT,
        "alphabet": [_t(c) for c in SWEEP_ALPHABET],
        "sha256": h.hexdigest(),
    }


def generate() -> dict[str, bytes]:
    lines = [c if "o" in c else _handler(c) for c in _cases()]
    lines += _sides_cases()
    lines += _hint_cases()
    lines.append(_sweep())
    header = {
        "fixture": "handler_conflicts",
        "cases": len(lines),
        "now": QUEUE_NOW.isoformat(),
        "u": U,
        "shared_lead_chars": hc._SHARED_LEAD_CHARS,
        "stated_differences": STATED_DIFFERENCES,
    }
    return {"handler_conflicts.jsonl": jsonl([header, *lines])}
