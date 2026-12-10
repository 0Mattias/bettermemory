"""Fixtures: `verify_spelling.py` and `verify_layout.py`
(``verify_spelling_layout.jsonl``, ``verify_spelling_layout_python.jsonl``
and ``verify_spelling_layout_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/verify_spelling.rs`` and
``verify_layout.rs``: `git_bool`, `literal_pathspecs`, `Spelled`,
`spelled`, `_held`, `_changed`, `literal_floor`, `_read_blobs` and
`_single_line_assignments`.

``verify_spelling_layout.jsonl`` runs no git and reads no file:
``origin._git``, ``origin.repo_toplevel``, ``_git.run_git``,
``_git.note_failed``, ``gitfile_rule.discovery_refusal`` and
``origin_dates.commit_author_sha_pairs_touching_pathspecs`` are the
row's, and `origin_patch._listed` runs over the scripted ``_git`` with no
memo key. Its first line is a header; each other line has a kind ``k``:

- ``bool``: `git_bool` of ``x`` (null: unset), answer ``r``;
- ``literal``: `literal_pathspecs` of ``names`` with
  ``GIT_LITERAL_PATHSPECS`` set to ``env`` (null: unset);
- ``spelled``: `spelled` from the folder ``cwd`` over ``specs`` with
  ``top``, ``anchor`` and ``since`` (ISO text or null); ``found`` is what
  `repo_toplevel` answers, ``g`` git's answers in order (stdout, or null
  for a failure), ``pairs`` the pairs reader's answers in order (null, or
  ``[instant, sha]`` pairs), ``env`` the literal-pathspec variable;
  ``r`` is ``{"chosen": [[spec, forms]...], "declined": bool}`` (specs in
  code point order) or ``{"raise": class}``;
- ``floor``: `literal_floor` from ``cwd`` with ``top``, over ``shas``,
  ``specs``, ``pathspecs``, ``claims`` (``[kind, rel_path, name]``) and
  ``spell`` (`Spelled.chosen` as pairs); ``blob`` is what ``run_git``
  answers (null, or ``{"rc", "out"}``), ``refusal`` what
  ``discovery_refusal`` does (null, ``refused``, or the class it
  raises); ``r`` is ``{"paths", "commits", "listed"}`` (each sorted),
  null, or ``{"raise": class}``;
- ``assign``: `_single_line_assignments` of ``src`` (text, or
  ``{"hex": ...}`` for bytes UTF-8 does not read), the names sorted.

A ``spelled`` or ``floor`` row also holds ``c``, the calls in order
(``["top", cwd]``, ``["g", cwd, args, stdin, timeout, empty_ok]``,
``["run", cwd, args, stdin, timeout, env]``, ``["pairs", cwd, pathspecs,
toplevel]``, ``["refusal", root]``), and ``failed``, the failures the
thread counted (a scripted failure counts as the real call counts it).
``-O<devnull>`` stands for ``AS_STORED_DIFF``'s last word and
``<devnull>`` for the null device. Text holding a surrogate is a list of
code points. Every row holds on every platform and Python release 3.11
to 3.14: the file is not gated.

``verify_spelling_layout_python.jsonl`` holds what follows the release:
`git_bool` over every code point in five templates (``str.strip``,
``str.lower`` and ``int()`` read the release's Unicode database), written
as a count and the SHA-256 of the answers, and the sources whose parse
the release decides (syntax 3.12 added, the parser's stack). Under
another release it holds its header alone.

``verify_spelling_layout_posix.jsonl`` asks the host's git in a
repository made in a temporary directory, isolated as
`gen_origin_patch` isolates it: a tree holding a name in both its
composed and decomposed forms (written with plumbing under
``core.precomposeUnicode=false``, never as files, since APFS cannot hold
both), and literal claim files whose binding moves to two lines and
back. POSIX only and platform-gated, as ``origin_patch_posix.jsonl`` is.
"""

from __future__ import annotations

import hashlib
import logging
import os
import platform
import subprocess
import tempfile
import unicodedata
from contextlib import AbstractContextManager, ExitStack
from datetime import datetime
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import (
    _git,
    gitfile_rule,
    location_git,
    origin,
    origin_dates,
    origin_history,
    origin_patch,
    verify_layout,
    verify_spelling,
)
from bettermemory.claims import Claim

from ._common import captured_by, has_surrogate, jsonl
from .gen_discovery import _clear_above
from .gen_fs_realpath import refuse_root
from .gen_origin_git import _counts, _Lines
from .gen_origin_gitfiles_attrs import _git as _pinned_git
from .gen_origin_gitfiles_attrs import _memos
from .gen_origin_gitfiles_walk import _machine, _packed
from .gen_origin_patch import batch, ch, mark, raw
from .gen_origin_reach import _environment

_FILE = "verify_spelling_layout.jsonl"
_PYTHON = "verify_spelling_layout_python.jsonl"
_POSIX = "verify_spelling_layout_posix.jsonl"
REPRODUCES = "3.13.13"

