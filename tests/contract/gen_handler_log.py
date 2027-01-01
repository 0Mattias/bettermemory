"""Fixtures: the handlers' event log over a failing recorder and a failing
backward read (``handler_log.jsonl``, not gated).

The native build reads them in
``native/crates/bettermemory-core/src/handler_log.rs``. This pins where
`handlers/_shared.py`'s `_advance_turn`, `_emit_expired_use_tokens` and
`_scan_settled_use_events`, and `handlers/search.py`'s `_record_search`,
stop when the real `events.Recorder` raises or the store's
`iter_events_backward` raises, and the tool error
`_handlers._refusals_as_tool_errors` turns the raise into.

The recorder is the real `Recorder` (session ``proc``, worktree
``/w/proc``) over a scripted store. Its `record_event` logs each call
and raises the case's error for a chosen kind; its
`iter_events_backward` yields the case's rows newest first, then raises
the case's read error. `identity.workspace_declaration` answers None,
raises RuntimeError on the calls the case names (``decl``), or answers a
declaration on the calls it names (``cap``), where
`_handlers.capture_origin` raises RuntimeError. The `bettermemory.events`
logger's `warning` keeps each formatted message and raises RuntimeError
when the case says so (``warn``). The clock and the token source are
`gen_session`'s.

An error is named: ``locked`` (OperationalError ``database is locked``,
`sqlite_errorcode` 5), ``full`` (OperationalError ``database or disk is
full``, 13), ``value`` (ValueError) and, for the read only, ``type``
(TypeError).

A case: ``c`` its name, ``on`` telemetry, ``fail`` ``{kind: error}``,
``decl`` and ``cap`` (1-based declaration calls), ``warn``, ``log`` the
rows, ``rerr`` the read's error, ``seed`` and the steps ``s``, each with
``t`` (the clock from this step on) and ``do``: ``["iss", ids]``,
``["adv"]``, ``["emit", toks]`` (each ``[id, token, issued_at, turn]``),
``["scan", allowed, pending, oldest]`` (``pending`` as ``[[id,
issued_at]]``) or ``["search", n]`` (``n`` served rows). Each step
answers ``st`` (the session after it, `gen_session._snap`), ``w`` (each
store call ``[kind, keyword names, "ok" or the error raised]``),
``warn`` (the warnings), ``r`` (a scan's ids, sorted), ``raise`` (the
class the function raised) and ``tool`` (null, or
``{"class", "text", "code"}`` of the ToolError, or ``{"raise": class}``
of what passes through). An outcome row: no exception's own text is
written but a ToolError's, which is the reference's.
"""

from __future__ import annotations

import asyncio
import sqlite3
import types
from collections.abc import Iterator
from typing import Any
from unittest import mock

from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import _handlers
from bettermemory.events import Recorder
from bettermemory.handlers import _shared
from bettermemory.handlers.search import _record_search, _TopExpansion
from bettermemory.session import PendingUseToken, SessionState

from ._common import jsonl
from .gen_session import _Fx, _snap

LOCKED = "database is locked"
FULL = "database or disk is full"
REFUSED = "the store refuses this kind"


def _error(name: str) -> Exception:
    if name in ("locked", "full"):
        e = sqlite3.OperationalError(LOCKED if name == "locked" else FULL)
        e.sqlite_errorcode = 5 if name == "locked" else 13
        e.sqlite_errorname = "SQLITE_BUSY" if name == "locked" else "SQLITE_FULL"
        return e
    if name == "value":
        return ValueError(REFUSED)
    if name == "type":
        return TypeError("a row the read refuses")
    raise AssertionError(name)


