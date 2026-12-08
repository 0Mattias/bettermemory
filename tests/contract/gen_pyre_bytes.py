"""Fixtures: the categories on a bytes pattern (``pyre_bytes.jsonl``,
ungated).

On a bytes pattern ``re`` reads ``\\s``, ``\\d`` and ``\\w`` and their
negations as sre's ASCII classes (``SRE_IS_SPACE``, ``SRE_IS_DIGIT``,
``SRE_IS_WORD``): ``[ \\t\\n\\r\\x0b\\x0c]``, ``[0-9]`` and
``[0-9A-Za-z_]``, nothing past ASCII. The native engine builds them since
unit h11head (native/README.md, "The bytes categories"). A ``byte`` row is
a pattern (latin-1) and ``fm``: for each of the 256 bytes, ``1`` where
``fullmatch`` of that one byte matches. ``ascii`` records that the same
pattern under ``re.ASCII`` answers the same 256 values (the engine
refuses that flag, as before); ``unicode`` that ``re`` raises ``ValueError``
under ``re.UNICODE`` (its wording is left out). A ``text`` row is a pattern and texts with
``fullmatch`` and ``search`` spans. Nothing here follows the interpreter:
the ASCII ctype is the same in every CPython release and on every
platform.
"""

from __future__ import annotations

import re
from typing import Any

from ._common import jsonl

CATEGORIES = [rb"\s", rb"\S", rb"\d", rb"\D", rb"\w", rb"\W"]

PATTERNS: list[bytes] = [
    *CATEGORIES,
    *(b"[" + c + b"]" for c in CATEGORIES),
    *(b"[^" + c + b"]" for c in CATEGORIES),
    *(b"[^\\x00" + c + b"]" for c in CATEGORIES),
    rb"[a\d]",
    rb"[^a\w]",
    rb"[\s\d]",
    rb"[\x80-\xff\w]",
    rb"[\S\s]",
    rb"[^\W\d]",
    rb"[-\s]",
    rb"(?:\s|\d)",
    rb"(?s:\w)",
]

TEXTS: list[tuple[bytes, list[bytes]]] = [
    (
        rb"([^\x00\s]+(?:[ \t]+[^\x00\s]+)*)?",
        [
            b"",
            b"a",
            b"a b",
            b"a  \tb",
            b"a\x00b",
            b"a\x0bb",
            b"\x80\xff \x01",
            b"a ",
            b" a",
        ],
    ),
    (rb"\w+\s*\d", [b"ab 1", b"ab\x0c\x0c9", b"\xe9 1", b"a_1", b"a\x1c1"]),
    (rb"\D\W\S", [b"a b", b"1 b", b"a\xff\x00", b"\x85\x85\x85"]),
]


def _byte_row(pattern: bytes) -> dict[str, Any]:
    compiled = re.compile(pattern)
    fm = "".join("1" if compiled.fullmatch(bytes([b])) else "0" for b in range(256))
    ascii_fm = "".join(
        "1" if re.compile(pattern, re.ASCII).fullmatch(bytes([b])) else "0"
        for b in range(256)
    )
    try:
        re.compile(pattern, re.UNICODE)
        unicode = False
    except ValueError:
        unicode = True
    return {
        "k": "byte",
        "pattern": pattern.decode("latin-1"),
        "fm": fm,
        "ascii": ascii_fm == fm,
        "unicode": unicode,
    }


def _span(match: re.Match[bytes] | None) -> list[int] | None:
    return None if match is None else list(match.span())


def _text_row(pattern: bytes, texts: list[bytes]) -> dict[str, Any]:
    compiled = re.compile(pattern)
    return {
        "k": "text",
        "pattern": pattern.decode("latin-1"),
        "cases": [
            [
                t.decode("latin-1"),
                _span(compiled.fullmatch(t)),
                _span(compiled.search(t)),
            ]
            for t in texts
        ],
    }


def generate() -> dict[str, bytes]:
    rows = [_byte_row(p) for p in PATTERNS]
    rows += [_text_row(p, texts) for p, texts in TEXTS]
    header = {
        "fixture": "pyre_bytes",
        "count": len(rows),
        "read": (
            "byte: fm is fullmatch of each byte 0..255 (1 a match); ascii whether "
            "re.ASCII answers the same; unicode whether re.UNICODE raises. text: "
            "[text, fullmatch span, search span]."
        ),
    }
    return {"pyre_bytes.jsonl": jsonl([header, *rows])}