A = "a" * 40
B = "b" * 40
C = "c" * 40
Z = "0" * 40
NFC = "caf\u00e9.py"
NFD = unicodedata.normalize("NFD", NFC)
#: Seven components of two forms each: past the bound of 64 spellings.
CAPPED = "/".join(["\u00e9"] * 6 + ["\u00e9.py"])
CAPPED_NFD = unicodedata.normalize("NFD", CAPPED)
BIG = 2 * 1024 * 1024
WHEN = "2001-02-03T04:05:06+00:00"
LATER = "2001-02-03T04:05:07+00:00"


def _t(text: str) -> Any:
    return [ord(c) for c in text] if has_surrogate(text) else text


def _arg(word: str) -> Any:
    return "-O<devnull>" if word == f"-O{os.devnull}" else _t(word)


def _src(data: bytes) -> Any:
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return {"hex": data.hex()}


def _bytes(value: Any) -> bytes:
    if isinstance(value, str):
        return value.encode("utf-8")
    return bytes.fromhex(value["hex"])


def _sha(n: int) -> str:
    return f"{n:040x}"


def frame(*blobs: tuple[str, bytes]) -> bytes:
    """``cat-file --batch``'s answer for each blob."""
    return b"".join(
        f"{name} blob {len(data)}\n".encode("ascii") + data + b"\n"
        for name, data in blobs
    )


def holds(*names: str) -> dict[str, Any]:
    """A ``cat-file --batch-check=%(objectname)`` answer: a hash for each
    asked ``<rev>:<name>`` whose name is among `names`."""
    return {"holds": list(names)}


class _Script:
    def __init__(self, row: dict[str, Any]) -> None:
        self.row = row
        self.g = list(row.get("g", []))
        self.used: list[Any] = []
        self.pairs = list(row.get("pairs", []))
        self.calls: list[Any] = []
        self.failed = 0

    def fail(self) -> None:
        self.failed += 1

    def git(
        self,
        cwd: Any,
        *args: str,
        timeout: float = 1.0,
        empty_ok: bool = False,
        stdin: bytes | None = None,
        **_: Any,
    ) -> str | None:
        text = (stdin or b"").decode("utf-8", "surrogateescape")
        self.calls.append(
            ["g", _t(str(cwd)), [_arg(a) for a in args], _t(text), timeout, empty_ok]
        )
        answer = self.g.pop(0)
        if isinstance(answer, dict):
            asked = [line.split(":", 1)[1] for line in text.split("\n")[:-1]]
            answer = "".join(
                f"{_sha(i + 1)}\n" if name in answer["holds"] else f"x:{name} missing\n"
                for i, name in enumerate(asked)
            )
        self.used.append(answer)
        if answer is None:
            self.fail()
            return None
        out: str = answer.strip()
        if not out and not empty_ok:
            self.fail()
            return None
        return out

    def toplevel(self, cwd: Any) -> Path | None:
        self.calls.append(["top", _t(str(cwd))])
        found = self.row["found"]
        if found is None:
            self.fail()
            return None
        return Path(found)

    def run_git(
        self,
        args: Any,
        *,
        cwd: Any = None,
        stdin: bytes | None = None,
        timeout: float = 1.0,
        text: bool = True,
        env: Any = None,
        **_: Any,
    ) -> Any:
        pinned = len(origin_history.AS_STORED_CONFIG)
        assert tuple(args[:pinned]) == origin_history.AS_STORED_CONFIG
        assert text is False
        envs = {k: "<devnull>" if v == os.devnull else v for k, v in env.items()}
        self.calls.append(
            [
                "run",
                _t(str(cwd)),
                list(args[pinned:]),
                (stdin or b"").decode("ascii"),
                timeout,
                dict(sorted(envs.items())),
            ]
        )
        blob = self.row["blob"]
        if blob is None:
            self.fail()
            return None
        return subprocess.CompletedProcess(
            list(args), blob["rc"], stdout=_bytes(blob["out"]), stderr=b""
        )

    def pairs_of(
        self, cwd: Any, pathspecs: list[str], *, toplevel: Any = None
    ) -> list[tuple[datetime, str]] | None:
        top = None if toplevel is None else _t(str(toplevel))
        self.calls.append(["pairs", _t(str(cwd)), [_t(p) for p in pathspecs], top])
        answer = self.pairs.pop(0)
        if answer is None:
            return None
        return [(datetime.fromisoformat(when), sha) for when, sha in answer]

    def refusal(self, start: str) -> str | None:
        self.calls.append(["refusal", _t(start)])
        how = self.row["refusal"]
        if how is None:
            return None
        if how == "refused":
            return "scripted"
        if how == "ValueError":
            raise ValueError("embedded null byte")
        if how == "PermissionError":
            raise PermissionError(13, "scripted")
        raise AssertionError(how)


def _env(value: str | None) -> AbstractContextManager[Any]:
    if value is None:
        return mock.patch.dict(os.environ, {}, clear=False)
    return mock.patch.dict(os.environ, {"GIT_LITERAL_PATHSPECS": value})


def _without_env() -> None:
    os.environ.pop("GIT_LITERAL_PATHSPECS", None)


def _spelled_answer(found: Any) -> Any:
    return {
        "chosen": [
            [_t(spec), [_t(f) for f in forms]]
            for spec, forms in sorted(found.chosen.items())
        ],
        "declined": found.declined,
    }


