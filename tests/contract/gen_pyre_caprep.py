"""Fixtures: a capture group under a repeat of more than one, as ``re``
answers it (unit pyre-caprep, ``native/crates/bettermemory-core/src/pyre``).

Until this unit the engine refused such a pattern by name
(``CaptureInRepeat``). ``re`` compiles a repeat whose body holds a group as
REPEAT with MAX_UNTIL or MIN_UNTIL (``_compiler._simple`` refuses a body
holding a group): a group holds the span of the last iteration that set
it, an iteration a backtrack undoes gives back the marks it set, and a
mark of an earlier iteration survives a later one that takes a path
without the group. ``lastindex`` is the group closed last.

A pattern is written as `gen_pyre_tree.spell` writes it, with ``bytes``
and ``groups``. One call's answer is `gen_pyre_api._answer` with
`gen_pyre_api._detail` (every group's span, ``lastindex``, the window and
``lastgroup``) for ``match``, ``fullmatch``, ``search`` and ``finditer``,
and ``findall``, joined by a space; ``replaced`` is
`gen_pyre_api._replaced` for ``split`` and ``subn`` with the function
`gen_pyre_api._swap`, count 0, joined by a space.

Parts:

- ``caprep.case``: one hand-written pattern (`CASES`) and its texts, each
  over the whole text: ``calls`` holds ``[text, answer, replaced]``.
  Greedy and lazy ``*``, ``+`` and ``{m,n}`` over captures, nested repeats
  with captures at two depths, alternation inside the repeated group,
  named and numbered groups, and h11's ``chunk_header_re``
  (``h11/_abnf.py``, compiled from bytes) over valid and invalid chunk
  lines.
- ``caprep.refuse``: patterns still refused (`REFUSED`), each with the
  name of its refusal (`gen_pyre_api._refusal_name`): a capture under a
  nullable loop stays ``NullableLoop``, a capture in a lookaround inside a
  repeat ``CaptureInLookaround``.
- ``caprep.sweep``: ``PATTERNS`` patterns drawn by `_draw` from a
  SplitMix64 seeded with ``SEED``, each followed by ``TEXTS`` texts of
  ``abc`` drawn from the same stream (length ``next % 10``, each code
  point ``next % 3``). A pattern the engine builds (`gen_pyre_api._builds`)
  is asked over the windows ``(0, n)`` and, for ``n > 0``, ``(1, n)``; its
  line is the five answers of each call joined by a space. A pattern it
  does not build adds the one line ``refused``. The row holds the counts
  and the SHA-256 over the lines, each ending in a line feed.

Every text is ASCII and no row holds IGNORECASE or a reversed window, so
no answer follows the Python release or the Unicode data: the file is not
gated.
"""

from __future__ import annotations

import hashlib
import re
from typing import Any

from ._common import jsonl
from .gen_pyre_api import _answer, _builds, _detail, _refusal_name, _replaced
from .gen_pyre_tree import spell

MASK = (1 << 64) - 1
SEED = 0x5EED_CA9_4E9
PATTERNS = 3000
TEXTS = 8
METHODS = ["match", "fullmatch", "search", "finditer", "findall"]

#: Atoms and repeats of the sweep's grammar, drawn by index.
ATOMS = ["a", "b", "c", "a", "b", ".", "[ab]", "x"]
QUANTS = ["*", "+", "?", "{2}", "{1,3}", "{0,2}", "{2,}", "{1,20}", "{3,4}"]

#: h11's ``chunk_header`` (``h11/_abnf.py`` 112-132): ``chunk_size`` is
#: ``({hexdig}){{1,20}}`` with ``hexdig`` ``[0-9A-Fa-f]``, ``chunk_ext``
#: ``;.*`` and ``OWS`` ``[ \\t]*``. Written out, so the generator needs
#: no h11.
H11_CHUNK_HEADER = rb"(?P<chunk_size>([0-9A-Fa-f]){1,20})(?P<chunk_ext>;.*)?[ \t]*\r\n"

BASIC = ["", "a", "ab", "ba", "aab", "abab", "abcab", "bbaac"]

