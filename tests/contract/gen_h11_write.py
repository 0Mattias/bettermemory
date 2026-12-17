"""Fixtures: what h11 under uvicorn writes for a response, and what it
refuses (``h11_write.jsonl``, ungated; ``h11_write_python.jsonl``, gated
on the Python release).

The native build reads them in
``native/crates/bettermemory-serve/src/h11_write.rs`` (unit h11write):
the response events' validation (``h11.Response``,
``h11.InformationalResponse``, ``h11.EndOfMessage`` with
``normalize_and_validate(headers, _parsed=False)``), ``set_comma_header``,
``write_headers``, ``write_any_response``, ``ContentLengthWriter``,
``ChunkedWriter`` and ``Http10Writer`` of ``h11/_writers.py``, driven
directly, and uvicorn's ``STATUS_PHRASES``. h11 0.16.0 and uvicorn 0.54.0
are pinned by uv.lock. Bytes are written as latin-1 text, long ones as
pieces ``[unit, count]`` (``gen_daemon_guards._spell``).

A refusal is ``"e": [message, error_status_hint]``: h11's
``LocalProtocolError``, whose text holds a ``bytes`` repr, the same under
every release. Rows:

- ``nv``: ``normalize_and_validate`` of ``h`` (name, value pairs);
  ``r`` the ``_full_items`` (raw name, name, value).
- ``resp``: ``Response`` (``cls`` ``R``) or ``InformationalResponse``
  (``I``) of status ``s``, ``reason``, version ``v`` and headers ``h``,
  then ``write_any_response``; ``w`` the bytes written, or ``e`` with
  ``at`` ``new`` (the constructor) or ``write``.
- ``set``: ``set_comma_header`` of ``h`` (normalized first) with ``name``
  and ``vals``; ``r`` as ``nv``.
- ``body``: the writer of framing ``f`` (``WRITERS[SEND_BODY]``; a
  Content-Length as decimal text) over ``ops``: ``["d", bytes]`` a
  ``Data`` event, ``["eom", headers]`` an ``EndOfMessage`` with those
  trailers (built, then written). ``tr`` holds one entry per op, ``["w",
  bytes]`` or ``["e", message, hint]``; the first refusal ends it.
- ``sweep``: each of the 256 bytes put where ``@`` is in the one header of
  ``tpl``; ``codes`` one letter a byte: ``.`` accepted, ``n`` the name
  refused, ``v`` the value refused, ``l`` a Content-Length refusal, ``t``
  a Transfer-Encoding refusal.
- ``phrase``: ``STATUS_PHRASES.get(s)`` for a status outside 100-599,
  where uvicorn's lookup raises ``KeyError`` (``r`` null).
- ``digest``: header lists drawn by SplitMix64 (``gen_h11_head``) from the
  row's pools, each rendered (``_render``) as what ``write_headers``
  writes of the normalized list, then ``|`` and the same after
  ``set_comma_header(b"connection", [b"close"])``, or ``E`` and the
  message; the count and the SHA-256 of the lines.

``h11_write_python.jsonl`` holds ``STATUS_PHRASES[s]`` for every status
100-599: ``http.HTTPStatus``'s phrases follow the release (3.11 and 3.12
name 413, 414, 416 and 422 otherwise), and the port answers as 3.13.13.
"""

from __future__ import annotations

import hashlib
import http
from typing import Any

import h11
from h11 import _version, _writers
from h11._headers import Headers, normalize_and_validate, set_comma_header
from h11._util import LocalProtocolError
from uvicorn.protocols.http.h11_impl import STATUS_PHRASES

from ._common import jsonl
from .gen_daemon_guards import _spell
from .gen_h11_head import SplitMix64

SEED = 0x6831_3177_7269_7465
COUNT = 4000

