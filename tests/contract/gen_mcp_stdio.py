"""Fixture: how the MCP SDK's stdio transport reads and writes the wire
(``mcp_stdio.jsonl``, gated on pydantic-core).

The native build reads it in
``native/crates/bettermemory-core/src/mcp_stdio.rs``. This pins mcp
2.3.0's ``mcp.server.stdio.stdio_server``: stdin's buffer re-wrapped as
``TextIOWrapper(buffer, encoding="utf-8", errors="replace")`` and read
line by line (universal newlines), each line through
``jsonrpc_message_adapter.validate_json(line, by_name=False)``, a line it
refuses dropped (the dispatcher logs the exception and answers nothing);
and stdout as ``TextIOWrapper(buffer, encoding="utf-8")``, each message
written as its ``model_dump_json(by_alias=True, exclude_unset=True)`` and
``"\\n"``.

The buffer is a ``BufferedReader`` over a scripted raw stream that serves
the row's ``cuts`` one after the other, as the process's stdin would
arrive (``sys.stdin.buffer`` and ``os.fdopen(fd, "rb")`` are both a
``BufferedReader``); a raw read takes at most what the reader asks for,
so a cut past 8,192 bytes is served in parts. Each line the wrapper
hands on is pinned with ``at``, the index of the cut its last raw read
came from (the number of cuts at end of input), so a line held back for
a later byte is told from one handed on at once.

A stream row: ``name``, ``cuts`` (each a list of pieces: a string for its
UTF-8 bytes, ``[string, n]`` for that string ``n`` times, ``{"hex": h}``
for raw bytes) and ``lines``, each ``{"at", "line", "kind", "dump"}`` (the
member and its ``model_dump(exclude_unset=True)`` as ``json.dumps``
writes it, as ``gen_mcp_message`` spells it) or ``{"at", "line",
"dropped": true}``. ``line`` and ``dump`` are spelled as
``gen_mcp_message.spell`` spells a text.

A write row: ``name``, ``dump`` (the text written) and ``lf`` and
``crlf``, the bytes (hex) a ``TextIOWrapper(encoding="utf-8")`` writes
for ``dump + "\\n"`` where the line separator is ``"\\n"`` and
``"\\r\\n"``. The wrapper translates each ``"\\n"`` to ``os.linesep``;
the rows name it with ``newline=`` (the same translation), so they do not
follow the host that writes them. A dump is a real message's
``model_dump_json`` except ``raw_newline``, a text with a line feed of
its own.

Two sweep rows pin cases by count and SHA-256 (``seed`` and the rule
below; the native test makes the same cases):

- ``decode``: every byte string of one to three bytes over ``bytes``,
  read whole and read one byte per cut; per stream one line of
  ``<at>:<line as UTF-8 hex>`` items joined by spaces.
- ``mutations``: ``count`` streams, each a base message (``bases``) with
  one to three edits drawn from ``tokens``, cut into reads of one to
  eight bytes, by the generator ``LCG`` below; per line ``<at> <line as
  UTF-8 hex> <verdict>`` (``drop``, or the member and the dump), then
  ``|`` per stream.

The verdicts are pydantic-core's (2.50.1), so the file is compared only
under the pydantic-core it was written by. The decoding, the newline
translation and ``json.dumps`` are the same under Python 3.11 to 3.14.
"""

from __future__ import annotations

import hashlib
import io
import json
from collections.abc import Iterator
from importlib import metadata
from typing import Any

import pydantic_core
from mcp_types import jsonrpc_message_adapter

from ._common import jsonl
from .gen_mcp_message import spell

#: ``io.TextIOWrapper``'s chunk, the most a read of the buffer asks for.
CHUNK = 8192


