"""Fixtures: the daemon's HTTP guards, its routing answers and the health
proof (``daemon_guards.jsonl``, ungated).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_guards.rs`` and
``daemon_proof.rs``. This pins `daemon`'s `_host_port`,
`LocalHostMiddleware`, `BearerAuthMiddleware`, `BodyLimitMiddleware`,
their order in `_wire_app`, the ``/health`` route (`_add_health_route`)
and ``admin_shutdown``, `_daemon_client`'s `valid_nonce` and
`health_proof`, uvicorn's request target decoding and Starlette's routing
answers over the daemon's route table.

A row's ``k`` is one of:

- ``tg``: a request target ``t`` sent through uvicorn's own h11 protocol
  (`H11Protocol.data_received`, no socket) with ``Upgrade: websocket``,
  which uvicorn without a websocket library serves as plain HTTP: ``r``
  is the path and query the app saw, or null where h11 answered 400
  before any app ran;
- ``hp``: `_host_port(t)`, ``[host, port]`` or null;
- ``nh``: `LocalHostMiddleware(port=port)`'s `_named_here(t)` (``h``) and
  `_origin_named_here(t)` (``o``);
- ``cl``: ``int(v)`` of a Content-Length value's bytes (``v`` latin-1),
  its decimal text, or null where it raises ValueError (the 4,300 digit
  bound of `int` is the same on 3.11 to 3.14);
- ``nc``: `valid_nonce(v)`;
- ``pf``: `health_proof(token, nonce)`, or null where it raises
  UnicodeEncodeError (a nonce outside ASCII);
- ``qg``: Starlette's `QueryParams(q).get(name)` over the query bytes
  ``q`` (latin-1), or null;
- ``req``: one ASGI request through the three middlewares, outermost
  first as `_wire_app` adds them, around a Starlette app with the
  daemon's route table (the header's ``routes``, read off a real
  `build_app`) whose endpoints answer what they received: ``<path>
  <message type> <body length> <more_body>``. The scope is built from
  ``m``, the target ``t`` (decoded as the ``tg`` rows show), the header
  pairs ``h`` (latin-1; names lowercased, as uvicorn hands them) and
  ``port`` (the daemon's port, or null for an app built without one);
  ``st`` is the scope type where it is not ``http`` (another type meets a
  recorder instead of the app: ``reached``). ``b`` scripts the receive
  channel: ``[n, more]`` an ``http.request`` of ``n`` bytes, ``"d"`` an
  ``http.disconnect`` (also what an exhausted script gives). ``n`` is how
  many scripted messages were taken. ``r`` is what was sent: a reply
  ``{"s", "h", "b"}``, a websocket close ``{"close", "reason"}``, or null;
- ``tb``: a ``req`` row of HTTP scope over the row's own route table
  ``routes`` (``[path, methods or null]``, the endpoints as above) and
  the socket address ``server``, for routes and addresses the daemon's
  table and port never give;
- ``rt``: a request through Starlette's TestClient over the real app
  (`build_app` with ``port`` 7397, base URL ``http://127.0.0.1:7397``) with
  the token: ``p`` and ``q`` are the path and query the app saw, ``r``
  the status, the headers ``allow``, ``location`` and ``content-type``
  where present, and the body (``keys`` instead for ``/health``, whose
  pid and store path are the run's);
- ``hl``: the ``/health`` endpoint alone (`_add_health_route` over a
  stand-in store), ``q`` the query, ``pid`` the process id it reads:
  the reply, or ``{"raises": class, "reply": ...}`` where `JSONResponse`
  cannot encode the body, ``reply`` being what Starlette's
  `ServerErrorMiddleware` sends for that raise.

A text over 64 characters (``cl``'s ``v`` and ``r``, a ``req`` header's
value) is spelled as its pieces ``[unit, count]`` in order.

An ``allow`` value is recorded sorted: Starlette joins a set, so its
order follows PYTHONHASHSEED, and the file is the same under any seed.
"""

from __future__ import annotations

import asyncio
import sqlite3
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from typing import Any
from unittest import mock
from urllib.parse import unquote

import uvicorn
from starlette.applications import Starlette
from starlette.datastructures import QueryParams
from starlette.requests import Request
from starlette.responses import PlainTextResponse, Response
from starlette.routing import Route
from starlette.testclient import TestClient
from uvicorn.protocols.http.h11_impl import H11Protocol
from uvicorn.server import ServerState

from bettermemory import _daemon_client, daemon, identity
from bettermemory.daemon import (
    CAPPED_PREFIX,
    MAX_BODY_BYTES,
    OPEN_PATHS,
    BearerAuthMiddleware,
    BodyLimitMiddleware,
    LocalHostMiddleware,
    _host_port,
    build_app,
)
from bettermemory.store import Store

from ._common import jsonl, text_field
from ._sandbox import world
from .gen_daemon import _config