def _floor_answer(found: Any) -> Any:
    if found is None:
        return None
    return {
        "paths": sorted(_t(p) for p in found.paths),
        "commits": sorted(found.commits),
        "listed": sorted(_t(p) for p in found.listed),
    }


def _scripted(row: dict[str, Any]) -> dict[str, Any]:
    script = _Script(row)
    with ExitStack() as stack:
        stack.enter_context(_env(row.get("env")))
        if row.get("env") is None:
            _without_env()
        for target, name, value in [
            (origin, "_git", script.git),
            (origin, "repo_toplevel", script.toplevel),
            (_git, "run_git", script.run_git),
            (_git, "note_failed", script.fail),
            (gitfile_rule, "discovery_refusal", script.refusal),
            (
                origin_dates,
                "commit_author_sha_pairs_touching_pathspecs",
                script.pairs_of,
            ),
            (origin_patch, "_memo_key", lambda *a: None),
        ]:
            stack.enter_context(mock.patch.object(target, name, value))
        cwd = Path(row["cwd"])
        top = None if row["top"] is None else Path(row["top"])
        answer: Any
        try:
            if row["k"] == "spelled":
                since = row["since"]
                answer = _spelled_answer(
                    verify_spelling.spelled(
                        cwd,
                        row["specs"],
                        toplevel=top,
                        anchor=row["anchor"],
                        since=None if since is None else datetime.fromisoformat(since),
                    )
                )
            else:
                claims = [Claim(k, p, n, "") for k, p, n in row["claims"]]
                spell = verify_spelling.Spelled(
                    {spec: tuple(forms) for spec, forms in row["spell"]}
                )
                answer = _floor_answer(
                    verify_layout.literal_floor(
                        cwd,
                        row["shas"],
                        row["specs"],
                        row["pathspecs"],
                        claims,
                        spell,
                        toplevel=top,
                    )
                )
        except (UnicodeEncodeError, ValueError, OSError, MemoryError) as e:
            answer = {"raise": type(e).__name__}
    out = {**row, "g": script.used, "r": answer, "c": script.calls}
    out["failed"] = script.failed
    for key in ("specs", "pathspecs", "shas"):
        if key in out:
            out[key] = [_t(s) for s in out[key]]
    for key in ("anchor", "top", "found", "cwd"):
        if isinstance(out.get(key), str):
            out[key] = _t(out[key])
    if "spell" in out:
        out["spell"] = [[_t(s), [_t(f) for f in forms]] for s, forms in out["spell"]]
    if "claims" in out:
        out["claims"] = [[k, _t(p), n] for k, p, n in out["claims"]]
    if out.get("blob") is not None:
        out["blob"] = {"rc": out["blob"]["rc"], "out": _src(_bytes(out["blob"]["out"]))}
    return out


def sp(specs: list[str], **kw: Any) -> dict[str, Any]:
    return {
        "k": "spelled",
        "cwd": "w",
        "specs": specs,
        "top": kw.get("top", "top"),
        "anchor": kw.get("anchor"),
        "since": kw.get("since"),
        "found": kw.get("found"),
        "env": kw.get("env"),
        "g": kw.get("g", []),
        "pairs": kw.get("pairs", []),
    }


def _spelled_rows() -> list[dict[str, Any]]:
    later = [[WHEN, A], [LATER, B]]
    earlier = [[WHEN, A]]
    mixed = "\u00e9e\u0301.py"
    return [
        sp([]),
        sp(["a.py", "b/c.py"], anchor=A),
        sp([NFC]),
        sp([NFD, NFC, NFD, "x.py"]),
        sp([mixed]),
        sp([NFC], anchor=A, g=[holds(NFC)]),
        sp([NFC], anchor=A, g=[holds(NFD)]),
        sp([NFC, NFD], anchor=A, g=[holds(NFC, NFD)]),
        sp([NFC, NFD], anchor=A, g=[holds(NFD)]),
        sp([NFC], anchor=A, g=[None]),
        sp([NFC], anchor=A, g=[""]),
        sp([NFC], anchor=A, g=[f"{A}\n{B}\n"]),
        sp([NFC], anchor=A, g=[f"{'e' * 64}\n"]),
        sp([NFC], anchor=A, g=[f"{A[:39]}\n"]),
        sp([NFC], anchor=A, g=[f"{A.upper()}\n"]),
        sp([NFC], anchor=A, top=None, found="found", g=[holds(NFC)]),
        sp([NFC], anchor=A, top=None, found=None),
        sp([CAPPED], anchor=A, g=[holds(CAPPED_NFD)]),
        sp([CAPPED], anchor=A, g=[holds(CAPPED)]),
        sp([CAPPED], anchor=A, g=[holds()]),
        sp([CAPPED], anchor=A, g=[None]),
        sp([CAPPED, NFC, "x.py"], anchor=A, g=[holds(NFC)]),
        sp([CAPPED, NFC], g=[holds(CAPPED_NFD)]),
        # On dates a held capped spec still reads every form.
        sp([CAPPED], g=[holds(CAPPED)]),
        sp([CAPPED, NFC], g=[holds(CAPPED)], since=WHEN, pairs=[]),
        # An anchor never reads the pairs, even with a time given (none is
        # scripted: a call would fail the row).
        sp([CAPPED], anchor=A, g=[holds()], since=WHEN, pairs=[]),
        sp([CAPPED, NFC], g=[holds()]),
        sp([CAPPED], g=[holds()], since=WHEN, pairs=[later]),
        sp([CAPPED], g=[holds()], since=WHEN, pairs=[earlier]),
        sp([CAPPED], g=[holds()], since="2001-02-03T04:05:06", pairs=[later]),
        sp([CAPPED], g=[holds()], since="2001-02-03T06:05:06+02:00", pairs=[later]),
        sp([CAPPED], g=[holds()], since="2001-02-03T05:05:06+02:00", pairs=[later]),
        sp([CAPPED], g=[holds()], since=WHEN, pairs=[None]),
        sp([CAPPED], g=[holds()], since=WHEN, pairs=[[]]),
        sp([CAPPED], g=[None], since=WHEN, pairs=[later]),
        sp([CAPPED], g=[holds()], since=WHEN, pairs=[later], env="1"),
        sp([CAPPED], g=[holds()], since=WHEN, pairs=[later], env=" Yes "),
        sp([CAPPED], top=None, found=None, since=WHEN, pairs=[later]),
        sp([CAPPED], top=None, found="found", g=[holds()], since=WHEN, pairs=[later]),
        sp([CAPPED, CAPPED_NFD], g=[holds()], since=WHEN, pairs=[earlier, later]),
        sp(["caf\u00e9\n.py"], anchor=A),
        sp(["caf\u00e9\r.py", NFC], anchor=A, g=[holds(NFC)]),
        sp(["caf\u00e9\udc80.py"], anchor=A),
        sp(["caf\u00e9\udc80.py", NFC], anchor=A, g=[holds()]),
        sp([NFC], anchor="a\ud800", g=[]),
        sp([NFC], anchor="caf\u00e9", g=[holds(NFD)]),
        sp(["\uac00.py"], anchor=A, g=[holds("\u1100\u1161.py")]),
        sp(["\ufb01.py"], anchor=A),
    ]


