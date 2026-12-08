"""Fixtures: how h11 under uvicorn reads a request head (``h11_head.jsonl``,
ungated).

The native build reads them in
``native/crates/bettermemory-serve/src/h11.rs`` (unit h11head): a sans-IO
reader of one request head as ``h11.Connection(h11.SERVER,
max_incomplete_event_size=16384)`` reads it under uvicorn 0.54.0's
``H11Protocol``. h11 0.16.0 and uvicorn 0.54.0 are pinned by uv.lock, and
no answer here follows the interpreter or the host, so the file is
ungated.

A ``feed`` row is a byte stream (``in``: chunks, latin-1, long ones spelled
as pieces ``[unit, count]``; ``null`` is the end of input, h11's
``receive_data(b"")``) fed as uvicorn feeds it: after each chunk,
``next_event`` until ``NEED_DATA`` (``"N"``), a ``Request``, a
``ConnectionClosed`` (``"C"``) or a ``RemoteProtocolError``. ``ev`` holds the
events in order. After a refusal or ``"C"`` one more ``next_event`` is
recorded, and nothing more is fed after a ``Request``. A refusal is
``{"e": message, "hint": error_status_hint, "s": their_state}``, the message
with the ``repr`` of the offending line left out (outcome rows: the
message never reaches the wire, where uvicorn sends its fixed 400). A
``Request`` is ``{"req": ...}``: method ``m``, target ``t``, version ``v``,
``raw`` the header lines as h11's reader decodes them (obs-fold joined,
before normalization: ``_decode_header_lines``), ``h`` the headers h11
hands uvicorn (``event.headers``), ``fr`` the body framing
(``_body_framing``), ``ka`` keep-alive (``_cstate.keep_alive``), ``c100``
``client_is_waiting_for_100_continue``, ``sw`` the pending switch
proposals, ``up`` what uvicorn's ``_get_upgrade`` answers, ``s`` the
client's state and ``rest`` the bytes left in the receive buffer.

``split`` (short single-chunk rows): the stream fed as two chunks split
at every byte, each split's last event coded ``<chunk><code>`` (``R`` a
Request equal to the whole feed's but for ``rest``, ``N`` need data, else
the refusal's letter in the header's ``codes``), run-length encoded.

A ``sweep`` row puts each of the 256 bytes in place of ``X`` in its
template and codes each whole feed's event the same way.

The ``digest`` row: 20,000 heads drawn by SplitMix64 from the row's pools
by the rule ``draw`` writes, each fed whole, and the SHA-256 of the
answers (``answer``) joined with newlines.
"""

from __future__ import annotations

import hashlib
from types import SimpleNamespace
from typing import Any

import h11
from h11 import _readers, _receivebuffer, _version
from h11._connection import _body_framing
from uvicorn.protocols.http.h11_impl import H11Protocol

from ._common import jsonl
from .gen_daemon_guards import _spell

MAX = 16384
SPLIT_MAX = 160
SEED = 0x6831_3168_6561_6400
COUNT = 20000
MASK = (1 << 64) - 1

CODES = {
    "a": "illegal request line",
    "b": "illegal request line:",
    "c": "no request line received",
    "d": "illegal header line:",
    "e": "continuation line at start of headers",
    "f": "conflicting Content-Length headers",
    "g": "bad Content-Length",
    "h": "multiple Transfer-Encoding headers",
    "i": "Only Transfer-Encoding: chunked is supported",
    "j": "Missing mandatory Host: header",
    "k": "Found multiple Host: headers",
    "l": "Receive buffer too long",
    "m": "peer unexpectedly closed connection",
    "n": "Can't receive data when peer state is ERROR",
}
LETTER = {message: letter for letter, message in CODES.items()}
#: The refusal each message is, as the port names it: one kind for every
#: message of ``Request``'s validation (Content-Length, Transfer-Encoding and
#: the Host rule), since uvicorn answers them all with the same 400.
KIND = dict(
    zip(
        CODES.values(),
        [
            "LeadingByte",
            "RequestLine",
            "NoRequestLine",
            "HeaderLine",
            "ContinuationAtStart",
        ]
        + ["Headers"] * 6
        + ["TooLong", "Closed", "AfterError"],
        strict=True,
    )
)


def _l1(data: bytes) -> str:
    return data.decode("latin-1")