#: (pattern, texts): the texts are `BASIC` when none are named.
CASES: list[tuple[str | bytes, list[str]]] = [
    # Greedy and lazy over one captured unit.
    ("(a)*", BASIC),
    ("(a)*?", BASIC),
    ("(a)+", BASIC),
    ("(a)+?", BASIC),
    ("(a)*?b", BASIC),
    ("(a){2}", BASIC),
    ("(a){1,3}", ["aaaaa", "aab", "b"]),
    ("(a){1,3}?", ["aaaaa", "aab"]),
    ("(a){2,}", ["aaaaa", "aab", "ab"]),
    ("(a){0,2}?b", ["aab", "aaab", "b"]),
    ("(x){1,20}", ["x" * 19, "x" * 20, "x" * 21, "yx"]),
    ("(x){1,20}?y", ["x" * 20 + "y", "x" * 21 + "y"]),
    ("(.)*", ["abc", ""]),
    ("(.)+?c", ["abc", "abcbc"]),
    # Alternation inside the repeated group.
    ("(a|b)*", BASIC),
    ("(a|b)*?c", BASIC),
    ("(a|bc)+", ["abca", "bcbc", "abcb"]),
    ("(?:(a)|b)*", BASIC),
    ("(?:(a)|(b))*", BASIC),
    ("(?:(a)|b)*?c", BASIC),
    ("(?:(a)|(b))+?c", ["abc", "bac", "c"]),
    ("(?:(a)b|(a)c)*", ["abac", "acab", "abad"]),
    ("(?:(a)|ab)*c", ["abc", "aabc", "abac"]),
    ("(?:a(b)|ab)*c", ["abc", "ababc", "abab"]),
    ("(?:(a)x|a)*a", ["axa", "aaxa", "axaa"]),
    # An iteration a backtrack undoes gives its marks back.
    ("(?:(a)b)*a", ["aba", "ababa", "abab"]),
    ("(?:(a)(b)?)+", ["aab", "aba", "abab"]),
    ("(?:(a)(b)?)+b", ["aab", "abab", "abb"]),
    ("(?:(a)|b)+?(?:(c)|a)", ["abc", "aba", "bbac"]),
    # Groups around the repeat and the group closed last.
    ("((a)|b)+", BASIC),
    ("((a)b)*", ["abab", "aba", "ab"]),
    ("((?:(a)|b)*)c", BASIC),
    ("((?:(a)|b)*?)c", BASIC),
    # Nested repeats with captures at two depths.
    ("((a)+)*", ["aaa", "aab", ""]),
    ("((a)*b)*", ["abaab", "bab", "aab"]),
    ("(?:(?:(a)|b)c)*", ["acbc", "bcac", "acbd"]),
    ("((a){2}){2}", ["aaaa", "aaaaa", "aaa"]),
    ("((ab)*c)+", ["abcc", "ababcabc", "cab"]),
    ("(?:(a)*?b)+", ["abaab", "bb", "aab"]),
    ("((a)|(b)c)+?d", ["abcd", "bcad", "ad"]),
    ("((a|b)(c)?){2,3}", ["acbac", "abab", "aca"]),
    # Named and numbered groups.
    ("(?P<x>a)+", ["aa", "b"]),
    ("(?P<x>a|b)*(?P<y>c)", ["abc", "c", "ab"]),
    ("(?:(?P<x>a)|(?P<y>b))+", ["ab", "ba", "aab"]),
    ("(?P<x>(?P<y>a)|b)+", ["ab", "ba"]),
    # Anchors and lines.
    ("^(a|b)*$", BASIC),
    ("(?m)^(a)+$", ["aa\nb", "b\naa\n"]),
    # Bytes.
    (b"(a)+", ["aa", "baab"]),
    (
        H11_CHUNK_HEADER,
        [
            "0\r\n",
            "1a\r\n",
            "FFFF;ext=1\r\n",
            "a \t\r\n",
            "0123456789abcdefABCD\r\n",
            "0123456789abcdefABCDE\r\n",
            "x\r\n",
            "\r\n",
            "1a\n",
            "1;\r\n1\r\n",
            "12 ;x\r\n",
        ],
    ),
]

#: Patterns that stay refused, by the name of the refusal.
REFUSED: list[str] = [
    "(?:(a)?)+",
    "(?:(a)|)*",
    "((a)*)*",
    "(?:b(?=(a)))+",
    "(?:(?<=(a))b)*",
    "((a)*b~B)+",
]