def fl(claims: list[list[str]], g: list[Any], **kw: Any) -> dict[str, Any]:
    return {
        "k": "floor",
        "cwd": "w",
        "top": kw.get("top", "top"),
        "found": kw.get("found"),
        "shas": kw.get("shas", [A, B]),
        "specs": kw.get("specs", ["a.py", NFC]),
        "pathspecs": kw.get("pathspecs", [":(literal)a.py"]),
        "claims": claims,
        "spell": kw.get("spell", []),
        "g": g,
        "blob": kw.get("blob"),
        "refusal": kw.get("refusal"),
    }


X1, X2, X3, X4, X5 = (_sha(n) for n in range(0x11, 0x16))
ONE = b"X = 1\nY = 2\n"
TWO = b"X = (\n    1)\nY = 2\n"
LIT = [["literal", "a.py", "X"]]
WIN = raw(mark(A), ch("100644", "100644", X1, X2, "M", "a.py"))
WIN2 = raw(
    mark(A),
    ch("100644", "100644", X1, X2, "M", "a.py"),
    mark(B.upper()),
    ch("100644", "000000", X2, Z, "D", "a.py"),
    ch("100644", "100644", X3, X4, "M", "b.py"),
)


def _blob(*blobs: tuple[str, bytes], rc: int = 0, extra: bytes = b"") -> dict[str, Any]:
    return {"rc": rc, "out": _src(frame(*blobs) + extra)}


