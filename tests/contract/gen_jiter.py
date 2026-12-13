"""Fixture: what pydantic-core's ``from_json`` makes of bytes (``jiter.jsonl``).

The MCP SDK's streamable HTTP transport reads a request body with
``pydantic_core.from_json(body)`` and answers a ``ValueError`` with
``Parse error: {e}``; its OAuth helpers read a registration response the
same way. The native ``jiter::from_json`` is held to it. After the header
each line is one input and what ``from_json`` (its defaults:
``allow_inf_nan=True``, no partial mode) returned for it, or the error it
raised:

- ``{"doc": text, "ok": value}``: the value as ``_common.neutral`` writes
  it (a dict's pairs in insertion order, a float by its bits and repr);
- ``{"doc": text, "ok_sha256": hex}``: a value whose neutral form nests
  deeper than 100 JSON levels (serde_json stops at 128) or whose line
  would pass 600 bytes, by the SHA-256 of that form written as the file
  writes a line;
- ``{"doc": text, "err": class, "msg": message}``: the exception with its
  whole message, ``at line L column C`` included.

``doc`` is the input as ASCII text. An input that is not ASCII, or that
holds two backslashes in a row (read again from the file they would look
like a UNC path to the host-fact guard), is ``doc_hex``, its bytes in hex.
Either is a list of pieces ``[unit, count]`` (the unit repeated ``count``
times, each unit text or hex as the field is) where a run of a unit of up
to 8 bytes repeated at least 3 times covers 24 bytes or more.

The written inputs are built by rule: each literal cut short and spoilt at
each byte, the number forms and their refusals (decimals of thousands of
digits that round only on a far digit among them), each escape and each
control byte, each kind of bad UTF-8 with and without escapes before it,
each refusal of arrays and objects (a trailing comma at the end and away
from it), line and column counting over LF and CRLF lines and multi-byte
characters, repeated keys, the 200-level limit at 200 to 203 levels of
each kind and the 4,300-byte integer part around its bound.

The bulk inputs are ``sweep`` rows, each pinned by its rule, ``count``,
the number that loaded (``ok``) and the SHA-256 of the answers in order
(``sha256``: `dumps_line` of each outcome as a written row holds it,
without its input, each ended by a newline): ``short``, inputs of 1 to 12
bytes over ``alphabet_hex``; ``mutated``, the document ``doc_hex`` after
one to three edits; ``decimal``, numbers of up to 20 digits, a fraction
and an exponent; all three drawn by SplitMix64 from ``seed`` as `short`,
`mutated` and `decimal` write; and ``prefixes``, every prefix of
``doc_hex``, the empty one first. The header names the counts: ``rows``
written, ``inputs`` in all, and the written rows' ``outcomes``.

Gated on pydantic-core (``PYDANTIC_GATED``): the parser, its messages and
its limits are jiter's, which pydantic-core pins; nothing here reads the
interpreter's Unicode data or the platform.
"""

from __future__ import annotations

import hashlib
from typing import Any

import pydantic_core

from ._common import dumps_line, neutral

#: JSON readers stop at some depth (serde_json at 128); a neutral value
#: nested deeper is recorded by the SHA-256 of its `dumps_line` text.
_MAX_JSON_DEPTH = 100

#: A value whose line would be longer is recorded by its SHA-256 as well.
_MAX_SHOWN = 600


def _depth(value: Any) -> int:
    deepest, stack = 0, [(value, 1)]
    while stack:
        item, depth = stack.pop()
        deepest = max(deepest, depth)
        if isinstance(item, dict):
            stack.extend((v, depth + 1) for v in item.values())
        elif isinstance(item, list):
            stack.extend((v, depth + 1) for v in item)
    return deepest


def outcome(data: bytes) -> dict[str, Any]:
    try:
        value = pydantic_core.from_json(data)
    except ValueError as exc:
        return {"err": type(exc).__name__, "msg": str(exc)}
    shown = neutral(value)
    if _depth(shown) > _MAX_JSON_DEPTH or len(dumps_line(shown)) > _MAX_SHOWN:
        text = dumps_line(shown)
        return {"ok_sha256": hashlib.sha256(text.encode("ascii")).hexdigest()}
    return {"ok": shown}


