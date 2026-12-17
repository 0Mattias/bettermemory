"""Fixtures: what h11 under uvicorn reads past a request head, and both
roles' states across a connection (``h11_body.jsonl``, ungated).

The native build reads them in
``native/crates/bettermemory-serve/src/h11.rs`` (unit h11body): the
Content-Length body reader, ``expect_nothing``, ``PAUSED`` and h11's joint
state machine of both roles as ``h11.Connection(h11.SERVER,
max_incomplete_event_size=16384)`` runs them under uvicorn 0.54.0. h11
0.16.0 and uvicorn 0.54.0 are pinned by uv.lock, and no answer here follows
the interpreter or the host, so the file is ungated.

A ``feed`` row is a script of operations on one connection (``ops``):

- ``["d", bytes]``: ``receive_data`` (latin-1, long ones spelled as pieces
  ``[unit, count]``), then the events drained as uvicorn's
  ``handle_events`` drains them: ``next_event`` until ``NEED_DATA`` or
  ``PAUSED``; after a refusal or ``ConnectionClosed`` one more call; after
  ``EndOfMessage`` the next cycle is started where the server is DONE, and
  the drain stops where the client is MUST_CLOSE. A chunked body is
  declined (``Y``, unit h11chunked) and the drain stops; such rows carry
  ``owner: h11chunked``.
- ``["eof"]``: ``receive_data(b"")``, then the drain.
- ``["respond", status, close]``: uvicorn's cycle answering: ``Response``
  (``content-length: 0``, and ``connection: close`` where ``close``),
  ``Data(b"")``, ``EndOfMessage``, ``ConnectionClosed`` where the server
  is then MUST_CLOSE, and where both are DONE ``start_next_cycle`` and the
  drain (``on_response_complete``). It stops at the first refused send.
- ``["send", kind, status, close]``: one server event.
- ``["cycle"]``: ``start_next_cycle``.  ``["next"]``: one ``next_event``.

``tr`` is the trace: one entry per call, ``[kind, payload, client state,
server state, flags]``. Kinds: ``R`` a request (payload ``method target
framing``), ``D`` data (the bytes), ``E`` end of message, ``N`` need data,
``P`` paused, ``C`` connection closed, ``X`` a refusal (the port's
``Refusal`` name; ``BodyClosed`` with the bytes received and expected),
``Y`` declined, ``S`` / ``S!`` a server event accepted or refused (with
the port's ``Misuse`` name), ``Z`` / ``Z!`` ``start_next_cycle``, ``+!``
bytes after the end of input. Flags: ``k`` keep-alive, ``w`` the client
waits for ``100-continue``, ``u`` and ``c`` the pending upgrade and
connect proposals. ``rest`` is ``trailing_data``'s bytes at the end.

A response's keep-alive is what ``_keep_alive`` reads off the response h11
writes: the connection's keep-alive and no ``close`` (a ``content-length``
leaves no reason to close); the generator checks the rule against h11's
``_clean_up_response_headers_for_sending``.

``split`` (rows whose script starts with a short ``d``): that chunk fed as
two at every byte, the rest of the script after it; the count and the
SHA-256 of the rendered traces (``render``), joined by ``--`` lines.

The ``digest`` row: seeded streams by SplitMix64 (``draw``), each run as
its script, and the SHA-256 of the rendered traces.

Stated difference D1: a request read while the server is not IDLE (a
response sent before any request, or the server in ERROR) makes h11 raise
``AttributeError`` (it reads ``__name__`` off the ``(Request, CLIENT)``
tuple). The port refuses it as ``Unhandled`` with the same ERROR state
(``_d1_request_while_server_not_idle``). A row whose run meets it keeps the
corrected trace under ``tr`` and gains ``reference`` (the class h11 raised,
recorded from h11) and ``difference``. uvicorn's cycle never sends a
response before a request, nor an event that puts the server in ERROR, so
the case does not arise under it.
"""

from __future__ import annotations

import hashlib
from typing import Any

import h11
from h11 import _readers, _version
from h11._connection import _keep_alive

