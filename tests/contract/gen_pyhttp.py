"""Fixtures: `http.client`'s reply reader as the daemon client uses it
(``pyhttp.jsonl``, ``pyhttp_python.jsonl``, ``pyhttp_platform.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/pyhttp.rs``. This pins
`http.client`'s `HTTPConnection.request`, `getresponse` and
`HTTPResponse.read` of CPython 3.13.13, and through them `_read_status`,
`begin`, `_read_headers`, `parse_headers` (`email.feedparser`'s header
rules under `compat32`), `_check_close`, `_read_chunked`,
`_get_chunk_left`, `_read_next_chunk_size`, `_read_and_discard_trailer`,
`_safe_read`, `_get_hostport`, `putrequest`, `putheader` and
`endheaders`.

A reply row serves the bytes ``x`` (or, one per request, ``xs``) from a
thread on 127.0.0.1: the thread reads a request, sends the next reply,
and after the last closes its side and reads until the client closes.
The client runs the steps ``s`` (default ``["q:GET", "g", null]``) on one
`HTTPConnection`: ``q:<method>`` is ``request(method, "/x")``, ``g``
`getresponse()`, an integer ``read(n)`` and null ``read()``. ``o`` holds
each step's outcome: null for a request sent, for ``g`` the reply
(``s`` status, ``r`` reason, ``v`` version, ``h`` the fields as `items()`
gives them, ``u`` the unix-from line where there is one, ``ch``
`chunked`, ``len`` `length` in decimal or null, ``wc`` `will_close`),
for a read its bytes; a step that raises gives ``{"c": class, "a":
args}`` (``{"c", "p", "x"}`` for IncompleteRead: the partial bytes and the
expected count in decimal or null; an OSError's class alone), and a
``g`` that raises ends the steps. ``cl`` is the last reply's
`isclosed()` and ``sk`` whether the connection's socket is None.
Bytes and texts (latin-1) are spelled as a string or a list of pieces,
a string or ``[string, n]`` for that string ``n`` times.

``hp`` rows are `_get_hostport` (``host``, ``port``): ``h`` and ``p``
(decimal) or the class raised. The ``kn`` row is `_is_legal_header_name`
of the header names the native build once knew the answer for, while its
engine refused the pattern's ``\\s`` in a bytes pattern; the engine now
builds it, and the ``rq`` rows of ``HEADER_NAMES`` check other names
through `putheader`.

A ``pc`` row serves its bytes ``x`` from a scripted socket instead, all of
them from the start, each `recv_into` ending at the next multiple of
``pc`` bytes: which bytes past a reply the reader's buffer holds (and so
where the next reply on the connection starts) follows the sizes the
release's `BufferedReader` asks `recv` for.

An ``rq`` row is the bytes ``w`` `request` writes (``m`` method, ``u`` URL,
``b`` body, ``hd`` headers, ``host`` and ``port``) or the class it raises.

``pyhttp.jsonl`` holds the rows on which 3.11 to 3.14 agree, the request
bytes among them; rows with 100 or more interim replies or more than 100
trailer lines (3.14 refuses them), a continuation after an empty first
value (3.11 joins it otherwise), the chunk sizes and Content-Length
values read by ``int`` (3.14.11 refuses a sign, a radix prefix,
underscores and spaces) and the ``pc`` rows (3.14's buffer is 128 KiB)
go in ``pyhttp_python.jsonl`` (3.13.13 alone, declined under
any other release); the ports the C library answers go in
``pyhttp_platform.jsonl`` (gated on the platform and the release:
``getaddrinfo`` refuses them on macOS, glibc reads them modulo 65,536).
Rows carrying ``difference`` are the native build's bound on interim
replies and trailer lines (D1, D2) and its refusal of a port outside
0-65535 on every system (D3), written by this generator without asking
the reference.
"""

from __future__ import annotations

import http.client
import socket
import sys
import threading
from collections.abc import Iterator
from typing import Any

from ._common import jsonl

REPRODUCES = "3.13.13"
#: The native build's bound on interim replies and on trailer lines.
MAX_INTERIM = 1000
DEFAULT_STEPS: list[Any] = ["q:GET", "g", None]
TIMEOUT = 10.0

STATED = {
    "D1": "1000 or more interim (100) replies raise HTTPException "
    "('got more than 1000 interim responses'); "
    "3.13 reads on without bound, 3.14 refuses from 100 on",
    "D2": "more than 1000 trailer lines raise HTTPException "
    "('got more than 1000 trailers'); "
    "3.13 reads on without bound, 3.14 refuses past 100",
    "D3": "a port outside 0-65535 raises gaierror before any connection on "
    "every system; the reference's getaddrinfo refuses it on macOS and "
    "reads it modulo 65536 under glibc",
}

