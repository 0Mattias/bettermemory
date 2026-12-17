"""Fixture: the params models of the MCP handshake surface.

One file, ``mcp_params.jsonl``, one JSON object per line, keys sorted,
ASCII; gated on pydantic-core (``PYDANTIC_GATED``), since every answer is
pydantic-core 2.50.1's lax validation in Python mode. For a method of
``mcp_types.methods.CLIENT_REQUESTS`` or ``CLIENT_NOTIFICATIONS`` at a
handshake version and a params value, each row's ``verdicts`` holds three
letters: the surface's, whether ``validate_client_request`` (or
``validate_client_notification``) accepts it; the handler's, whether the
params model of the handler ``build_server``'s server registers for the
method accepts ``{} if params is None else params`` (for ``initialize``,
``ServerRunner._negotiate_initialize`` over ``params or {}``), ``-`` where
no handler validates; and both together. ``Y`` accepts, ``N`` refuses. Every handshake
version maps a method to the same ``_v2025_11_25`` class, which the
generator asserts, so a row names no version.

``params_sq`` is the params as ``json.dumps`` text with every double
quote written as a single quote (no params text holds one; absent: no
params); ``params_hex`` the text as hex where it holds a backslash (four
in the file, which the host-fact guard reads as a UNC path). A row with
``fill`` spells a long text: ``@@`` in the params text is replaced by
``prefix + unit * count + suffix`` before the text is read.

The ``sweep`` row pins a seeded sweep as a digest: for each method,
``per_method`` cases drawn by splitmix64 from ``seed`` (`_case`): a base
params value of the method mutated one to three times with values of
``palette`` under keys of ``keys``; the digest is the SHA-256 of the
verdicts in order, ``<method> <surface><handler>`` a line.
"""

from __future__ import annotations

import hashlib
import json
from typing import Any

from mcp.server.runner import ServerRunner
from mcp_types import methods
from mcp_types.version import HANDSHAKE_PROTOCOL_VERSIONS
from pydantic import ValidationError

from ._common import jsonl
from ._sandbox import world
from .gen_mcp import _server

MASK = (1 << 64) - 1
_VERSION = "2025-11-25"

REQUESTS = sorted(
    {m for m, v in methods.CLIENT_REQUESTS if v in HANDSHAKE_PROTOCOL_VERSIONS}
)
NOTIFICATIONS = sorted(
    {m for m, v in methods.CLIENT_NOTIFICATIONS if v in HANDSHAKE_PROTOCOL_VERSIONS}
)


class SplitMix:
    """splitmix64: the same draws in the generator and the native test."""

    def __init__(self, seed: int) -> None:
        self.state = seed & MASK

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)

    def below(self, n: int) -> int:
        return self.next() % n


def _one_class_per_method() -> None:
    for table, names in (
        (methods.CLIENT_REQUESTS, REQUESTS),
        (methods.CLIENT_NOTIFICATIONS, NOTIFICATIONS),
    ):
        for name in names:
            found = {table[(name, v)] for v in HANDSHAKE_PROTOCOL_VERSIONS}
            assert len(found) == 1, (name, found)


def _handler_types() -> dict[str, Any]:
    with world() as w, _server(w) as (server, _store, _cfg):
        low = server._lowlevel_server
        types = {
            m: e.params_type for m, e in low._request_handlers.items() if m in REQUESTS
        }
        assert not low._notification_handlers
    return types


def _surface(method: str, params: Any) -> bool:
    check = (
        methods.validate_client_request
        if method in REQUESTS
        else methods.validate_client_notification
    )
    try:
        check(method, _VERSION, params)
    except ValidationError:
        return False
    return True


def _handler(method: str, params: Any, types: dict[str, Any]) -> bool | None:
    try:
        if method == "initialize":
            ServerRunner._negotiate_initialize(params)
        elif method in types:
            types[method].model_validate(
                {} if params is None else params, by_name=False
            )
        else:
            return None
    except ValidationError:
        return False
    return True


_ABSENT = object()


def _text(value: Any) -> str:
    return json.dumps(value, ensure_ascii=True, separators=(",", ":"))


def _row(
    case: str,
    method: str,
    params: Any,
    types: dict[str, Any],
    fill: list[Any] | None = None,
) -> dict[str, Any]:
    row: dict[str, Any] = {"case": case, "method": method}
    value = None
    if params is not _ABSENT:
        text = _text(params)
        if fill is not None:
            row["fill"] = fill
            prefix, unit, count, suffix = fill
            value = json.loads(text.replace("@@", prefix + unit * count + suffix))
        else:
            value = json.loads(text)
        assert "'" not in text, text
        if "\\" in text:
            row["params_hex"] = text.encode("ascii").hex()
        else:
            row["params_sq"] = text.replace('"', "'")
    surface = _surface(method, value)
    handler = _handler(method, value, types)
    row["verdicts"] = _verdicts(surface, handler)
    return row


def _verdicts(surface: bool, handler: bool | None) -> str:
    """Surface, handler and both: ``Y`` or ``N``, ``-`` for no handler."""
    valid = surface and handler is not False
    mark = {None: "-", True: "Y", False: "N"}
    return f"{mark[surface]}{mark[handler]}{mark[valid]}"


def _set(base: Any, path: tuple[Any, ...], value: Any) -> Any:
    """A copy of ``base`` with ``value`` at ``path`` (``_ABSENT``: removed)."""
    out = json.loads(json.dumps(base))
    node = out
    for key in path[:-1]:
        node = node[key]
    if value is _ABSENT:
        node.pop(path[-1], None)
    else:
        node[path[-1]] = value
    return out