def _runs(data: bytes) -> list[tuple[bytes, int]]:
    """``data`` as pieces: at each place the run of a unit of 1 to 8 bytes
    covering the most bytes (the shortest unit on a tie) when it repeats
    at least 3 times over 24 bytes or more, else one literal byte; literal
    bytes are joined."""
    out: list[tuple[bytes, int]] = []
    literal = bytearray()
    i = 0
    while i < len(data):
        best_unit, best_count = 0, 0
        for unit in range(1, 9):
            piece = data[i : i + unit]
            if len(piece) < unit:
                break
            count = 1
            while data[i + count * unit : i + (count + 1) * unit] == piece:
                count += 1
            if (
                count >= 3
                and unit * count >= 24
                and unit * count > best_unit * best_count
            ):
                best_unit, best_count = unit, count
        if best_count:
            if literal:
                out.append((bytes(literal), 1))
                literal = bytearray()
            out.append((data[i : i + best_unit], best_count))
            i += best_unit * best_count
        else:
            literal.append(data[i])
            i += 1
    if literal:
        out.append((bytes(literal), 1))
    return out


def doc_field(data: bytes, name: str = "doc") -> dict[str, Any]:
    """``{"doc": ...}`` or ``{"doc_hex": ...}``: a string, or pieces."""
    text = data.isascii() and b"\\\\" not in data
    key, spell = (name, bytes.decode) if text else (f"{name}_hex", bytes.hex)
    runs = _runs(data)
    if len(runs) <= 1 and all(count == 1 for _unit, count in runs):
        return {key: spell(data)}
    return {key: [[spell(unit), count] for unit, count in runs]}


def _literals() -> list[bytes]:
    out: list[bytes] = []
    for word in (b"null", b"true", b"false", b"NaN", b"Infinity", b"-Infinity"):
        for cut in range(len(word) + 1):
            out.append(word[:cut])
            out.append(b"[" + word[:cut] + b"]")
        for at in range(len(word)):
            out.append(word[:at] + b"x" + word[at + 1 :])
        out += [word + b"x", word + b" x", b" " + word + b" ", b"[" + word + b",1]"]
    out += [b"nan", b"inf", b"-inf", b"+Infinity", b"-NaN", b"None", b"True"]
    return out


def _numbers() -> list[bytes]:
    forms = [
        b"0", b"-0", b"1", b"-1", b"7", b"10", b"01", b"-01", b"00", b"0x1",
        b"1_0", b"+1", b".5", b"-.5", b"5.", b"1.", b"1.e5", b"1e", b"1e+",
        b"1e-", b"1E5", b"1e5", b"1e+5", b"1e-5", b"1E-05", b"0e0", b"-0e0",
        b"0.0", b"-0.0", b"0.0e-0", b"1.5", b"-1.5", b"1.5e3", b"1.5E+3",
        b"100e-2", b"1.5.5", b"1ee5", b"1e5.5", b"1.0e", b"1.0e+x", b"1.0x",
        b"-", b"-x", b"-a", b"--1", b"-I", b"-Ix", b"1e400", b"-1e400",
        b"1e-400", b"0e99999999999999999999", b"1e" + b"9" * 400,
        b"1e-" + b"9" * 400, b"0." + b"1" * 2000, b"1" * 300 + b".5",
        b"0.1", b"0.2", b"0.30000000000000004", b"1.7976931348623157e308",
        b"1.7976931348623158e308", b"1.7976931348623159e308",
        b"2.2250738585072014e-308", b"4.9406564584124654e-324",
        b"2.4703282292062328e-324", b"2.4703282292062327e-324",
        b"9007199254740993", b"9007199254740993.0", b"123456789012345678",
        b"1234567890123456789", b"12345678901234567890",
        b"9223372036854775807", b"9223372036854775808",
        b"-9223372036854775808", b"-9223372036854775809",
        b"9999999999999999999", b"-9999999999999999999",
        b"1" * 36, b"1" * 37, b"1" * 38, b"1" * 54, b"1" * 55,
        b"123456789012345678901234567890.5", b"1" * 40 + b"e2",
        b"2.4703282292062327" + b"0" * 700 + b"1e-324",
        b"1.00000000000000011102230246251565404236316680908203125"
        + b"0" * 3000 + b"1",
        b"0." + b"0" * 5000 + b"1e5001", b"1" + b"0" * 4299 + b"e-4299",
        b"1" * 4300 + b"e5",
    ]  # fmt: skip
    out = list(forms)
    for form in forms[:48]:
        out += [b"[" + form + b"]", b"[" + form + b",0]", b'{"k":' + form + b"}"]
    return out