class _Script(io.RawIOBase):
    """The cuts, served in order; a read never crosses a cut."""

    def __init__(self, cuts: list[bytes]) -> None:
        self.cuts = cuts
        self.at = 0
        self.off = 0
        #: The index of the cut the last read came from (``len(cuts)``
        #: once the end has been read).
        self.served = 0

    def readable(self) -> bool:
        return True

    def readinto(self, b: Any) -> int:
        while self.at < len(self.cuts) and self.off >= len(self.cuts[self.at]):
            self.at += 1
            self.off = 0
        if self.at >= len(self.cuts):
            self.served = len(self.cuts)
            return 0
        cut = self.cuts[self.at]
        n = min(len(b), len(cut) - self.off)
        b[:n] = cut[self.off : self.off + n]
        self.off += n
        self.served = self.at
        return n


def read_lines(cuts: list[bytes]) -> list[tuple[int, str]]:
    """Each line ``stdio_server``'s reader hands on, with its ``at``."""
    assert all(cuts), "an empty read is the end of input"
    raw = _Script(cuts)
    wrapper = io.TextIOWrapper(
        io.BufferedReader(raw), encoding="utf-8", errors="replace"
    )
    out: list[tuple[int, str]] = []
    while True:
        line = wrapper.readline()
        if not line:
            return out
        out.append((raw.served, line))


def verdict(line: str) -> tuple[str, str] | None:
    """The member and its dump, or None where the line is dropped."""
    try:
        message = jsonrpc_message_adapter.validate_json(line, by_name=False)
    except Exception:  # noqa: BLE001 - as stdio_server catches it
        return None
    dump = json.dumps(message.model_dump(exclude_unset=True), ensure_ascii=True)
    return type(message).__name__, dump


def spell_bytes(data: bytes) -> list[Any]:
    """``data`` as pieces: valid UTF-8 runs spelled, other bytes as hex."""
    pieces: list[Any] = []
    i = 0
    while i < len(data):
        try:
            good = data[i:].decode("utf-8")
        except UnicodeDecodeError as e:
            good = data[i : i + e.start].decode("utf-8")
        if good:
            spelled = spell(good)
            pieces.extend([spelled] if isinstance(spelled, str) else spelled)
            i += len(good.encode("utf-8"))
        if i < len(data):
            # The first byte of a sequence that does not decode.
            if pieces and isinstance(pieces[-1], dict):
                pieces[-1]["hex"] += data[i : i + 1].hex()
            else:
                pieces.append({"hex": data[i : i + 1].hex()})
            i += 1
    return pieces


def _stream_row(name: str, cuts: list[bytes]) -> dict[str, Any]:
    lines = []
    for at, line in read_lines(cuts):
        entry: dict[str, Any] = {"at": at, "line": spell(line)}
        answer = verdict(line)
        if answer is None:
            entry["dropped"] = True
        else:
            entry["kind"], entry["dump"] = answer[0], spell(answer[1])
        lines.append(entry)
    return {"name": name, "cuts": [spell_bytes(c) for c in cuts], "lines": lines}


def _m(body: str) -> bytes:
    return body.encode("utf-8")


REQ = '{"jsonrpc":"2.0","id":1,"method":"m"}'
NOTE = '{"jsonrpc":"2.0","method":"notifications/initialized"}'
RESP = '{"jsonrpc":"2.0","id":"r","result":{"ok":true}}'
ERR = '{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"bad"}}'
P = '{"jsonrpc":"2.0","id":7,"method":"m","params":%s}'


def _error(code: str) -> str:
    return '{"jsonrpc":"2.0","id":1,"error":{"code":%s,"message":"e"}}' % code


def _nest(n: int, inner: str = "") -> str:
    return "[" * n + inner + "]" * n


def _objects(n: int) -> str:
    return '{"a":' * n + "1" + "}" * n


def _one_byte_cuts(data: bytes) -> list[bytes]:
    return [data[i : i + 1] for i in range(len(data))]


