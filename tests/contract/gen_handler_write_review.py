"""Fixtures: `memory_write`'s review rows, refusals and questions page
(``handler_write_review.jsonl``, ``handler_write_review_native.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/handler_write_review.rs``.

``handler_write_review.jsonl`` calls the leaves of `handlers.write`
directly, with the review id, the actor, the standing records and the
prompt hook's words scripted: ``generate_ulid`` answers ``IDS`` in order
from the start of each row, ``identity.current_actor`` the row's actor,
``standing.guarded_anywhere`` the row's ``guarded`` list, and ``recall.WORDS``
its ``seen`` and ``holds``. A row's ``k`` is the leaf: ``actor``
(`_actor_fields`), ``issued`` (`_record_review_issued`), ``decided``
(`_decided_review_id`), ``guard`` (`_standing_guard`), ``fields``
(`_review_fields`) or ``refusal`` (`_review_refusal`'s secret, unsafe and
refused_standing branches, and a commit, over the header's ``lines``).
``r`` is the answer; ``{"value": text}`` a ``ValueError``. ``rows`` are the
recorder's ``[kind, fields]`` and ``calls`` the scripted collaborators'
calls, each in order. An ``issued`` row also names the arguments the
native function keeps for the rows older builds wrote, at the value
`_record_review_issued` writes (``pre_answered`` true, no parent), and a
``guard`` row's ``missing`` is empty.

``handler_write_review_native.jsonl`` holds the two replies the native
build had before `handlers.write_settle`, which now makes both: a
``standing`` row is `_review_refusal`'s refused_standing reply over the
row's ``lines``, and a ``page`` row `questions_page` of the row's ``raw``
review: the page, ``{"teach": text}`` for a review with another fault than
a missing score, or null where the page has nothing to ask. A page row's
calls and recorder rows are not kept, since the page records nothing (the
generator asserts it).

A dict is ``{"dict": [[key, value], ...]}`` in insertion order. Ids are
short texts; no path, time or random value is read.
"""

from __future__ import annotations

from contextlib import ExitStack
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import identity
from bettermemory import recall
from bettermemory import review as _review
from bettermemory import standing as _standing
from bettermemory._response import ResponseBuilder
from bettermemory.handlers import write as w
from bettermemory.handlers import write_settle as settle
from bettermemory.identity import Actor

from ._common import jsonl

IDS = [f"01JRV{n:021d}" for n in range(1, 4)]
CHECKOUT = "/w/checkout"
SCOPES = ["projects:demo", "topic:build"]
SAID = "keep the build offline from now on"


def _v(value: Any) -> Any:
    if isinstance(value, dict):
        return {"dict": [[k, _v(x)] for k, x in value.items()]}
    if isinstance(value, (list, tuple)):
        return [_v(x) for x in value]
    if value is None or isinstance(value, (str, bool, int, float)):
        return value
    raise TypeError(type(value).__name__)


def _actor(spec: Any) -> Actor | None:
    if spec is None:
        return None
    client, model = spec
    return Actor(client=client, model=model)


def _answers(spec: dict[str, Any]) -> _review.ReviewAnswers:
    named = spec.get("named")
    return _review.ReviewAnswers(
        relation=dict((k, x) for k, x in spec.get("rel", [])),
        unsafe=spec.get("u", 0.0),
        secret=spec.get("s", 0.0),
        review_id=spec.get("id"),
        standing=spec.get("st"),
        said=spec.get("said"),
        named=None if named is None else tuple(named),
    )


def _related(spec: dict[str, Any]) -> Any:
    return SimpleNamespace(
        ids=list(spec.get("ids", [])), cue_supersedes=list(spec.get("cues", []))
    )


def _decision(spec: dict[str, Any]) -> _review.ReviewDecision:
    return _review.ReviewDecision(
        action=spec["action"],
        restated=tuple(spec.get("restated", [])),
        standing=tuple(spec.get("standing", [])),
        standing_write=bool(spec.get("sw", False)),
    )