TOKEN = "fixture-token-not-a-secret"
VERSION = "0.0.0+fixture"
PORT = 7397
BASE = f"http://127.0.0.1:{PORT}"
HOST = f"127.0.0.1:{PORT}"
AUTH = f"Bearer {TOKEN}"
NONCE = "00112233445566778899aabbccddeeff"
CAP = MAX_BODY_BYTES


def _l1(data: bytes) -> str:
    return data.decode("latin-1")


def _spell(text: str) -> str | list[list[Any]]:
    """`text`, or where it is long, its pieces ``[unit, count]`` in order: a
    unit of one or two characters repeated 16 times or more is one piece."""
    if len(text) <= 64:
        return text
    pieces: list[list[Any]] = []
    i = 0
    while i < len(text):
        best = None
        for size in (1, 2):
            unit = text[i : i + size]
            count = 0
            while text.startswith(unit, i + count * size) and len(unit) == size:
                count += 1
            if count * size >= 16 and (
                best is None or count * size > best[1] * len(best[0])
            ):
                best = (unit, count)
        if best is not None:
            pieces.append([best[0], best[1]])
            i += best[1] * len(best[0])
        elif pieces and pieces[-1][1] == 1:
            pieces[-1][0] += text[i]
            i += 1
        else:
            pieces.append([text[i], 1])
            i += 1
    return pieces


# ---------------------------------------------------------------------------
# uvicorn's target decoding, through its own protocol
# ---------------------------------------------------------------------------


class _Transport:
    def __init__(self) -> None:
        self.out = bytearray()
        self.closed = False

    def write(self, data: bytes) -> None:
        self.out += data

    def get_extra_info(self, key: str, default: Any = None) -> Any:
        return {"sockname": ("127.0.0.1", PORT), "peername": ("127.0.0.1", 50000)}.get(
            key, default
        )

    def is_closing(self) -> bool:
        return self.closed

    def close(self) -> None:
        self.closed = True

    def pause_reading(self) -> None:
        pass

    def resume_reading(self) -> None:
        pass

    def set_protocol(self, protocol: Any) -> None:
        pass


def _wire_target(target: bytes) -> dict[str, str] | None:
    seen: list[dict[str, str]] = []

    async def app(scope: Any, receive: Any, send: Any) -> None:
        seen.append({"p": scope["path"], "q": _l1(scope["query_string"])})
        await send({"type": "http.response.start", "status": 204, "headers": []})
        await send({"type": "http.response.body", "body": b""})

    async def run() -> None:
        config = uvicorn.Config(
            app,
            lifespan="off",
            log_level="critical",
            date_header=False,
            server_header=False,
        )
        config.load()
        protocol = H11Protocol(
            config=config,
            server_state=ServerState(),
            app_state={},
            _loop=asyncio.get_running_loop(),
        )
        protocol.connection_made(_Transport())  # type: ignore[arg-type]
        raw = b"GET " + target + b" HTTP/1.1\r\nHost: " + HOST.encode() + b"\r\n"
        protocol.data_received(
            raw + b"Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
        )
        for _ in range(50):
            await asyncio.sleep(0)

    asyncio.run(run())
    return seen[0] if seen else None


TARGETS: list[bytes] = [
    b"/health",
    b"/%68ealth",
    b"/%68EALTH",
    b"/health?nonce=" + NONCE.encode(),
    b"/health?nonce=a%2Bb+c&nonce=2",
    b"/api/v1/hook/%73top",
    b"/api%2Fv1/hook/stop",
    b"/api%2fv1%2fadmin%2fshutdown",
    b"/a%FFb%e2%82",
    b"/%e2%82%ac",
    b"/%F0%9F%98%80/x",
    b"/%ED%A0%80",
    b"/%",
    b"/%2",
    b"/%zz%2G",
    b"/%00",
    b"/health%0A",
    b"/health%3Fnonce=1",
    b"/a?b?c",
    b"?x",
    b"*",
    b"http://127.0.0.1:7397/health",
    b"/health#frag",
    b"/%2e%2e/health",
    b"/a+b",
    b"//health",
    b"/h\xc3\xa9",
    b"/a\x7fb",
    b"/a\x01b",
    b"/a b",
]


def _target_rows() -> list[dict[str, Any]]:
    return [{"k": "tg", "t": _l1(t), "r": _wire_target(t)} for t in TARGETS]


# ---------------------------------------------------------------------------
# The leaves
# ---------------------------------------------------------------------------

HOSTS = [
    "127.0.0.1",
    "127.0.0.1:7397",
    "LOCALHOST:7397",
    "localhost",
    "localhost:",
    "localhost:7398",
    "localhost:07397",
    "localhost:99999",
    "localhost:+7397",
    "localhost:٧",
    "[::1]",
    "[::1]:7397",
    "[::1]7397",
    "[::1",
    "::1",
    "[::1]:",
    "[::1]:a",
    "example.com",
    "example.com:7397",
    "127.0.0.1.:7397",
    "a:b:c",
    "",
    ":",
    "À",
    "LOCALHOSTÀ",
    "localhost:7397:7397",
]


