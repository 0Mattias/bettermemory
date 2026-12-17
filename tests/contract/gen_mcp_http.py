"""Fixture: the daemon's ``/mcp`` route as mcp 2.3.0's streamable HTTP app
answers it (``mcp_http.jsonl``, ungated).

The native build reads it in
``native/crates/bettermemory-core/src/mcp_http.rs`` (the reply) and in the
serve crate's ``mcp`` service (the reply on the wire). The app is the real
``daemon.build_app`` over a sandbox store, with ``bettermemory.__version__``
set to ``0.0.0+fixture`` while it is built (``build_server`` reads it), the
daemon's port 7397, and its lifespan running inside Starlette's
``TestClient``. Each row is one ASGI request sent through that client's
event loop (``client.portal``), so the headers are exactly the row's: the
app is ``streamable_http_app(stateless_http=True, json_response=True,
host="127.0.0.1")`` behind the daemon's three checks, which every row
passes (a loopback Host with the port, the token).

A row: ``m`` the method; ``h`` the header pairs in order (latin-1, names
lowercased, as uvicorn hands them); the body as ``b`` (its bytes as
latin-1 text, long runs spelled ``[unit, count]``, sent as one message;
``b_hex`` its hex where it holds two backslashes in a row) or as
``chunks`` (``[n, more_body]`` messages of ``n`` bytes ``x``, ``"d"``
a disconnect), a disconnect following once the script runs out; ``r``
the reply: status ``s``, the headers ``h`` in order and the body ``b``
(UTF-8 text, or ``b_hex`` its hex where it holds two backslashes in a
row). ``x_parse`` is ``str()`` of the ``ValueError`` that
``pydantic_core.from_json(body)`` raised, where it raised, computed here
apart from the app, so a test can feed it to the argument the native reply
takes for the parser; ``x_valid`` marks a value that
``jsonrpc_message_adapter.validate_python(value, by_name=False)`` refused,
and ``x_valid_len`` is the length of that ``ValidationError``'s ``str()``,
which the reply's message holds after ``Validation error: ``.

``owner`` names the unit a row's answer belongs to where the native reply
does not build it yet: ``mcp_envelope_text`` (the validation text, which
the test still passes in from ``x_valid``), ``mcp_args`` (a ``tools/call``
whose arguments the argument models judge), ``mcp_rest`` (``prompts/get``),
``mcp_modern`` (an ``mcp-protocol-version`` header outside the handshake
versions) and ``mcp_http_sse`` (a GET that opens the event stream).
"""

from __future__ import annotations

import json
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

import anyio
import bettermemory
import pydantic_core
from mcp_types import jsonrpc_message_adapter
from pydantic import ValidationError
from starlette.testclient import TestClient

from bettermemory import identity
from bettermemory.daemon import build_app
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world
from .gen_daemon import _config

FILE = "mcp_http.jsonl"
TOKEN = "fixture-token-not-a-secret"
VERSION = "0.0.0+fixture"
PORT = 7397
BASE = f"http://127.0.0.1:{PORT}"
HOST = f"127.0.0.1:{PORT}"
AUTH = f"Bearer {TOKEN}"
CAP = 4 * 1024 * 1024
JSON = "application/json"
BOTH = "application/json, text/event-stream"


def _spell(text: str) -> str | list[list[Any]]:
    """`text`, or where it is long, its pieces ``[unit, count]``: a run of
    one character 16 times or more is one piece, the rest pieces of 1."""
    if len(text) <= 64:
        return text
    pieces: list[list[Any]] = []
    i = 0
    plain = ""
    while i < len(text):
        j = i
        while j < len(text) and text[j] == text[i]:
            j += 1
        if j - i >= 16:
            if plain:
                pieces.append([plain, 1])
                plain = ""
            pieces.append([text[i], j - i])
        else:
            plain += text[i:j]
        i = j
    if plain:
        pieces.append([plain, 1])
    return pieces


def _msg(**fields: Any) -> bytes:
    return json.dumps(fields, separators=(",", ":"), ensure_ascii=False).encode()


def _req(method: str, rid: Any = 1, params: Any = None, **extra: Any) -> bytes:
    body: dict[str, Any] = {"jsonrpc": "2.0", "id": rid, "method": method}
    if params is not None:
        body["params"] = params
    body.update(extra)
    return json.dumps(body, separators=(",", ":"), ensure_ascii=False).encode()