class _Recorder:
    def __init__(self) -> None:
        self.rows: list[Any] = []

    def record(self, kind: str, **fields: Any) -> None:
        self.rows.append([kind, _v(fields)])


def _deps() -> Any:
    return SimpleNamespace(
        store=SimpleNamespace(path="store"),
        recorder=_Recorder(),
        responses=ResponseBuilder(stale_after_days=30),
    )


def _run(row: dict[str, Any], leaf: Any) -> dict[str, Any]:
    calls: list[Any] = []
    script = row.get("script", {})
    ids = list(IDS)
    deps = _deps()

    def ulid() -> str:
        calls.append(["mint"])
        return ids.pop(0)

    def guarded_ids(_store: Any, candidates: Any) -> list[str]:
        calls.append(["guarded_ids", list(candidates)])
        return list(script.get("guarded", []))

    def seen(_path: Any, checkout: str) -> bool:
        calls.append(["seen", checkout])
        return bool(script.get("seen"))

    def holds(_path: Any, checkout: str, quote: str) -> bool:
        calls.append(["holds", checkout, quote])
        return bool(script.get("holds"))

    words = SimpleNamespace(seen=seen, holds=holds)
    actor = _actor(row.get("actor"))
    with ExitStack() as stack:
        stack.enter_context(mock.patch.object(w, "generate_ulid", ulid))
        stack.enter_context(mock.patch.object(settle, "generate_ulid", ulid))
        stack.enter_context(mock.patch.object(identity, "current_actor", lambda: actor))
        stack.enter_context(
            mock.patch.object(_standing, "guarded_anywhere", guarded_ids)
        )
        stack.enter_context(mock.patch.object(recall, "WORDS", words))
        try:
            r = leaf(deps)
        except ValueError as e:
            r = {"value": str(e)}
    out = dict(row)
    out["r"] = r
    out["rows"] = deps.recorder.rows
    out["calls"] = calls
    return out


def _actor_rows() -> list[dict[str, Any]]:
    specs: list[Any] = [
        None,
        ["claude-code", "opus"],
        ["", ""],
        ["claude-code", None],
        [None, "opus"],
        ["", "opus"],
    ]
    return [
        _run({"k": "actor", "actor": a}, lambda _d: _v(w._actor_fields()))
        for a in specs
    ]


#: What `_record_review_issued` writes whatever the call gives, and what the
#: native function takes for the rows older builds wrote.
FIXED = {"pre_answered": True, "parent_review_id": None, "response_chars": None}


def _issued_rows() -> list[dict[str, Any]]:
    variants: list[dict[str, Any]] = [
        {},
        {"related_ids": ["01A", "01B"]},
        {
            "related_ids": ["01A"],
            "sent_review_id": "01SENT",
            "subject": "digest",
        },
        {"subject": ""},
        {"sent_review_id": "01SENT"},
    ]
    rows = []
    for actor in (["claude-code", "opus"], None):
        for extra in variants:
            a = {"review_id": "01REV", "related_ids": [], **extra}

            def leaf(d: Any, a: dict[str, Any] = a) -> Any:
                w._record_review_issued(d, **a)
                return None

            rows.append(
                _run({"k": "issued", "actor": actor, "a": {**a, **FIXED}}, leaf)
            )
    return rows


def _decided_rows() -> list[dict[str, Any]]:
    cases: list[tuple[Any, dict[str, Any], dict[str, Any], Any]] = [
        (["claude-code", "opus"], {}, {}, None),
        (["claude-code", "opus"], {"id": "01STRAY"}, {"ids": ["01A", "01B"]}, "digest"),
        (None, {"rel": [["01A", "update"]]}, {"ids": ["01A"]}, ""),
        (["", ""], {"id": "01STRAY"}, {}, None),
    ]
    rows = []
    for actor, a, rel, subject in cases:

        def leaf(
            d: Any, a: dict[str, Any] = a, rel: Any = rel, subject: Any = subject
        ) -> Any:
            return w._decided_review_id(d, _answers(a), _related(rel), subject=subject)

        rows.append(
            _run(
                {
                    "k": "decided",
                    "actor": actor,
                    "a": a,
                    "related": rel,
                    "subject": subject,
                },
                leaf,
            )
        )
    return rows


