"""Fixtures: the leaves of `memory_write` the ENG-408 design carries
(``handler_write.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/handler_write.rs``. Each row calls
one leaf of `handlers.write` directly (never `memory_write`), with every
collaborator patched to the row's scripted answer, and records the whole
answer: the result or what was raised, the recorder's rows in order and
the collaborators' calls in order with their arguments.

A row's ``k`` is the leaf: ``token`` (`capture.token_of`), ``admit``
(`_admit_capture`), ``policy`` (`_check_write_policy`), ``payload``
(`_write_payload`), ``commit`` (`_commit_args`), ``hint``
(`_capture_refusal_hint`) or ``corroborate`` (`_corroborate_duplicate`).
``s`` is the script:

- ``token``: ``[batch id or null, why or null]``, what
  `capture.batch_for_token` answers; ``joined``: what `capture.joined_by`
  answers; ``harness``: the caller's harness session, or ``"no-caller"``
  for `identity.current()` answering None;
- ``origins``: what successive `_handlers.capture_origin()` calls answer,
  each null or ``{"o": [cwd, repo, branch, worktree_root, source],
  "refusal": git_refusal}``; ``follow``: what `follow_unsettled` answers;
  ``caller``: null (`_payload_caller` keeps ``"resolved"`` in the payload)
  or a text it raises as ``ValueError``; ``actor``: null or ``[client,
  client_version, model, principal, session, [[field, channel], ...]]``;
  ``claims``, ``links``: ``{"ok": answer}`` or ``{"value": text}`` for the
  two validators;
- ``policy``: ``[forbid_force, forbid_acknowledge, managed keys]``;
- ``bump``: ``{"ok": total or null}`` or ``{"raise": text}``.

A dict is ``{"dict": [[key, value], ...]}`` in its insertion order, a
tuple ``{"tuple": [item, ...]}``. ``r``
is the leaf's answer; ``{"value": text}`` a ``ValueError`` (a
`PolicyRefusal` among them) and ``{"raised": class}`` any other
exception. ``rows`` are ``[kind, fields]``, ``calls`` ``[name, args...]``.
No path, time or random value is read: every text is the row's own.
"""

from __future__ import annotations

from contextlib import ExitStack
from datetime import datetime, timezone
from types import SimpleNamespace
from typing import Any, cast
from unittest import mock

from bettermemory import _handlers
from bettermemory import capture as _capture
from bettermemory import identity
from bettermemory.credentials import CredentialMatch
from bettermemory.durability import TransientMatch
from bettermemory.handlers import write as w
from bettermemory.handlers import write_gates as wg
from bettermemory.identity import Actor
from bettermemory.models import Confidence, SimilarHit
from bettermemory.origin_model import Origin
from bettermemory.scope_match import ScopeMismatchEntry

from ._common import jsonl

SESSION = "sess_fixture"
LIMITS = {
    "allowed_scopes": [],
    "max_content_bytes": 400,
    "min_content_tokens": 3,
    "max_scopes_per_write": 3,
}
CREATED = datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone.utc)
BODY = "the build reads its fixtures from one folder"


def _v(value: Any) -> Any:
    if isinstance(value, dict):
        return {"dict": [[k, _v(x)] for k, x in value.items()]}
    if isinstance(value, tuple):
        return {"tuple": [_v(x) for x in value]}
    if isinstance(value, list):
        return [_v(x) for x in value]
    if value is None or isinstance(value, (str, bool, int, float)):
        return value
    raise TypeError(type(value).__name__)


def _value(v: Any) -> Any:
    """The inverse of `_v`, for the scripted inputs."""
    if isinstance(v, dict) and "tuple" in v:
        return tuple(_value(x) for x in v["tuple"])
    if isinstance(v, dict):
        return {_value(k): _value(x) for k, x in v["dict"]}
    if isinstance(v, list):
        return [_value(x) for x in v]
    return v


