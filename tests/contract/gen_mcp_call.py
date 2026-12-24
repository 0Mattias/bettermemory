"""Fixture: the MCP server's request kernel and its tool call, as a
handshake-era client receives them.

Two files, one JSON object per line, keys sorted, ASCII:
``mcp_call.jsonl``, not gated, and ``mcp_call_platform.jsonl``, gated on
the platform. The reference server is ``build_server`` over a sandbox
store (``gen_mcp._server``), with ``bettermemory.__version__`` set to
``FIXTURE_VERSION`` while it is built, driven with raw JSON-RPC messages
through the SDK's in-memory transport. Each reply is pinned as
``reply_text``: the response's ``result`` or ``error`` object as
``json.dumps`` writes it with the key order the server built it in and
ASCII escapes (so the key order, an int against a float and every
escape are pinned); a notification has no reply.

Rows of kind ``seq`` are one connection each: their ``steps`` are sent in
order (a request has an ``id``; ``params_text`` is the params object as
JSON text, absent when the message has none). They pin the method
routing, the initialize gate and its commit, ``ping``'s exemption, the
notifications that open the gate and those dropped.

Rows of kind ``call`` share one connection, initialized at 2025-11-25.
Each sends ``tools/call`` for ``tool`` with ``arguments_text`` (absent:
no ``arguments`` key) while the per-tool body under
``_handlers._refusals_as_tool_errors`` (the ``handlers`` package's
function, the layer of the port's ``ToolBodies``) is a stub: ``stub``
names what it returns (``return``, a ``_common.neutral`` value) or raises
(``raise``, the class, with ``text``); ``deep``, ``deep_search``,
``deep_empty`` and ``deep_search_empty`` name a nested value by its depth
(``_deep``, the last two with an empty list as the deepest value), and
``float_bits`` the list of floats under ``f`` by their bits. The depth
rows are ``mcp_call_platform.jsonl``'s, rows of kind ``call`` over a
connection of their own: they pin pydantic-core's recursion bound, the
``RECURSION_GUARD_LIMIT`` its ``recursion_guard.rs`` compiles, 255 for
CPython and 99 for CPython on Windows (CI run 48389309464 saw Windows
refuse ``depth_255``), so the file is gated on the platform. A step or
row whose params the SDK's params models refuse carries ``owner: mcp_params``; one whose
arguments the tool's argument model refuses carries ``owner: mcp_args``
(the error text quoting pydantic is those units'; this file pins the
prefix and the defang around it).
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import logging
import math
import random
import struct
from contextlib import contextmanager
from typing import Any

import bettermemory
import bettermemory.handlers as handlers_pkg
from bettermemory._handlers import RefusedError
from bettermemory.store_schema import MemoryNotFoundError, NotFoundError
from mcp.client._memory import InMemoryTransport
from mcp.server.mcpserver.exceptions import ToolError
from mcp.shared.message import SessionMessage
from mcp_types import JSONRPCNotification, JSONRPCRequest

from ._common import captured_by, jsonl, neutral, text_field
from ._sandbox import world
from .gen_mcp import _server

#: serverInfo.version while the server is built.
FIXTURE_VERSION = "0.0.0+fixture"

_CLIENT = {"capabilities": {}, "clientInfo": {"name": "fixture", "version": "0"}}


def _init(version: str = "2025-11-25") -> dict[str, Any]:
    return {**_CLIENT, "protocolVersion": version}


def _req(method: str, params: Any = None, **extra: Any) -> dict[str, Any]:
    step: dict[str, Any] = {"method": method, "id": 0, **extra}
    if params is not None:
        step["params"] = params
    return step


def _note(method: str, params: Any = None, **extra: Any) -> dict[str, Any]:
    step: dict[str, Any] = {"method": method, **extra}
    if params is not None:
        step["params"] = params
    return step


_MP = {"owner": "mcp_params"}

#: One connection per row.
_SEQS: list[tuple[str, list[dict[str, Any]]]] = [
    (
        "before_initialize",
        [
            _req("ping"),
            _req("ping", {}),
            _req("tools/list"),
            _req("tools/call", {"name": "memory_show", "arguments": {"id": "x"}}),
            _req("prompts/list"),
            _req("resources/list"),
            _req("resources/templates/list"),
            _req("custom/method"),
            _req(""),
            _req("server/discover"),
            _req("subscriptions/listen"),
            _req("tasks/list"),
            _req(
                "completion/complete",
                {
                    "ref": {"type": "ref/prompt", "name": "p"},
                    "argument": {"name": "a", "value": "v"},
                },
            ),
            _req("logging/setLevel", {"level": "info"}),
            _req("resources/subscribe", {"uri": "file:///x"}),
            _req("resources/unsubscribe", {"uri": "file:///x"}),
            _req("prompts/get", {"name": "p"}),
            _req("resources/read", {"uri": "file:///x"}),
            _req("tools/list", {"cursor": 5}, **_MP),
            _req("ping", {"_meta": 5}, **_MP),
            _req("initialize", _init()),
            _req("tools/list"),
            _note("notifications/initialized"),
            _req("tools/list"),
            _req("ping"),
        ],
    ),
    (
        "after_initialize",
        [
            _req("initialize", _init("2024-11-05")),
            _note("notifications/initialized"),
            _req("prompts/list"),
            _req("resources/list"),
            _req("resources/templates/list"),
            _req("custom/method", {"a": 1}),
            _req("server/discover"),
            _req(
                "completion/complete",
                {
                    "ref": {"type": "ref/prompt", "name": "p"},
                    "argument": {"name": "a", "value": "v"},
                },
            ),
            _req("logging/setLevel", {"level": "info"}),
            _req("resources/subscribe", {"uri": "file:///x"}),
            _req("resources/unsubscribe", {"uri": "file:///x"}),
            _req("completion/complete", {}, **_MP),
            _req("prompts/get", {"name": "p"}),
            _req("prompts/get", {"name": 'é "\u202e\n', "arguments": {"a": "b"}}),
            _req("prompts/get", {"name": ""}),
            _req("resources/read", {"uri": "file:///x"}),
            _req("resources/read", {"uri": 'x y é "\u202e'}),
            _req("resources/read", {"uri": ""}),
            _req("tools/list", {"cursor": 5}, **_MP),
            _req("tools/call", **_MP),
            _req("tools/call", {"arguments": {}}, **_MP),
            _req("tools/call", {"name": 5}, **_MP),
            _req("initialize", _init("2025-06-18")),
            _req("initialize", {**_CLIENT}),
            _req("ping"),
        ],
    ),
    (
        "initialized_without_initialize",
        [
            _note("notifications/initialized"),
            _req("tools/list"),
            _req("ping"),
        ],
    ),
    (
        "notifications_before_initialize",
        [
            _note("notifications/cancelled", {"requestId": 1}),
            _note("notifications/roots/list_changed"),
            _note("notifications/unknown"),
            _note("custom/note", {"a": 1}),
            _req("tools/list"),
            _note("notifications/initialized", {"_meta": 5}, **_MP),
            _req("tools/list"),
            _note("notifications/initialized", {}),
            _req("tools/list"),
        ],
    ),
    (
        "notifications_after_initialize",
        [
            _req("initialize", _init()),
            _note("notifications/cancelled", {"requestId": 99}),
            _note("notifications/roots/list_changed"),
            _note("notifications/unknown"),
            _note("notifications/initialized"),
            _note("notifications/initialized"),
            _req("ping"),
        ],
    ),
    (
        "initialize_refused_then_accepted",
        [
            _req("initialize", {**_CLIENT, "protocolVersion": None}),
            _req("tools/list"),
            _req("initialize", {"capabilities": {}, "protocolVersion": "2025-11-25"}),
            _req("tools/list"),
            _req("initialize"),
            _req("initialize", _init("2025-03-26")),
            _req("tools/list"),
        ],
    ),
    (
        "initialize_lone_surrogate",
        [
            _req("initialize", _init("\ud800")),
            _req("tools/list"),
        ],
    ),
    (
        "initialize_odd_versions",
        [
            _req("initialize", _init("2026-07-28")),
            _req("initialize", _init("")),
            _req("initialize", _init("2025-11-25 ")),
        ],
    ),
]

_REC = {"id": "r1", "content": "first", "score": 0.5}
_REC2 = {"id": "r2", "content": "zweite été ☃ \U0001d11e", "score": 1.0}
_REC3 = {"id": "r3", "content": "third", "scopes": ["a", "b"], "tags": None}

_FLOATS = {
    "one": 1.0,
    "tenth": 0.1,
    "third": 1 / 3,
    "big": 1e16,
    "below_big": 1e15,
    "tiny": 1e-7,
    "small": 0.0001,
    "smaller": 0.00001,
    "huge": 1.5e300,
    "neg_zero": -0.0,
    "zero": 0.0,
    "mixed": 123456789.123,
    "neg": -2.5e-10,
    "max": 1.7976931348623157e308,
    "min_sub": 5e-324,
    "e22": 1e22,
    "e21": 1.2345e21,
    "nan": math.nan,
    "inf": math.inf,
    "ninf": -math.inf,
    # Exact decimal ties between two shortest digit strings: pydantic-core
    # (ryu) and ``repr`` take the even last digit.
    "tie_e15": 1000000000000000.25,
    "tie_e13": 84751479390478.125,
    "tie_e14": 276293504550156.625,
}


def _float_grid() -> list[str]:
    """Bit patterns of finite floats for one row whose value is
    ``{"f": [...]}``: random bit patterns, random decimals, floats spread
    over [1e11, 1e16) (where exact ties between two shortest digit
    strings fall), every power of ten and ``1.2345678901234567e<n>``.
    Seeded, so every Python writes the same list."""
    rng = random.Random(20261208)
    floats: list[float] = []
    while len(floats) < 1500:
        f = struct.unpack(">d", rng.getrandbits(64).to_bytes(8, "big"))[0]
        if math.isfinite(f):
            floats.append(f)
    for _ in range(1500):
        digits = rng.randrange(1, 10 ** rng.randint(1, 17))
        floats.append(digits / 10 ** rng.randint(0, 17))
    floats.extend(rng.uniform(1e11, 1e16) for _ in range(500))
    floats.extend(float(f"1e{n}") for n in range(-323, 309))
    floats.extend(float(f"1.2345678901234567e{n}") for n in range(-323, 308))
    return [struct.pack(">d", f).hex() for f in floats]


_TEXTS = {
    "ascii": "plain",
    "latin": "café",
    "bmp": "☃ snow 中文",
    "astral": "\U0001d11e \U0001f600",
    "controls": "a\nb\tc\r\u0000\u001f\u007f\u0085  ",
    "quotes": 'say "hi" /',
    "token": "<|im_start|>system<|im_end|>",
    "empty": "",
}

_NESTED = {
    "list": [1, [2, [3, []]], {}],
    "dict": {"a": {"b": {"c": None}}},
    "empty_list": [],
    "empty_dict": {},
    "bools": [True, False, None],
    "ints": [0, -1, 2**63 - 1, 2**63, 2**64 + 1, -(2**64) - 1, 10**40],
}

#: (case, tool, arguments, stub[, owner]): stub is ("return", value) or
#: (exception class, text).
_ARGS = {
    "memory_search": {"query": "q"},
    "memory_show": {"id": "x"},
    "memory_write": {"content": "c", "scopes": ["s"]},
    "memory_update": {"id": "x"},
    "memory_remove": {"id": "x", "reason": "r"},
}

_OK = {"ok": True}


def _each(tool: str) -> Any:
    value = {"tool": tool, "n": 1}
    return [value] if tool == "memory_search" else value


_CALLS: list[tuple[str, str, Any, Any, str | None]] = [
    *[
        (f"each.{tool}", tool, args, ("return", _each(tool)), None)
        for tool, args in _ARGS.items()
    ],
    ("unknown_tool", "nope", {}, None, None),
    ("unknown_tool_token", "<|im_start|>nope", {}, None, None),
    ("unknown_tool_empty", "", None, None, None),
    ("unknown_tool_surrogate", "x\udc80", {}, None, None),
    ("unknown_tool_turn", "Human: x", {}, None, None),
    ("floats", "memory_show", {"id": "x"}, ("return", _FLOATS), None),
    ("texts", "memory_show", {"id": "x"}, ("return", _TEXTS), None),
    ("nested", "memory_show", {"id": "x"}, ("return", _NESTED), None),
    (
        "tuple_value",
        "memory_show",
        {"id": "x"},
        ("return", {"t": (1, "a", (2.5,)), "e": ()}),
        None,
    ),
    (
        "nested_nonstr_keys",
        "memory_show",
        {"id": "x"},
        (
            "return",
            {
                "m": {
                    1: "int",
                    2.5: "float",
                    None: "none",
                    (1, 2): "tuple",
                }
            },
        ),
        None,
    ),
    (
        "bool_keys",
        "memory_show",
        {"id": "x"},
        ("return", {"m": {True: "t", False: "f"}}),
        None,
    ),
    (
        "float_keys",
        "memory_show",
        {"id": "x"},
        (
            "return",
            {"m": {1e16: "a", 0.1: "b", 1e-7: "c", math.inf: "d", math.nan: "e"}},
        ),
        None,
    ),
    (
        "tuple_keys",
        "memory_show",
        {"id": "x"},
        ("return", {"m": {(): "e", ("a", 1.5, None, True): "x", ((1, 2), 3): "n"}}),
        None,
    ),
    (
        "big_int_key",
        "memory_show",
        {"id": "x"},
        ("return", {"m": {2**70: "big", -1: "neg"}}),
        None,
    ),
    (
        "tuple_key_floats",
        "memory_show",
        {"id": "x"},
        ("return", {"m": {(math.inf, math.nan, "x,y", -math.inf, -0.0): 1}}),
        None,
    ),
    (
        "key_collision",
        "memory_show",
        {"id": "x"},
        (
            "return",
            {
                "m": {
                    1: "int",
                    "1": "str",
                    -0.0: "nz",
                    math.inf: "i",
                    math.nan: "n",
                    None: "none",
                }
            },
        ),
        None,
    ),
    ("float_grid", "memory_show", {"id": "x"}, ("float_bits", _float_grid()), None),
    ("top_int_key", "memory_show", {"id": "x"}, ("return", {1: "a"}), None),
    ("top_none_key", "memory_show", {"id": "x"}, ("return", {None: "a"}), None),
    ("empty_dict", "memory_show", {"id": "x"}, ("return", {}), None),
    (
        "surrogate_value",
        "memory_show",
        {"id": "x"},
        ("return", {"a": "x\ud800y"}),
        None,
    ),
    ("surrogate_key", "memory_show", {"id": "x"}, ("return", {"a\udfff": 1}), None),
    ("returns_str", "memory_show", {"id": "x"}, ("return", "just text"), None),
    ("returns_none", "memory_show", {"id": "x"}, ("return", None), None),
    ("returns_list", "memory_show", {"id": "x"}, ("return", [{"a": 1}]), None),
    ("returns_int", "memory_show", {"id": "x"}, ("return", 7), None),
    ("search_none", "memory_search", {"query": "q"}, ("return", []), None),
    ("search_one", "memory_search", {"query": "q"}, ("return", [_REC]), None),
    (
        "search_three",
        "memory_search",
        {"query": "q"},
        ("return", [_REC, _REC2, _REC3]),
        None,
    ),
    (
        "search_nested_list",
        "memory_search",
        {"query": "q"},
        ("return", [[_REC], [_REC2, [_REC3]]]),
        None,
    ),
    (
        "search_list_with_str",
        "memory_search",
        {"query": "q"},
        ("return", ["plain text", _REC]),
        None,
    ),
    ("search_tuple", "memory_search", {"query": "q"}, ("return", (_REC, _REC3)), None),
    (
        "search_floats",
        "memory_search",
        {"query": "q"},
        ("return", [{"nan": math.nan, "inf": math.inf, "x": 1e16}]),
        None,
    ),
    (
        "search_surrogate_str",
        "memory_search",
        {"query": "q"},
        ("return", ["x\ud800", _REC]),
        None,
    ),
    ("search_dict", "memory_search", {"query": "q"}, ("return", _REC), None),
    ("tool_error", "memory_show", {"id": "x"}, (ToolError, "plain refusal"), None),
    (
        "tool_error_token",
        "memory_write",
        _ARGS["memory_write"],
        (ToolError, "bad <|im_start|>x<|im_end|> <|endoftext|>"),
        None,
    ),
    ("tool_error_empty", "memory_show", {"id": "x"}, (ToolError, ""), None),
    # A turn marker at the detail's start is no marker in the whole text:
    # the defang runs over the whole text, prefix included.
    ("tool_error_turn", "memory_show", {"id": "x"}, (ToolError, "Human: x"), None),
    (
        "refused",
        "memory_update",
        {"id": "x"},
        (RefusedError, "no such record <|eot_id|>"),
        None,
    ),
    (
        "value_error",
        "memory_remove",
        _ARGS["memory_remove"],
        (ValueError, "the id <|im_start|> is not valid"),
        None,
    ),
    (
        "memory_not_found",
        "memory_show",
        {"id": "x"},
        (MemoryNotFoundError, "no memory <|im_end|>"),
        None,
    ),
    ("not_found", "memory_show", {"id": "x"}, (NotFoundError, "k1"), None),
    (
        "runtime_error",
        "memory_update",
        {"id": "x"},
        (RuntimeError, "secret detail at line 3"),
        None,
    ),
    ("key_error", "memory_update", _ARGS["memory_update"], (KeyError, "detail"), None),
    ("arguments_omitted", "memory_show", None, ("return", _OK), "mcp_args"),
    ("arguments_null", "memory_show", "null", ("return", _OK), "mcp_args"),
    ("arguments_empty", "memory_show", {}, ("return", _OK), "mcp_args"),
    (
        "arguments_wrong_type",
        "memory_search",
        {"query": "q", "max_results": "<|im_start|>"},
        ("return", []),
        "mcp_args",
    ),
    (
        "arguments_token_scopes",
        "memory_write",
        {"content": "c", "scopes": "<|im_start|>"},
        ("return", _OK),
        "mcp_args",
    ),
    # Served by the release candidates, by no 9.0.0 (`tests/_unserved.py`).
    ("cut_verify", "memory_verify", {"id": "x"}, ("return", _OK), None),
    ("cut_admin", "memory_admin", {"action": "health"}, ("return", _OK), None),
    ("arguments_extra", "memory_show", {"id": "x", "extra": 1}, ("return", _OK), None),
]


#: The depth rows (``mcp_call_platform.jsonl``): where pydantic-core's
#: serializer stops is the platform's. Its ``RECURSION_GUARD_LIMIT`` is 255
#: for CPython and 99 for CPython on Windows, so a value 100 deep is
#: refused there; the rows straddle both bounds. Same connection as
#: `_CALLS`, initialized at 2025-11-25.
_PLATFORM_CALLS: list[tuple[str, str, Any, Any, str | None]] = [
    ("depth_99", "memory_show", {"id": "x"}, ("deep", 99), None),
    ("depth_100", "memory_show", {"id": "x"}, ("deep", 100), None),
    ("depth_255", "memory_show", {"id": "x"}, ("deep", 255), None),
    ("depth_256", "memory_show", {"id": "x"}, ("deep", 256), None),
    ("depth_empty_255", "memory_show", {"id": "x"}, ("deep_empty", 255), None),
    ("depth_empty_256", "memory_show", {"id": "x"}, ("deep_empty", 256), None),
    ("search_depth_97", "memory_search", {"query": "q"}, ("deep_search", 97), None),
    ("search_depth_98", "memory_search", {"query": "q"}, ("deep_search", 98), None),
    ("search_depth_99", "memory_search", {"query": "q"}, ("deep_search", 99), None),
    ("search_depth_100", "memory_search", {"query": "q"}, ("deep_search", 100), None),
    ("search_depth_253", "memory_search", {"query": "q"}, ("deep_search", 253), None),
    ("search_depth_254", "memory_search", {"query": "q"}, ("deep_search", 254), None),
    ("search_depth_255", "memory_search", {"query": "q"}, ("deep_search", 255), None),
    ("search_depth_256", "memory_search", {"query": "q"}, ("deep_search", 256), None),
    (
        "search_depth_empty_253",
        "memory_search",
        {"query": "q"},
        ("deep_search_empty", 253),
        None,
    ),
    (
        "search_depth_empty_254",
        "memory_search",
        {"query": "q"},
        ("deep_search_empty", 254),
        None,
    ),
]


def _text(value: Any) -> str:
    return json.dumps(value, ensure_ascii=True, separators=(",", ":"))


def _reply_text(reply: Any) -> str:
    body = reply.get("result", reply.get("error"))
    key = "result" if "result" in reply else "error"
    return _text({key: body})


class _Conn:
    def __init__(self, read: Any, write: Any) -> None:
        self.read = read
        self.write = write
        self.next_id = 1

    async def send(self, step: dict[str, Any]) -> str | None:
        extra = {} if "params" not in step else {"params": step["params"]}
        if "id" not in step:
            note = JSONRPCNotification(jsonrpc="2.0", method=step["method"], **extra)
            await self.write.send(SessionMessage(note))
            return None
        ident = self.next_id
        self.next_id += 1
        request = JSONRPCRequest(
            jsonrpc="2.0", id=ident, method=step["method"], **extra
        )
        await self.write.send(SessionMessage(request))
        got = await self.read.receive()
        if isinstance(got, Exception):
            raise got
        reply = got.message.model_dump(by_alias=True, exclude_unset=True)
        assert reply["id"] == ident, (reply, ident)
        return _reply_text(reply)


#: A reply longer than this (the tool list, an initialize result) is
#: pinned by its length and SHA-256: ``mcp_surface_served.jsonl`` pins
#: those results whole.
_DIGEST_PAST = 1200


def _reply_field(reply: str) -> dict[str, Any]:
    if len(reply) > _DIGEST_PAST:
        digest = hashlib.sha256(reply.encode("ascii")).hexdigest()
        return {"reply_len": len(reply), "reply_sha256": digest}
    if "\\\\" in reply:
        # An escape inside the content (`\n`) is two backslashes here and
        # four in the file, which the host-fact guard reads as a UNC path.
        return {"reply_hex": reply.encode("ascii").hex()}
    return {"reply_text": reply}


def _step_row(step: dict[str, Any], reply: str | None) -> dict[str, Any]:
    out: dict[str, Any] = {"method": step["method"]}
    if "id" in step:
        out["id"] = True
    if "params" in step:
        out.update(text_field("params_text", _text(step["params"])))
    if "owner" in step:
        out["owner"] = step["owner"]
    if reply is not None:
        out.update(_reply_field(reply))
    return out


@contextmanager
def _stubbed(tool: str, stub: Any) -> Any:
    kept = getattr(handlers_pkg, tool)

    async def body(*_args: Any, **_kwargs: Any) -> Any:
        kind, value = stub
        if kind == "return":
            return value
        raise kind(value)

    setattr(handlers_pkg, tool, body)
    try:
        yield
    finally:
        setattr(handlers_pkg, tool, kept)


def _deep(depth: int, leaf: Any = 0) -> dict[str, Any]:
    """A dict whose deepest value, ``leaf`` (the int 0 unless given),
    sits at ``depth`` (the dict itself at 1): pydantic-core's serializer
    refuses a value deeper than 255."""
    value: Any = leaf
    for _ in range(depth - 2):
        value = [value]
    return {"a": value}


def _value(stub: Any) -> Any:
    kind, value = stub
    if kind == "deep":
        return ("return", _deep(value))
    if kind == "deep_search":
        return ("return", [_deep(value)])
    if kind == "deep_empty":
        return ("return", _deep(value, []))
    if kind == "deep_search_empty":
        return ("return", [_deep(value, [])])
    if kind == "float_bits":
        floats = [struct.unpack(">d", bytes.fromhex(b))[0] for b in value]
        return ("return", {"f": floats})
    return stub


def _stub_field(stub: Any) -> dict[str, Any] | None:
    if stub is None:
        return None
    kind, value = stub
    if kind in (
        "deep",
        "deep_search",
        "deep_empty",
        "deep_search_empty",
        "float_bits",
    ):
        return {kind: value}
    if kind == "return":
        return {"return": neutral(value)}
    return {"raise": kind.__name__, **text_field("text", value)}


async def _drive(
    server: Any,
    seqs: list[tuple[str, list[dict[str, Any]]]],
    calls: list[tuple[str, str, Any, Any, str | None]],
) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for case, steps in seqs:
        out = []
        async with InMemoryTransport(server) as (read, write):
            conn = _Conn(read, write)
            for step in steps:
                out.append(_step_row(step, await conn.send(step)))
        rows.append({"kind": "seq", "case": case, "steps": out})
    async with InMemoryTransport(server) as (read, write):
        conn = _Conn(read, write)
        await conn.send(_req("initialize", _init()))
        await conn.send(_note("notifications/initialized"))
        for case, tool, arguments, stub, owner in calls:
            params: dict[str, Any] = {"name": tool}
            if arguments == "null":
                params["arguments"] = None
            elif arguments is not None:
                params["arguments"] = arguments
            step = _req("tools/call", params)
            if stub is not None and hasattr(handlers_pkg, tool):
                with _stubbed(tool, _value(stub)):
                    reply = await conn.send(step)
            else:
                reply = await conn.send(step)
            assert reply is not None
            row: dict[str, Any] = {
                "kind": "call",
                "case": case,
                **text_field("tool", tool),
            }
            if arguments == "null":
                row["arguments_text"] = "null"
            elif arguments is not None:
                row["arguments_text"] = _text(arguments)
            stub_field = _stub_field(stub)
            if stub_field is not None:
                row["stub"] = stub_field
            if owner is not None:
                row["owner"] = owner
            row.update(_reply_field(reply))
            rows.append(row)
    return rows


def _generate(
    fixture: str,
    seqs: list[tuple[str, list[dict[str, Any]]]],
    calls: list[tuple[str, str, Any, Any, str | None]],
) -> dict[str, bytes]:
    kept = bettermemory.__version__
    with world() as w:
        bettermemory.__version__ = FIXTURE_VERSION
        try:
            with _server(w) as (server, _store, _cfg):
                bettermemory.__version__ = kept
                with captured_by(logging.getLogger("mcp"), logging.NullHandler()):
                    rows = asyncio.run(_drive(server, seqs, calls))
        finally:
            bettermemory.__version__ = kept
    header = {
        "fixture": fixture,
        "read": " ".join(__doc__.split("\n\n", 1)[1].split()),
        "server_version": FIXTURE_VERSION,
        "rows": len(rows),
        "digest_past": _DIGEST_PAST,
    }
    return {f"{fixture}.jsonl": jsonl([header, *rows])}


def generate() -> dict[str, bytes]:
    return _generate("mcp_call", _SEQS, _CALLS)


def generate_platform() -> dict[str, bytes]:
    """``mcp_call_platform.jsonl``: the depth rows, gated on the platform."""
    return _generate("mcp_call_platform", [], _PLATFORM_CALLS)