def _bound() -> list[bytes]:
    out: list[bytes] = []
    for n in (4299, 4300, 4301, 4302):
        digits = b"1" * n
        out += [digits, b"-" + digits, digits + b".5", b"[" + digits + b"]"]
    out += [b"1" * 4301 + b"e1", b" " + b"1" * 4301, b"\n-" + b"1" * 4300]
    out += [b"9" * 5000, b"-" + b"9" * 5000 + b".0", b"0." + b"9" * 5000]
    return out


def _strings() -> list[bytes]:
    out: list[bytes] = [
        b'""', b'"abc"', b'"abc', b'"', b'"\\', b'"a\\', b'"\\"', b'"\\""',
        b'"\\/"', b'"\\b\\f\\n\\r\\t\\"\\\\"', b'"\\x"', b'"\\U0041"',
        b'"\\u0041"', b'"\\u00e9"', b'"\\u00E9"', b'"\\u0000"', b'"\\u001f"',
        b'"\\u12"', b'"\\u12', b'"\\u', b'"\\u12g4"', b'"\\uffff"',
        b'"\\ud800"', b'"\\ud800\\udc00"', b'"\\uDBFF\\uDFFF"', b'"\\udc00"',
        b'"\\udfff"', b'"\\ud800x"', b'"\\ud800\\u0041"', b'"\\ud800\\ud800"',
        b'"\\ud800\\', b'"\\ud800\\u', b'"\\ud800\\uDC0', b'"\\ud800\\uZZZZ"',
        b'"\\ud800\\n"', b'"\\ud800', b'"\\ud800a', b'"\\ud800a"',
        b'"\\ud800\\udc00\\ud800"', b'"\\ud800\\udbff"', b'"\\ud800\\ue000"',
        b'"\\udbff\\ue000"', b'"\\udbff\\udbff"', b'"\\ue000"', b'"a\x7fb"',
        b'"\xc3\xa9"', b'"\xe2\x82\xac"', b'"\xf0\x9f\x98\x80"', b'"a\\u00e9b\xc3\xa9"',
    ]  # fmt: skip
    for c in range(0x20):
        out.append(b'"a' + bytes([c]) + b'b"')
    out.append(b'"a\\n\nb"')
    bad = [
        b"\x80", b"\xbf", b"\xc0\x80", b"\xc1\xbf", b"\xc3", b"\xc3x", b"\xe2\x82",
        b"\xed\xa0\x80", b"\xed\xbf\xbf", b"\xef\xbf", b"\xf0\x80\x80\x80",
        b"\xf4\x90\x80\x80", b"\xf5\x80\x80\x80", b"\xf8", b"\xfe", b"\xff",
    ]  # fmt: skip
    for b in bad:
        out += [b'"' + b + b'"', b'"ab' + b + b'cd"', b'"\\n\\n' + b + b'"']
        out += [b'"\\u00e9' + b + b'"', b'"\\ud83d\\ude00x' + b + b'"']
        out += [b'"' + b, b'"' + b + b"\x01", b'"' + b + b'\\x"', b'{"' + b + b'":1}']
    out += [b"\x80", b"[\x80]", b"\xef\xbb\xbf1", b"\xef\xbb\xbf[]"]
    return out


