"""Fixtures of the `match` statement and its patterns
(`pysyntax::module_expr::matching`, native/README.md, "The match statement
and its patterns").

The reference is ``ast.parse(source)`` of CPython 3.13.13, as
``claims.check_claim`` (``claims.py`` 672) and ``symbols`` (``symbols.py``
444) call it, over modules of statements in blocks (`parse_module_blocks`):
`match` with its subject, its `case` blocks, their guards and every
pattern form. The file is gated on the Python release: under any other
interpreter the generator declines and writes the header alone, naming
the interpreter.

A case row holds what a `gen_pysyntax_definition` row holds (``t``,
``parse``, ``want``, and for an accepted source ``all``, ``top``, ``ids``,
``shape`` and ``marks``), where ``marks`` places each pattern too: each
statement, handler, ``arg``, ``keyword`` and pattern in the shape's
preorder with its class, its identifier (a definition's or a handler's
name, an arg's or a keyword's, the name a ``MatchAs`` or ``MatchStar``
captures) and its span, ``line:column-line:column`` with columns in code
points of the line (`_marks`). No row is a depth row: under pysyntax's
narrowed scope the parser's stack limits are not compared, and no tree is
deep enough for a host's ``ast2obj`` to convert it otherwise.

A sweep row pins by count and SHA-256 the answers to 4,000 modules drawn by
a fixed LCG from `match` templates (`sweep_cases`), one in three with a
token inserted, a character deleted or a line's indentation deepened or
shallowed (``E`` and the class ``ast.parse`` raises when refused, a
subclass of SyntaxError as SyntaxError where the tokenizer refuses; ``D``
declined; else the names, ids, shape and marks joined by ``|``).
"""

from __future__ import annotations

import ast
import hashlib
import warnings
from typing import Any

from ._common import jsonl
from .gen_pysyntax import _spelled
from .gen_pysyntax_compound import _answer, _tokenizer_refuses
from .gen_pysyntax_definition import _TYPE_PARAM
from .gen_pysyntax_expr import _parse, _running, _shape
from .gen_pysyntax_stmt import _ids, _Lcg, _names, _windows_differs

#: The interpreter whose answers the file holds.
REPRODUCES = "3.13.13"

_NONE = "\uff2e\uff4f\uff4e\uff45"
#: The nodes `_marks` places.
_MARKED = (
    ast.stmt,
    ast.excepthandler,
    ast.arg,
    ast.keyword,
    ast.pattern,
    _TYPE_PARAM,
)


def _marks(tree: ast.AST, text: str) -> str:
    """Each statement, handler, arg, keyword and pattern in preorder: its
    class, its identifier and its span, columns in code points of the
    translated line (``col_offset`` counts UTF-8 bytes)."""
    lines = text.replace("\r\n", "\n").replace("\r", "\n").split("\n")

    def at(line: int, col: int) -> str:
        return f"{line}:{len(lines[line - 1].encode()[:col].decode())}"

    out: list[str] = []
    stack: list[ast.AST] = [tree]
    while stack:
        x = stack.pop()
        if isinstance(x, _MARKED):
            name = getattr(x, "arg", None) or getattr(x, "name", None)
            ident = name if isinstance(name, str) else ""
            start = at(x.lineno, x.col_offset)
            end = at(x.end_lineno, x.end_col_offset)  # type: ignore[arg-type]
            out.append(f"{type(x).__name__} {ident} {start}-{end}")
        stack.extend(reversed(list(ast.iter_child_nodes(x))))
    return ";".join(out)


def _line(text: str) -> str:
    want, parse, tree = _answer(text)
    if want == "E":
        if _tokenizer_refuses(text) and parse in ("IndentationError", "TabError"):
            return "E SyntaxError"
        return f"E {parse}"
    if tree is None:
        return want
    names = [",".join(n) for n in _names(tree)]
    return "|".join([*names, _ids(tree), _shape(tree), _marks(tree, text)])


def _row(text: str) -> dict[str, Any]:
    want, parse, tree = _answer(text)
    row: dict[str, Any] = {"t": _spelled(text), "parse": parse}
    if want == "D":
        row["want"] = "D"
    if tree is not None:
        assert not _windows_differs(tree), text[:80]
        shape = _shape(tree)
        row["all"], row["top"] = _names(tree)
        row["ids"] = _ids(tree)
        row["shape"] = (
            shape
            if len(shape) <= 300
            else {"n": len(shape), "h": hashlib.sha256(shape.encode()).hexdigest()}
        )
        row["marks"] = _marks(tree, text)
    return row