def _floor_rows() -> list[dict[str, Any]]:
    sizes = batch((X1, len(ONE)), (X2, len(ONE)))
    both = _blob((X1, ONE), (X2, ONE))
    budget = [_sha(0x100 + n) for n in range(17)]
    many = raw(
        mark(A),
        *(ch("100644", "100644", Z, b, "A", f"m{i}.py") for i, b in enumerate(budget)),
    )
    claims_many = [["literal", f"m{i}.py", "X"] for i in range(17)]
    specs_many = [f"m{i}.py" for i in range(17)]
    return [
        fl([], []),
        fl([["symbol", "a.py", "X"], ["path", "a.py", ""]], []),
        fl([["literal", "z.py", "X"]], []),
        fl(LIT, [], top=None, found=None),
        fl(LIT, [None]),
        fl(LIT, [WIN, sizes], blob=both),
        fl(LIT, [WIN, sizes], top=None, found="found", blob=both),
        fl(LIT, [WIN, sizes], blob=_blob((X1, ONE), (X2, TWO))),
        fl(LIT, [WIN, sizes], blob=_blob((X1, TWO), (X2, ONE))),
        fl([*LIT, ["literal", "a.py", "Y"]], [WIN, sizes], blob=both),
        fl([*LIT, ["literal", "a.py", "Z"]], [WIN, sizes], blob=both),
        fl(
            [*LIT, ["literal", "b.py", "X"]],
            [WIN2, batch((X1, 12), (X2, 12), (X3, 12), (X4, 12))],
            specs=["a.py", "b.py"],
            blob=_blob((X1, ONE), (X2, ONE), (X3, ONE), (X4, TWO)),
        ),
        fl(
            LIT,
            [raw(mark(A), ch("100644", "120000", X1, X2, "T", "a.py")), sizes],
            blob=both,
        ),
        fl(
            LIT,
            [WIN, batch((X1, len(ONE)), (X2, "missing")), batch((X2, len(ONE)))],
            blob=both,
        ),
        fl(LIT, [WIN, batch((X1, len(ONE)), (X2, "missing")), batch((X2, "missing"))]),
        fl(LIT, [WIN, batch((X1, len(ONE)), (X2, "missing")), None]),
        fl(LIT, [WIN, batch((X1, len(ONE)), (X2, "missing")), ""]),
        fl(LIT, [WIN, batch((X1, len(ONE)), (X2, BIG + 1))]),
        fl(LIT, [WIN, batch((X1, len(ONE)), (X2, BIG))], blob={"rc": 1, "out": ""}),
        fl(LIT, [WIN, batch((X1, len(ONE)), (X2, int("9" * 45)))]),
        fl(
            LIT,
            [
                raw(mark(A), ch("100644", "000000", X1, Z, "D", "a.py")),
                batch((X1, len(ONE))),
            ],
            blob=_blob((X1, ONE)),
        ),
        fl(LIT, [raw(mark(A), ch("100644", "100644", X1, X2, "M", "other.py")), sizes]),
        fl(LIT, [raw(mark(A)), ""]),
        fl(LIT, [WIN, sizes], blob=None),
        fl(LIT, [WIN, sizes], blob=_blob((X1, ONE), (X2, ONE), rc=128)),
        fl(LIT, [WIN, sizes], blob=_blob((X1, ONE))),
        fl(LIT, [WIN, sizes], blob=_blob((X1, ONE), (X2, ONE), extra=b"\n")),
        fl(
            LIT,
            [WIN, sizes],
            blob={
                "rc": 0,
                "out": _src(
                    frame((X1, ONE)) + f"{X2} blob {len(ONE)}\n".encode() + ONE
                ),
            },
        ),
        fl(
            LIT,
            [WIN, sizes],
            blob={
                "rc": 0,
                "out": _src(
                    frame((X1, ONE))
                    + f"{X2} blob {len(ONE)}\n".encode()
                    + ONE[:-1]
                    + b"\n\n"
                ),
            },
        ),
        fl(LIT, [WIN, sizes], blob={"rc": 0, "out": _src(frame((X2, ONE), (X1, ONE)))}),
        fl(
            LIT,
            [WIN, sizes],
            blob={"rc": 0, "out": _src(f"{X1} missing\n".encode() + frame((X2, ONE)))},
        ),
        fl(LIT, [WIN, sizes], blob={"rc": 0, "out": ""}),
        fl(
            LIT,
            [WIN, sizes],
            blob=_blob((X1, b"X = 1\n\xff\n"), (X2, b"# \xff\nX = 1\n")),
        ),
        fl(LIT, [WIN, sizes], refusal="refused"),
        fl(LIT, [WIN, sizes], refusal="ValueError"),
        fl(LIT, [WIN, sizes], refusal="PermissionError"),
        fl(
            LIT,
            [
                raw(mark(A), ch("100644", "100644", "abc", X2, "M", "a.py")),
                batch(("abc", 3), (X2, 3)),
            ],
        ),
        fl(
            [["literal", NFC, "X"]],
            [raw(mark(A), ch("100644", "100644", X1, X2, "M", NFD)), sizes],
            spell=[[NFC, [NFC, NFD]]],
            blob=both,
        ),
        fl(
            [["literal", NFD, "X"]],
            [raw(mark(A), ch("100644", "100644", X1, X2, "M", NFC)), sizes],
            spell=[[NFD, []]],
        ),
        fl(
            claims_many[:16],
            [many, batch(*((b, BIG) for b in budget))],
            specs=specs_many,
            blob={"rc": 1, "out": ""},
        ),
        fl(
            claims_many,
            [many, batch(*((b, BIG if i < 16 else 1) for i, b in enumerate(budget)))],
            specs=specs_many,
        ),
        fl(LIT, [WIN, sizes], top="caf\udcff", blob=both),
    ]