def _init(version: str = "2025-06-18", rid: Any = 1) -> bytes:
    return _req(
        "initialize",
        rid,
        {
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": {"name": "fixture", "version": "0"},
        },
    )


PING = _req("ping")


def _headers(
    *,
    ct: str | None = JSON,
    accept: str | None = BOTH,
    host: str = HOST,
    extra: list[list[str]] | None = None,
) -> list[list[str]]:
    out = [["host", host], ["authorization", AUTH]]
    if ct is not None:
        out.append(["content-type", ct])
    if accept is not None:
        out.append(["accept", accept])
    return out + (extra or [])


# (case, method, headers, body bytes or chunk script, content-length or
# None for the body's own or False for none, owner)
Case = tuple[str, str, list[list[str]], Any, Any, str | None]


def _cases() -> Iterator[Case]:
    h = _headers
    # The body cap, before anything else.
    yield "cap.declared_over", "POST", h(), PING, str(CAP + 1), None
    yield "cap.declared_at", "POST", h(), PING, str(CAP), None
    yield "cap.declared_unparsable", "POST", h(), PING, "abc", None
    yield "cap.declared_spaces", "POST", h(), PING, f" {CAP + 1}\t", None
    yield "cap.declared_nbsp", "POST", h(), PING, f"\xa0{CAP + 1}\x85", None
    yield "cap.declared_fs", "POST", h(), PING, f"\x1c{CAP + 1}", None
    yield "cap.declared_underscores", "POST", h(), PING, "4_194_305", None
    yield "cap.declared_plus", "POST", h(), PING, f"+{CAP + 1}", None
    yield "cap.declared_negative", "POST", h(), PING, "-1", None
    yield "cap.declared_huge", "POST", h(), PING, "9" * 40, None
    yield "cap.declared_double_underscore", "POST", h(), PING, "4__194_305", None
    # Only the first Content-Length is read.
    first_over = h(extra=[["content-length", "99999999"]])
    yield "cap.first_of_two_over", "POST", first_over, PING, None, None
    first_small = h(extra=[["content-length", str(len(PING))]])
    yield "cap.first_of_two_small", "POST", first_small, PING, str(CAP + 1), None
    yield "cap.streamed_over", "POST", h(), [[CAP, True], [1, False]], False, None
    yield "cap.streamed_at", "POST", h(), [[CAP - 1, True], [1, False]], False, None
    yield "cap.streamed_one_chunk", "POST", h(), [[CAP + 1, False]], False, None
    yield "cap.lying_length", "POST", h(), [[CAP + 1, False]], "10", None
    yield (
        "cap.before_host",
        "POST",
        h(host="localhost"),
        [[CAP + 1, False]],
        False,
        None,
    )
    yield "cap.before_content_type", "POST", h(ct=None), [[CAP + 1, False]], False, None
    modern = h(extra=[["mcp-protocol-version", "2026-07-28"]])
    yield "cap.before_era", "POST", modern, [[CAP + 1, False]], False, None
    yield "cap.on_get", "GET", h(ct=None, accept=JSON), [[CAP + 1, False]], False, None
    yield "cap.on_delete", "DELETE", h(ct=None), None, str(CAP + 1), None
    # The era, by the mcp-protocol-version header.
    for version in ("2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"):
        era = h(extra=[["mcp-protocol-version", version]])
        yield f"era.{version}.ping", "POST", era, PING, None, None
    era = h(extra=[["mcp-protocol-version", "2024-11-05"]])
    yield "era.2024-11-05.initialize", "POST", era, _init("2025-06-18"), None, None
    for name, version in (
        ("modern", "2026-07-28"),
        ("unknown", "2099-01-01"),
        ("empty", ""),
        ("spaced", "2025-06-18 "),
    ):
        era = h(extra=[["mcp-protocol-version", version]])
        yield f"era.{name}", "POST", era, PING, None, "mcp_modern"
    first = h(
        extra=[
            ["mcp-protocol-version", "2025-06-18"],
            ["mcp-protocol-version", "2026-07-28"],
        ]
    )
    yield "era.first_header", "POST", first, PING, None, None
    bad_first = h(host="localhost", extra=[["mcp-protocol-version", "2026-07-28"]])
    yield "era.before_host", "POST", bad_first, PING, None, "mcp_modern"
    # The transport's checks: Content-Type for POST, then Host, then Origin.
    yield "ct.absent", "POST", h(ct=None), PING, None, None
    yield "ct.params", "POST", h(ct="application/json;x"), PING, None, None
    yield (
        "ct.charset",
        "POST",
        h(ct="application/json; charset=utf-8"),
        PING,
        None,
        None,
    )
    yield "ct.text_json", "POST", h(ct="text/json"), PING, None, None
    yield "ct.empty", "POST", h(ct=""), PING, None, None
    yield "ct.upper", "POST", h(ct="Application/JSON"), PING, None, None
    yield "ct.suffix", "POST", h(ct="application/jsonx"), PING, None, None
    yield "ct.list", "POST", h(ct="application/json, text/plain"), PING, None, None
    yield (
        "ct.list_second",
        "POST",
        h(ct="application/jsonx, application/json"),
        PING,
        None,
        None,
    )
    yield "ct.leading_space", "POST", h(ct=" application/json"), PING, None, None
    yield "ct.padded_part", "POST", h(ct="application/json\xa0;x"), PING, None, None
    two_ct = [
        ["host", HOST],
        ["authorization", AUTH],
        ["content-type", "text/plain"],
        ["content-type", JSON],
        ["accept", BOTH],
    ]
    yield "ct.first_header", "POST", two_ct, PING, None, None
    yield "ct.before_host", "POST", h(ct=None, host="localhost"), PING, None, None
    for name, host in (
        ("ipv4", HOST),
        ("localhost", f"localhost:{PORT}"),
        ("ipv6", f"[::1]:{PORT}"),
        ("no_port", "127.0.0.1"),
        ("localhost_no_port", "localhost"),
        ("ipv6_no_port", "[::1]"),
        ("upper", f"LOCALHOST:{PORT}"),
    ):
        yield f"host.{name}", "POST", h(host=host), PING, None, None
    two_hosts = h(extra=[["host", "localhost"]])
    yield "host.first_read", "POST", two_hosts, PING, None, None
    two_hosts = [
        ["host", "localhost"],
        ["host", HOST],
        ["authorization", AUTH],
        ["content-type", JSON],
        ["accept", BOTH],
    ]
    yield "host.first_portless", "POST", two_hosts, PING, None, None
    for name, origin in (
        ("ipv4", f"http://127.0.0.1:{PORT}"),
        ("localhost", f"http://localhost:{PORT}"),
        ("ipv6", f"http://[::1]:{PORT}"),
        ("no_port", "http://127.0.0.1"),
        ("upper_scheme", f"HTTP://127.0.0.1:{PORT}"),
        ("upper_host", f"http://LOCALHOST:{PORT}"),
    ):
        yield f"origin.{name}", "POST", h(extra=[["origin", origin]]), PING, None, None
    both_bad = h(host="localhost", extra=[["origin", "http://127.0.0.1"]])
    yield "origin.after_host", "POST", both_bad, PING, None, None
    two_origins = h(
        extra=[["origin", f"http://127.0.0.1:{PORT}"], ["origin", "http://localhost"]]
    )
    yield "origin.first_read", "POST", two_origins, PING, None, None
    # The method.
    yield "get.json_only", "GET", h(ct=None, accept=JSON), None, False, None
    yield "get.no_accept", "GET", h(ct=None, accept=None), None, False, None
    yield (
        "get.bad_host",
        "GET",
        h(ct=None, accept=JSON, host="localhost"),
        None,
        False,
        None,
    )
    yield (
        "get.sse",
        "GET",
        h(ct=None, accept="text/event-stream"),
        None,
        False,
        "mcp_http_sse",
    )
    yield "get.wildcard", "GET", h(ct=None, accept="*/*"), None, False, "mcp_http_sse"
    yield (
        "get.text_wildcard",
        "GET",
        h(ct=None, accept="text/*"),
        None,
        False,
        "mcp_http_sse",
    )
    yield "delete", "DELETE", h(ct=None), None, False, None
    yield "delete.bad_host", "DELETE", h(ct=None, host="localhost"), None, False, None
    yield "delete.with_body", "DELETE", h(), PING, None, None
    for method in ("PUT", "PATCH", "HEAD", "OPTIONS", "post", "BREW"):
        yield f"method.{method}", method, h(), PING, None, None
    yield "method.put_bad_ct", "PUT", h(ct="text/plain"), PING, None, None
    # Accept on a POST.
    for name, accept in (
        ("json", JSON),
        ("sse_only", "text/event-stream"),
        ("wildcard", "*/*"),
        ("application_wildcard", "application/*"),
        ("text_wildcard", "text/*"),
        ("upper", " APPLICATION/JSON "),
        ("params", "application/json;q=0.5"),
        ("spaced_params", "text/html , application/json ; q=0.1"),
        ("nbsp", "\xa0application/json\x85"),
        ("file_separator", "\x1capplication/json\x1f"),
        ("suffix", "application/jsonx"),
        ("empty", ""),
    ):
        yield f"accept.{name}", "POST", h(accept=accept), PING, None, None
    yield "accept.absent", "POST", h(accept=None), PING, None, None
    two_accept = h(accept="text/html", extra=[["accept", JSON]])
    yield "accept.first_header", "POST", two_accept, PING, None, None
    yield (
        "accept.before_ct",
        "POST",
        h(ct="Application/JSON", accept="text/html"),
        PING,
        None,
        None,
    )
    # The body: parse failures.
    for name, body in (
        ("empty", b""),
        ("open", b"{"),
        ("word", b"{not json"),
        ("trailing", b"{}x"),
        ("unclosed_list", b"[1,"),
        ("bad_utf8", b'"\xff"'),
        ("bad_utf8_later", b'{"jsonrpc":"2.0","id":1,"method":"p\xc3"}'),
        (
            "lone_surrogate_initialize",
            b'{"jsonrpc":"2.0","id":1,"method":"initialize","params":'
            b'{"protocolVersion":"\\ud800","capabilities":{},'
            b'"clientInfo":{"name":"f","version":"0"}}}',
        ),
        ("control_in_string", b'{"a":"\x01"}'),
        ("second_line", b'{\n"a":\n}'),
        # Not a recursion limit of the interpreter: pydantic-core's
        # from_json (jiter) refuses nesting past its own fixed bound of 200
        # ("recursion limit exceeded at line 1 column 202"), a constant of
        # the pinned pydantic-core, the same under every Python release,
        # recursion limit, system and C stack (the same text under
        # sys.setrecursionlimit(60)), so the row stays ungated.
        ("deep", b"[" * 300),
    ):
        yield f"parse.{name}", "POST", h(), body, None, None
    yield "parse.disconnect", "POST", h(), [[10, True], "d"], False, None
    # Message refusals.
    for name, body in (
        ("list", b"[]"),
        ("object", b"{}"),
        ("version", b'{"jsonrpc":"1.0","id":1,"method":"ping"}'),
        ("nan", b"NaN"),
        ("method_number", b'{"jsonrpc":"2.0","id":1,"method":5}'),
        ("params_list", b'{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}'),
    ):
        yield f"message.{name}", "POST", h(), body, None, "mcp_envelope_text"
    # Notifications and responses: 202.
    for name, body in (
        ("initialized", _msg(jsonrpc="2.0", method="notifications/initialized")),
        (
            "cancelled",
            _msg(
                jsonrpc="2.0", method="notifications/cancelled", params={"requestId": 1}
            ),
        ),
        ("unknown", _msg(jsonrpc="2.0", method="notifications/nope")),
        (
            "params_null",
            b'{"jsonrpc":"2.0","method":"notifications/initialized","params":null}',
        ),
        ("response", _msg(jsonrpc="2.0", id=1, result={})),
        ("error", _msg(jsonrpc="2.0", id=1, error={"code": 1, "message": "x"})),
        (
            "error_null_id",
            _msg(jsonrpc="2.0", id=None, error={"code": -1, "message": "x"}),
        ),
        # A notification whose `id` the union does not read.
        ("float_id", b'{"jsonrpc":"2.0","id":1.5,"method":"ping"}'),
        ("bool_id", b'{"jsonrpc":"2.0","id":true,"method":"ping"}'),
    ):
        yield f"accepted.{name}", "POST", h(), body, None, None
    yield (
        "accepted.bad_accept",
        "POST",
        h(accept="text/html"),
        _msg(jsonrpc="2.0", method="notifications/initialized"),
        None,
        None,
    )
    # Requests the kernel answers.
    for version in (
        "2024-11-05",
        "2025-03-26",
        "2025-06-18",
        "2025-11-25",
        "2026-07-28",
        "1999-01-01",
    ):
        yield f"initialize.{version}", "POST", h(), _init(version), None, None
    yield "initialize.str_id", "POST", h(), _init(rid="init-1"), None, None
    yield "initialize.no_params", "POST", h(), _req("initialize"), None, None
    yield (
        "initialize.missing_capabilities",
        "POST",
        h(),
        _req(
            "initialize",
            1,
            {
                "protocolVersion": "2025-06-18",
                "clientInfo": {"name": "f", "version": "0"},
            },
        ),
        None,
        None,
    )
    for name, rid in (
        ("int", 7),
        ("zero", 0),
        ("negative", -3),
        ("big", 2**70),
        ("str", "abc"),
        ("str_empty", ""),
        ("str_escapes", 'q"b\\s\n\t\x01\x1f\x7f'),
        ("str_non_ascii", "\xe9\u2028\u20ac\U0001f600"),
        ("str_digits", "12"),
    ):
        yield f"ping.id_{name}", "POST", h(), _req("ping", rid), None, None
    yield (
        "ping.params_null",
        "POST",
        h(),
        b'{"jsonrpc":"2.0","id":1,"method":"ping","params":null}',
        None,
        None,
    )
    yield "ping.params_empty", "POST", h(), _req("ping", 1, {}), None, None
    yield "ping.extra_key", "POST", h(), _req("ping", 1, None, extra=True), None, None
    yield (
        "ping.spaced_body",
        "POST",
        h(),
        b' { "jsonrpc" : "2.0", "id" : 1, "method" : "ping" } ',
        None,
        None,
    )
    yield "tools_list", "POST", h(), _req("tools/list"), None, None
    yield (
        "tools_list.bad_cursor",
        "POST",
        h(),
        _req("tools/list", 1, {"cursor": 5}),
        None,
        None,
    )
    for name in ("prompts/list", "resources/list", "resources/templates/list"):
        yield name.replace("/", "_"), "POST", h(), _req(name, "s"), None, None
    for name, method in (
        ("unknown", "nope"),
        ("empty", ""),
        ("completion", "completion/complete"),
        ("set_level", "logging/setLevel"),
        ("discover", "server/discover"),
        ("non_ascii", "\xe9/\u2028\x01"),
    ):
        params: dict[str, Any] | None = None
        if method == "completion/complete":
            params = {
                "ref": {"type": "ref/prompt", "name": "x"},
                "argument": {"name": "a", "value": "b"},
            }
        if method == "logging/setLevel":
            params = {"level": "info"}
        yield f"unhandled.{name}", "POST", h(), _req(method, 5, params), None, None
    yield (
        "prompts_get",
        "POST",
        h(),
        _req("prompts/get", 1, {"name": "x"}),
        None,
        "mcp_rest",
    )
    yield (
        "tools_call.unknown_tool",
        "POST",
        h(),
        _req("tools/call", 1, {"name": "nope", "arguments": {}}),
        None,
        None,
    )
    yield "tools_call.no_name", "POST", h(), _req("tools/call", 1, {}), None, None
    yield (
        "tools_call.bad_arguments",
        "POST",
        h(),
        _req("tools/call", 1, {"name": "memory_show", "arguments": {}}),
        None,
        "mcp_args",
    )