from ._common import jsonl
from .gen_daemon_guards import _spell
from .gen_h11_head import KIND, SplitMix64, _cut

MAX = 16384
SPLIT_MAX = 200
SEED = 0x6831_3162_6F64_7900
COUNT = 3000

#: The stated differences, by id (the header's ``stated_differences``).
STATED = {
    "D1": (
        "a request read while the server is not IDLE: h11 raises AttributeError, "
        "this build refuses it as Unhandled with the same ERROR state"
    ),
}

#: h11's own messages past the head, as the port names them.
MISUSE = {
    "Received server _SWITCH_UPGRADE event without a pending proposal": "NoProposal",
    "Can't send data when our state is ERROR": "AfterError",
}


def _l1(data: bytes) -> str:
    return data.decode("latin-1")


def _flags(conn: h11.Connection) -> str:
    cs = conn._cstate
    out = "k" if cs.keep_alive else ""
    out += "w" if conn.they_are_waiting_for_100_continue else ""
    out += "u" if h11._state._SWITCH_UPGRADE in cs.pending_switch_proposals else ""
    out += "c" if h11._state._SWITCH_CONNECT in cs.pending_switch_proposals else ""
    return out


class Run:
    """One connection and its trace."""

    def __init__(self) -> None:
        self.conn = h11.Connection(h11.SERVER, max_incomplete_event_size=MAX)
        self.trace: list[list[Any]] = []
        #: What h11 itself raised where this build states D1.
        self.reference: dict[str, str] | None = None

    def record(self, kind: str, payload: Any) -> None:
        c = self.conn
        self.trace.append(
            [kind, payload, c.their_state.__name__, c.our_state.__name__, _flags(c)]
        )

    def declined(self) -> bool:
        c = self.conn
        return c.their_state is h11.SEND_BODY and isinstance(
            c._reader, _readers.ChunkedReader
        )

    def next(self) -> str:
        """One ``next_event`` (or the decline before it): its kind."""
        if self.declined():
            self.record("Y", "h11chunked")
            return "Y"
        try:
            event = self.conn.next_event()
        except h11.RemoteProtocolError as exc:
            message = str(exc)
            if message.startswith("peer closed connection without sending"):
                numbers = [w for w in message.replace(")", " ").split() if w.isdigit()]
                self.record("X", "BodyClosed " + " ".join(numbers))
            elif message == "Got data when expecting EOF":
                self.record("X", "UnexpectedData")
            else:
                self.record("X", KIND[_cut(message)])
            return "X"
        except AttributeError as exc:
            # h11 reads ``__name__`` off the ``(Request, CLIENT)`` tuple.
            assert "__name__" in str(exc), exc
            self.reference = {"class": type(exc).__name__}
            self.record("X", _d1_request_while_server_not_idle())
            return "X"
        if event is h11.NEED_DATA:
            self.record("N", None)
            return "N"
        if event is h11.PAUSED:
            self.record("P", None)
            return "P"
        if isinstance(event, h11.ConnectionClosed):
            self.record("C", None)
            return "C"
        if isinstance(event, h11.Data):
            self.record("D", _spell(_l1(bytes(event.data))))
            return "D"
        if isinstance(event, h11.EndOfMessage):
            self.record("E", None)
            return "E"
        assert isinstance(event, h11.Request), event
        reader = self.conn._reader
        if isinstance(reader, _readers.ContentLengthReader):
            framing = f"content-length {reader._length}"
        else:
            assert self.declined(), reader
            framing = "chunked"
        self.record("R", f"{_l1(event.method)} {_l1(event.target)} {framing}")
        return "R"

    def drain(self) -> None:
        """uvicorn's ``handle_events`` loop."""
        while True:
            kind = self.next()
            if kind in "NPY":
                return
            if kind in "XC":
                self.next()
                return
            if kind == "E":
                if self.conn.our_state is h11.DONE:
                    if not self.cycle():
                        return
                    continue
                if self.conn.their_state is h11.MUST_CLOSE:
                    return

    def cycle(self) -> bool:
        try:
            self.conn.start_next_cycle()
        except h11.LocalProtocolError:
            self.record("Z!", None)
            return False
        self.record("Z", None)
        return True

    def send(self, kind: str, status: int, close: bool) -> bool:
        c = self.conn
        name = (
            kind
            if kind not in ("Response", "InformationalResponse")
            else f"{kind} {status}"
        )
        if kind == "Response":
            headers = [(b"content-length", b"0")] + (
                [(b"connection", b"close")] if close else []
            )
            event: Any = h11.Response(status_code=status, headers=headers)
            if c.our_state is not h11.ERROR:
                cleaned = c._clean_up_response_headers_for_sending(event)
                assert _keep_alive(cleaned) == (c._cstate.keep_alive and not close)
        elif kind == "InformationalResponse":
            event = h11.InformationalResponse(status_code=status, headers=[])
        elif kind == "Data":
            event = h11.Data(data=b"")
        elif kind == "EndOfMessage":
            event = h11.EndOfMessage()
        else:
            event = h11.ConnectionClosed()
        try:
            c.send(event)
        except (h11.LocalProtocolError, AttributeError) as exc:
            message = str(exc)
            misuse = MISUSE.get(message, "Transition")
            assert (
                misuse != "Transition"
                or isinstance(exc, AttributeError)
                or (message.startswith("can't handle event type"))
            ), message
            self.record("S!", f"{name}: {misuse}")
            return False
        self.record("S", name)
        return True

    def respond(self, status: int, close: bool) -> None:
        """uvicorn's ``RequestResponseCycle.send`` of a whole response, then
        ``on_response_complete``."""
        for kind in ("Response", "Data", "EndOfMessage"):
            if not self.send(kind, status, close):
                return
        if self.conn.our_state is h11.MUST_CLOSE:
            self.send("ConnectionClosed", 0, False)
        if self.conn.our_state is h11.DONE and self.conn.their_state is h11.DONE:
            if self.cycle():
                self.drain()

    def op(self, op: list[Any]) -> None:
        name = op[0]
        if name in ("d", "eof"):
            data = b"" if name == "eof" else op[1]
            try:
                self.conn.receive_data(data)
            except RuntimeError:
                self.record("+!", None)
                return
            self.drain()
        elif name == "respond":
            self.respond(op[1], op[2])
        elif name == "send":
            self.send(op[1], op[2], op[3])
        elif name == "cycle":
            self.cycle()
        else:
            assert name == "next", op
            self.next()