def _leaf_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for text in HOSTS:
        split = _host_port(text)
        rows.append({"k": "hp", "t": text, "r": None if split is None else list(split)})
    for port in (PORT, None):
        guard = LocalHostMiddleware(None, port=port)  # type: ignore[arg-type]
        for text in (
            HOSTS
            + ["http://" + h for h in HOSTS[:12]]
            + [
                "HTTP://LOCALHOST:7397",
                "https://localhost:7397",
                "https:/localhost",
                "httpx//localhost",
                "http://",
                "null",
                "http://127.0.0.1:7397/",
            ]
        ):
            rows.append(
                {
                    "k": "nh",
                    "port": port,
                    "t": text,
                    "h": guard._named_here(text),
                    "o": guard._origin_named_here(text),
                }
            )
    for raw in [
        b"0",
        b"4194304",
        b"4194305",
        b"004194305",
        b" +5\n",
        b"\x0b7\x0c",
        b"\x1c5",
        b"-1",
        b"-0",
        b"1_0",
        b"1__0",
        b"_1",
        b"1_",
        b"0x10",
        b"1e3",
        b"5.0",
        b"",
        b" ",
        b"\xa05",
        b"5\x00",
        b"\xd9\xa7",
        b"+",
        b"99999999999999999999999999999999",
        b"0" * 4300,
        b"0" * 4301,
        b"1" + b"_0" * 4299,
        b"1" + b"_0" * 4300,
    ]:
        try:
            value: str | None = str(int(raw))
        except ValueError:
            value = None
        rows.append(
            {
                "k": "cl",
                "v": _spell(_l1(raw)),
                "r": None if value is None else _spell(value),
            }
        )
    for nonce in [
        NONCE,
        "0" * 31,
        "0" * 32,
        "aBcDeF" * 6,
        "f" * 128,
        "f" * 129,
        NONCE + "\n",
        NONCE[:-1] + "g",
        "０" * 32,
        "٠" * 32,
        "",
        None,
        12345678901234567890123456789012,
    ]:
        rows.append(
            {
                "k": "nc",
                "v": nonce
                if nonce is None or isinstance(nonce, str)
                else {"int": str(nonce)},
                "r": _daemon_client.valid_nonce(nonce),
            }
        )
    for token, nonce in [
        (TOKEN, NONCE),
        (TOKEN, "F" * 128),
        ("", NONCE),
        ("k" * 64, NONCE),
        ("k" * 65, NONCE),
        ("té\U0001f600", NONCE),
        ("a\udc80b", NONCE),
        ("\ud83d", NONCE),
        (TOKEN, "é" * 32),
        (TOKEN, ""),
    ]:
        try:
            proof: str | None = _daemon_client.health_proof(token, nonce)
        except UnicodeEncodeError:
            proof = None
        rows.append(
            {"k": "pf", **text_field("token", token), "nonce": nonce, "r": proof}
        )
    for query, name in [
        (b"a=x+y", "a"),
        (b"a=%41\xe9", "a"),
        (b"a=%41\xe9%42", "a"),
        (b"a+b=1", "a b"),
        (b"a%20b=1", "a b"),
        (b"a=1&a=2", "a"),
        (b"a;b=1", "a;b"),
        (b"a", "a"),
        (b"b=1", "a"),
        (b"a=%E2%82%AC%zz", "a"),
    ]:
        rows.append(
            {
                "k": "qg",
                "q": _l1(query),
                "name": name,
                "r": QueryParams(query).get(name),
            }
        )
    return rows


# ---------------------------------------------------------------------------
# The three middlewares over scripted ASGI requests
# ---------------------------------------------------------------------------


def _seen(path: str, message: Mapping[str, Any]) -> str:
    body = message.get("body", b"")
    return f"{path} {message['type']} {len(body)} {int(bool(message.get('more_body', False)))}"


def _endpoint(path: str) -> Any:
    async def endpoint(request: Request) -> Response:
        return PlainTextResponse(_seen(path, await request.receive()))

    return endpoint


class _AsgiEndpoint:
    """A class endpoint, as the SDK's ``/mcp`` is: every method."""

    def __init__(self, path: str) -> None:
        self.path = path

    async def __call__(self, scope: Any, receive: Any, send: Any) -> None:
        await PlainTextResponse(_seen(self.path, await receive()))(scope, receive, send)


def _wrapped(inner: Any, port: int | None) -> Any:
    capped = BodyLimitMiddleware(inner, max_bytes=MAX_BODY_BYTES, prefix=CAPPED_PREFIX)
    authorized = BearerAuthMiddleware(capped, token=TOKEN, open_paths=OPEN_PATHS)
    return LocalHostMiddleware(authorized, port=port)