_INIT = {
    "protocolVersion": "v",
    "capabilities": {},
    "clientInfo": {"name": "c", "version": "1"},
}
_CAPS_FULL = {
    "elicitation": {"form": {}, "url": {}},
    "experimental": {"a": {"b": 1}},
    "roots": {"listChanged": True},
    "sampling": {"context": {}, "tools": {}},
    "tasks": {
        "cancel": {},
        "list": {},
        "requests": {"elicitation": {"create": {}}, "sampling": {"createMessage": {}}},
    },
    "extensions": {"e": {}},
}
_INIT_FULL = {
    "_meta": {"progressToken": 1, "x": None},
    "protocolVersion": "2024-11-05",
    "capabilities": _CAPS_FULL,
    "clientInfo": {
        "name": "c",
        "version": "1",
        "title": "t",
        "description": "d",
        "websiteUrl": "w",
        "icons": [{"src": "s", "mimeType": "m", "sizes": ["1x1"], "theme": "light"}],
    },
}
_CALL = {"name": "memory_show", "arguments": {"id": "x"}}
_ELICIT = {"action": "accept", "content": {"k": ["x"], "n": 1, "f": 0.5, "b": True}}
_ROOTS = {"roots": [{"uri": "file:///r", "name": "n"}]}
_MESSAGE = {
    "role": "user",
    "model": "m",
    "content": {"type": "text", "text": "t", "annotations": {"priority": 0.5}},
}
_TOOLS_MESSAGE = {
    "role": "assistant",
    "model": "m",
    "stopReason": "endTurn",
    "content": [
        {"type": "tool_use", "name": "n", "id": "i", "input": {}},
        {
            "type": "tool_result",
            "toolUseId": "i",
            "content": [
                {"type": "resource", "resource": {"uri": "u", "text": "t"}},
                {"type": "resource_link", "name": "n", "uri": "u", "size": 3},
                {"type": "image", "data": "d", "mimeType": "m"},
            ],
            "isError": False,
            "structuredContent": [1],
        },
    ],
}
_COMPLETE = {
    "ref": {"type": "ref/prompt", "name": "p"},
    "argument": {"name": "a", "value": "v"},
}
_PROGRESS = {"progressToken": "t", "progress": 0.5}
_PROGRESS_FULL = {**_PROGRESS, "total": 1, "message": "m", "_meta": {"a": 1}}

#: Each lax kind against one field: (slot, method, base, path).
_SLOTS: dict[str, tuple[str, Any, tuple[Any, ...]]] = {
    "str": ("initialize", _INIT, ("protocolVersion",)),
    "int": ("tools/call", {"name": "t", "task": {"ttl": 1}}, ("task", "ttl")),
    "float": ("notifications/progress", _PROGRESS, ("progress",)),
    "unit": (
        "tools/call",
        {"name": "t", "inputResponses": {"k": _MESSAGE}},
        ("inputResponses", "k", "content", "annotations", "priority"),
    ),
    "bool": (
        "initialize",
        _set(_INIT, ("capabilities",), {"roots": {}}),
        ("capabilities", "roots", "listChanged"),
    ),
    "token": ("ping", {"_meta": {}}, ("_meta", "progressToken")),
    "id": ("notifications/cancelled", {}, ("requestId",)),
    "dict": ("tools/call", _CALL, ("arguments",)),
    "list": ("initialize", _INIT, ("clientInfo", "icons")),
    "level": ("logging/setLevel", {"level": "info"}, ("level",)),
    "elicit": (
        "tools/call",
        {"name": "t", "inputResponses": {"k": {"action": "accept", "content": {}}}},
        ("inputResponses", "k", "content", "v"),
    ),
    "url": (
        "resources/read",
        {"uri": "u", "inputResponses": {"k": {"roots": [{"uri": "file:///x"}]}}},
        ("inputResponses", "k", "roots", 0, "uri"),
    ),
}

_NAN = float("nan")
_INF = float("inf")

