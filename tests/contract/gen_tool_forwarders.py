"""Fixtures: the nine served tool methods of `_handlers.py`
(``tool_forwarders.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/tool_handlers/forwarders.rs``. Each
of ``ToolHandlers.memory_search`` through ``ToolHandlers.memory_admin``
runs over a bundle whose store source resolves its own store and which has
no worker pool, with the per-tool body ``handlers.<tool>`` replaced by a
recorder: the row holds what the method was given and what the body
received. The descriptions and the served schema's defaults are pinned by
``tool_surface.json``; this file pins the signature's order, which that
file's sorted keys do not.

Rows (``k``):

- ``sig``: the method's parameters in order (``self`` and ``ctx`` left
  out), each ``[name, "required"]``, ``[name, "default", value]`` or
  ``[name, "factory"]`` (``Field(default_factory=dict)``).
- ``call``: ``given`` is ``{"pos": [...], "kw": {...}, "fieldinfo":
  [names], "ctx": bool}`` (a name in ``fieldinfo`` is passed a
  ``FieldInfo`` itself; ``ctx`` true passes a context object), and
  ``received`` what the body got: ``{"pos": [...], "kw": [[name, value],
  ...], "ctx": bool, "deps": bool}`` (``kw`` in the order the method
  passes them, ``ctx`` left out and reported as whether it is the given
  object, ``deps`` whether the body was given the bundle itself). ``o``
  is the outcome, as ``tool_handlers.jsonl`` spells it.
- ``fail``: the body does ``b`` (``gen_tool_handlers``' spelling), after
  committing when ``moved``; ``o`` is the outcome.
"""

from __future__ import annotations

import inspect
import json
from typing import Any

from pydantic import Field
from pydantic.fields import FieldInfo

from bettermemory import _handlers as h
from bettermemory import handlers as pkg

from .gen_tool_handlers import _outcome, _raise

TOKEN = "<|im_start|>"

TOOLS = (
    "memory_search",
    "memory_show",
    "memory_write",
    "memory_update",
    "memory_remove",
    "memory_verify",
    "memory_record_use",
    "episode",
    "memory_admin",
)

# A value other than the default for every parameter, by name; the
# parameters whose type differs between tools are spelled per tool.
_VALUES: dict[str, Any] = {
    "query": f"query {TOKEN}",
    "scopes": ["projects:a", "tools"],
    "exclude_scopes": ["general"],
    "max_results": 3,
    "expand_top": True,
    "auto_scope": False,
    "since_prior_session": True,
    "mode": "plain",
    "client": "a-client",
    "model": "a-model",
    "id": "m-1",
    "content": f"a body {TOKEN}",
    "confidence": "high",
    "source": "observation",
    "force": True,
    "acknowledge_transient": True,
    "acknowledge_scope_mismatch": True,
    "acknowledge_credential": True,
    "acknowledge_user_claim": True,
    "acknowledge_truncation": True,
    "category": "ambient",
    "claims": ["src/a.py::f"],
    "supersedes": ["m-0"],
    "review": {"unsafe": 0.1, "secret": 0.0},
    "links": [{"type": "extends", "target": "m-2"}],
    "said": "the user said so",
    "reason": "obsolete",
    "note": "checked",
    "verified_paths": ["src/a.py"],
    "verified_commits": ["abc123"],
    "verified_versions": ["python==3.13"],
    "verified_absent_paths": ["src/gone.py"],
    "path_mode": "literal",
    "memory_ids": ["m-1", "m-2"],
    "outcome": "ignored",
    "claim_excerpts": ["a sentence", None],
    "body": "the run",
    "takeaway": "one line",
    "swarm_id": "s-1",
    "prior_session_id": "p-1",
    "max_episodes": 50,
    "include_bodies": True,
    "scope": "projects:a",
    "old_scope": "projects:old",
    "new_scope": "projects:b",
    "scan": True,
    "verdict": "compatible",
    "before": "2026-01-01T00:00:00Z",
    "relations": {"m-1": {"m-2": "extends"}},
    "answer": "join",
    "target": "projects:t",
    "section": "names",
}
_PER_TOOL: dict[tuple[str, str], Any] = {
    ("memory_update", "standing"): 0.75,
    ("memory_admin", "standing"): {"m-1": 0.5},
    ("episode", "action"): "handoff",
    ("memory_admin", "action"): "health",
}

# The bodies run through each method; a busy store both before and after
# the body committed.
_FAILS: list[dict[str, Any]] = [
    {"ok": {f"key {TOKEN}": [f"v {TOKEN}", 1]}},
    {"value": f"refused {TOKEN}"},
    {"absent": "NotFound", "args": ["m-1"]},
    {"absent": "Tombstoned", "args": [f"removed {TOKEN}"]},
    {"sqlite": "database is locked", "code": 5},
    {"sqlite": "readonly", "code": 8},
    {"sqlite": "an error", "code": 1},
    {"tool": f"a tool error {TOKEN}"},
    {"other": "boom"},
]


class _Store:
    def __init__(self) -> None:
        self.commits = 7


class _Source:
    def __init__(self, store: _Store) -> None:
        self.store = store

    def for_request(self, ctx: Any) -> _Store:
        return self.store