#: (name, cuts).
STREAMS: tuple[tuple[str, list[bytes]], ...] = (
    # Line ends and where a line is handed on.
    ("lf", [_m(REQ + "\n")]),
    ("crlf", [_m(REQ + "\r\n")]),
    ("lone_cr_then_more", [_m(REQ + "\r" + NOTE + "\n")]),
    ("cr_at_cut_end_then_lf", [_m(REQ + "\r"), b"\n" + _m(NOTE + "\n")]),
    ("cr_at_cut_end_then_text", [_m(REQ + "\r"), _m(NOTE + "\n")]),
    ("cr_at_end_of_input", [_m(REQ + "\r")]),
    ("cr_alone_cuts", [_m(REQ), b"\r", b"\r", b"\n", _m(NOTE)]),
    ("cr_cr_lf", [_m(REQ + "\r\r\n" + NOTE + "\n")]),
    ("lf_cr", [_m(REQ + "\n\r" + NOTE + "\n")]),
    ("no_final_newline", [_m(REQ + "\n" + NOTE)]),
    ("two_in_one_cut", [_m(REQ + "\n" + RESP + "\n")]),
    ("four_members", [_m(REQ + "\n" + NOTE + "\r\n" + RESP + "\r" + ERR + "\n")]),
    ("one_byte_per_read", _one_byte_cuts(_m(REQ + "\r\n" + NOTE + "\r" + ERR))),
    ("split_mid_message", [_m(REQ[:10]), _m(REQ[10:] + "\n" + NOTE[:5]), _m(NOTE[5:])]),
    ("empty_input", []),
    ("blank_lines", [b"\n\n \n\t\r\n" + _m(REQ + "\n")]),
    # A line break inside a message's whitespace splits it.
    ("cr_in_whitespace", [_m('{"jsonrpc":"2.0",\r"id":1,"method":"m"}\n')]),
    ("lf_in_whitespace", [_m('{"jsonrpc":"2.0",\n"id":1,"method":"m"}\n')]),
    ("crlf_in_whitespace", [_m('{"jsonrpc":"2.0", \r\n "id":1,"method":"m"}\n')]),
    ("tab_space_whitespace", [_m(' \t{ "jsonrpc" :\t"2.0" , "method" : "m" } \t\n')]),
    # The other str.splitlines breaks end no line.
    ("u2028_in_string", [_m('{"jsonrpc":"2.0","method":"a\u2028b"}\n')]),
    ("u2029_u0085_in_string", [_m('{"jsonrpc":"2.0","method":"a\u2029b\u0085c"}\n')]),
    ("u2028_between_tokens", [_m('{"jsonrpc":"2.0",\u2028"method":"m"}\n')]),
    ("vt_ff_fs_in_string", [_m('{"jsonrpc":"2.0","method":"a\x0bb\x0cc\x1cd"}\n')]),
    ("vt_between_tokens", [_m('{"jsonrpc":"2.0",\x0b"method":"m"}\n')]),
    ("nel_between_tokens", [_m('{"jsonrpc":"2.0",\u0085"method":"m"}\n')]),
    ("nul_in_line", [b'{"jsonrpc":"2.0","method":"m"}\x00\n']),
    # UTF-8: replaced, joined across reads, truncated at the end.
    ("invalid_byte_in_string", [b'{"jsonrpc":"2.0","method":"a\xffb"}\n']),
    ("invalid_byte_between_tokens", [b'{"jsonrpc":"2.0",\xff"method":"m"}\n']),
    ("surrogate_bytes_in_string", [b'{"jsonrpc":"2.0","method":"\xed\xa0\x80"}\n']),
    ("overlong_in_string", [b'{"jsonrpc":"2.0","method":"\xc0\x80\xe0\x80\x80"}\n']),
    ("past_10ffff_in_string", [b'{"jsonrpc":"2.0","method":"\xf4\x90\x80\x80\xf5"}\n']),
    ("truncated_in_string", [b'{"jsonrpc":"2.0","method":"\xe2\x82x\xf0\x9f\x98"}\n']),
    (
        "split_two_byte",
        [b'{"jsonrpc":"2.0","method":"\xc3', b'\xa9"}\n'],
    ),
    (
        "split_four_byte_each_way",
        [
            b'{"jsonrpc":"2.0","method":"\xf0',
            b"\x9f\x98\x80\xf0\x9f",
            b"\x98\x80\xf0\x9f\x98",
            b'\x80"}\n',
        ],
    ),
    ("split_then_invalid", [b'{"jsonrpc":"2.0","method":"\xe2\x82', b'x"}\n']),
    ("truncated_at_end_of_input", [b'{"jsonrpc":"2.0","method":"m"}\n\xe2\x82']),
    ("truncated_after_cr", [_m(REQ) + b"\r\xe2", b"\x82\xac\n"]),
    # CPython's stateful decoder holds 0xED and 0xA0-0xBF at a read's end
    # (a surrogate cut short), but no other invalid pair.
    ("surrogate_half_after_cr", [_m(REQ) + b"\r\xed\xa0", b"\x80\n"]),
    ("surrogate_half_at_end", [_m(REQ) + b"\r\xed\xbf"]),
    ("valid_half_after_cr", [_m(REQ) + b"\r\xed\x9f", b"\xbf\n"]),
    ("invalid_pair_after_cr", [_m(REQ) + b"\r\xf4\x90", b"\x80\n"]),
    ("surrogate_half_mid_read", [_m(REQ) + b"\r\xed\xa0x\n"]),
    ("bom_first", [b"\xef\xbb\xbf" + _m(REQ + "\n")]),
    ("bom_second_line", [_m(REQ + "\n") + b"\xef\xbb\xbf" + _m(NOTE + "\n")]),
    ("bom_in_string", [_m('{"jsonrpc":"2.0","method":"\ufeffm"}\n')]),
    # The JSON grammar validate_json reads.
    ("nan_inf", [_m(P % '{"a":NaN,"b":Infinity,"c":-Infinity}' + "\n")]),
    ("nan_id", [_m('{"jsonrpc":"2.0","id":NaN,"method":"m"}\n')]),
    ("float_edges", [_m(P % '{"a":1e400,"b":-0.0,"c":1e-400,"d":0.1,"e":1E2}' + "\n")]),
    ("lone_surrogate_escape", [_m(P % '{"a":"\\ud800"}' + "\n")]),
    ("lone_low_surrogate_escape", [_m(P % '{"a":"\\udc00"}' + "\n")]),
    ("surrogate_pair_escape", [_m(P % '{"a":"\\ud83d\\ude00"}' + "\n")]),
    # No escaped backslash: its JSON line would hold a run of four, which the
    # host-fact guard reads as a UNC path (mcp_stdio_kills.rs pins it).
    ("escapes", [_m(P % '{"a":"\\"\\/\\b\\f\\n\\r\\t\\u0000\\u00e9"}' + "\n")]),
    ("bad_escape", [_m(P % '{"a":"\\x"}' + "\n")]),
    ("control_in_string", [_m(P % '{"a":"\t"}' + "\n")]),
    ("nesting_200", [_m(P % ('{"a":%s}' % _nest(199)) + "\n")]),
    ("nesting_201", [_m(P % ('{"a":%s}' % _nest(200)) + "\n")]),
    ("nesting_scalar_201", [_m(P % ('{"a":%s}' % _nest(199, "1")) + "\n")]),
    ("objects_200", [_m(P % _objects(199) + "\n")]),
    ("objects_201", [_m(P % _objects(200) + "\n")]),
    ("big_int_id", [_m('{"jsonrpc":"2.0","id":%s,"method":"m"}\n' % ("9" * 40))]),
    ("int_4300", [_m('{"jsonrpc":"2.0","id":%s,"method":"m"}\n' % ("9" * 4300))]),
    ("int_4301", [_m('{"jsonrpc":"2.0","id":%s,"method":"m"}\n' % ("9" * 4301))]),
    ("neg_int_4300", [_m('{"jsonrpc":"2.0","id":-%s,"method":"m"}\n' % ("9" * 4299))]),
    ("neg_int_4301", [_m('{"jsonrpc":"2.0","id":-%s,"method":"m"}\n' % ("9" * 4300))]),
    ("float_int_part_4301", [_m(P % ('{"a":%s.5}' % ("9" * 4301)) + "\n")]),
    ("neg_zero_id", [_m('{"jsonrpc":"2.0","id":-0,"method":"m"}\n')]),
    ("leading_zero", [_m('{"jsonrpc":"2.0","id":01,"method":"m"}\n')]),
    ("repeated_method", [_m('{"jsonrpc":"2.0","id":1,"method":"a","method":"b"}\n')]),
    (
        "repeated_bad_then_good",
        [_m('{"jsonrpc":"2.0","id":1,"method":5,"method":"b"}\n')],
    ),
    (
        "repeated_good_then_bad",
        [_m('{"jsonrpc":"2.0","id":1,"method":"a","method":5}\n')],
    ),
    ("repeated_id_kinds", [_m('{"jsonrpc":"2.0","id":1,"method":"m","id":"s"}\n')]),
    ("repeated_jsonrpc", [_m('{"jsonrpc":"1.0","method":"m","jsonrpc":"2.0"}\n')]),
    ("repeated_in_params", [_m(P % '{"a":1,"b":2,"a":3}' + "\n")]),
    (
        "repeated_params",
        [_m('{"jsonrpc":"2.0","method":"m","params":{"a":1},"params":null}\n')],
    ),
    ("repeated_nested", [_m(P % '{"x":{"a":1,"b":2,"a":[3]}}' + "\n")]),
    ("trailing_comma", [_m('{"jsonrpc":"2.0","method":"m",}\n')]),
    ("trailing_text", [_m(REQ + "x\n")]),
    ("two_values", [_m(REQ + " " + REQ + "\n")]),
    ("truncated_object", [_m(REQ[:-1] + "\n")]),
    ("key_not_string", [_m('{"jsonrpc":"2.0",1:2,"method":"m"}\n')]),
    ("not_an_object", [b'[]\n1\n"x"\nnull\ntrue\n']),
    # The strict id and ErrorData.code's lax int, in JSON mode.
    ("id_float", [_m('{"jsonrpc":"2.0","id":1.0,"method":"m"}\n')]),
    ("id_exp", [_m('{"jsonrpc":"2.0","id":1e2,"method":"m"}\n')]),
    ("id_bool", [_m('{"jsonrpc":"2.0","id":true,"method":"m"}\n')]),
    ("id_numeric_string", [_m('{"jsonrpc":"2.0","id":"1","method":"m"}\n')]),
    ("id_float_response", [_m('{"jsonrpc":"2.0","id":1.0,"result":{}}\n')]),
    (
        "id_list_error",
        [_m('{"jsonrpc":"2.0","id":[1],"error":{"code":1,"message":"e"}}\n')],
    ),
    *(
        (f"code_{i:02d}", [_m(_error(code) + "\n")])
        for i, code in enumerate(
            (
                "1",
                "-32700",
                "1" + "0" * 30,
                "true",
                "false",
                "1.0",
                "-0.0",
                "1.5",
                "1e2",
                "1e300",
                "9223372036854775807.0",
                "-9223372036854774784.0",
                "NaN",
                "Infinity",
                "null",
                '"12"',
                '" 12 "',
                '"\\u00a012\\u3000"',
                '"1_000"',
                '"1__0"',
                '"1.00"',
                '"1."',
                '"+5"',
                '"0-1"',
                '"0x10"',
                '"1e3"',
                '""',
                '"%s"' % ("1" * 4300),
                '"%s"' % ("1" * 4301),
                "[]",
            )
        )
    ),
    # Every member valid, and refused.
    (
        "request_params",
        [_m(P % '{"name":"x","arguments":{"k":[1,2.5,"s",null,true]}}' + "\n")],
    ),
    ("request_params_null", [_m(P % "null" + "\n")]),
    ("request_params_list", [_m(P % "[]" + "\n")]),
    ("request_method_int", [_m('{"jsonrpc":"2.0","id":1,"method":5}\n')]),
    ("request_no_jsonrpc", [_m('{"id":1,"method":"m"}\n')]),
    ("request_jsonrpc_1", [_m('{"jsonrpc":"1.0","id":1,"method":"m"}\n')]),
    (
        "request_extra_keys",
        [_m('{"x":[1],"id":"q","method":"m","jsonrpc":"2.0","y":null}\n')],
    ),
    ("notification_params", [_m('{"jsonrpc":"2.0","method":"m","params":{"x":1}}\n')]),
    ("notification_null_id", [_m('{"jsonrpc":"2.0","id":null,"method":"m"}\n')]),
    ("response_result_list", [_m('{"jsonrpc":"2.0","id":"r","result":[1]}\n')]),
    ("response_result_null", [_m('{"jsonrpc":"2.0","id":"r","result":null}\n')]),
    (
        "response_and_method",
        [_m('{"jsonrpc":"2.0","id":1,"method":"m","result":{}}\n')],
    ),
    ("error_data", [_m(_error("1")[:-2] + ',"data":{"k":[1]}}}\n')]),
    ("error_data_null", [_m(_error("1")[:-2] + ',"data":null}}\n')]),
    ("error_no_message", [_m('{"jsonrpc":"2.0","id":1,"error":{"code":1}}\n')]),
    (
        "error_and_result",
        [_m('{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"e"}}\n')],
    ),
    ("empty_object", [b"{}\n"]),
    (
        "unicode_values",
        [_m('{"jsonrpc":"2.0","id":"\U0001f600","method":"\u00e9\u3000"}\n')],
    ),
    # A line of a megabyte, read whole.
    ("megabyte_line", [_m(P % ('{"t":"%s"}' % ("a" * 1_000_000)) + "\n")]),
    (
        "megabyte_line_cut",
        [_m(P[:30]), _m(P[30:] % ('{"t":"%s"}' % ("b" * 1_000_000)) + "\r")],
    ),
)