def _stub(table: list[list[Any]]) -> Starlette:
    routes = []
    for path, methods in table:
        if methods is None:
            routes.append(Route(path, endpoint=_AsgiEndpoint(path)))
        else:
            routes.append(Route(path, endpoint=_endpoint(path), methods=methods))
    return Starlette(routes=routes)


def _reply(sent: list[dict[str, Any]]) -> dict[str, Any] | None:
    if not sent:
        return None
    if sent[0]["type"] == "websocket.close":
        assert len(sent) == 1
        return {"close": sent[0]["code"], "reason": sent[0]["reason"]}
    start, body = sent
    assert (
        start["type"] == "http.response.start" and body["type"] == "http.response.body"
    )
    headers = []
    for name, value in start["headers"]:
        text = _l1(value)
        if name == b"allow":
            text = ", ".join(sorted(text.split(", ")))
        headers.append([_l1(name), text])
    return {"s": start["status"], "h": headers, "b": body["body"].decode("utf-8")}


def _drive(app: Any, scope: dict[str, Any], script: list[Any]) -> tuple[list[Any], int]:
    sent: list[dict[str, Any]] = []
    taken = 0

    async def receive() -> dict[str, Any]:
        nonlocal taken
        if taken < len(script):
            step = script[taken]
            taken += 1
            if step == "d":
                return {"type": "http.disconnect"}
            return {
                "type": "http.request",
                "body": b"x" * step[0],
                "more_body": step[1],
            }
        return {"type": "http.disconnect"}

    async def send(message: dict[str, Any]) -> None:
        sent.append(message)

    asyncio.run(app(scope, receive, send))
    return sent, taken


def _scope(
    kind: str,
    method: str,
    target: bytes,
    headers: list[list[str]],
    server: tuple[str, int] = ("127.0.0.1", PORT),
) -> dict[str, Any]:
    # uvicorn's h11 protocol (h11_impl.py, `handle_events`): the target
    # split at the first "?", the path percent-decoded from ASCII.
    raw_path, _, query = target.partition(b"?")
    return {
        "type": kind,
        "asgi": {"version": "3.0", "spec_version": "2.3"},
        "http_version": "1.1",
        "server": server,
        "client": ("127.0.0.1", 50000),
        "scheme": "http",
        "method": method,
        "root_path": "",
        "path": unquote(raw_path.decode("ascii")),
        "raw_path": raw_path,
        "query_string": query,
        "headers": [
            (n.lower().encode("latin-1"), v.encode("latin-1")) for n, v in headers
        ],
        "state": {},
    }


OK = [["host", HOST], ["authorization", AUTH]]
NO_AUTH = [["host", HOST]]
ONE = [[0, False]]