#: Sources whose parse answer every release 3.11 to 3.14 gives alike.
_SOURCES: list[bytes] = [
    b"",
    b"x = 1\n",
    b"x = 1",
    b"x=1\ny=2\n",
    b"x = (\n 1)\n",
    b"x = 1; y = 2\n",
    b"x = 1 ; y = 2\n",
    b"x = 1;\n",
    b"x = y = 1\n",
    b"x, y = 1, 2\n",
    b"(x) = 1\n",
    b"[x] = [1]\n",
    b"x.a = 1\n",
    b"x[0] = 1\n",
    b"x: int = 1\n",
    b"x: int\nx = 1\n",
    b"x += 1\nx = 2\n",
    b"x = 1\nx = (\n2)\n",
    b"x = (\n1)\nx = 2\n",
    b"x = 1\nx = 2\n",
    b"x = 1\n  y = 2\n",
    b"  x = 1\n",
    b"if True:\n    x = 1\n",
    b"if True:\n    x = 1\nx = (\n2)\n",
    b"def f():\n    x = 1\nx = 2\n",
    b"async def f():\n    x = 1\nx = 2\n",
    b"class C:\n    x = 1\ny = 2\n",
    b"@d\ndef f(): pass\nx = 1\n",
    b"try:\n    x = 1\nexcept E:\n    pass\nfinally:\n    pass\ny = 2\n",
    b"with a as b:\n    pass\nx = 1\n",
    b"for i in r:\n    pass\nelse:\n    x = 1\nx = 2\n",
    b"while 1:\n    break\nx = 1\n",
    b"match x:\n    case 1:\n        y = 2\nz = 3\n",
    b"match = 1\ncase = 2\n",
    b"x = \\\n    1\n",
    b"x = '''a\nb'''\ny = 1\n",
    b"x = 'a' \\\n 'b'\n",
    b"x = 1 # c\n",
    b"# c\nx = 1\n",
    b"\n\nx = 1\n",
    b"x = [\n]\ny = []\n",
    b"x = {}  # dict\n",
    b"global x\nx = 1\n",
    b"import os\nx = 1\n",
    b"from a import b\nx = 1\n",
    b"x = yield\n",
    b"x = await y\n",
    b"del x\nx = 1\n",
    b"x = *a,\n",
    b"x = lambda: 1\n",
    b"x = 1 if y else 2\n",
    b"x = f'{a!r:>{w}}'\ny = 1\n",
    "\u00fc = 1\n".encode(),
    "\ufb01 = 1\nfi = (\n2)\n".encode(),
    "x\u00a0= 1\n".encode(),
    b"x = 1\x0cy = 2\n",
    b"x = 1\n\x0cy = 2\n",
    b"x = 1\r\ny = (\r\n2)\r\nz = 3\r\n",
    b"x = 1\ry = 2\rz = (\r3)\r",
    b"x = 1\r",
    b"x = (\n",
    b"x = 1 +\n",
    b"x = 'a\n",
    b"x = 1\x00\n",
    b"print 'hi'\nx = 1\n",
    b"print x\nx = 0777\n",
    b"x = 1e5j_\n",
    b'x = "\\N{bogus}"\n',
    b"if 1:\n\tx = 1\n        y = 2\nz = 3\n",
    b"\xef\xbb\xbfx = 1\n",
    b"\xef\xbb\xbf\xef\xbb\xbfx = 1\n",
    b"\xef\xbb\xbf# coding: utf-8\nx = 1\n",
    b"\xef\xbb\xbf# coding: utf_8_sig\nx = 1\n",
    b"\xef\xbb\xbf# coding: latin-1\nx = 1\n",
    b"\xef\xbb\xbf# coding: bogus\nx = 1\n",
    b"# -*- coding: latin-1 -*-\nn\xe9 = 1\n",
    b"#!/usr/bin/env python\n# vim: set fileencoding=ISO_8859_1 :\nx = '\xe9'\n",
    b"x = 1\n# coding: latin-1\ny = '\xe9'\n",
    b"\n# coding=latin-1\nx = '\xff'\n",
    b"\n\n# coding: latin-1\nx = '\xff'\n",
    b"#coding:Latin-1-x\nx = '\xff'\n",
    b"# coding: utf-8\nx = '\xff'\n",
    b"# coding: UTF-8-strict\nx = 1\n",
    b"# coding:\nx = 1\n",
    b"# coding:\tlatin-1\nX = '\xe9'\n",
    b"# coding: utf8\nX = 1\n",
    b"# coding: UTF8\nX = 1\n",
    b"# -*- coding: latin1 -*-\nX = '\xe9'\n",
    b"# coding: l1\nX = '\xe9'\n",
    b"# coding: iso8859-1\nX = '\xe9'\n",
    b"# coding: cp819\nX = '\xe9'\n",
    b"# coding: utf8\nX = 1 # \xff\n",
    b"# coding: utf8\nX = '\xed\xa0\x80'\n",
    b"\xef\xbb\xbf# coding: utf8\nX = 1\n",
    b"x = '\xff'\n",
    b"x = f'\xff'\n",
    b"x = b'\xff'\n",
    b"\xffx = 1\n",
    b"print 1\nx = '\\N{bogus}'\ny = '\xff'\n",
    b"[" * 150 + b"$",
    b"x = 1\n" + b"[" * 150 + b"$",
    b"[" * 150 + b"\xff",
    b"x = " + b"(" * 201 + b"1" + b")" * 201 + b"\n",
]

#: Sources whose answer the release decides: the type parameters and
#: statement 3.12 added, an f-string 3.12 reads, bytes UTF-8 does not read
#: in a comment (3.13 reads past them, 3.14 refuses them), and the
#: parser's stack (MemoryError past it).
_RELEASE_BOUND: list[bytes] = [
    b"x = 1 # \xff\n",
    b"x = 1\n# \xed\xa0\x80\ny = 2\n",
    b"x = (1 # \xff\n)\n",
    b"type X = int\nx = 1\n",
    b"def f[T](): pass\nx = 1\n",
    b"x = f'{f\"{1}\"}'\ny = 1\n",
    b"x = 1\ny = " + b"-" * 6000 + b"1\n",
    b"x = 1\ny = " + b"-" * 6000 + b"1 'abc\n",
    b"x = 1\ny = " + b"-" * 6000 + b"1 \xff\n",
]


def _assign(source: bytes) -> dict[str, Any]:
    try:
        answer: Any = sorted(verify_layout._single_line_assignments(source))
    except MemoryError:
        answer = {"raise": "MemoryError"}
    return {"k": "assign", "src": _src(source), "r": answer}