def _d1_request_while_server_not_idle() -> str:
    """D1: this build's answer where h11 raises AttributeError on a request
    read while the server is not IDLE: the refusal ``Unhandled``."""
    return "Unhandled"


def play(ops: list[list[Any]]) -> Run:
    run = Run()
    for op in ops:
        run.op(op)
    return run


def render(run: Run) -> str:
    """A trace as text: one line per entry, ``kind|payload|client|server|
    flags`` (a spelled payload written out), then ``rest|<bytes>``."""
    lines = []
    for kind, payload, client, server, flags in run.trace:
        if isinstance(payload, list):
            payload = "".join(unit * count for unit, count in payload)
        lines.append(f"{kind}|{payload or ''}|{client}|{server}|{flags}")
    lines.append("rest|" + _l1(run.conn.trailing_data[0]))
    return "".join(line + "\n" for line in lines)


def _sha(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def _splits(ops: list[list[Any]]) -> dict[str, Any]:
    data = ops[0][1]
    texts = [
        render(play([["d", data[:k]], ["d", data[k:]], *ops[1:]]))
        for k in range(1, len(data))
    ]
    return {"n": len(texts), "sha256": _sha("--\n".join(texts))}


def _spelled_op(op: list[Any]) -> list[Any]:
    if op[0] == "d":
        return ["d", _spell(_l1(op[1]))]
    return op


def _feed(name: str, ops: list[list[Any]]) -> dict[str, Any]:
    run = play(ops)
    row: dict[str, Any] = {
        "k": "feed",
        "id": name,
        "ops": [_spelled_op(op) for op in ops],
        "tr": run.trace,
        "rest": _spell(_l1(run.conn.trailing_data[0])),
    }
    if run.reference is not None:
        row["reference"] = run.reference
        row["difference"] = "D1"
    if any(entry[0] == "Y" for entry in run.trace):
        row["owner"] = "h11chunked"
    if ops[0][0] == "d" and 1 < len(ops[0][1]) <= SPLIT_MAX:
        row["split"] = _splits(ops)
    return row


H = b"Host: a\r\n"


def req(
    *lines: bytes,
    body: bytes = b"",
    method: bytes = b"POST",
    target: bytes = b"/",
    version: bytes = b"1.1",
    length: bool = True,
) -> bytes:
    cl = b"Content-Length: %d\r\n" % len(body) if length else b""
    return (
        method
        + b" "
        + target
        + b" HTTP/"
        + version
        + b"\r\n"
        + H
        + cl
        + b"".join(lines)
        + b"\r\n"
        + body
    )


def head(length: bytes, *lines: bytes) -> bytes:
    """A POST head declaring ``length`` with no body after it."""
    return req(*lines, b"Content-Length: " + length + b"\r\n", length=False)


GET = req(method=b"GET", length=False)
GET2 = req(method=b"GET", target=b"/2", length=False)
GET3 = req(method=b"GET", target=b"/3", length=False)
OK: list[Any] = ["respond", 200, False]
CLOSE = b"Connection: close\r\n"
UPGRADE = b"Upgrade: h2c\r\nConnection: upgrade\r\n"
EXPECT = b"Expect: 100-continue\r\n"
CONNECT = req(method=b"CONNECT", target=b"a:1", length=False)
TE = b"Transfer-Encoding: chunked\r\n"

FEEDS: list[tuple[str, list[list[Any]]]] = [
    ("a body whole", [["d", req(body=b"hello")], OK]),
    ("a body after its head", [["d", head(b"5")], ["d", b"hel"], ["d", b"lo"], OK]),
    ("zero length", [["d", req()], OK]),
    ("no content-length", [["d", GET], OK]),
    ("a body and the next request", [["d", req(body=b"abc") + GET2], OK, OK]),
    ("three requests pipelined", [["d", GET + GET2 + GET3], OK, OK, OK]),
    (
        "the next request after the response",
        [["d", req(body=b"ab")], OK, ["d", GET2], OK],
    ),
    (
        "a body that holds a head",
        [["d", req(body=b"GET /x HTTP/1.1\r\nHost: a\r\n\r\n") + GET2], OK, OK],
    ),
    ("bytes past a body that are not a head", [["d", req() + b"abc"], OK, ["eof"]]),
    (
        "connection close",
        [["d", req(CLOSE, body=b"ab")], ["respond", 200, True], ["d", GET2]],
    ),
    (
        "connection close with a request behind it",
        [["d", req(CLOSE, body=b"ab") + GET2], ["respond", 200, True], ["next"]],
    ),
    ("http/1.0", [["d", req(body=b"ab", version=b"1.0")], OK]),
    (
        "http/1.0 with a request behind it",
        [["d", req(version=b"1.0") + GET2], OK, ["next"]],
    ),
    ("the server closes", [["d", GET + GET2], ["respond", 200, True], ["next"]]),
    ("upgrade refused", [["d", req(UPGRADE, length=False) + GET2], OK, OK]),
    (
        "upgrade accepted",
        [
            ["d", req(UPGRADE, length=False) + b"\x00ws"],
            ["send", "InformationalResponse", 101, False],
            ["next"],
        ],
    ),
    (
        "upgrade unanswered",
        [["d", req(UPGRADE, length=False) + GET2], ["next"], ["d", GET3]],
    ),
    ("connect accepted", [["d", CONNECT + b"tunnel"], OK, ["next"]]),
    ("connect refused", [["d", CONNECT + GET2], ["respond", 404, False], OK]),
    (
        "connect over http/1.0",
        [
            ["d", req(method=b"CONNECT", target=b"a:1", version=b"1.0", length=False)],
            ["respond", 400, False],
        ],
    ),
    (
        "connect and upgrade",
        [
            ["d", req(UPGRADE, method=b"CONNECT", target=b"a:1", length=False)],
            ["send", "InformationalResponse", 101, False],
            ["next"],
        ],
    ),
    (
        "a 2xx response to an upgrade",
        [["d", req(UPGRADE, length=False)], ["respond", 204, False]],
    ),
    (
        "100-continue answered",
        [
            ["d", head(b"4", EXPECT)],
            ["send", "InformationalResponse", 100, False],
            ["d", b"abcd"],
            OK,
        ],
    ),
    (
        "100-continue and the body unasked",
        [["d", head(b"4", EXPECT)], ["d", b"ab"], ["d", b"cd"], OK],
    ),
    (
        "100-continue refused",
        [["d", head(b"4", EXPECT)], ["respond", 417, False], ["d", b"abcd" + GET2], OK],
    ),
    ("100-continue over http/1.0", [["d", req(EXPECT, version=b"1.0")], OK]),
    (
        "a response before the body",
        [["d", req(body=b"abcdef")[:-4]], OK, ["d", b"cdef" + GET2], OK],
    ),
    ("a body over 16 KiB whole", [["d", req(body=b"a" * 20000)], OK]),
    (
        "a body over 16 KiB in pieces",
        [["d", req(body=b"a" * 20000)[:-20000]]] + [["d", b"a" * 4000]] * 5 + [OK],
    ),
    ("a paused buffer past 16 KiB", [["d", req() + b"a" * 20000], OK]),
    (
        "the next head past 16 KiB in pieces",
        [["d", GET + b"GET / HTTP/1.1\r\nx: "], OK] + [["d", b"a" * 6000]] * 3,
    ),
    (
        "a server error mid-cycle",
        [
            ["d", head(b"4") + b"ab"],
            ["send", "Data", 0, False],
            ["d", b"cd"],
            ["send", "Response", 200, False],
        ],
    ),
    (
        "a server error after the response",
        [["d", GET], OK, ["send", "EndOfMessage", 0, False], ["d", GET2], ["cycle"]],
    ),
    (
        "a refused head answered",
        [["d", b"BAD\r\n\r\n" + GET], ["respond", 400, True], ["next"]],
    ),
    (
        "a refused head after a cycle",
        [["d", GET + b"GET / HTTP/1.1\r\n\r\n"], OK, ["respond", 400, True]],
    ),
    ("the end of input in a body", [["d", req(body=b"abcde")[:-3]], ["eof"]]),
    ("the end of input after a request", [["d", GET], ["eof"], OK]),
    ("the end of input between requests", [["d", GET], OK, ["eof"], ["d", GET2]]),
    (
        "the end of input with a body pending",
        [["d", req(body=b"ab") + GET2[:5]], ["eof"], OK],
    ),
    ("a huge declared length", [["d", head(b"99999999999999999999") + b"ab"], ["eof"]]),
    (
        "a cycle while the body is read",
        [["d", req(body=b"abc")[:-2]], ["cycle"], ["d", b"bc"], ["cycle"], OK],
    ),
    (
        "a cycle from must-close",
        [
            ["d", req(CLOSE)],
            ["send", "Response", 200, True],
            ["send", "Data", 0, False],
            ["send", "EndOfMessage", 0, False],
            ["cycle"],
            ["send", "ConnectionClosed", 0, False],
            ["cycle"],
        ],
    ),
    ("a response before any request", [["send", "Response", 200, False], ["d", GET]]),
    (
        "a 101 without a proposal",
        [
            ["d", GET],
            ["send", "InformationalResponse", 101, False],
            ["send", "Response", 200, False],
        ],
    ),
    (
        "a second response",
        [
            ["d", GET],
            ["send", "Response", 200, False],
            ["send", "Response", 200, False],
        ],
    ),
    (
        "informational responses",
        [
            ["d", GET],
            ["send", "InformationalResponse", 100, False],
            ["send", "InformationalResponse", 103, False],
            OK,
        ],
    ),
    (
        "a chunked body",
        [["d", req(TE, length=False) + b"5\r\nhello\r\n0\r\n\r\n"], OK, ["eof"]],
    ),
    (
        "a chunked body after a cycle",
        [["d", GET + req(TE, length=False) + b"0\r\n\r\n"], OK],
    ),
    ("bytes after the end of input", [["d", GET], ["eof"], ["d", b"x"]]),
    (
        "one byte bodies",
        [["d", req(body=b"xyz")[:-3]], ["d", b"x"], ["d", b"y"], ["d", b"z"], OK],
    ),
]


METHODS = ["GET", "POST", "PUT", "CONNECT", "HEAD"]
VERSIONS = ["1.1", "1.1", "1.1", "1.0"]
EXTRAS = [
    "",
    "",
    "",
    "Connection: close\r\n",
    "Connection: keep-alive\r\n",
    "Expect: 100-continue\r\n",
    "Upgrade: h2c\r\n",
    "Transfer-Encoding: chunked\r\n",
]
TAILS = ["", "", "", "", "x", "\r\n", "GET"]
STATUSES = [200, 200, 200, 204, 404, 500]


def draw(rng: SplitMix64) -> list[list[Any]]:
    """One stream's script: one to three requests (method, version, a
    body length of 0 to 5 or none at 6, an extra header line, the body's
    bytes from ``abcdefgh``), a tail, the data cut at zero to two points
    (empty pieces dropped), one ``respond`` per request with a drawn status
    and ``close``, and the end of input one time in four."""
    requests = 1 + rng.next() % 3
    data = ""
    for i in range(requests):
        method = METHODS[rng.next() % len(METHODS)]
        version = VERSIONS[rng.next() % len(VERSIONS)]
        n = rng.next() % 7
        extra = EXTRAS[rng.next() % len(EXTRAS)]
        body = "".join("abcdefgh"[rng.next() % 8] for _ in range(n if n < 6 else 0))
        cl = f"Content-Length: {n}\r\n" if n < 6 else ""
        data += f"{method} /{i} HTTP/{version}\r\nHost: a\r\n{cl}{extra}\r\n{body}"
    data += TAILS[rng.next() % len(TAILS)]
    cuts = sorted(rng.next() % (len(data) + 1) for _ in range(rng.next() % 3))
    pieces = [data[a:b] for a, b in zip([0, *cuts], [*cuts, len(data)], strict=True)]
    ops: list[list[Any]] = [["d", p.encode("latin-1")] for p in pieces if p]
    for _ in range(requests):
        status = STATUSES[rng.next() % len(STATUSES)]
        ops.append(["respond", status, rng.next() % 4 == 0])
    if rng.next() % 4 == 0:
        ops.append(["eof"])
    return ops


def _digest() -> dict[str, Any]:
    rng = SplitMix64(SEED)
    texts = []
    kinds: dict[str, int] = {}
    for _ in range(COUNT):
        run = play(draw(rng))
        for entry in run.trace:
            kinds[entry[0]] = kinds.get(entry[0], 0) + 1
        texts.append(render(run))
    return {
        "k": "digest",
        "id": "seeded streams",
        "seed": SEED,
        "count": COUNT,
        "methods": METHODS,
        "versions": VERSIONS,
        "extras": EXTRAS,
        "tails": TAILS,
        "statuses": STATUSES,
        "kinds": dict(sorted(kinds.items())),
        "sha256": _sha("--\n".join(texts)),
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_feed(name, ops) for name, ops in FEEDS]
    rows.append(_digest())
    header = {
        "fixture": "h11_body",
        "count": len(rows),
        "h11": _version.__version__,
        "max_incomplete_event_size": MAX,
        "stated_differences": STATED,
        "read": (
            "feed: ops on one h11.Connection(SERVER, max_incomplete_event_size=16384) "
            "drained as uvicorn drains it; tr one entry per call [kind, payload, "
            "client, server, flags]; rest the bytes left. split: the first chunk cut "
            "at every byte, traces rendered and hashed. digest: SplitMix64 streams. "
            "reference and difference: the rows of a stated difference."
        ),
    }
    return {"h11_body.jsonl": jsonl([header, *rows])}
