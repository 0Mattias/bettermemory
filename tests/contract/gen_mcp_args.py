"""Fixture: the nine tools' argument models, as `tools/call` meets them.

One file, ``mcp_args.jsonl``, one JSON object per line, keys sorted,
ASCII; gated on pydantic-core (``PYDANTIC_GATED``), whose lax validation
and error texts these are. The models are the served tools' own
(``build_server``'s ``fn_metadata.validate_arguments``: the SDK's
``pre_parse_json``, then the model).

Row ``case``: ``tool``, ``arguments`` (``json.dumps`` text), and either
``values`` (the validated arguments as ``json.dumps`` text in the model's
order, an omitted ``default_factory`` argument left out) or ``error`` (the
``ValidationError``'s text, its URL lines dropped: the test puts them back
after each ``[type=`` line). Row ``matrix`` pins every parameter of every
tool given each text of ``palette``, the required ones otherwise at
``base``: the SHA-256 of each answer (values or whole error text) and a
newline, in order.
"""

from __future__ import annotations

import hashlib
import json
from typing import Any

from pydantic import ValidationError

from ._common import jsonl
from ._sandbox import world
from .gen_mcp import _server

URL = "https://errors.pydantic.dev/2.14/v/"

BASE: dict[str, dict[str, Any]] = {
    "memory_search": {"query": "q"},
    "memory_show": {"id": "x"},
    "memory_write": {"content": "c", "scopes": ["a"]},
    "memory_update": {"id": "x"},
    "memory_remove": {"id": "x"},
    "memory_verify": {"id": "x"},
    "memory_record_use": {"memory_ids": ["x"], "outcome": "ignored"},
    "episode": {"action": "write"},
    "memory_admin": {"action": "health"},
}

PALETTE: list[Any] = [
    None, True, False, 0, 1, 2, -1, 10**30, 10**400,
    0.0, 1.0, -0.0, 1.5, 2.0, 1e30, float("inf"), float("nan"),
    "", "x", "1", "1.0", " 5 ", "+5", "-5", "1_0", "_1", "1__0", "1_", ".5", "5.",
    "1_000.5", "1e3", "inf", "nan", "0x1", "9" * 4300, "9" * 4301,
    "YES", "off", "maybe", "true", "null", " null ", '"x"', "[1]", '["a"]',
    '["a", null]', "{}", '{"a": 1}', '[{"a": 1}]', '["\\ud800"]', "[" * 3,
    "\ud800", "\u0130", "auto", "write", "handoff", "restore", "reference",
    [], ["a"], ["a", None], [1, "a", 2.5], [[]], ["\ud800"], [{}], [{"a": [1]}, 1],
    {}, {"a": 1}, {"\ud800": 1}, ["b" * 80], {"k": "\u00e9" * 40},
]  # fmt: skip


def _cases() -> list[tuple[str, Any]]:
    return [
        *((tool, {}) for tool in BASE),
        *BASE.items(),
        ("memory_search", {"query": "q", "ctx": 1, "zz": [2]}),
        ("memory_search", {"query": "[1]", "mode": "[1]"}),
        ("memory_search", {"mode": 1, "scopes": [1, "a", None], "expand_top": 9}),
        ("memory_write", {"scopes": '["a"]'}),
        ("memory_write", {"content": "c", "scopes": "a, b", "review": "null"}),
        ("memory_verify", {"path_mode": "x", "id": 1}),
        ("memory_admin", {"action": "nothing", "standing": '{"a": 1}'}),
    ]


def _answer(tool: Any, given: dict[str, Any]) -> tuple[str, str]:
    try:
        values = tool.fn_metadata.validate_arguments(given)
    except ValidationError as exc:
        return "error", str(exc)
    omitted = {
        name
        for name, field in tool.fn_metadata.arg_model.model_fields.items()
        if field.default_factory is not None and name not in given
    }
    kept = {name: value for name, value in values.items() if name not in omitted}
    return "values", json.dumps(kept)


def _short(text: str) -> str:
    lines = text.split("\n")
    kept = [n for n in lines if not n.startswith("    For further information visit ")]
    assert len(lines) - len(kept) == sum("[type=" in n for n in kept)
    return "\n".join(kept)


def generate() -> dict[str, bytes]:
    with world() as w, _server(w) as (server, _store, _cfg):
        tools = {t.name: t for t in server._tool_manager.list_tools()}
        assert list(tools) == list(BASE)
        rows = []
        for name, given in _cases():
            kind, text = _answer(tools[name], given)
            rows.append(
                {
                    "kind": "case",
                    "tool": name,
                    "arguments": json.dumps(given),
                    kind: _short(text) if kind == "error" else text,
                }
            )
        digest, count, refused = hashlib.sha256(), 0, 0
        for name, base in BASE.items():
            for parameter in tools[name].fn_metadata.arg_model.model_fields:
                for value in PALETTE:
                    kind, text = _answer(tools[name], {**base, parameter: value})
                    digest.update(text.encode("utf-8") + b"\n")
                    count += 1
                    refused += kind == "error"
    matrix = {
        "kind": "matrix",
        "base": [[name, json.dumps(given)] for name, given in BASE.items()],
        "palette_hex": [json.dumps(v).encode("ascii").hex() for v in PALETTE],
        "count": count,
        "refused": refused,
        "sha256": digest.hexdigest(),
    }
    header = {
        "fixture": "mcp_args",
        "read": (
            "Per case: the tool's arguments as JSON text, then the validated "
            "values as JSON text or the ValidationError's text without its URL "
            "lines (url and the line's type). The matrix gives every parameter "
            "of every tool each palette value over the tool's base arguments, "
            "pinned by the SHA-256 of the answers in order."
        ),
        "rows": len(rows),
        "url": URL,
    }
    return {"mcp_args.jsonl": jsonl([header, *rows, matrix])}
