"""Fixture: how the MCP SDK reads one incoming JSON-RPC message
(``mcp_message.jsonl``, gated on pydantic-core).

The native build reads it in
``native/crates/bettermemory-core/src/mcp_message.rs``. This pins mcp
2.3.0's ``jsonrpc_message_adapter.validate_python(raw, by_name=False)``
(``mcp_types.jsonrpc.JSONRPCMessage``: the union of ``JSONRPCRequest``,
``JSONRPCNotification``, ``JSONRPCResponse`` and ``JSONRPCError``) over a
value ``pydantic_core.from_json`` gives, as
``mcp.server.streamable_http._handle_post_request`` calls it on a POST
body. Each row's ``value`` is the value as ``json.dumps`` writes it
(``NaN`` and ``Infinity`` included), the key order kept. A value that
validates gives ``kind``, the member's class, and ``dump``, its
``model_dump(exclude_unset=True)`` as ``json.dumps`` writes it (so the
fields set, an int against a float and the key order are pinned); one
that does not gives ``error``, the ``ValidationError``'s ``str()``, or
past ``digest_past`` characters ``error_len`` and ``error_sha256``.

``value``, ``dump`` and ``error`` are spelled as a string or a list of
pieces, a string or ``[string, n]`` for that string ``n`` times (runs of
16 or more of one character). ``error`` leaves out each line
``    For further information visit <url><type>`` (``url`` in the header)
that follows a line whose last ``[type=`` names ``<type>``; a reader
puts each back after that line.

The ``matrix`` row is every message built from the keys and the values
listed (``null`` for the key left out), in that order with the first key
varying slowest: ``count`` cases, the SHA-256 of their answers (``ok
<kind> <dump>`` or ``err <text>``, each followed by a line feed) and
``kinds``, one letter per case (``R``, ``N``, ``S``, ``E`` for the member,
``x`` for an error).

No input holds a backslash: its repr doubles it and the JSON line
doubles that, a run of four the host-fact guard reads as a UNC path
(``mcp_message_kills.rs`` pins the repr's escape instead).

The texts are pydantic-core's (2.50.1 under pydantic 2.14.1, whose
version is in each error's URL), so the file is compared only under the
pydantic-core it was written by. The input's repr inside them is
Python's, though, and ``repr`` of a str escapes each character
``str.isprintable`` refuses, which reads the interpreter's Unicode
tables (14.0 under 3.11, 15.0 under 3.12, 15.1 under 3.13, 16.0 under
3.14). So no input holds a character outside ``STABLE_NON_ASCII``,
characters whose printability is the same under all four: one newly
assigned in 15.0, 15.1 or 16.0 would repr one way under one release and
another way under the next (``_stable`` refuses it).
"""

from __future__ import annotations

import hashlib
import itertools
import json
from typing import Any

import pydantic_core
from mcp_types import jsonrpc_message_adapter
from pydantic import ValidationError
from pydantic.version import version_short

from ._common import jsonl

#: An error text past this many characters is pinned by length and digest.
DIGEST_PAST = 2000

#: The ``kinds`` letter of each member.
LETTERS = {
    "JSONRPCRequest": "R",
    "JSONRPCNotification": "N",
    "JSONRPCResponse": "S",
    "JSONRPCError": "E",
}


def _msg(**fields: Any) -> str:
    return json.dumps(fields)


def _error(code: str, message: str = '"m"', extra: str = "") -> str:
    return '{"jsonrpc":"2.0","id":1,"error":{"code":%s,"message":%s%s}}' % (
        code,
        message,
        extra,
    )


_E = "é"
_WIDE = "😀"