_VALUES: dict[str, list[Any]] = {
    "str": ["x", "", "\ud800", "\u00e9", 1, 1.0, True, None, [], {}, ["x"], _ABSENT],
    "int": [
        True,
        0,
        -1,
        2**64,
        5.0,
        -0.0,
        5.5,
        1e20,
        2.0**63,
        2.0**63 - 1024,
        -(2.0**63),
        -(2.0**63) + 1024,
        _NAN,
        _INF,
        "5",
        " 5 ",
        "+5",
        "-5",
        "1_000",
        "1__0",
        "_1",
        "1_",
        "5.00",
        "5.",
        ".0",
        "5.5",
        "5.0_0",
        "1_.0",
        "1_0.0",
        "1e3",
        "0x10",
        "\uff15",
        "5\u00a0",
        "\u00855",
        "5\x1c",
        "5\u200b",
        "",
        "+",
        "+-1",
        "1 0",
        "\ud800",
        None,
        [],
        _ABSENT,
        # pydantic-core's strip_leading_zeros: a leading 0 and the run of
        # 0 and _ after it go, and what follows (a `-` included) is read
        # again.
        "0-1",
        "0__1",
        "0_-1",
        "+0-1",
        "-0__1",
        "0-1.0",
        "0-_1",
        "0__0",
        "0-0",
        "0__",
        "0-",
        "-0-1",
        "0+1",
        "0-01",
        "0__1__2",
        "0__1_",
        "0__.0",
        "-_1",
    ],
    "float": [
        0.5,
        1,
        True,
        -0.0,
        _NAN,
        -_INF,
        2**1024 - 2**970,
        2**1024 - 2**970 - 1,
        -(2**1024) + 2**970,
        "0.5",
        "1_0",
        " 1_0 ",
        "1_e5",
        "1._5",
        "i_nf",
        "inf_",
        "+inf",
        "-nan",
        "Infinity",
        "1.",
        ".5",
        "1e",
        "e5",
        "_1",
        "1__0",
        " _1",
        "1E+5",
        "0x1",
        "1\u2003",
        "\x1c1",
        "\uff11",
        "",
        "\ud800",
        None,
        {},
        _ABSENT,
    ],
    "unit": [
        0,
        1,
        2,
        -0.0,
        0.5,
        1.0000000000000002,
        -1e-300,
        _NAN,
        _INF,
        True,
        False,
        "0.5",
        "1.5",
        "-0",
        "nan",
        None,
        "x",
        [],
    ],
    "bool": [
        True,
        False,
        0,
        1,
        2,
        0.0,
        1.0,
        -0.0,
        0.5,
        "TRUE",
        "yes",
        "oN",
        "OFF",
        "t",
        "f",
        "Y",
        "n",
        "1",
        "0",
        "false",
        "no",
        " true",
        "tru",
        "1.0",
        "",
        "\ud800",
        None,
        [],
    ],
    "token": [
        "t",
        "",
        1,
        -1,
        2**64,
        True,
        1.0,
        1.5,
        _NAN,
        None,
        [],
        {},
        "1.5",
        _ABSENT,
    ],
    "id": ["r", 7, True, 7.0, 7.5, None, [], {}, _ABSENT],
    "dict": [{}, {"a": 1}, {"a": {"b": [1]}}, [], "x", 1, None, [["a", 1]], _ABSENT],
    "list": [
        [],
        [{"src": "s"}],
        [{"src": "s", "theme": "dark"}],
        [{"src": "s", "theme": "Light"}],
        [{"src": "s", "sizes": "1x1"}],
        [{"src": "s", "sizes": [1]}],
        [{"src": 1}],
        [{}],
        {"src": "s"},
        "s",
        None,
        [None],
    ],
    "level": [
        "alert",
        "critical",
        "debug",
        "emergency",
        "error",
        "info",
        "notice",
        "warning",
        "INFO",
        " info",
        "fatal",
        "",
        "\ud800",
        1,
        None,
        [],
        _ABSENT,
    ],
    "elicit": [
        "s",
        1,
        1.5,
        True,
        None,
        ["x"],
        [],
        [1],
        ["x", None],
        {},
        {"a": "b"},
        _NAN,
    ],
}

#: FileUrl over the `url` crate: what it accepts and where its host
#: parser refuses. Names starting ``idna_`` need UTS 46 processing.
_URLS: list[tuple[str, str]] = [
    ("triple_slash", "file:///x"),
    ("localhost", "file://localhost/x"),
    ("localhost_upper", "file://LOCALHOST/x"),
    ("scheme_upper", "FILE:///x"),
    ("no_slash", "file:x"),
    ("bare", "file:"),
    ("empty_host", "file://"),
    ("host", "file://h/x"),
    ("host_upper", "file://H/x"),
    ("host_space", "file://exa mple/"),
    ("host_pct_space", "file://a%20b/"),
    ("ipv6", "file://[::1]/"),
    ("ipv6_open", "file://[::1/"),
    ("ipv6_full", "file://[1:2:3:4:5:6:7:8]/"),
    ("ipv6_nine", "file://[1:2:3:4:5:6:7:8:9]/"),
    ("ipv6_two_gaps", "file://[1::2::3]/"),
    ("ipv6_v4", "file://[::ffff:1.2.3.4]/"),
    ("ipv6_v4_short", "file://[::1.2.3]/"),
    ("ipv6_v4_zero", "file://[::1.02.3.4]/"),
    ("ipv6_v4_big", "file://[::1.2.3.256]/"),
    ("ipv6_v4_late", "file://[1:2:3:4:5:6:7:1.2.3.4]/"),
    ("ipv6_trailing_gap", "file://[1:2:3:4:5:6:7::]/"),
    ("ipv6_colon_end", "file://[1:]/"),
    ("ipv6_lone_colon", "file://[:1]/"),
    ("ipv6_five_hex", "file://[12345::]/"),
    ("ipv6_empty", "file://[]/"),
    ("ipv6_future", "file://[v1.x]/"),
    ("ipv6_v4_six", "file://[1:2:3:4:5:6:1.2.3.4]/"),
    ("ipv6_gap_colon_end", "file://[::1:]/"),
    ("ipv6_eight_colon_end", "file://[1:2:3:4:5:6:7:8:]/"),
    ("ipv4", "file://1.2.3.4/"),
    ("ipv4_256", "file://1.2.3.256/"),
    ("ipv4_hex", "file://0x7f.1/"),
    ("ipv4_octal", "file://010.1/"),
    ("ipv4_octal_bad", "file://09.1/"),
    ("ipv4_one_big", "file://4294967295/"),
    ("ipv4_too_big", "file://4294967296/"),
    ("ipv4_huge", "file://999999999999/"),
    ("ipv4_five", "file://1.2.3.4.5/"),
    ("ipv4_dot", "file://1.2.3.4./"),
    ("ends_number", "file://a.1/"),
    ("ends_name", "file://1.a/"),
    ("ends_0x", "file://a.0x/"),
    ("ends_0x_dot", "file://a.0x./"),
    ("dots", "file://a..b/"),
    ("only_dot", "file://./"),
    ("pct_ff", "file://a%ff/"),
    ("pct_short", "file://a%2/"),
    ("pct_41", "file://a%41/"),
    ("pct_bracket", "file://%5b/"),
    ("pct_nul", "file://a%00b/"),
    ("lt", "file://a<b/"),
    ("caret", "file://a^b/"),
    ("pipe", "file://a|b/"),
    ("underscore", "file://a_b/"),
    ("tilde", "file://a~b/"),
    ("bang", "file://a!b/"),
    ("hyphen", "file://-a/"),
    ("port", "file://a:80/"),
    ("user", "file://u@h/"),
    ("drive", "file://c:/x"),
    ("drive_bar", "file://C|/x"),
    ("drive_slash", "file:/c:/x"),
    ("drive_long", "file://cc:/x"),
    ("backslashes", "file:\\/h\\x"),
    ("mixed_slashes", "file:/\\h/x"),
    ("padded", "  file:///x  "),
    ("tab", "fi\tle:///x"),
    ("tab_host", "file://a\tb/"),
    ("ctrl_host", "file://a\x01b/"),
    ("query", "file://h?x"),
    ("fragment", "file://h#x"),
    ("http", "http://x/"),
    ("relative", "x"),
    ("path", "/x"),
    ("empty", ""),
    ("bad_scheme", "fi le:///x"),
    ("surrogate_host", "file://\ud800/"),
    ("surrogate_path", "file:///\ud800"),
    ("path_unicode", "file:///\u00e9"),
    ("idna_n_tilde", "file://\u00f1/"),
    ("idna_pct_n_tilde", "file://%c3%b1/"),
    ("idna_xn_bad", "file://xn--a/"),
    ("idna_xn_good", "file://xn--nxa/"),
    ("idna_xn_empty", "file://xn--/"),
    ("idna_xn_upper", "file://XN--a/"),
    ("idna_xn_label", "file://a.xn--b/"),
    ("idna_fullwidth_colon", "file://a\uff1ab/"),
]