PATTERNS: dict[str, tuple[bytes, int]] = {
    "_content_length_re": (rb"[0-9]+", 0),
    "_field_name_re": (rb"[-!#$%&'*+.^_`|~0-9a-zA-Z]+", 0),
    "_field_value_re": (rb"([^\x00\s]+(?:[ \t]+[^\x00\s]+)*)?", 0),
}


def _l1(data: bytes) -> Any:
    return _spell(data.decode("latin-1"))


def _b(text: str) -> bytes:
    return text.encode("latin-1")


def _pairs(headers: list[list[str]]) -> list[tuple[bytes, bytes]]:
    return [(_b(n), _b(v)) for n, v in headers]


def _err(exc: LocalProtocolError) -> list[Any]:
    return [str(exc), exc.error_status_hint]


def _items(headers: Headers) -> list[list[Any]]:
    return [[_l1(r), _l1(n), _l1(v)] for r, n, v in headers._full_items]


def _check_patterns() -> None:
    from h11 import _headers

    for name, (text, flags) in PATTERNS.items():
        compiled = getattr(_headers, name)
        assert compiled.pattern == text and compiled.flags == flags, name


# --- normalize_and_validate ----------------------------------------------

NV: list[tuple[str, list[list[str]]]] = [
    ("empty", []),
    ("plain", [["Content-Type", "application/json"], ["X-A", "b"]]),
    (
        "odd-case-order",
        [["X-Z", "1"], ["hOsT", "a"], ["CONTENT-length", "3"], ["Host", "b"]],
    ),
    ("empty-value", [["X-A", ""]]),
    ("inner-space-tab", [["X-A", "a  b\t\tc"]]),
    ("leading-space", [["X-A", " a"]]),
    ("trailing-space", [["X-A", "a "]]),
    ("trailing-tab", [["X-A", "a\t"]]),
    ("only-space", [["X-A", " "]]),
    ("nul", [["X-A", "a\x00b"]]),
    ("cr", [["X-A", "a\rb"]]),
    ("lf", [["X-A", "a\nb"]]),
    ("crlf-split", [["X-A", "a\r\nX-Evil: 1"]]),
    ("vt", [["X-A", "a\x0bb"]]),
    ("ff", [["X-A", "a\x0cb"]]),
    ("unit-sep", [["X-A", "a\x1fb"]]),
    ("del", [["X-A", "\x7f"]]),
    ("high", [["X-A", "\x80\xa0\xff"]]),
    ("nbsp-alone", [["X-A", "\x85"]]),
    ("long-value", [["X-A", "v" * 5000]]),
    ("name-empty", [["", "a"]]),
    ("name-space", [["X A", "a"]]),
    ("name-colon", [["X:A", "a"]]),
    ("name-trailing-space", [["X-A ", "a"]]),
    ("name-high", [["X-\xe9", "a"]]),
    ("name-quote", [["a'b\x00", "a"]]),
    ("name-both-quotes", [["a'\"b", "a"]]),
    ("value-quote-repr", [["X-A", "it's\x01"]]),
    ("name-every-token", [["!#$%&'*+-.^_`|~09azAZ", "a"]]),
    ("name-before-value", [["X A", "a\x00"]]),
    ("first-refusal-wins", [["X-A", "\x00"], ["X B", "a"]]),
    ("cl", [["Content-Length", "5"]]),
    ("cl-zero", [["Content-Length", "0"]]),
    ("cl-list-equal", [["Content-Length", "5, 5,5"]]),
    ("cl-list-differ", [["Content-Length", "5, 6"]]),
    ("cl-list-empty-member", [["Content-Length", "5,,5"]]),
    ("cl-trailing-comma", [["Content-Length", "5,"]]),
    ("cl-empty", [["Content-Length", ""]]),
    ("cl-comma", [["Content-Length", ","]]),
    ("cl-alpha", [["Content-Length", "abc"]]),
    ("cl-minus", [["Content-Length", "-1"]]),
    ("cl-plus", [["Content-Length", "+1"]]),
    ("cl-dot", [["Content-Length", "1.0"]]),
    ("cl-hex", [["Content-Length", "0x10"]]),
    ("cl-space-inside", [["Content-Length", "1 0"]]),
    ("cl-20-digits", [["Content-Length", "9" * 20]]),
    ("cl-21-digits", [["Content-Length", "1" + "0" * 20]]),
    ("cl-leading-zeros", [["Content-Length", "0" * 20]]),
    ("cl-twice-equal", [["Content-Length", "5"], ["content-length", "5"]]),
    ("cl-twice-differ", [["Content-Length", "5"], ["Content-Length", "6"]]),
    ("cl-zero-padded", [["Content-Length", "5"], ["Content-Length", "05"]]),
    ("cl-list-then-one", [["Content-Length", "5,5"], ["Content-Length", "5"]]),
    ("cl-second-bad", [["Content-Length", "5"], ["Content-Length", "x"]]),
    ("cl-high-digit", [["Content-Length", "\xb2"]]),
    ("te", [["Transfer-Encoding", "chunked"]]),
    ("te-case", [["Transfer-Encoding", "ChUnKeD"]]),
    ("te-gzip", [["Transfer-Encoding", "gzip"]]),
    ("te-list", [["Transfer-Encoding", "gzip, chunked"]]),
    ("te-twice", [["Transfer-Encoding", "chunked"], ["Transfer-Encoding", "chunked"]]),
    ("te-and-cl", [["Transfer-Encoding", "chunked"], ["Content-Length", "5"]]),
    (
        "te-twice-bad-second",
        [["Transfer-Encoding", "chunked"], ["Transfer-Encoding", "x"]],
    ),
    ("te-empty", [["Transfer-Encoding", ""]]),
    ("te-kelvin", [["Transfer-Encoding", "chun\xcbed"]]),
    ("host-many", [["Host", "a"], ["Host", "b"], ["X", "c"]]),
]