#: (name, the body as JSON text `from_json` reads).
CASES: tuple[tuple[str, str], ...] = (
    # Not an object: each member's model_type.
    ("list", "[]"),
    ("list_items", "[1, 2]"),
    ("int", "1"),
    ("big_int", "1" + "0" * 30),
    ("float", "1.5"),
    ("float_exp", "1e20"),
    ("float_small", "1e-7"),
    ("float_neg_zero", "-0.0"),
    ("nan", "NaN"),
    ("inf", "Infinity"),
    ("neg_inf", "-Infinity"),
    ("float_overflow", "1e400"),
    ("true", "true"),
    ("false", "false"),
    ("null", "null"),
    ("str", '"x"'),
    ("str_empty", '""'),
    ("str_quote", '"it\'s"'),
    ("str_both_quotes", '"it\'s \\"x\\""'),
    ("str_escapes", '"a\\nb\\tc\\rd\\u0000f\\u007fg"'),
    ("str_nonprint", '"\\u00a0\\u2028\\ufeff\\u0378\\ue000"'),
    ("str_long", '"%s"' % ("a" * 100)),
    ("str_long_2byte", '"%s"' % (_E * 40)),
    ("str_long_4byte", '"%s"' % (_WIDE * 30)),
    ("str_long_mixed", '"%s"' % ("a" + _E * 30 + "b" * 7)),
    ("str_long_mixed_wide", '"%s"' % ("ab" + _WIDE * 20 + "c")),
    ("list_deep", "[" * 200 + "]" * 200),
    # Objects every member refuses.
    ("empty", "{}"),
    ("extra_only", '{"x": 1}'),
    ("dup_keys", '{"a": 1, "a": 2}'),
    ("jsonrpc_only", '{"jsonrpc": "2.0"}'),
    ("jsonrpc_1", '{"jsonrpc": "1.0", "id": 1, "method": "m"}'),
    ("jsonrpc_2", '{"jsonrpc": "2", "id": 1, "method": "m"}'),
    ("jsonrpc_int", '{"jsonrpc": 2, "id": 1, "method": "m"}'),
    ("jsonrpc_float", '{"jsonrpc": 2.0, "id": 1, "method": "m"}'),
    ("jsonrpc_null", '{"jsonrpc": null, "id": 1, "method": "m"}'),
    ("jsonrpc_space", '{"jsonrpc": " 2.0", "id": 1, "method": "m"}'),
    ("jsonrpc_list", '{"jsonrpc": ["2.0"], "id": 1, "method": "m"}'),
    ("method_int", '{"jsonrpc": "2.0", "id": 1, "method": 5}'),
    ("method_null", '{"jsonrpc": "2.0", "id": 1, "method": null}'),
    ("method_list", '{"jsonrpc": "2.0", "method": ["m"]}'),
    ("method_dict_long", '{"jsonrpc": "2.0", "method": {"k": "%s"}}' % (_E * 60)),
    ("id_list", '{"jsonrpc": "2.0", "id": [1], "result": {}}'),
    ("id_dict", '{"jsonrpc": "2.0", "id": {}, "result": {}}'),
    ("id_null_result", '{"jsonrpc": "2.0", "id": null, "result": {}}'),
    ("id_float_result", '{"jsonrpc": "2.0", "id": 1.0, "result": {}}'),
    ("id_bool_result", '{"jsonrpc": "2.0", "id": false, "result": {}}'),
    ("params_list", '{"jsonrpc": "2.0", "id": 1, "method": "m", "params": []}'),
    ("params_str", '{"jsonrpc": "2.0", "method": "m", "params": "p"}'),
    ("params_int", '{"jsonrpc": "2.0", "method": "m", "params": 0}'),
    ("result_null", '{"jsonrpc": "2.0", "id": 1, "result": null}'),
    ("result_list", '{"jsonrpc": "2.0", "id": "a", "result": [1]}'),
    ("result_str", '{"jsonrpc": "2.0", "id": "a", "result": "r"}'),
    ("error_null", '{"jsonrpc": "2.0", "id": null, "error": null}'),
    ("error_list", '{"jsonrpc": "2.0", "id": 1, "error": []}'),
    ("error_str", '{"jsonrpc": "2.0", "id": 1, "error": "e"}'),
    ("error_empty", '{"jsonrpc": "2.0", "id": 1, "error": {}}'),
    ("error_no_message", '{"jsonrpc": "2.0", "id": 1, "error": {"code": 1}}'),
    ("error_message_int", _error("1", "2")),
    ("error_message_null", _error("1", "null")),
    ("error_id_missing", '{"jsonrpc": "2.0", "error": {"code": 1, "message": "m"}}'),
    (
        "error_id_list",
        '{"jsonrpc": "2.0", "id": [], "error": {"code": 1, "message": "m"}}',
    ),
    (
        "all_wrong",
        '{"jsonrpc": "1.0", "id": [1], "method": 3, "params": [], '
        '"result": 4, "error": 5}',
    ),
    ("long_object", '{"jsonrpc": "2.0", "padding": "%s"}' % ("p" * 80)),
    (
        "floats_in_repr",
        '{"x": [1e20, 1e-7, 0.1, -0.0, 1e16, 123456789.0, NaN, '
        "Infinity, -Infinity, 1e400]}",
    ),
    ("nested_repr", '{"a": {"b": [true, false, null, "s", 1.5]}, "c": []}'),
    # Each member valid.
    ("request", '{"jsonrpc": "2.0", "id": 1, "method": "m"}'),
    ("request_str_id", '{"jsonrpc": "2.0", "id": "abc", "method": "tools/list"}'),
    ("request_empty_id", '{"jsonrpc": "2.0", "id": "", "method": ""}'),
    ("request_zero_id", '{"jsonrpc": "2.0", "id": 0, "method": "m"}'),
    ("request_neg_id", '{"jsonrpc": "2.0", "id": -5, "method": "m"}'),
    ("request_big_id", '{"jsonrpc": "2.0", "id": %s, "method": "m"}' % ("9" * 40)),
    (
        "request_big_neg_id",
        '{"jsonrpc": "2.0", "id": -%s, "method": "m"}' % ("9" * 4299),
    ),
    (
        "request_params",
        '{"jsonrpc": "2.0", "id": 1, "method": "m", "params": {"a": [1, 2.5, '
        '{"b": null}], "c": "d"}}',
    ),
    (
        "request_params_empty",
        '{"jsonrpc": "2.0", "id": 1, "method": "m", "params": {}}',
    ),
    (
        "request_params_null",
        '{"jsonrpc": "2.0", "id": 1, "method": "m", "params": null}',
    ),
    (
        "request_extra",
        '{"id": 1, "x": [1], "method": "m", "jsonrpc": "2.0", "y": null}',
    ),
    ("request_and_result", '{"jsonrpc": "2.0", "id": 1, "method": "m", "result": {}}'),
    (
        "request_and_error",
        '{"jsonrpc": "2.0", "id": 1, "method": "m", '
        '"error": {"code": 1, "message": "m"}}',
    ),
    (
        "request_params_and_error",
        '{"jsonrpc": "2.0", "id": 1, "method": "m", "params": {}, '
        '"error": {"code": 1, "message": "m"}}',
    ),
    ("request_unicode", '{"jsonrpc": "2.0", "id": "%s", "method": "%s"}' % (_WIDE, _E)),
    ("notification", '{"jsonrpc": "2.0", "method": "notifications/initialized"}'),
    ("notification_params", '{"jsonrpc": "2.0", "method": "m", "params": {"x": 1}}'),
    ("notification_params_null", '{"jsonrpc": "2.0", "method": "m", "params": null}'),
    ("notification_bad_id", '{"jsonrpc": "2.0", "id": true, "method": "m"}'),
    ("notification_float_id", '{"jsonrpc": "2.0", "id": 1.0, "method": "m"}'),
    ("notification_null_id", '{"jsonrpc": "2.0", "id": null, "method": "m"}'),
    (
        "notification_and_result",
        '{"jsonrpc": "2.0", "id": null, "method": "m", "params": {}, "result": {}}',
    ),
    ("response", '{"jsonrpc": "2.0", "id": 1, "result": {}}'),
    (
        "response_result",
        '{"jsonrpc": "2.0", "id": "r", "result": {"tools": [], "x": 1.0}}',
    ),
    ("response_and_params", '{"jsonrpc": "2.0", "id": 1, "params": {}, "result": {}}'),
    (
        "response_and_bad_error",
        '{"jsonrpc": "2.0", "id": 1, "result": {}, "error": {}}',
    ),
    (
        "error",
        '{"jsonrpc": "2.0", "id": 1, "error": {"code": -32600, "message": "bad"}}',
    ),
    (
        "error_null_id",
        '{"jsonrpc": "2.0", "id": null, "error": {"code": 1, "message": "m"}}',
    ),
    ("error_data", _error("1", '"m"', ', "data": {"k": [1, "v"]}')),
    ("error_data_null", _error("1", '"m"', ', "data": null')),
    ("error_extra", _error("1", '"m"', ', "other": 1')),
    (
        "error_and_result",
        '{"jsonrpc": "2.0", "id": 1, "result": {}, '
        '"error": {"code": 1, "message": "m"}}',
    ),
    (
        "error_and_method",
        '{"jsonrpc": "2.0", "id": 1, "method": "m", "params": {}, '
        '"result": {}, "error": {"code": 1, "message": "m", "data": 1}}',
    ),
)

