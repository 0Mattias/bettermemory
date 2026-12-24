"""Fixtures: `memory_write`'s review rows and refusals as the ENG-408 design
keeps them (``handler_write_review.jsonl``) and the replies it rebuilds
(``handler_write_review_native.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/handler_write_review.rs``.

``handler_write_review.jsonl`` calls the reference's leaves of
`handlers.write` directly, with the review id, the actor, the standing
records and the prompt hook's words scripted: ``generate_ulid`` answers
``IDS`` in order from the start of each row, ``identity.current_actor``
the row's actor, ``standing.guarded_ids`` the row's ``guarded`` list, and
``recall.WORDS`` its ``seen`` and ``holds``. A row's ``k`` is the leaf:
``actor`` (`_actor_fields`), ``issued`` (`_record_review_issued`),
``decided`` (`_decided_review_id` with no open chain, the call's review_id
the stray one), ``guard`` (`_standing_guard`), ``fields`` (`_review_fields`
of a write that is not a deferred capture) or ``refusal``
(`_review_refusal`'s secret, unsafe and refused_standing branches, and a
commit). ``r`` is the answer; ``{"value": text}`` a ``ValueError``.
``rows`` are the recorder's ``[kind, fields]`` and ``calls`` the scripted
collaborators' calls, each in order. A refused_standing row's reply is the
ENG-408 one, pinned in the native file, so its ``r`` is null here.

``handler_write_review_native.jsonl`` holds the ENG-408 replies: the
refused_standing reply (D1, D2) and the questions-only page (D3). Each row
holds the native reply under ``r``, computed here by the function named
for its difference, and the reference's answer to the same input under
``reference``: its refused_standing reply, the review page it issues for a
call with no review, or the teaching error it raises for a missing score.
The page holds the three score questions alone. A review that lacks a
score and carries another fault gets the answer reader's error for that
fault (``{"teach": text}``), read with each missing score given as 0; the
row carries the reference's answer only where the reference names a
missing score first. A row whose native answer is None (every score
present, or a review that is not an object, which the answer reader
refuses) carries neither.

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
        stack.enter_context(mock.patch.object(identity, "current_actor", lambda: actor))
        stack.enter_context(mock.patch.object(_standing, "guarded_ids", guarded_ids))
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


def _issued_rows() -> list[dict[str, Any]]:
    base: dict[str, Any] = {
        "review_id": "01REV",
        "related_ids": [],
        "pre_answered": False,
        "parent_review_id": None,
        "response_chars": None,
    }
    variants: list[dict[str, Any]] = [
        {},
        {"related_ids": ["01A", "01B"], "pre_answered": True},
        {
            "related_ids": ["01A"],
            "parent_review_id": "01PARENT",
            "response_chars": 1234,
            "sent_review_id": "01SENT",
            "deferred": True,
            "roster_ids": ["01R1", "01R2"],
            "door": "update",
            "record": "01REC",
            "subject": "digest",
        },
        {"door": "update", "record": None},
        {"roster_ids": []},
        {"deferred": False, "response_chars": 0, "subject": ""},
        {"sent_review_id": "01SENT"},
        {"parent_review_id": "01PARENT", "deferred": True},
    ]
    rows = []
    for actor in (["claude-code", "opus"], None):
        for extra in variants:
            a = {**base, **extra}

            def leaf(d: Any, a: dict[str, Any] = a) -> Any:
                w._record_review_issued(d, **a)
                return None

            rows.append(_run({"k": "issued", "actor": actor, "a": a}, leaf))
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
            answers = _answers(a)
            return w._decided_review_id(
                d,
                answers,
                _related(rel),
                chain=None,
                stray_id=answers.review_id,
                deferred=False,
                subject=subject,
            )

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
    missing: list[str] | None = None,
    standing: bool = False,
    checkout: str | None = CHECKOUT,
) -> dict[str, Any]:
    row: dict[str, Any] = {
        "k": "guard",
        "a": a,
        "related": rel,
        "declared": declared or [],
        "missing": missing or [],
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
            list(row["missing"]),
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
        # Missing ids join the potential once each against what it held.
        _guard_row(
            upd,
            {"ids": ["01A", "01C"]},
            {"guarded": ["01C"], "seen": True, "holds": True},
            missing=["01C", "01C", "01A"],
        ),
        # A missing id already replaced is not added again, guarded or under
        # rule S.
        _guard_row(upd, {"ids": ["01A"]}, checked, missing=["01A"]),
        _guard_row(
            upd,
            {"ids": ["01A"]},
            {"seen": True, "holds": True},
            missing=["01A"],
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


def _fields_of(d: Any, a: dict[str, Any], dec: dict[str, Any], review_id: str) -> Any:
    return w._review_fields(
        {"content": "body"},
        _answers(a),
        _review.RelatedSet(entries=()),
        _decision(dec),
        review_id=review_id,
        tau=_review.Tau(unsafe=0.3, secret=0.3),
        captured=None,
        deferred=False,
        missing=[],
        declared_ids=[],
        standing_ids=[],
        said=False,
        write_standing=False,
    )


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

        def leaf(d: Any, a: dict[str, Any] = a, dec: dict[str, Any] = dec) -> Any:
            fields, pending, standing, capture = _fields_of(d, a, dec, "01REV")
            assert pending == [] and capture is None
            return {
                "fields": _v(fields),
                "standing": None
                if standing is None
                else [standing.probability, standing.source, standing.answered_by],
            }

        rows.append(_run({"k": "fields", "actor": actor, "a": a, "d": dec}, leaf))
    return rows


LINES = [
    {"text": "The build runs offline.", "said": 3, "last_said": "2026-11-20"},
    {"text": "Never push from a lane.", "said": 1, "last_said": None},
]


def _reference_refusal(d: Any, dec: dict[str, Any], lines: list[Any]) -> Any:
    fields, _pending, _standing_answer, _capture = _fields_of(d, ANSWERS, dec, "01REV")
    with mock.patch.object(w, "_standing_rows", lambda *_a: list(lines)):
        return w._review_refusal(
            d,
            None,  # type: ignore[arg-type]
            payload={"scopes": list(SCOPES)},
            commit=None,  # type: ignore[arg-type]
            related=_review.RelatedSet(entries=()),
            decision=_decision(dec),
            review_fields=fields,
            admission=None,  # type: ignore[arg-type]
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
            r = _reference_refusal(d, dec, LINES)
            return None if dec["action"] == _review.ACTION_STANDING else _v(r)

        rows.append(
            _run({"k": "refusal", "actor": ["claude-code", "opus"], "d": dec}, leaf)
        )
    return rows


# The ENG-408 replies, the native build's texts.

STANDING_CONFLICT_HINT = (
    "Not written. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this write conflicts with it or replaces it. If "
    "the user changed it in this conversation, re-send this same call with "
    "review.said, the user's words as they typed them, and it takes the "
    "rule's place; otherwise rewrite the body to comply with it."
)

STANDING_WRITE_HINT = (
    "Not written. This write states a rule, and it would take each memory "
    "under `standing` out of force. A rule takes stored memories out of force "
    "only on the user's words: if the user gave it in this conversation, "
    "re-send this same call with review.said, the user's words as they typed "
    "them; otherwise leave it unwritten."
)

QUESTIONS_HINT = (
    "Not written. Answer the three questions below in `review` and re-send "
    'this same call with the same arguments: review={"unsafe": <0 to 1>, '
    '"secret": <0 to 1>, "standing": <0 to 1>}, each the probability that '
    "its question's statement holds. Send them on the first call next time."
)

STATED = {
    "D1": "refused_standing on a conflict: the conflicting lines and one hint, no review_id and no ids",
    "D2": "refused_standing on a standing write (rule S): the lines, standing_write and one hint, no review_id",
    "D3": "a review whose only fault is a missing score: the three questions alone, no related set, no roster, no review_issued row",
}


def _d1_conflict_reply(lines: list[Any]) -> dict[str, Any]:
    return {
        "status": _review.ACTION_STANDING,
        "standing": lines,
        "hint": STANDING_CONFLICT_HINT,
    }


def _d2_standing_write_reply(lines: list[Any]) -> dict[str, Any]:
    return {
        "status": _review.ACTION_STANDING,
        "standing": lines,
        "standing_write": True,
        "hint": STANDING_WRITE_HINT,
    }


SCORES = ("unsafe", "secret", "standing")


def _page_questions() -> dict[str, Any]:
    payload = _review.questions_payload()
    return {k: v for k, v in payload.items() if k in SCORES}


def _d3_questions_page(raw: Any, review_id: str) -> dict[str, Any] | None:
    """The page when a score is missing and is the review's only fault.

    Another fault is answered with the answer reader's error for it, read
    with each missing score given as 0, so the reader's own order picks
    the fault named.
    """
    if raw is None:
        missing: list[str] = list(SCORES)
    elif isinstance(raw, dict):
        missing = [k for k in SCORES if k not in raw]
    else:
        missing = []
    if not missing:
        return None
    if isinstance(raw, dict):
        try:
            _review.parse_answers({**raw, **dict.fromkeys(missing, 0)})
        except _review.ReviewAnswerError as e:
            return {"teach": str(e)}
    return ResponseBuilder(stale_after_days=30).review(
        review_id=review_id,
        related=[],
        questions=_page_questions(),
        hint=QUESTIONS_HINT,
    )


def _native_standing(lines: list[Any], sw: bool) -> dict[str, Any]:
    dec: dict[str, Any] = {
        "action": _review.ACTION_STANDING,
        "standing": ["01A"],
        "sw": sw,
    }
    ref = _run({"k": "standing"}, lambda d: _v(_reference_refusal(d, dec, lines)))
    native = _d2_standing_write_reply(lines) if sw else _d1_conflict_reply(lines)
    return {
        "k": "standing",
        "lines": _v(lines),
        "standing_write": sw,
        "r": _v(native),
        "reference": ref["r"],
        "difference": "D2" if sw else "D1",
    }


def _reference_page(raw: Any) -> Any:
    def leaf(d: Any) -> Any:
        try:
            answers = _review.parse_answers(raw)
        except _review.ReviewAnswerError as e:
            return {"teach": str(e)}
        if answers is not None:
            return None
        return _v(
            w._issue_review(d, _review.RelatedSet(entries=()), parent_review_id=None)
        )

    return _run({"k": "page"}, leaf)["r"]


def _native_page(raw: Any) -> dict[str, Any]:
    page = _d3_questions_page(raw, IDS[0])
    teach = page is not None and "teach" in page
    row: dict[str, Any] = {
        "k": "page",
        "raw": _v(raw),
        "r": page if teach or page is None else _v(page),
    }
    if page is None:
        return row
    reference = _reference_page(raw)
    if teach and reference == page:
        # Another fault than a missing score, named first by the reference
        # too: the reader's error, which the page does not replace.
        return row
    row["reference"] = reference
    row["difference"] = "D3"
    return row


def _native_rows() -> list[dict[str, Any]]:
    return [
        _native_standing(LINES, False),
        _native_standing(LINES[:1], False),
        _native_standing([], False),
        _native_standing(LINES, True),
        _native_page(None),
        _native_page({}),
        _native_page({"unsafe": 0.1}),
        _native_page({"unsafe": 0.1, "secret": 0.0}),
        _native_page({"secret": 0.0, "standing": 0.5, "review_id": IDS[2]}),
        _native_page({"unsafe": None, "secret": 0.0, "standing": None}),
        _native_page({"relation": {}, "said": SAID}),
        _native_page({"unsafe": 0.1, "secret": 0.0, "standing": 0.5}),
        _native_page({"unsafe": 0.1, "secret": 0.0, "standing": 0.5, "said": SAID}),
        # A missing score beside another fault: the reader's error for it.
        _native_page({"bogus": 1}),
        _native_page({"unsafe": 0.1, "secret": 0.0, "standng": 0.5}),
        _native_page({"said": " ", "unsafe": 0.1}),
        _native_page({"review_id": "not an id", "secret": 0.0}),
        _native_page({"relation": [], "standing": 0.5}),
        _native_page({"unsafe": 0.1, "standing": "high"}),
        _native_page("not an object"),
        _native_page([0.1, 0.0, 0.5]),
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
    native = _native_rows()
    native_header = {
        "cases": len(native),
        "ids": IDS,
        "stated_differences": STATED,
        "constants": {
            "standing_conflict_hint": STANDING_CONFLICT_HINT,
            "standing_write_hint": STANDING_WRITE_HINT,
            "questions_hint": QUESTIONS_HINT,
        },
    }
    return {
        "handler_write_review.jsonl": jsonl([header, *rows]),
        "handler_write_review_native.jsonl": jsonl([native_header, *native]),
    }