def _case(pattern: str) -> str:
    return f"match x:\n    case {pattern}: pass\n"


#: The statement: its subject, its block of cases, each case's block on
#: its head's line or indented, and what the block refuses.
_STATEMENTS = [
    "match x:\n    case 1: pass\n", "match x:\n    case 1:\n        pass\n",
    "match x:\n    case 1: pass\n    case 2: pass\n",
    "match x:\n    case 1:\n        a = 1\n    case _:\n        b = 2\n        c = 3\n",
    "match x:\n  case 1: a; b;\n  case 2:\n   c\n", "match x: \n    case 1: pass\n",
    "match x:  # c\n    # d\n    case 1:  # e\n        pass\n\n    case 2: pass\n",
    "match x, y:\n    case 1: pass\n", "match x, *y:\n    case 1: pass\n",
    "match *x, y:\n    case 1: pass\n", "match *x,:\n    case 1: pass\n",
    "match x,:\n    case 1: pass\n",
    "match *x:\n    case 1: pass\n", "match (x):\n    case 1: pass\n",
    "match (x, y):\n    case 1: pass\n",
    "match [x]:\n    case 1: pass\n", "match -x:\n    case 1: pass\n",
    "match not x:\n    case 1: pass\n", "match lambda: x:\n    case 1: pass\n",
    "match x if y else z:\n    case 1: pass\n", "match (yield):\n    case 1: pass\n",
    "match yield:\n    case 1: pass\n", "match await x:\n    case 1: pass\n",
    "match a := 1:\n    case 1: pass\n", "match (a := 1):\n    case 1: pass\n",
    "match a, b := 1:\n    case 1: pass\n", "match x.y:\n    case 1: pass\n",
    "match f(x):\n    case 1: pass\n",
    "match {x: 1}:\n    case 1: pass\n", "match f'{x}':\n    case 1: pass\n",
    "match x, y,:\n    case 1: pass\n", "match x y:\n    case 1: pass\n",
    "match :\n    case 1: pass\n",
    "match x:: pass\n", "match x: case 1: pass\n", "match x: case 1:\n", "match x: pass\n",
    "match x:", "match x:\n", "match x:\npass\n", "match x:\n\n# c\n", "match x:\n    pass\n",
    "match x:\n    x = 1\n", "match x:\n    case 1: pass\n    x = 1\n",
    "match x:\n    case 1: pass\n        case 2: pass\n", "match x:\n    case 1: pass\nx = 1\n",
    "match x:\n    case 1:\n    pass\n", "match x:\n    case 1\n", "match x:\n    case 1:\n",
    "match x:\n    case:\n        pass\n", "match x:\n    case 1 pass\n",
    "match x:\n    case 1:: pass\n",
    "match x:\n    if y: pass\n", "match x:\n    match y:\n        case 1: pass\n",
    "match x:\n    case 1: pass\n    else: pass\n", "match x:\n    case 1: pass\nelse: pass\n",
    "match x:\n    case 1: pass\n  case 2: pass\n",
    "match x:\n        case 1: pass\n    case 2: pass\n",
    "match x:\n    case 1: pass\n    case 2:\n", "match x:\n    case 1:\n        pass\n    y\n",
    "match x:\n    case 1:\n        pass\n            y\n", "match x:\n    case = 1\n",
    "match x:\n    case(1): pass\n", "match x:\n    case[1]: pass\n",
    "match x:\n    case.y: pass\n",
    "match x:\n    @d\n    def f(): pass\n",
    "match x:\n    case 1: pass\n    @d\n    def f(): pass\n",
    # Inside definitions, `try`, loops and branches, and inside a case.
    "match x:\n    case 1:\n        match y:\n            case 2: pass\n",
    "match x:\n    case 1:\n        match y:\n            case 2: pass\n    case 3: pass\n",
    "def f():\n    match x:\n        case 1: return 2\n",
    "class C:\n    match x:\n        case 1: y = 2\n",
    "try:\n    match x:\n        case 1: pass\nexcept: pass\n",
    "try: pass\nexcept:\n    match x:\n        case 1: pass\n",
    "if a:\n    pass\nelif b:\n    match x:\n        case 1: pass\nelse:\n    match y:\n        case 2: pass\n",
    "for a in b:\n    match a:\n        case 1: break\n        case _: continue\n",
    "while a:\n    match a:\n        case 1: pass\nelse:\n    pass\n",
    "async def f():\n    match await x:\n        case 1: pass\n",
    "if x: match y:", "def f(): match x:", "match x:\n    case 1: match y:\n",
    "match x:\n    case 1:\n        if y:\n            pass\n        else:\n            z\n",
    "match x:\n    case 1:\n        def f(a, b=1): pass\n        class D: pass\n",
    "match x:\n    case 1:\n        try:\n            pass\n        except E as e:\n            pass\n",
    "match x:\n    case 1:\n        type X = int\n", "match x:\n    case 1: type X = int\n",
    "match x:\n    case 1:\n        def f[T](): pass\n",
    # `match` and `case` as plain names around and inside a match.
    "match = 1\nmatch x:\n    case match: pass\n", "case = 1\nmatch case:\n    case case: pass\n",
    "match match:\n    case case:\n        case = match\n        match = case\n",
    "match(x)\nmatch y:\n    case 1: pass\n", "match.x = 1\nmatch x.match:\n    case 1: pass\n",
    "match x:\n    case 1:\n        match = 2\n        case = 3\n        match(x)\n",
    "match x:\n    case match.case: pass\n", "match x:\n    case case(match=1): pass\n",
    # A line before that the second pass refuses, then a block it misses.
    "match(x)\nmatch y:\n", "match(*a)\nmatch y:\n    case 1:\n", "match.x\nmatch y:\n",
    "match -x\nmatch y:\n    case 1: pass\n        z\n", "match = 1\nmatch y:\n    case 1:\n",
    # Lines and columns.
    "match x:\r\n    case 1:\r\n        pass\r\n", "match x:\r    case 1: pass\r",
    "match x:\n\tcase 1:\n\t\tpass\n", "match x:\n \tcase 1: pass\n",
    "match \\\n x:\n    case \\\n 1: pass\n", "match x:\n    case [1,\n          2]: pass\n",
    "match x:\n    case (\n        a\n        | b\n    ): pass\n",
    "match x:\n    case {\n        'k': v,\n        **r,\n    }: pass\n",
    "match x:\n    case C(\n        a,\n        b=c,\n    ): pass\n",
    "match \u00e9:\n    case '\u00e9' | \uff58 as \u00e9\u00e9: pass\n",
    "match x:\n    case \u00e9.\u00e8(\u00ea=\u00eb) if \u00ec: pass\n",
    "\ufeffmatch x:\n    case 1: pass\n", "match x:\n    case 1: pass\n\x0c\ny = 2\n",
    "match x:\n    case [a, b]:\n        c = a\n    case {'k': v}:\n        def f(p): pass\n",
]  # fmt: skip