def _bundle() -> Any:
    # The reference's class, its attributes the run reads set by hand.
    deps: Any = object.__new__(h.ToolHandlers)
    store = _Store()
    deps.store = store
    deps.offload = None
    deps.store_source = _Source(store)
    return deps


def _params(tool: str) -> list[inspect.Parameter]:
    sig = inspect.signature(getattr(h.ToolHandlers, tool))
    return [p for name, p in sig.parameters.items() if name not in ("self", "ctx")]


def _sig(tool: str) -> list[list[Any]]:
    out: list[list[Any]] = []
    for p in _params(tool):
        if p.default is inspect.Parameter.empty:
            out.append([p.name, "required"])
        elif isinstance(p.default, FieldInfo):
            out.append([p.name, "factory"])
        else:
            out.append([p.name, "default", p.default])
    return out


def _value(tool: str, name: str) -> Any:
    return _PER_TOOL.get((tool, name), _VALUES.get(name))


def _with_recorder(tool: str, run: Any) -> tuple[dict[str, Any], list[Any]]:
    seen: list[Any] = []

    async def recorder(d: Any, *args: Any, **kwargs: Any) -> Any:
        seen.append((d, args, kwargs))
        return "recorded"

    original = getattr(pkg, tool)
    setattr(pkg, tool, recorder)
    try:
        o = _outcome(run)
    finally:
        setattr(pkg, tool, original)
    return o, seen


def _call(
    tool: str, pos: list[Any], kw: dict[str, Any], fieldinfo: list[str], ctx: bool
) -> dict:
    deps = _bundle()
    marker = object()
    given_kw: dict[str, Any] = dict(kw)
    for name in fieldinfo:
        given_kw[name] = Field(default_factory=dict)
    if ctx:
        given_kw["ctx"] = marker

    async def run() -> Any:
        return await getattr(deps, tool)(*pos, **given_kw)

    o, seen = _with_recorder(tool, run)
    ((d, args, kwargs),) = seen
    received = {
        "pos": list(args),
        "kw": [[k, v] for k, v in kwargs.items() if k != "ctx"],
        "ctx": kwargs["ctx"] is marker,
        "deps": d is deps,
    }
    if not ctx:
        assert kwargs["ctx"] is None
    given = {"pos": pos, "kw": kw, "fieldinfo": fieldinfo, "ctx": ctx}
    return {"k": "call", "tool": tool, "given": given, "received": received, "o": o}


def _calls(tool: str) -> list[dict[str, Any]]:
    params = _params(tool)
    required = [
        _value(tool, p.name) for p in params if p.default is inspect.Parameter.empty
    ]
    optional = [p.name for p in params if p.default is not inspect.Parameter.empty]
    factories = [p.name for p in params if isinstance(p.default, FieldInfo)]
    rows = [
        _call(tool, required, {}, [], False),
        _call(tool, required, {n: _value(tool, n) for n in optional}, [], True),
    ]
    # Every flag alone: the row above gives each the same value, so only
    # these tell one flag from another.
    for n in optional:
        if _value(tool, n) is True:
            rows.append(_call(tool, required, {n: True}, [], False))
    # The factory arguments: a FieldInfo given, None given, the empty dict
    # and a value that is not a dict (passed as it is).
    for n in factories:
        rows.append(_call(tool, required, {}, [n], False))
        rows.append(_call(tool, required, {n: None}, [], False))
        rows.append(_call(tool, required, {n: {}}, [], False))
        rows.append(_call(tool, required, {n: ["not", "a", "dict"]}, [], False))
    if len(factories) > 1:
        rows.append(_call(tool, required, {}, factories, False))
    # The required arguments by keyword.
    names = [p.name for p in params if p.default is inspect.Parameter.empty]
    rows.append(_call(tool, [], dict(zip(names, required, strict=True)), [], False))
    # Values the served schema would refuse pass unchanged.
    rows.append(
        _call(
            tool,
            [None] * len(required),
            {optional[0]: 0} if optional else {},
            [],
            False,
        )
    )
    return rows


def _fail(tool: str, body: dict[str, Any], moved: bool) -> dict[str, Any]:
    deps = _bundle()

    async def failing(d: Any, *args: Any, **kwargs: Any) -> Any:
        if moved:
            d.store.commits += 1
        return _raise(body)

    params = _params(tool)
    required = [
        _value(tool, p.name) for p in params if p.default is inspect.Parameter.empty
    ]

    async def run() -> Any:
        return await getattr(deps, tool)(*required)

    original = getattr(pkg, tool)
    setattr(pkg, tool, failing)
    try:
        o = _outcome(run)
    finally:
        setattr(pkg, tool, original)
    return {"k": "fail", "tool": tool, "moved": moved, "b": body, "o": o}


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    for tool in TOOLS:
        rows.append({"k": "sig", "tool": tool, "params": _sig(tool)})
        rows.extend(_calls(tool))
        for body in _FAILS:
            rows.append(_fail(tool, body, False))
            if "sqlite" in body and body["code"] == 5:
                rows.append(_fail(tool, body, True))
    header = {"fixture": "tool_forwarders", "count": len(rows), "tools": list(TOOLS)}
    lines = [json.dumps(r, sort_keys=True) for r in [header, *rows]]
    return {"tool_forwarders.jsonl": ("\n".join(lines) + "\n").encode("ascii")}
