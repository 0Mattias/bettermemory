"""Fixtures of type parameters and the `type` statement
(`pysyntax::module_expr::typeparams`, native/README.md, "Type parameters
and the type statement").

The reference is ``ast.parse(source)`` of CPython 3.13.13, as
``claims.check_claim`` (``claims.py`` 672) and ``symbols`` (``symbols.py``
444) call it, over modules of statements in blocks (`parse_module_blocks`):
type parameter lists after a `def`, `async def` or `class` name and after
an alias's name (TypeVar with its bound and default, ParamSpec and
TypeVarTuple with their defaults, a starred default on a TypeVarTuple),
and the `type` statement, a soft keyword only where a NAME and `=` or `[`
follow it. Type parameters arrived in 3.12 and their defaults in 3.13, so
the file is gated on the Python release: under any other interpreter the
generator declines and writes the header alone, naming the interpreter.

A case row holds what a `gen_pysyntax_definition` row holds (``t``,
``parse``, and for an accepted source ``all``, ``top``, ``ids``,
``shape`` and ``marks``), ``marks`` placing each type parameter with its
name (`gen_pysyntax_definition._marks`). A refused row holds the class
``ast.parse`` raises and nothing of its message. No row is a depth row:
under pysyntax's narrowed scope the parser's stack limits are not
compared, and no tree is deep enough for a host's ``ast2obj`` to convert
it otherwise. Where only the second pass reads a constant's identifier
after an expression (``type X = a`` and the identifier), the reference
raises ValueError and the port SyntaxError, `stmt`'s stated difference:
no row holds such a source.

A sweep row pins by count and SHA-256 the answers to 10,000 modules drawn
by a fixed LCG from templates (`sweep_cases`), one in three with a token
inserted, a character deleted or a line's indentation deepened or
shallowed (``E`` and the class ``ast.parse`` raises when refused, a
subclass of SyntaxError as SyntaxError where the tokenizer refuses; else
the names, ids, shape and marks joined by ``|``).
"""

from __future__ import annotations

import hashlib
import warnings
from typing import Any

from ._common import jsonl
from .gen_pysyntax import _spelled
from .gen_pysyntax_compound import _answer, _tokenizer_refuses
from .gen_pysyntax_definition import _marks
from .gen_pysyntax_expr import _running, _shape
from .gen_pysyntax_stmt import _ids, _Lcg, _names, _windows_differs

#: The interpreter whose answers the file holds.
REPRODUCES = "3.13.13"

_NONE = "\uff2e\uff4f\uff4e\uff45"


def _line(text: str) -> str:
    want, parse, tree = _answer(text)
    if want == "E":
        if _tokenizer_refuses(text) and parse in ("IndentationError", "TabError"):
            return "E SyntaxError"
        return f"E {parse}"
    assert tree is not None
    names = [",".join(n) for n in _names(tree)]
    return "|".join([*names, _ids(tree), _shape(tree), _marks(tree, text)])


def _row(text: str) -> dict[str, Any]:
    _, parse, tree = _answer(text)
    row: dict[str, Any] = {"t": _spelled(text), "parse": parse}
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