#: The bytes the decode sweep draws from: ASCII, each lead and
#: continuation range's edges, and bytes UTF-8 never holds.
DECODE_BYTES = bytes.fromhex("000a0d417f808f909fa0bfc0c1c2dfe0e1ecedeeeff0f1f3f4f5ff")

#: The mutation sweep's bases and the tokens an edit draws.
BASES: tuple[bytes, ...] = (
    _m(REQ + "\n"),
    _m(NOTE + "\r\n" + REQ + "\n"),
    _m(RESP + "\r" + ERR),
    _m(P % '{"name":"x","arguments":{"a":[1,2.5,"s",null,true]}}' + "\n"),
    _m(_error('"12"') + "\n"),
    _m('{"jsonrpc":"2.0","id":"\u00e9","method":"\U0001f600"}\n'),
)
TOKENS: tuple[bytes, ...] = (
    b"\n",
    b"\r",
    b"\r\n",
    b" ",
    b"\t",
    b"{",
    b"}",
    b"[",
    b"]",
    b'"',
    b":",
    b",",
    b"0",
    b"1",
    b"-",
    b".",
    b"e",
    b"\\",
    b"\\u",
    b"\\ud800",
    b"NaN",
    b"Infinity",
    b"null",
    b"true",
    b"\xc3\xa9",
    b"\xe2\x80\xa8",
    b"\xf0\x9f\x98\x80",
    b"\xff",
    b"\xe2\x82",
    b"\xef\xbb\xbf",
    b"\x00",
    b"id",
    b"method",
    b"result",
    b"error",
)
SEED = 20261213
MUTATIONS = 4000


