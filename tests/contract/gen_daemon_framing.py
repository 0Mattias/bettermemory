"""Fixtures: what uvicorn's h11 protocol refuses before the daemon's app
runs (``daemon_framing.jsonl``, ungated).

The native build reads them in
``native/crates/bettermemory-serve/src/http.rs`` (`h11_framing`), the
check the axum shell makes before the three guards of `daemon._wire_app`.
Each row is one request head sent to uvicorn's own `H11Protocol` (no
socket): ``v`` the HTTP version, ``h`` the header pairs in order (latin-1;
a value over 64 characters spelled as pieces ``[unit, count]``). ``r`` is
null where the app ran, with ``seen`` the headers the app's scope held
(names lowercased, a Content-Length list folded to its one value); else
the reply h11 sent before any app ran: status, header pairs and body.

The cases are the ones h11 answers 400 for (an HTTP/1.1 request with no
Host, more than one Host, a Content-Length that is not 1 to 20 plain
digits, Content-Length values that differ, a Transfer-Encoding other than one
``chunked``) with their near misses, and
the header lists of every scripted request of ``daemon_guards.jsonl``,
so that a test replaying those requests through the shell knows which
of them h11 takes.

A row of ``k`` ``app`` is a whole request on the wire (method ``m``,
target ``t`` and header values latin-1, version ``v``, the body ``body``
as the app receives it, sent chunked where a Transfer-Encoding is among
the headers) through uvicorn's own `H11Protocol` around the three
middlewares as `_wire_app` orders them and the daemon's route table
(read off a real `build_app`): the real ``/health`` endpoint
(`_add_health_route` over a stand-in store at ``/s/mem/store`` with no
orphans, version ``0.0.0+fixture``, pid 4242) and, for every other
route, the stub endpoint of ``daemon_guards.jsonl``'s ``req`` rows, which
answers ``<path> <message type> <body length> <more_body>``. ``r`` is the
first reply on the wire: status, the ``content-type``, ``location`` and
``allow`` headers where present (``allow`` sorted) and the body. These
are heads h11 reads otherwise than hyper's HTTP/1 parser: a fragment in
the target, Transfer-Encoding beside Content-Length, Content-Length
values equal as numbers and not as text or in a list, control bytes in
a value, Transfer-Encoding on HTTP/1.0, the characters the http crate's
`Uri` refuses, a target that starts with ``%2F``, more than 100 headers.
"""

from __future__ import annotations

import asyncio
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any
from unittest import mock

import uvicorn
from uvicorn.protocols.http.h11_impl import H11Protocol
from uvicorn.server import ServerState

from starlette.applications import Starlette
from starlette.routing import Route

from bettermemory import daemon

from ._common import jsonl
from .gen_daemon_guards import (
    AUTH,
    NONCE,
    PORT,
    TOKEN,
    VERSION,
    _AsgiEndpoint,
    _endpoint,
    _real_app,
    _requests,
    _spell,
    _Store,
    _Transport,
    _wrapped,
)


def _l1(data: bytes) -> str:
    return data.decode("latin-1")


def _head(version: str, headers: list[list[str]]) -> bytes:
    lines = [b"POST /api/v1/hook/stop HTTP/" + version.encode("ascii")]
    lines += [n.encode("latin-1") + b": " + v.encode("latin-1") for n, v in headers]
    return b"\r\n".join(lines) + b"\r\n\r\n"


def _parse(out: bytes) -> dict[str, Any]:
    head, _, body = out.partition(b"\r\n\r\n")
    status_line, *lines = head.split(b"\r\n")
    pairs = [line.split(b": ", 1) for line in lines]
    return {
        "s": int(status_line.split(b" ")[1]),
        "h": [[_l1(n), _l1(v)] for n, v in pairs],
        "b": _l1(body),
    }


