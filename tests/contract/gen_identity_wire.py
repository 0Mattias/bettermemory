"""Fixtures: a request's caller on the wire path (``identity_wire.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/identity/wire.rs``. This pins it to
`identity`'s `prime_roots` and `middleware`, and through them the readers
`_headers_of`, `_carries_http`, `_client_info_of`, `_principal_of`,
`_request_id_of` and `_roots_of` over a request context, the roots table
`_ROOTS` and `ROOTS_TIMEOUT_SECONDS`.

The request contexts are stand-ins (`SimpleNamespace`) carrying the
attribute paths the reference reads; the sessions are stand-ins with
`check_client_capability` and an async `list_roots`. `_ROOTS` is a fresh
weak table per case, `os.environ` the case's step environment, and
`Path.cwd` a `PurePosixPath` of the step's ``cwd`` (FileNotFoundError when
it is null), so nothing depends on the host. The principal binding is the
SDK's own: no access token is ever set, so it answers None, as the daemon's
transport (which configures no SDK auth) does.

One JSON object per line, keys sorted, ASCII. The header holds
``timeout``, the reference's `ROOTS_TIMEOUT_SECONDS`; a case whose session
sleeps runs with it patched to 0.01 s so the sleep times out.

A case: ``{"f": "seq" | "conc", "ss", "pre", "s", "o"}``.

- ``ss``: the sessions, each ``{"kind", "cap", "a", "ci"}``: ``kind`` is
  ``keyed`` (weakly referenceable and hashable, as the SDK's sessions
  are), ``unkeyable`` (no weak reference: ``__slots__`` without
  ``__weakref__``) or ``unhashable`` (``__hash__ = None``); ``cap`` what
  `check_client_capability` answers (``"raise"``: it raises
  RuntimeError); ``a`` the answers of `list_roots` in order of asking, the
  last repeated: a list of root URIs (null: a root without ``uri``), or
  ``"raise"`` (RuntimeError), ``"sleep"`` (past the timeout), ``"cancel"``
  (CancelledError), ``"noroots"`` (a result whose ``roots`` is None);
  ``ci`` the handshake's client info ``[name, version]`` (``{"int": n}``
  for a value that is not a ``str``) or null.
- ``pre``: a client header value published (resolved over HTTP) before the
  case, or null for nothing published.
- ``s``: the steps, each a request through `middleware`: ``m`` the method
  (absent: the context has no ``method``), ``sess`` the session's index
  (null: ``session`` is None), ``rid`` the request id (``{"int": "n"}``
  for an int, a string, or null), ``http`` with ``h`` the header pairs
  (``raw``: Starlette's `Headers` over their latin-1 bytes, else a dict,
  where ``{"int": n}`` is a value that is not a ``str``; ``noitems``: a
  headers object without `items`), ``fail`` (the handler raises
  RuntimeError), ``e`` the environment pairs, ``cwd``.
- ``o``: per step ``req`` (after the step: `_carries_http`, `_headers_of`
  as pairs, `_client_info_of`, `_principal_of`, `_request_id_of`,
  `_roots_of`), ``asks`` and ``checks`` (each session's `list_roots` and
  `check_client_capability` calls so far), ``ent`` (each session's table
  entry: ``{"o": "absent"}`` when it has none), ``in`` (the caller
  `current` answers inside the handler, null when it never ran), ``after``
  (the caller `current` answers after `middleware`), ``raised`` (the class
  `middleware` raised, or null), ``env`` (the environment keys read) and
  ``ncwd`` (the working directory reads).

A ``conc`` case runs its two steps as two tasks under `asyncio.gather`,
each in its own copy of the context, both asking before either is
answered (`list_roots` yields once before it answers).

A caller is ``[[client, client_version, model, principal, session],
sources as pairs, [workspace path, source], request_id,
harness_session]``.
"""

from __future__ import annotations

import asyncio
import contextvars
import weakref
from collections.abc import Iterator
from pathlib import Path, PurePosixPath
from types import SimpleNamespace
from typing import Any
from unittest import mock

# Imported before os.environ is patched: _principal_of imports it lazily, and
# its imports read os.environ as a mapping.
import mcp.server.request_state  # noqa: F401
from starlette.datastructures import Headers

from bettermemory import identity as I

from ._common import jsonl

H = "x-bettermemory-"


# --- stand-ins ----------------------------------------------------------------------


def _value(v: Any) -> Any:
    if isinstance(v, dict):
        return int(v["int"])
    return v