def _origin(spec: Any) -> Origin | None:
    if spec is None:
        return None
    cwd, repo, branch, root, source = spec["o"]
    o = Origin(cwd=cwd, repo=repo, branch=branch, worktree_root=root, source=source)
    o._git_refusal = spec.get("refusal")
    return o


def _origin_out(o: Any) -> Any:
    if o is None:
        return None
    return {
        "o": [o.cwd, o.repo, o.branch, o.worktree_root, o.source],
        "refusal": o.git_refusal,
    }


def _actor(spec: Any) -> Actor | None:
    if spec is None:
        return None
    c, cv, m, p, s, sources = spec
    return Actor(
        client=c,
        client_version=cv,
        model=m,
        principal=p,
        session=s,
        sources=dict(sources),
    )


def _actor_out(a: Any) -> Any:
    if a is None:
        return None
    return [
        a.client,
        a.client_version,
        a.model,
        a.principal,
        a.session,
        [[k, x] for k, x in a.sources.items()],
    ]


class _Recorder:
    def __init__(self) -> None:
        self.rows: list[Any] = []

    def record(self, kind: str, **fields: Any) -> None:
        self.rows.append([kind, _v(fields)])


class _Store:
    def __init__(self, script: dict[str, Any], calls: list[Any]) -> None:
        self.script = script
        self.calls = calls

    def record_corroboration(self, memory_id: str, *, session: str) -> Any:
        self.calls.append(["record_corroboration", memory_id, session])
        bump = self.script["bump"]
        if "raise" in bump:
            raise RuntimeError(bump["raise"])
        return (
            None if bump["ok"] is None else SimpleNamespace(corroborations=bump["ok"])
        )


def _deps(script: dict[str, Any], calls: list[Any]) -> Any:
    forbid_force, forbid_ack, managed = script.get("policy", [False, [], []])
    return SimpleNamespace(
        store=_Store(script, calls),
        recorder=_Recorder(),
        config=SimpleNamespace(
            policy=SimpleNamespace(
                forbid_force=forbid_force, forbid_acknowledge=forbid_ack
            ),
            managed_keys=frozenset(managed),
            scopes=SimpleNamespace(allowed=LIMITS["allowed_scopes"]),
            behavior=SimpleNamespace(
                max_content_bytes=LIMITS["max_content_bytes"],
                min_content_tokens=LIMITS["min_content_tokens"],
                max_scopes_per_write=LIMITS["max_scopes_per_write"],
            ),
        ),
    )


def _answer(spec: dict[str, Any]) -> Any:
    if "value" in spec:
        raise ValueError(spec["value"])
    return spec["ok"]


def _patched(stack: ExitStack, script: dict[str, Any], calls: list[Any]) -> None:
    origins = list(script.get("origins", []))

    def batch_for_token(_store: Any, token: str) -> Any:
        calls.append(["batch_for_token", token])
        batch, why = script["token"]
        return (None if batch is None else SimpleNamespace(batch=batch)), why

    def joined_by(
        _store: Any, batch: Any, *, harness_session: Any, server_session: Any
    ) -> Any:
        calls.append(["joined_by", batch.batch, harness_session, server_session])
        return script["joined"]

    def current() -> Any:
        calls.append(["current_harness_session"])
        harness = script.get("harness")
        return (
            None if harness == "no-caller" else SimpleNamespace(harness_session=harness)
        )

    def capture_origin() -> Any:
        calls.append(["capture_origin"])
        return _origin(origins.pop(0))

    def follow(origin: Any) -> bool:
        calls.append(["follow_unsettled", origin.cwd])
        return bool(script["follow"])

    def payload_caller(_deps: Any, payload: dict[str, Any]) -> Any:
        calls.append(["payload_caller"])
        if script.get("caller") is not None:
            raise ValueError(script["caller"])
        payload.setdefault("caller", "resolved")
        return payload["caller"]

    def current_actor() -> Any:
        calls.append(["current_actor"])
        return _actor(script.get("actor"))

    def claims(c: Any, *, worktree_root: Any, surface: str, refusal: Any) -> Any:
        calls.append(
            ["validate_declared_claims", list(c), worktree_root, surface, refusal]
        )
        return _answer(script["claims"])

    def supersedes(_deps: Any, ids: Any) -> Any:
        calls.append(["validate_declared_supersedes", list(ids)])
        return _value(_answer(script["links"]))

    for target, name, fn in [
        (_capture, "batch_for_token", batch_for_token),
        (_capture, "joined_by", joined_by),
        (identity, "current", current),
        (identity, "current_actor", current_actor),
        (_handlers, "capture_origin", capture_origin),
        (w, "follow_unsettled", follow),
        (w, "_payload_caller", payload_caller),
        (w, "_validate_declared_claims", claims),
        (w, "_validate_declared_supersedes", supersedes),
    ]:
        stack.enter_context(mock.patch.object(target, name, fn))