_BOOLS: list[str | None] = [
    None,
    "",
    " ",
    "true",
    "TRUE",
    " True\n",
    "yes",
    "on",
    "On",
    "off",
    "false",
    "no",
    "1",
    "0",
    "00",
    "-1",
    "+0",
    " 2 ",
    "1_0",
    "0_0",
    "1__0",
    "_1",
    "0x1",
    "1.0",
    "t",
    "y",
    "truex",
    "\u00a0yes\u2003",
    "\u0661",
    "\u0660",
    "\uff11",
    "1" * 4300,
    "0" * 4300,
    "1" * 4301,
    "0" * 4301,
]


def _spelt(x: str | None) -> Any:
    """`x`, or a long run of one character as ``{"repeat", "count"}``."""
    if x is not None and len(x) > 100 and len(set(x)) == 1:
        return {"repeat": x[0], "count": len(x)}
    return x


def _bool_rows() -> list[dict[str, Any]]:
    return [
        {"k": "bool", "x": _spelt(x), "r": verify_spelling.git_bool(x)} for x in _BOOLS
    ]


def _literal_rows() -> list[dict[str, Any]]:
    rows = []
    for names in [[], ["a.py"], ["a.py", ":(glob)**", "src/foo[1].py", NFD]]:
        for env in [None, "", "1", "0", "true", "no"]:
            with _env(env):
                if env is None:
                    _without_env()
                answer = verify_spelling.literal_pathspecs(names)
            rows.append({"k": "literal", "names": names, "env": env, "r": answer})
    return rows


def generate() -> dict[str, bytes]:
    rows: list[Any] = [*_bool_rows(), *_literal_rows()]
    rows += [_scripted(row) for row in _spelled_rows()]
    rows += [_scripted(row) for row in _floor_rows()]
    rows += [_assign(source) for source in _SOURCES]
    header = {
        "fixture": "verify_spelling_layout",
        "rows": len(rows),
        "max_module_bytes": BIG,
        "max_patch_stream_bytes": origin_patch.MAX_PATCH_STREAM_BYTES,
    }
    return {_FILE: jsonl([header, *rows])}


#: The templates the release's sweep fills with each code point.
TEMPLATES = ["{c}", "{c}yes{c}", "TRU{c}", "{c}1", "1{c}"]


def _running() -> str:
    return platform.python_version()


def _sweep() -> dict[str, Any]:
    answers = bytearray()
    for cp in range(0x110000):
        c = chr(cp)
        for template in TEMPLATES:
            answers.append(
                0x31 if verify_spelling.git_bool(template.format(c=c)) else 0x30
            )
    return {
        "k": "bool_sweep",
        "templates": TEMPLATES,
        "count": len(answers),
        "digest": hashlib.sha256(bytes(answers)).hexdigest(),
    }


def generate_python() -> dict[str, bytes]:
    header: dict[str, Any] = {
        "fixture": "verify_spelling_layout_python",
        "python": REPRODUCES,
    }
    if _running() != REPRODUCES:
        # Declined: the rows are 3.13.13's alone.
        header["declined"] = _running()
        return {_PYTHON: jsonl([header])}
    rows = [_sweep(), *(_assign(source) for source in _RELEASE_BOUND)]
    header["rows"] = len(rows)
    return {_PYTHON: jsonl([header, *rows])}


#: The repository: `c1` holds the twins (written with plumbing) and the
#: literal files, `c2` moves `conf.py`'s binding to two lines and adds
#: `ok.py`'s second version, `c3` moves it back.
_STEPS: list[list[Any]] = [
    ["git", ".", "init", "-q", "-b", "trunk", "repo"],
    ["git", "repo", "config", "core.precomposeUnicode", "false"],
    ["file", "blob1", "twin composed\n"],
    ["file", "blob2", "twin decomposed\n"],
    ["file", "conf1", "X = 1\nY = 2\n"],
    ["file", "conf2", "X = (\n    1)\nY = 2\n"],
    ["file", "ok1", "X = 1\n"],
    ["file", "ok2", "X = 2\n"],
    ["set", "b1", "repo", "hash-object", "-w", "<root>/blob1"],
    ["set", "b2", "repo", "hash-object", "-w", "<root>/blob2"],
    ["set", "f1", "repo", "hash-object", "-w", "<root>/conf1"],
    ["set", "f2", "repo", "hash-object", "-w", "<root>/conf2"],
    ["set", "o1", "repo", "hash-object", "-w", "<root>/ok1"],
    ["set", "o2", "repo", "hash-object", "-w", "<root>/ok2"],
    ["git", "repo", "update-index", "--add", "--cacheinfo", f"100644,<b1>,{NFC}"],
    ["git", "repo", "update-index", "--add", "--cacheinfo", f"100644,<b2>,{NFD}"],
    ["git", "repo", "update-index", "--add", "--cacheinfo", "100644,<f1>,conf.py"],
    ["git", "repo", "update-index", "--add", "--cacheinfo", "100644,<o1>,ok.py"],
    ["set", "t1", "repo", "write-tree"],
    ["set", "c1", "repo", "commit-tree", "<t1>", "-m", "c1"],
    ["git", "repo", "update-index", "--cacheinfo", "100644,<f2>,conf.py"],
    ["git", "repo", "update-index", "--cacheinfo", "100644,<o2>,ok.py"],
    ["set", "t2", "repo", "write-tree"],
    ["set", "c2", "repo", "commit-tree", "<t2>", "-p", "<c1>", "-m", "c2"],
    ["git", "repo", "update-index", "--cacheinfo", "100644,<f1>,conf.py"],
    ["git", "repo", "update-index", "--force-remove", NFD],
    ["set", "t3", "repo", "write-tree"],
    ["set", "c3", "repo", "commit-tree", "<t3>", "-p", "<c2>", "-m", "c3"],
    ["git", "repo", "update-ref", "HEAD", "<c3>"],
]