def _cases() -> list[tuple[str, str, Any, list[Any] | None]]:
    out: list[tuple[str, str, Any, list[Any] | None]] = []

    def add(case: str, method: str, params: Any, fill: list[Any] | None = None) -> None:
        out.append((case, method, params, fill))

    # No params, null, empty, and a value that is no object, per method.
    for method in REQUESTS + NOTIFICATIONS:
        add(f"{method}.absent", method, _ABSENT)
        add(f"{method}.null", method, None)
        add(f"{method}.empty", method, {})
        add(f"{method}.list", method, [])
    # One kind of field at a time.
    for kind, values in _VALUES.items():
        method, base, path = _SLOTS[kind]
        for i, value in enumerate(values):
            add(f"{kind}.{i}", method, _set(base, path, value))
    for name, url in _URLS:
        method, base, path = _SLOTS["url"]
        add(
            f"url.{name}" if not name.startswith("idna_") else name,
            method,
            _set(base, path, url),
        )
    # Texts too long to write out: the 4,300 characters of `str_as_int`.
    method, base, path = _SLOTS["int"]
    for i, (prefix, unit, count, suffix) in enumerate(
        [
            ("", "9", 4300, ""),
            ("", "9", 4301, ""),
            ("+", "9", 4300, ""),
            ("-", "9", 4299, ""),
            ("-", "9", 4300, ""),
            (" ", "9", 4300, " "),
            (" ", "9", 4301, ""),
            ("", "0", 4301, ""),
            ("-0", "9", 4299, ""),
            ("-0", "9", 4300, ""),
            ("0", "9", 4300, ""),
            ("0", "9", 4301, ""),
            ("", "9", 4299, "_9"),
            ("", "9", 4300, "_9"),
            ("-", "9", 4299, "_9"),
            ("", "9", 4300, ".000"),
            ("", "9", 4301, ".0"),
            ("", "9", 4300, "."),
            ("1", "_0", 2200, ""),
            ("1", "_0", 4300, ""),
            ("-", "0", 5000, ""),
            ("+", "0", 4400, "9"),
        ]
    ):
        fill = [prefix, unit, count, suffix]
        add(f"int_fill.{i}", method, _set(base, path, "@@"), fill)
    for prefix, unit, count, suffix in [
        ("", "9", 400, ""),
        ("1", "0", 308, ""),
        ("", "9", 5000, ""),
    ]:
        add(
            f"float_fill.{unit}.{count}",
            "notifications/progress",
            _set(_PROGRESS, ("progress",), "@@"),
            [prefix, unit, count, suffix],
        )
    add(
        "float_int_400_digits",
        "notifications/progress",
        _set(_PROGRESS, ("progress",), 10**400),
    )

    # initialize: each member, aliases only, extra keys, nested capabilities.
    add("initialize.minimal", "initialize", _INIT)
    add("initialize.full", "initialize", _INIT_FULL)
    add("initialize.extra_key", "initialize", {**_INIT, "extra": [1]})
    add(
        "initialize.snake_names",
        "initialize",
        {
            "protocol_version": "v",
            "capabilities": {},
            "client_info": {"name": "c", "version": "1"},
        },
    )
    for key in ("protocolVersion", "capabilities", "clientInfo"):
        add(f"initialize.{key}_missing", "initialize", _set(_INIT, (key,), _ABSENT))
        add(f"initialize.{key}_null", "initialize", _set(_INIT, (key,), None))
    for key in ("name", "version"):
        add(
            f"initialize.client_{key}_missing",
            "initialize",
            _set(_INIT, ("clientInfo", key), _ABSENT),
        )
        add(
            f"initialize.client_{key}_null",
            "initialize",
            _set(_INIT, ("clientInfo", key), None),
        )
        add(
            f"initialize.client_{key}_int",
            "initialize",
            _set(_INIT, ("clientInfo", key), 1),
        )
    for key in ("title", "description", "websiteUrl"):
        add(
            f"initialize.client_{key}_int",
            "initialize",
            _set(_INIT, ("clientInfo", key), 1),
        )
        add(
            f"initialize.client_{key}_null",
            "initialize",
            _set(_INIT, ("clientInfo", key), None),
        )
    add("initialize.client_info_list", "initialize", _set(_INIT, ("clientInfo",), []))
    add(
        "initialize.client_info_snake",
        "initialize",
        _set(_INIT, ("clientInfo",), {"name": "c", "version": "1", "website_url": 1}),
    )
    add(
        "initialize.capabilities_list", "initialize", _set(_INIT, ("capabilities",), [])
    )
    add(
        "initialize.capabilities_full",
        "initialize",
        _set(_INIT, ("capabilities",), _CAPS_FULL),
    )
    add(
        "initialize.capabilities_unknown",
        "initialize",
        _set(_INIT, ("capabilities",), {"zzz": 1}),
    )
    for path in [
        ("elicitation",),
        ("elicitation", "form"),
        ("elicitation", "url"),
        ("experimental",),
        ("experimental", "a"),
        ("roots",),
        ("sampling",),
        ("sampling", "context"),
        ("sampling", "tools"),
        ("tasks",),
        ("tasks", "cancel"),
        ("tasks", "list"),
        ("tasks", "requests"),
        ("tasks", "requests", "elicitation"),
        ("tasks", "requests", "elicitation", "create"),
        ("tasks", "requests", "sampling"),
        ("tasks", "requests", "sampling", "createMessage"),
        ("extensions",),
        ("extensions", "e"),
    ]:
        label = ".".join(path)
        for name, value in (
            [("null", None), ("int", 1)] if len(path) == 1 else [("int", 1)]
        ):
            caps: Any = value
            for key in reversed(path):
                caps = {key: caps}
            add(
                f"initialize.caps.{label}.{name}",
                "initialize",
                _set(_INIT, ("capabilities",), caps),
            )
    add(
        "initialize.meta_token_null",
        "initialize",
        _set(_INIT, ("_meta",), {"progressToken": None}),
    )
    add("initialize.meta_list", "initialize", _set(_INIT, ("_meta",), []))
    add(
        "initialize.version_surrogate",
        "initialize",
        _set(_INIT, ("protocolVersion",), "\ud800"),
    )

    # _meta on a request: the surface's Meta takes None, the handler's not.
    for method in ("ping", "tools/list", "resources/subscribe", "logging/setLevel"):
        base = {
            "tools/list": {},
            "resources/subscribe": {"uri": "u"},
            "logging/setLevel": {"level": "info"},
        }.get(method, {})
        add(
            f"{method}.meta_token_null",
            method,
            {**base, "_meta": {"progressToken": None}},
        )
        add(
            f"{method}.meta_snake_null",
            method,
            {**base, "_meta": {"progress_token": None}},
        )
        add(f"{method}.meta_float", method, {**base, "_meta": {"progressToken": 1.5}})
        add(
            f"{method}.meta_extra",
            method,
            {**base, "_meta": {"x": [1], "progressToken": "t"}},
        )
        add(f"{method}.meta_text", method, {**base, "_meta": "m"})
        add(f"{method}.meta_null", method, {**base, "_meta": None})
    for method in (
        "tools/list",
        "prompts/list",
        "resources/list",
        "resources/templates/list",
    ):
        for name, value in [("text", "c"), ("int", 5), ("null", None), ("list", ["c"])]:
            add(f"{method}.cursor_{name}", method, {"cursor": value})
    # tools/call.
    add("tools/call.minimal", "tools/call", {"name": "t"})
    add("tools/call.arguments_null", "tools/call", {"name": "t", "arguments": None})
    add("tools/call.name_missing", "tools/call", {"arguments": {}})
    add("tools/call.name_int", "tools/call", {"name": 5})
    add("tools/call.task_null", "tools/call", {"name": "t", "task": None})
    add("tools/call.task_empty", "tools/call", {"name": "t", "task": {}})
    add("tools/call.task_int", "tools/call", {"name": "t", "task": 1})
    add("tools/call.request_state", "tools/call", {"name": "t", "requestState": "s"})
    add("tools/call.request_state_int", "tools/call", {"name": "t", "requestState": 1})
    add(
        "tools/call.request_state_null",
        "tools/call",
        {"name": "t", "requestState": None},
    )
    # inputResponses: the handler's alone; each member and its breakages.
    responses = {
        "elicit": _ELICIT,
        "roots": _ROOTS,
        "message": _MESSAGE,
        "tools_message": _TOOLS_MESSAGE,
        "empty": {},
        "list": [],
        "text": "x",
        "null": None,
        "elicit_bad_action": {"action": "maybe"},
        "elicit_content_dict": {"action": "accept", "content": {"a": {}}},
        "elicit_content_null": {"action": "decline", "content": None},
        "roots_empty": {"roots": []},
        "roots_null": {"roots": None},
        "roots_no_uri": {"roots": [{"name": "n"}]},
        "roots_http": {"roots": [{"uri": "http://x/"}]},
        "message_no_model": {"role": "user", "content": {"type": "text", "text": "t"}},
        "message_bad_role": {**_MESSAGE, "role": "system"},
        "message_untyped": {**_MESSAGE, "content": {"text": "t"}},
        "message_type_null": {**_MESSAGE, "content": {"type": None, "text": "t"}},
        "message_image": {
            **_MESSAGE,
            "content": {"type": "image", "data": "d", "mimeType": "m"},
        },
        "message_audio_no_mime": {
            **_MESSAGE,
            "content": {"type": "audio", "data": "d"},
        },
        "message_tool_use": {
            **_MESSAGE,
            "content": {"type": "tool_use", "name": "n", "id": "i", "input": {}},
        },
        "message_list": {**_MESSAGE, "content": [{"type": "text", "text": "t"}]},
        "message_empty_list": {**_MESSAGE, "content": []},
        "message_stop_other": {**_MESSAGE, "stopReason": "other"},
        "message_stop_int": {**_MESSAGE, "stopReason": 1},
        "message_audience": {
            **_MESSAGE,
            "content": {
                "type": "text",
                "text": "t",
                "annotations": {"audience": ["user", "assistant"]},
            },
        },
        "message_audience_bad": {
            **_MESSAGE,
            "content": {
                "type": "text",
                "text": "t",
                "annotations": {"audience": ["robot"]},
            },
        },
        "message_modified_int": {
            **_MESSAGE,
            "content": {
                "type": "text",
                "text": "t",
                "annotations": {"lastModified": 1},
            },
        },
        "tool_result_bare": {
            **_MESSAGE,
            "content": {"type": "tool_result", "toolUseId": "i"},
        },
        "tool_result_content_null": {
            **_MESSAGE,
            "content": {"type": "tool_result", "toolUseId": "i", "content": None},
        },
        "tool_result_bad_block": {
            **_MESSAGE,
            "content": [
                {"type": "tool_result", "toolUseId": "i", "content": [{"type": "nope"}]}
            ],
        },
        "tool_result_link_size": {
            **_MESSAGE,
            "content": [
                {
                    "type": "tool_result",
                    "toolUseId": "i",
                    "content": [{"name": "n", "uri": "u", "size": "3"}],
                }
            ],
        },
        "tool_result_link_size_bad": {
            **_MESSAGE,
            "content": [
                {
                    "type": "tool_result",
                    "toolUseId": "i",
                    "content": [{"name": "n", "uri": "u", "size": 3.5}],
                }
            ],
        },
        "tool_result_link_icons": {
            **_MESSAGE,
            "content": [
                {
                    "type": "tool_result",
                    "toolUseId": "i",
                    "content": [{"name": "n", "uri": "u", "icons": [{"src": 1}]}],
                }
            ],
        },
        "tool_result_blob": {
            **_MESSAGE,
            "content": [
                {
                    "type": "tool_result",
                    "toolUseId": "i",
                    "content": [{"resource": {"uri": "u", "blob": "b"}}],
                }
            ],
        },
        "tool_result_resource_bare": {
            **_MESSAGE,
            "content": [
                {
                    "type": "tool_result",
                    "toolUseId": "i",
                    "content": [{"resource": {"uri": "u"}}],
                }
            ],
        },
        "tool_result_error_text": {
            **_MESSAGE,
            "content": [{"type": "tool_result", "toolUseId": "i", "isError": "yes"}],
        },
        "tool_result_error_bad": {
            **_MESSAGE,
            "content": [{"type": "tool_result", "toolUseId": "i", "isError": "maybe"}],
        },
        "tool_use_no_input": {
            **_MESSAGE,
            "content": [{"type": "tool_use", "name": "n", "id": "i"}],
        },
    }
    for name, value in responses.items():
        add(
            f"tools/call.inputs.{name}",
            "tools/call",
            {"name": "t", "inputResponses": {"k": value}},
        )
    add("tools/call.inputs_null", "tools/call", {"name": "t", "inputResponses": None})
    add(
        "tools/call.inputs_list",
        "tools/call",
        {"name": "t", "inputResponses": [_ELICIT]},
    )
    add(
        "tools/call.inputs_two",
        "tools/call",
        {"name": "t", "inputResponses": {"a": _ELICIT, "b": {"action": 1}}},
    )
    for method, base in (
        ("prompts/get", {"name": "p"}),
        ("resources/read", {"uri": "u"}),
    ):
        add(
            f"{method}.inputs_elicit",
            method,
            {**base, "inputResponses": {"k": _ELICIT}},
        )
        add(f"{method}.inputs_bad", method, {**base, "inputResponses": {"k": {}}})
        add(f"{method}.request_state_int", method, {**base, "requestState": 1})
    # prompts/get and the uri methods.
    add("prompts/get.arguments", "prompts/get", {"name": "p", "arguments": {"a": "b"}})
    add(
        "prompts/get.arguments_int", "prompts/get", {"name": "p", "arguments": {"a": 1}}
    )
    add(
        "prompts/get.arguments_null_value",
        "prompts/get",
        {"name": "p", "arguments": {"a": None}},
    )
    add("prompts/get.name_null", "prompts/get", {"name": None})
    for method in ("resources/read", "resources/subscribe", "resources/unsubscribe"):
        add(f"{method}.uri", method, {"uri": "file:///x"})
        add(f"{method}.uri_any_text", method, {"uri": "not a url"})
        add(f"{method}.uri_int", method, {"uri": 1})
        add(f"{method}.uri_null", method, {"uri": None})
    # completion/complete: the ref union, the argument, the context.
    add("complete.prompt", "completion/complete", _COMPLETE)
    add(
        "complete.resource",
        "completion/complete",
        {**_COMPLETE, "ref": {"type": "ref/resource", "uri": "u"}},
    )
    for name, ref in [
        ("prompt_titled", {"type": "ref/prompt", "name": "p", "title": "t"}),
        ("prompt_title_int", {"type": "ref/prompt", "name": "p", "title": 1}),
        ("prompt_with_uri", {"type": "ref/prompt", "uri": "u"}),
        ("resource_with_name", {"type": "ref/resource", "name": "p"}),
        ("untyped", {"name": "p", "uri": "u"}),
        ("other_type", {"type": "ref/other", "name": "p", "uri": "u"}),
        ("both", {"type": "ref/prompt", "name": "p", "uri": "u"}),
        ("null", None),
        ("list", []),
    ]:
        add(f"complete.ref_{name}", "completion/complete", {**_COMPLETE, "ref": ref})
    for name, argument in [
        ("no_value", {"name": "a"}),
        ("value_int", {"name": "a", "value": 1}),
        ("null", None),
        ("extra", {"name": "a", "value": "v", "x": 1}),
    ]:
        add(
            f"complete.argument_{name}",
            "completion/complete",
            {**_COMPLETE, "argument": argument},
        )
    add("complete.argument_missing", "completion/complete", {"ref": _COMPLETE["ref"]})
    add(
        "complete.ref_missing",
        "completion/complete",
        {"argument": _COMPLETE["argument"]},
    )
    for name, context in [
        ("arguments", {"arguments": {"x": "y"}}),
        ("arguments_int", {"arguments": {"x": 1}}),
        ("empty", {}),
        ("null", None),
        ("text", "c"),
    ]:
        add(
            f"complete.context_{name}",
            "completion/complete",
            {**_COMPLETE, "context": context},
        )
    # Notifications.
    add("initialized.meta", "notifications/initialized", {"_meta": {"a": 1}})
    add("initialized.meta_int", "notifications/initialized", {"_meta": 5})
    add("initialized.meta_null", "notifications/initialized", {"_meta": None})
    add("initialized.extra", "notifications/initialized", {"x": 1})
    add("roots_changed.meta_list", "notifications/roots/list_changed", {"_meta": []})
    add(
        "cancelled.full",
        "notifications/cancelled",
        {"requestId": "r", "reason": "x", "_meta": {}},
    )
    add("cancelled.reason_int", "notifications/cancelled", {"reason": 1})
    add("progress.full", "notifications/progress", _PROGRESS_FULL)
    for key in ("progress", "progressToken"):
        add(
            f"progress.{key}_missing",
            "notifications/progress",
            _set(_PROGRESS, (key,), _ABSENT),
        )
        add(
            f"progress.{key}_null",
            "notifications/progress",
            _set(_PROGRESS, (key,), None),
        )
    add(
        "progress.total_text",
        "notifications/progress",
        _set(_PROGRESS, ("total",), "x"),
    )
    add(
        "progress.total_null",
        "notifications/progress",
        _set(_PROGRESS, ("total",), None),
    )
    add(
        "progress.message_int",
        "notifications/progress",
        _set(_PROGRESS, ("message",), 1),
    )
    add(
        "progress.token_bool",
        "notifications/progress",
        _set(_PROGRESS, ("progressToken",), True),
    )
    add(
        "progress.token_float",
        "notifications/progress",
        _set(_PROGRESS, ("progressToken",), 2.0),
    )
    return out