def _run(row: dict[str, Any], leaf: Any) -> dict[str, Any]:
    calls: list[Any] = []
    deps = _deps(row.get("s", {}), calls)
    with ExitStack() as stack:
        _patched(stack, row.get("s", {}), calls)
        try:
            r = leaf(deps)
        except ValueError as exc:
            r = {"value": str(exc)}
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            r = {"raised": type(exc).__name__}
    return {**row, "r": r, "rows": deps.recorder.rows, "calls": calls}


# ---------------------------------------------------------------------------
# The leaves
# ---------------------------------------------------------------------------


def _token_rows() -> list[dict[str, Any]]:
    sources = [
        "capture:0123456789abcdef",
        "capture:  0123456789abcdef \n",
        "capture:",
        "capture:   ",
        "capture:\x1c\x1d\x1e\x1fab\x0b\x0c",
        "capture:a b",
        "Capture:abc",
        " capture:abc",
        "explicit-statement",
        "capture",
        "capture:capture:x",
    ]
    return [{"k": "token", "x": s, "r": _capture.token_of(s)} for s in sources]


def _captured(batch: str) -> Any:
    return w._CaptureWrite(
        batch=cast(Any, SimpleNamespace(batch=batch)),
        harness_session="harness-1",
        server_session=SESSION,
        joined_by="stop_session",
    )


def _admit_row(
    script: dict[str, Any], token: str = "0123456789abcdef"
) -> dict[str, Any]:
    scopes = ["projects:demo", "notes"]
    row = {"k": "admit", "token": token, "scopes": scopes, "s": script}

    def leaf(deps: Any) -> Any:
        state = cast(Any, SimpleNamespace(session_id=SESSION))
        refused, captured = w._admit_capture(deps, state, token, scopes)
        if refused is not None:
            return {"refused": _v(refused)}
        assert captured is not None
        return {
            "joined": [
                captured.batch.batch,
                captured.harness_session,
                captured.server_session,
                captured.joined_by,
                captured.review,
            ]
        }

    return _run(row, leaf)


def _admit_rows() -> list[dict[str, Any]]:
    h = "harness-1"
    return [
        _admit_row({"token": [None, _capture.TOKEN_UNKNOWN], "harness": h}),
        _admit_row({"token": [None, _capture.BATCH_CLOSED], "harness": h}),
        _admit_row({"token": [None, _capture.BATCH_EXPIRED], "harness": h}),
        _admit_row({"token": [None, None], "harness": h}),
        _admit_row({"token": [None, ""], "harness": "no-caller"}),
        _admit_row({"token": [None, "capture_unheard_of"], "harness": h}),
        _admit_row({"token": ["b-1", None], "joined": None, "harness": h}),
        _admit_row({"token": ["b-1", None], "joined": None, "harness": "no-caller"}),
        _admit_row({"token": ["b-1", None], "joined": "stop_session", "harness": h}),
        _admit_row({"token": ["b-2", None], "joined": "bridge", "harness": None}),
        _admit_row(
            {"token": ["b-3", None], "joined": "bridge", "harness": "no-caller"}
        ),
        _admit_row(
            {"token": ["b-4", _capture.BATCH_CLOSED], "joined": "", "harness": h}
        ),
        _admit_row({"token": ["b-5", None], "joined": None, "harness": h}, token=""),
    ]