def _nv_rows() -> list[dict[str, Any]]:
    rows = []
    for name, headers in NV:
        row: dict[str, Any] = {
            "k": "nv",
            "id": name,
            "h": [[_l1(_b(n)), _l1(_b(v))] for n, v in headers],
        }
        try:
            row["r"] = _items(normalize_and_validate(_pairs(headers)))
        except LocalProtocolError as exc:
            row["e"] = _err(exc)
        rows.append(row)
    return rows


# --- responses ------------------------------------------------------------

H1 = [
    ["Content-Type", "text/plain"],
    ["X-Z", "1"],
    ["host", "h"],
    ["Content-Length", "2"],
]

RESP: list[tuple[str, str, int, str, str, list[list[str]]]] = [
    ("ok", "R", 200, "OK", "1.1", H1),
    ("no-headers", "R", 204, "No Content", "1.1", []),
    ("empty-reason", "R", 200, "", "1.1", []),
    ("lowest", "R", 200, "x", "1.1", []),
    ("unknown-code", "R", 299, "", "1.1", []),
    ("highest", "R", 999, "", "1.1", []),
    ("not-found", "R", 404, "Not Found", "1.1", [["X-A", "b"]]),
    ("server-error", "R", 500, "Internal Server Error", "1.1", []),
    ("599", "R", 599, "", "1.1", []),
    ("600", "R", 600, "", "1.1", []),
    ("below", "R", 199, "", "1.1", []),
    ("1000", "R", 1000, "", "1.1", []),
    ("zero", "R", 0, "", "1.1", []),
    ("negative", "R", -1, "", "1.1", []),
    ("i64-max", "R", 2**63 - 1, "", "1.1", []),
    ("i64-min", "R", -(2**63), "", "1.1", []),
    ("info-100", "I", 100, "Continue", "1.1", []),
    (
        "info-101",
        "I",
        101,
        "Switching Protocols",
        "1.1",
        [["Upgrade", "websocket"], ["Connection", "upgrade"]],
    ),
    ("info-199", "I", 199, "", "1.1", []),
    ("info-99", "I", 99, "", "1.1", []),
    ("info-200", "I", 200, "OK", "1.1", []),
    ("info-negative", "I", -5, "", "1.1", []),
    ("reason-tab-space", "R", 200, "a b\tc", "1.1", []),
    ("reason-crlf", "R", 200, "OK\r\nX-Evil: 1", "1.1", []),
    ("reason-nul-del", "R", 200, "\x00\x7f", "1.1", []),
    ("reason-high", "R", 200, "\x80\xe9\xff", "1.1", []),
    ("reason-teapot", "R", 418, "I'm a Teapot", "1.1", []),
    ("version-1.0", "R", 200, "OK", "1.0", []),
    ("version-empty", "R", 200, "OK", "", []),
    ("version-2", "R", 200, "OK", "2", []),
    ("version-1.1-space", "R", 200, "OK", "1.1 ", []),
    ("info-version-1.0", "I", 100, "Continue", "1.0", []),
    ("bad-header-before-status", "R", 1000, "", "1.1", [["X A", "b"]]),
    ("bad-header-before-version", "R", 200, "", "1.0", [["X-A", "\n"]]),
    (
        "hosts-first",
        "R",
        200,
        "OK",
        "1.1",
        [["A", "1"], ["HOST", "x"], ["B", "2"], ["host", "y"], ["Host", "z"]],
    ),
    (
        "cl-merged",
        "R",
        200,
        "OK",
        "1.1",
        [["Content-Length", "3, 3"], ["content-length", "3"]],
    ),
    (
        "cl-conflict",
        "R",
        200,
        "OK",
        "1.1",
        [["Content-Length", "3"], ["Content-Length", "4"]],
    ),
    ("te-upper", "R", 200, "OK", "1.1", [["TRANSFER-ENCODING", "CHUNKED"]]),
    ("many", "R", 200, "OK", "1.1", [[f"X-{i}", f"v{i}"] for i in range(40)]),
]


