"""Fixtures: the declare-time oracle `claims.check_claim`
(``claims_oracle.jsonl``, ``claims_oracle_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/claims/oracle.rs``. They pin
`check_claim` and through it `_resolve_claim_path`, `_occupancy` and
`_is_regular_file`.

Each case is a tree written in a fresh scratch directory ``@`` (resolved,
and the working directory while the case runs), spelled as `gen_symbols`
spells its trees (``f`` files, ``d`` directories, ``l`` links, ``p``
FIFOs, ``m`` owner modes set last), with:

- ``w``: the root, with ``@`` at its start standing for the case's
  directory; `check_claim` is given ``Path(w)``;
- ``q``: the claims as raw strings, each read by `parse_claim`;
- ``n``: for each file that `Path.read_text` reads (with
  ``errors="replace"``), ``h`` the SHA-256 of that text in UTF-8 and
  ``v`` what `check_claim` reads of `ast.parse` of it, or null where it
  raises SyntaxError, ValueError or RecursionError (the entry itself
  null where the file cannot be read): ``defs``, the names of the
  top-level `FunctionDef`, `AsyncFunctionDef` and `ClassDef` nodes, and
  ``assigns``, each top-level `Assign` with one `Name` target, and each
  `AnnAssign` of one with a value, as
  ``[name, _canonical_repr(ast.literal_eval(value)), annotated]``, the
  second null where that raises; a native test answers its own module read by
  these, looking the text it is given up by its digest;
- ``r``: `check_claim`'s answer for each claim, null where it holds, and
  ``s`` the same with ``annotated=True``, as a stored claim is asked.

Gates. ``claims_oracle.jsonl`` holds no link, mode or FIFO, no name a
host folds or reads specially, and every path it names is inside the
case's directory or refused before the file system is asked, so it
answers alike on every host and release. ``claims_oracle_posix.jsonl``
holds the trees with links, a FIFO, a mode-000 file and a mode-000
directory: POSIX only, made as a user and never as root. It holds no
link loop and no name that differs only in case, so it is gated on
neither the release nor the host's file system.
"""

from __future__ import annotations

import ast
import hashlib
import os
import shutil
import tempfile
from collections.abc import Iterator
from pathlib import Path
from typing import Any

from bettermemory import claims

from ._common import jsonl
from .gen_fs_realpath import refuse_root
from .gen_symbols import MIB2, _make, _root

Case = dict[str, Any]


def _bindings(path: Path) -> Any:
    try:
        source = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    digest = hashlib.sha256(source.encode("utf-8", "surrogatepass")).hexdigest()
    try:
        tree = ast.parse(source)
    except (SyntaxError, ValueError, RecursionError):
        return {"h": digest, "v": None}
    defs = [
        node.name
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
    ]
    assigns: list[list[Any]] = []
    for node in tree.body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1:
            target, bound, annotated = node.targets[0], node.value, False
        elif isinstance(node, ast.AnnAssign) and node.value is not None:
            target, bound, annotated = node.target, node.value, True
        else:
            continue
        if isinstance(target, ast.Name):
            try:
                value = claims._canonical_repr(ast.literal_eval(bound))
            except Exception:
                value = None
            assigns.append([target.id, value, annotated])
    return {"h": digest, "v": {"defs": defs, "assigns": assigns}}


A_PY = (
    "import os\n"
    "LIMIT = 16\n"
    "NAME = 'x'\n"
    "LIMIT = 99\n"
    "A = B = 1\n"
    "T: int = 3\n"
    "os.sep = 2\n"
    "CALL = len('x')\n"
    "SETS = {2, 1}\n"
    "LATE = len\n"
    "LATE = 5\n"
    "def top():\n    INNER = 1\n"
    "async def atop():\n    pass\n"
    "class Store:\n    def mark(self):\n        pass\n"
    "if True:\n    COND = 1\n"
    "def NAME():\n    pass\n"
)

BASE: dict[str, Any] = {
    "pkg/a.py": A_PY,
    "pkg/bad.py": "def (:\n",
    "pkg/empty.py": "",
    "pkg/sub/c.py": "X = 1\n",
    "pkg/crlf.py": "X = 1\r\nY = 2\r",
    "pkg/latin.py": {"x": "58203d2027ff270a"},
    "pkg/nul.py": {"x": "58203d20310a00"},
    "README.md": "# hi\n",
    "web/cart.ts": "export const TTL = 48;\n",
    "web/conf.yml": "TTL: 48\n",
    "web/tool": "def main():\n    pass\n",
    # Exactly the bound, and one byte past it.
    "pkg/full.py": {"head": "X = 1\n#", "rep": "a", "n": MIB2 - 7},
    "pkg/over.py": {"head": "X = 1\n#", "rep": "a", "n": MIB2 - 6},
}

