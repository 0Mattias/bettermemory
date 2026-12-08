"""Fixture: the MCP server's served surface as a client receives it.

One file, ``mcp_surface_served.jsonl``, not gated, one JSON object per line, keys
sorted, ASCII. The reference server is ``build_server`` over a sandbox
store (``gen_mcp._server``), with ``bettermemory.__version__`` set to
``FIXTURE_VERSION`` while it is built (``build_server`` reads the version
at call time), so the file does not move with each release. It is driven
through the SDK's in-memory transport: each ``initialize`` case is a
connection of its own, and each connection negotiated at a handshake
version, and the one that asked for the modern ``2026-07-28``, then asks
``tools/list``, ``prompts/list``, ``resources/list``,
``resources/templates/list`` and ``ping``: one row each, its case the
method and the requested version (``tools/list@2024-11-05``), so a
result that changed with the negotiated version would show.

Each row holds the request's ``method`` and ``params``, the ``result`` (keys
sorted, as every row here) and ``result_text``: the same result as
``json.dumps`` writes it with the key order the server sent and ASCII
escapes, which is how the order is pinned. An ``initialize`` whose
params do not validate is refused by the SDK's
``InitializeRequestParams.model_validate`` before any negotiation: a
``protocolVersion`` that is not a string, null or missing; ``capabilities``
missing or null; ``clientInfo`` missing or without a ``version``; no
params at all. Those rows hold the JSON-RPC ``error`` the client receives
and carry ``owner: mcp_call``, the unit that builds the envelope. The row
``order`` lists the served tool names and, per tool, the key order of the
tool, of its ``inputSchema`` and its properties, and of its
``outputSchema`` and its properties.
"""

from __future__ import annotations

import asyncio
import json
from typing import Any

import bettermemory
from mcp.client._memory import InMemoryTransport
from mcp.shared.message import SessionMessage
from mcp_types import JSONRPCNotification, JSONRPCRequest
from mcp_types.version import HANDSHAKE_PROTOCOL_VERSIONS, LATEST_HANDSHAKE_VERSION

from ._common import jsonl
from ._sandbox import world
from .gen_mcp import _server

#: serverInfo.version while the server is built.
FIXTURE_VERSION = "0.0.0+fixture"

_CLIENT = {"capabilities": {}, "clientInfo": {"name": "fixture", "version": "0"}}

#: Requested versions past the handshake set: the modern revision, an
#: unknown date, a text that is no date, the empty string.
_OTHER_VERSIONS = ["2026-07-28", "2099-01-01", "latest", ""]

#: Requests refused before negotiation (mcp_call's envelope): each wrong
#: protocolVersion, each missing or wrong required field, and no params.
_REFUSED: list[tuple[str, dict[str, Any] | None]] = [
    ("initialize.version_not_a_string", {**_CLIENT, "protocolVersion": 20250618}),
    ("initialize.version_null", {**_CLIENT, "protocolVersion": None}),
    ("initialize.version_missing", dict(_CLIENT)),
    (
        "initialize.capabilities_missing",
        {"clientInfo": _CLIENT["clientInfo"], "protocolVersion": "2025-11-25"},
    ),
    (
        "initialize.capabilities_null",
        {**_CLIENT, "capabilities": None, "protocolVersion": "2025-11-25"},
    ),
    (
        "initialize.client_info_missing",
        {"capabilities": {}, "protocolVersion": "2025-11-25"},
    ),
    (
        "initialize.client_info_without_version",
        {**_CLIENT, "clientInfo": {"name": "fixture"}, "protocolVersion": "2025-11-25"},
    ),
    ("initialize.no_params", None),
]

#: The requested versions whose connection also asks the lists: every
#: handshake version, and the modern revision answered with the latest.
_LISTS_UNDER = [*HANDSHAKE_PROTOCOL_VERSIONS, "2026-07-28"]

_LISTS = [
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
    "ping",
]


def _text(value: Any) -> str:
    return json.dumps(value, ensure_ascii=True, separators=(",", ":"))


