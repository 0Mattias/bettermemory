"""Fixtures: the body and scope gates of `memory_write`
(``write_gates.jsonl``, ``write_gates_unicode.jsonl``,
``write_gates_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/write_gates.rs``. This pins it to
`handlers.write_gates`' `GateContext`, `Continue`, `Reject`,
`CredentialGate`, `ControlTokenGate` (with `_CONTROL_TOKEN_HINT`),
`TransientGate` and `ScopeMismatchGate`.

A row runs one gate's ``evaluate`` over a fresh `GateContext`:

- ``g``: the gate (``credential``, ``control``, ``transient``,
  ``scope``);
- ``body``, ``scopes``: the payload's ``content`` and ``scopes`` (the
  category is ``"fact"``, or the row's ``cat``);
- ``on``: the flags set True (``force`` and the four acknowledge flags);
- ``pre``: lists set on the context before the gate runs, by field:
  ``credential_hits`` ``[[kind, snippet], ...]``, ``transient_hits``
  ``[[marker, snippet], ...]``, ``scope_mismatch_hits`` ``[[kind,
  evidence, suggested_scope], ...]``, ``user_claim_hits`` ``[[phrase,
  sentence], ...]``;
- ``r``: ``"continue"``, ``{"response": value, "event": [[key, value],
  ...]}`` for a `Reject`, or ``{"raise": class name}``;
- ``ctx``: the context's lists afterwards, in the ``pre`` encoding, with
  ``related`` and ``removed_related`` (their lengths) and
  ``active_snapshot`` (null).

A value is a text, a bool, a list, or ``{"dict": [[key, value], ...]}``
in the dict's insertion order. A text holding a surrogate or two
backslashes in a row is ``{"cps": [...]}``. A body the credential
detector takes for a secret is ``{"pieces": [...]}`` of eight code points
each (`_body`), so no golden line holds a whole key shape.

The ``scope`` rows (``write_gates_posix.jsonl``) read the store through
`gen_scope_match_detect`'s recording store and run in `gen_scope_match`'s
world (``$HOME`` the row's ``home``, `_home_ignores_case` the table of
the row's ``folds``); they add ``store`` (``groups``, ``records``,
``mark``), ``home``, ``folds``, ``log`` (the store's calls) and
``probes`` (sorted). They fold separators by ``os.sep`` and read the
home through the host's ``Path``, so the file is POSIX only, and every
form it holds is one ``scope_match_detect_posix.jsonl`` pins. The body
gates read no path: ``write_gates.jsonl`` holds ASCII bodies and is
ungated; ``write_gates_unicode.jsonl`` holds bodies past ASCII, whose
detectors read `\\w`, `\\s` and `\\b` past ASCII, so it is gated on the
Unicode data.
"""

from __future__ import annotations

from contextlib import ExitStack
from datetime import datetime, timezone
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import capture as _capture
from bettermemory._response import ResponseBuilder
from bettermemory.credentials import CredentialMatch, find_credential_markers
from bettermemory.durability import TransientMatch
from bettermemory.handlers import write_gates as wg
from bettermemory.models import Category, Confidence, SimilarHit, Source
from bettermemory.scope_match import ScopeMismatchEntry

from ._common import jsonl
from .gen_scope_match import HOME, _call, _h, _s
from .gen_scope_match_detect import _records_out, _Store

GATES = {
    "credential": wg.CredentialGate,
    "control": wg.ControlTokenGate,
    "transient": wg.TransientGate,
    "scope": wg.ScopeMismatchGate,
}
FLAGS = [
    "force",
    "acknowledge_transient",
    "acknowledge_scope_mismatch",
    "acknowledge_credential",
    "acknowledge_user_claim",
]
ACK_ALL = FLAGS


def _v(value: Any) -> Any:
    if isinstance(value, str):
        return _s(value)
    if isinstance(value, (bool, int, float)):
        return value
    if isinstance(value, (list, tuple)):
        return [_v(x) for x in value]
    if isinstance(value, dict):
        return {"dict": [[_s(k), _v(x)] for k, x in value.items()]}
    raise TypeError(type(value).__name__)


def _pre_objects(pre: dict[str, list[list[str]]]) -> dict[str, list[Any]]:
    out: dict[str, list[Any]] = {}
    for name, items in pre.items():
        if name == "credential_hits":
            out[name] = [CredentialMatch(kind=k, snippet=s) for k, s in items]
        elif name == "transient_hits":
            out[name] = [TransientMatch(marker=m, snippet=s) for m, s in items]
        elif name == "scope_mismatch_hits":
            out[name] = [
                ScopeMismatchEntry(kind=k, evidence=e, suggested_scope=s)
                for k, e, s in items
            ]
        elif name in ("related", "removed_related"):
            out[name] = [_hit(spec) for spec in items]
        else:
            out[name] = [wg.UserClaimHit(phrase=p, sentence=s) for p, s in items]
    return out