def _script(body: Any) -> list[Any]:
    if body is None:
        # A request without a body is one empty message, as uvicorn sends.
        return [[b"", False]]
    if isinstance(body, bytes):
        return [[body, False]]
    return [[b"x" * s[0], s[1]] if s != "d" else "d" for s in body]


async def _drive(
    app: Any, scope: dict[str, Any], script: list[Any], stream: bool
) -> list[Any]:
    sent: list[dict[str, Any]] = []
    steps = list(script)

    async def receive() -> dict[str, Any]:
        if steps:
            step = steps.pop(0)
            if step == "d":
                return {"type": "http.disconnect"}
            return {"type": "http.request", "body": step[0], "more_body": step[1]}
        if stream:
            # An event stream ends when the client goes away.
            await anyio.sleep(0.2)
            return {"type": "http.disconnect"}
        # The client waits: a disconnect only once the reply is sent.
        while not any(
            m["type"] == "http.response.body" and not m.get("more_body") for m in sent
        ):
            await anyio.sleep(0.001)
        return {"type": "http.disconnect"}

    async def send(message: dict[str, Any]) -> None:
        sent.append(message)

    with anyio.fail_after(30):
        await app(scope, receive, send)
    return sent


def _scope(
    method: str, headers: list[list[str]], state: dict[str, Any]
) -> dict[str, Any]:
    return {
        "type": "http",
        "asgi": {"version": "3.0", "spec_version": "2.3"},
        "http_version": "1.1",
        "server": ("127.0.0.1", PORT),
        "client": ("127.0.0.1", 50000),
        "scheme": "http",
        "method": method,
        "root_path": "",
        "path": "/mcp",
        "raw_path": b"/mcp",
        "query_string": b"",
        "headers": [(n.encode("latin-1"), v.encode("latin-1")) for n, v in headers],
        "state": dict(state),
    }