class _Base:
    __slots__ = ("spec", "asks", "checks", "client_params")
    spec: dict[str, Any]
    asks: int
    checks: int
    client_params: Any

    def _setup(self, spec: dict[str, Any]) -> None:
        self.spec = spec
        self.asks = 0
        self.checks = 0
        ci = spec.get("ci")
        info = (
            None
            if ci is None
            else SimpleNamespace(name=_value(ci[0]), version=_value(ci[1]))
        )
        self.client_params = SimpleNamespace(client_info=info)

    def check_client_capability(self, capability: Any) -> bool:
        self.checks += 1
        assert capability.roots is not None
        if self.spec["cap"] == "raise":
            raise RuntimeError("capability check failed")
        return bool(self.spec["cap"])

    async def list_roots(self) -> Any:
        self.asks += 1
        answers = self.spec["a"]
        answer = answers[min(self.asks, len(answers)) - 1]
        await asyncio.sleep(0)
        if answer == "raise":
            raise RuntimeError("roots/list failed")
        if answer == "sleep":
            await asyncio.sleep(30)
        if answer == "cancel":
            raise asyncio.CancelledError
        if answer == "noroots":
            return SimpleNamespace(roots=None)
        return SimpleNamespace(
            roots=[
                SimpleNamespace() if uri is None else SimpleNamespace(uri=uri)
                for uri in answer
            ]
        )


class _Keyed(_Base):
    __slots__ = ("__weakref__",)


class _Unkeyable(_Base):
    __slots__ = ()


class _Unhashable(_Keyed):
    __slots__ = ()
    __hash__ = None  # type: ignore[assignment]


_KINDS: dict[str, type[_Base]] = {
    "keyed": _Keyed,
    "unkeyable": _Unkeyable,
    "unhashable": _Unhashable,
}


def _session(spec: dict[str, Any]) -> _Base:
    s = _KINDS[spec["kind"]]()
    s._setup(spec)
    return s


class _Env(dict[str, str]):
    """An environment that records the keys it is asked."""

    def __init__(self, pairs: list[list[str]]) -> None:
        super().__init__(pairs)
        self.asked: list[str] = []

    def get(self, key: str, default: Any = None) -> Any:
        self.asked.append(key)
        return super().get(key, default)


class _Cwd:
    def __init__(self, cwd: str | None) -> None:
        self.cwd = cwd
        self.n = 0

    def __call__(self) -> PurePosixPath:
        self.n += 1
        if self.cwd is None:
            raise FileNotFoundError(2, "gone")
        return PurePosixPath(self.cwd)


#: The running step's environment and working directory. `os.environ` and
#: `Path.cwd` are patched once per case to read through it, so two steps
#: running as concurrent tasks each read their own.
_CURRENT_STEP: contextvars.ContextVar[tuple[_Env, _Cwd] | None] = (
    contextvars.ContextVar("identity_wire_step", default=None)
)


class _StepEnv:
    def get(self, key: str, default: Any = None) -> Any:
        step = _CURRENT_STEP.get()
        return default if step is None else step[0].get(key, default)


def _step_cwd() -> PurePosixPath:
    step = _CURRENT_STEP.get()
    assert step is not None
    return step[1]()


class _NoItems:
    pass


def _headers(step: dict[str, Any]) -> Any:
    if step.get("noitems"):
        return _NoItems()
    pairs = step.get("h", [])
    if step.get("raw"):
        return Headers(
            raw=[(k.encode("latin-1"), v.encode("latin-1")) for k, v in pairs]
        )
    return {k: _value(v) for k, v in pairs}


def _context(step: dict[str, Any], sessions: list[_Base]) -> Any:
    idx = step.get("sess")
    ctx = SimpleNamespace(
        session=None if idx is None else sessions[idx],
        request_id=_value(step.get("rid")),
    )
    if "m" in step:
        ctx.method = step["m"]
    if step.get("http"):
        ctx.request = SimpleNamespace(headers=_headers(step))
    return ctx


# --- outputs ------------------------------------------------------------------------


def _caller_out(c: I.Caller | None) -> Any:
    if c is None:
        return None
    a = c.actor
    return [
        [a.client, a.client_version, a.model, a.principal, a.session],
        [[k, v] for k, v in a.sources.items()],
        [c.workspace.path, c.workspace.source],
        c.request_id,
        c.harness_session,
    ]