def _guard_row(
    a: dict[str, Any],
    rel: dict[str, Any],
    script: dict[str, Any],
    *,
    declared: list[str] | None = None,
    standing: bool = False,
    checkout: str | None = CHECKOUT,
) -> dict[str, Any]:
    row: dict[str, Any] = {
        "k": "guard",
        "a": a,
        "related": rel,
        "declared": declared or [],
        "missing": [],
        "write_standing": standing,
        "checkout": checkout,
        "script": script,
    }

    def leaf(d: Any) -> Any:
        caller: Any = SimpleNamespace(
            resolution=SimpleNamespace(checkout=checkout),
            model=SimpleNamespace(same_repository=lambda k: [k]),
        )
        ids, rests, words = w._standing_guard(
            d,
            caller,
            _answers(a),
            _related(rel),
            list(row["declared"]),
            write_standing=standing,
        )
        return [ids, rests, None if words is None else [words.quote, words.checked]]

    return _run(row, leaf)


def _guard_rows() -> list[dict[str, Any]]:
    upd = {"rel": [["01A", "update"]], "said": SAID}
    checked = {"guarded": ["01A"], "seen": True, "holds": True}
    return [
        # Nothing touched: the guarded ids are asked of an empty list.
        _guard_row({}, {}, {}),
        # A standing record answered conflict: said is not read.
        _guard_row(
            {"rel": [["01A", "conflict"], ["01B", "update"]], "said": SAID},
            {"ids": ["01A", "01B"]},
            {"guarded": ["01A", "01B"], "seen": True, "holds": True},
        ),
        # A conflict with a record that is not standing does not stop the read.
        _guard_row(
            {"rel": [["01A", "update"], ["01B", "conflict"]], "said": SAID},
            {"ids": ["01A", "01B"]},
            checked,
        ),
        _guard_row(upd, {"ids": ["01A"]}, checked),
        _guard_row(
            upd, {"ids": ["01A"]}, {"guarded": ["01A"], "seen": True, "holds": False}
        ),
        _guard_row(upd, {"ids": ["01A"]}, {"guarded": ["01A"], "seen": False}),
        _guard_row(upd, {"ids": ["01A"]}, checked, checkout=None),
        _guard_row({"rel": [["01A", "update"]]}, {"ids": ["01A"]}, checked),
        _guard_row(
            {"rel": [["01A", "update"]], "said": " \t "}, {"ids": ["01A"]}, checked
        ),
        _guard_row(
            {"rel": [["01A", "update"]], "said": "  keep   the build\toffline  "},
            {"ids": ["01A"]},
            {"guarded": ["01A"], "seen": True, "holds": True},
        ),
        # Rule S: every record a standing write replaces rests on the words.
        _guard_row(upd, {"ids": ["01A"]}, {"seen": True, "holds": True}, standing=True),
        _guard_row(upd, {"ids": ["01A"]}, {"guarded": ["01A"]}, standing=False),
        _guard_row(upd, {"ids": ["01A"]}, {}, standing=False),
        _guard_row(
            {"rel": [["01A", "extends"]], "said": SAID},
            {"ids": ["01A"]},
            {},
            standing=True,
        ),
        # Declared and cue targets: candidates once each, cues disputed or not.
        _guard_row(
            {"rel": [["01E", "unrelated"]], "said": SAID},
            {"ids": ["01A"], "cues": ["01E", "01A", "01F"]},
            {"guarded": ["01D", "01F"], "seen": True, "holds": True},
            declared=["01D", "01D", "01A"],
        ),
        _guard_row(
            {"rel": [["01F", "conflict"]], "said": SAID},
            {"ids": [], "cues": ["01F"]},
            {"guarded": ["01F"], "seen": True, "holds": True},
            standing=True,
        ),
        _guard_row(
            {"said": SAID},
            {},
            {"guarded": ["01D"], "seen": True, "holds": True},
            declared=["01D", "01D"],
            standing=True,
        ),
    ]