FLAGS = [
    "force",
    "acknowledge_transient",
    "acknowledge_scope_mismatch",
    "acknowledge_credential",
    "acknowledge_user_claim",
]


def _policy_row(on: list[str], policy: list[Any]) -> dict[str, Any]:
    row = {"k": "policy", "on": on, "s": {"policy": policy}}

    def leaf(deps: Any) -> Any:
        w._check_write_policy(deps, **{f: f in on for f in FLAGS})
        return "ok"

    return _run(row, leaf)


def _policy_rows() -> list[dict[str, Any]]:
    ack = ["credential", "transient", "scope_mismatch", "user_claim"]
    return [
        _policy_row(FLAGS, [False, [], []]),
        _policy_row([], [True, ack, []]),
        _policy_row(["force"], [True, [], []]),
        _policy_row(["force"], [True, [], ["policy.forbid_force"]]),
        _policy_row(["force"], [False, ack, []]),
        _policy_row(["acknowledge_transient"], [False, ["transient"], []]),
        _policy_row(["acknowledge_credential"], [False, ["transient"], []]),
        _policy_row(
            FLAGS,
            [
                True,
                ["user_claim", "credential", "truncation"],
                ["policy.forbid_acknowledge"],
            ],
        ),
        _policy_row(
            FLAGS[1:],
            [True, ack, ["policy.forbid_acknowledge", "policy.forbid_force"]],
        ),
        _policy_row(
            ["acknowledge_scope_mismatch", "acknowledge_user_claim"], [False, ack, []]
        ),
    ]


ORIGIN = {
    "o": ["/w/demo", "https://example.test/demo.git", "main", "/w/demo", "header"]
}
ORIGIN_MOVED = {
    "o": ["/w/elsewhere", None, None, None, "process-cwd"],
    "refusal": "fatal: detected dubious ownership",
}
ACTOR = [
    "claude-code",
    "2.0",
    None,
    None,
    "sess-a",
    [["client", "header"], ["session", "header"]],
]
LINKS = [{"dict": [["type", "supersedes"], ["ids", ["01ABC"]], ["note", None]]}]


def _payload_row(
    script: dict[str, Any],
    *,
    content: str = BODY,
    scopes: list[str] | None = None,
    confidence: str = "medium",
    source: str = "explicit-statement",
    category: str = "fact",
    captured: str | None = None,
    claims: list[str] | None = None,
    supersedes: list[str] | None = None,
) -> dict[str, Any]:
    scopes = ["projects:demo"] if scopes is None else scopes
    row = {
        "k": "payload",
        "call": [content, scopes, confidence, source, category],
        "captured": captured,
        "claims": claims,
        "supersedes": supersedes,
        "s": script,
    }

    def leaf(deps: Any) -> Any:
        payload = w._write_payload(
            deps,
            content=content,
            scopes=scopes,
            confidence=confidence,
            source=source,
            category=category,
            captured=_captured(captured) if captured is not None else None,
            claims=claims,
            supersedes=supersedes,
        )
        out: dict[str, Any] = {"keys": list(payload)}
        for key in ("content", "scopes", "confidence", "source", "category"):
            out[key] = getattr(payload[key], "value", payload[key])
        if "capture" in payload:
            c = payload["capture"]
            out["capture"] = [
                c.batch.batch,
                c.harness_session,
                c.server_session,
                c.joined_by,
            ]
        out["origin"] = _origin_out(payload["origin"])
        out["caller"] = payload.get("caller")
        out["actor"] = _actor_out(payload["actor"])
        out["claims"] = payload.get("claims")
        out["links"] = _v(payload["links"]) if "links" in payload else None
        return {"payload": out}

    return _run(row, leaf)