def _entry(session: _Base) -> Any:
    try:
        if session in I._ROOTS:
            return I._ROOTS[session]
    except TypeError:
        pass
    return {"o": "absent"}


def _req(ctx: Any) -> list[Any]:
    return [
        I._carries_http(ctx),
        [[k, v] for k, v in I._headers_of(ctx).items()],
        list(I._client_info_of(ctx)),
        I._principal_of(ctx),
        I._request_id_of(ctx),
        I._roots_of(ctx),
    ]


async def _step(
    step: dict[str, Any], sessions: list[_Base], sink: dict[str, Any]
) -> None:
    ctx = _context(step, sessions)
    env = _Env(step.get("e", []))
    where = _Cwd(step.get("cwd", "/cwd"))
    inside: list[Any] = [None]

    async def call_next(c: Any) -> Any:
        assert c is ctx
        inside[0] = _caller_out(I.current())
        if step.get("fail"):
            raise RuntimeError("handler failed")
        return "result"

    raised = None
    _CURRENT_STEP.set((env, where))
    try:
        got = await I.middleware(ctx, call_next)
        assert got == "result"
    except (Exception, asyncio.CancelledError) as exc:
        raised = type(exc).__name__
    _CURRENT_STEP.set(None)
    sink.update(
        {
            "in": inside[0],
            "after": _caller_out(I.current()),
            "raised": raised,
            "env": env.asked,
            "ncwd": where.n,
            "req": _req(ctx),
        }
    )


def _state(sessions: list[_Base]) -> dict[str, Any]:
    return {
        "asks": [s.asks for s in sessions],
        "checks": [s.checks for s in sessions],
        "ent": [_entry(s) for s in sessions],
    }


async def _run(case: dict[str, Any]) -> list[Any]:
    sessions = [_session(spec) for spec in case["ss"]]
    if case.get("pre") is not None:
        pre_ctx = SimpleNamespace(
            request=SimpleNamespace(headers={H + "client": case["pre"]})
        )
        _CURRENT_STEP.set((_Env([]), _Cwd("/outer")))
        I.publish(I.resolve(pre_ctx))
        _CURRENT_STEP.set(None)
    out: list[Any] = []
    if case["f"] == "seq":
        for step in case["s"]:
            sink: dict[str, Any] = {}
            await _step(step, sessions, sink)
            out.append({**sink, **_state(sessions)})
        return out
    sinks: list[dict[str, Any]] = [{} for _ in case["s"]]
    await asyncio.gather(
        *(_step(step, sessions, sink) for step, sink in zip(case["s"], sinks))
    )
    # Each task's `after` is read in its own context copy; the parent's is
    # what the case had published.
    return [{**sink, **_state(sessions)} for sink in sinks]


def _case(case: dict[str, Any]) -> dict[str, Any]:
    sleeps = any(
        "sleep" in spec["a"] for spec in case["ss"] if isinstance(spec["a"], list)
    )
    timeout = 0.01 if sleeps else I.ROOTS_TIMEOUT_SECONDS
    with (
        mock.patch.object(I, "_ROOTS", weakref.WeakKeyDictionary()),
        mock.patch.object(I, "ROOTS_TIMEOUT_SECONDS", timeout),
        mock.patch("os.environ", _StepEnv()),
        mock.patch.object(Path, "cwd", _step_cwd),
    ):
        ctx = contextvars.copy_context()
        out = ctx.run(asyncio.run, _run(case))
    return {**case, "o": out}


# --- the cases ----------------------------------------------------------------------


def _ss(
    kind: str = "keyed",
    cap: Any = True,
    a: list[Any] | None = None,
    ci: list[Any] | None = None,
) -> dict[str, Any]:
    return {
        "kind": kind,
        "cap": cap,
        "a": [["file:///work"]] if a is None else a,
        "ci": ci,
    }


CALL = {"m": "tools/call", "sess": 0, "rid": {"int": "1"}}
LIST = {"m": "tools/list", "sess": 0, "rid": {"int": "2"}}
INIT = {"m": "initialize", "sess": 0, "rid": {"int": "0"}}
NOTE = {"m": "notifications/initialized", "sess": 0, "rid": None}


def _with(step: dict[str, Any], **kw: Any) -> dict[str, Any]:
    return {**step, **kw}