async def _exchange(
    server: Any, params: dict[str, Any] | None, then: list[str]
) -> list[Any]:
    """One connection: `initialize` with `params`, and when it was answered,
    `notifications/initialized` and each method of `then`. The decoded
    replies, in order."""
    replies: list[Any] = []
    async with InMemoryTransport(server) as (read, write):

        async def ask(ident: int, method: str, p: dict[str, Any] | None) -> Any:
            extra = {} if p is None else {"params": p}
            request = JSONRPCRequest(jsonrpc="2.0", id=ident, method=method, **extra)
            await write.send(SessionMessage(request))
            got = await read.receive()
            if isinstance(got, Exception):
                raise got
            return json.loads(
                got.message.model_dump_json(by_alias=True, exclude_unset=True)
            )

        first = await ask(1, "initialize", params)
        replies.append(first)
        if "result" in first:
            note = JSONRPCNotification(
                jsonrpc="2.0", method="notifications/initialized"
            )
            await write.send(SessionMessage(note))
            for i, method in enumerate(then):
                replies.append(await ask(2 + i, method, None))
    return replies


def _row(case: str, method: str, params: Any, reply: Any) -> dict[str, Any]:
    row: dict[str, Any] = {"case": case, "method": method}
    if params is not None:
        row["params"] = params
    if "result" in reply:
        row["result"] = reply["result"]
        row["result_text"] = _text(reply["result"])
    else:
        row["error"] = reply["error"]
    return row


def _order(tools: list[dict[str, Any]]) -> dict[str, Any]:
    out = []
    for tool in tools:
        entry: dict[str, Any] = {"name": tool["name"], "keys": list(tool)}
        for leg, key in (("input", "inputSchema"), ("output", "outputSchema")):
            schema = tool.get(key)
            if isinstance(schema, dict):
                entry[f"{leg}_keys"] = list(schema)
                if isinstance(schema.get("properties"), dict):
                    entry[f"{leg}_properties"] = list(schema["properties"])
        out.append(entry)
    return {"case": "order", "tools": [t["name"] for t in tools], "per_tool": out}


async def _drive(server: Any) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    versions = [*HANDSHAKE_PROTOCOL_VERSIONS, *_OTHER_VERSIONS]
    lists: dict[str, list[Any]] = {}
    for version in versions:
        params = {**_CLIENT, "protocolVersion": version}
        asks = _LISTS if version in _LISTS_UNDER else []
        replies = await _exchange(server, params, asks)
        rows.append(
            _row(f"initialize.{version or 'empty'}", "initialize", params, replies[0])
        )
        if asks:
            lists[version] = replies[1:]
    for case, refused in _REFUSED:
        (reply,) = await _exchange(server, refused, [])
        rows.append({**_row(case, "initialize", refused, reply), "owner": "mcp_call"})
    for version in _LISTS_UNDER:
        for method, reply in zip(_LISTS, lists[version], strict=True):
            rows.append(_row(f"{method}@{version}", method, None, reply))
    rows.append(_order(lists[LATEST_HANDSHAKE_VERSION][0]["result"]["tools"]))
    return rows


def generate() -> dict[str, bytes]:
    kept = bettermemory.__version__
    with world() as w:
        bettermemory.__version__ = FIXTURE_VERSION
        try:
            with _server(w) as (server, _store, _cfg):
                bettermemory.__version__ = kept
                rows = asyncio.run(_drive(server))
        finally:
            bettermemory.__version__ = kept
    header = {
        "fixture": "mcp_surface_served",
        "read": " ".join(__doc__.split("\n\n", 1)[1].split()),
        "server_version": FIXTURE_VERSION,
        "handshake_protocol_versions": list(HANDSHAKE_PROTOCOL_VERSIONS),
        "latest_handshake_version": LATEST_HANDSHAKE_VERSION,
        "owner_mcp_call": [case for case, _ in _REFUSED],
        "lists": _LISTS,
        "lists_under": _LISTS_UNDER,
    }
    return {"mcp_surface_served.jsonl": jsonl([header, *rows])}