Piece = str | tuple[str, int]


def _join(pieces: list[Piece]) -> bytes:
    return b"".join(
        (p if isinstance(p, str) else p[0] * p[1]).encode("latin-1") for p in pieces
    )


def _pieces_json(pieces: list[Piece]) -> Any:
    out = [p if isinstance(p, str) else [p[0], p[1]] for p in pieces]
    return out[0] if len(out) == 1 and isinstance(out[0], str) else out


def spell(data: bytes | str) -> Any:
    """Bytes (or latin-1 text) as pieces, runs of 16 or more of one
    character as ``[c, n]``."""
    text = data.decode("latin-1") if isinstance(data, bytes) else data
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
    return _pieces_json(pieces) if pieces else ""


def _read_request(conn: socket.socket, held: bytearray) -> bytes | None:
    while b"\r\n\r\n" not in held:
        data = conn.recv(65536)
        if not data:
            return None
        held += data
    head, _, rest = bytes(held).partition(b"\r\n\r\n")
    length = 0
    for line in head.split(b"\r\n"):
        name, _, value = line.partition(b":")
        if name.lower() == b"content-length":
            length = int(value)
    while len(rest) < length:
        data = conn.recv(65536)
        if not data:
            break
        rest += data
    held[:] = rest[length:]
    return head + b"\r\n\r\n" + rest[:length]


def _serve(replies: list[bytes]) -> tuple[int, threading.Thread]:
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    listener.settimeout(TIMEOUT)
    port = listener.getsockname()[1]

    def run() -> None:
        try:
            conn, _ = listener.accept()
        except OSError:
            listener.close()
            return
        conn.settimeout(TIMEOUT)
        held = bytearray()
        try:
            for reply in replies:
                if _read_request(conn, held) is None:
                    break
                conn.sendall(reply)
            conn.shutdown(socket.SHUT_WR)
            while conn.recv(65536):
                pass
        except OSError:
            pass
        finally:
            conn.close()
            listener.close()

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    return port, thread


def _error(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, http.client.IncompleteRead):
        expected = None if exc.expected is None else spell(str(exc.expected))
        return {"c": "IncompleteRead", "p": spell(exc.partial), "x": expected}
    name = type(exc).__name__
    if isinstance(exc, http.client.HTTPException) and not isinstance(
        exc, http.client.InvalidURL
    ):
        return {"c": name, "a": [spell(str(a)) for a in exc.args]}
    # An OSError's text is the host's; a request check's holds a repr.
    return {"c": name}


def _reply(r: http.client.HTTPResponse) -> dict[str, Any]:
    assert r.headers is not None
    out: dict[str, Any] = {
        "s": r.status,
        "r": spell(r.reason),
        "v": r.version,
        "h": [[k, spell(v)] for k, v in r.headers.items()],
        "ch": r.chunked,
        "len": None if r.length is None else spell(str(r.length)),
        "wc": r.will_close,
    }
    unixfrom = r.headers.get_unixfrom()
    if unixfrom is not None:
        out["u"] = spell(unixfrom)
    return out


def _run_steps(conn: http.client.HTTPConnection, steps: list[Any]) -> dict[str, Any]:
    outcomes: list[Any] = []
    response: http.client.HTTPResponse | None = None
    for step in steps:
        try:
            if isinstance(step, str) and step.startswith("q:"):
                conn.request(step[2:], "/x")
                outcomes.append(None)
            elif step == "g":
                response = conn.getresponse()
                outcomes.append(_reply(response))
            else:
                assert response is not None
                outcomes.append(spell(response.read(step)))
        except Exception as exc:
            outcomes.append(_error(exc))
            if step == "g":
                response = None
                break
    return {
        "o": outcomes,
        "cl": None if response is None else response.isclosed(),
        "sk": conn.sock is None,
    }


def run_reply(replies: list[bytes], steps: list[Any]) -> dict[str, Any]:
    port, thread = _serve(replies)
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=TIMEOUT)
    try:
        return _run_steps(conn, steps)
    finally:
        conn.close()
        thread.join(TIMEOUT)