def _reply(sent: list[dict[str, Any]], stream: bool) -> dict[str, Any]:
    start = next(m for m in sent if m["type"] == "http.response.start")
    body = b"".join(
        m.get("body", b"") for m in sent if m["type"] == "http.response.body"
    )
    out: dict[str, Any] = {
        "s": start["status"],
        "h": [[n.decode("latin-1"), v.decode("latin-1")] for n, v in start["headers"]],
    }
    # An event stream's body holds its own timing (pings); only its head is
    # kept.
    if not stream:
        out.update(_text("b", body.decode("utf-8")))
    return out


def _text(key: str, text: str) -> dict[str, Any]:
    """``{key: text}``, or ``{key_hex: ...}`` (its UTF-8 bytes) where it
    holds two backslashes in a row: written as JSON they run to four, which
    the host-fact guard reads as a UNC path."""
    if "\\\\" in text:
        return {f"{key}_hex": text.encode("utf-8").hex()}
    return {key: text}


def _side(body: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    try:
        value = pydantic_core.from_json(body)
    except ValueError as e:
        out["x_parse"] = str(e)
        return out
    try:
        jsonrpc_message_adapter.validate_python(value, by_name=False)
    except ValidationError as e:
        # The text is the reply's own, after `Validation error: `: only the
        # refusal is marked, which keeps the row to one copy of it.
        out["x_valid"] = True
        out["x_valid_len"] = len(str(e))
    return out


@contextmanager
def _client() -> Iterator[tuple[TestClient, Any]]:
    kept_version = bettermemory.__version__
    with world() as w:
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(identity._CURRENT.get())
        try:
            bettermemory.__version__ = VERSION
            try:
                app = build_app(
                    config=_config(w),
                    store=store,
                    token=TOKEN,
                    shutdown=lambda: None,
                    version=VERSION,
                    port=PORT,
                )
            finally:
                bettermemory.__version__ = kept_version
            with TestClient(app, base_url=BASE) as client:
                yield client, app
        finally:
            store.close()
            identity._CURRENT.reset(kept)


def _rows() -> list[dict[str, Any]]:
    rows = []
    with _client() as (client, app):
        portal = client.portal
        assert portal is not None
        for case, method, headers, body, length, owner in _cases():
            headers = [list(p) for p in headers]
            if length is None and isinstance(body, bytes):
                headers.append(["content-length", str(len(body))])
            elif isinstance(length, str):
                headers.append(["content-length", length])
            script = _script(body)
            scope = _scope(method, headers, client.app_state)
            sent = portal.call(_drive, app, scope, script, owner == "mcp_http_sse")
            row: dict[str, Any] = {"case": case, "m": method, "h": headers}
            if isinstance(body, bytes):
                if b"\\\\" in body:
                    row["b_hex"] = body.hex()
                else:
                    row["b"] = _spell(body.decode("latin-1"))
                if method == "POST" and len(body) <= CAP:
                    row.update(_side(body))
            elif body is not None:
                row["chunks"] = body
                whole = b"".join(s[0] for s in script if s != "d")
                if method == "POST" and "d" not in body and len(whole) <= CAP:
                    row.update(_side(whole))
            row["r"] = _reply(sent, owner == "mcp_http_sse")
            if owner is not None:
                row["owner"] = owner
            rows.append(row)
    return rows


def generate() -> dict[str, bytes]:
    rows = _rows()
    header = {
        "fixture": "mcp_http",
        "read": " ".join(str(__doc__).split("\n\n", 1)[1].split()),
        "server_version": VERSION,
        "port": PORT,
        "max_request_body_size": CAP,
        "owners": sorted({r["owner"] for r in rows if "owner" in r}),
    }
    return {FILE: jsonl([header, *rows])}