class _Store:
    def __init__(self, case: dict[str, Any]) -> None:
        self.fail: dict[str, str] = case.get("fail", {})
        self.rows: list[dict[str, Any]] = case.get("log", [])
        self.rerr: str | None = case.get("rerr")
        self.w: list[list[Any]] = []

    def record_event(self, kind: str, **kw: Any) -> None:
        fail = self.fail.get(kind)
        self.w.append([kind, list(kw), fail or "ok"])
        if fail is not None:
            raise _error(fail)

    def iter_events_backward(self) -> Iterator[dict[str, Any]]:
        yield from self.rows
        if self.rerr is not None:
            raise _error(self.rerr)


class _Declared:
    """`workspace_declaration` and `capture_origin` as the case scripts them."""

    def __init__(self, case: dict[str, Any]) -> None:
        self.decl = set(case.get("decl", []))
        self.cap = set(case.get("cap", []))
        self.n = 0

    def declaration(self) -> Any:
        self.n += 1
        if self.n in self.decl:
            raise RuntimeError("the declaration failed")
        if self.n in self.cap:
            return ("/w/declared", "file")
        return None

    def capture(self) -> Any:
        raise RuntimeError("the capture failed")


class _Warn:
    def __init__(self, raises: bool) -> None:
        self.raises = raises
        self.out: list[str] = []

    def warning(self, msg: str, *args: Any) -> None:
        self.out.append(msg % args)
        if self.raises:
            raise RuntimeError("the warning handler failed")


def _tool(exc: Exception) -> Any:
    """What `_refusals_as_tool_errors` makes of a tool body raising `exc`."""

    async def body() -> dict[str, Any]:
        raise exc

    try:
        asyncio.run(_handlers._refusals_as_tool_errors(body)())
    except ToolError as e:
        return {
            "class": type(e).__name__,
            "text": str(e),
            "code": getattr(e, "code", None),
        }
    except Exception as e:  # noqa: BLE001 - the class is the answer
        return {"raise": type(e).__name__}
    return None


def _served(n: int) -> list[dict[str, Any]]:
    return [
        {"id": f"m{i}", "relevance": "high", "match_terms": ["a"], "score": 1.5}
        for i in range(n)
    ]


def _search(rec: Recorder, n: int) -> None:
    _record_search(
        types.SimpleNamespace(recorder=rec),  # type: ignore[arg-type]
        _served(n),
        [],
        query="q",
        scopes=None,
        exclude_scopes=None,
        client=None,
        model=None,
        max_results=5,
        expand_top=False,
        expansion=_TopExpansion(None, 0, None, None),
        auto_scope=False,
        surface="global",
        admission=types.SimpleNamespace(nothing=None),  # type: ignore[arg-type]
        since_prior_session=False,
        prior_boundary=None,
        whole=[],
    )


def run(case: dict[str, Any]) -> list[dict[str, Any]]:
    fx = _Fx(case.get("seed", 0))
    store = _Store(case)
    declared = _Declared(case)
    warn = _Warn(bool(case.get("warn")))
    rec = Recorder(
        store=store,  # type: ignore[arg-type]
        session_id="proc",
        enabled=case["on"],
        worktree_root="/w/proc",
    )
    out = []
    with (
        mock.patch("bettermemory.session.time.time", fx.time),
        mock.patch("bettermemory.session.secrets.token_hex", fx.token_hex),
        mock.patch("bettermemory.identity.workspace_declaration", declared.declaration),
        mock.patch("bettermemory._handlers.capture_origin", declared.capture),
        mock.patch("bettermemory.events.log.warning", warn.warning),
    ):
        st = SessionState()
        for step in case["s"]:
            if "t" in step:
                fx.now = float(step["t"])
            store.w, warn.out = [], []
            op, *a = step["do"]
            box: dict[str, Any] = {}

            def call(op: str = op, a: list[Any] = a, box: dict[str, Any] = box) -> None:
                if op == "iss":
                    st.issue_use_tokens(a[0])
                elif op == "adv":
                    _shared._advance_turn(st, rec)
                elif op == "emit":
                    toks = [
                        PendingUseToken(
                            token=t[1],
                            memory_id=t[0],
                            issued_at=float(t[2]),
                            issued_at_turn=t[3],
                        )
                        for t in a[0]
                    ]
                    _shared._emit_expired_use_tokens(st, rec, toks)
                elif op == "scan":
                    pending = {m: float(v) for m, v in a[1]}
                    box["r"] = sorted(
                        _shared._scan_settled_use_events(
                            rec, set(a[0]), pending, float(a[2])
                        )
                    )
                elif op == "search":
                    _search(rec, a[0])
                else:
                    raise AssertionError(op)

            raised = tool = None
            try:
                call()
            except Exception as e:  # noqa: BLE001 - the class is the answer
                raised = type(e).__name__
                tool = _tool(e)
            out.append(
                {
                    "r": box.get("r"),
                    "w": store.w,
                    "warn": warn.out,
                    "raise": raised,
                    "tool": tool,
                    "st": _snap(st),
                }
            )
    return out