def _ctx(gc: Any) -> dict[str, Any]:
    return {
        "credential_hits": [[h.kind, _s(h.snippet)] for h in gc.credential_hits],
        "transient_hits": [[_s(h.marker), _s(h.snippet)] for h in gc.transient_hits],
        "scope_mismatch_hits": [
            [m.kind, _s(m.evidence), _s(m.suggested_scope)]
            for m in gc.scope_mismatch_hits
        ],
        "user_claim_hits": [[_s(h.phrase), _s(h.sentence)] for h in gc.user_claim_hits],
        "related": len(gc.related),
        "removed_related": len(gc.removed_related),
        "active_snapshot": gc.active_snapshot,
    }


def _result(got: Any) -> Any:
    if isinstance(got, wg.Continue):
        return "continue"
    if isinstance(got, wg.Reject):
        return {
            "response": _v(got.response),
            "event": [[k, _v(x)] for k, x in got.event_kwargs.items()],
        }
    return got  # the class raised, as `_call` records it


def _context(
    body: str,
    scopes: list[str],
    on: list[str],
    pre: dict[str, Any],
    category: Any = "fact",
) -> Any:
    gc = wg.GateContext(
        payload={"content": body, "scopes": list(scopes), "category": category},
        force="force" in on,
        acknowledge_transient="acknowledge_transient" in on,
        acknowledge_scope_mismatch="acknowledge_scope_mismatch" in on,
        acknowledge_credential="acknowledge_credential" in on,
        acknowledge_user_claim="acknowledge_user_claim" in on,
    )
    for name, objs in _pre_objects(pre).items():
        setattr(gc, name, objs)
    return gc


def _p(*pieces: str) -> str:
    return "".join(pieces)


#: The length of each piece a body holding a credential is written in.
PIECE = 8


def _body(text: str) -> Any:
    """A body: as `_s` writes it, or ``{"pieces": [...]}`` of `PIECE` code
    points each where the detectors take it for a credential, so the golden
    line holds no whole key shape."""
    if find_credential_markers(text):
        return {"pieces": [text[i : i + PIECE] for i in range(0, len(text), PIECE)]}
    return _s(text)


def _head(
    g: str, body: str, scopes: list[str], on: list[str], pre: dict[str, Any]
) -> dict[str, Any]:
    return {
        "g": g,
        "body": _body(body),
        "scopes": [_s(x) for x in scopes],
        "on": on,
        "pre": {k: [[_s(x) for x in item] for item in v] for k, v in pre.items()},
    }


def _body_row(
    g: str,
    body: str,
    scopes: list[str] | None = None,
    on: list[str] | None = None,
    pre: dict[str, Any] | None = None,
    category: str = "fact",
) -> dict[str, Any]:
    scopes = ["projects:demo"] if scopes is None else scopes
    on = on or []
    pre = pre or {}
    gc = _context(body, scopes, on, pre, category)
    deps = SimpleNamespace(
        store=None, config=None, responses=ResponseBuilder(stale_after_days=90)
    )
    got = GATES[g]().evaluate(deps, gc)
    head = _head(g, body, scopes, on, pre)
    if category != "fact":
        head["cat"] = category
    return {**head, "r": _result(got), "ctx": _ctx(gc)}


def _scope_row(
    body: str,
    scopes: list[str],
    store: dict[str, Any],
    on: list[str] | None = None,
    pre: dict[str, Any] | None = None,
    home: str | None = HOME,
    folds: list[str] | None = None,
) -> dict[str, Any]:
    on = on or []
    pre = pre or {}
    folds = folds or []
    groups = store.get("groups")
    records = store.get("records", [])
    mark = store.get("mark", False)
    recording = _Store(groups, records, mark)
    deps = SimpleNamespace(
        store=recording, config=None, responses=ResponseBuilder(stale_after_days=90)
    )
    gc = _context(body, scopes, on, pre)
    got, probes = _call(home, folds, lambda: wg.ScopeMismatchGate().evaluate(deps, gc))
    return {
        **_head("scope", body, scopes, on, pre),
        "store": {
            "groups": None
            if groups is None
            else [[[_s(x) for x in s], _s(c), n] for s, c, n in groups],
            "records": _records_out(records),
            "mark": mark,
        },
        "home": _h(home),
        "folds": [_s(f) for f in folds],
        "r": _result(got),
        "ctx": _ctx(gc),
        "log": recording.log,
        "probes": [_s(p) for p in sorted(probes)],
    }


# -- the body gates, ASCII ------------------------------------------------------