def _through_h11(version: str, headers: list[list[str]]) -> dict[str, Any]:
    seen: list[list[list[str]]] = []

    async def app(scope: Any, receive: Any, send: Any) -> None:
        seen.append([[_l1(n), _l1(v)] for n, v in scope["headers"]])
        await send({"type": "http.response.start", "status": 204, "headers": []})
        await send({"type": "http.response.body", "body": b""})

    async def run() -> _Transport:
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
        transport = _Transport()
        protocol.connection_made(transport)  # type: ignore[arg-type]
        protocol.data_received(_head(version, headers))
        for _ in range(50):
            await asyncio.sleep(0)
        return transport

    transport = asyncio.run(run())
    row: dict[str, Any] = {
        "k": "fr",
        "v": version,
        "h": [[n, _spell(v)] for n, v in headers],
    }
    if seen:
        row["r"] = None
        row["seen"] = [[n, _spell(v)] for n, v in seen[0]]
    else:
        row["r"] = _parse(bytes(transport.out))
    return row


HOST = ["host", "127.0.0.1:7397"]

CASES: list[tuple[str, list[list[str]]]] = [
    ("1.1", []),
    ("1.0", []),
    ("1.1", [HOST]),
    ("1.1", [["Host", "127.0.0.1:7397"]]),
    ("1.1", [HOST, HOST]),
    ("1.1", [HOST, ["host", "evil.example"]]),
    ("1.0", [HOST, HOST]),
    ("1.1", [["host", ""]]),
    ("1.1", [HOST, ["content-length", "5"]]),
    ("1.1", [HOST, ["content-length", "+5"]]),
    ("1.1", [HOST, ["content-length", "-5"]]),
    ("1.1", [HOST, ["content-length", "1_0"]]),
    ("1.1", [HOST, ["content-length", "0x5"]]),
    ("1.1", [HOST, ["content-length", ""]]),
    ("1.1", [HOST, ["content-length", "05"]]),
    ("1.1", [HOST, ["content-length", "5, 5"]]),
    ("1.1", [HOST, ["content-length", "5,5"]]),
    ("1.1", [HOST, ["content-length", "5 ,  5"]]),
    ("1.1", [HOST, ["content-length", "5, 6"]]),
    ("1.1", [HOST, ["content-length", "5,"]]),
    ("1.1", [HOST, ["content-length", ","]]),
    ("1.1", [HOST, ["content-length", "5"], ["content-length", "5"]]),
    ("1.1", [HOST, ["content-length", "5"], ["Content-Length", "6"]]),
    ("1.1", [HOST, ["content-length", "5"], ["content-length", "05"]]),
    ("1.1", [HOST, ["content-length", "5, 5"], ["content-length", "5"]]),
    ("1.1", [HOST, ["content-length", "9" * 20]]),
    ("1.1", [HOST, ["content-length", "9" * 21]]),
    ("1.1", [HOST, ["content-length", "0" * 20]]),
    ("1.1", [HOST, ["content-length", "1" + "0" * 20]]),
    ("1.0", [["content-length", "+5"]]),
    ("1.1", [HOST, ["transfer-encoding", "chunked"]]),
    ("1.1", [HOST, ["Transfer-Encoding", "Chunked"]]),
    ("1.1", [HOST, ["transfer-encoding", "gzip"]]),
    ("1.1", [HOST, ["transfer-encoding", "gzip, chunked"]]),
    ("1.1", [HOST, ["transfer-encoding", "chunked"], ["transfer-encoding", "chunked"]]),
    ("1.1", [HOST, ["origin", "  http://localhost\t"]]),
]


# ---------------------------------------------------------------------------
# Whole requests through h11 and the app
# ---------------------------------------------------------------------------


def _health_endpoint() -> Any:
    captured: list[Any] = []

    class _Mcp:
        def custom_route(self, path: str, methods: list[str]) -> Any:
            assert (path, methods) == ("/health", ["GET"])

            def register(fn: Any) -> Any:
                captured.append(fn)
                return fn

            return register

    store = _Store("/s/mem/store", [])
    daemon._add_health_route(_Mcp(), store, TOKEN, VERSION)  # type: ignore[arg-type]
    return captured[0]