def _requests() -> Iterator[tuple[Any, ...]]:
    """(port, scope type, method, target, headers, script)."""
    P = PORT
    # Host and Origin.
    for host in [
        HOST,
        "localhost:7397",
        "LOCALHOST:7397",
        "[::1]:7397",
        "127.0.0.1",
        "[::1]",
        "127.0.0.1:7398",
        "example.com:7397",
        "evil.example",
        "127.0.0.1:07397",
        "127.0.0.1é",
    ]:
        yield P, "http", "GET", b"/health", [["host", host]], ONE
    yield P, "http", "GET", b"/health", [], ONE
    yield P, "http", "GET", b"/health", [["HOST", HOST]], ONE
    yield P, "http", "GET", b"/health", [["host", HOST], ["host", "evil.example"]], ONE
    yield P, "http", "GET", b"/health", [["host", "evil.example"], ["host", HOST]], ONE
    for port in (None,):
        for host in ["127.0.0.1:1", "localhost:99999", "localhost:abc", "[::1]:0"]:
            yield port, "http", "GET", b"/health", [["host", host]], ONE
    for origin in [
        "http://127.0.0.1:7397",
        "http://localhost",
        "HTTP://LOCALHOST:7397",
        "http://[::1]:7397",
        "https://127.0.0.1:7397",
        "https:/localhost",
        "httpx//localhost",
        "http://evil.example",
        "http://127.0.0.1:7398",
        "null",
        "",
    ]:
        yield P, "http", "GET", b"/health", [["host", HOST], ["origin", origin]], ONE
    yield (
        P,
        "http",
        "GET",
        b"/health",
        [
            ["host", HOST],
            ["origin", "http://localhost"],
            ["origin", "http://evil.example"],
        ],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/admin/shutdown",
        [
            ["host", "evil.example"],
            ["origin", "http://evil.example"],
        ],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/admin/shutdown",
        [
            ["host", HOST],
            ["origin", "http://evil.example"],
        ],
        ONE,
    )
    # The bearer check.
    for target in [
        b"/health",
        b"/%68ealth",
        b"/health?nonce=" + NONCE.encode(),
        b"/health/",
        b"/health%0A",
        b"/HEALTH",
        b"/api/v1/hook/stop",
        b"/api/v1/hook/%73top",
        b"/api%2Fv1/admin/shutdown",
        b"/mcp",
        b"/nowhere",
    ]:
        yield (
            P,
            "http",
            "POST" if target.startswith(b"/api") else "GET",
            target,
            NO_AUTH,
            ONE,
        )
    for auth in [
        AUTH,
        "bearer " + TOKEN,
        "Bearer  " + TOKEN,
        AUTH + " ",
        AUTH[:-1],
        "Bearer",
        "",
        TOKEN,
        "Bearer fixture-token-not-a-secreT",
    ]:
        yield (
            P,
            "http",
            "POST",
            b"/api/v1/admin/shutdown",
            [
                ["host", HOST],
                ["authorization", auth],
            ],
            ONE,
        )
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/admin/shutdown",
        [
            ["host", HOST],
            ["Authorization", AUTH],
        ],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/admin/shutdown",
        [
            ["host", HOST],
            ["authorization", "Bearer wrong"],
            ["authorization", AUTH],
        ],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/admin/shutdown",
        [
            ["host", HOST],
            ["authorization", AUTH],
            ["authorization", "Bearer wrong"],
        ],
        ONE,
    )
    # Routing behind the guards.
    for method, target in [
        ("GET", b"/health"),
        ("HEAD", b"/health"),
        ("POST", b"/health"),
        ("get", b"/health"),
        ("GET", b"/%68ealth"),
        ("GET", b"/health%0A"),
        ("GET", b"/health/"),
        ("GET", b"/health//"),
        ("POST", b"/health/?a=1&b=%2F"),
        ("GET", b"/health%0A/"),
        ("GET", b"/health/%0A"),
        ("GET", b"/health%3F/"),
        ("GET", b"/health%23x/"),
        ("GET", b"/health%5C/"),
        ("GET", b"/"),
        ("GET", b"//"),
        ("GET", b"/nowhere"),
        ("GET", b"/nowhere/"),
        ("GET", b"/mcp"),
        ("DELETE", b"/mcp"),
        ("GET", b"/mcp/"),
        ("GET", b"/mcp%0A"),
        ("POST", b"/api/v1/hook/stop"),
        ("POST", b"/api/v1/hook/%73top"),
        ("GET", b"/api/v1/hook/stop"),
        ("HEAD", b"/api/v1/hook/stop"),
        ("POST", b"/api/v1/hook/stop/"),
        ("POST", b"/api/v1/hook/session-start"),
        ("POST", b"/api/v1/hook/prompt"),
        ("POST", b"/api/v1/hook/nothing"),
        ("POST", b"/api/v1/admin/shutdown"),
        ("POST", b"/api%2Fv1%2Fadmin%2Fshutdown"),
        ("POST", b"/api/v1/admin/shutdown%0A"),
        ("PUT", b"/api/v1/admin/shutdown"),
        ("GET", b"/he\xc3\xa9/".replace(b"\xc3\xa9", b"%C3%A9")),
        ("GET", b"/health%FF/"),
        ("GET", b"/health/?a;b|c"),
    ]:
        yield P, "http", method, target, OK, ONE
    for host in ["localhost:7397", "LocalHost:7397", "[::1]:7397"]:
        yield (
            P,
            "http",
            "GET",
            b"/health/?x=1",
            [["host", host], ["authorization", AUTH]],
            ONE,
        )
    for host in [
        "127.0.0.1",
        "[::1]",
        "localhost:65535",
        "localhost:65536",
        "localhost:99999",
        "localhost:0000000",
    ]:
        yield (
            None,
            "http",
            "GET",
            b"/health/",
            [["host", host], ["authorization", AUTH]],
            ONE,
        )
    # The body cap.
    hook = b"/api/v1/hook/stop"
    for length in [
        "4194304",
        "4194305",
        "+4194305",
        " 4194305 ",
        "4_194_305",
        "04194305",
        "-1",
        "abc",
        "4194305.0",
        "9" * 40,
        "0" * 4301 + "1",
    ]:
        yield P, "http", "POST", hook, OK + [["content-length", length]], ONE
    yield (
        P,
        "http",
        "POST",
        hook,
        OK
        + [
            ["content-length", "abc"],
            ["content-length", "4194305"],
        ],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        hook,
        OK
        + [
            ["content-length", "5"],
            ["Content-Length", "4194305"],
        ],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        b"/api%2Fv1/hook/stop",
        OK + [["content-length", "4194305"]],
        ONE,
    )
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/hook/%73top",
        OK + [["content-length", "4194305"]],
        ONE,
    )
    yield P, "http", "POST", b"/mcp", OK + [["content-length", "4194305"]], ONE
    yield P, "http", "GET", b"/health", NO_AUTH + [["content-length", "4194305"]], ONE
    yield (
        P,
        "http",
        "POST",
        b"/api/v1/nothing",
        OK + [["content-length", "4194305"]],
        ONE,
    )
    yield P, "http", "POST", b"/api/v1/nothing", OK, [[CAP + 1, False]]
    for target in [b"/api/v1", b"/api/v1x", b"/api/v1x/hook/stop"]:
        yield P, "http", "POST", target, OK + [["content-length", "4194305"]], ONE
    yield P, "http", "POST", hook, NO_AUTH + [["content-length", "4194305"]], ONE
    yield (
        P,
        "http",
        "POST",
        hook,
        [["host", "evil.example"], ["content-length", "4194305"]],
        ONE,
    )
    for script in [
        [[CAP, False]],
        [[CAP + 1, False]],
        [[CAP - 1, True], [1, False]],
        [[CAP - 1, True], [2, False]],
        [[CAP, True], [0, False]],
        [[CAP, True], [1, True], [5, False]],
        [[1, True], [CAP - 1, True], [0, True], [0, False]],
        [[1, True], [CAP, False]],
        [[0, True], [0, True], [0, False]],
        [[10, True], "d"],
        [[CAP, True], "d"],
        ["d"],
        [],
        [[3, True], [4, True]],
    ]:
        yield P, "http", "POST", hook, OK, script
    yield P, "http", "POST", hook, OK + [["content-length", "1"]], [[CAP + 1, False]]
    yield P, "http", "POST", b"/mcp", OK, [[CAP + 1, False]]
    # Other scope types.
    for kind in ["lifespan", "websocket", "other"]:
        yield P, kind, "GET", b"/health", [["host", "evil.example"]], ONE
        yield P, kind, "GET", b"/api/v1/admin/shutdown", OK, ONE