# Key shapes are spelled in pieces, so that no line of this file or of
# the golden files holds a whole one (`gen_credentials_prefixed._s`).
AWS = _p("AKIAZ7Q2XKLM", "4PRT9WVB")
AWS2 = _p("AKIAQ2Z7XKLM", "4PRT9WVC")
GHP = _p("ghp_a1B2c3D4", "e5F6g7H8i9J0", "k1L2m3N4o5P6", "q7R8")
JWT = _p(
    "eyJhbGciOiJI", "UzI1NiJ9.eyJ", "zdWIiOiIxMjM", "0NTY3ODkwIn0", ".dozjgNryP4J",
    "3jVmNHl0w5N_", "XgL0n3I9PlFU", "P0THsR8U",
)  # fmt: skip
PEM = _p(
    "-----BEGIN R", "SA PRIVATE K", "EY-----\nMIIE", "pAIBAAKCAQEA", "\n-----END R",
    "SA PRIVATE K", "EY-----",
)  # fmt: skip
SECRET = _p("Zq8vR2mK", "9pL4xWt")
PRE_CRED = {"credential_hits": [["jwt", "old [redacted:jwt]"]]}
PRE_TRANSIENT = {"transient_hits": [["today", "old today"]]}
PRE_SCOPE = {"scope_mismatch_hits": [["project_name", "old foo", "projects:foo"]]}
PRE_CLAIM = {"user_claim_hits": [["prefers", "the user prefers tabs"]]}
PRE_ALL = {**PRE_CRED, **PRE_TRANSIENT, **PRE_SCOPE, **PRE_CLAIM}


def _credential_rows() -> list[dict[str, Any]]:
    c = "credential"
    return [
        _body_row(c, "the deploy uses an AWS key, stored in the vault"),
        _body_row(c, ""),
        _body_row(c, "key " + AWS + " here"),
        _body_row(c, "key " + AWS + " and " + AWS2),
        _body_row(c, GHP + " then " + JWT + " then " + AWS, scopes=["global", "x"]),
        _body_row(c, 'password = "' + SECRET + '"'),
        _body_row(c, 'password = "changeme"'),
        _body_row(c, "api_key: " + SECRET + "Q7 and " + AWS),
        _body_row(c, "postgres://admin:" + SECRET + "@db.internal/x"),
        _body_row(c, PEM),
        _body_row(c, "key " + AWS, scopes=[]),
        # The flag passes; the hits are stored either way.
        _body_row(c, "key " + AWS, on=["acknowledge_credential"]),
        # No other flag passes it.
        _body_row(
            c, "key " + AWS, on=[f for f in FLAGS if f != "acknowledge_credential"]
        ),
        # The gate sets its own list, whatever it held, and no other.
        _body_row(c, "plain words", pre=PRE_ALL),
        _body_row(c, "key " + AWS, pre=PRE_ALL),
        _body_row(c, "key " + AWS, on=ACK_ALL, pre=PRE_ALL),
    ]


def _control_rows() -> list[dict[str, Any]]:
    k = "control"
    return [
        _body_row(k, "the chat template uses im_start as a delimiter"),
        _body_row(k, ""),
        _body_row(k, "<|im_start|>system"),
        _body_row(k, "[INST] hi [/INST]"),
        _body_row(k, "<|im_start|> <|endoftext|> <|im_end|> <|im_start|>"),
        # Three families interleaved: each kind once, in first-seen order.
        _body_row(k, "<|im_start|> <|endoftext|> <|im_end|> [INST] <|im_start|>"),
        _body_row(k, "Human: hi\n\nAssistant: yo", scopes=["global"]),
        _body_row(k, "> Human: quoted"),
        # No flag passes it, and it stores nothing on the context.
        _body_row(k, "<|im_start|>", on=ACK_ALL),
        _body_row(k, "<|im_start|>", pre=PRE_ALL),
        _body_row(k, "plain words", pre=PRE_ALL),
        # A secret beside a token: this gate reads tokens alone.
        _body_row(k, "key " + AWS + " <|endoftext|>"),
    ]


def _transient_rows() -> list[dict[str, Any]]:
    t = "transient"
    return [
        _body_row(t, "the parser keeps a stack of open brackets"),
        _body_row(t, ""),
        _body_row(t, "the build is currently red"),
        _body_row(t, "the build is currently red and right now tests fail"),
        _body_row(t, "as of 2024-03-01 we use x"),
        _body_row(t, 'see "currently" in quotes'),
        _body_row(t, "Currently Smith wrote it"),
        _body_row(t, "the new parser replaces the old one"),
        _body_row(t, "temporarily disabled yesterday", scopes=[]),
        # A key:<name> slot is where work in progress goes.
        _body_row(t, "the build is currently red", scopes=["tools", "key:build"]),
        _body_row(t, "the build is currently red", scopes=["monkey:x", "keys"]),
        _body_row(
            t, "the build is currently red", scopes=["key:build"], category="hunch"
        ),
        _body_row(
            t, "the build is currently red", scopes=["key:build"], category="ambient"
        ),
        _body_row(t, "the build is currently red", on=["acknowledge_transient"]),
        _body_row(
            t,
            "the build is currently red",
            on=[f for f in FLAGS if f != "acknowledge_transient"],
        ),
        _body_row(t, "plain words", pre=PRE_ALL),
        _body_row(t, "the build is currently red", pre=PRE_ALL),
        _body_row(t, "the build is currently red", on=ACK_ALL, pre=PRE_ALL),
        # A secret beside a marker: this gate reads markers alone.
        _body_row(t, "key " + AWS + " is currently live"),
    ]