#: Every pattern form and its near misses, one case each.
_PATTERNS = [
    # Literals: numbers, signed and complex, strings, bytes, f-strings.
    "1", "-1", "1.5", "-1.5", "1j", "-1j", "1 + 2j", "1 - 2j", "-1 + 2j", "-1.5 - 2.5j", "0x10",
    "- 1", "-\n1", "'s'", "'a' 'b'", "b'x'", "b'x' b'y'", "'a' b'b'", "f'x'",
    "f'{y}'", "f'{(y := 1)}'", "f'{y!r:>{w}}'", "rf'\\{y}'", "'a' f'{b}' 'c'",
    "1 + 2", "1j + 2j", "1 + x", "-x", "+1", "--1", "1 + 2j + 3j", "1 * 2", "1 + -2j", "-1j - 2j",
    "1j - 2", "'a' + 'b'", "'a'.x", "'a'[0]", "'a'(1)", "not 1", "...", "1 if x else 2", "1 2",
    # None, True and False.
    "None", "True", "False", "None | True | False", "[None]", "None as n", "None.x", "True()",
    # Captures and the wildcard.
    "x", "case_", "\uff58", f"{_NONE}", "_", "_ as x", "_ | x", "_.x", "_()", "_ = 1", "x = 1",
    "x as y", "(x as y) as z", "x | y as z", "x as _", "x as y.z", "x as 1", f"x as -{_NONE}",
    f"x as {_NONE}", "x as y as z", "[x as y, z as w]", "x as None", "x as (y)", "x as", "x as y(",
    "a | b | c as d", "(a | b) as c", "a | (b as c)", "a as b | c",
    # Value patterns.
    "x.y", "x.y.z", "x.match", "match.x", f"x.{_NONE}", f"{_NONE}.x", "x.", "x.1",
    "x.y = 1", "x.y.z | a.b",
    # Or-patterns.
    "1 | 2", "1 | 2 | 3", "(1 | 2) | 3", "1 | (2 | 3)", "x | y", "[1 | 2]", "1 |", "| 1",
    "1 | *x", "1 || 2", "'a' | b'b'",
    # Groups and sequences.
    "(x)", "((x))", "(x,)", "(x, y)", "()", "[]", "[x]", "[x,]", "[x, y]", "[*x]", "[*x, y]",
    "[x, *y, z]", "[*_]", "(*x)", "(*x,)", "*x", "*x, y", "x, *y", "*x,", "x,", "x, y,", "x, y",
    "[*x, *y]", "[x, [y, [z]]]", "[(x, y), [z]]", "([x], (y,))", "[x y]", "[x,, y]", "[, x]",
    "(,)", "[*x.y]", "[*x()]", "[*(x)]", "[**x]", "[*1]", f"[*{_NONE}]", "*_, x", "(x) | y",
    "((x) | (y)) as z", "[x] as y, z", "[[[[]]]]", "x, (y)", "x, *y, *z",
    # Mappings.
    "{}", "{1: x}", "{'a': x, 'b': y}", "{a.b: x}", "{a.b.c: x}", "{None: x}", "{True: x}",
    "{-1: x}", "{1 + 2j: x}", "{f'a': x}", "{b'a': x}", "{**rest}", "{1: x, **rest}",
    "{1: x, **rest,}", "{**rest,}", "{**rest, 1: x}", "{**_}", "{a: x}", "{1: x,}", "{1: *x}",
    "{1: x, 1: y}", "{**rest.x}", f"{{**{_NONE}}}", f"{{{_NONE}.x: 1}}", "{(1): x}", "{[1]: x}",
    "{1: x **rest}", "{1 x}", "{1}", "{1: x | y as z}", "{_.x: y}", "{_: y}", "{x.y(): z}",
    "{1: {2: {3: x}}}", "{'k': [a, *b]}", "{**r, **s}", "{1: x, , 2: y}", "{,}", "{1 + 2: x}",
    # Class patterns.
    "C()", "C(x)", "C(x, y)", "C(x=1)", "C(x=1, y=2)", "C(x, y=1)", "C(x=1, y)", "C(x=1, 2)",
    "a.C(x)", "a.b.C()", "C(x,)", "C(x=1,)", "C(*x)", "C(**x)", "C(x=1, x=2)", f"C({_NONE}=1)",
    f"C(x={_NONE})", f"C(x=1, {_NONE})", "C(x.y=1)", "C(1)(2)", "C(x)[0]", "C(x).y", "C(x as y)",
    "C(x | y)", "C([x, y])", "C(D(x))", "C(_=1)", "C(x=_)", "C(x, *y)", "C(,)", "C(x,,)", "C(x y)",
    "C(=1)", "C(x=)", "C(x == 1)", "C(x=1, *y)", "C(a, b, c=d, e=f)", "C(a=b, c=d, e)",
    "_.C()", "C.match(case=1)", "C(x=1, [y])", "match(x)", "case(x)",
    # `_` before `=`: the wildcard after a positional pattern, which no
    # lookahead guards, so the `=` ends every alternative; a keyword's name
    # first or after a keyword.
    "C(1, _=2)", "C(x, _=2)", "C(_, _=2)", "C(x, _=2, k=3)", "[C(y, _=2)]", "C(_=1, _=2)",
    "C(k=1, _=2)", "C(1, k=2, _=3)", "C(1, _, k=2)",
    # Compile-time faults `ast.parse` accepts.
    "x | 1", "[x, x]", "(x | y)", "{1: a, 1: b}", "C(a=1, a=2)", "[*a, *b]", "x | _ | y",
]  # fmt: skip