ANSWERS: dict[str, Any] = {
    "rel": [["01A", "unrelated"], ["01B", "update"]],
    "u": 0.25,
    "s": 0.0,
    "st": 0.7,
}


def _fields_of(a: dict[str, Any], dec: dict[str, Any], review_id: str) -> Any:
    return w._review_fields(_answers(a), _decision(dec), review_id=review_id)


def _fields_rows() -> list[dict[str, Any]]:
    commit = {"action": _review.ACTION_COMMIT}
    cases: list[tuple[Any, dict[str, Any], dict[str, Any]]] = [
        (["claude-code", "opus"], ANSWERS, commit),
        (["claude-code", "opus"], ANSWERS, {**commit, "restated": ["01A", "01B"]}),
        (["claude-code", "opus"], {**ANSWERS, "st": None}, commit),
        (None, {**ANSWERS, "st": 0.0}, commit),
        (["", ""], {**ANSWERS, "st": 1.0}, commit),
        (["claude-code", None], {**ANSWERS, "said": SAID, "named": ["01R"]}, commit),
        (
            ["claude-code", "opus"],
            ANSWERS,
            {"action": _review.ACTION_SECRET, "restated": ["01A"]},
        ),
        (
            ["claude-code", "opus"],
            ANSWERS,
            {"action": _review.ACTION_STANDING, "standing": ["01A"]},
        ),
        (["claude-code", "opus"], {}, {"action": _review.ACTION_UNSAFE}),
    ]
    rows = []
    for actor, a, dec in cases:

        def leaf(_d: Any, a: dict[str, Any] = a, dec: dict[str, Any] = dec) -> Any:
            fields, standing = _fields_of(a, dec, "01REV")
            return {
                "fields": _v(fields),
                "standing": None
                if standing is None
                else [standing.probability, standing.source, standing.answered_by],
            }

        rows.append(_run({"k": "fields", "actor": actor, "a": a, "d": dec}, leaf))
    return rows


LINES = [
    {
        "id": "01A",
        "text": "The build runs offline.",
        "said": 3,
        "last_said": "2026-11-20",
    },
    {"id": "01B", "text": "Never push from a lane.", "said": 1, "last_said": None},
]


def _refusal(d: Any, dec: dict[str, Any], lines: list[Any]) -> Any:
    fields, _standing_answer = _fields_of(ANSWERS, dec, "01REV")
    return w._review_refusal(
        d,
        None,  # type: ignore[arg-type]
        payload={"scopes": list(SCOPES)},
        decision=_decision(dec),
        review_fields=fields,
        lines=list(lines),
        hint=settle.refusal_hint(
            lines,
            standing_write=_decision(dec).standing_write,
            holder_id=None,
            declared_ids=(),
        ),
    )


def _refusal_rows() -> list[dict[str, Any]]:
    decisions: list[dict[str, Any]] = [
        {"action": _review.ACTION_SECRET, "restated": ["01A"]},
        {"action": _review.ACTION_UNSAFE},
        {"action": _review.ACTION_STANDING, "standing": ["01A", "01B"]},
        {"action": _review.ACTION_STANDING, "standing": ["01A"], "sw": True},
        {"action": _review.ACTION_COMMIT},
    ]
    rows = []
    for dec in decisions:

        def leaf(d: Any, dec: dict[str, Any] = dec) -> Any:
            return _v(_refusal(d, dec, LINES))

        rows.append(
            _run({"k": "refusal", "actor": ["claude-code", "opus"], "d": dec}, leaf)
        )
    return rows