PATHS = [
    "pkg/a.py",
    "README.md",
    "pkg",
    "pkg/sub",
    "pkg/missing.py",
    "missing/x.py",
    "pkg/a.py/x",
    "pkg/*.py",
    "pkg/a?py",
    "pkg/a.py:12",
    "pkg/a.py:",
    "12",
    "!web/",
    "!web/old/",
    "pkg/bad.py",
    "pkg/over.py",
    "!pkg/a.py",
    "!pkg",
    "!pkg/missing.py",
    "!missing/x.py",
    "!pkg/a.py/x",
    # refused before the tree is read
    "/abs.py",
    "~/x.py",
    "~user",
    "a:b",
    "x:",
    "../x.py",
    "pkg/../pkg/a.py",
    "./pkg/a.py",
    "pkg//a.py",
    "pkg/./a.py",
    "pkg/",
    "..",
    ".",
    "!/abs.py",
    "!../x.py",
    "!~",
    "/abs.py::f",
]

BINDINGS = [
    "pkg/a.py::top",
    "pkg/a.py::atop",
    "pkg/a.py::Store",
    "pkg/a.py::mark",
    "pkg/a.py::LIMIT",
    "pkg/a.py::os",
    "pkg/a.py::NAME",
    "pkg/a.py::missing",
    "pkg/a.py::LIMIT = 16",
    "pkg/a.py::LIMIT=0x10",
    "pkg/a.py::LIMIT = 99",
    "pkg/a.py::NAME = 'x'",
    'pkg/a.py::NAME = "x"',
    "pkg/a.py::NAME = 'y'",
    "pkg/a.py::A = 1",
    "pkg/a.py::B = 1",
    "pkg/a.py::T = 3",
    "pkg/a.py::CALL = 1",
    "pkg/a.py::SETS = {1, 2}",
    "pkg/a.py::SETS = {2, 1}",
    "pkg/a.py::SETS = [1, 2]",
    "pkg/a.py::LATE = 5",
    "pkg/a.py::INNER = 1",
    "pkg/a.py::COND = 1",
    "pkg/a.py::top = 1",
    "pkg/bad.py::f",
    "pkg/bad.py::X = 1",
    "pkg/empty.py::f",
    "pkg/empty.py::X = 1",
    "README.md::f",
    "README.md::X = 1",
    "web/cart.ts::TTL",
    "web/cart.ts::TTL = 48",
    "web/conf.yml::TTL",
    "web/conf.yml::TTL = 48",
    "web/tool::main",
    "web/tool::other",
    "web/tool::X = 1",
    "pkg/a.py::CALL",
    "pkg/sub/c.py::X = 1",
    "pkg/crlf.py::Y = 2",
    "pkg/crlf.py::X = 1",
    "pkg/latin.py::X = '\ufffd'",
    "pkg/latin.py::X = '\u00ff'",
    "pkg/nul.py::X = 1",
    "pkg/full.py::X = 1",
    "pkg/full.py::f",
    "pkg/over.py::X = 1",
    "pkg/over.py::f",
    "pkg::f",
    "pkg/missing.py::f",
    "pkg/missing.py::X = 1",
    "pkg/a.py/x::f",
]


def _plain() -> Iterator[Case]:
    yield {"f": BASE, "w": "@", "q": PATHS}
    yield {"f": BASE, "w": "@", "q": BINDINGS}
    # The root as it is spelled: relative to the working directory, with
    # parts `Path` drops, and under the tree.
    for root in (".", "", "./", "@/", "@/.", "@/pkg/.."):
        yield {"f": BASE, "w": root, "q": ["pkg/a.py", "pkg/a.py::top", "!pkg/x"]}
    for root in ("@/pkg", "pkg", "pkg/", "@/pkg/sub/.."):
        yield {
            "f": BASE,
            "w": root,
            "q": ["a.py", "sub/c.py::X = 1", "a.py::LIMIT = 16", "pkg/a.py", "!sub"],
        }
    # A root that is a file, and one that is not there.
    yield {"f": BASE, "w": "@/pkg/a.py", "q": ["x.py", "!x.py", "x.py::f"]}
    yield {"f": BASE, "w": "@/gone", "q": ["x.py", "!x.py", "x.py::f", "!a/b"]}
    yield {"f": BASE, "w": "@/gone/deeper", "q": ["x.py", "!x.py"]}
    # A declared claim passes an annotated assignment over, a stored one
    # reads it, and the last binding of either kind counts there.
    typed = "P = 1\nP: int = 2\nQ: int = 3\nQ = 4\nR: int\nS: int = len\nR = 5\n"
    asked = ["P = 1", "P = 2", "Q = 3", "Q = 4", "R = 5", "S = 1", "P", "Q", "S"]
    yield {"f": {"t.py": typed}, "w": "@", "q": [f"t.py::{one}" for one in asked]}
    # An empty directory is occupied.
    yield {"f": {"a.py": ""}, "d": ["empty"], "w": "@", "q": ["empty", "!empty"]}


