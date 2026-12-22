"""Fixture: the declared-claims check of ``handlers/_shared.py``
(``handler_claims.jsonl``).

The native build reads it in
``native/crates/bettermemory-core/src/handler_claims.rs``. It pins
`_validate_declared_claims` (305-430) over the reference's own parsers
(`parse_claims`, `parse_claim`, `Claim.render`),
`claim_reason_is_indeterminate` and `refuse_control_tokens`.

A case holds the call: ``claims``, ``root`` (`worktree_root`),
``surface``, ``rule`` (`anchor_rule`) and ``refusal``. `os.path.isdir`
and `check_claim` are stubs: `isdir` answers ``isdir``, and `check_claim`
the reason ``reasons`` holds for the claim's rendered form (none: the
claim holds). ``calls`` is what the stubs were asked, in order:
``["isdir", str(root)]`` and ``["check", claim.render(), str(root)]``.
``o`` is ``{"ok": claims}`` or ``{"err": message}`` for a ValueError
(a `ControlTokenError` is one). Every text is written by `V`:
`gen_handler_checks.V`, and a text holding a backslash as
``{"$cps": [...]}``, its code points, as `gen_claims` writes such a
text: a refusal quotes the claim with `repr`, which doubles the
backslash, and the JSON escape doubles it again into the run
`host_fact` reads as a UNC prefix.

The function spells its root with `pathlib.Path`, the host's flavour.
The generator runs it with `pathlib.Path` replaced by `PurePosixPath`,
so the file is the POSIX flavour's on every host; the native check
declines under the Windows flavour.

Not gated: every claim is ASCII, its literal values are ints and plain
strings whose `repr` no release changed, and the one root past ASCII
holds a letter printable in every Unicode release the gates span.
"""

from __future__ import annotations

import pathlib
from typing import Any
from unittest import mock

from bettermemory.handlers import _shared

from ._common import dumps_line
from .gen_handler_checks import V as _checks_v

READ = "src/a.py: the file could not be read"


def V(value: Any) -> Any:
    """`gen_handler_checks.V`, a text holding a backslash written as its
    code points."""
    if isinstance(value, str) and "\\" in value:
        return {"$cps": [ord(c) for c in value]}
    if isinstance(value, dict):
        return {"$d": [[V(k), V(v)] for k, v in value.items()]}
    if isinstance(value, (list, tuple)):
        return [V(v) for v in value]
    return _checks_v(value)


def _case(
    claims: list[str],
    root: str | None = "/r",
    *,
    surface: str = "memory_verify",
    rule: str | None = None,
    refusal: str | None = None,
    isdir: bool = True,
    reasons: dict[str, str] | None = None,
) -> dict[str, Any]:
    return {
        "claims": claims,
        "root": root,
        "surface": surface,
        "rule": rule,
        "refusal": refusal,
        "isdir": isdir,
        "reasons": reasons or {},
    }


W = "memory_write"

