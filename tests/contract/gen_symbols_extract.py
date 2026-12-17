"""Fixtures: `symbols.extract_symbol_citations` and
`check_symbol_citations` over a body (``symbols_extract.jsonl``,
``symbols_extract_unicode.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/symbols/extract.rs``. Rows, by
``k``:

- ``pat``: one of the module's two patterns, ``id`` its name, ``p`` its
  text and ``f`` its flags as `re` reports them;
- ``x``: ``b`` a body and ``c`` what `extract_symbol_citations` answers
  of it, each pair ``[symbol, module]``. A body is a text, a list of
  code points where it holds a lone surrogate, or ``{"pre", "rep", "n",
  "post"}`` for ``pre``, ``rep`` repeated ``n`` times, then ``post``;
- ``chk``: a tree as `gen_symbols` writes one (``f``, ``w``, ``n``), ``b``
  the body given to `check_symbol_citations`, ``a`` where it is given an
  anchor (``[root, rule]`` of a `ClaimAnchor`, its root spelled as ``w``),
  and ``r`` the report's `to_dict()`.

Gates. ``symbols_extract.jsonl`` holds ASCII bodies only: `\\w`, `\\s`,
`\\b` and the case fold answer alike there under every release.
``symbols_extract_unicode.jsonl`` holds the bodies past ASCII, which
read `re`'s Unicode classes and its fold, and is gated on the Unicode
data version.
"""

from __future__ import annotations

import os
import shutil
import tempfile
from pathlib import Path
from typing import Any

from bettermemory import symbols
from bettermemory.verify_anchoring import ClaimAnchor

from ._common import jsonl
from .gen_symbols import _make, _names, _root, _s

CAP = symbols._MAX_BODY_SCAN_CHARS
BACK = symbols._SUPPRESSION_LOOKBACK
C = "`foo` in `pkg/a.py`"


def _body(spec: Any) -> str:
    if isinstance(spec, str):
        return spec
    return str(spec.get("pre", "") + spec["rep"] * spec["n"] + spec.get("post", ""))


def _spell(spec: Any) -> Any:
    return _s(spec) if isinstance(spec, str) else spec


def _long(n: int) -> str:
    """An identifier of `n` letters."""
    return "v" * n