def _cut(message: str) -> str:
    for prefix in ("illegal request line: ", "illegal header line: "):
        if message.startswith(prefix):
            return prefix.rstrip(" ")
    if message not in LETTER:
        raise AssertionError(f"an h11 message the fixture does not know: {message}")
    return message


def _request(conn: h11.Connection, event: h11.Request, fed: bytes) -> dict[str, Any]:
    buffer = _receivebuffer.ReceiveBuffer()
    buffer += fed
    lines = buffer.maybe_extract_lines()
    assert lines is not None
    raw = list(_readers._decode_header_lines([bytes(line) for line in lines[1:]]))
    framing, args = _body_framing(event.method, event)
    upgrade = H11Protocol._get_upgrade(
        SimpleNamespace(headers=[(k.lower(), v) for k, v in event.headers])  # type: ignore[arg-type]
    )
    proposals = sorted(
        p.__name__.removeprefix("_SWITCH_")
        for p in conn._cstate.pending_switch_proposals
    )
    return {
        "m": _l1(event.method),
        "t": _spell(_l1(event.target)),
        "v": _l1(event.http_version),
        "raw": [[_l1(n), _spell(_l1(v))] for n, v in raw],
        "h": [[_l1(n), _spell(_l1(v))] for n, v in event.headers],
        "fr": [framing, *(str(a) for a in args)],
        "ka": conn._cstate.keep_alive,
        "c100": conn.client_is_waiting_for_100_continue,
        "sw": proposals,
        "up": None if upgrade is None else _l1(upgrade),
        "s": conn.their_state.__name__,
        "rest": _spell(_l1(conn.trailing_data[0])),
    }


def _next(conn: h11.Connection, fed: bytes) -> tuple[Any, str]:
    """One ``next_event``: the event as recorded and its kind."""
    try:
        event = conn.next_event()
    except h11.RemoteProtocolError as exc:
        refusal = {
            "e": _cut(str(exc)),
            "hint": exc.error_status_hint,
            "s": conn.their_state.__name__,
        }
        return refusal, "E"
    if event is h11.NEED_DATA:
        return "N", "N"
    if isinstance(event, h11.ConnectionClosed):
        return "C", "C"
    assert isinstance(event, h11.Request), event
    return {"req": _request(conn, event, fed)}, "R"


def run(chunks: list[bytes | None]) -> list[tuple[Any, str, int]]:
    """The events of a stream fed chunk by chunk, each with the chunk (from
    1) whose feed produced it."""
    conn = h11.Connection(h11.SERVER, max_incomplete_event_size=MAX)
    fed = b""
    out: list[tuple[Any, str, int]] = []
    for index, chunk in enumerate(chunks, start=1):
        conn.receive_data(b"" if chunk is None else chunk)
        fed += chunk or b""
        while True:
            event, kind = _next(conn, fed)
            out.append((event, kind, index))
            if kind == "N":
                break
            if kind in "EC":
                again, again_kind = _next(conn, fed)
                out.append((again, again_kind, index))
            return out
    return out


def _code(event: Any, kind: str) -> str:
    if kind == "E":
        return LETTER[event["e"]]
    return kind


def _without_rest(event: Any) -> Any:
    return {k: v for k, v in event["req"].items() if k != "rest"}


def _splits(data: bytes, whole: list[tuple[Any, str, int]]) -> list[list[Any]]:
    final = whole[0]
    runs: list[list[Any]] = []
    for k in range(1, len(data)):
        events = run([data[:k], data[k:]])
        last = (
            next(e for e in events if e[1] != "N")
            if any(e[1] != "N" for e in events)
            else events[-1]
        )
        event, kind, index = last
        if kind == "R":
            assert final[1] == "R" and _without_rest(event) == _without_rest(
                final[0]
            ), (data, k)
        code = f"{index}{_code(event, kind)}"
        if runs and runs[-1][0] == code:
            runs[-1][1] += 1
        else:
            runs.append([code, 1])
    return runs


def _feed(name: str, chunks: list[bytes | None]) -> dict[str, Any]:
    events = run(chunks)
    row: dict[str, Any] = {
        "k": "feed",
        "id": name,
        "in": [None if c is None else _spell(_l1(c)) for c in chunks],
        "ev": [event for event, _kind, _index in events],
    }
    if len(chunks) == 1 and chunks[0] is not None and len(chunks[0]) <= SPLIT_MAX:
        row["split"] = _splits(chunks[0], events)
    return row