def _use(ts: str, ids: list[str], session: str = "proc") -> dict[str, Any]:
    return {"ts": ts, "kind": "use", "session": session, "ids": ids}


T1000 = "1970-01-01T00:16:40Z"
T1500 = "1970-01-01T00:25:00Z"
T900 = "1970-01-01T00:15:00Z"


def _scan(*, rerr: str | None, log: list[dict[str, Any]], **kw: Any) -> dict[str, Any]:
    return {
        "on": True,
        "log": log,
        "rerr": rerr,
        "s": [{"do": ["scan", ["proc"], [["a", "1000.0"], ["b", "1000.0"]], "1000.0"]}],
        **kw,
    }


# Three turn bumps with nothing ready (`b` is younger than the
# auto-commit's 600 s floor), then one that expires `b` (1,900 s old) and
# auto-commits `a` (four turns and 1,799 s old): the drain's scan, then
# `use_token_expired`, then the auto `use` row, so the last step asks the
# declaration twice.
_ADV = [
    {"t": "1000", "do": ["iss", ["b"]]},
    {"t": "1101", "do": ["iss", ["a"]]},
    {"do": ["adv"]},
    {"do": ["adv"]},
    {"do": ["adv"]},
    {"t": "2900", "do": ["adv"]},
]

_EMIT = [
    {
        "t": "5000",
        "do": ["emit", [["x", "tok", "1000.0", 0], ["y", "tok2", "1500.0", 0]]],
    }
]


def cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = [
        # The bookkeeping with nothing failing: the rows in order.
        {"c": "adv_ok", "on": True, "s": _ADV},
        {"c": "adv_ok_off", "on": False, "s": _ADV},
        # The auto `use` row is a state row: its failure raises.
        {"c": "adv_use_locked", "on": True, "fail": {"use": "locked"}, "s": _ADV},
        {"c": "adv_use_full", "on": True, "fail": {"use": "full"}, "s": _ADV},
        {"c": "adv_use_value", "on": True, "fail": {"use": "value"}, "s": _ADV},
        {"c": "adv_use_locked_off", "on": False, "fail": {"use": "locked"}, "s": _ADV},
        # `use_token_expired` is a measurement row: its sink failure is
        # warned and swallowed, and the auto `use` row is still written.
        {
            "c": "adv_expired_locked",
            "on": True,
            "fail": {"use_token_expired": "locked"},
            "s": _ADV,
        },
        {
            "c": "adv_expired_value",
            "on": True,
            "fail": {"use_token_expired": "value"},
            "s": _ADV,
        },
        # ... unless the warning handler raises.
        {
            "c": "adv_expired_warn_raises",
            "on": True,
            "fail": {"use_token_expired": "locked"},
            "warn": True,
            "s": _ADV,
        },
        # The declaration and the capture raise on any row class: the
        # measurement row's raise stops the turn before the `use` row.
        {"c": "adv_expired_decl", "on": True, "decl": [1], "s": _ADV},
        {"c": "adv_expired_cap", "on": True, "cap": [1], "s": _ADV},
        {"c": "adv_use_decl", "on": True, "decl": [2], "s": _ADV},
        {"c": "adv_use_cap", "on": True, "cap": [2], "s": _ADV},
        # With telemetry off the measurement row is not recorded at all,
        # so the declaration is first asked for the `use` row.
        {"c": "adv_off_decl", "on": False, "decl": [1], "s": _ADV},
        # The drain's backward read raises: nothing is recorded after it.
        {
            "c": "adv_read_locked",
            "on": True,
            "rerr": "locked",
            "log": [_use(T1500, ["z"])],
            "s": _ADV,
        },
        {"c": "adv_read_type", "on": True, "rerr": "type", "s": _ADV},
        # `_emit_expired_use_tokens` alone.
        {"c": "emit_ok", "on": True, "s": _EMIT},
        {"c": "emit_off", "on": False, "s": _EMIT},
        {
            "c": "emit_locked",
            "on": True,
            "fail": {"use_token_expired": "locked"},
            "s": _EMIT,
        },
        {
            "c": "emit_full_warn",
            "on": True,
            "fail": {"use_token_expired": "full"},
            "warn": True,
            "s": _EMIT,
        },
        {"c": "emit_decl", "on": True, "decl": [1], "s": _EMIT},
        {"c": "emit_cap", "on": True, "cap": [1], "s": _EMIT},
        {
            "c": "emit_empty",
            "on": True,
            "decl": [1],
            "s": [{"t": "5000", "do": ["emit", []]}],
        },
        # `_scan_settled_use_events`: the rows before the raise are read,
        # then the raise; a scan that stops first never meets it.
        {
            "c": "scan_ok",
            **_scan(rerr=None, log=[_use(T1500, ["a"]), _use(T1000, ["b"])]),
        },
        {"c": "scan_locked_end", **_scan(rerr="locked", log=[_use(T1500, ["a"])])},
        {"c": "scan_locked_first", **_scan(rerr="locked", log=[])},
        {
            "c": "scan_type_end",
            **_scan(rerr="type", log=[_use(T1500, ["a"]), _use(T1000, ["b"])]),
        },
        {"c": "scan_full_end", **_scan(rerr="full", log=[_use(T1500, ["a"])])},
        {
            "c": "scan_break_first",
            **_scan(rerr="locked", log=[_use(T1500, ["a"]), _use(T900, ["b"])]),
        },
        # `_record_search`: the `search` row is a state row.
        {"c": "search_ok", "on": True, "s": [{"do": ["search", 2]}]},
        {"c": "search_ok_off", "on": False, "s": [{"do": ["search", 1]}]},
        {
            "c": "search_locked",
            "on": True,
            "fail": {"search": "locked"},
            "s": [{"do": ["search", 1]}],
        },
        {
            "c": "search_full_off",
            "on": False,
            "fail": {"search": "full"},
            "s": [{"do": ["search", 0]}],
        },
        {
            "c": "search_value",
            "on": True,
            "fail": {"search": "value"},
            "s": [{"do": ["search", 1]}],
        },
        {"c": "search_decl", "on": True, "decl": [1], "s": [{"do": ["search", 1]}]},
        {"c": "search_cap", "on": False, "cap": [1], "s": [{"do": ["search", 1]}]},
        {
            "c": "search_locked_warn",
            "on": True,
            "fail": {"search": "locked"},
            "warn": True,
            "s": [{"do": ["search", 1]}],
        },
    ]
    return out


def generate() -> dict[str, bytes]:
    rows: list[Any] = [
        {
            "header": "handler_log",
            "errors": {"locked": [LOCKED, 5], "full": [FULL, 13], "value": REFUSED},
        }
    ]
    for case in cases():
        rows.append({**case, "out": run(case)})
    return {"handler_log.jsonl": jsonl(rows)}