#: `ErrorData.code` (lax int) over each spelling.
CODES: tuple[str, ...] = (
    "0",
    "-1",
    "1" + "0" * 30,
    "true",
    "false",
    "1.0",
    "-0.0",
    "1.5",
    "-0.5",
    "1e20",
    "1e300",
    "9.2e18",
    "9223372036854775807.0",
    "-9223372036854775808.0",
    "-9223372036854774784.0",
    "NaN",
    "Infinity",
    "-Infinity",
    "null",
    "[]",
    "{}",
    '"12"',
    '" 12 "',
    '"\\u00a012\\u3000"',
    '"\\t\\n12\\r"',
    '"1_000"',
    '"1__0"',
    '"_1"',
    '"1_"',
    '"0x10"',
    '"1e3"',
    '"1.0"',
    '"1.00"',
    '"1."',
    '".0"',
    '"0.0"',
    '"00.0"',
    '"0_.0"',
    '"1_0.0_0"',
    '"1.0_0"',
    '"+5"',
    '"-5"',
    '"+-1"',
    '"-+1"',
    '"--1"',
    '"+"',
    '"-"',
    '""',
    '" "',
    '"0"',
    '"-0"',
    '"00012"',
    '"-00012"',
    '"0_0_1"',
    '"0-1"',
    '"-0-1"',
    '"-00"',
    '"0_"',
    '"12a"',
    '"\\u0661\\u0662"',
    '"\\uff11"',
    '"NaN"',
    '"Infinity"',
    '"9223372036854775807"',
    '"9223372036854775808"',
    '"-9223372036854775809"',
    '"999999999999999999"',
    '"1000000000000000000"',
    '"1_0000000000000000000"',
    '"1000000000000000000.000"',
    '"%s"' % ("1" * 4300),
    '"%s"' % ("1" * 4301),
    '"-%s"' % ("1" * 4299),
    '"-%s"' % ("1" * 4300),
    '" %s"' % ("1" * 4301),
    '"%sx"' % ("1" * 4301),
    '"%sx"' % ("1" * 4299),
    '"0%s"' % ("1" * 4301),
    '"1.%s"' % ("0" * 5000),
    '"%s.0"' % ("1" * 4301),
    '"+%s"' % ("1" * 4301),
    '"1_%s"' % ("1" * 4301),
)