def _request_rows(table: list[list[Any]]) -> list[dict[str, Any]]:
    stub = _stub(table)
    rows: list[dict[str, Any]] = []
    for port, kind, method, target, headers, script in _requests():
        scope = _scope(kind, method, target, headers)
        row: dict[str, Any] = {"k": "req", "port": port}
        if kind != "http":
            row["st"] = kind
        row.update(
            {
                "m": method,
                "t": _l1(target),
                "h": [[n, _spell(v)] for n, v in headers],
                "b": script,
            }
        )
        if kind == "http":
            sent, taken = _drive(_wrapped(stub, port), scope, script)
        else:
            reached: list[str] = []

            async def recorder(scope: Any, receive: Any, send: Any) -> None:
                reached.append(scope["type"])

            sent, taken = _drive(_wrapped(recorder, port), scope, script)
            row["reached"] = bool(reached)
        row["n"] = taken
        row["r"] = _reply(sent)
        rows.append(row)
    return rows


TOKEN_ONLY = [["authorization", AUTH]]

# (route table, port, server, method, target, headers): Starlette's
# routing over tables and socket addresses the daemon never has.
TABLES: list[tuple[list[list[Any]], int | None, tuple[str, int], str, bytes, Any]] = [
    # A route whose own path ends in a newline: `$` matches the path and
    # the path with one more newline.
    (
        [["/a\n", ["POST"]], ["/a/b", []]],
        PORT,
        ("127.0.0.1", PORT),
        "GET",
        b"/a%0A",
        OK,
    ),
    (
        [["/a\n", ["POST"]], ["/a/b", []]],
        PORT,
        ("127.0.0.1", PORT),
        "POST",
        b"/a%0A",
        OK,
    ),
    ([["/a\n", ["POST"]]], PORT, ("127.0.0.1", PORT), "POST", b"/a%0A%0A", OK),
    ([["/a\n", ["POST"]]], PORT, ("127.0.0.1", PORT), "POST", b"/a", OK),
    ([["/a\n", ["POST"]]], PORT, ("127.0.0.1", PORT), "POST", b"/a%0A%0A%0A", OK),
    (
        [["/a#b", ["GET", "POST"]], ["/a\n", ["GET", "POST"]]],
        None,
        ("127.0.0.1", PORT),
        "GET",
        b"/a%0A/?x=1",
        [["host", "127.0.0.1:123456"], *TOKEN_ONLY],
    ),
    # A redirect to a path holding a backslash, a "?" or a "#".
    ([["/a\\b", None]], PORT, ("127.0.0.1", PORT), "GET", b"/a%5Cb/", OK),
    ([["/a?b", None]], PORT, ("127.0.0.1", PORT), "GET", b"/a%3Fb/", OK),
    ([["/a#b", None]], PORT, ("127.0.0.1", PORT), "GET", b"/a%23b/", OK),
    # GET brings HEAD.
    ([["/health", ["GET"]]], PORT, ("127.0.0.1", PORT), "HEAD", b"/health", OK),
    ([["/health", ["GET"]]], PORT, ("127.0.0.1", PORT), "POST", b"/health", OK),
    ([["/health", ["get", "GET"]]], PORT, ("127.0.0.1", PORT), "PUT", b"/health", OK),
    ([["/health", ["POST"]]], PORT, ("127.0.0.1", PORT), "HEAD", b"/health", OK),
    # The netloc from the server's address, its default port left off.
    *(
        (
            [["/health", ["GET"]]],
            None,
            server,
            "GET",
            b"/health/",
            [["host", host], *TOKEN_ONLY],
        )
        for host in ["localhost:65535", "localhost:99999", "[::1]:123456"]
        for server in [("127.0.0.1", 80), ("127.0.0.1", 443), ("::1", 8080)]
    ),
]


