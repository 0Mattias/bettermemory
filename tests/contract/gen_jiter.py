"""Fixture: what pydantic-core's ``from_json`` makes of bytes (``jiter.jsonl``).

The MCP SDK's streamable HTTP transport reads a request body with
``pydantic_core.from_json(body)`` and answers a ``ValueError`` with
``Parse error: {e}``; its OAuth helpers read a registration response the
same way. The native ``jiter::from_json`` is held to it. Each line is one
input and what ``from_json`` (its defaults: ``allow_inf_nan=True``, no
partial mode) returned for it, or the error it raised:

- ``{"doc": text, "ok": value}``: the value as ``_common.neutral`` writes
  it (a dict's pairs in insertion order, a float by its bits and repr);
- ``{"doc": text, "ok_sha256": hex}``: a value whose neutral form nests
  deeper than 100 JSON levels (serde_json stops at 128), by the SHA-256
  of that form written as the file writes a line;
- ``{"doc": text, "err": class, "msg": message}``: the exception with its
  whole message, ``at line L column C`` included.

An input that is not ASCII, or that holds two backslashes in a row (read
again from the file they would look like a UNC path to the host-fact
guard), is written as ``doc_hex`` in place of ``doc``.

The inputs are built by rule: each literal cut short and spoilt at each
byte, the number forms and their refusals, each escape and each control
byte, each kind of bad UTF-8 with and without escapes before it, each
refusal of arrays and objects, line and column counting, repeated keys,
the 200-level limit at 200 to 203 levels of each kind, the 4,300-byte
integer part around its bound, every prefix of a mixed document, and a
seeded sweep of short inputs over JSON's bytes. The first line is a header
naming the counts.

Gated on pydantic-core (``PYDANTIC_GATED``): the parser, its messages and
its limits are jiter's, which pydantic-core pins; nothing here reads the
interpreter's Unicode data or the platform.
"""

from __future__ import annotations

import hashlib
import random
from typing import Any

import pydantic_core

from ._common import dumps_line, neutral

#: JSON readers stop at some depth (serde_json at 128); a neutral value
#: nested deeper is recorded by the SHA-256 of its `dumps_line` text.
_MAX_JSON_DEPTH = 100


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
    if _depth(shown) > _MAX_JSON_DEPTH:
        text = dumps_line(shown)
        return {"ok_sha256": hashlib.sha256(text.encode("ascii")).hexdigest()}
    return {"ok": shown}


def _doc_field(data: bytes) -> dict[str, str]:
    if data.isascii() and b"\\\\" not in data:
        return {"doc": data.decode("ascii")}
    return {"doc_hex": data.hex()}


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
        b'"\\ud800\\udc00\\ud800"', b'"a\x7fb"', b'"\xc3\xa9"', b'"\xe2\x82\xac"',
        b'"\xf0\x9f\x98\x80"', b'"a\\u00e9b\xc3\xa9"',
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


def _prefixes() -> list[bytes]:
    doc = (
        b'{"jsonrpc": "2.0", "id": -12, "method": "tools/call",\n'
        b' "params": {"name": "s\\u00e9\\ud83d\\ude00\xc3\xa9", "x": [1.5e-3, true, false,'
        b' null, NaN, -Infinity, {}, []], "y": 12345678901234567890}}'
    )
    return [doc[:cut] for cut in range(len(doc) + 1)]


def _sweep() -> list[bytes]:
    """Short inputs drawn over JSON's bytes and a few others, seeded."""
    rng = random.Random(9216)
    alphabet = b'[]{}:,"\\ \n0123456789-+.eEtrufalsnNIiy\x01\xc3\xa9\xff/'
    return [
        bytes(rng.choice(alphabet) for _ in range(rng.randint(1, 12)))
        for _ in range(600)
    ]


def _cases() -> list[bytes]:
    return [
        *_literals(),
        *_numbers(),
        *_bound(),
        *_strings(),
        *_structures(),
        *_depths(),
        *_prefixes(),
        *_sweep(),
    ]


def generate() -> dict[str, bytes]:
    # The rules overlap in places; each input is kept once, first seen.
    inputs = list(dict.fromkeys(_cases()))
    records = [{**_doc_field(data), **outcome(data)} for data in inputs]
    counts: dict[str, int] = {}
    for record in records:
        kind = "ok" if "err" not in record else record["msg"].split(" at line")[0]
        counts[kind] = counts.get(kind, 0) + 1
    header = {
        "fixture": "jiter",
        "pydantic_core": pydantic_core.__version__,
        "inputs": len(records),
        "outcomes": counts,
    }
    lines = [dumps_line(header)] + [dumps_line(r) for r in records]
    return {"jiter.jsonl": ("\n".join(lines) + "\n").encode("ascii")}