def _payload_rows() -> list[dict[str, Any]]:
    plain = {"origins": [None], "actor": None}
    return [
        _payload_row(plain),
        _payload_row({"origins": [ORIGIN], "follow": False, "actor": ACTOR}),
        _payload_row(
            {"origins": [ORIGIN, ORIGIN_MOVED], "follow": True, "actor": ACTOR}
        ),
        _payload_row({"origins": [ORIGIN], "follow": True, "caller": "no caller here"}),
        _payload_row(
            {"origins": [ORIGIN], "follow": False, "actor": None},
            source="capture:0123456789abcdef",
            captured="b-1",
        ),
        _payload_row(
            {"origins": [ORIGIN], "follow": False}, source="capture:0123456789abcdef"
        ),
        _payload_row(plain, captured="b-2", source="inferred", confidence="high"),
        _payload_row(plain, content="   "),
        _payload_row(plain, scopes=[]),
        _payload_row(plain, content="too short"),
        _payload_row(plain, content="word " * 90),
        _payload_row(plain, scopes=["a", "b", "c", "d"]),
        _payload_row(plain, scopes=["Bad Scope"]),
        _payload_row(plain, confidence="certain"),
        _payload_row(plain, source="hearsay"),
        _payload_row(plain, category="opinion"),
        _payload_row(plain, category="user-inference", confidence="low"),
        _payload_row(plain, claims=[]),
        _payload_row(plain, supersedes=[]),
        _payload_row(
            {**plain, "claims": {"ok": ["file_exists('a.py')"]}},
            claims=["file_exists('a.py')", "file_exists('a.py')"],
        ),
        _payload_row(
            {"origins": [ORIGIN], "follow": False, "claims": {"ok": ["c1"]}},
            claims=["c1"],
        ),
        _payload_row(
            {
                "origins": [ORIGIN, ORIGIN_MOVED],
                "follow": True,
                "claims": {"ok": ["c2"]},
            },
            claims=["c2"],
        ),
        _payload_row(
            {
                "origins": [ORIGIN],
                "follow": False,
                "claims": {"value": "claims[0] is false"},
            },
            claims=["c3"],
            supersedes=["01ABC"],
        ),
        _payload_row({**plain, "links": {"ok": LINKS}}, supersedes=["01ABC"]),
        _payload_row(
            {**plain, "links": {"value": "supersedes target 01XYZ is not active"}},
            supersedes=["01XYZ"],
        ),
        _payload_row(
            {
                "origins": [ORIGIN],
                "follow": False,
                "claims": {"ok": ["c4"]},
                "links": {"ok": LINKS},
            },
            claims=["c4"],
            supersedes=["01ABC", "01DEF"],
        ),
    ]


def _hit(hit_id: str) -> SimilarHit:
    return SimilarHit(
        id=hit_id,
        scopes=["projects:demo"],
        confidence=Confidence.HIGH,
        snippet="snippet of " + hit_id,
        similarity=0.5,
        relevance="medium",
        created=CREATED,
        updated=CREATED,
    )


HITS: dict[str, list[Any]] = {
    "transient_hits": [["right now", "is right now"], ["today", "today we"]],
    "credential_hits": [["aws_access_key", "AKIA..."], ["jwt", "eyJ..."]],
    "user_claim_hits": [["the user wants", "the user wants x"]],
    "scope_mismatch_hits": [
        ["project_name", "other", "projects:other"],
        ["project_root", "/o", "projects:o"],
    ],
    "related": ["01R1", "01R2"],
    "removed_related": ["01T1"],
}