def generate() -> dict[str, bytes]:
    rows = [*_credential_rows(), *_control_rows(), *_transient_rows()]
    header = {
        "cases": len(rows),
        "hints": {
            "credential": _hint(wg.CredentialGate, "key " + AWS),
            "control": wg._CONTROL_TOKEN_HINT,
            "transient": _hint(wg.TransientGate, "currently red"),
        },
    }
    return {"write_gates.jsonl": jsonl([header, *rows])}


def _hint(gate: Any, body: str) -> str:
    gc = _context(body, [], [], {})
    deps = SimpleNamespace(responses=ResponseBuilder(stale_after_days=90))
    got = gate().evaluate(deps, gc)
    return str(got.response["hint"])


# -- the body gates past ASCII -------------------------------------------------


def generate_unicode() -> dict[str, bytes]:
    rows = [
        _body_row("credential", "café key " + AWS + " ünï"),
        _body_row("credential", '€ password="' + SECRET + '"'),
        _body_row("credential", "été à la plage"),
        _body_row("control", "café <|im_start|> — [INST]"),
        _body_row("control", "été\n\nHuman: salut"),
        _body_row("control", "＜|im_start|＞ fullwidth"),
        _body_row("transient", "café is currently closed — right now"),
        _body_row("transient", "“currently” in curly quotes"),
        _body_row("transient", "été currently", on=["acknowledge_transient"]),
        _body_row("transient", "naïve über plan"),
    ]
    header = {"cases": len(rows)}
    return {"write_gates_unicode.jsonl": jsonl([header, *rows])}


# -- the scope gate, POSIX -----------------------------------------------------

P = "projects:"
FOO = P + "foo"
BAR = P + "bar"
H = HOME
GROUPS = {"groups": [[[FOO], "/w/foo", 2], [[BAR], "/w/bar", 1]]}
SVC = P + "svc"
CHILD = P + "child"
NESTED = {"groups": [[[CHILD], "/w/foo/child", 1], [[FOO], "/w/foo", 1]]}
FIVE = [P + n for n in ("aaa", "bbb", "ccc", "ddd", "eee", "fff")]


def generate_posix() -> dict[str, bytes]:
    rows = [
        # No mismatch: passes, and leaves the context as it was.
        _scope_row("see foo here", [FOO], GROUPS),
        _scope_row("see foo here", [FOO], GROUPS, pre=PRE_ALL),
        # Acknowledged with no mismatch: passes before the flag is read,
        # and the held matches stay.
        _scope_row(
            "see foo here",
            [FOO],
            GROUPS,
            on=["acknowledge_scope_mismatch"],
            pre=PRE_ALL,
        ),
        # The store is read before the body: an empty body still reads it.
        _scope_row("", [BAR], GROUPS),
        # A name and a root cited outside the declared scopes.
        _scope_row("see foo here", [BAR], GROUPS),
        # Under a key the same scopes are another slot.
        _scope_row("see foo here", [BAR, "key:status"], GROUPS),
        _scope_row(
            "see /w/service/x here", [BAR], {"groups": [[[SVC], "/w/service", 1]]}
        ),
        _scope_row("see foo at /w/bar/x", [], GROUPS),
        _scope_row("FOO and bar", [P + "zed"], GROUPS),
        # Acknowledged: passes and stores the matches, over what it held.
        _scope_row(
            "see foo at /w/bar/x", [], GROUPS, on=["acknowledge_scope_mismatch"]
        ),
        _scope_row(
            "see foo at /w/bar/x",
            [],
            GROUPS,
            on=["acknowledge_scope_mismatch"],
            pre=PRE_ALL,
        ),
        # No other flag passes it.
        _scope_row(
            "see foo here",
            [BAR],
            GROUPS,
            on=[f for f in FLAGS if f != "acknowledge_scope_mismatch"],
            pre=PRE_ALL,
        ),
        # The memo keeps the answer while the digest is current.
        _scope_row("see foo here", [BAR], {**GROUPS, "mark": True}),
        # No digest: the records are scanned.
        _scope_row(
            "see foo at /w/foo/x",
            [BAR],
            {"groups": None, "records": [[[FOO], "/w/foo"], [[BAR], None], [[BAR]]]},
        ),
        _scope_row("see foo", [], {"groups": None, "records": []}),
        # The cap: five matches, pass 2 not run.
        _scope_row(
            "aaa bbb ccc ddd eee fff and /w/foo/x",
            [],
            {"groups": [[FIVE, "", 1], [[FOO], "/w/foo", 1]]},
        ),
        # A re-cased root counts only where the root's volume folds case.
        _scope_row("/W/FOO/child/x", [CHILD], NESTED),
        _scope_row("/W/FOO/child/x", [CHILD], NESTED, folds=["/w/foo/child"]),
        # A root under the home is cited by its alias.
        _scope_row("see ~/service/x", [BAR], {"groups": [[[SVC], H + "/service", 1]]}),
        _scope_row(
            "see " + H + "/service/x", [BAR], {"groups": [[[SVC], H + "/service", 1]]}
        ),
        # An unknown home raises out of the store's read (`_roots_of` reads
        # it first), from the digest or the records; the context keeps what
        # it held.
        _scope_row("see foo here", [BAR], GROUPS, home=None, pre=PRE_ALL),
        _scope_row("see foo", [FOO], {"groups": [[[FOO], "", 1]]}, home=None),
        _scope_row(
            "see /w/foo/x",
            [FOO],
            {"groups": None, "records": [[[FOO], "/w/foo"]]},
            home=None,
        ),
    ]
    header = {"cases": len(rows), "home": HOME, "hint": _scope_hint()}
    return {"write_gates_posix.jsonl": jsonl([header, *rows])}