_CASES: list[dict[str, Any]] = [
    # Ask once per connection, on the first tool call only.
    {
        "f": "seq",
        "ss": [_ss(ci=["claude-code", "2.1.0"])],
        "pre": None,
        "s": [INIT, NOTE, LIST, CALL, CALL, LIST, NOTE, _with(CALL, rid="r-9")],
    },
    # A client that does not declare roots is checked once and never asked.
    {"f": "seq", "ss": [_ss(cap=False)], "pre": None, "s": [CALL, CALL, LIST]},
    {"f": "seq", "ss": [_ss(cap="raise")], "pre": None, "s": [CALL, CALL]},
    # Every failure is recorded as no roots and not asked again.
    {"f": "seq", "ss": [_ss(a=["raise"])], "pre": None, "s": [CALL, CALL]},
    {"f": "seq", "ss": [_ss(a=["sleep"])], "pre": None, "s": [CALL, CALL]},
    {"f": "seq", "ss": [_ss(a=["noroots"])], "pre": None, "s": [CALL]},
    {"f": "seq", "ss": [_ss(a=[[]])], "pre": None, "s": [CALL]},
    {"f": "seq", "ss": [_ss(a=[[None, ""]])], "pre": None, "s": [CALL]},
    {
        "f": "seq",
        "ss": [_ss(a=[["https://x/y", "file://host/share/d", "file:///later"]])],
        "pre": None,
        "s": [CALL],
    },
    {"f": "seq", "ss": [_ss(a=[["http://[x", "file:///a"]])], "pre": None, "s": [CALL]},
    {
        "f": "seq",
        "ss": [_ss(a=[["file:///C:/work", "file:///b"]])],
        "pre": None,
        "s": [CALL],
    },
    {
        "f": "seq",
        "ss": [_ss(a=[["file:///caf%C3%A9/x%20y"]])],
        "pre": None,
        "s": [CALL],
    },
    # A cancelled roots call propagates into the tool call and records
    # nothing, so the next tool call asks again.
    {
        "f": "seq",
        "ss": [_ss(a=["cancel", ["file:///after"]])],
        "pre": "outer",
        "s": [CALL, LIST, CALL, CALL],
    },
    # A session that cannot be weakly referenced is asked on every tool
    # call and its answer is never read.
    {
        "f": "seq",
        "ss": [_ss(kind="unkeyable", a=[["file:///u"]])],
        "pre": None,
        "s": [CALL, CALL, LIST, CALL],
    },
    # A session that cannot be hashed is never asked.
    {
        "f": "seq",
        "ss": [_ss(kind="unhashable", ci=["n", "v"])],
        "pre": None,
        "s": [CALL, LIST],
    },
    # No session at all.
    {
        "f": "seq",
        "ss": [],
        "pre": None,
        "s": [_with(CALL, sess=None), _with(NOTE, sess=None)],
    },
    # Two connections keep two entries.
    {
        "f": "seq",
        "ss": [_ss(a=[["file:///a"]]), _ss(a=[["file:///b"]]), _ss(cap=False)],
        "pre": None,
        "s": [
            CALL,
            _with(CALL, sess=1),
            _with(LIST, sess=2),
            _with(CALL, sess=2),
            LIST,
            _with(LIST, sess=1),
            _with(CALL, sess=1),
        ],
    },
    # The method must be exactly `tools/call`.
    {
        "f": "seq",
        "ss": [_ss()],
        "pre": None,
        "s": [
            {"sess": 0, "rid": {"int": "3"}},
            _with(CALL, m="TOOLS/CALL"),
            _with(CALL, m="tools/call "),
            _with(CALL, m="tools/callx"),
            _with(CALL, m=""),
            _with(CALL, m="resources/read"),
            CALL,
        ],
    },
    # The request id is `str` of what the wire gave: an int of any size
    # and sign in canonical decimal (JSON's `-0` is the int 0), a text as
    # it is.
    {
        "f": "seq",
        "ss": [_ss()],
        "pre": None,
        "s": [
            _with(CALL, rid={"int": "0"}),
            _with(CALL, rid={"int": "-0"}),
            _with(CALL, rid={"int": "-1"}),
            _with(CALL, rid={"int": str(2**63)}),
            _with(CALL, rid={"int": str(-(2**63) - 1)}),
            _with(CALL, rid={"int": str(2**64)}),
            _with(CALL, rid={"int": str(2**70)}),
            _with(CALL, rid={"int": str(-(10**40))}),
            _with(CALL, rid=""),
            _with(CALL, rid=" r\u00e9 "),
            _with(CALL, rid=None),
        ],
    },
    # A handler that raises: the publication is reset all the same.
    {
        "f": "seq",
        "ss": [_ss()],
        "pre": "outer",
        "s": [
            _with(CALL, fail=True),
            _with(LIST, fail=True),
            _with(NOTE, fail=True),
            LIST,
        ],
    },
    {"f": "seq", "ss": [_ss()], "pre": "outer", "s": [CALL, NOTE]},
    # stdio: the environment and the handshake declare.
    {
        "f": "seq",
        "ss": [_ss(ci=["  claude  ", "1.0\u200b"])],
        "pre": None,
        "s": [
            _with(
                CALL,
                e=[
                    ["BETTERMEMORY_MODEL", "opus"],
                    ["CLAUDE_CODE_SESSION_ID", "hs-1"],
                ],
            ),
            _with(LIST, e=[["BETTERMEMORY_CLIENT", "env-client"]]),
            _with(LIST, e=[["BETTERMEMORY_WORKSPACE", "/env/ws"]]),
        ],
    },
    {
        "f": "seq",
        "ss": [_ss(ci=[{"int": "7"}, "1.0"])],
        "pre": None,
        "s": [CALL],
    },
    {"f": "seq", "ss": [_ss(ci=["a\tb", " "])], "pre": None, "s": [CALL]},
    {
        "f": "seq",
        "ss": [_ss(cap=False)],
        "pre": None,
        "s": [_with(CALL, cwd=None), _with(LIST, cwd="/w//x/./")],
    },
    # HTTP: the headers declare; the environment is never read.
    {
        "f": "seq",
        "ss": [_ss(ci=["handshake", "9"])],
        "pre": None,
        "s": [
            _with(
                CALL,
                http=True,
                h=[[H + "workspace", "/declared"], [H + "model", "m"]],
                e=[["BETTERMEMORY_CLIENT", "env"]],
            ),
            _with(LIST, http=True, h=[], e=[["BETTERMEMORY_WORKSPACE", "/e"]]),
            _with(LIST, http=True, noitems=True),
            _with(
                NOTE,
                http=True,
                h=[["mcp-session-id", "sid-1"], [H + "session", "ours"]],
            ),
        ],
    },
    # Latin-1 bytes past 0x7f, as Starlette decodes them; raw keys keep
    # their case and `_headers_of` lowers them; a repeated header's last
    # value wins.
    {
        "f": "seq",
        "ss": [_ss(cap=False)],
        "pre": None,
        "s": [
            _with(
                CALL,
                http=True,
                raw=True,
                h=[
                    ["X-BetterMemory-Client", "caf\xe9"],
                    [H + "client-version", "v\x80\xff"],
                    [H + "model", "m\xa0x"],
                    [H + "session", "s\xad\xe9"],
                    [H + "workspace", "/w\xe9\xad"],
                    [H + "harness-session", "\xff"],
                    [H + "client", "second\xe9"],
                ],
            ),
            _with(
                LIST,
                http=True,
                raw=True,
                h=[[H + "workspace-json", '"/j\\u00e9"'], ["mcp-session-id", "\x85"]],
            ),
        ],
    },
    # Header values that are not `str` are skipped.
    {
        "f": "seq",
        "ss": [_ss(ci=["handshake", "9"])],
        "pre": None,
        "s": [
            _with(
                CALL,
                http=True,
                h=[[H + "client", {"int": "7"}], [H + "model", "m"]],
            )
        ],
    },
    # Two first tool calls on one connection both ask; the later answer
    # stays, and each task publishes its own caller.
    {
        "f": "conc",
        "ss": [_ss(a=[["file:///first"], ["file:///second"]])],
        "pre": "outer",
        "s": [
            _with(CALL, http=True, h=[[H + "client", "a"]]),
            _with(CALL, http=True, h=[[H + "client", "b"]], rid={"int": "2"}),
        ],
    },
    {
        "f": "conc",
        "ss": [_ss(a=[["file:///a"]]), _ss(a=[["file:///b"]])],
        "pre": None,
        "s": [CALL, _with(CALL, sess=1)],
    },
]


def _cases() -> Iterator[dict[str, Any]]:
    for case in _CASES:
        yield _case(case)


def generate() -> dict[str, bytes]:
    """``identity_wire.jsonl``: not gated."""
    rows = list(_cases())
    header = {"k": "header", "cases": len(rows), "timeout": I.ROOTS_TIMEOUT_SECONDS}
    return {"identity_wire.jsonl": jsonl([header, *rows])}