class LCG:
    """A 64-bit linear congruential generator (Knuth's MMIX constants),
    each draw the state's top 31 bits."""

    def __init__(self, seed: int) -> None:
        self.state = seed

    def below(self, n: int) -> int:
        self.state = (self.state * 6364136223846793005 + 1442695040888963407) % 2**64
        return (self.state >> 33) % n


def mutations(seed: int, count: int) -> Iterator[list[bytes]]:
    """The sweep's streams, as cuts."""
    rng = LCG(seed)
    for _ in range(count):
        data = BASES[rng.below(len(BASES))]
        for _ in range(1 + rng.below(3)):
            kind = rng.below(3)
            at = rng.below(len(data) + 1)
            token = TOKENS[rng.below(len(TOKENS))]
            if kind == 0:
                data = data[:at] + token + data[at:]
            elif kind == 1:
                data = data[:at] + data[at + 1 :]
            else:
                data = data[:at] + token + data[at + 1 :]
        cuts = []
        i = 0
        while i < len(data):
            n = 1 + rng.below(8)
            cuts.append(data[i : i + n])
            i += n
        yield cuts


def _mutation_row() -> dict[str, Any]:
    digest = hashlib.sha256()
    lines = dropped = 0
    for cuts in mutations(SEED, MUTATIONS):
        for at, line in read_lines(cuts):
            answer = verdict(line)
            said = "drop" if answer is None else f"{answer[0]} {answer[1]}"
            lines += 1
            dropped += answer is None
            digest.update(f"{at} {line.encode('utf-8').hex()} {said}\n".encode())
        digest.update(b"|\n")
    return {
        "sweep": "mutations",
        "seed": SEED,
        "count": MUTATIONS,
        "bases": [b.hex() for b in BASES],
        "tokens": [t.hex() for t in TOKENS],
        "lines": lines,
        "dropped": dropped,
        "sha256": digest.hexdigest(),
    }