#: Every form of a type parameter, with bounds, defaults, a starred
#: default, a trailing comma and spacing, after `def`, `async def`, `class`
#: and an alias's name.
_FORMS = [
    "def f[T](): pass", "def f[T,](): pass", "def f[T, U](): pass", "def f[T, U,](): pass",
    "def f[T: int](): pass", "def f[T: (int, str)](): pass", "def f[T: int = str](): pass",
    "def f[T = int](): pass", "def f[*Ts](): pass", "def f[*Ts = *tuple[int]](): pass",
    "def f[*Ts = int](): pass", "def f[**P](): pass", "def f[**P = [int, str]](): pass",
    "def f[T: int = str, *Ts = *b, **P = c](): pass", "def f[T=int, U](): pass",
    "def f[*Ts=*a, U](): pass", "def f[**P=int, T](): pass", "def f[T](a: T) -> T: pass",
    "def f [T] (): pass", "def f[\n    T,\n    U: int,\n](): pass", "def f[T: a.b = c.d](): pass",
    "def f[T: (a := 1)](): pass", "def f[T = (b := 2)](): pass", "def f[T: f(k=1)](): pass",
    "def f[T: lambda: 1](): pass", "def f[T = lambda x: x](): pass", "def f[T: (yield)](): pass",
    "def f[T: a if b else c](): pass", "def f[T: list[T]](): pass", "def f[T: -a | b](): pass",
    "def f[*Ts = *(a, b)](): pass", "def f[*Ts = *a | b](): pass", "def f[*Ts = (*a,)](): pass",
    "def f[T: int, U: str](a: T, b: U) -> T: pass", "def f[T](a, /, *b, c=1, **d): pass",
    "async def f[T](): pass", "async def f[T: int = str, *Ts, **P](a: T) -> T: await a",
    "class C[T]: pass", "class C[T,]: pass", "class C[T](): pass", "class C[T](a, k=1): pass",
    "class C[T: int = str, *Ts = *b, **P = c](Base[T], metaclass=M): pass",
    "class C[*Ts]: x: tuple[*Ts]", "class C[**P]:\n    def f(self, *a: P.args): pass\n",
    "type X = int", "type X = 1", "type X[T] = list[T]", "type X[T,] = T", "type X[T: int] = T",
    "type X[T: (int, str)] = T", "type X[T = int] = T", "type X[*Ts] = tuple[*Ts]",
    "type X[*Ts = *a] = 1", "type X[*Ts = int] = 1", "type X[**P] = Callable[P, int]",
    "type X[**P = [int]] = 1", "type X[T=1, *Ts, **P] = 1", "type X[*Ts=*a, U] = 1",
    "type X = (yield)", "type X = lambda: 1", "type X = 1 if a else 2", "type X = [x for x in y]",
    "type X = await y", "type X = not a", "type X = f(k=1).attr", "type X = (a := 1)",
    "type X[T: (a := 1)] = (b := 2)", "type X[T: a.b = c.d] = e.f", "type type = 1",
    "type match = 1", "type case = 1", "type _ = 1", "type\tX = 1", "type X[\n  T,\n  *Ts,\n] = \\\n  1",
    "type X = int;", "type X = int; type Y = str", "x = 1; type X = int; y = 2",
    "type X = int\nX = 2\n", "X = 2\ntype X = int\n", "type X = int  # c",
    "type X[T: int, U: str] = dict[T, U]",
]  # fmt: skip

#: Type parameters and aliases nested in classes, functions, blocks, `try`
#: and its clauses, `match` cases, and under decorators.
_NESTED = [
    "@d\ndef f[T](): pass", "@d\n@e\nclass C[T]: pass", "@d\nasync def f[T](): pass",
    "class C:\n    type X = int\n    def f[T: X](self) -> T: pass\n",
    "class C[T]:\n    class D[U: T]:\n        type X[V] = dict[T, U, V]\n",
    "def f[T]():\n    def g[U: T](): pass\n    type X = T\n    return g\n",
    "def f(): type X = int", "class C[T]: type X = T", "if x:\n    def f[T](): pass\n",
    "if x: type X = int", "if x: y; type X = int", "if x:\n    type X = int\nelse:\n    type Y = str\n",
    "while x:\n    type X = int\n", "for x in y:\n    class C[T]: pass\n",
    "with a:\n    type X = int\n", "try:\n    def f[T](): pass\nexcept: pass\n",
    "try:\n    class C[T]: pass\nfinally: pass\n", "try: type X = int\nexcept: pass",
    "try: pass\nexcept: type X = int", "try:\n    pass\nfinally:\n    def f[T](): pass\n",
    "try:\n    try:\n        def f[T](): pass\n    except: pass\nexcept* E: pass\n",
    "try:\n\t@d\n\tclass C[T]: pass\nfinally: pass\n", "if x:\n    try:\n        type X = int\n    except: pass\n",
    "try:\n    pass\nx = 1\ndef f[T](): pass\n", "try:\n    try:\n        pass\n    def f[T](): pass\nexcept: pass\n",
    "try:\n    x $\n    def f[T](): pass\nexcept: pass\n",
    "match x:\n    case 1:\n        type X = int\n        def f[T](): pass\n",
    "match x:\n    case 1: type X = int\n", "match x:\n    case [a, *b]:\n        class C[T: a]: pass\n",
    "def f(): pass\ndef g[T](): pass", "def f(): x $\ndef g[T](): pass", "class C[T]: type X = int",
]  # fmt: skip