#: Each query: ``["spelled", specs, anchor tag or null]`` or ``["floor",
#: shas as tags, specs, claims]``.
_QUERIES: list[list[Any]] = [
    ["spelled", [NFC, NFD], "c1"],
    ["spelled", [NFC, NFD], "c3"],
    ["spelled", [NFD], "c3"],
    ["spelled", [CAPPED], "c1"],
    ["spelled", [CAPPED, NFC], None],
    [
        "floor",
        ["c2", "c3"],
        ["conf.py", "ok.py"],
        [["literal", "conf.py", "X"], ["literal", "ok.py", "X"]],
    ],
    ["floor", ["c3"], ["conf.py"], [["literal", "conf.py", "Y"]]],
    ["floor", ["c2"], [NFC], [["literal", NFC, "X"]]],
]


def _posix() -> bytes:
    from .gen_origin_pathspecs import HOME, _home

    run = subprocess.run
    with tempfile.TemporaryDirectory() as folder:
        root = Path(os.path.realpath(folder))
        _clear_above(str(root))
        environment = _environment(root)
        tick = [0]
        names: dict[str, str] = {}

        def put(text: str) -> str:
            text = text.replace("<root>", str(root))
            for name, value in names.items():
                text = text.replace(f"<{name}>", value)
            return text

        def git(at: str, *args: str) -> str:
            env = dict(environment)
            stamp = f"2001-02-03T04:05:{tick[0]:02d}Z"
            env.update(GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp)
            done = run(
                ["git", "-c", f"core.hooksPath={os.devnull}", *map(put, args)],
                cwd=root / at,
                env=env,
                capture_output=True,
                check=True,
            )
            return done.stdout.decode("utf-8")

        for op, *args in _STEPS:
            if op == "git":
                git(*args)
            elif op == "set":
                names[args[0]] = git(*args[1:]).strip()
            elif op == "file":
                (root / args[0]).write_bytes(args[1].encode("utf-8"))
            else:
                raise AssertionError(op)
            tick[0] += 1

        def call(command: list[str], **kw: Any) -> Any:
            env = dict(environment)
            env.update(kw.get("env") or {})
            env.update(origin_history.AS_STORED_ENV)
            return run(command, **{**kw, "env": env})

        repo = root / "repo"

        def ask(query: list[Any]) -> Any:
            if query[0] == "spelled":
                _, specs, anchor = query
                found = verify_spelling.spelled(
                    repo, specs, toplevel=repo, anchor=names.get(anchor)
                )
                return _spelled_answer(found)
            _, shas, specs, claims = query
            commits = [names[s] for s in shas]
            spell = verify_spelling.spelled(
                repo, specs, toplevel=repo, anchor=commits[0]
            )
            pathspecs = verify_spelling.literal_pathspecs(spell.names(specs))
            return _floor_answer(
                verify_layout.literal_floor(
                    repo,
                    commits,
                    specs,
                    pathspecs,
                    [Claim(k, p, n, "") for k, p, n in claims],
                    spell,
                    toplevel=None,
                )
            )

        answers = []
        for query in _QUERIES:
            origin_patch._clear_memo()
            contexts: list[AbstractContextManager[Any]] = [
                _counts(),
                _machine(root),
                _pinned_git(),
                _memos(),
                _packed(),
                _home(root, HOME),
                captured_by(_git.log, _Lines(), logging.DEBUG),
                captured_by(origin.log, _Lines(), logging.DEBUG),
                mock.patch.object(
                    location_git,
                    "_machine_configs",
                    return_value=(str(root / "machine"),),
                ),
                mock.patch.object(location_git, "_STAMPED_READS", {}),
                mock.patch.object(location_git, "_FRESH_READS", {}),
                mock.patch("subprocess.run", call),
                mock.patch.dict(os.environ, {}, clear=False),
            ]
            with ExitStack() as stack:
                for context in contexts:
                    stack.enter_context(context)
                _without_env()
                answers.append(
                    [
                        [_t(q) if isinstance(q, str) else q for q in query],
                        ask(query),
                        origin.failed_git_calls(),
                    ]
                )
            origin_patch._clear_memo()
        commits = {name: names[name] for name in ("c1", "c2", "c3")}
        data = jsonl(
            [{"queries": len(answers), "commits": commits, "steps": _STEPS}, *answers]
        )
        return data.replace(str(root).encode(), b"<root>")


def generate_posix() -> dict[str, bytes]:
    refuse_root()
    return {_POSIX: _posix()}


__all__ = ["generate", "generate_posix", "generate_python"]