class SplitMix64:
    def __init__(self, seed: int) -> None:
        self.state = seed & MASK

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)


def _draw(rng: SplitMix64) -> str:
    """One pattern of the sweep's grammar: an alternation of one (three
    times in five) or two or three sequences, each of one to three items,
    each item an atom (``ATOMS``, always at depth 3, else nine times in
    twenty), a group (six in twenty), a named group ``n<k>`` (two in
    twenty, ``k`` counting from 1 in the pattern) or a plain group, each
    followed by a repeat (twelve times in twenty: ``QUANTS``, lazy one
    time in three)."""
    named = [0]

    def alt(depth: int) -> str:
        n = 1 if rng.next() % 5 < 3 else 2 + rng.next() % 2
        return "|".join(seq(depth) for _ in range(n))

    def seq(depth: int) -> str:
        return "".join(atom(depth) + quant() for _ in range(1 + rng.next() % 3))

    def atom(depth: int) -> str:
        r = rng.next() % 20
        if depth >= 3 or r < 9:
            return ATOMS[rng.next() % len(ATOMS)]
        if r < 15:
            return "(" + alt(depth + 1) + ")"
        if r < 17:
            named[0] += 1
            return f"(?P<n{named[0]}>" + alt(depth + 1) + ")"
        return "(?:" + alt(depth + 1) + ")"

    def quant() -> str:
        if rng.next() % 20 < 8:
            return ""
        q = QUANTS[rng.next() % len(QUANTS)]
        if rng.next() % 3 == 0:
            q += "?"
        return q

    return alt(0)


def _text(rng: SplitMix64) -> str:
    n = rng.next() % 10
    return "".join("abc"[rng.next() % 3] for _ in range(n))


def _five(compiled: re.Pattern[Any], text: Any, pos: int, endpos: int) -> str:
    return " ".join(_answer(compiled, m, text, pos, endpos, _detail) for m in METHODS)


def _case(pattern: str | bytes, texts: list[str]) -> dict[str, Any]:
    is_bytes = isinstance(pattern, bytes)
    assert _builds(pattern, 0), pattern
    compiled = re.compile(pattern)
    source = pattern.decode("latin-1") if isinstance(pattern, bytes) else pattern
    calls = []
    for t in texts:
        text: Any = t.encode("latin-1") if is_bytes else t
        replaced = " ".join(
            _replaced(compiled, method, None, text, 0)
            for method in ("split", "subn_fn")
        )
        calls.append([t, _five(compiled, text, 0, len(text)), replaced])
    return {
        "part": "caprep.case",
        "pattern": spell(source),
        "bytes": is_bytes,
        "groups": compiled.groups,
        "calls": calls,
    }


def _refuse(pattern: str) -> dict[str, Any]:
    text = pattern.replace("~", "\\")
    name = _refusal_name(text, 0)
    assert name is not None, pattern
    return {
        "part": "caprep.refuse",
        "pattern": pattern,
        "bytes": False,
        "refused": name,
    }


def _sweep() -> dict[str, Any]:
    rng = SplitMix64(SEED)
    digest = hashlib.sha256()
    built = refused = calls = 0
    for _ in range(PATTERNS):
        pattern = _draw(rng)
        texts = [_text(rng) for _ in range(TEXTS)]
        if not _builds(pattern, 0):
            refused += 1
            digest.update(b"refused\n")
            continue
        built += 1
        compiled = re.compile(pattern)
        for text in texts:
            n = len(text)
            for pos in (0, 1) if n else (0,):
                calls += 1
                digest.update((_five(compiled, text, pos, n) + "\n").encode("ascii"))
    return {
        "part": "caprep.sweep",
        "seed": SEED,
        "patterns": PATTERNS,
        "texts": TEXTS,
        "built": built,
        "refused": refused,
        "calls": calls,
        "sha256": digest.hexdigest(),
    }


def rows() -> list[dict[str, Any]]:
    out = [_case(pattern, texts) for pattern, texts in CASES]
    out += [_refuse(pattern) for pattern in REFUSED]
    out.append(_sweep())
    return out


def generate() -> dict[str, bytes]:
    body = rows()
    head = {"part": "header", "fixture": "pyre_caprep", "rows": len(body)}
    return {"pyre_caprep.jsonl": jsonl([head, *body])}