#: `type` as a plain name: no alias where a NAME and `=` or `[` do not
#: follow it.
_SOFT = [
    "type = 1", "type(x)", "type.x = 1", "type[X] = 1", "type[X]", "type, X = 1, 2", "type = X = 1",
    "x = type", "type: int = 1", "type += 1", "type @ X", "type -X", "type * X", "type if x else y",
    "type\n", "type;", "def type(): pass", "class type: pass", "def f(type): pass",
    "def f[type](): pass", "type X = type", "type type[type] = type", "import type",
    "from type import type", "for type in x: pass", "with a as type: pass", "f(type=1)",
    "lambda type: type", "[type for type in x]", "match type:\n    case type: pass\n",
    "type.type = type(type)", "(type) = 1", "if type: pass",
]  # fmt: skip

#: What the grammar refuses: an empty list, a bound on `*Ts` or `**P`, a
#: missing name, a starred default off `*Ts`, a trailing token, and an
#: alias that is not one.
_INVALID = [
    "def f[](): pass", "class C[]: pass", "type X[] = 1", "def f[*Ts: int](): pass",
    "def f[**P: int](): pass", "class C[*Ts: a]: pass", "type X[*Ts: a] = 1",
    "def f[*Ts: a, b](): pass", "def f[*Ts: a]", "def f[*Ts:](): pass", "def f[T:](): pass",
    "def f[T=](): pass", "def f[,](): pass", "def f[T,,](): pass", "def f[T U](): pass",
    "def f[T: int: str](): pass", "def f[T = 1 = 2](): pass", "def f[1](): pass",
    "def f[(T)](): pass", "def f[*](): pass", "def f[**](): pass", "def f[***P](): pass",
    "def f[*(Ts)](): pass", "def f[T:=1](): pass", "def f[T=*a](): pass", "def f[**P=*a](): pass",
    "def f[T: *a](): pass", "def f[T: yield](): pass", "def f[T = yield](): pass",
    "def f[T: a := 1](): pass", "def f[T]: pass", "def f[T] pass", "def f[T]", "def f[T](",
    "def f[T", "def f[", "def f[T]()", "def f[T](): ", "class C[T]", "class C[T] pass",
    "class C[T](", "class C[", "class C[T: int", "class C[T][U]: pass", "def f[T][U](): pass",
    "type X = 1, 2", "type X = *a", "type X = yield", "type X = a := 1", "type X = x for x in y",
    "type X[T][U] = 1", "type x.y = 1", "type (X) = 1", "type X", "type X: int = 1",
    "type X; type Y = 2", "type if = 1", "type X = 1 = 2", "type", "type X =", "type X[T] =",
    "type X[T]", "type X[", "type X[T", "x = type X = 1", "(type X = 1)", "type *X = 1",
    "type X @= 1", "type X += 1", "type X[T] = 1\n    y", "type X = 1\n  y",
    "if x:\n    type X = 1\n  y\n", "def f[T]():\n", "class C[T]:\n", "@d\ntype X = 1",
    "async type X = 1", "async def f[T]: pass", "def f[T]() -> : pass",
    "match(x)\ndef f[*Ts: a](): pass", "match(x)\ndef f[](): pass", "match(x)\ntype X[] = 1",
    "print x\ndef f[*Ts: a](): pass",
]  # fmt: skip