def _table_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for table, port, server, method, target, headers in TABLES:
        scope = _scope("http", method, target, headers, server)
        sent, taken = _drive(_wrapped(_stub(table), port), scope, ONE)
        rows.append(
            {
                "k": "tb",
                "routes": table,
                "port": port,
                "server": list(server),
                "m": method,
                "t": _l1(target),
                "h": headers,
                "b": ONE,
                "n": taken,
                "r": _reply(sent),
            }
        )
    return rows


# ---------------------------------------------------------------------------
# The real app through TestClient, and the health endpoint alone
# ---------------------------------------------------------------------------


class _Recorder:
    def __init__(self, app: Any) -> None:
        self.app = app
        self.seen: list[dict[str, str]] = []

    async def __call__(self, scope: Any, receive: Any, send: Any) -> None:
        if scope["type"] == "http":
            self.seen.append({"p": scope["path"], "q": _l1(scope["query_string"])})
        await self.app(scope, receive, send)


@contextmanager
def _real_app() -> Iterator[tuple[TestClient, _Recorder, list[list[Any]], list[int]]]:
    with world() as w:
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(identity._CURRENT.get())
        calls: list[int] = []
        try:
            app = build_app(
                config=_config(w),
                store=store,
                token=TOKEN,
                shutdown=lambda: calls.append(1),
                version=VERSION,
                port=PORT,
            )
            table = [
                [r.path, None if r.methods is None else sorted(r.methods)]
                for r in app.routes
                if isinstance(r, Route)
            ]
            assert len(table) == len(app.routes), "a route that is not a Route"
            recorder = _Recorder(app)
            with TestClient(recorder, base_url=BASE, follow_redirects=False) as client:
                yield client, recorder, table, calls
        finally:
            store.close()
            identity._CURRENT.reset(kept)


ROUTED = [
    ("GET", "/health"),
    ("HEAD", "/health"),
    ("POST", "/health"),
    ("GET", "/health/"),
    ("GET", "/health/?nonce=1&x=%2F"),
    ("GET", "/nowhere"),
    ("GET", "/nowhere/"),
    ("GET", "/"),
    ("GET", "/api/v1/hook/stop"),
    ("GET", "/api/v1/hook/session-start"),
    ("GET", "/api/v1/hook/prompt"),
    ("GET", "/api/v1/admin/shutdown"),
    ("POST", "/api/v1/hook/stop/"),
    ("GET", "/mcp/"),
    ("POST", "/api/v1/admin/shutdown"),
]


def _route_rows(
    client: TestClient, recorder: _Recorder, calls: list[int]
) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for method, target in ROUTED:
        before = len(calls)
        recorder.seen.clear()
        response = client.request(method, target, headers={"Authorization": AUTH})
        reply: dict[str, Any] = {"s": response.status_code}
        for name in ("allow", "location", "content-type"):
            if name in response.headers:
                value = response.headers[name]
                if name == "allow":
                    value = ", ".join(sorted(value.split(", ")))
                reply[name] = value
        if recorder.seen[0]["p"] == "/health" and response.status_code == 200:
            reply["keys"] = list(response.json()) if method == "GET" else []
        else:
            reply["b"] = response.text
        if len(calls) != before:
            reply["shutdown"] = True
        rows.append(
            {"k": "rt", "m": method, "t": target, **recorder.seen[0], "r": reply}
        )
    return rows


class _Store:
    def __init__(self, path: str, orphans: list[str] | None) -> None:
        self.path = path
        self._orphans = orphans

    def store_orphans(self) -> list[str]:
        if self._orphans is None:
            raise sqlite3.OperationalError("fixture: the store is busy")
        return self._orphans