def _app(table: list[list[Any]]) -> Any:
    routes = []
    for path, methods in table:
        if path == "/health":
            routes.append(Route(path, endpoint=_health_endpoint(), methods=["GET"]))
        elif methods is None:
            routes.append(Route(path, endpoint=_AsgiEndpoint(path)))
        else:
            routes.append(Route(path, endpoint=_endpoint(path), methods=methods))
    return _wrapped(Starlette(routes=routes), PORT)


def _chunked(headers: list[list[str]]) -> bool:
    return any(n.lower() == "transfer-encoding" for n, _ in headers)


def _request(
    method: str, target: bytes, version: str, headers: list[list[str]], body: bytes
) -> bytes:
    lines = [method.encode("ascii") + b" " + target + b" HTTP/" + version.encode()]
    lines += [n.encode("latin-1") + b": " + v.encode("latin-1") for n, v in headers]
    head = b"\r\n".join(lines) + b"\r\n\r\n"
    if not _chunked(headers):
        return head + body
    chunk = b"%x\r\n" % len(body) + body + b"\r\n" if body else b""
    return head + chunk + b"0\r\n\r\n"


def _first_reply(out: bytes) -> dict[str, Any]:
    head, _, rest = out.partition(b"\r\n\r\n")
    status_line, *lines = head.split(b"\r\n")
    fields = {}
    for line in lines:
        name, _, value = line.partition(b": ")
        fields[_l1(name).lower()] = _l1(value)
    length = fields.get("content-length")
    body = rest if length is None else rest[: int(length)]
    reply: dict[str, Any] = {"s": int(status_line.split(b" ")[1])}
    for field in ("content-type", "location", "allow"):
        if field in fields:
            text = fields[field]
            if field == "allow":
                text = ", ".join(sorted(text.split(", ")))
            reply[field] = text
    reply["b"] = body.decode("utf-8")
    return reply


def _through_app(
    app: Any,
    method: str,
    target: bytes,
    version: str,
    headers: list[list[str]],
    body: bytes,
) -> dict[str, Any]:
    async def run() -> _Transport:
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
        transport = _Transport()
        protocol.connection_made(transport)  # type: ignore[arg-type]
        protocol.data_received(_request(method, target, version, headers, body))
        for _ in range(200):
            await asyncio.sleep(0)
        return transport

    with mock.patch("bettermemory.daemon.os.getpid", return_value=4242):
        transport = asyncio.run(run())
    return {
        "k": "app",
        "m": method,
        "t": _l1(target),
        "v": version,
        "h": [[n, _spell(v)] for n, v in headers],
        "body": _l1(body),
        "r": _first_reply(bytes(transport.out)),
    }


OK = [HOST, ["authorization", AUTH]]
TE = ["transfer-encoding", "chunked"]
OVER = ["content-length", "99999999"]
STOP = b"/api/v1/hook/stop"
SHUTDOWN = b"/api/v1/admin/shutdown"