def _structures() -> list[bytes]:
    return [
        b"", b" ", b"\t\n\r ", b"\x0c1", b"1\x00", b"[", b"]", b"[]", b"[ ]",
        b"[1", b"[1,", b"[1 ", b"[1,]", b"[1 ,]", b"[,1]", b"[1 2]", b"[1;2]",
        b"[[]", b"[[],[[]]]", b"[1]x", b"[1] ", b"[1]]", b" \t\n\r[1]",
        b"{", b"}", b"{}", b"{ }", b"{,}", b'{"a"}', b'{"a" 1}', b'{"a":}',
        b'{"a":1,}', b'{"a":1 ,}', b"{a:1}", b"{1:2}", b'{"a":1 "b":2}',
        b'{"a":1;"b":2}', b'{"a":1}}', b'{"a', b'{"a"', b'{"a" ', b'{"a":',
        b'{"a": ', b'{"a":1', b'{"a":1,', b'{"a":1, ', b'{"a":1,"',
        b'{"a":1,x}', b'{"a":1,1}', b'{"a":[}', b'{"a":{"b":}}',
        b' { "a" : 1 , "b" : [ ] } ', b'{"":0}', b'{"a\\u0000b":0}',
        b'{"\\u0061":1,"a":2}', b'{"b":1,"a":2,"b":3,"c":4,"a":5}',
        b'{"a":1,"a":{"a":1,"a":2},"b":[{"x":1,"x":null}]}',
        b'{"\xc3\xa9":1,"\\u00e9":2}', b"1 2", b"1\n\n x", b"\n\n  x",
        b"\r\n[1,\r\n2,]", b"[\n1,\n2\n,\n]", b"\n", b"\n[", b"[\n",
        b'"a\nb"', b'"\t"', b"tx", b"x", b"[x]", b"[-]", b"[1e]", b"[1.]",
        b"[[1,]]", b'{"a":{"b":1,}}', b"[1,] ", b"[1,\n]x", b"[1,\r\n]x",
        b'["\xc3\xa9", x]', b'["\xe2\x82\xac",]', b'{"\xf0\x9f\x98\x80":1 x}',
        b'"\xc3\xa9\xc3\xa9"\r\n,', b'[\r\n"\xc3\xa9",\r\n]',
        b'\r\n\r\n  "\xe2\x82\xac" 1', b'["\xc3\xa9"\n\n,x]',
    ]  # fmt: skip


def _depths() -> list[bytes]:
    out: list[bytes] = []
    for n in (1, 2, 199, 200, 201, 202, 203):
        out += [b"[" * n + b"]" * n, b"[" * n + b"1" + b"]" * n]
        out += [b'{"a":' * n + b"1" + b"}" * n, b'{"a":' * n + b"{}" + b"}" * n]
        out.append(b"[" * n)
    out += [
        b"[" * 1000,
        b'{"a":' * 1000,
        b"[" + b'{"a":[' * 100 + b"0" + b"]}" * 100 + b"]",
        b'{"a":[' * 100 + b"0" + b"]}" * 100,
        b'{"a":[' * 100 + b"]}" * 100,
        b"[" * 201 + b"]" * 200,
        b"[" * 201 + b"]" * 202,
        b"[" * 200 + b"1,[]" + b"]" * 200,
        b"[" * 200 + b"[],1" + b"]" * 200,
        b"[" * 150 + b"\n" + b"[" * 60 + b"]" * 210,
    ]
    return out


#: The mixed document whose prefixes and mutations are swept.
_DOC = (
    b'{"jsonrpc": "2.0", "id": -12, "method": "tools/call",\n'
    b' "params": {"name": "s\\u00e9\\ud83d\\ude00\xc3\xa9", "x": [1.5e-3, true, false,'
    b' null, NaN, -Infinity, {}, []], "y": 12345678901234567890}}'
)

#: The bytes the short inputs and the edits are drawn from: JSON's own and
#: a few others (a control byte, DEL, which ``json.dumps`` escapes in the
#: digested text, UTF-8 and a byte UTF-8 never holds).
_ALPHABET = b'[]{}:,"\\ \n0123456789-+.eEtrufalsnNIiy\x01\x7f\xc3\xa9\xff/'

_MASK = (1 << 64) - 1


class SplitMix64:
    def __init__(self, seed: int) -> None:
        self.state = seed & _MASK

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & _MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & _MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & _MASK
        return z ^ (z >> 31)

    def below(self, n: int) -> int:
        return self.next() % n