ABSENT = object()

#: The matrix: each key's values, ABSENT for the key left out.
MATRIX: tuple[tuple[str, tuple[Any, ...]], ...] = (
    ("jsonrpc", (ABSENT, "2.0", "1.0", None)),
    ("id", (ABSENT, 7, "s", None, True, 1.0)),
    ("method", (ABSENT, "m", 5)),
    ("params", (ABSENT, {}, None, [])),
    ("result", (ABSENT, {"r": 1}, [])),
    (
        "error",
        (
            ABSENT,
            {"code": 1, "message": "e"},
            {"code": "x", "message": 1},
            None,
            {"code": 2.0, "message": "f", "data": [1]},
        ),
    ),
)


Piece = str | tuple[str, int]

#: The line pydantic-core writes after each error's ``[type=...]``.
URL_LINE = "    For further information visit "


def spell(text: str) -> Any:
    """``text`` as pieces, runs of 16 or more of one character as
    ``[c, n]``."""
    pieces: list[Piece] = []
    i = 0
    while i < len(text):
        j = i
        while j < len(text) and text[j] == text[i]:
            j += 1
        if j - i >= 16:
            pieces.append((text[i], j - i))
        elif pieces and isinstance(pieces[-1], str):
            pieces[-1] += text[i:j]
        else:
            pieces.append(text[i:j])
        i = j
    out = [p if isinstance(p, str) else [p[0], p[1]] for p in pieces]
    if not out:
        return ""
    return out[0] if len(out) == 1 and isinstance(out[0], str) else out


def unspell(spelled: Any) -> str:
    if isinstance(spelled, str):
        return spelled
    return "".join(p if isinstance(p, str) else p[0] * p[1] for p in spelled)


