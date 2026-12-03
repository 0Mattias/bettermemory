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
  category is ``"fact"``);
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

from types import SimpleNamespace
from typing import Any

from bettermemory._response import ResponseBuilder
from bettermemory.credentials import CredentialMatch, find_credential_markers
from bettermemory.durability import TransientMatch
from bettermemory.handlers import write_gates as wg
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
    if isinstance(value, bool):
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


def _context(body: str, scopes: list[str], on: list[str], pre: dict[str, Any]) -> Any:
    gc = wg.GateContext(
        payload={"content": body, "scopes": list(scopes), "category": "fact"},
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
) -> dict[str, Any]:
    scopes = ["projects:demo"] if scopes is None else scopes
    on = on or []
    pre = pre or {}
    gc = _context(body, scopes, on, pre)
    deps = SimpleNamespace(
        store=None, config=None, responses=ResponseBuilder(stale_after_days=90)
    )
    got = GATES[g]().evaluate(deps, gc)
    return {**_head(g, body, scopes, on, pre), "r": _result(got), "ctx": _ctx(gc)}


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