def _sweep(name: str, template: bytes) -> dict[str, Any]:
    codes = []
    for b in range(256):
        event, kind, _index = run([template.replace(b"X", bytes([b]))])[0]
        codes.append(_code(event, kind))
    return {
        "k": "sweep",
        "id": name,
        "template": _l1(template),
        "codes": "".join(codes),
    }


H = b"Host: a\r\n"


def _get(
    *lines: bytes, version: bytes = b"1.1", method: bytes = b"GET", target: bytes = b"/"
) -> bytes:
    return (
        method
        + b" "
        + target
        + b" HTTP/"
        + version
        + b"\r\n"
        + b"".join(lines)
        + b"\r\n"
    )


FEEDS: list[tuple[str, list[bytes | None]]] = [
    # Request lines.
    ("plain", [_get(H)]),
    ("empty method", [b" / HTTP/1.1\r\nHost: a\r\n\r\n"]),
    ("lowercase method", [_get(H, method=b"get")]),
    ("two spaces", [b"GET  / HTTP/1.1\r\nHost: a\r\n\r\n"]),
    ("two spaces before version", [b"GET /  HTTP/1.1\r\nHost: a\r\n\r\n"]),
    ("tab separator", [b"GET\t/ HTTP/1.1\r\nHost: a\r\n\r\n"]),
    ("missing version", [b"GET /\r\nHost: a\r\n\r\n"]),
    ("trailing space after version", [b"GET / HTTP/1.1 \r\nHost: a\r\n\r\n"]),
    ("lowercase http", [b"GET / http/1.1\r\nHost: a\r\n\r\n"]),
    ("HTTP/1.0 without Host", [_get(version=b"1.0")]),
    ("HTTP/1.0 with Host", [_get(H, version=b"1.0")]),
    ("HTTP/1.1 without Host", [_get()]),
    ("HTTP/1.2 without Host", [_get(version=b"1.2")]),
    ("HTTP/1.2 with Host", [_get(H, version=b"1.2")]),
    ("HTTP/2.0 without Host", [_get(version=b"2.0")]),
    ("HTTP/2.0 with Host", [_get(H, version=b"2.0")]),
    ("HTTP/0.9", [_get(version=b"0.9")]),
    ("HTTP/0.9 bare", [b"GET /\r\n\r\n"]),
    ("HTTP/12.0", [_get(H, version=b"12.0")]),
    ("HTTP/1", [_get(H, version=b"1")]),
    ("HTTP/1.x", [_get(H, version=b"1.x")]),
    ("PRI preface", [b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"]),
    ("leading CRLF", [b"\r\n" + _get(H)]),
    ("leading LF", [b"\n" + _get(H)]),
    ("leading space", [b" GET / HTTP/1.1\r\nHost: a\r\n\r\n"]),
    ("leading CR alone", [b"\r"]),
    ("TLS hello", [b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03"]),
    ("incomplete GET", [b"GET / HTTP/1.1\r\nHost: a\r\n"]),
    ("empty request", [b"\r\n\r\n"]),
    # Targets.
    ("fragment", [_get(H, target=b"/health#x")]),
    ("query and fragment", [_get(H, target=b"/a?b=c#d")]),
    ("asterisk", [_get(H, target=b"*")]),
    ("absolute form", [_get(H, target=b"http://127.0.0.1:7397/health")]),
    ("authority form", [_get(H, method=b"CONNECT", target=b"127.0.0.1:7397")]),
    ("target space", [b"GET /a b HTTP/1.1\r\nHost: a\r\n\r\n"]),
    ("target DEL", [_get(H, target=b"/\x7f")]),
    ("target 0x80", [_get(H, target=b"/\x80")]),
    ("target delimiters", [_get(H, target=b'/"<>\\^`{|}')]),
    ("target %2F", [_get(H, target=b"/api%2Fv1/hook/stop")]),
    # Header lines.
    ("no colon", [_get(H, b"Accept\r\n")]),
    ("space before colon", [_get(H, b"Accept : x\r\n")]),
    ("empty name", [_get(H, b": x\r\n")]),
    ("empty value", [_get(H, b"Accept:\r\n")]),
    ("value of spaces", [_get(H, b"Accept:   \r\n")]),
    ("leading and trailing spaces and tabs", [_get(H, b"Accept: \t a b \t \r\n")]),
    ("inner tab", [_get(H, b"Accept: a\tb\r\n")]),
    ("NUL in value", [_get(H, b"Accept: a\x00b\r\n")]),
    ("NUL in name", [_get(H, b"Acc\x00ept: a\r\n")]),
    ("bare CR in value", [_get(H, b"Accept: a\rb\r\n")]),
    ("CR before CRLF", [_get(H, b"Accept: a\r\r\n")]),
    ("vertical tab", [_get(H, b"Accept: a\x0bb\r\n")]),
    ("form feed", [_get(H, b"Accept: a\x0cb\r\n")]),
    ("control bytes", [_get(H, b"Accept: \x01\x1f\x7f\r\n")]),
    ("bytes past ASCII", [_get(H, b"Accept: \x80\xa0\xff\r\n")]),
    ("upper case name", [_get(b"HOST: a\r\n", b"X-Mixed-Case: V\r\n")]),
    ("obs-fold", [_get(H, b"Accept: a\r\n  b\r\n\tc\r\n")]),
    ("obs-fold of spaces only", [_get(H, b"Accept: a\r\n   \r\n")]),
    ("obs-fold first", [_get(b" x: y\r\n", H)]),
    ("obs-fold first tab", [_get(b"\tx\r\n", H)]),
    ("obs-fold into Host", [_get(b"Host:\r\n a\r\n")]),
    ("obs-fold into Content-Length", [_get(H, b"Content-Length: 5,\r\n 5\r\n")]),
    ("LF only", [b"GET / HTTP/1.1\nHost: a\nAccept: b\n\n"]),
    ("LF then CRLF", [b"GET / HTTP/1.1\nHost: a\n\r\n"]),
    ("CR line ends", [b"GET / HTTP/1.1\rHost: a\r\r"]),
    ("mixed line ends", [b"GET / HTTP/1.1\r\nHost: a\nAccept: b\r\n\n"]),
    ("duplicate Host", [_get(H, H)]),
    ("Host with port", [_get(b"Host: 127.0.0.1:7397\r\n")]),
    # Content-Length and Transfer-Encoding.
    ("content-length", [_get(H, b"Content-Length: 5\r\n")]),
    ("content-length list", [_get(H, b"Content-Length: 5, 5\r\n")]),
    ("content-length list unequal", [_get(H, b"Content-Length: 5, 6\r\n")]),
    ("content-length empty member", [_get(H, b"Content-Length: 5,\r\n")]),
    ("content-length empty", [_get(H, b"Content-Length:\r\n")]),
    ("content-length plus", [_get(H, b"Content-Length: +5\r\n")]),
    ("content-length minus", [_get(H, b"Content-Length: -5\r\n")]),
    ("content-length underscore", [_get(H, b"Content-Length: 1_0\r\n")]),
    ("content-length leading zeros", [_get(H, b"Content-Length: 0005\r\n")]),
    (
        "content-length 20 digits",
        [_get(H, b"Content-Length: 99999999999999999999\r\n")],
    ),
    (
        "content-length 21 digits",
        [_get(H, b"Content-Length: 100000000000000000000\r\n")],
    ),
    ("content-length past u64", [_get(H, b"Content-Length: 18446744073709551616\r\n")]),
    (
        "content-length two equal",
        [_get(H, b"Content-Length: 5\r\n", b"Content-Length: 5\r\n")],
    ),
    (
        "content-length two equal as numbers",
        [_get(H, b"Content-Length: 5\r\n", b"Content-Length: 05\r\n")],
    ),
    (
        "content-length two unequal",
        [_get(H, b"Content-Length: 5\r\n", b"Content-Length: 6\r\n")],
    ),
    ("content-length non-ASCII digit", [_get(H, b"Content-Length: \xb9\r\n")]),
    ("chunked", [_get(H, b"Transfer-Encoding: chunked\r\n")]),
    ("chunked upper case", [_get(H, b"Transfer-Encoding: CHUNKED\r\n")]),
    ("chunked mixed case", [_get(H, b"transfer-encoding: ChUnKeD\r\n")]),
    ("gzip, chunked", [_get(H, b"Transfer-Encoding: gzip, chunked\r\n")]),
    ("chunked, chunked", [_get(H, b"Transfer-Encoding: chunked, chunked\r\n")]),
    ("identity", [_get(H, b"Transfer-Encoding: identity\r\n")]),
    (
        "two chunked headers",
        [_get(H, b"Transfer-Encoding: chunked\r\n", b"Transfer-Encoding: chunked\r\n")],
    ),
    (
        "chunked beside content-length",
        [_get(H, b"Content-Length: 5\r\n", b"Transfer-Encoding: chunked\r\n")],
    ),
    (
        "content-length after chunked",
        [_get(H, b"Transfer-Encoding: chunked\r\n", b"Content-Length: 5\r\n")],
    ),
    ("chunked on HTTP/1.0", [_get(b"Transfer-Encoding: chunked\r\n", version=b"1.0")]),
    ("content-length on HTTP/1.0", [_get(b"Content-Length: 3\r\n", version=b"1.0")]),
    # Upgrade, CONNECT, keep-alive and 100-continue.
    (
        "upgrade with connection",
        [_get(H, b"Connection: Upgrade\r\n", b"Upgrade: WebSocket\r\n")],
    ),
    ("upgrade without connection", [_get(H, b"Upgrade: websocket\r\n")]),
    ("upgrade empty", [_get(H, b"Connection: upgrade\r\n", b"Upgrade:\r\n")]),
    ("upgrade of commas", [_get(H, b"Upgrade: , ,\r\n")]),
    (
        "connection list with upgrade",
        [_get(H, b"Connection: keep-alive, Upgrade\r\n", b"Upgrade: h2c\r\n")],
    ),
    (
        "connection twice, upgrade first",
        [
            _get(
                H,
                b"Connection: upgrade\r\n",
                b"Connection: close\r\n",
                b"Upgrade: x\r\n",
            )
        ],
    ),
    (
        "two upgrade headers",
        [_get(H, b"Connection: upgrade\r\n", b"Upgrade: a\r\n", b"Upgrade: B\r\n")],
    ),
    ("connect", [_get(H, method=b"CONNECT", target=b"a:1")]),
    ("connect lowercase", [_get(H, method=b"connect", target=b"a:1")]),
    ("connect on HTTP/1.0", [_get(method=b"CONNECT", target=b"a:1", version=b"1.0")]),
    ("connection close", [_get(H, b"Connection: close\r\n")]),
    ("connection Close list", [_get(H, b"Connection: keep-alive, CLOSE\r\n")]),
    ("connection closed", [_get(H, b"Connection: closed\r\n")]),
    ("HTTP/1.0 keep-alive", [_get(b"Connection: keep-alive\r\n", version=b"1.0")]),
    ("expect", [_get(H, b"Expect: 100-continue\r\n")]),
    ("expect upper case", [_get(H, b"Expect: 100-Continue\r\n")]),
    ("expect list", [_get(H, b"Expect: foo, 100-continue\r\n")]),
    ("expect other", [_get(H, b"Expect: 200-ok\r\n")]),
    ("expect on HTTP/1.0", [_get(b"Expect: 100-continue\r\n", version=b"1.0")]),
    ("expect on HTTP/1.2", [_get(b"Expect: 100-continue\r\n", version=b"1.2")]),
    # What follows a head.
    ("body after head", [_get(H, b"Content-Length: 4\r\n") + b"abcd"]),
    ("pipelined", [_get(H) + _get(H)]),
    ("after refused head", [_get() + _get(H)]),
    ("after refused head, more fed", [_get(b"Accept\r\n"), _get(H)]),
    # Feeds and the end of input.
    ("end of input at once", [None]),
    ("end of input midway", [b"GET / HTTP/1.1\r\n", None]),
    ("end of input after head", [_get(H), None]),
    ("CR then LF", [b"\r", b"\nGET / HTTP/1.1\r\n\r\n"]),
    ("byte by byte", [bytes([b]) for b in _get(H)]),
    ("blank line split", [b"GET / HTTP/1.1\r\nHost: a\r\n\r", b"\n"]),
    ("blank line split after LF", [b"GET / HTTP/1.1\nHost: a\n", b"\n"]),
]


def _sized(total: int) -> bytes:
    """A head of ``total`` bytes, its last header a run of ``a``."""
    start = b"GET / HTTP/1.1\r\nHost: a\r\nx: "
    return start + b"a" * (total - len(start) - 4) + b"\r\n\r\n"


SIZED: list[tuple[str, list[bytes | None]]] = [
    ("head of exactly 16384 bytes", [_sized(MAX)]),
    ("head of 16385 bytes at once", [_sized(MAX + 1)]),
    ("head of 20000 bytes at once", [_sized(20000)]),
    ("16384 bytes buffered, then the blank line", [_sized(MAX + 2)[:-2], b"\r\n"]),
    ("16385 bytes buffered, then the blank line", [_sized(MAX + 3)[:-2], b"\r\n"]),
    (
        "16384 bytes buffered in two feeds",
        [_sized(MAX + 2)[:8000], _sized(MAX + 2)[8000:-2], b"\r\n"],
    ),
    (
        "16385 bytes buffered in two feeds",
        [_sized(MAX + 3)[:8000], _sized(MAX + 3)[8000:-2], b"\r\n"],
    ),
    ("a line of 20000 bytes and no end", [b"GET /" + b"a" * 19995]),
    ("refused early at any size", [b" " + b"a" * 20000]),
]

SWEEPS: list[tuple[str, bytes]] = [
    ("method byte", b"X / HTTP/1.1\r\nHost: a\r\n\r\n"),
    ("target byte", b"GET /X HTTP/1.1\r\nHost: a\r\n\r\n"),
    ("version digit", b"GET / HTTP/1.X\r\nHost: a\r\n\r\n"),
    ("name byte", b"GET / HTTP/1.1\r\nHost: a\r\naXb: c\r\n\r\n"),
    ("value byte", b"GET / HTTP/1.1\r\nHost: a\r\nx: aXb\r\n\r\n"),
    ("value first byte", b"GET / HTTP/1.1\r\nHost: a\r\nx: Xb\r\n\r\n"),
    ("value last byte", b"GET / HTTP/1.1\r\nHost: a\r\nx: aX\r\n\r\n"),
    ("continuation byte", b"GET / HTTP/1.1\r\nHost: a\r\nx: a\r\nXb\r\n\r\n"),
    ("first byte alone", b"X"),
]

POOLS: dict[str, list[list[Any]]] = {
    "methods": [
        ["GET", 30],
        ["POST", 20],
        ["CONNECT", 3],
        ["get", 2],
        ["HEAD", 3],
        ["PRI", 1],
        ["M-1", 1],
        ["G\x00T", 1],
        ["", 1],
    ],
    "sp": [[" ", 60], ["  ", 1], ["\t", 1], ["", 1]],
    "targets": [
        ["/", 10],
        ["/health", 10],
        ["/a?b=c", 5],
        ["/a#f", 5],
        ["*", 2],
        ["a:1", 2],
        ["http://h/p", 2],
        ["/%2F", 2],
        ['/"<>', 2],
        ["/\x7f", 1],
        ["/\x80", 1],
        ["", 1],
    ],
    "versions": [
        ["HTTP/1.1", 40],
        ["HTTP/1.0", 10],
        ["HTTP/1.2", 3],
        ["HTTP/2.0", 3],
        ["HTTP/0.9", 2],
        ["HTTP/12.0", 1],
        ["http/1.1", 1],
    ],
    "eols": [["\r\n", 60], ["\n", 6], ["\r", 1], ["\r\r\n", 1]],
    "names": [
        ["Host", 30],
        ["Content-Length", 6],
        ["content-length", 3],
        ["Transfer-Encoding", 5],
        ["Connection", 5],
        ["Expect", 4],
        ["Upgrade", 4],
        ["X-A", 10],
        ["x-a", 5],
        ["X A", 1],
        ["", 1],
        [" ", 3],
        ["\t", 2],
        ["Host ", 1],
        ["H\x00st", 1],
    ],
    "colons": [
        [": ", 60],
        [":", 6],
        [":\t", 3],
        [": \t", 3],
        [" :", 1],
        ["", 1],
        [":  ", 3],
    ],
    "values": [
        ["a", 20],
        ["127.0.0.1:7397", 10],
        ["5", 5],
        ["05", 3],
        ["5, 5", 3],
        ["5,6", 1],
        ["+5", 1],
        ["", 3],
        ["chunked", 4],
        ["CHUNKED", 2],
        ["gzip, chunked", 1],
        ["close", 4],
        ["upgrade", 4],
        ["keep-alive, Upgrade", 3],
        ["100-continue", 4],
        ["100-Continue, x", 2],
        ["websocket", 3],
        ["a b", 3],
        ["a\x00b", 1],
        ["a\rb", 1],
        ["\x80\xff", 2],
        ["\x01\x7f", 2],
        ["99999999999999999999", 1],
        ["123456789012345678901", 1],
        [" a ", 2],
    ],
    "ends": [["\r\n", 40], ["\n", 5], ["\r", 1], ["", 2]],
}


class SplitMix64:
    def __init__(self, seed: int) -> None:
        self.state = seed & MASK

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)

    def pick(self, pool: list[list[Any]]) -> str:
        """A member, each as likely as its weight: ``next % total`` read
        along the cumulative weights."""
        at = self.next() % sum(weight for _member, weight in pool)
        for member, weight in pool:
            if at < weight:
                return str(member)
            at -= weight
        raise AssertionError("unreachable")


def draw(rng: SplitMix64) -> bytes:
    """One head: method, separator, target, separator, version, line end;
    ``next % 4`` header lines of name, colon, value and line end; an end."""
    p = POOLS
    head = "".join(
        rng.pick(p[k]) for k in ("methods", "sp", "targets", "sp", "versions", "eols")
    )
    for _ in range(rng.next() % 4):
        head += "".join(rng.pick(p[k]) for k in ("names", "colons", "values", "eols"))
    head += rng.pick(p["ends"])
    return head.encode("latin-1")


def answer(event: Any, kind: str) -> str:
    """One whole feed's event as a line of text: ``N``, ``E <kind>`` (the
    refusal's ``KIND``), or ``R`` with the request's fields."""
    if kind != "R":
        return "N" if kind == "N" else f"E {KIND[event['e']]}"
    r = event["req"]

    def pairs(items: list[list[str]]) -> str:
        return ";".join(f"{n}={v}" for n, v in items)

    fields = [
        r["m"],
        r["t"],
        r["v"],
        pairs(r["raw"]),
        pairs(r["h"]),
        ",".join(r["fr"]),
        str(int(r["ka"])),
        str(int(r["c100"])),
        ",".join(r["sw"]),
        "-" if r["up"] is None else f"={r['up']}",
        r["rest"],
    ]
    return "R " + "|".join(fields)


def _digest() -> dict[str, Any]:
    rng = SplitMix64(SEED)
    lines = []
    for _ in range(COUNT):
        event, kind, _index = run([draw(rng)])[0]
        assert kind != "R" or all(
            isinstance(x, str) for x in (event["req"]["t"], event["req"]["rest"])
        )
        lines.append(answer(event, kind))
    text = "".join(line + "\n" for line in lines)
    return {
        "k": "digest",
        "id": "seeded heads",
        "seed": SEED,
        "count": COUNT,
        "pools": POOLS,
        "kinds": {k: sum(1 for line in lines if line[0] == k) for k in "ENR"},
        "sha256": hashlib.sha256(text.encode("utf-8")).hexdigest(),
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_feed(name, chunks) for name, chunks in FEEDS + SIZED]
    rows += [_sweep(name, template) for name, template in SWEEPS]
    rows.append(_digest())
    header = {
        "fixture": "h11_head",
        "count": len(rows),
        "h11": _version.__version__,
        "max_incomplete_event_size": MAX,
        "codes": CODES,
        "kinds": KIND,
        "patterns": {
            "request_line_re": [
                _l1(_readers.request_line_re.pattern),
                _readers.request_line_re.flags,
            ],
            "header_field_re": [
                _l1(_readers.header_field_re.pattern),
                _readers.header_field_re.flags,
            ],
            "obs_fold_re": [
                _l1(_readers.obs_fold_re.pattern),
                _readers.obs_fold_re.flags,
            ],
            "blank_line_regex": [
                _l1(_receivebuffer.blank_line_regex.pattern),
                _receivebuffer.blank_line_regex.flags,
            ],
        },
        "read": (
            "feed: chunks in (null the end of input) through h11.Connection(SERVER, "
            "max_incomplete_event_size=16384) as uvicorn drains it; ev the events. "
            "sweep: each byte for X, the event's code. digest: SplitMix64 heads."
        ),
    }
    return {"h11_head.jsonl": jsonl([header, *rows])}