def _plain() -> list[Any]:
    fill = "q" * (BACK - 1)
    out: list[Any] = [
        "",
        "no citation here",
        C,
        "see " + C + " for it",
        "``foo`` in ``pkg/a.py``",
        "``foo` in `pkg/a.py``",
        "```foo``` in ```a.py```",
        "`foo()` in `a.py`",
        "`foo(x)` in `a.py`",
        "`foo()()` in `a.py`",
        "`a.b` in `a.py`",
        "`a.b.c.d` in `a.py`",
        "`a.b.c.d.e` in `a.py`",
        "`a.b.c.d()` in `a.py`",
        "`a..b` in `a.py`",
        "`.a` in `a.py`",
        "`a.` in `a.py`",
        "`1a` in `a.py`",
        "`_a1` in `a.py`",
        "`a-b` in `a.py`",
        "` foo` in `a.py`",
        "**`foo`** in `a.py`",
        "`foo`* in `a.py`",
        "`foo`*** in `a.py`",
        "`foo`**lives in `a.py`",
        "`foo` lives in `a.py`",
        "`foo` is defined in `a.py`",
        "`foo` is defined right in `a.py`",
        "`foo`, defined in `a.py`",
        "`foo` defined, in `a.py`",
        "`foo` re-exported in `a.py`",
        "`foo` -x in `a.py`",
        "`foo` a in `a.py`",
        "`foo` ab in `a.py`",
        "`foo` " + "a" * 15 + " in `a.py`",
        "`foo` " + "a" * 16 + " in `a.py`",
        "`foo` x1 in `a.py`",
        "`foo`  defined in `a.py`",
        "`foo` defined  in `a.py`",
        "`foo`\tin\n`a.py`",
        "`foo`\x0bin\x0c`a.py`",
        "`foo`\x1cin\x1f`a.py`",
        "`foo`\x00in `a.py`",
        "`foo`in `a.py`",
        "`foo` in`a.py`",
        "`foo` IN `a.py`",
        "`foo` in in `a.py`",
        "`foo` in in in `a.py`",
        "`foo` in in in in `a.py`",
        "`foo` in `x.py`",
        "`foo` in `.py`",
        "`foo` in `..py`",
        "`foo` in `./a.py`",
        "`foo` in `../a.py`",
        "`foo` in `/abs/a.py`",
        "`foo` in `-a.py`",
        "`foo` in `a b.py`",
        "`foo` in `a.pyc`",
        "`foo` in `a.py.py`",
        "`foo` in `a.PY`",
        "`foo` in `a.py `",
        "`foo` in `pkg\\a.py`",
        "`foo` in `9_.-/x.py`",
        "`foo` in a.py",
        "foo in `a.py`",
        "`foo` in `a.md`",
        # The length bounds: a module of 256 is kept, 257 to 259 match
        # and are dropped, 260 does not match.
        *("`foo` in `" + "m" * (n - 3) + ".py`" for n in (255, 256, 257, 259, 260)),
        *(
            "`" + ".".join([_long(24)] * 3 + [_long(n)]) + "` in `a.py`"
            for n in (21, 22, 23)
        ),
        "`" + _long(96) + "` in `a.py`",
        "`" + _long(97) + "` in `a.py`",
        # A first token that is a file name is no symbol.
        *(f"`mod.{s}` in `a.py`" for s in sorted(symbols._FILE_SUFFIXES)),
        *(f"`{s}` in `a.py`" for s in ("py", "sh", "md", "pyx", "PY", "Py")),
        "`a.py.x` in `a.py`",
        "`a.PY` in `a.py`",
        "`a.b.json` in `a.py`",
        "`json.loads` in `a.py`",
        # The suppressing prose, before the citation, inside it and in
        # the module's own path.
        *(
            f"{w} " + C
            for w in (
                "lived",
                "moved",
                "used to",
                "used  to",
                "used",
                "previously",
                "formerly",
                "no longer",
                "was",
                "were",
                "removed",
                "dropped",
                "renamed",
                "once",
                "before",
                "pre-3",
                "pre-",
                "pre",
                "until",
                "old",
                "former",
                "not",
                "never",
                "no",
                "nowhere",
                "isn't",
                "wasn't",
                "doesn't",
                "didn't",
                "instead of",
                "instead",
                "rather than",
                "would be",
                "should be",
                "will be",
                "planned",
                "proposed",
                "such as",
                "for example",
                "for instance",
                "like",
                "say",
                "imagine",
                "suppose",
                "e.g.",
                "eg",
                "e.g",
                "i.e.",
                "ie",
                "WAS",
                "Not",
                "E.G.",
                "wasnt",
                "notable",
                "snot",
                "is",
                "now",
                "know",
                "olden",
                "likes",
                "said",
                "die",
                "leg",
            )
        ),
        "`foo` was in `a.py`",
        "`foo` is not in `a.py`",
        "`foo` now in `a.py`",
        "`foo` in `old/a.py`",
        "`foo` in `olden/a.py`",
        "`foo` in `no.py`",
        "`foo` in `not_x.py`",
        "`foo` in `pkg/like.py`",
        "`foo` in `pkg/a.py` no",
        "`like` in `a.py`",
        "`not_x` in `a.py`",
        "`no.x` in `a.py`",
        "`x.say()` in `a.py`",
        "`was`  x `foo` in `a.py`",
        # The window: the 60 code points before the match, cut as a text
        # of its own, so a word bisected at its start is read from there.
        "was " + fill + C,
        "was " + fill + "q" + C,
        "was" + fill + "q" + C,
        "xno " + "q" * (BACK - 3) + C,
        "xno " + "q" * (BACK - 2) + C,
        "xno " + "q" * (BACK - 4) + C,
        "was. " + "q " * 40 + C,
        C + " was",
        # Several citations: each pair once, in order, at most eight.
        C + " and " + C,
        "`foo` in `a.py` and `foo` in `b.py` and `bar` in `a.py`",
        "`b` in `a.py`; `a` in `a.py`; `b` in `a.py`",
        " ".join(f"`s{i}` in `a.py`;" for i in range(8)),
        " ".join(f"`s{i}` in `a.py`;" for i in range(9)),
        " ".join(f"`s{i % 3}` in `a.py`;" for i in range(12)),
        " ".join(
            (f"`s{i}` in `a.py`;" if i % 2 else f"never `t{i}` in `a.py`; " + "q " * 40)
            for i in range(20)
        ),
        "`a` in `b.py` in `c.py`",
        "`a` in `b.py``c` in `d.py`",
        "`a` in `b.py`` in `c.py`",
        "`a` in `b.py` then `b.py` in `c.py`",
        "`a` `b` in `c.py`",
        "`a` in `b` in `c.py`",
        "`a`\n`b` in\n\n`c.py`\n",
    ]
    # The scan's cap: a citation that ends at it is read, one cut by it
    # or past it is not.
    for over in (0, 1, 2, len(C), -1):
        n = CAP - len(C) + over
        out.append({"rep": "q", "n": n, "post": C})
    out.append({"rep": "q ", "n": CAP // 2, "post": C})
    out.append({"pre": C + " ", "rep": "q ", "n": CAP // 2, "post": "`bar` in `a.py`"})
    # Cut inside the module's path, what is left still a citation.
    cut = "`foo` in `a.py`"
    out.append({"rep": "q", "n": CAP - len(cut), "post": cut + "`"})
    out.append({"rep": "q", "n": CAP - len(cut) - 1, "post": "`foo` in `a.py``b.py`"})
    return out


def _unicode() -> list[Any]:
    return [
        "`foo` in `pkg/m\u00f3dulo.py`",
        "`foo` in `pkg/\u0967\u0968.py`",
        "`foo` in `\u00e9.py`",
        "`foo` in `a\u00b7b.py`",
        "`foo` in `a\u0301.py`",
        "`foo` in `a\u200b.py`",
        "`foo` in `\U00010400x.py`",
        "`foo` in `x\U00010400.py`",
        "`f\u00f3o` in `a.py`",
        "`foo\u00b2` in `a.py`",
        "\uff40foo\uff40 in `a.py`",
        *(
            f"`foo`{s}in{s}`a.py`"
            for s in (
                "\u00a0",
                "\u2003",
                "\u3000",
                "\u0085",
                "\u2028",
                "\u200b",
                "\ufeff",
            )
        ),
        "`foo` \u00e9t\u00e9 in `a.py`",
        "`foo` \uff49\uff4e `a.py`",
        # The fold of the suppressing prose.
        "wa\u017f " + C,
        "li\u212ae " + C,
        "\u017fay " + C,
        "\u0130.e. " + C,
        "n\u00f6t " + C,
        "NO\u0301 " + C,
        "\uff4e\uff4f " + C,
        # A word boundary beside a letter past ASCII.
        "\u00e9no " + C,
        "\u00e9 no " + C,
        "no\u00e9 " + C,
        "no\u0301 " + C,
        "\u4e2dno " + C,
        "\u0663no " + C,
        "no\u2019t " + C,
        "isn\u2019t " + C,
        "pre-\u00e9 " + C,
        "pre-\u0301 " + C,
        # The window counts code points.
        "was " + "\U0001f600" * (BACK - 1) + C,
        "was " + "\U0001f600" * BACK + C,
        "xno " + "\u00e9" * (BACK - 3) + C,
        "\ud800 " + C,
        "was \udfff " + C,
        "`foo` in `a\ud800.py`",
        "`foo\udc80` in `a.py`",
        C + " \u00e9 `bar` in `b.py` \u2014 `foo` in `pkg/a.py`",
        {"rep": "\u00e9", "n": CAP - len(C), "post": C},
        {"rep": "\U0001f600", "n": CAP - len(C) + 1, "post": C},
    ]


TREE = {
    "pkg/a.py": "class Store:\n    def mark(self):\n        pass\ndef top():\n    pass\n",
    "pkg/b.py": "VALUE = 2\n",
}

GONE = "`top` in `pkg/a.py` and `gone` in `pkg/a.py`"

CHECKS: list[dict[str, Any]] = [
    {
        "b": "`top` in `pkg/a.py`, `mark` in `pkg/a.py`, `gone` in `pkg/a.py` "
        "and `VALUE` lives in `pkg/b.py`; `x` in `pkg/none.py`; `y` in `b.py`.",
        "w": "@",
    },
    {"b": "`gone` was in `pkg/a.py`, never `top` in `pkg/a.py`.", "w": "@"},
    {
        "b": "`gone` was in `pkg/a.py`; and long after that `VALUE()` in `pkg/b.py`",
        "w": "@",
    },
    {"b": "", "w": "@"},
    {"b": "`top` in `pkg/a.py`"},
    {"b": "`gone` in `pkg/a.py`", "w": "@/missing"},
    {"b": "`Store.mark` in `pkg/a.py` and `Store.gone` in `pkg/a.py`", "w": "@/."},
    # Under an anchor: its root alone is read, and a name bound nowhere
    # is missing only where the anchor convicts.
    {"b": GONE, "a": ["@", "home_checkout"]},
    {"b": GONE, "a": ["@", "checkout"]},
    {"b": GONE, "a": ["@", "absolute"]},
    {"b": GONE, "a": ["@", "caller_checkout_same_project"]},
    {"b": GONE, "a": ["@", "unanchored"]},
    {"b": GONE, "w": "@/missing", "a": ["@", "home_checkout"]},
    {"b": GONE, "w": "@", "a": [None, "home_checkout"]},
    {"b": GONE, "w": "@", "a": ["@/missing", "home_checkout"]},
    {"b": GONE, "w": "@", "a": ["pkg/..", "unanchored"]},
    {"b": "was " + GONE, "a": ["@", "home_checkout"]},
]


def _pattern(name: str) -> dict[str, Any]:
    pattern = getattr(symbols, name)
    return {"k": "pat", "id": name, "p": pattern.pattern, "f": pattern.flags}


def _extract(spec: Any) -> dict[str, Any]:
    pairs = symbols.extract_symbol_citations(_body(spec))
    return {"k": "x", "b": _spell(spec), "c": [[_s(s), _s(m)] for s, m in pairs]}


def _check(case: dict[str, Any], here: Path) -> dict[str, Any]:
    tree = {"f": TREE}
    _make(tree, here)
    saved = os.getcwd()
    os.chdir(here)
    try:
        real = os.getcwd()
        anchor = None
        if "a" in case:
            root, rule = case["a"]
            anchor = ClaimAnchor(root=_root(root, real), rule=rule)
        report = symbols.check_symbol_citations(
            case["b"], worktree_root=_root(case.get("w"), real), anchor=anchor
        )
    finally:
        os.chdir(saved)
    return {
        "k": "chk",
        **case,
        "f": TREE,
        "n": {rel: _names(here / rel) for rel in TREE},
        "r": {k: [_s(t) for t in v] for k, v in report.to_dict().items()},
    }


def _checks() -> list[dict[str, Any]]:
    base = Path(os.path.realpath(tempfile.mkdtemp(prefix="bm-symbols-extract-")))
    out = []
    try:
        for i, case in enumerate(CHECKS):
            here = base / str(i)
            here.mkdir()
            out.append(_check(case, here))
    finally:
        shutil.rmtree(base)
    return out


def generate() -> dict[str, bytes]:
    bodies = _plain()
    assert all(_body(b).isascii() for b in bodies)
    rows = [
        _pattern("_SYMBOL_IN_MODULE"),
        _pattern("_SUPPRESSING_PROSE"),
        *(_extract(b) for b in bodies),
        *_checks(),
    ]
    header = {"fixture": "symbols_extract", "cases": len(rows)}
    return {"symbols_extract.jsonl": jsonl([header, *rows])}


def generate_unicode() -> dict[str, bytes]:
    bodies = _unicode()
    assert not any(_body(b).isascii() for b in bodies)
    rows = [_extract(b) for b in bodies]
    header = {"fixture": "symbols_extract_unicode", "cases": len(rows)}
    return {"symbols_extract_unicode.jsonl": jsonl([header, *rows])}