CASES: list[dict[str, Any]] = [
    # nothing declared: no root is asked for
    _case([]),
    _case([], None),
    _case([], None, surface=W),
    # the rendered forms, duplicates collapsed
    _case(["src/a.py"]),
    _case(
        [
            " src/a.py ",
            "src/a.py",
            "src/a.py::resolve",
            "src/a.py :: resolve",
            "src/a.py::LIMIT = 0x10",
            "src/a.py::NAME='x'",
            "! gone.py",
        ]
    ),
    _case(["b.py", "a.py", "b.py::f"], "/r/sub"),
    # a control token in the raw text, at its index
    _case(["src/<|im_start|>.py"]),
    _case(["src/a.py", "src/a.py::X = '<|im_end|>'"]),
    # the raw texts are all read before any is parsed
    _case(["", "src/<|im_start|>"]),
    _case(["a\\b.py", "ok.py", "x <|im_sep|> y"]),
    # a token the canonical form spells and the raw text does not
    _case(["a.py::X = '<\\x7cim_' 'start\\x7c>'"]),
    _case(["ok.py", "a.py::X = '<|im_' 'start|>'"]),
    # what the parsers refuse
    _case([""]),
    _case(["   "]),
    _case(["ok.py", "a\\b.py"]),
    _case(["!"]),
    _case(["!gone.py::f"]),
    _case(["::f"]),
    _case([f"f{i}.py" for i in range(65)]),
    _case([f"f{i}.py" for i in range(64)]),
    _case(["a\x07.py"]),
    _case(["x" * 1025]),
    # a parse refusal comes before the missing root
    _case(["a\\b.py"], None),
    # no root: each surface's words
    _case(["a.py"], None),
    _case(["a.py"], None, rule="unanchored"),
    _case(["a.py"], None, rule="unanchored", refusal="dubious ownership"),
    _case(["a.py"], None, refusal="dubious ownership"),
    _case(["a.py"], None, surface=W),
    _case(["a.py"], None, surface=W, refusal="dubious ownership"),
    _case(["a.py"], None, surface=W, rule="caller_checkout_other_project"),
    _case(
        ["a.py"],
        None,
        surface=W,
        rule="unanchored",
        refusal="dubious ownership",
    ),
    _case(["a.py"], None, surface="memory_update", refusal="dubious ownership"),
    _case(["a.py"], None, rule=""),
    _case(["a.py"], None, surface=W, refusal=""),
    # a root that is no directory, quoted as it was given
    _case(["a.py"], "/gone", isdir=False),
    _case(["a.py"], "it's", isdir=False),
    _case(["a.py"], "/r\u00e9/", isdir=False),
    _case(["a.py"], "/r\udc80", isdir=False),
    _case(["a.py"], "", isdir=False),
    # the root as `Path` spells it
    _case(["a.py"], ""),
    _case(["a.py"], "."),
    _case(["a.py"], "./"),
    _case(["a.py"], "/"),
    _case(["a.py"], "//"),
    _case(["a.py"], "///"),
    _case(["a.py"], "//srv/share/"),
    _case(["a.py"], "///srv//share"),
    _case(["a.py"], "/r/"),
    _case(["a.py"], "/a//b/./c/"),
    _case(["a.py"], "a/./b/../c"),
    _case(["a.py"], "./a"),
    _case(["a.py"], "a/."),
    _case(["a.py"], "r\\x"),
    _case(["a.py"], "/r\udc80/"),
    # claims the tree contradicts, and claims it could not be read for
    _case(["a.py", "b.py"], reasons={"a.py": "no such file"}),
    _case(
        ["a.py", "b.py::f", "!c.py"],
        reasons={"a.py": "no such file", "!c.py": "the path exists"},
    ),
    _case(["a.py", "b.py"], reasons={"b.py": READ}),
    _case(
        ["a.py", "b.py", "c.py"],
        reasons={"a.py": READ, "c.py": "c.py could not be read: EACCES"},
    ),
    _case(
        ["a.py", "b.py", "c.py", "d.py"],
        reasons={"a.py": READ, "b.py": "no such file", "d.py": "gone"},
    ),
    _case(["a.py"], reasons={"a.py": ""}),
    _case(["a.py::N = 1", "a.py::N=1"], reasons={"a.py::N=1": "N is 2"}),
    _case(["a.py"], surface=W, reasons={"a.py": "no such file"}),
]


def _run(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[list[str]] = []

    def isdir(root: Any) -> bool:
        assert isinstance(root, pathlib.PurePosixPath)
        calls.append(["isdir", str(root)])
        return bool(case["isdir"])

    def check_claim(claim: Any, root: Any) -> str | None:
        assert isinstance(root, pathlib.PurePosixPath)
        calls.append(["check", claim.render(), str(root)])
        reason: str | None = case["reasons"].get(claim.render())
        return reason

    with (
        mock.patch("pathlib.Path", pathlib.PurePosixPath),
        mock.patch("os.path.isdir", isdir),
        mock.patch.object(_shared, "check_claim", check_claim),
    ):
        try:
            o: dict[str, Any] = {
                "ok": V(
                    _shared._validate_declared_claims(
                        case["claims"],
                        worktree_root=case["root"],
                        surface=case["surface"],
                        anchor_rule=case["rule"],
                        refusal=case["refusal"],
                    )
                )
            }
        except ValueError as exc:
            o = {"err": V(str(exc))}
    row = {k: V(v) for k, v in case.items() if k != "reasons"}
    row["reasons"] = [[V(k), V(v)] for k, v in case["reasons"].items()]
    return {**row, "calls": V(calls), "o": o}


def generate() -> dict[str, bytes]:
    rows = [_run(case) for case in CASES]
    header = {"fixture": "handler_claims", "count": len(rows)}
    lines = [dumps_line(header)] + [dumps_line(r) for r in rows]
    return {"handler_claims.jsonl": ("\n".join(lines) + "\n").encode("ascii")}