def decode_streams() -> Iterator[bytes]:
    for n in (1, 2, 3):
        for i in range(len(DECODE_BYTES) ** n):
            data = bytearray()
            for _ in range(n):
                data.insert(0, DECODE_BYTES[i % len(DECODE_BYTES)])
                i //= len(DECODE_BYTES)
            yield bytes(data)


def _decode_row() -> dict[str, Any]:
    whole, single = hashlib.sha256(), hashlib.sha256()
    count = 0
    for data in decode_streams():
        count += 1
        for digest, cuts in ((whole, [data]), (single, _one_byte_cuts(data))):
            said = " ".join(
                f"{at}:{line.encode('utf-8').hex()}" for at, line in read_lines(cuts)
            )
            digest.update(said.encode() + b"\n")
    return {
        "sweep": "decode",
        "bytes": DECODE_BYTES.hex(),
        "count": count,
        "whole_sha256": whole.hexdigest(),
        "single_sha256": single.hexdigest(),
    }


def _written(text: str, newline: str) -> str:
    buffer = io.BytesIO()
    wrapper = io.TextIOWrapper(buffer, encoding="utf-8", newline=newline)
    wrapper.write(text + "\n")
    wrapper.flush()
    return buffer.getvalue().hex()


#: (name, a message as JSON text, or None for a text of its own).
WRITES: tuple[tuple[str, str], ...] = (
    ("request", REQ),
    ("notification_params_null", '{"jsonrpc":"2.0","method":"m","params":null}'),
    (
        "response_text",
        '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text",'
        '"text":"a\\nb\\r\\tc \u00e9 \U0001f600 \u2028 \\u0000 \\"q\\""}]}}',
    ),
    (
        "error_null_id",
        '{"jsonrpc":"2.0","id":null,"error":{"code":-32602,"message":"m","data":[1.5,null]}}',
    ),
)


def _write_rows() -> list[dict[str, Any]]:
    rows = []
    for name, body in WRITES:
        message = jsonrpc_message_adapter.validate_json(body, by_name=False)
        dump = message.model_dump_json(by_alias=True, exclude_unset=True)
        rows.append({"name": f"write_{name}", "dump": dump})
    rows.append({"name": "write_raw_newline", "dump": "a\nb\r\nc\r"})
    for row in rows:
        row["lf"] = _written(row["dump"], "\n")
        row["crlf"] = _written(row["dump"], "\r\n")
    return rows


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_stream_row(name, cuts) for name, cuts in STREAMS]
    rows += _write_rows()
    rows.append(_decode_row())
    rows.append(_mutation_row())
    header = {
        "fixture": "mcp_stdio",
        "mcp": metadata.version("mcp"),
        "pydantic_core": pydantic_core.__version__,
        "chunk": CHUNK,
        "cases": len(rows),
    }
    return {"mcp_stdio.jsonl": jsonl([header, *rows])}