#: The sweep's draws.
SEED = 0x6D63705F706172
PER_METHOD = 400

_BASES: dict[str, list[Any]] = {
    "initialize": [_INIT, _INIT_FULL],
    "ping": [{}, {"_meta": {"progressToken": "t", "x": 1}}],
    "prompts/list": [{}, {"cursor": "c", "_meta": {}}],
    "resources/list": [{}, {"cursor": "c"}],
    "resources/templates/list": [{}, {"_meta": {"progressToken": 3}}],
    "tools/list": [{}, {"cursor": "c", "_meta": {"progressToken": 1}}],
    "tools/call": [
        _CALL,
        {"name": "t", "task": {"ttl": 5}, "_meta": {"progressToken": 2}},
        {
            "name": "t",
            "requestState": "s",
            "inputResponses": {
                "a": _ELICIT,
                "b": _ROOTS,
                "c": _MESSAGE,
                "d": _TOOLS_MESSAGE,
            },
        },
    ],
    "prompts/get": [
        {"name": "p", "arguments": {"a": "b"}},
        {"name": "p", "inputResponses": {"k": _ROOTS}},
    ],
    "resources/read": [{"uri": "u"}, {"uri": "u", "inputResponses": {"k": _MESSAGE}}],
    "resources/subscribe": [{"uri": "file:///x"}],
    "resources/unsubscribe": [{"uri": "file:///x", "_meta": {}}],
    "logging/setLevel": [{"level": "info"}],
    "completion/complete": [
        _COMPLETE,
        {
            **_COMPLETE,
            "ref": {"type": "ref/resource", "uri": "u"},
            "context": {"arguments": {"x": "y"}},
        },
    ],
    "notifications/initialized": [{}, {"_meta": {"a": 1}}],
    "notifications/cancelled": [{"requestId": 1, "reason": "r"}],
    "notifications/progress": [_PROGRESS_FULL],
    "notifications/roots/list_changed": [{}],
}