#: A constant's identifier in each slot, a ValueError wherever a pass that
#: raises reads it, and names past ASCII.
_NAMES = [
    f"def f[{_NONE}](): pass", f"def f[T: {_NONE}](): pass", f"def f[T={_NONE}](): pass",
    f"def f[*{_NONE}](): pass", f"def f[**{_NONE}](): pass", f"def f[*Ts=*{_NONE}](): pass",
    f"def f[*Ts={_NONE}](): pass", f"def f[**P={_NONE}](): pass", f"def f[*Ts: {_NONE}](): pass",
    f"def f[**P: {_NONE}](): pass", f"class C[{_NONE}]: pass", f"class {_NONE}[T]: pass",
    f"type {_NONE} = 1", f"type X[{_NONE}] = 1", f"type X = {_NONE}", f"type X[*Ts: {_NONE}] = 1",
    f"type {_NONE}", f"type {_NONE}: int", f"type {_NONE} x", f"x; type {_NONE}",
    f"if x: type {_NONE}", f"match(x)\ndef f[*Ts: {_NONE}](): pass",
    f"match(x)\nclass C[*Ts: {_NONE}]: pass", f"match(x)\ntype X[*Ts: {_NONE}] = 1",
    f"match(x)\ntype {_NONE}", f"print x\ndef f[*Ts: {_NONE}](): pass", f"print x\ntype {_NONE}",
    f"type {_NONE} = 1\nprint x", f"def f[*Ts: int](): pass\nf() = {_NONE}",
    "def f[\uff34: \uff49\uff4e\uff54 = \uff53\uff54\uff52](): pass", "type \uff38[\uff34] = \uff34",
    "class \u212b[\ufb01]: pass", "\uff54\uff59\uff50\uff45 X = int", "type \uff38 = int",
    "\u00e9 = 1; type \u00fc[\u00e4] = \u00f6",
]  # fmt: skip

#: Lines and columns: CRLF and CR, tabs, continuations, a form feed, code
#: points past ASCII before a parameter, a `;` after an alias.
_PLACES = [
    "type X = 1\r\ntype Y[T] = T\r\n", "type X = 1\rdef f[T](): pass\r", "if x:\n\ttype X[\n\t\tT] = T\n",
    "def f[T,\n      U](): pass\n", "def f[T, \\\n U](): pass", "\x0ctype X = 1",
    "\u00e9 = 1; type X[\u00e4: \u00fc = \u00f6] = \u00e4\n", "class C[\u00e4, *\u00f6, **\u00fc]: pass",
    "type X = int; ", "type X[T] = (\n    T\n)\n", "def f[T: int = (\n    str\n)](): pass",
    "type X = 'a' 'b'", "type X[T: 'a'] = f'{T}'",
]  # fmt: skip

_LEAVES = ["x", "int", "'s'", "None", "y.z", "a[0]", "f()"]
_EXPRS = [
    "-$",
    "$ | $",
    "$ if $ else $",
    "lambda: $",
    "f(k=$)",
    "($, $)",
    "(a := $)",
    "list[$]",
]
#: One type parameter: `$` an expression.
_PARAMS = [
    "T", "T: $", "T = $", "T: $ = $", "*Ts", "*Ts = *$", "*Ts = $", "**P", "**P = $", "*Ts: $",
    "**P: $", "T: ($, $)",
]  # fmt: skip
#: A simple statement: `L` a type parameter list or none.
_SIMPLE = [
    "$", "x = $", "pass", "type XL = $", "type X = $", "type = $", "type($)", "type.x = $",
    "return $",
]  # fmt: skip
_EDITS = [
    "[", "]", ",", "*", "**", ":", "=", "type ", "def ", "class ", "(", ")", "\n", "    ", "x",
    " ",
]  # fmt: skip