def _resp_rows() -> list[dict[str, Any]]:
    rows = []
    for name, cls, status, reason, version, headers in RESP:
        row: dict[str, Any] = {
            "k": "resp",
            "id": name,
            "cls": cls,
            "s": status,
            "reason": _l1(_b(reason)),
            "v": version,
            "h": [[_l1(_b(n)), _l1(_b(v))] for n, v in headers],
        }
        event_class = h11.Response if cls == "R" else h11.InformationalResponse
        try:
            event = event_class(
                status_code=status,
                headers=_pairs(headers),
                reason=_b(reason),
                http_version=version,
            )
        except LocalProtocolError as exc:
            row["at"], row["e"] = "new", _err(exc)
            rows.append(row)
            continue
        out: list[bytes] = []
        try:
            _writers.write_any_response(event, out.append)
            row["w"] = _l1(b"".join(out))
        except LocalProtocolError as exc:
            row["at"], row["e"] = "write", _err(exc)
        rows.append(row)
    return rows


# --- set_comma_header -----------------------------------------------------

BASE = [
    ["Connection", "keep-alive"],
    ["Content-Length", "5"],
    ["X-A", "b"],
    ["connection", "upgrade"],
]

SETS: list[tuple[str, list[list[str]], str, list[str]]] = [
    ("connection-close", BASE, "connection", ["close"]),
    ("drop-length", BASE, "content-length", []),
    ("chunked", BASE, "transfer-encoding", ["chunked"]),
    ("two-values", BASE, "connection", ["close", "upgrade"]),
    ("absent-name", BASE, "x-new", ["v"]),
    ("title-digits", [], "x-a1b-2c", ["v"]),
    ("title-mixed", [], "x_ab.cd~e", ["v"]),
    ("title-name-upper", BASE, "Connection", ["close"]),
    ("bad-name", BASE, "x y", ["v"]),
    ("bad-value", BASE, "connection", ["close\r\nX-Evil: 1"]),
    ("length-conflict", BASE, "content-length", ["5", "6"]),
    ("length-into-existing", [["Content-Length", "5"]], "x-other", ["1"]),
    ("length-bad", [], "content-length", ["x"]),
    ("te-gzip", [], "transfer-encoding", ["gzip"]),
    ("te-twice", [], "transfer-encoding", ["chunked", "chunked"]),
    ("empty-list", [], "connection", []),
    ("high-byte-name", [], "x-\xe9", ["v"]),
]