def _scope_hint() -> str:
    row = _scope_row("see foo here", [BAR], GROUPS)
    return str(dict(row["r"]["response"]["dict"])["hint"])


# -- the chain: the dedup and capture gates, the user-claim gate, the order ----

CREATED = datetime(2024, 3, 1, 12, 0, tzinfo=timezone.utc)
REMOVED_AT = datetime(2024, 4, 1, 9, 30, tzinfo=timezone.utc)


def _hit(spec: list[str]) -> SimilarHit:
    """A recorded `SimilarHit` from ``[id, relevance, similarity]`` (texts):
    the scopes, confidence, snippet and times follow from the id by one
    rule, and a ``-removed`` relevance carries the tombstone's time and
    reason."""
    hit_id, relevance, similarity = spec
    removed = relevance.endswith("-removed")
    return SimilarHit(
        id=hit_id,
        scopes=["projects:demo"],
        confidence=Confidence.HIGH,
        snippet="snippet of " + hit_id,
        similarity=float(similarity),
        relevance=relevance,
        created=CREATED,
        updated=CREATED,
        removed_at=REMOVED_AT if removed else None,
        removed_reason="obsolete " + hit_id if removed else None,
    )


def _ids(hits: list[Any]) -> list[str]:
    return [_s(h.id) for h in hits]


def _chain_ctx(gc: Any) -> dict[str, Any]:
    """`_ctx`, with the related lists' ids in order in place of their
    lengths."""
    return {
        **_ctx(gc),
        "related": _ids(gc.related),
        "removed_related": _ids(gc.removed_related),
    }


def _answer(log: list[str], name: str, recorded: Any) -> Any:
    """A patched dependency: logs its name and answers its recorded hits,
    or raises the recorded class."""

    def call(*_args: Any) -> Any:
        log.append(name)
        if isinstance(recorded, dict):
            raise {"KeyError": KeyError, "TypeError": TypeError}[recorded["raise"]](
                "recorded"
            )
        if name == "undone":
            return frozenset(recorded)
        return [_hit(spec) for spec in recorded]

    return call


CHAIN_GATES = {
    "user": wg.UserClaimGate,
    "active": wg.DedupActiveGate,
    "tomb": wg.DedupTombstoneGate,
    "rules": wg.CaptureRulesGate,
    "undone": wg.PreviouslyUndoneGate,
}