_PALETTE: list[Any] = [
    None,
    True,
    False,
    0,
    1,
    -1,
    2,
    2**64,
    1.0,
    0.5,
    1.5,
    -0.0,
    1e20,
    _NAN,
    _INF,
    "",
    "x",
    "1",
    " 1 ",
    "1_0",
    "1.0",
    "0.5",
    "1.5",
    "true",
    "yes",
    "off",
    "light",
    "info",
    "user",
    "assistant",
    "accept",
    "text",
    "ref/prompt",
    "ref/resource",
    "tool_result",
    "file:///x",
    "file://h/x",
    "file://a b/",
    "file://1.2.3.256/",
    "file://[::1]/",
    "2025-11-25",
    "\ud800",
    {},
    [],
    ["x"],
    [1],
    {"a": 1},
    {"a": {}},
    {"name": "n", "version": "v"},
    {"type": "text", "text": "t"},
    {"action": "accept"},
    {"src": "s"},
    {"uri": "file:///r"},
    [{"uri": "file:///r"}],
    {"type": "ref/prompt", "name": "p"},
]

_KEYS: list[str] = [
    "_meta",
    "progressToken",
    "progress_token",
    "cursor",
    "name",
    "arguments",
    "task",
    "ttl",
    "uri",
    "level",
    "argument",
    "value",
    "ref",
    "type",
    "title",
    "context",
    "protocolVersion",
    "protocol_version",
    "capabilities",
    "clientInfo",
    "client_info",
    "version",
    "icons",
    "src",
    "sizes",
    "theme",
    "mimeType",
    "elicitation",
    "experimental",
    "roots",
    "listChanged",
    "sampling",
    "tasks",
    "requests",
    "extensions",
    "inputResponses",
    "requestState",
    "role",
    "content",
    "model",
    "action",
    "annotations",
    "priority",
    "audience",
    "data",
    "toolUseId",
    "isError",
    "structuredContent",
    "input",
    "id",
    "resource",
    "text",
    "blob",
    "size",
    "reason",
    "requestId",
    "progress",
    "total",
    "message",
    "x",
]