#: Guards: a walrus binds, a refused guard, `yield` alone and in
#: parentheses, and an open sequence's trailing comma before one.
_GUARDS = [
    "x if x", "x if (y := x)", "x if y := x", "x if a if b else c", "x if", "x if *y",
    "x if yield", "x if (yield)", "x if lambda: y", "x if y, z", "x if not y", "x if y else z",
    f"x if {_NONE}", "x if y if z", "_ if (w := 1) and (v := 2)", "[a, b] if a < b",
    "a, if b", "*a, if (c := b)",
]  # fmt: skip


def _texts() -> list[str]:
    """The statements, then each pattern and guard `ast.parse` refuses in
    a module of its own, then the accepted ones six cases to a module."""
    cases = [*_PATTERNS, *_GUARDS]
    refused = [p for p in cases if _parse(_case(p))[0] != "ok"]
    accepted = [p for p in cases if p not in refused]
    groups = [
        "match x:\n" + "".join(f"    case {p}: pass\n" for p in accepted[i : i + 6])
        for i in range(0, len(accepted), 6)
    ]
    return [*_STATEMENTS, *(_case(p) for p in refused), *groups]


_LEAVES = [
    "x", "_", "1", "-1.5", "1 - 2j", "'s'", "b'b'", "f'{y}'", "None", "a.b", "C()", "*r", "\uff58",
]  # fmt: skip
_FORMS = [
    "$ | $", "$ as z", "[$, $]", "($, $)", "($)", "[$]", "[]", "{1: $}", "{'k': $, **rest}",
    "{a.b: $}", "C($)", "C($, k=$)", "a.C(k=$)", "[$, *s]", "$, $",
]  # fmt: skip
_SUBJECT_TEXTS = ["x", "x, y", "*x, y", "(w := x)", "f(x)", "x.y"]
_GUARD_TEXTS = ["", "", " if g", " if (w := 1)", " if v := 2"]
_SIMPLE = ["pass", "y = 1", "a.b = c", "return", "f(k=1)"]
_EDITS = [
    ":", ",", "|", "*", "**", "(", ")", "[", "]", "{", "}", "=", " as ", " if ", "case ",
    "match ", "_", "\n", "    ", "x", " ",
]  # fmt: skip