def _chain_row(
    g: str,
    body: str,
    *,
    cat: str = "fact",
    batch: str | None = None,
    similar: Any = (),
    tombs: Any = (),
    undone: tuple[str, ...] = (),
    held: str | None = None,
    scopes: list[str] | None = None,
    on: list[str] | None = None,
    pre: dict[str, Any] | None = None,
    store: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """One gate's ``evaluate`` (``g`` a gate of `CHAIN_GATES`) or
    `apply_write_gates` with the default chain (``g`` ``"chain"``) over a
    context and a ToolHandlers-shaped double: the dedup reads and
    `capture.undone_hashes` answer recorded values, and the store is
    `gen_scope_match_detect`'s recording store, sharing their log.
    ``undone`` holds bodies; the row records their hashes. ``held`` is the
    text of the first match, which the refusal of a repeat compares; a store
    without it answers no record."""
    scopes = ["projects:demo"] if scopes is None else scopes
    on = on or []
    pre = pre or {}
    hashes = sorted(_capture.body_hash(b) for b in undone)
    deps_in: dict[str, Any] = {
        "similar": similar if isinstance(similar, dict) else list(similar),
        "tombs": tombs if isinstance(tombs, dict) else list(tombs),
        "undone": hashes,
    }
    if held is not None:
        deps_in["held"] = held
    store = store or {"groups": []}
    recording = _Store(store.get("groups"), store.get("records", []), False)
    known = [] if held is None else [SimpleNamespace(body=held, source=Source.EXPLICIT)]
    vars(recording)["get_many"] = lambda _ids: known
    # No memory of these cases has a last day.
    vars(recording)["ends_of"] = lambda _ids: {}
    deps = SimpleNamespace(
        store=recording, config=None, responses=ResponseBuilder(stale_after_days=90)
    )
    gc = _context(body, scopes, on, pre, Category(cat))
    if batch is not None:
        gc.capture = SimpleNamespace(batch=batch)

    def run() -> Any:
        if g == "chain":
            got = wg.apply_write_gates(deps, gc)
            return "none" if got is None else _result(got)
        return _result(CHAIN_GATES[g]().evaluate(deps, gc))

    with ExitStack() as stack:
        for target, attr, name, recorded in (
            (wg, "find_similar_in", "similar", deps_in["similar"]),
            (wg, "find_similar_tombstones_in", "tombs", deps_in["tombs"]),
            (_capture, "undone_hashes", "undone", hashes),
        ):
            fake = _answer(recording.log, name, recorded)
            stack.enter_context(mock.patch.object(target, attr, fake))
        got, probes = _call(HOME, [], run)
    row = {
        "k": g,
        **{k: v for k, v in _head(g, body, scopes, on, pre).items() if k != "g"},
        "cat": cat,
        "batch": batch,
        "deps": deps_in,
        "r": got,
        "ctx": _chain_ctx(gc),
        "log": recording.log,
    }
    if "groups" in recording.log:
        row["store"] = {
            "groups": [[[_s(x) for x in s], _s(c), n] for s, c, n in store["groups"]],
            "records": [],
            "mark": False,
        }
        row["home"] = _h(HOME)
        row["folds"] = []
        row["probes"] = [_s(p) for p in sorted(probes)]
    else:
        assert not probes, (body, probes)
    return row


def _h_(i: int, relevance: str, similarity: str = "0.8") -> list[str]:
    return [f"01J{i:023d}", relevance, similarity]


HIGH = [_h_(i, "high", "0.9") for i in range(1, 8)]
MED = [_h_(i, "medium", "0.5") for i in range(11, 14)]
HIGH_RM = [_h_(i, "high-removed", "0.95") for i in range(21, 27)]
MED_RM = [_h_(i, "medium-removed", "0.4") for i in range(31, 33)]
PRE_REL = {
    "related": [_h_(91, "medium", "0.45")],
    "removed_related": [_h_(92, "medium-removed", "0.3")],
}
CLAIM = "The user prefers tabs."
CLAIM2 = "User prefers tabs over spaces. The user wants short answers."
RULES = "The deploy ran last week and TODO: check it, there are 12 open issues"
TODO = "TODO: fix the parser"
PLAIN = "The user's repo uses make."
CLEAN = "the parser keeps a stack of open brackets"
SAME_WORDS = "The Parser keeps a\n stack of open brackets.\n"
TRANSIENT = "the build is currently red"
B = "batch-1"


def _user_rows() -> list[dict[str, Any]]:
    u = "user"
    return [
        _chain_row(u, CLAIM),
        _chain_row(u, CLAIM2, scopes=["projects:a", "projects:a", "global"]),
        _chain_row(u, CLAIM, cat="ambient"),
        # `user-inference` passes before the detector and keeps the list.
        _chain_row(u, CLAIM, cat="user-inference", pre=PRE_CLAIM),
        _chain_row(u, CLAIM, on=["acknowledge_user_claim"], pre=PRE_CLAIM),
        _chain_row(u, CLEAN, pre=PRE_CLAIM),
        _chain_row(u, ""),
        _chain_row(u, CLAIM, on=[f for f in FLAGS if f != "acknowledge_user_claim"]),
        _chain_row(u, '"The user prefers tabs" is a quote.'),
    ]


def _dedup_rows() -> list[dict[str, Any]]:
    a, t = "active", "tomb"
    return [
        _chain_row(a, CLEAN),
        _chain_row(a, CLEAN, pre=PRE_REL),
        _chain_row(a, CLEAN, similar=HIGH[:1]),
        # The same words, but for case, line breaks and the last full stop.
        _chain_row(a, CLEAN, similar=HIGH[:1], held=SAME_WORDS),
        _chain_row(a, CLEAN, similar=HIGH[:1], held="the parser keeps a queue"),
        _chain_row(a, CLEAN, similar=[MED[0], HIGH[0], MED[1], HIGH[1]], pre=PRE_REL),
        _chain_row(a, CLEAN, similar=MED, pre=PRE_REL),
        # Five shown, the rest counted; the event names every one.
        _chain_row(a, CLEAN, similar=HIGH),
        _chain_row(a, CLEAN, similar=HIGH[:5]),
        _chain_row(a, CLEAN, similar=HIGH[:6], scopes=[]),
        # `force` skips the read itself, and the list stays.
        _chain_row(a, CLEAN, similar=HIGH, on=["force"], pre=PRE_REL),
        _chain_row(a, CLEAN, similar=HIGH, on=[f for f in FLAGS if f != "force"]),
        # Tombstone relevances are neither `high` nor `medium` here.
        _chain_row(a, CLEAN, similar=HIGH_RM[:1] + MED_RM, pre=PRE_REL),
        _chain_row(a, "", similar=MED[:1]),
        _chain_row(a, CLEAN, similar={"raise": "KeyError"}, pre=PRE_REL),
        _chain_row(a, CLEAN, similar={"raise": "TypeError"}),
        _chain_row(t, CLEAN),
        _chain_row(t, CLEAN, tombs=HIGH_RM[:1]),
        _chain_row(t, CLEAN, tombs=[MED_RM[0], HIGH_RM[0], MED_RM[1]], pre=PRE_REL),
        _chain_row(t, CLEAN, tombs=MED_RM, pre=PRE_REL),
        _chain_row(t, CLEAN, tombs=HIGH_RM),
        _chain_row(t, CLEAN, tombs=HIGH_RM, on=["force"], pre=PRE_REL),
        _chain_row(t, CLEAN, tombs=HIGH_RM[:2], on=[f for f in FLAGS if f != "force"]),
        _chain_row(t, CLEAN, tombs=HIGH[:1] + MED, pre=PRE_REL),
        _chain_row(t, CLEAN, tombs={"raise": "KeyError"}),
    ]


def _capture_rows() -> list[dict[str, Any]]:
    r, d = "rules", "undone"
    return [
        _chain_row(r, RULES),
        _chain_row(r, RULES, batch=B),
        _chain_row(r, TODO, batch=B),
        _chain_row(r, PLAIN, batch="b-2", scopes=["global"]),
        _chain_row(r, CLEAN, batch=B),
        _chain_row(r, "", batch=B),
        # No flag passes a capture rule.
        _chain_row(r, TODO, batch=B, on=ACK_ALL, pre=PRE_ALL),
        _chain_row(r, '"TODO: fix the parser" was quoted', batch=B),
        # The undone set is read only for a capture, after the hash.
        _chain_row(d, CLEAN, undone=(CLEAN,)),
        _chain_row(d, CLEAN, batch=B),
        _chain_row(d, CLEAN, batch=B, undone=(TRANSIENT,)),
        _chain_row(d, CLEAN, batch=B, undone=(CLEAN, TRANSIENT)),
        # Case and whitespace are normalised before the hash.
        _chain_row(
            d,
            "  The PARSER\tkeeps a\n\nstack of open BRACKETS ",
            batch=B,
            undone=(CLEAN,),
        ),
        _chain_row(
            d, "the parser keeps a stack of open brackets.", batch=B, undone=(CLEAN,)
        ),
        _chain_row(d, "", batch=B, undone=("",)),
        _chain_row(d, " \x1c\x1f ", batch=B, undone=("",)),
        _chain_row(d, CLEAN, batch=B, undone=(CLEAN,), on=ACK_ALL, pre=PRE_ALL),
        # A lone surrogate fails the encode before the set is read.
        _chain_row(d, "body \udc80 here", batch=B, undone=(CLEAN,)),
    ]


def _order_rows() -> list[dict[str, Any]]:
    c = "chain"
    token = " <|im_start|>"
    secret = " key " + AWS
    return [
        # Each pair of neighbours, the first one heard.
        _chain_row(c, TODO + token + secret, batch=B),
        _chain_row(c, TODO + token, batch=B),
        _chain_row(c, TODO + " " + CLAIM, batch=B, undone=(TODO + " " + CLAIM,)),
        _chain_row(c, TRANSIENT, batch=B, undone=(TRANSIENT,)),
        _chain_row(c, TRANSIENT + ". " + CLAIM),
        # Without a batch the capture gates pass.
        _chain_row(c, TODO + " " + TRANSIENT, undone=(TODO + " " + TRANSIENT,)),
        _chain_row(c, TRANSIENT + ". " + CLAIM, on=["acknowledge_transient"]),
        # A surrogate body reaches the hash on a capture only.
        _chain_row(c, "body \udc80 here", batch=B),
    ]


def generate_chain() -> dict[str, bytes]:
    rows = [
        *_user_rows(),
        *_dedup_rows(),
        *_capture_rows(),
        *_order_rows(),
        *(_hash_row(b) for b in HASHED),
    ]
    # No row of this file reaches the scope gate's store read, which reads
    # the home and folds separators (`write_gates_chain_posix.jsonl`).
    assert not [row for row in rows if "store" in row]
    header = {
        "cases": len(rows),
        "hints": {
            "duplicate": _chain_hint(_chain_row("active", CLEAN, similar=HIGH[:1])),
            "previously_removed": _chain_hint(
                _chain_row("tomb", CLEAN, tombs=HIGH_RM[:1])
            ),
            "capture_rule": _chain_hint(_chain_row("rules", TODO, batch=B)),
            "previously_undone": _chain_hint(
                _chain_row("undone", CLEAN, batch=B, undone=(CLEAN,))
            ),
        },
    }
    return {"write_gates_chain.jsonl": jsonl([header, *rows])}


HASHED = [
    "",
    "a",
    "A",
    "  A  b\tC\n",
    "\x1c x \x1f y\x0b\x0c\r",
    "ABC def GHI",
    "x\udc80",
    # Past ASCII: casefold's `ss` for U+00DF and the medial sigma for a
    # final capital sigma (str.lower keeps U+00DF and ends in U+03C2), and
    # str.split's Unicode whitespace (U+00A0, U+3000, U+2028). Every one
    # predates Unicode 14, so every release from 3.11 answers it alike.
    "Stra\u00dfe",
    "\u03a3\u0391\u03a3",
    "a\u00a0b\u3000c\u2028d",
]


def _hash_row(body: str) -> dict[str, Any]:
    try:
        r: Any = _capture.body_hash(body)
    except UnicodeEncodeError as exc:
        r = {"raise": type(exc).__name__}
    return {"k": "hash", "body": _s(body), "r": r}


def _chain_hint(row: dict[str, Any]) -> str:
    return str(dict(row["r"]["response"]["dict"])["hint"])


def generate_chain_posix() -> dict[str, bytes]:
    c = "chain"
    groups = {"groups": [[[FOO], "/w/foo", 2], [[BAR], "/w/bar", 1]]}
    cites = "see foo here. "
    rows = [
        # User claim before scope mismatch, scope mismatch before dedup,
        # active dedup before the tombstones.
        _chain_row(c, cites + CLAIM, scopes=[BAR], store=groups, similar=HIGH[:1]),
        _chain_row(
            c,
            cites + CLAIM,
            scopes=[BAR],
            store=groups,
            similar=HIGH[:1],
            on=["acknowledge_user_claim"],
        ),
        _chain_row(
            c,
            cites + CLEAN,
            scopes=[BAR],
            store=groups,
            similar=HIGH[:1],
            tombs=HIGH_RM[:1],
            on=["acknowledge_scope_mismatch"],
        ),
        _chain_row(
            c, CLEAN, scopes=[FOO], store=groups, similar=MED, tombs=HIGH_RM[:2]
        ),
        # Every gate passes: the related lists are what the commit reads.
        _chain_row(
            c,
            CLEAN,
            scopes=[FOO],
            store=groups,
            similar=MED + HIGH_RM[:1],
            tombs=MED_RM,
            batch=B,
            undone=(TRANSIENT,),
        ),
        _chain_row(c, CLEAN, scopes=[FOO], store=groups, pre=PRE_REL),
        # `force` passes both dedup gates unread, and nothing else.
        _chain_row(
            c,
            CLEAN,
            scopes=[FOO],
            store=groups,
            similar=HIGH,
            tombs=HIGH_RM,
            on=["force"],
            pre=PRE_REL,
        ),
        _chain_row(
            c, cites + CLEAN, scopes=[BAR], store=groups, similar=HIGH, on=["force"]
        ),
        _chain_row(
            c,
            CLEAN,
            scopes=[FOO],
            store=groups,
            similar=MED,
            tombs={"raise": "KeyError"},
            pre=PRE_REL,
        ),
        # `user-inference` passes the claim gate; a dedup error stops the
        # chain.
        _chain_row(
            c,
            CLAIM,
            cat="user-inference",
            scopes=[FOO],
            store=groups,
            similar={"raise": "KeyError"},
            batch=B,
            on=["acknowledge_transient"],
        ),
    ]
    header = {"cases": len(rows), "home": HOME}
    return {"write_gates_chain_posix.jsonl": jsonl([header, *rows])}