def _mutate(v: Any, rng: SplitMix, palette: list[str]) -> Any:
    """One mutation somewhere in ``v``, its draws in this order."""
    if isinstance(v, (dict, list)) and v and rng.below(3) != 0:
        if isinstance(v, dict):
            key = list(v)[rng.below(len(v))]
            v[key] = _mutate(v[key], rng, palette)
        else:
            i = rng.below(len(v))
            v[i] = _mutate(v[i], rng, palette)
        return v
    op = rng.below(4)
    if op == 1 and isinstance(v, dict) and v:
        del v[list(v)[rng.below(len(v))]]
        return v
    if op == 2 and isinstance(v, dict):
        key = _KEYS[rng.below(len(_KEYS))]
        value = json.loads(palette[rng.below(len(palette))])
        v[key] = value
        return v
    if op == 2 and isinstance(v, list):
        v.append(json.loads(palette[rng.below(len(palette))]))
        return v
    if op == 3:
        return [v]
    return json.loads(palette[rng.below(len(palette))])


def _case(rng: SplitMix, bases: list[str], palette: list[str]) -> Any:
    """A sweep case: no params one time in sixteen, else a base mutated."""
    if rng.below(16) == 0:
        return None
    v = json.loads(bases[rng.below(len(bases))])
    for _ in range(1 + rng.below(3)):
        v = _mutate(v, rng, palette)
    return v