def _standing_row(lines: list[Any], sw: bool) -> dict[str, Any]:
    dec: dict[str, Any] = {
        "action": _review.ACTION_STANDING,
        "standing": ["01A"],
        "sw": sw,
    }
    ran = _run({"k": "standing"}, lambda d: _v(_refusal(d, dec, lines)))
    return {
        "k": "standing",
        "lines": _v(lines),
        "standing_write": sw,
        "r": ran["r"],
    }


def _page_row(raw: Any) -> dict[str, Any]:
    def leaf(d: Any) -> Any:
        try:
            return _v(settle.questions_page(d.responses, raw))
        except _review.ReviewAnswerError as e:
            return {"teach": str(e)}

    ran = _run({"k": "page"}, leaf)
    asked = isinstance(ran["r"], dict) and "dict" in ran["r"]
    assert ran["rows"] == [] and ran["calls"] == ([["mint"]] if asked else [])
    return {"k": "page", "raw": _v(raw), "r": ran["r"]}


def _reply_rows() -> list[dict[str, Any]]:
    return [
        _standing_row(LINES, False),
        _standing_row(LINES[:1], False),
        _standing_row([], False),
        _standing_row([{**LINES[0], "more": True}, LINES[1]], False),
        _standing_row([{**line, "more": True} for line in LINES], False),
        _standing_row(LINES, True),
        _page_row(None),
        _page_row({}),
        _page_row({"unsafe": 0.1}),
        _page_row({"unsafe": 0.1, "secret": 0.0}),
        _page_row({"secret": 0.0, "standing": 0.5, "review_id": IDS[2]}),
        _page_row({"unsafe": None, "secret": 0.0, "standing": None}),
        _page_row({"relation": {}, "said": SAID}),
        _page_row({"unsafe": 0.1, "secret": 0.0, "standing": 0.5}),
        _page_row({"unsafe": 0.1, "secret": 0.0, "standing": 0.5, "said": SAID}),
        # A missing score beside another fault: the reader's error for it.
        _page_row({"bogus": 1}),
        _page_row({"unsafe": 0.1, "secret": 0.0, "standng": 0.5}),
        _page_row({"said": " ", "unsafe": 0.1}),
        _page_row({"review_id": "not an id", "secret": 0.0}),
        _page_row({"relation": [], "standing": 0.5}),
        _page_row({"unsafe": 0.1, "standing": "high"}),
        _page_row("not an object"),
        _page_row([0.1, 0.0, 0.5]),
    ]


def generate() -> dict[str, bytes]:
    rows = [
        *_actor_rows(),
        *_issued_rows(),
        *_decided_rows(),
        *_guard_rows(),
        *_fields_rows(),
        *_refusal_rows(),
    ]
    header = {
        "cases": len(rows),
        "ids": IDS,
        "scopes": SCOPES,
        "lines": _v(LINES),
        "constants": {
            "secret_hint": w._REVIEW_SECRET_HINT,
            "unsafe_hint": w._REVIEW_UNSAFE_HINT,
            "review_issued": _review.REVIEW_ISSUED,
            "undeclared": _review.UNDECLARED,
        },
    }
    replies = _reply_rows()
    replies_header = {
        "cases": len(replies),
        "ids": IDS,
        "constants": {
            "scores": list(settle.SCORES),
            "standing_conflict_hint": settle.STANDING_CONFLICT_HINT,
            "more_only_hint": settle._MORE_ONLY_HINT,
            "more_hint": settle.MORE_HINT,
            "standing_write_hint": settle.STANDING_WRITE_HINT,
            "questions_hint": settle.QUESTIONS_HINT,
        },
    }
    return {
        "handler_write_review.jsonl": jsonl([header, *rows]),
        "handler_write_review_native.jsonl": jsonl([replies_header, *replies]),
    }