def _set_rows() -> list[dict[str, Any]]:
    rows = []
    for name, headers, header_name, values in SETS:
        row: dict[str, Any] = {
            "k": "set",
            "id": name,
            "h": [[_l1(_b(n)), _l1(_b(v))] for n, v in headers],
            "name": _l1(_b(header_name)),
            "vals": [_l1(_b(v)) for v in values],
        }
        try:
            got = set_comma_header(
                normalize_and_validate(_pairs(headers)),
                _b(header_name),
                [_b(v) for v in values],
            )
            row["r"] = _items(got)
        except LocalProtocolError as exc:
            row["e"] = _err(exc)
        rows.append(row)
    return rows


# --- body writers ---------------------------------------------------------

Op = list[Any]
BODIES: list[tuple[str, list[Any], list[Op]]] = [
    ("cl-exact", ["content-length", "5"], [["d", "hello"], ["eom", []]]),
    ("cl-exact-two", ["content-length", "5"], [["d", "he"], ["d", "llo"], ["eom", []]]),
    ("cl-zero", ["content-length", "0"], [["eom", []]]),
    ("cl-zero-empty-data", ["content-length", "0"], [["d", ""], ["eom", []]]),
    ("cl-too-much", ["content-length", "3"], [["d", "hello"], ["eom", []]]),
    ("cl-too-much-second", ["content-length", "3"], [["d", "he"], ["d", "ll"]]),
    ("cl-too-much-after-exact", ["content-length", "3"], [["d", "abc"], ["d", "d"]]),
    ("cl-too-little", ["content-length", "5"], [["d", "hel"], ["eom", []]]),
    ("cl-nothing", ["content-length", "5"], [["eom", []]]),
    ("cl-trailers", ["content-length", "2"], [["d", "ab"], ["eom", [["X-T", "1"]]]]),
    ("cl-too-little-and-trailers", ["content-length", "2"], [["eom", [["X-T", "1"]]]]),
    ("cl-huge", ["content-length", "9" * 20], [["d", "x"], ["eom", []]]),
    ("cl-binary", ["content-length", "4"], [["d", "\x00\r\n\xff"], ["eom", []]]),
    ("chunked", ["chunked"], [["d", "hello"], ["d", "x" * 16], ["eom", []]]),
    (
        "chunked-empty-data",
        ["chunked"],
        [["d", ""], ["d", "a"], ["d", ""], ["eom", []]],
    ),
    (
        "chunked-sizes",
        ["chunked"],
        [["d", "a" * 15], ["d", "b" * 255], ["d", "c" * 256], ["d", "d" * 4096]],
    ),
    ("chunked-64k", ["chunked"], [["d", "e" * 65536], ["eom", []]]),
    ("chunked-only-eom", ["chunked"], [["eom", []]]),
    (
        "chunked-trailers",
        ["chunked"],
        [["d", "a"], ["eom", [["X-T", "1"], ["host", "h"], ["Etag", '"x"']]]],
    ),
    ("chunked-trailer-cl", ["chunked"], [["eom", [["Content-Length", "1, 1"]]]]),
    ("chunked-trailer-bad-name", ["chunked"], [["d", "a"], ["eom", [["X T", "1"]]]]),
    ("chunked-trailer-bad-value", ["chunked"], [["eom", [["X-T", "a\r\nb"]]]]),
    ("chunked-trailer-te", ["chunked"], [["eom", [["Transfer-Encoding", "gzip"]]]]),
    ("chunked-binary", ["chunked"], [["d", "0\r\n\r\n"], ["eom", []]]),
    ("http10", ["http/1.0"], [["d", "hello"], ["d", ""], ["d", "x"], ["eom", []]]),
    ("http10-only-eom", ["http/1.0"], [["eom", []]]),
    ("http10-trailers", ["http/1.0"], [["d", "a"], ["eom", [["X-T", "1"]]]]),
    ("http10-bad-trailers", ["http/1.0"], [["eom", [["X T", "1"]]]]),
]


