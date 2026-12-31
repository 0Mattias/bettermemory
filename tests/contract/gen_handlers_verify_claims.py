"""Fixture: `handlers.verify._verify_claims` over a real tree
(``handlers_verify_claims.jsonl``).

The native build reads it in
``native/crates/bettermemory-core/src/handlers/verify/bound.rs``
(`verify_claims`). Nothing is replaced: `_validate_declared_claims`,
`_refuse_stale_stored_claims`, the claim parsers and `check_claim` run
as they are.

Each case is `gen_claims_oracle`'s tree of plain files written in a
fresh scratch directory ``@`` (resolved, and the working directory while
the case runs), with:

- ``claims``: the list passed (null: none);
- ``stored``: `snapshot.claims`;
- ``origin``: `origin_root` (null: none), ``@`` at its start standing
  for the case's directory;
- ``anchor``: null, or ``[root, rule]`` of a `ClaimAnchor`, its root
  spelled as ``origin``;
- ``n``: each file's module read, as `gen_claims_oracle` records it;
- ``o``: ``{"ok": claims}`` (null where `_verify_claims` answers None)
  or ``{"err": message}`` for a ValueError, the case's directory spelled
  ``@`` in the message (``err_cps``, its code points, where the message
  holds two backslashes in a row: `guarded_text_field`).

POSIX only: a refusal quotes a root with `repr`, and the roots resolve
through `posixpath`. The trees hold no link, mode or FIFO, and the file
answers alike under every release.
"""

from __future__ import annotations

import os
import shutil
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast

from bettermemory.handlers import verify as hv
from bettermemory.verify_anchoring import ClaimAnchor

from ._common import guarded_text_field, jsonl
from .gen_claims_oracle import A_PY, _bindings
from .gen_symbols import _make, _root

#: AWS's documented example, which reads as a credential.
HELD_KEY = "AKIA" + "IOSFODNN7EXAMPLE"

TREE: dict[str, Any] = {
    "pkg/a.py": A_PY,
    "pkg/bad.py": "def (:\n",
    "README.md": "# hi\n",
    "pkg/held.py": f"TABLE = {'row — ' * 20!r}\nAPI_KEY = {HELD_KEY!r}\n",
}

HOME = "home_checkout"
SAME = "caller_checkout_same_project"
STAND = "project_checkout"
NONE = "no_live_checkout"


def _case(
    claims: list[str] | None,
    stored: list[str] | None = None,
    origin: str | None = "@",
    anchor: list[Any] | None = None,
) -> dict[str, Any]:
    return {
        "claims": claims,
        "stored": stored or [],
        "origin": origin,
        "anchor": anchor,
    }


GOOD = ["pkg/a.py :: top", "pkg/a.py", "pkg/a.py::LIMIT = 0x10", "!gone.py"]
FALSE = ["pkg/a.py::LIMIT = 99", "pkg/a.py", "!README.md"]
UNDER = ["a.py::top", "a.py::LIMIT = 16"]
#: A refusal quotes the start of a long value, the claim's own too, and none
#: that reads as a credential.
HELD = [
    "pkg/held.py::TABLE = 'short'",
    "pkg/held.py::API_KEY = 'unset'",
    f"pkg/a.py::LIMIT = {'9' * 100}",
    f"pkg/a.py::NAME = {'long ' * 20!r}",
]

CASES: list[dict[str, Any]] = [
    # a list passed: the declare-time check at the origin root
    _case([]),
    _case([], FALSE, None),
    _case(GOOD),
    _case(GOOD, FALSE),
    _case(FALSE),
    _case(HELD),
    _case(["pkg/bad.py::f", "pkg/missing.py"]),
    _case(["pkg/a.py", "a\\b.py"]),
    _case(["pkg/<|im_start|>.py"]),
    _case(GOOD, None, None),
    _case(GOOD, None, "@/gone"),
    _case(GOOD, None, "@/pkg/a.py"),
    _case(UNDER, None, "@/pkg"),
    _case(UNDER, None, "pkg"),
    _case(UNDER, None, "@/pkg/"),
    _case(GOOD, None, "@/pkg"),
    # under an anchor: its declared root and its rule
    _case(GOOD, None, None, ["@", HOME]),
    _case(GOOD, None, "@/gone", ["@", HOME]),
    _case(UNDER, None, "@", ["@/pkg", HOME]),
    _case(GOOD, None, "@", ["@/pkg", HOME]),
    _case(GOOD, None, None, ["@", SAME]),
    _case(UNDER, None, "@", ["@/pkg", SAME]),
    _case(GOOD, None, "@", ["@", STAND]),
    _case(GOOD, None, "@", [None, NONE]),
    _case(GOOD, None, "@", [None, HOME]),
    _case(GOOD, None, "@", ["@/gone", HOME]),
    _case([], None, "@", [None, NONE]),
    # no list passed: the stored claims read again
    _case(None),
    _case(None, GOOD),
    _case(None, FALSE),
    _case(None, HELD),
    _case(None, ["pkg/a.py::top", "a\\b.py", "", "pkg/a.py::NAME = 'x'"]),
    _case(None, ["a\\b.py", "pkg/a.py::NAME = 'y'"]),
    _case(None, ["pkg/bad.py::f"]),
    _case(None, FALSE, None),
    _case(None, FALSE, "@/gone"),
    _case(None, FALSE, "@/pkg/a.py"),
    _case(None, UNDER, "@/pkg"),
    _case(None, UNDER, "pkg"),
    _case(None, UNDER),
    _case(None, ["/abs.py", "../x.py"]),
    # under an anchor: read where it convicts, and only there
    _case(None, FALSE, None, ["@", HOME]),
    _case(None, GOOD, "@/gone", ["@", HOME]),
    _case(None, UNDER, "@", ["@/pkg", HOME]),
    _case(None, GOOD, "@", ["@/pkg", HOME]),
    _case(None, FALSE, "@", ["@", SAME]),
    _case(None, FALSE, "@", ["@", STAND]),
    _case(None, FALSE, "@", [None, NONE]),
    _case(None, FALSE, "@", [None, HOME]),
    _case(None, FALSE, "@", ["@/gone", HOME]),
]


def _answer(case: dict[str, Any], here: Path) -> dict[str, Any]:
    _make({"f": TREE}, here)
    saved = os.getcwd()
    os.chdir(here)
    try:
        real = os.getcwd()
        anchor = None
        if case["anchor"] is not None:
            root, rule = case["anchor"]
            anchor = ClaimAnchor(root=_root(root, real), rule=rule)
        try:
            got = hv._verify_claims(
                case["claims"],
                cast(Any, SimpleNamespace(claims=tuple(case["stored"]))),
                _root(case["origin"], real),
                anchor,
            )
            o: dict[str, Any] = {"ok": got}
        except ValueError as exc:
            o = guarded_text_field("err", str(exc).replace(real, "@"))
    finally:
        os.chdir(saved)
    return {**case, "n": {rel: _bindings(here / rel) for rel in TREE}, "o": o}


def generate() -> dict[str, bytes]:
    lines = []
    base = Path(os.path.realpath(tempfile.mkdtemp(prefix="bm-verify-claims-")))
    try:
        for i, case in enumerate(CASES):
            here = base / str(i)
            here.mkdir()
            lines.append(_answer(case, here))
    finally:
        shutil.rmtree(base)
    header = {"fixture": "handlers_verify_claims", "cases": len(lines), "f": TREE}
    return {"handlers_verify_claims.jsonl": jsonl([header, *lines])}