def _commit_row(on: list[str], lists: list[str]) -> dict[str, Any]:
    row = {"k": "commit", "on": on, "lists": lists}

    def leaf(_deps: Any) -> Any:
        gc = wg.GateContext(
            payload={"content": BODY, "scopes": ["projects:demo"], "category": "fact"},
            **cast(dict[str, Any], {f: f in on for f in FLAGS}),
        )
        for name in lists:
            items = HITS[name]
            if name == "transient_hits":
                gc.transient_hits = [
                    TransientMatch(marker=m, snippet=s) for m, s in items
                ]
            elif name == "credential_hits":
                gc.credential_hits = [
                    CredentialMatch(kind=k, snippet=s) for k, s in items
                ]
            elif name == "user_claim_hits":
                gc.user_claim_hits = [
                    wg.UserClaimHit(phrase=p, sentence=s) for p, s in items
                ]
            elif name == "scope_mismatch_hits":
                gc.scope_mismatch_hits = [
                    ScopeMismatchEntry(kind=k, evidence=e, suggested_scope=s)
                    for k, e, s in items
                ]
            else:
                setattr(gc, name, [_hit(i) for i in items])
        c = w._commit_args(gc, **{f: f in on for f in FLAGS})
        return {
            "related": [h.id for h in c.related],
            "removed_related": [h.id for h in c.removed_related],
            "forced": c.forced,
            "acknowledged": c.acknowledged,
            "credentials_acknowledged": c.credentials_acknowledged,
            "user_claims_acknowledged": c.user_claims_acknowledged,
            "scope_mismatches_acknowledged": c.scope_mismatches_acknowledged,
        }

    return _run(row, leaf)


def _commit_rows() -> list[dict[str, Any]]:
    every = list(HITS)
    rows = [
        _commit_row([], []),
        _commit_row([], every),
        _commit_row(FLAGS, []),
        _commit_row(FLAGS, every),
        _commit_row(["force"], ["related", "removed_related"]),
    ]
    for flag, name in zip(FLAGS[1:], every[:4], strict=True):
        rows.append(_commit_row([flag], every))
        rows.append(_commit_row([f for f in FLAGS if f != flag], every))
        rows.append(_commit_row([flag], [name]))
    return rows


def _hint_row(response: dict[str, Any]) -> dict[str, Any]:
    row = {"k": "hint", "response": _v(response)}

    def leaf(_deps: Any) -> Any:
        w._capture_refusal_hint(response)
        return {"response": _v(response)}

    return _run(row, leaf)


def _hint_rows() -> list[dict[str, Any]]:
    rows = [
        _hint_row({"status": status, "hint": "the general hint", "matches": []})
        for status in w._CAPTURE_REFUSAL_HINTS
    ]
    rows += [
        _hint_row({"hint": "the general hint", "status": "duplicate"}),
        _hint_row({"status": "previously_removed"}),
        _hint_row({"status": "committed", "hint": "kept"}),
        _hint_row({"status": "secret_refused", "hint": "kept"}),
        _hint_row({"status": "capture_refused", "hint": "kept"}),
        _hint_row({"hint": "no status"}),
        _hint_row({"status": None, "hint": "kept"}),
        _hint_row({"status": 7, "hint": "kept"}),
        _hint_row({"status": "Duplicate", "hint": "kept"}),
        _hint_row({"status": ["duplicate"], "hint": "kept"}),
        _hint_row({"status": {"dict": "duplicate"}, "hint": "kept"}),
        _hint_row({"status": ([],), "hint": "kept"}),
        _hint_row({"status": ("x", (1, {})), "hint": "kept"}),
        _hint_row({"status": ("duplicate",), "hint": "kept"}),
        _hint_row({"status": ("x", ("y",)), "hint": "kept"}),
        _hint_row({"status": (), "hint": "kept"}),
    ]
    return rows