def _writer(framing: list[Any]) -> _writers.BodyWriter:
    table: Any = _writers.WRITERS[h11.SEND_BODY]
    factory: Any = table[framing[0]]
    if framing[0] == "content-length":
        return factory(int(framing[1]))
    return factory()


def _body_rows() -> list[dict[str, Any]]:
    rows = []
    for name, framing, ops in BODIES:
        writer = _writer(framing)
        trace: list[list[Any]] = []
        for op in ops:
            out: list[bytes] = []
            try:
                if op[0] == "d":
                    writer(h11.Data(data=_b(op[1])), out.append)
                else:
                    writer(h11.EndOfMessage(headers=_pairs(op[1])), out.append)
            except LocalProtocolError as exc:
                trace.append(["e", *_err(exc)])
                break
            trace.append(["w", _l1(b"".join(out))])
        rows.append(
            {
                "k": "body",
                "id": name,
                "f": framing,
                "ops": [
                    ["d", _l1(_b(op[1]))]
                    if op[0] == "d"
                    else ["eom", [[_l1(_b(n)), _l1(_b(v))] for n, v in op[1]]]
                    for op in ops
                ],
                "tr": trace,
            }
        )
    return rows


# --- sweeps ---------------------------------------------------------------

SWEEPS: list[tuple[str, list[str]]] = [
    ("name-alone", ["@", "v"]),
    ("name-middle", ["a@b", "v"]),
    ("value-alone", ["X-A", "@"]),
    ("value-middle", ["X-A", "a@b"]),
    ("value-start", ["X-A", "@b"]),
    ("value-end", ["X-A", "a@"]),
    ("value-between-spaces", ["X-A", "a @ b"]),
    ("content-length", ["Content-Length", "1@"]),
    ("transfer-encoding", ["Transfer-Encoding", "chunke@"]),
]


def _sweep_rows() -> list[dict[str, Any]]:
    rows = []
    for name, (tpl_name, tpl_value) in SWEEPS:
        codes = []
        for b in range(256):
            ch = chr(b)
            header = [(_b(tpl_name.replace("@", ch)), _b(tpl_value.replace("@", ch)))]
            try:
                normalize_and_validate(header)
                codes.append(".")
            except LocalProtocolError as exc:
                message = str(exc)
                codes.append(
                    "n"
                    if message.startswith("Illegal header name")
                    else "v"
                    if message.startswith("Illegal header value")
                    else "l"
                    if "Content-Length" in message
                    else "t"
                )
        rows.append(
            {
                "k": "sweep",
                "id": name,
                "tpl": [tpl_name, tpl_value],
                "codes": "".join(codes),
            }
        )
    return rows


def _phrase_rows() -> list[dict[str, Any]]:
    return [
        {"k": "phrase", "id": f"phrase-{s}", "s": s, "r": STATUS_PHRASES.get(s)}
        for s in (-1, 0, 99, 600, 999, 1000)
    ]


# --- digest ---------------------------------------------------------------