def sweep_cases(count: int) -> list[str]:
    """``count`` modules: one or two statements, each a `match` statement
    (a subject from `_SUBJECT_TEXTS`, one to three cases, each a pattern
    from `_LEAVES` and `_FORMS` two deep, a guard from `_GUARD_TEXTS` and a
    block on the head's line or indented, holding a nested `match` one
    level down) or a simple statement. One in twelve has an edit inserted
    (`_EDITS`), one in twelve a character deleted, one in twelve a line
    deepened by four spaces and one in twelve shallowed by four."""
    g = _Lcg(0xBB67_AE85_84CA_A73B)

    def pick(items: list[str]) -> str:
        return items[g.draw() % len(items)]

    def pattern(depth: int) -> str:
        if depth == 0 or g.draw() % 3 == 0:
            return pick(_LEAVES)
        out = []
        for ch in pick(_FORMS):
            out.append(pattern(depth - 1) if ch == "$" else ch)
        return "".join(out)

    def case(depth: int, indent: str) -> list[str]:
        p = pattern(2)
        guard = pick(_GUARD_TEXTS)
        head = f"{indent}case {p}{guard}:"
        if depth == 1 or g.draw() % 3 == 0:
            return [head + " " + pick(_SIMPLE)]
        lines = [head]
        for _ in range(1 + g.draw() % 2):
            lines += statement(depth + 1, indent + "    ")
        return lines

    def statement(depth: int, indent: str) -> list[str]:
        if depth == 2 or g.draw() % 3 == 0:
            return [indent + pick(_SIMPLE)]
        lines = [f"{indent}match {pick(_SUBJECT_TEXTS)}:"]
        for _ in range(1 + g.draw() % 3):
            lines += case(depth, indent + "    ")
        return lines

    out = []
    for _ in range(count):
        lines: list[str] = []
        for _ in range(1 + g.draw() % 2):
            lines += statement(0, "")
        edit = g.draw() % 12
        if edit == 2:
            at = g.draw() % len(lines)
            lines[at] = "    " + lines[at]
        elif edit == 3:
            at = g.draw() % len(lines)
            if lines[at].startswith("    "):
                lines[at] = lines[at][4:]
        body = "\n".join(lines) + "\n"
        if edit == 0:
            at = g.draw() % (len(body) + 1)
            body = body[:at] + pick(_EDITS) + body[at:]
        elif edit == 1:
            at = g.draw() % len(body)
            body = body[:at] + body[at + 1 :]
        out.append(body)
    return out


def generate() -> dict[str, bytes]:
    """``pysyntax_match.jsonl``: rows ``{"t", "parse", ...}`` and the sweep
    ``match_templates``."""
    name = "pysyntax_match.jsonl"
    header: dict[str, Any] = {"fixture": "pysyntax_match", "python": REPRODUCES}
    if _running() != REPRODUCES:
        # Declined: the rows are 3.13.13's alone.
        header["declined"] = _running()
        return {name: jsonl([header])}
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        rows = [_row(t) for t in _texts()]
        answers = [_line(t) for t in sweep_cases(4000)]
        rows.append(
            {
                "sweep": "match_templates",
                "count": len(answers),
                "sha256": hashlib.sha256("\n".join(answers).encode()).hexdigest(),
            }
        )
    header["rows"] = len(rows)
    return {name: jsonl([header, *rows])}