def _sweep(types: dict[str, Any]) -> dict[str, Any]:
    rng = SplitMix(SEED)
    palette = [_text(p) for p in _PALETTE]
    bases = {m: [_text(b) for b in bs] for m, bs in _BASES.items()}
    lines = []
    counts = {"valid": 0, "refused": 0}
    for method in REQUESTS + NOTIFICATIONS:
        for _ in range(PER_METHOD):
            params = _case(rng, bases[method], palette)
            surface = _surface(method, params)
            handler = _handler(method, params, types)
            lines.append(f"{method} {_verdicts(surface, handler)[:2]}")
            counts["valid" if surface and handler is not False else "refused"] += 1
    digest = hashlib.sha256("\n".join(lines).encode("ascii")).hexdigest()
    return {
        "kind": "sweep",
        "seed": SEED,
        "per_method": PER_METHOD,
        "methods": REQUESTS + NOTIFICATIONS,
        "bases": bases,
        "palette_hex": [p.encode("ascii").hex() for p in palette],
        "keys": _KEYS,
        "count": len(lines),
        "counts": counts,
        "sha256": digest,
    }


def generate() -> dict[str, bytes]:
    _one_class_per_method()
    types = _handler_types()
    assert sorted(types) == sorted(
        {
            "ping",
            "prompts/list",
            "prompts/get",
            "resources/list",
            "resources/templates/list",
            "resources/read",
            "tools/list",
            "tools/call",
        }
    ), sorted(types)
    rows = [
        _row(case, method, params, types, fill)
        for case, method, params, fill in _cases()
    ]
    names = [r["case"] for r in rows]
    assert len(set(names)) == len(names)
    sweep = _sweep(types)
    header = {
        "fixture": "mcp_params",
        "read": (
            "Per row: whether the 2025 surface model (validate_client_request or "
            "validate_client_notification) and the served handler's params model "
            "accept the params, and both together: verdicts, Y or N, - where no "
            "handler validates. params_sq is JSON text with single quotes for "
            "double quotes (params_hex where it holds a backslash; absent: no "
            "params); fill spells @@ as prefix + unit * count + suffix. The "
            "sweep row pins seeded mutations by digest."
        ),
        "requests": REQUESTS,
        "notifications": NOTIFICATIONS,
        "rows": len(rows),
    }
    return {"mcp_params.jsonl": jsonl([header, *rows, sweep])}