def _posix() -> Iterator[Case]:
    # The checkout is `tree`: a directory named `root` spells `/root/` in the
    # file, which test_no_golden_file_carries_a_host_fact reads as a host's.
    tree = {
        "f": {
            "tree/pkg/a.py": A_PY,
            "tree/pkg/sub/c.py": "X = 1\n",
            "out/o.py": "OUT = 1\n",
        },
        "l": {
            "tree/pkg/in.py": "a.py",
            "tree/pkg/out.py": "@/out/o.py",
            "tree/pkg/outdir": "@/out",
            "tree/pkg/indir": "sub",
            "tree/pkg/dangling.py": "nowhere.py",
            "tree/pkg/away.py": "@/out/nowhere.py",
            "tree/up": "..",
            "treelink": "@/tree",
        },
    }
    asked = [
        "pkg/in.py",
        "pkg/in.py::top",
        "pkg/in.py::LIMIT = 16",
        "!pkg/in.py",
        "pkg/out.py",
        "!pkg/out.py",
        "pkg/out.py::OUT = 1",
        "pkg/outdir/o.py",
        "!pkg/outdir/o.py",
        "!pkg/outdir/none.py",
        "pkg/indir/c.py::X = 1",
        "pkg/indir",
        "pkg/dangling.py",
        "!pkg/dangling.py",
        "pkg/dangling.py::f",
        "pkg/away.py",
        "!pkg/away.py",
        "up/tree/pkg/a.py",
        "up/out/o.py",
        "!up/out/none.py",
    ]
    for root in ("@/tree", "@/treelink", "@/tree/pkg/indir/../.."):
        yield {**tree, "w": root, "q": asked}
    # A FIFO is occupied and no regular file; a mode-000 file is one, and
    # cannot be read; under a mode-000 directory nothing can be told.
    yield {
        "f": {
            "pkg/a.py": "X = 1\n",
            "pkg/secret.py": "S = 1\n",
            "locked/x.py": "X = 1\n",
        },
        "p": ["pkg/fifo.py"],
        "m": {"pkg/secret.py": 0, "locked": 0},
        "w": "@",
        "q": [
            "pkg/fifo.py",
            "!pkg/fifo.py",
            "pkg/fifo.py::f",
            "pkg/secret.py",
            "!pkg/secret.py",
            "pkg/secret.py::S",
            "pkg/secret.py::S = 1",
            "locked",
            "!locked",
            "locked/x.py",
            "!locked/x.py",
            "locked/x.py::X = 1",
            "locked/none.py",
            "!locked/none.py",
            "locked/sub/deep.py",
            "!locked/sub/deep.py",
        ],
    }
    # A root under a mode-000 directory.
    yield {
        "f": {"locked/tree/a.py": "X = 1\n"},
        "m": {"locked": 0},
        "w": "@/locked/tree",
        "q": ["a.py", "!a.py", "a.py::X = 1"],
    }


def _record(case: Case) -> dict[str, Any]:
    out: dict[str, Any] = {k: case[k] for k in ("d", "l", "p", "w", "q") if k in case}
    files: dict[str, Any] = {}
    for rel, spec in case["f"].items():
        if isinstance(spec, dict) and "rep" in spec and spec["n"] < 64:
            spec = spec["head"] + spec["rep"] * spec["n"]
        files[rel] = spec
    out["f"] = files
    if "m" in case:
        out["m"] = {k: f"{v:03o}" for k, v in case["m"].items()}
    return out


def _answer(case: Case, here: Path) -> dict[str, Any]:
    _make(case, here)
    saved = os.getcwd()
    os.chdir(here)
    try:
        real = os.getcwd()
        root = Path(_root(case["w"], real) or "")
        asked = [claims.parse_claim(raw) for raw in case["q"]]
        answers = [claims.check_claim(claim, root) for claim in asked]
        stored = [claims.check_claim(claim, root, annotated=True) for claim in asked]
    finally:
        os.chdir(saved)
        for rel in sorted(case.get("m", {}), key=len):
            os.chmod(here / rel, 0o700)
    record = _record(case)
    record["n"] = {rel: _bindings(here / rel) for rel in case["f"]}
    for rel, mode in case.get("m", {}).items():
        if (here / rel).is_file() and mode == 0:
            record["n"][rel] = None
    record["r"], record["s"] = answers, stored
    return record


def _lines(cases: list[Case]) -> list[dict[str, Any]]:
    out = []
    base = Path(os.path.realpath(tempfile.mkdtemp(prefix="bm-claims-oracle-")))
    try:
        for i, case in enumerate(cases):
            here = base / str(i)
            here.mkdir()
            out.append(_answer(case, here))
    finally:
        shutil.rmtree(base)
    return out


def generate() -> dict[str, bytes]:
    lines = _lines(list(_plain()))
    header = {"fixture": "claims_oracle", "cases": len(lines)}
    return {"claims_oracle.jsonl": jsonl([header, *lines])}


def generate_posix() -> dict[str, bytes]:
    refuse_root()
    lines = _lines(list(_posix()))
    header = {"fixture": "claims_oracle_posix", "cases": len(lines)}
    return {"claims_oracle_posix.jsonl": jsonl([header, *lines])}