class _Pieces:
    """A connected socket whose stream is ``data`` from the start, each
    `recv_into` ending at the next multiple of ``piece`` bytes; its file is
    the release's own ``socket.makefile("rb")``."""

    def __init__(self, data: bytes, piece: int) -> None:
        self.data = data
        self.piece = piece
        self.at = 0
        self._io_refs = 0

    def recv_into(self, b: memoryview, nbytes: int = 0) -> int:
        end = min(len(self.data), (self.at // self.piece + 1) * self.piece)
        end = min(end, self.at + len(b))
        n = end - self.at
        b[:n] = self.data[self.at : end]
        self.at = end
        return n

    def makefile(self, mode: str) -> Any:
        opener: Any = socket.socket.makefile
        return opener(self, mode)

    def _decref_socketios(self) -> None:
        self._io_refs -= 1

    def sendall(self, data: bytes) -> None:
        pass

    def close(self) -> None:
        pass


def run_pieces(data: bytes, piece: int, steps: list[Any]) -> dict[str, Any]:
    conn = http.client.HTTPConnection("127.0.0.1", 7397, timeout=TIMEOUT)
    conn.sock = _Pieces(data, piece)
    try:
        return _run_steps(conn, steps)
    finally:
        conn.close()


R200 = "HTTP/1.1 200 OK\r\n"
CONT = "HTTP/1.1 100 Continue\r\n\r\n"
CHUNKED = R200 + "Transfer-Encoding: chunked\r\n\r\n"


def _cl(body: str, n: int | str | None = None, head: str = R200) -> list[Piece]:
    length = len(body) if n is None else n
    return [f"{head}Content-Length: {length}\r\n\r\n{body}"]


def _reply_cases() -> Iterator[dict[str, Any]]:
    """The rows on which 3.11 to 3.14 agree."""
    hello = _cl("hello")
    for steps in (None, ["q:GET", "g", 2, 2, 2, None], ["q:GET", "g", 10, 3]):
        yield {"x": hello, "s": steps}
    yield {"x": hello, "s": ["q:GET", "g", 0, 5, 0, None]}
    # The 100 skip: headers read and dropped; any other 1xx is final.
    yield {"x": [CONT, *hello]}
    yield {
        "x": ["HTTP/1.1 100 Continue\r\nX-A: 1\r\nContent-Length: 9\r\n\r\n", *hello]
    }
    yield {"x": [(CONT, 99), *hello]}
    yield {"x": [CONT, "HTTP/1.1 100 Continue\r\n"]}
    yield {"x": [CONT]}
    yield {"x": [CONT, "garbage\r\n\r\n"]}
    for status in ("101 Switching Protocols", "102 Processing", "199 X"):
        yield {"x": [f"HTTP/1.1 {status}\r\nContent-Length: 4\r\n\r\nrest"]}
    for status in ("204 No Content", "304 Not Modified"):
        yield {"x": _cl("hello", 5, f"HTTP/1.1 {status}\r\n")}
    yield {"x": hello, "s": ["q:HEAD", "g", None]}
    yield {"x": [R200 + "\r\nbody"], "s": ["q:HEAD", "g", 2]}
    # Chunked framing.
    good = [CHUNKED + "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"]
    for steps in (None, ["q:GET", "g", 3, 3, 3, 3, None], ["q:GET", "g", 100, 1]):
        yield {"x": good, "s": steps}
    yield {"x": good, "s": ["q:GET", "g", 5, 0, 6, 0, None]}
    # How a chunk size or a Content-Length is read as a number moves by
    # release (3.14.11 refuses a sign, a radix prefix, underscores and
    # spaces): those rows are `_number_cases`, in pyhttp_python.jsonl.
    yield {"x": [CHUNKED + "5\r\nhello\r\nzz\r\n"]}
    yield {"x": [CHUNKED + "5\r\nhello\r\nzz\r\n"], "s": ["q:GET", "g", 5, None, None]}
    yield {"x": [CHUNKED + "a\r\nhello"]}
    yield {"x": [CHUNKED + "a\r\nhello"], "s": ["q:GET", "g", 3, None]}
    yield {"x": [CHUNKED + "5\r\nhello"]}
    yield {"x": [CHUNKED + "5\r\nhelloXY3\r\nabc\r\n0\r\n\r\n"]}
    yield {"x": [CHUNKED + "5\r\nhello\r\n0\r\n"]}
    yield {"x": [CHUNKED + "5\r\nhello\r\n0\r\nX-T: 1\r\nX-U: 2\r\n\r\ntail"]}
    yield {"x": [CHUNKED + "5\r\nhello\r\n0\r\n", ("X-T: 1\r\n", 100), "\r\n"]}
    yield {"x": [CHUNKED + "0\r\n", "T: ", ("t", 65530), "\r\n\r\n"]}
    yield {"x": [CHUNKED + "0\r\n", "T: ", ("t", 65531), "\r\n\r\n"]}
    yield {"x": [CHUNKED, ("0", 65534), "\r\n\r\n"]}
    yield {"x": [CHUNKED, ("0", 65535), "\r\n\r\n"]}
    big = 300_000
    yield {"x": [CHUNKED + f"{big:x}\r\n", ("b", big), "\r\n0\r\n\r\n"]}
    for te in (
        "Chunked",
        "CHUNKED",
        "chunked ",
        "chunked, gzip",
        "gzip, chunked",
        "chunk",
    ):
        yield {
            "x": [
                R200 + f"Transfer-Encoding: {te}\r\nContent-Length: 3\r\n\r\n"
                "3\r\nabc\r\n0\r\n\r\n"
            ]
        }
    yield {"x": _cl("hello", 9), "s": ["q:GET", "g", 10, None]}
    yield {"x": _cl("hello", 9), "s": ["q:GET", "g", 5, 5, None]}
    yield {"x": [R200 + "Content-Length: 3\r\nContent-Length: 5\r\n\r\nhello"]}
    yield {"x": [R200 + "\r\nclose delimited"]}
    yield {"x": [R200 + "\r\nclose delimited"], "s": ["q:GET", "g", 5, 100, None]}
    yield {"x": [R200 + "Content-Length: 5\r\n\r\n", ("b", 200_000)]}
    yield {"x": [R200 + "Content-Length: 200000\r\n\r\n", ("b", 200_000)]}
    # will_close: HTTP/1.0's keep-alive rules, Connection, Proxy-Connection.
    for version in ("HTTP/1.0", "HTTP/0.9"):
        for extra in (
            "",
            "Keep-Alive: timeout=5\r\n",
            "Keep-Alive: \r\n",
            "Connection: Keep-Alive\r\n",
            "Connection: x-keep-alive-y\r\n",
            "Proxy-Connection: keep-alive\r\n",
            "Connection: close\r\n",
        ):
            yield {"x": [f"{version} 200 OK\r\n{extra}Content-Length: 2\r\n\r\nok"]}
    for extra in (
        "",
        "Connection: close\r\n",
        "Connection: Keep-Alive, CLOSE\r\n",
        "Connection: closed\r\n",
        "Connection: keep-alive\r\n",
        "Proxy-Connection: close\r\n",
        "Keep-Alive: 5\r\n",
    ):
        yield {"x": [R200 + extra + "Content-Length: 2\r\n\r\nok"]}
    # Status lines.
    for line in (
        "HTTP/1.1 abc OK",
        "FOO 200 OK",
        "HTTP/1.1 99 X",
        "HTTP/1.1 1000 X",
        "HTTP/1.1 +200 OK",
        "HTTP/1.1 2_00 OK",
        "HTTP/1.1 200",
        "HTTP/1.1 200 ",
        "HTTP/1.1",
        "",
        "   ",
        "HTTP/1.1  200   OK  ",
        "HTTP/1.1 200\x1c",
        "HTTP/1.1 200\x1cOK",
        "HTTP/1.1\x85200 OK\xa0",
        "HTTP/1.1 200 caf\xe9",
        "HTTP/2.0 200 OK",
        "HTTP/1.5 200 OK",
        "HTTP/1. 200 OK",
        "HTTP/ 200 OK",
        "http/1.1 200 OK",
        "HTTP/10 200 OK",
        "HTTP/1.1 0200 OK",
        "HTTP/1.1 999 X",
    ):
        yield {"x": [line + "\r\nContent-Length: 2\r\n\r\nok"]}
    yield {"x": [""]}
    yield {"x": ["HTTP/1.1 200 OK"]}
    yield {"x": ["HTTP/1.1 200 OK\nContent-Length: 2\n\nok"]}
    yield {"x": ["HTTP/1.1 200 OK\rContent-Length: 2\r\r\nok"]}
    yield {"x": [R200 + "A: 1\rB: 2\r\nContent-Length: 2\r\n\r\nok"]}
    yield {"x": [R200 + "A: 1\r\rContent-Length: 2\r\n\r\nok"]}
    yield {"x": [R200 + "A: 1\r\n\rContent-Length: 2\r\n\r\nok"]}
    # Line lengths: 65,536 bytes with the line end are read, 65,537 refused.
    for width in (65536, 65537):
        yield {
            "x": ["HTTP/1.1 200 ", ("K", width - 15), "\r\nContent-Length: 2\r\n\r\nok"]
        }
        yield {"x": [R200 + "X: ", ("v", width - 5), "\r\nContent-Length: 2\r\n\r\nok"]}
        yield {
            "x": ["HTTP/1.1 100 Continue\r\nX: ", ("v", width - 5), "\r\n\r\n", *hello]
        }
    yield {"x": ["HTTP/1.1 200 ", ("K", 70000)]}
    # The header count: 99 lines and the blank one, then 100.
    for lines in (99, 100):
        yield {"x": [R200, ("X: y\r\n", lines - 1), "Content-Length: 2\r\n\r\nok"]}
        yield {"x": ["HTTP/1.1 100 Continue\r\n", ("X: y\r\n", lines), "\r\n", *hello]}
    # The block ends at the first line headerRE does not match.
    for stop in (
        "not a header",
        "A : b",
        "\u00e9: x",
        "[: x",
        "\x7f: x",
        "\r",
        "\x00: x",
    ):
        yield {"x": [R200 + f"X: 1\r\n{stop}\r\nContent-Length: 2\r\n\r\nok"]}
        yield {
            "x": [
                R200
                + f"{stop}\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n"
            ]
        }
        yield {
            "x": [R200 + f"Content-Length: 2\r\n{stop}\r\nConnection: close\r\n\r\nok"]
        }
    for line in (
        "!#$%&'*+-.^_`|~09;<=>?@[\\]{}: v",
        ":x",
        ": x",
        "A:",
        "A:b",
        "A:\tb\t",
        "a-b:  c  ",
        "X:\x00y",
        "X:caf\xe9 \xff",
    ):
        yield {"x": [R200 + f"{line}\r\nContent-Length: 2\r\n\r\nok"]}
    # Continuations and the unix-from line.
    for block in (
        " X: 1\r\nContent-Length: 2\r\n",
        "\tX: 1\r\n Y\r\nContent-Length: 2\r\n",
        "A: 1\r\n 2\r\n\t3\r\nContent-Length: 2\r\n",
        "A: 1\r\n\r 2\r\nContent-Length: 2\r\n",
        "A: x\r \r\nContent-Length: 2\r\n",
        "From someone\r\nContent-Length: 2\r\n",
        "From someone\nContent-Length: 2\r\n",
        "From \r\nContent-Length: 2\r\n",
        "From: x\r\nContent-Length: 2\r\n",
        "A: 1\r\nFrom someone\r\n 2\r\nContent-Length: 2\r\n",
        "Content-Length: 2\r\nFrom someone\r\n",
        "Content-Length: 2\r\nFrom someone\r\nB: 1\r\n",
        ":x\r\n y\r\nContent-Length: 2\r\n",
        "Content-Type: multipart/mixed; boundary=b\r\nContent-Length: 2\r\nx\r\n"
        "--b\r\nC: d\r\n",
    ):
        yield {"x": [R200 + block + "\r\nok"]}
    # A keep-alive connection: two requests, a reply left unread, a second
    # request the listener does not answer.
    two = [_join(hello), _join(_cl("world"))]
    yield {"xs": two, "s": ["q:GET", "g", None, "q:GET", "g", None]}
    yield {"xs": two, "s": ["q:GET", "g", 3, "q:GET", "g"]}
    yield {"xs": two, "s": ["q:GET", "q:GET"]}
    yield {"xs": two, "s": ["q:GET", "g", "g"]}
    yield {"xs": [_join(hello)], "s": ["q:GET", "g", None, "q:GET", "g"]}


def d1_interim_bound() -> dict[str, Any]:
    """D1: a thousand interim replies, then a final one."""
    return {
        "x": _pieces_json([(CONT, MAX_INTERIM), *_cl("hello")]),
        "o": [
            None,
            {
                "c": "HTTPException",
                "a": [f"got more than {MAX_INTERIM} interim responses"],
            },
        ],
        "cl": None,
        "sk": False,
        "difference": "D1",
    }


def d2_trailer_bound() -> dict[str, Any]:
    """D2: a chunked body's trailer of a thousand and one lines."""
    return {
        "x": _pieces_json(
            [CHUNKED + "2\r\nok\r\n0\r\n", ("T: 1\r\n", MAX_INTERIM + 1), "\r\n"]
        ),
        "o": [
            None,
            {
                "s": 200,
                "r": "OK",
                "v": 11,
                "h": [["Transfer-Encoding", "chunked"]],
                "ch": True,
                "len": None,
                "wc": False,
            },
            {"c": "HTTPException", "a": [f"got more than {MAX_INTERIM} trailers"]},
        ],
        "cl": False,
        "sk": False,
        "difference": "D2",
    }


def _row(case: dict[str, Any]) -> dict[str, Any]:
    steps = case.get("s") or DEFAULT_STEPS
    row: dict[str, Any] = {}
    if "xs" in case:
        replies = case["xs"]
        row["xs"] = [spell(r) for r in replies]
    else:
        replies = [_join(case["x"])]
        row["x"] = _pieces_json(case["x"])
    if steps != DEFAULT_STEPS:
        row["s"] = steps
    if "pc" in case:
        row["pc"] = case["pc"]
        row.update(run_pieces(replies[0], case["pc"], steps))
    else:
        row.update(run_reply(replies, steps))
    return row


def _hostport_rows() -> list[dict[str, Any]]:
    rows = []
    for host, port in (
        ("127.0.0.1", 7397),
        ("127.0.0.1:8080", None),
        ("h", None),
        ("h:", None),
        ("h:x", None),
        ("h:-5", None),
        ("h: 9 ", None),
        ("h:+0080", None),
        ("[::1]", None),
        ("[::1]:81", None),
        ("::1", None),
        ("a:b:c", None),
        ("[a]:b", None),
        ("h", -1),
        ("[]", None),
        ("[", None),
        ("h\x00", None),
        ("h ", None),
        ("h:99999999999999999999999", None),
    ):
        row: dict[str, Any] = {"hp": host, "port": port}
        try:
            conn = http.client.HTTPConnection(host, port)
            row["h"], row["p"] = conn.host, str(conn.port)
        except Exception as exc:
            row["e"] = type(exc).__name__
        rows.append(row)
    return rows


#: The header names the native build knew `_is_legal_header_name`'s answer
#: for while its engine refused the pattern (`\s` in bytes); kept as a row.
KNOWN_NAMES = (
    "Host",
    "Accept-Encoding",
    "Content-Length",
    "Transfer-Encoding",
    "Accept",
    "Content-Type",
    "Authorization",
)


#: Header lists whose names `putheader` checks with
#: `_is_legal_header_name` (`[^:\s][^:\r\n]*`, bytes, `fullmatch`): names
#: outside `KNOWN_NAMES`, legal and not, `\s` being ASCII's six in bytes.
HEADER_NAMES: tuple[list[list[str]], ...] = tuple(
    [[name, "1"]]
    for name in (
        "X-Other",
        "x-custom",
        "-",
        "!#$%&'*+.^_`|~",
        "X Y",
        "X ",
        "X\tY",
        "X\x0bY",
        "X\x0cY",
        "X\x00Y",
        "X\x7f",
        "\x00",
        "\x1cX",
        "\x1fX",
        "\x7fX",
        "",
        ":",
        "X:Other",
        "X:",
        ":authority",
        " X",
        "\tX",
        "\nX",
        "\rX",
        "\x0bX",
        "\x0cX",
        "X\rY",
        "X\nY",
        "X\r",
        "X\n",
        "host",
        "accept-encoding",
        "HOST",
    )
) + (
    [["X-One", "1"], ["X-Two", "2"]],
    [["X-One", "1"], ["X:Two", "2"]],
)


def _known_names_row() -> dict[str, Any]:
    legal = getattr(http.client, "_is_legal_header_name")  # noqa: B009 - private
    return {"kn": [[n, legal(n.encode("ascii")) is not None] for n in KNOWN_NAMES]}


class _Recorder:
    """A connected socket that records what is sent."""

    def __init__(self) -> None:
        self.sent = b""

    def sendall(self, data: bytes) -> None:
        self.sent += data

    def close(self) -> None:
        pass


def _request_rows() -> list[dict[str, Any]]:
    rows = []
    nonce = "0" * 32
    specs: tuple[dict[str, Any], ...] = (
        {
            "m": "GET",
            "u": f"/health?nonce={nonce}",
            "hd": [["Accept", "application/json"]],
        },
        {
            "m": "POST",
            "u": "/api/v1/x",
            "b": '{"a": 1}',
            "hd": [["Content-Type", "application/json"], ["Authorization", "Bearer t"]],
        },
        {"m": "POST", "u": "/x", "b": None, "hd": []},
        {"m": "PUT", "u": "/x", "b": "", "hd": []},
        {"m": "PATCH", "u": "/x", "b": None, "hd": []},
        {"m": "post", "u": "/x", "b": None, "hd": []},
        {"m": "GET", "u": "", "hd": [], "host": "127.0.0.1", "port": 80},
        {"m": "GET", "u": "/", "hd": [], "host": "::1", "port": 8765},
        {"m": "GET", "u": "/", "hd": [], "host": "fe80::1%lo0", "port": 80},
        {"m": "GET", "u": "/", "hd": [["Host", "h"], ["Accept-Encoding", "gzip"]]},
        {"m": "POST", "u": "/", "b": "abc", "hd": [["Content-Length", "9"]]},
        {"m": "POST", "u": "/", "b": "abc", "hd": [["Transfer-Encoding", "chunked"]]},
        {
            "m": "GET",
            "u": "/",
            "hd": [["Accept", "caf\xe9"], ["Content-Type", "a\r\n b"]],
        },
        {"m": "GET", "u": "/a b", "hd": []},
        {"m": "GE\x01T", "u": "/", "hd": []},
        {"m": "G\u00c9T", "u": "/", "hd": []},
        {"m": "GET", "u": "/\u00e9", "hd": []},
        {"m": "GET", "u": "/", "hd": [["Accept", "a\nb"]]},
        {"m": "GET", "u": "/", "hd": [["Accept", "a\rb"]]},
        {"m": "GET", "u": "/", "hd": [["Accept", "\u0100"]]},
        {"m": "GET", "u": "/", "hd": [["\u00c9", "1"]]},
        *({"m": "GET", "u": "/", "hd": hd} for hd in HEADER_NAMES),
    )
    for spec in specs:
        host, port = spec.get("host", "127.0.0.1"), spec.get("port", 8765)
        row: dict[str, Any] = {"rq": spec}
        conn = http.client.HTTPConnection(host, port)
        recorder = _Recorder()
        conn.sock = recorder
        body = spec.get("b")
        try:
            conn.request(
                spec["m"],
                spec["u"],
                body=None if body is None else body.encode("latin-1"),
                headers=dict(spec["hd"]),
            )
            row["w"] = spell(recorder.sent)
        except Exception as exc:
            row["e"] = type(exc).__name__
            if recorder.sent:
                row["w"] = spell(recorder.sent)
        rows.append(row)
    return rows


#: Ports outside 0-65535, which the C library answers.
PORTS_OUT_OF_RANGE = (65536, 70000, -1, 2**31, 2**63, 2**64)


def d3_port_refused() -> list[dict[str, Any]]:
    """D3: each port outside 0-65535 refused with gaierror before any
    connection, whatever the system."""
    return [
        {"port": str(port), "e": "gaierror", "difference": "D3"}
        for port in PORTS_OUT_OF_RANGE
    ]


def _port_rows() -> list[dict[str, Any]]:
    """Ports the C library answers (`getaddrinfo`): outcome rows, the class
    alone."""
    rows = []
    for port in PORTS_OUT_OF_RANGE:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=TIMEOUT)
        try:
            conn.request("GET", "/")
            row: dict[str, Any] = {"port": str(port), "e": None}
        except Exception as exc:
            row = {"port": str(port), "e": type(exc).__name__}
        finally:
            conn.close()
        rows.append(row)
    return rows


def _number_cases() -> Iterator[dict[str, Any]]:
    """Chunk sizes and Content-Length values read by `int`, whose
    leniency is the release's: 3.13.13 reads "0x5", "+5" and " 5 " as
    five, 3.14.11 refuses them, and a Content-Length one digit past
    int's limit reads differently, so these rows hold for 3.13.13 alone."""
    for size in (
        "5;ext=1",
        "5 ;a;b",
        "0x5",
        "0X5",
        "+5",
        "05",
        " 5 ",
        "5\x0b",
        "0_5",
        "0x_5",
        "a",
        "A",
    ):
        body = "hello" if size not in ("a", "A") else "helloworld"
        yield {"x": [CHUNKED + f"{size}\r\n{body}\r\n0\r\n\r\n"]}
    for size in (
        "zz",
        "",
        "_5",
        "5_",
        "5__0",
        "0x",
        "- 5",
        "5 5",
        "5\x00",
        "\xa05",
        "0x_",
    ):
        yield {"x": [CHUNKED + f"{size}\r\nhello\r\n0\r\n\r\n"]}
    yield {"x": [CHUNKED + "-1\r\nhello\r\n0\r\n\r\n"]}
    yield {"x": [CHUNKED + "-1\r\nhello\r\n0\r\n\r\n"], "s": ["q:GET", "g", 2, None]}
    yield {"x": [CHUNKED + "-2\r\nhello\r\n0\r\n\r\n"]}
    yield {"x": [CHUNKED + "-2\r\nhello\r\n0\r\n\r\n"], "s": ["q:GET", "g", 2, None]}
    yield {"x": [CHUNKED + "ffffffffffffffffffffffffffffffffff\r\nhello"]}
    yield {
        "x": [CHUNKED + "ffffffffffffffffffffffffffffffffff\r\nhello"],
        "s": ["q:GET", "g", 3, 3, None],
    }
    # Content-Length.
    for n in (
        "3",
        "9",
        "-5",
        "-0",
        "5, 5",
        "+5",
        "5_0",
        "0x5",
        "",
        " 7 ",
        "\xa05",
        "\x1c5",
        "\x855",
        "5\xa0",
        "\u00b2",
        "1e3",
        "99999999999999999999999999999",
    ):
        yield {"x": _cl("hello", n)}
    # Lengths around int's digit limit: 3.14.11 refuses one past it.
    for digits in (30, 4300, 4301):
        x = [R200 + "Content-Length: ", ("9", digits), "\r\n\r\nhello"]
        yield {"x": x, "s": ["q:GET", "g", 3, None]}


def _python_reply_cases() -> Iterator[dict[str, Any]]:
    hello = _cl("hello")
    for n in (100, 101, MAX_INTERIM - 1):
        yield {"x": [(CONT, n), *hello]}
    for n in (101, MAX_INTERIM):
        yield {"x": [CHUNKED + "2\r\nok\r\n0\r\n", ("T: 1\r\n", n), "\r\n"]}
    # A continuation after an empty first value: 3.11 keeps the line end.
    yield {"x": [R200 + "A:\r\n b\r\nContent-Length: 2\r\n\r\nok"]}
    yield {"x": [R200 + "A: \t\r\n\t b \r\nContent-Length: 2\r\n\r\nok"]}
    yield from _number_cases()
    yield from _piece_cases()


#: (body length, piece, a first read or None, the bytes past the body
#: 3.13.13's buffer holds when the reply ends).
PIECE_CASES: tuple[tuple[int, int, int | None, int], ...] = (
    (9000, 9000, None, 7343),
    (9000, 9000, 5000, 7343),
    (9000, 9000, 8160, 8151),
    (9000, 1000, None, 151),
    (16384, 65537, None, 8150),
    (16384, 16385, None, 8150),
    (20000, 65537, None, 4534),
    (20000, 16385, None, 4534),
    (65536, 65537, None, 8150),
    (65536, 16385, None, 8153),
    (30000, 9000, 20000, 3534),
    # Past `_MIN_READ_BUF_SIZE` (1 MiB): `_safe_read` reads 1 MiB, then the
    # rest.
    (1053577, 9000, None, 5955),
    (1100000, 65537, None, 5891),
    # One read(n) past 2 MiB with everything arrived: the direct `recv`s
    # stop at a whole number of buffers, so the bytes past the body are
    # the reference's only if each direct read is.
    (3200000, 1 << 30, 3200000, 3028),
)


def _piece_cases() -> Iterator[dict[str, Any]]:
    """A sized reply, bytes past it, then a 204 on the same connection, in
    pieces: the 204 is read where the buffer held exactly the bytes past
    the body, and one byte fewer or more makes the line BadStatusLine."""
    for body, piece, first, past in PIECE_CASES:
        reads = [None] if first is None else [first, None]
        steps = ["q:GET", "g", *reads, "q:GET", "g", None]
        for extra in (past, past - 1) if first is None else (past,):
            yield _pieced(body, extra, piece, steps)
    yield _pieced(9000, 7344, 9000, ["q:GET", "g", None, "q:GET", "g", None])


def _pieced(body: int, extra: int, piece: int, steps: list[Any]) -> dict[str, Any]:
    x: list[Piece] = [*_cl("", body), ("b", body), ("x", extra)]
    x.append("HTTP/1.1 204 No\r\n\r\n")
    return {"x": x, "pc": piece, "s": steps}


def _header(name: str, **extra: Any) -> dict[str, Any]:
    return {
        "fixture": name,
        "python": REPRODUCES,
        "maxline": getattr(http.client, "_MAXLINE"),  # noqa: B009 - private
        "maxheaders": getattr(http.client, "_MAXHEADERS"),  # noqa: B009 - private
        "max_interim": MAX_INTERIM,
        **extra,
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_row(c) for c in _reply_cases()]
    rows += [d1_interim_bound(), d2_trailer_bound(), *d3_port_refused()]
    rows += _hostport_rows()
    rows.append(_known_names_row())
    rows += _request_rows()
    header = _header("pyhttp", cases=len(rows), stated_differences=STATED)
    del header["python"]
    return {"pyhttp.jsonl": jsonl([header, *rows])}


def generate_python() -> dict[str, bytes]:
    v = sys.version_info
    running = f"{v.major}.{v.minor}.{v.micro}"
    header = _header("pyhttp_python")
    if running != REPRODUCES:
        # Declined: the rows are 3.13.13's alone.
        header["declined"] = running
        return {"pyhttp_python.jsonl": jsonl([header])}
    rows: list[dict[str, Any]] = [_row(c) for c in _python_reply_cases()]
    header["cases"] = len(rows)
    return {"pyhttp_python.jsonl": jsonl([header, *rows])}


def generate_platform() -> dict[str, bytes]:
    """``pyhttp_platform.jsonl``: the ports `getaddrinfo` answers, as this
    system's C library answers them under 3.13.13 (refused on macOS, read
    modulo 65,536 by glibc)."""
    v = sys.version_info
    running = f"{v.major}.{v.minor}.{v.micro}"
    header = _header("pyhttp_platform", platform=sys.platform)
    if running != REPRODUCES:
        header["declined"] = running
        return {"pyhttp_platform.jsonl": jsonl([header])}
    rows = _port_rows()
    header["cases"] = len(rows)
    return {"pyhttp_platform.jsonl": jsonl([header, *rows])}