def short(rng: SplitMix64) -> bytes:
    """``1 + below(12)`` bytes, each ``alphabet[below(len)]``."""
    n = 1 + rng.below(12)
    return bytes(_ALPHABET[rng.below(len(_ALPHABET))] for _ in range(n))


def mutated(rng: SplitMix64) -> bytes:
    """The document after ``1 + below(3)`` edits, each of three draws in
    order: the edit (``below(3)``: replace, delete, insert), the place
    (``below(len + 1)``; a replace or a delete there at the end does
    nothing) and the byte (``alphabet[below(len)]``)."""
    body = bytearray(_DOC)
    for _ in range(1 + rng.below(3)):
        edit = rng.below(3)
        at = rng.below(len(body) + 1)
        byte = _ALPHABET[rng.below(len(_ALPHABET))]
        if edit == 0 and at < len(body):
            body[at] = byte
        elif edit == 1 and at < len(body):
            del body[at]
        elif edit == 2:
            body.insert(at, byte)
    return bytes(body)


def decimal(rng: SplitMix64) -> bytes:
    """A number, its draws in order: ``-`` when ``below(4) == 0``;
    ``1 + below(20)`` digits; when ``below(3) != 0``, ``.`` and ``1 +
    below(20)`` digits; when ``below(2) == 1``, an exponent: ``e`` or ``E``
    (``below(2)``), none, ``+`` or ``-`` (``below(3)``) and ``1 +
    below(3)`` digits. Each run of digits draws its length, then each
    digit as ``below(10)``."""

    def digits() -> bytes:
        return bytes(48 + rng.below(10) for _ in range(1 + rng.below(20)))

    out = b"-" if rng.below(4) == 0 else b""
    out += digits()
    if rng.below(3) != 0:
        out += b"." + digits()
    if rng.below(2) == 1:
        out += (b"e", b"E")[rng.below(2)]
        out += (b"", b"+", b"-")[rng.below(3)]
        out += bytes(48 + rng.below(10) for _ in range(1 + rng.below(3)))
    return out


def _digest(inputs: list[bytes]) -> dict[str, Any]:
    digest = hashlib.sha256()
    loaded = 0
    for data in inputs:
        answer = outcome(data)
        loaded += "err" not in answer
        digest.update(dumps_line(answer).encode("ascii") + b"\n")
    return {"count": len(inputs), "ok": loaded, "sha256": digest.hexdigest()}


def _sweeps() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for name, seed, count, draw in (
        ("short", 9216, 20000, short),
        ("mutated", 9217, 5000, mutated),
        ("decimal", 9218, 20000, decimal),
    ):
        rng = SplitMix64(seed)
        row: dict[str, Any] = {"sweep": name, "seed": seed}
        if name != "decimal":
            row["alphabet_hex"] = _ALPHABET.hex()
        if name == "mutated":
            row["doc_hex"] = _DOC.hex()
        rows.append({**row, **_digest([draw(rng) for _ in range(count)])})
    prefixes = [_DOC[:cut] for cut in range(len(_DOC) + 1)]
    rows.append({"sweep": "prefixes", "doc_hex": _DOC.hex(), **_digest(prefixes)})
    return rows


def _cases() -> list[bytes]:
    return [
        *_literals(),
        *_numbers(),
        *_bound(),
        *_strings(),
        *_structures(),
        *_depths(),
    ]


def generate() -> dict[str, bytes]:
    # The rules overlap in places; each input is kept once, first seen.
    inputs = list(dict.fromkeys(_cases()))
    records = [{**doc_field(data), **outcome(data)} for data in inputs]
    counts: dict[str, int] = {}
    for record in records:
        kind = "ok" if "err" not in record else record["msg"].split(" at line")[0]
        counts[kind] = counts.get(kind, 0) + 1
    sweeps = _sweeps()
    header = {
        "fixture": "jiter",
        "pydantic_core": pydantic_core.__version__,
        "rows": len(records),
        "inputs": len(records) + sum(row["count"] for row in sweeps),
        "outcomes": counts,
    }
    lines = [dumps_line(header)] + [dumps_line(r) for r in records + sweeps]
    return {"jiter.jsonl": ("\n".join(lines) + "\n").encode("ascii")}