#: (method, target, version, headers, body).
APP_CASES: list[tuple[str, bytes, str, list[list[str]], bytes]] = [
    # Transfer-Encoding beside a Content-Length over the cap, in either
    # order: h11 keeps both, and the declared check reads the length.
    ("POST", STOP, "1.1", [*OK, TE, OVER], b"hello"),
    ("POST", STOP, "1.1", [*OK, OVER, TE], b"hello"),
    ("POST", SHUTDOWN, "1.1", [*OK, TE, OVER], b"hello"),
    ("POST", STOP, "1.1", [*OK, TE, ["content-length", "5"]], b"hello"),
    ("POST", STOP, "1.1", [*OK, TE], b"hello"),
    # A fragment stays in the path, or in the query after a "?".
    ("GET", b"/health#x", "1.1", [HOST], b""),
    ("GET", b"/health#x", "1.1", OK, b""),
    ("POST", SHUTDOWN + b"#x", "1.1", [*OK, ["content-length", "0"]], b""),
    ("POST", b"/api/v1/hook/prompt#x", "1.1", [*OK, ["content-length", "0"]], b""),
    ("POST", STOP + b"/#frag", "1.1", [*OK, ["content-length", "0"]], b""),
    ("DELETE", b"/mcp#frag", "1.1", OK, b""),
    ("GET", b"/health?nonce=" + NONCE.encode() + b"#zz", "1.1", [HOST], b""),
    ("GET", b"/health?nonce=" + NONCE.encode(), "1.1", [HOST], b""),
    ("GET", b"/health#x?nonce=" + NONCE.encode(), "1.1", [HOST], b""),
    # Content-Length values h11 compares as text, and lists it folds.
    (
        "GET",
        b"/health",
        "1.1",
        [HOST, ["content-length", "0"], ["content-length", "00"]],
        b"",
    ),
    (
        "POST",
        STOP,
        "1.1",
        [*OK, ["content-length", "5"], ["content-length", "05"]],
        b"hello",
    ),
    ("POST", STOP, "1.1", [*OK, ["content-length", "5, 5"]], b"hello"),
    ("POST", STOP, "1.1", [*OK, ["content-length", "4194305, 4194305"]], b""),
    ("POST", STOP, "1.1", [*OK, ["content-length", "18446744073709551616"]], b""),
    # Control bytes in a value (h11's field-vchar is any byte but NUL and
    # whitespace).
    ("GET", b"/health", "1.1", [HOST, ["x-a", "a\x01b"]], b""),
    ("GET", b"/health", "1.1", [HOST, ["x-a", "a\x1fb"]], b""),
    ("GET", b"/health", "1.1", [HOST, ["x-a", "a\x7fb"]], b""),
    ("POST", STOP, "1.1", [*OK, ["x-a", "\x08"], ["content-length", "0"]], b""),
    # Transfer-Encoding on HTTP/1.0.
    ("POST", STOP, "1.0", [*OK, TE], b"hello"),
    # Targets the http crate's Uri refuses or reads otherwise.
    ("POST", b"%2Fapi/v1/hook/stop", "1.1", [*OK, ["content-length", "5"]], b"hello"),
    ("POST", b"%2Fapi/v1/admin/shutdown", "1.1", [*OK, ["content-length", "0"]], b""),
    ("GET", b"%2Fhealth", "1.1", [HOST], b""),
    *(("GET", b"/x" + bytes([c]) + b"y", "1.1", OK, b"") for c in b'"<>\\^`{|}'),
    ("GET", b"/health|", "1.1", [HOST], b""),
    ("GET", b"http://127.0.0.1:7397%2Fhealth", "1.1", [HOST], b""),
    ("GET", b"http://127.0.0.1:7397%2Fhealth", "1.1", OK, b""),
    ("GET", b"/health?nonce=\x80", "1.1", [HOST], b""),
    # More than 100 headers.
    ("GET", b"/health", "1.1", [HOST, *([["x-h", "v"]] * 150)], b""),
    ("POST", STOP, "1.1", [*OK, *([["x-h", "v"]] * 150), ["content-length", "0"]], b""),
]


@contextmanager
def _route_table() -> Iterator[list[list[Any]]]:
    with _real_app() as (_client, _recorder, table, _calls):
        yield table


def generate() -> dict[str, bytes]:
    cases = list(CASES)
    for _port, kind, _method, _target, headers, _script in _requests():
        if kind == "http" and ("1.1", headers) not in cases:
            cases.append(("1.1", headers))
    rows = [_through_h11(version, headers) for version, headers in cases]
    with _route_table() as table:
        app = _app(table)
        rows += [_through_app(app, *case) for case in APP_CASES]
    header = {
        "fixture": "daemon_framing",
        "count": len(rows),
        "read": (
            "Each row is a request head (POST /api/v1/hook/stop, HTTP version v, "
            "headers h) through uvicorn's H11Protocol: r null where the app ran "
            "(seen: the scope's headers), else the reply h11 sent first. A row of "
            "k app is a whole request through H11Protocol and the daemon's "
            "middlewares and route table: r the first reply."
        ),
    }
    return {"daemon_framing.jsonl": jsonl([header, *rows])}