DIGEST_POOLS: dict[str, list[list[Any]]] = {
    "names": [
        ["X-A", 20],
        ["Host", 6],
        ["host", 4],
        ["Content-Length", 10],
        ["content-length", 4],
        ["Transfer-Encoding", 6],
        ["Connection", 8],
        ["connection", 4],
        ["X A", 2],
        ["", 1],
        ["X-\xe9", 1],
        ["!#~", 2],
    ],
    "values": [
        ["", 4],
        ["0", 6],
        ["5", 8],
        ["5, 5", 4],
        ["5,6", 3],
        ["05", 2],
        ["chunked", 8],
        ["CHUNKED", 3],
        ["gzip", 3],
        ["close", 6],
        ["keep-alive, Upgrade", 4],
        ["a b", 4],
        [" a", 2],
        ["a\r\nb", 1],
        ["\x00", 1],
        ["\x80\xff", 2],
        ["9" * 21, 1],
    ],
}


def draw_headers(rng: SplitMix64) -> list[tuple[bytes, bytes]]:
    """``next % 6`` headers, each a name and a value picked from the
    pools."""
    count = rng.next() % 6
    return [
        (_b(rng.pick(DIGEST_POOLS["names"])), _b(rng.pick(DIGEST_POOLS["values"])))
        for _ in range(count)
    ]


def _written(headers: Headers) -> str:
    out: list[bytes] = []
    _writers.write_headers(headers, out.append)
    return b"".join(out).decode("latin-1")


def _render(headers: list[tuple[bytes, bytes]]) -> tuple[str, bool]:
    try:
        normal = normalize_and_validate(headers)
    except LocalProtocolError as exc:
        return "E " + str(exc), False
    first = _written(normal)
    try:
        second = _written(set_comma_header(normal, b"connection", [b"close"]))
    except LocalProtocolError as exc:
        second = "E " + str(exc)
    return first + "|" + second, True


def _digest() -> dict[str, Any]:
    rng = SplitMix64(SEED)
    lines = []
    accepted = 0
    for _ in range(COUNT):
        text, ok = _render(draw_headers(rng))
        accepted += ok
        lines.append(text + "\n")
    return {
        "k": "digest",
        "id": "digest",
        "seed": SEED,
        "count": COUNT,
        "accepted": accepted,
        "pools": DIGEST_POOLS,
        "sha256": hashlib.sha256("".join(lines).encode("utf-8")).hexdigest(),
    }


def generate() -> dict[str, bytes]:
    _check_patterns()
    rows: list[dict[str, Any]] = [
        *_nv_rows(),
        *_resp_rows(),
        *_set_rows(),
        *_body_rows(),
        *_sweep_rows(),
        *_phrase_rows(),
        _digest(),
    ]
    header = {
        "fixture": "h11_write",
        "count": len(rows),
        "h11": _version.__version__,
        "max_digits": 20,
        "patterns": {
            name: [text.decode("ascii"), flags]
            for name, (text, flags) in PATTERNS.items()
        },
        "read": (
            "nv: normalize_and_validate; resp: Response or InformationalResponse then "
            "write_any_response; set: set_comma_header; body: WRITERS[SEND_BODY] over Data and "
            "EndOfMessage; sweep: every byte at @; phrase: STATUS_PHRASES outside 100-599; "
            "digest: SplitMix64 header lists rendered and hashed. e: [message, hint]."
        ),
    }
    return {"h11_write.jsonl": jsonl([header, *rows])}


def generate_python() -> dict[str, bytes]:
    """``STATUS_PHRASES`` for every status 100-599, as the running release
    words ``http.HTTPStatus`` (the committed file: 3.13.13). Never raises
    under another release: its phrases differ, which the gate records."""
    rows = [{"s": s, "r": STATUS_PHRASES[s].decode("ascii")} for s in range(100, 600)]
    named = sum(1 for s in range(100, 600) if s in http.HTTPStatus._value2member_map_)
    header = {
        "fixture": "h11_write_python",
        "count": len(rows),
        "named": named,
        "read": "s: a status; r: uvicorn's STATUS_PHRASES[s] (empty where HTTPStatus has no member)",
    }
    return {"h11_write_python.jsonl": jsonl([header, *rows])}