def _corroborate_row(
    response: dict[str, Any], event: dict[str, Any], bump: dict[str, Any]
) -> dict[str, Any]:
    row = {
        "k": "corroborate",
        "response": _v(response),
        "event": _v(event),
        "s": {"bump": bump},
    }

    def leaf(deps: Any) -> Any:
        result = wg.Reject(response=response, event_kwargs=event)
        warnings: list[str] = []

        def warn(fmt: str, *args: Any) -> None:
            warnings.append(fmt % args)

        with mock.patch.object(w.log, "warning", warn):
            state = cast(Any, SimpleNamespace(session_id=SESSION))
            w._corroborate_duplicate(deps, state, result)
        return {
            "response": _v(result.response),
            "event": _v(result.event_kwargs),
            "warning": warnings[0] if warnings else None,
        }

    return _run(row, leaf)


def _corroborate_rows() -> list[dict[str, Any]]:
    ev = {"status": "duplicate", "scopes": ["projects:demo"], "forced": False}
    one = [{"id": "01TOP", "similarity": 0.9}, {"id": "01NEXT"}]

    def dup(matches: Any) -> dict[str, Any]:
        return {"status": "duplicate", "matches": matches, "hint": "h"}

    three = {"ok": 3}
    return [
        _corroborate_row(dup(one), dict(ev), three),
        _corroborate_row(dup(one), dict(ev), {"ok": None}),
        _corroborate_row(dup(one), dict(ev), {"raise": "database is locked"}),
        _corroborate_row(dup(one), {**ev, "corroborated_id": "old"}, three),
        _corroborate_row(
            {**dup(one), "corroborations": 1, "corroboration_recorded": False},
            dict(ev),
            {"ok": 2},
        ),
        _corroborate_row(dup([]), dict(ev), three),
        _corroborate_row(dup(None), dict(ev), three),
        _corroborate_row({"status": "duplicate"}, dict(ev), three),
        _corroborate_row(dup(["01TOP"]), dict(ev), three),
        _corroborate_row(dup([{"id": ""}]), dict(ev), three),
        _corroborate_row(dup([{"id": 5}]), dict(ev), three),
        _corroborate_row(dup([{"similarity": 1.0}]), dict(ev), three),
        _corroborate_row(dup("01TOP"), dict(ev), three),
        _corroborate_row(dup(0), dict(ev), three),
        _corroborate_row(dup(7), dict(ev), three),
        _corroborate_row(dup({"a": 1}), dict(ev), three),
        _corroborate_row(dup({False: {"id": "01F"}}), dict(ev), three),
        _corroborate_row(dup({0.0: {"id": "01Z"}}), dict(ev), three),
        _corroborate_row(dup({0: {"id": "01I"}}), dict(ev), three),
        _corroborate_row(dup(0.0), dict(ev), three),
        _corroborate_row(dup({}), dict(ev), three),
        _corroborate_row(dup(({"id": "01T"},)), dict(ev), three),
        _corroborate_row(dup([{"id": "01ONLY"}]), {}, {"ok": 12}),
    ]


def generate() -> dict[str, bytes]:
    rows = [
        *_token_rows(),
        *_admit_rows(),
        *_policy_rows(),
        *_payload_rows(),
        *_commit_rows(),
        *_hint_rows(),
        *_corroborate_rows(),
    ]
    header = {
        "cases": len(rows),
        "session": SESSION,
        "limits": LIMITS,
        "hits": HITS,
        "constants": {
            "acknowledgeable": sorted(w._ACKNOWLEDGEABLE),
            "end_capture": w._END_CAPTURE,
            "token_hints": [[k, x] for k, x in w._CAPTURE_TOKEN_HINTS.items()],
            "refusal_hints": [[k, x] for k, x in w._CAPTURE_REFUSAL_HINTS.items()],
            "rules": [
                _capture.TOKEN_UNKNOWN,
                _capture.BATCH_CLOSED,
                _capture.BATCH_EXPIRED,
            ],
            "source_prefix": _capture.SOURCE_PREFIX,
        },
    }
    return {"handler_write.jsonl": jsonl([header, *rows])}