def _url() -> str:
    """The error URL's stem, pydantic's minor version in it."""
    return f"https://errors.pydantic.dev/{version_short()}/v/"


def _type_of(line: str) -> str | None:
    at = line.rfind("[type=")
    if at < 0:
        return None
    return line[at + len("[type=") :].split(",", 1)[0].split("]", 1)[0]


def restore(short: str, url: str) -> str:
    """The text ``short`` was cut from: each URL line put back."""
    out = []
    for line in short.split("\n"):
        out.append(line)
        kind = _type_of(line)
        if kind is not None:
            out.append(f"{URL_LINE}{url}{kind}")
    return "\n".join(out)


def shorten(text: str, url: str) -> str:
    """``text`` without its URL lines; ``restore`` gives it back."""
    short = "\n".join(
        line for line in text.split("\n") if not line.startswith(URL_LINE)
    )
    assert restore(short, url) == text, text
    return short


#: The characters past ASCII an input may hold: each assigned before
#: Unicode 14.0, or (U+0378) unassigned through 16.0, so its repr is the
#: same under Python 3.11 to 3.14.
STABLE_NON_ASCII = frozenset(
    "\u00a0\u00e9\u0378\u0661\u0662\u2028\u3000\ue000\ufeff\uff11\U0001f600"
)


def _stable(value: Any) -> None:
    """Refuse an input whose repr could follow the Python release."""
    work = [value]
    while work:
        v = work.pop()
        if isinstance(v, str):
            odd = {c for c in v if ord(c) > 0x7F} - STABLE_NON_ASCII
            assert not odd, f"a character whose repr may follow Python: {odd!r}"
        elif isinstance(v, list):
            work.extend(v)
        elif isinstance(v, dict):
            for k, item in v.items():
                work += [k, item]


def _dumps(value: Any) -> str:
    return json.dumps(value, ensure_ascii=True)


def answer(raw: Any) -> tuple[str, str]:
    """(kind or ``x``, the dump or the error text) of validating ``raw``."""
    try:
        message = jsonrpc_message_adapter.validate_python(raw, by_name=False)
    except ValidationError as e:
        return "x", str(e)
    return type(message).__name__, _dumps(message.model_dump(exclude_unset=True))


def _row(name: str, body: str) -> dict[str, Any]:
    raw = pydantic_core.from_json(body)
    _stable(raw)
    row: dict[str, Any] = {"name": name, "value": spell(_dumps(raw))}
    kind, text = answer(raw)
    if kind != "x":
        row["kind"], row["dump"] = kind, spell(text)
    elif len(text) > DIGEST_PAST:
        row["error_len"] = len(text)
        row["error_sha256"] = hashlib.sha256(text.encode("utf-8")).hexdigest()
    else:
        row["error"] = spell(shorten(text, _url()))
    return row


def _matrix_row() -> dict[str, Any]:
    digest = hashlib.sha256()
    kinds = []
    count = 0
    for values in itertools.product(*(vals for _, vals in MATRIX)):
        raw = {
            k: v for (k, _), v in zip(MATRIX, values, strict=True) if v is not ABSENT
        }
        # Through `from_json`, as the transport reads a body.
        raw = pydantic_core.from_json(json.dumps(raw))
        _stable(raw)
        kind, text = answer(raw)
        line = f"err {text}" if kind == "x" else f"ok {kind} {text}"
        digest.update(line.encode("utf-8") + b"\n")
        kinds.append(LETTERS.get(kind, "x"))
        count += 1
    spelled = [
        [key, [None if v is ABSENT else _dumps(v) for v in vals]]
        for key, vals in MATRIX
    ]
    return {
        "matrix": spelled,
        "count": count,
        "sha256": digest.hexdigest(),
        "kinds": "".join(kinds),
    }


def generate() -> dict[str, bytes]:
    rows = [_row(name, body) for name, body in CASES]
    rows += [_row(f"code_{i:02d}", _error(code)) for i, code in enumerate(CODES)]
    rows.append(_matrix_row())
    header = {
        "fixture": "mcp_message",
        "pydantic_core": pydantic_core.__version__,
        "digest_past": DIGEST_PAST,
        "url": _url(),
        "cases": len(rows),
    }
    return {"mcp_message.jsonl": jsonl([header, *rows])}