def sweep_cases(count: int) -> list[str]:
    """``count`` modules: one or two statements, each a simple statement
    (`_SIMPLE`, a type alias among them), a definition (`def`, `async
    def` or `class`, one in three decorated) with a type parameter list of
    up to three parameters from `_PARAMS` (one in four with a trailing
    comma), an `if`, a `try` with one handler, or a `match` with one case,
    blocks on the head's line or indented, nested three deep; expressions
    from `_EXPRS` two deep. One in twelve has an edit inserted (`_EDITS`),
    one in twelve a character deleted, one in twelve a line deepened by four
    spaces and one in twelve shallowed by four."""
    g = _Lcg(0xA54F_F53A_5F1D_36F1)

    def pick(items: list[str]) -> str:
        return items[g.draw() % len(items)]

    def expr(depth: int) -> str:
        if depth == 0 or g.draw() % 3 == 0:
            return pick(_LEAVES)
        return fill(pick(_EXPRS), depth - 1)

    def params() -> str:
        n = g.draw() % 4
        if n == 0:
            return ""
        items = [fill(pick(_PARAMS), 1) for _ in range(n)]
        comma = "," if g.draw() % 4 == 0 else ""
        return "[" + ", ".join(items) + comma + "]"

    def fill(template: str, depth: int) -> str:
        out = []
        for ch in template:
            if ch == "$":
                out.append(expr(depth))
            elif ch == "L":
                out.append(params())
            else:
                out.append(ch)
        return "".join(out)

    def block(depth: int, indent: str) -> list[str]:
        lines: list[str] = []
        for _ in range(1 + g.draw() % 2):
            lines += statement(depth, indent)
        return lines

    def branch(head: str, depth: int, indent: str) -> list[str]:
        if depth == 3 or g.draw() % 3 == 0:
            return [indent + head + " " + fill(pick(_SIMPLE), 2)]
        return [indent + head, *block(depth + 1, indent + "    ")]

    def statement(depth: int, indent: str) -> list[str]:
        kind = g.draw() % 7
        if depth == 3 or kind == 0:
            return [indent + fill(pick(_SIMPLE), 2)]
        if kind == 4:
            return branch(f"if {expr(1)}:", depth, indent)
        if kind == 5:
            lines = branch("try:", depth, indent)
            return lines + branch("except:", depth, indent)
        if kind == 6:
            return [
                f"{indent}match {expr(1)}:",
                *branch("case _:", depth, indent + "    "),
            ]
        lines = [indent + "@" + expr(1)] if g.draw() % 3 == 0 else []
        if kind == 3:
            bases = f"({expr(1)})" if g.draw() % 2 == 0 else ""
            head = f"class C{params()}{bases}:"
        else:
            asynced = "async " if kind == 2 else ""
            head = f"{asynced}def f{params()}(a: {expr(1)}) -> {expr(1)}:"
        return lines + branch(head, depth, indent)

    out = []
    for _ in range(count):
        lines = block(0, "")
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
    """``pysyntax_typeparams.jsonl``: rows ``{"t", "parse", ...}`` and the
    sweep ``typeparams_templates``."""
    name = "pysyntax_typeparams.jsonl"
    header: dict[str, Any] = {"fixture": "pysyntax_typeparams", "python": REPRODUCES}
    if _running() != REPRODUCES:
        # Declined: the rows are 3.13.13's alone.
        header["declined"] = _running()
        return {name: jsonl([header])}
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        texts = _FORMS + _NESTED + _SOFT + _INVALID + _NAMES + _PLACES
        assert len(set(texts)) == len(texts)
        rows = [_row(t) for t in texts]
        answers = [_line(t) for t in sweep_cases(10_000)]
        rows.append(
            {
                "sweep": "typeparams_templates",
                "count": len(answers),
                "sha256": hashlib.sha256("\n".join(answers).encode()).hexdigest(),
            }
        )
    header["rows"] = len(rows)
    return {name: jsonl([header, *rows])}