def _health(store: _Store, version: str, query: bytes, pid: int) -> dict[str, Any]:
    captured: list[Any] = []

    class _Mcp:
        def custom_route(self, path: str, methods: list[str]) -> Any:
            assert (path, methods) == ("/health", ["GET"])

            def register(fn: Any) -> Any:
                captured.append(fn)
                return fn

            return register

    daemon._add_health_route(_Mcp(), store, TOKEN, version)  # type: ignore[arg-type]
    scope = _scope("http", "GET", b"/health?" + query if query else b"/health", [])
    with mock.patch("bettermemory.daemon.os.getpid", return_value=pid):
        try:
            response = asyncio.run(captured[0](Request(scope)))
        except UnicodeEncodeError:
            # The same request through a Starlette app, whose
            # ServerErrorMiddleware answers the raise and raises it again.
            app: Any = Starlette(
                routes=[Route("/health", captured[0], methods=["GET"])]
            )
            failed: list[dict[str, Any]] = []

            async def receive() -> dict[str, Any]:
                return {"type": "http.disconnect"}

            async def send(message: dict[str, Any]) -> None:
                failed.append(message)

            try:
                asyncio.run(app(scope, receive, send))
            except UnicodeEncodeError:
                return {"raises": "UnicodeEncodeError", "reply": _reply(failed)}
            raise AssertionError("the app did not raise again") from None
    sent, _ = _drive(response, scope, [])
    reply = _reply(sent)
    assert reply is not None
    return reply


def _health_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    good = f"nonce={NONCE}".encode()
    for store, version, query, pid in [
        (_Store("/s/mem/store", []), VERSION, b"", 4242),
        (_Store("/s/mem/store", []), VERSION, good, 4242),
        (
            _Store("/s/mem/store", ["/s/mem/store.1", "/s/mém/store.2"]),
            VERSION,
            good,
            1,
        ),
        (_Store("/s/mem/store", None), VERSION, good, 4242),
        (_Store("/s/é\U0001f600/store", []), "9.0.0rc14", b"", 2**31 - 1),
        (_Store('/s/"q"\n\x01\u2028/store', []), VERSION, b"", 4242),
        (_Store("/s/a\udcffb/store", []), VERSION, good, 4242),
        (_Store("/s/mem/store", ["/s/a\udcffb"]), VERSION, b"", 4242),
        (_Store("/s/mem/store", []), VERSION, b"nonce=" + b"0" * 31, 4242),
        (_Store("/s/mem/store", []), VERSION, b"nonce=" + b"0" * 129, 4242),
        (
            _Store("/s/mem/store", []),
            VERSION,
            b"nonce=bad&nonce=" + NONCE.encode(),
            4242,
        ),
        (_Store("/s/mem/store", []), VERSION, good + b"&nonce=bad", 4242),
        (_Store("/s/mem/store", []), VERSION, b"nonce=" + NONCE.upper().encode(), 4242),
        (_Store("/s/mem/store", []), VERSION, b"nonce=%30" + NONCE[1:].encode(), 4242),
        (_Store("/s/mem/store", []), VERSION, b"nonce=+" + NONCE[1:].encode(), 4242),
        (_Store("/s/mem/store", []), VERSION, b"nonce", 4242),
        (_Store("/s/mem/store", []), VERSION, b"&&nonce=&x", 4242),
        (_Store("/s/mem/store", []), VERSION, b"NONCE=" + NONCE.encode(), 4242),
        (_Store("/s/mem/store", []), VERSION, b"non%63e=" + NONCE.encode(), 4242),
        (
            _Store("/s/mem/store", []),
            VERSION,
            b"nonce=" + NONCE.encode() + b"%00",
            4242,
        ),
        (_Store("/s/mem/store", []), VERSION, b"nonce=%FF" + NONCE.encode(), 4242),
        (
            _Store("/s/mem/store", []),
            VERSION,
            b"nonce=" + NONCE.encode() + b";x=1",
            4242,
        ),
        (
            _Store("/s/mem/store", []),
            VERSION,
            b"a=1=2&nonce=" + NONCE.encode() + b"&b",
            4242,
        ),
    ]:
        row: dict[str, Any] = {
            "k": "hl",
            **text_field("store", store.path),
            "version": version,
        }
        if store._orphans is None:
            row["orphans"] = None
        else:
            row["orphans"] = [text_field("p", o) for o in store._orphans]
        row.update(
            {"q": _l1(query), "pid": pid, "r": _health(store, version, query, pid)}
        )
        rows.append(row)
    return rows


def generate() -> dict[str, bytes]:
    with _real_app() as (client, recorder, table, calls):
        routed = _route_rows(client, recorder, calls)
    rows = [
        *_target_rows(),
        *_leaf_rows(),
        *_request_rows(table),
        *_table_rows(),
        *routed,
        *_health_rows(),
    ]
    header = {
        "fixture": "daemon_guards",
        "count": len(rows),
        "token": TOKEN,
        "port": PORT,
        "max_body_bytes": MAX_BODY_BYTES,
        "routes": table,
        "allow": "sorted: Starlette joins a set, whose order follows PYTHONHASHSEED",
    }
    return {"daemon_guards.jsonl": jsonl([header, *rows])}
