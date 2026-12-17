"""Fixtures: a git directory's format from its files, and the trust of a
``commondir``, as `gitfile_rule` reads them (``gitfile_trust.jsonl``,
``gitfile_trust_python.jsonl``).

Unit 3 (``native/.../gitfile_rule/trust.rs``) ports `gitfile_rule.tree_format`,
`_common_format`, `object_format_at`, `reads_worktree_config`,
`_tree_refusal`, `own_refusal`, `inside_reading`, `_common_of`,
`_commondir`, `_foreign_commondir`, `_registered` and `_is_git_directory`;
this pins each to the reference's own function on real trees.

Each case is a tree written in a fresh directory of the scratch world and
entered (``chdir``; its real path is the root), then each query answered
with the git on PATH replaced by data: ``"gv"`` the release
`_git_is_at_least` reads (default 2.54) and `_reads_compat` True. Lines:
a header, then one per case: the tree (``"f"`` files, a text with
``<root>`` for the case's directory, or ``{"x": char, "n": count}`` after
an optional ``"p"`` prefix, or ``{"hex": bytes}``; ``"d"``; ``"l"``;
``"m"`` modes), and ``"q"``: one answer a query ``op:args`` (split at
``|``, a path relative to the case's directory or under ``<root>``):

- ``f`` `tree_format(path)`: ``{"why": text}`` or ``{"wt": path, "bare": b}``;
- ``o`` `own_refusal(dotgit, directory)` and ``I`` `inside_reading(path)`:
  a refusal is ``{"why": text, "u": FormatUnknown}``;
- ``w`` `reads_worktree_config(common)`, ``a`` `object_format_at(common)`;
- ``c`` `_common_of(path)` with ``GIT_COMMON_DIR`` the second argument
  (absent: unset); ``n`` `_commondir(path)`; ``F``
  `_foreign_commondir(path)`; ``r`` `_registered(path, common)`; ``i``
  `_is_git_directory(path)` with ``GIT_COMMON_DIR`` likewise.

A path or text answered is spelled with the case's directory as
``<scratch>`` (one over 256 bytes as ``{"n": length, "sha256": digest}``). An exception is ``{"e": class}`` with ``"n"`` the errno's
name for an OSError.

Which file a query goes in is decided by its input: an ``f``, ``o`` or
``I`` query (whose `_git_common` resolves strictly) of a tree whose
links, query paths or ``commondir`` texts have an empty, ``.`` or ``..``
part goes in the Python-gated file (`gen_fs_realpath.strict_gated`).
Gates: POSIX only (links, modes). No FIFO or socket. Nothing depends on
root (`refuse_root`), the umask, the host's users, home, the
environment (``GIT_COMMON_DIR`` is set per query and cleared
otherwise), case folding, ``listdir``'s order or the scratch path.

Stated difference ENG-342: an ``n``, ``c``, ``F`` or ``i`` query whose
answer the corrected ``_commondir`` (`_eng_342_commondir`) changes holds
the corrected answer under ``"v"``, the reference's under
``"reference"`` and ``"difference": "ENG-342"``; the header names it under
``"stated_differences"``. No such query walks a regular file before a dot
part, so 3.11's strict walk answers as 3.13's and the rows stay ungated.

``gitfile_trust_git_posix.jsonl`` (POSIX only; written only where the
git on PATH is 2.54.0, and otherwise left as committed) pins git's own
``rev-parse --git-common-dir`` over the same kinds of ``commondir`` text
beside this build's classification of each (`_git_common`: missing,
named or dies). ``gitfile_fifo_posix.jsonl`` (POSIX only) pins the
reads on membership's path that the reference waits on at a FIFO
(ENG-337): each run in a child under a two-second alarm, recorded as
``"waits"``, this build's answer beside.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import patch

from bettermemory import gitdir_pin
from bettermemory import gitfile_rule as g

from . import _sandbox
from ._common import jsonl
from .gen_fs_realpath import (
    Tree,
    _b,
    check_length,
    check_parent_of_file,
    refuse_root,
    strict_gated,
)
from .gen_fs_stat import _error

HEAD = "ref: refs/heads/main\n"
_GOLDEN = Path(__file__).parent / "golden"

#: The reference's defects this build corrects, by id (README: the rule a
#: .git entry is followed by).
STATED_DIFFERENCES = {
    "ENG-342": (
        "_commondir: where git reads commondir as naming a directory, that "
        "directory (bytes kept, only trailing CR and LF cut, resolved through "
        "links), the reference's spelling kept where it names the same object; "
        "where git dies or there is no file, the reference's answer"
    ),
}
FIFO_DIFFERENCES = {
    "ENG-337": (
        "a FIFO read on membership's path (a worktree's gitdir, commondir, a "
        "pin record) reads as nothing at once; the reference's open waits "
        "for a writer"
    ),
}


class Case(Tree):
    def __init__(self, queries: list[str], *, gv: str = "2.54", **kw: Any) -> None:
        super().__init__(queries, **kw)
        self.gv = gv

    def record(self) -> dict[str, Any]:
        out = super().record()
        if self.gv != "2.54":
            out["gv"] = self.gv
        return out


def _repo(name: str, config: str | None = None) -> dict[str, Any]:
    files: dict[str, Any] = {
        f"{name}/HEAD": HEAD,
        f"{name}/objects/.keep": "",
        f"{name}/refs/.keep": "",
    }
    if config is not None:
        files[f"{name}/config"] = config
    return files


def _fmt(name: str) -> list[str]:
    return [
        f"f:<root>/{name}",
        f"o:<root>/{name}|<root>",
        f"I:<root>/{name}",
        f"w:<root>/{name}",
        f"a:<root>/{name}",
    ]


FORMATS = {
    "none": None,
    "nover": "[core]\n\tworktree = <root>/elsewhere\n\tbare = true\n",
    "v0": "[core]\n\trepositoryformatversion = 0\n\tworktree = <root>/elsewhere\n",
    "v0here": "[core]\n\trepositoryformatversion = 0\n\tworktree = <root>\n",
    "v0rel": "[core]\n\trepositoryformatversion = 0\n\tworktree = ..\n",
    "v0bare": "[core]\n\trepositoryformatversion = 0\n\tbare = yes\n\tworktree = <root>\n",
    "v0badbare": "[core]\n\trepositoryformatversion = 0\n\tbare = maybe\n",
    "v0emptywt": "[core]\n\trepositoryformatversion = 0\n\tworktree =\n",
    "v0nowt": "[core]\n\trepositoryformatversion = 0\n\tworktree\n",
    "v0nul": "[core]\n\trepositoryformatversion = 0\n\tworktree = <root>\x00x\n",
    "v1": "[core]\n\trepositoryformatversion = 1\n\tworktree = <root>/elsewhere\n",
    "v2": "[core]\n\trepositoryformatversion = 2\n",
    "vneg": "[core]\n\trepositoryformatversion = -5\n\tworktree = <root>/elsewhere\n",
    "vhuge": "[core]\n\trepositoryformatversion = 99999999999999999999\n",
    "vk": "[core]\n\trepositoryformatversion = 1k\n",
    "vnan": "[core]\n\trepositoryformatversion = one\n",
    "vdup": "[core]\n\trepositoryformatversion = 2\n\trepositoryformatversion = 0\n",
    "vdup2": "[core]\n\trepositoryformatversion = 0\n\trepositoryformatversion = 2\n",
    "v0noop": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tnoop = x\n",
    "v0ofmt": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tobjectformat = sha256\n",
    "v1ofmt": "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectformat = sha256\n",
    "v1badofmt": "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectformat = md5\n",
    "v1unknown": "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tfrobnicate = 1\n",
    "v0unknown": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tfrobnicate = 1\n",
    "noverext": "[extensions]\n\tobjectformat = sha256\n\tfrobnicate = 1\n",
    "v1wtc": "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tworktreeConfig = true\n",
    "v0wtc": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tworktreeconfig\n",
    "v0wtcbad": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tworktreeconfig = sure\n",
    "vnegwtc": "[core]\n\trepositoryformatversion = -2\n[extensions]\n\tworktreeconfig = true\n",
    "include": "[include]\n\tpath = more\n[core]\n\trepositoryformatversion = 0\n",
    "crlf": "[core]\r\n\trepositoryformatversion = 0\r\n\tworktree = <root>/elsewhere\r\n",
    "spaced": "[core]\n\trepositoryformatversion = 0\n\tworktree = <root>/a\tb\n",
    "unparsed": "[core\n\trepositoryformatversion = 0\n",
    "locked": "[core]\n\trepositoryformatversion = 0\n",
    "wtcbare": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tworktreeconfig\n",
    "wtcparse": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tworktreeconfig\n",
    "wtcnowt": "[core]\n\trepositoryformatversion = 0\n[extensions]\n\tworktreeconfig\n",
    "noverwtc": "[extensions]\n\tworktreeconfig = true\n",
    "v0nothing": "[core]\n\trepositoryformatversion = 0\n\tworktree = <root>/nothing\n",
    "ucd": "[core]\n\trepositoryformatversion = 0\n",
    "vneg2ofmt": "[core]\n\trepositoryformatversion = -2\n[extensions]\n\tobjectformat = sha256\n",
    "vneg3ofmt": "[core]\n\trepositoryformatversion = -3\n[extensions]\n\tobjectformat = sha256\n",
    "vneg1ofmt": "[core]\n\trepositoryformatversion = -1\n[extensions]\n\tobjectformat = sha256\n",
    "bare/.git": "[core]\n\trepositoryformatversion = 0\n\tbare = true\n",
    "x.git": "[core]\n\trepositoryformatversion = 0\n",
    "bare.git": "[core]\n\trepositoryformatversion = 0\n\tbare = true\n",
}


def _trees() -> Iterator[Case]:
    files: dict[str, Any] = {}
    queries: list[str] = []
    for name, config in FORMATS.items():
        files |= _repo(name, config)
        queries += _fmt(name)
    files |= {
        "include/more": "[core]\n\trepositoryformatversion = 2\n\tworktree = /x\n",
        "v1wtc/config.worktree": "[core]\n\tworktree = <root>\n\tbare = false\n",
        "v0wtc/config.worktree": "[core]\n\tbare = true\n",
        "v0wtcbad/config.worktree": "[core]\n\tbare = true\n",
        "vnegwtc/config.worktree": "[core]\n\tbare = true\n",
        "wtcbare/config.worktree": "[core]\n\tbare = maybe\n",
        "wtcparse/config.worktree": "[core\n",
        "wtcnowt/config.worktree": "[core]\n\tworktree\n",
        "ucd/commondir": "",
        "elsewhere/x": "",
        "dirconf/HEAD": HEAD,
        "dirconf/config/x": "",
        "a\tb/x": "",
    }
    queries += _fmt("dirconf") + [
        "f:none",
        "o:none|.",
        "I:<root>/.git",
        "f:unparsed",
        "f:locked",
    ]
    files |= _repo(".git", "[core]\n\trepositoryformatversion = 0\n")
    # A linked worktree's git directory: its own config.worktree under
    # worktreeConfig in the common config, and a commondir by an absolute
    # path with no dot part (the strict walk's ungated shape).
    files |= _repo(
        "main",
        "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tworktreeconfig = true\n",
    )
    files |= {
        "main/worktrees/wt/HEAD": HEAD,
        "main/worktrees/wt/commondir": "<root>/main\n",
        "main/worktrees/wt/config.worktree": "[core]\n\tworktree = <root>/elsewhere\n",
        "main/worktrees/wt2/HEAD": HEAD,
        "main/worktrees/wt2/commondir": "<root>/main",
    }
    files |= _repo(
        "plain", "[core]\n\trepositoryformatversion = 0\n\tworktree = <root>\n"
    )
    files |= {
        "plain/worktrees/p/HEAD": HEAD,
        "plain/worktrees/p/commondir": "<root>/plain",
        "plain/worktrees/p/config.worktree": "[core]\n\tworktree = <root>\n",
    }
    queries += [
        "f:<root>/main/worktrees/wt",
        "o:<root>/main/worktrees/wt|<root>/elsewhere",
        "f:<root>/main/worktrees/wt2",
        "f:<root>/plain/worktrees/p",
        "I:<root>/main/worktrees/wt",
    ]
    yield Case(queries, files=files, modes={"locked/config": 0o000})
    # A git before 2.45 reads a tab in core.worktree as a space; one before
    # 2.42 skips config.worktree below format -1.
    files = (
        _repo("spaced", FORMATS["spaced"])
        | _repo("vnegwtc", FORMATS["vnegwtc"])
        | {"vnegwtc/config.worktree": "[core]\n\tbare = true\n"}
    )
    yield Case(
        ["f:<root>/spaced", "w:<root>/vnegwtc", "f:<root>/vnegwtc"],
        files=files,
        gv="2.41",
    )
    yield Case(
        ["f:<root>/spaced", "w:<root>/vnegwtc", "a:<root>/spaced"],
        files=files,
        gv="none",
    )
    # The trust of a commondir.
    files = _repo("main") | _repo("other")
    files |= {
        "main/worktrees/wt/HEAD": HEAD,
        "main/worktrees/wt/commondir": "../..\n",
        "main/worktrees/abs/HEAD": HEAD,
        "main/worktrees/abs/commondir": "<root>/main",
        "main/worktrees/ws/HEAD": HEAD,
        "main/worktrees/ws/commondir": "  ../..  \t\n\n",
        "main/worktrees/crlf/HEAD": HEAD,
        "main/worktrees/crlf/commondir": "../..\r\n",
        "main/worktrees/link/HEAD": HEAD,
        "main/worktrees/link/commondir": "<root>/lmain",
        "main/worktrees/dots/HEAD": HEAD,
        "main/worktrees/dots/commondir": "../../../main/./",
        "main/worktrees/self/HEAD": HEAD,
        "main/worktrees/self/commondir": ".",
        "main/worktrees/empty/HEAD": HEAD,
        "main/worktrees/empty/commondir": " \n",
        "main/worktrees/file/HEAD": HEAD,
        "main/worktrees/file/commondir": "../../HEAD",
        "main/worktrees/none/HEAD": HEAD,
        "main/worktrees/none/commondir": "../../nothing",
        "main/worktrees/big/HEAD": HEAD,
        "main/worktrees/big/commondir": {"p": "../..", "x": "/", "n": (1 << 20) + 10},
        "main/worktrees/bigx/HEAD": HEAD,
        "main/worktrees/bigx/commondir": {"p": "../../", "x": "a", "n": (1 << 20) + 10},
        "main/worktrees/utf/HEAD": HEAD,
        "main/worktrees/utf/commondir": {"hex": "2e2e2fff2e2e"},
        "main/worktrees/dir/HEAD": HEAD,
        "main/worktrees/dir/commondir/x": "",
        "main/worktrees/locked/HEAD": HEAD,
        "main/worktrees/locked/commondir": "../..",
        "forged/HEAD": HEAD,
        "forged/commondir": "<root>/main",
        "forgedrel/HEAD": HEAD,
        "forgedrel/commondir": "../main",
        "forgedbare/HEAD": HEAD,
        "forgedbare/commondir": "<root>/elsewhere",
        "elsewhere/x": "",
        "nohead/commondir": "<root>/main",
        "headlink/objects/x": "",
        "headlink/refs/x": "",
        "headdangle/objects/x": "",
        "headdangle/refs/x": "",
        "objonly/objects/x": "",
        "toobj/HEAD": HEAD,
        "toobj/commondir": "<root>/objonly",
        "nohead/objects/x": "",
    }
    names = [
        "main",
        "main/worktrees/wt",
        "main/worktrees/abs",
        "main/worktrees/ws",
        "main/worktrees/crlf",
        "main/worktrees/link",
        "main/worktrees/dots",
        "main/worktrees/self",
        "main/worktrees/empty",
        "main/worktrees/file",
        "main/worktrees/none",
        "main/worktrees/big",
        "main/worktrees/bigx",
        "main/worktrees/utf",
        "main/worktrees/dir",
        "main/worktrees/locked",
        "forged",
        "forgedrel",
        "forgedbare",
        "nohead",
        "toobj",
        "headlink",
        "headdangle",
        "missing",
    ]
    queries = []
    for n in names:
        queries += [f"n:<root>/{n}", f"c:<root>/{n}", f"F:<root>/{n}", f"i:<root>/{n}"]
    queries += [
        "n:main/worktrees/wt",
        "c:main/worktrees/wt",
        "i:main/worktrees/wt",
        "F:forgedrel",
        "r:<root>/main/worktrees/wt|<root>/main",
        "r:<root>/main/worktrees/wt|<root>/lmain",
        "r:<root>/lwt|<root>/main",
        "r:<root>/forged|<root>/main",
        "r:<root>/main/worktrees/wt|<root>/other",
        "r:<root>/main/worktrees/wt|<root>/missing",
        "r:<root>/a\x00|<root>/main",
        "c:<root>/main/worktrees/wt|../..",
        "c:<root>/main/worktrees/wt|<root>/other",
        "c:<root>/forged|<root>/other",
        "c:<root>/forged|",
        "c:<root>/forged|rel",
        "c:main/worktrees/wt|../..",
        "i:<root>/forged|<root>/main",
        "i:<root>/forged|<root>/elsewhere",
        "i:<root>/forged|<root>/objonly",
        "i:<root>/main/worktrees/wt|",
        "n:<root>/a\x00b",
        "c:<root>/a\x00b",
        "F:<root>/a\x00b",
        "i:<root>/a\x00b",
    ]
    yield Case(
        queries,
        files=files,
        links={
            "lmain": "main",
            "lwt": "main/worktrees/wt",
            "headlink/HEAD": "../main/HEAD",
            "headdangle/HEAD": "nothing",
        },
        modes={"main/worktrees/locked/commondir": 0o000},
    )
    # The strict walk of `_git_common` over a commondir with dot parts
    # (gated by input), and the format it then reads.
    files = _repo(
        "main",
        "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tworktreeconfig = true\n",
    )
    files |= {
        "main/worktrees/wt/HEAD": HEAD,
        "main/worktrees/wt/commondir": "../..\n",
        "main/worktrees/wt/config.worktree": "[core]\n\tworktree = <root>/elsewhere\n",
        "elsewhere/x": "",
    }
    yield Case(
        [
            "f:<root>/main/worktrees/wt",
            "o:<root>/main/worktrees/wt|<root>/elsewhere",
            "I:<root>/main/worktrees/wt",
        ],
        files=files,
    )
    yield _eng_342_case()


#: ENG-342's worktrees under ``main/worktrees``: the ``commondir`` text
#: of each (``None``: no file). ``lnk`` is a link to ``evil/sub``, so a
#: ``..`` after it names ``evil``, a repository the reference never names.
ENG_342_WORKTREES: dict[str, Any] = {
    "lk": "../../../lnk/../main",
    "lkabs": "<root>/lnk/../main",
    "tab": "../..\t",
    "nbsp": "../..\u00a0",
    "lead": " ../..",
    "leadx": " x",
    "ff": {"hex": "2e2e2f2e2eff"},
    "nul": "../..\x00x",
    "zero": "",
    "nl": "\n",
    "midmiss": "../nothing/../..",
    "ref64": {"p": "../..", "x": "/", "n": (1 << 16) - 5},
    "ref64x": {"p": "../..", "x": "/", "n": (1 << 16) - 4},
    "past1m": {"p": "../..", "x": "/", "n": (1 << 20) - 4},
    "nofile": None,
    "lock": "../..",
}


def _eng_342_case() -> Case:
    """The corrected reading of a ``commondir`` (ENG-342): each kind of
    text git reads otherwise than the reference, each git dies on, and an
    ordinary worktree reached through a linked folder, whose bytes stay."""
    files: dict[str, Any] = _repo("main") | _repo("evil/main") | _repo("fold/main")
    files["evil/sub/x"] = ""
    for name, text in ENG_342_WORKTREES.items():
        files[f"main/worktrees/{name}/HEAD"] = HEAD
        if text is not None:
            files[f"main/worktrees/{name}/commondir"] = text
    files["fold/main/worktrees/wt/HEAD"] = HEAD
    files["fold/main/worktrees/wt/commondir"] = "../..\n"
    queries: list[str] = []
    paths = [f"<root>/main/worktrees/{n}" for n in ENG_342_WORKTREES]
    paths += ["<root>/lfold/main/worktrees/wt", "lfold/main/worktrees/wt"]
    for path in paths:
        queries += [f"n:{path}", f"c:{path}", f"F:{path}", f"i:{path}"]
    return Case(
        queries,
        files=files,
        links={"lnk": "evil/sub", "lfold": "fold"},
        modes={"main/worktrees/lock/commondir": 0o000},
    )


def _text(value: Any) -> bytes:
    if isinstance(value, dict):
        if "hex" in value:
            return bytes.fromhex(value["hex"])
        return (value.get("p", "") + str(value["x"]) * int(value["n"])).encode()
    return str(value).encode("utf-8", "surrogateescape")


def _spell(text: str, real: str) -> Any:
    data = text.replace(real, "<scratch>").encode("utf-8", "surrogateescape")
    if len(data) > 256:
        return {"n": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    return _b(data)


_REFERENCE_COMMONDIR = g._commondir


def _eng_342_commondir(git_dir: str) -> str | None:
    """`_commondir` corrected (ENG-342): git's own reading of the file
    (`_git_common`) decides. No file: None. A file git dies on: the
    reference's answer. A directory git names: the reference's spelling
    where both name one existing object, else git's directory."""
    reference = _REFERENCE_COMMONDIR(git_dir)
    try:
        named, found = g._git_common(git_dir)
    except g._Unsettled:
        return reference
    if not found:
        return None
    if reference is not None:
        try:
            if os.path.samefile(reference, named):
                return reference
        except (OSError, ValueError):
            pass
    return named


def _call(fn: Any, real: str) -> Any:
    try:
        out = fn()
    except (OSError, ValueError) as exc:
        return _error(exc)
    return _shown(out, real)


def _shown(out: Any, real: str) -> Any:
    if isinstance(out, g.TreeFormat):
        if out.why is not None:
            return {"why": _spell(out.why, real)}
        return {
            "wt": None if out.worktree is None else _spell(out.worktree, real),
            "bare": out.bare,
        }
    if isinstance(out, str):
        return _spell(out, real)
    if isinstance(out, bytes):
        return _b(out)
    if isinstance(out, tuple):
        return [_shown(x, real) for x in out]
    return out


def _refusal(out: str | None, real: str) -> Any:
    if out is None:
        return None
    return {"why": _spell(out, real), "u": isinstance(out, g.FormatUnknown)}


def _query(query: str, real: str, links: dict[str, str]) -> dict[str, Any]:
    op, _, raw = query.partition(":")
    args = [a.replace("<root>", real) for a in raw.split("|")]
    for a in args:
        check_length(a, links, real)
        check_parent_of_file(a)
    out: dict[str, Any] = {"p": _b(query.encode("utf-8", "surrogateescape"))}
    if op in "ncFi":
        with patch.object(g, "_commondir", _eng_342_commondir):
            out["v"] = _ask(op, args, real)
        reference = _ask(op, args, real)
        if reference != out["v"]:
            out["reference"] = reference
            out["difference"] = "ENG-342"
        return out
    out["v"] = _ask(op, args, real)
    return out


def _ask(op: str, args: list[str], real: str) -> Any:
    env = args[1] if len(args) > 1 and op in "ci" else None
    out: dict[str, Any] = {}
    with patch.dict(os.environ):
        os.environ.pop("GIT_COMMON_DIR", None)
        if env is not None:
            os.environ["GIT_COMMON_DIR"] = env
        p = args[0]
        if op == "f":
            out["v"] = _call(lambda: g.tree_format(p), real)
        elif op == "o":
            out["v"] = _call(lambda: _refusal(g.own_refusal(p, args[1]), real), real)
        elif op == "I":

            def inside() -> Any:
                why, root = g.inside_reading(p)
                return [
                    _refusal(why, real),
                    None if root is None else _spell(root, real),
                ]

            out["v"] = _call(inside, real)
        elif op == "w":
            out["v"] = _call(lambda: g.reads_worktree_config(p), real)
        elif op == "a":
            out["v"] = _call(lambda: g.object_format_at(p), real)
        elif op == "c":
            out["v"] = _call(lambda: g._common_of(p), real)
        elif op == "n":
            out["v"] = _call(lambda: g._commondir(p), real)
        elif op == "F":
            out["v"] = _call(lambda: g._foreign_commondir(p), real)
        elif op == "r":
            out["v"] = _call(lambda: g._registered(p, args[1]), real)
        elif op == "i":
            out["v"] = _call(lambda: g._is_git_directory(p), real)
        else:
            raise ValueError(op)
    return out["v"]


def _release(gv: str) -> tuple[int, int] | None:
    if gv == "none":
        return None
    major, minor = gv.split(".")
    return int(major), int(minor)


def _answer(tree: Case, root: Path) -> list[dict[str, Any]]:
    os.chmod(root, 0o755)
    saved = os.getcwd()
    os.chdir(root)
    try:
        real = os.getcwd()
        base = Path(real)
        for d in tree.dirs:
            (base / d).mkdir(parents=True, exist_ok=True)
        for rel, value in tree.files.items():
            path = base / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(_text(value).replace(b"<root>", os.fsencode(real)))
            os.chmod(path, 0o644)
        for rel, target in tree.links.items():
            os.symlink(target.replace("<root>", real), base / rel)
        for rel in sorted(tree.modes, key=lambda r: -r.count("/")):
            os.chmod(base / rel, tree.modes[rel])
        release = _release(tree.gv)

        def at_least(want: tuple[int, int]) -> bool | None:
            return None if release is None else release >= want

        try:
            with (
                patch.object(g, "_git_is_at_least", at_least),
                patch.object(g, "_reads_compat", lambda: True),
            ):
                return [_query(q, real, tree.links) for q in tree.queries]
        finally:
            for rel in tree.modes:
                os.chmod(base / rel, 0o700)
    finally:
        os.chdir(saved)


def _commondir_texts(tree: Tree) -> list[str]:
    return [
        _text(v).decode("utf-8", "replace").strip()
        for k, v in tree.files.items()
        if k.endswith("commondir") and not isinstance(v, dict)
    ]


def gated(query: str, tree: Tree) -> bool:
    """Whether a query goes in the Python-gated file, by its input."""
    op, _, raw = query.partition(":")
    if op not in "foI":
        return False
    probe = Tree(raw.split("|")[:1], links=tree.links, loop=tree.loop)
    if strict_gated(raw.split("|")[0], probe):
        return True
    return any(
        strict_gated(t, Tree([t])) for t in _commondir_texts(tree) if t and t[0] != "<"
    )


def _lines(want_gated: bool) -> list[dict[str, Any]]:
    refuse_root()
    lines: list[dict[str, Any]] = []
    with _sandbox.world() as world:
        base = world.root / "gitfile-trust"
        for i, tree in enumerate(_trees()):
            queries = [q for q in tree.queries if gated(q, tree) == want_gated]
            if not queries:
                continue
            asked = Case(
                queries,
                files=tree.files,
                dirs=tree.dirs,
                links=tree.links,
                modes=tree.modes,
                gv=tree.gv,
            )
            root = base / str(i)
            root.mkdir(parents=True)
            answers = _answer(asked, root)
            shutil.rmtree(root)
            lines.append({**asked.record(), "q": answers})
    return lines


def generate() -> dict[str, bytes]:
    lines = _lines(False)
    header = {
        "fixture": "gitfile_trust",
        "cases": len(lines),
        "stated_differences": STATED_DIFFERENCES,
    }
    return {"gitfile_trust.jsonl": jsonl([header, *lines])}


def generate_python() -> dict[str, bytes]:
    lines = _lines(True)
    header = {"fixture": "gitfile_trust_python", "cases": len(lines)}
    return {"gitfile_trust_python.jsonl": jsonl([header, *lines])}


#: The git release `gitfile_trust_git_posix.jsonl` is written under.
GIT_RELEASE = "2.54.0"

#: Repositories (``HEAD``, ``objects``, ``refs``) in the git fixture's
#: tree, by name relative to its root; the names carry the bytes git keeps
#: (a tab, NBSP) and the reference strips.
GIT_REPOS = ("main", "evil/main", "fold/main", "t\t", "t\u00a0")

#: Each case: (name, ``commondir`` text or None for no file, whether the
#: git directory is itself a repository, a repository inside it, mode).
GIT_CASES: tuple[tuple[str, Any, bool, str | None, int | None], ...] = (
    ("plain", "../..\n", False, None, None),
    ("crlf", "../..\r\n", False, None, None),
    ("abs", "<root>/main", False, None, None),
    ("link", "../../../lnk/../main", False, None, None),
    ("tab", "../../../t\t", False, None, None),
    ("nbsp", "../../../t\u00a0", False, None, None),
    ("lead", " ../..", False, None, None),
    ("space", " \n", False, " ", None),
    ("nl", "\n", True, None, None),
    ("zero", "", False, None, None),
    ("nul", "../..\x00x", False, None, None),
    ("midmiss", "../nothing/../..", False, None, None),
    ("ref64", {"p": "../..", "x": "/", "n": (1 << 16) - 5}, False, None, None),
    ("ref64x", {"p": "../..", "x": "/", "n": (1 << 16) - 4}, False, None, None),
    ("dir", {"dir": True}, False, None, None),
    ("lock", "../..", False, None, 0o000),
    ("nofile", None, True, None, None),
)


def _git_release() -> str | None:
    try:
        done = subprocess.run(
            ["git", "--version"], capture_output=True, check=False, timeout=60
        )
    except OSError:
        return None
    found = re.match(rb"git version (\d+\.\d+\.\d+)\b", done.stdout)
    return found.group(1).decode("ascii") if found else None


def _make_repo(path: Path) -> None:
    (path / "objects").mkdir(parents=True, exist_ok=True)
    (path / "refs").mkdir(exist_ok=True)
    (path / "HEAD").write_text(HEAD)


def _git_class(gitdir: str, real: str) -> dict[str, Any]:
    """This build's classification of `gitdir`'s ``commondir``: git's
    reading as `_git_common` ports it."""
    try:
        named, found = g._git_common(gitdir)
    except g._Unsettled:
        return {"class": "dies"}
    if not found:
        return {"class": "missing"}
    return {"class": "named", "dir": _spell(named, real)}


def _git_rows(base: Path) -> list[dict[str, Any]]:
    base.mkdir(parents=True)
    real = os.path.realpath(base)
    root = Path(real)
    for name in GIT_REPOS:
        _make_repo(root / name)
    (root / "evil/sub").mkdir(parents=True)
    os.symlink("evil/sub", root / "lnk")
    os.symlink("fold", root / "lfold")
    _make_repo(root / "fold/main/worktrees/wt")
    (root / "fold/main/worktrees/wt/commondir").write_text("../..\n")
    rows: list[dict[str, Any]] = []
    asked = [
        (n, f"main/worktrees/{n}", t, own, inner, m)
        for n, t, own, inner, m in GIT_CASES
    ]
    asked.append(("linked", "lfold/main/worktrees/wt", "../..\n", False, None, None))
    try:
        for name, rel, text, own, inner, mode in asked:
            gitdir = root / rel
            if own:
                _make_repo(gitdir)
            else:
                gitdir.mkdir(parents=True, exist_ok=True)
                (gitdir / "HEAD").write_text(HEAD)
            if inner is not None:
                _make_repo(gitdir / inner)
            if isinstance(text, dict) and text.get("dir"):
                (gitdir / "commondir").mkdir()
            elif text is not None and not name == "linked":
                data = _text(text).replace(b"<root>", os.fsencode(real))
                (gitdir / "commondir").write_bytes(data)
            if mode is not None:
                os.chmod(gitdir / "commondir", mode)
            done = subprocess.run(
                [
                    "git",
                    f"--git-dir={real}/{rel}",
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-common-dir",
                ],
                cwd=real,
                capture_output=True,
                check=False,
                timeout=60,
            )
            row: dict[str, Any] = {"k": name, "g": rel}
            if text is not None:
                row["t"] = text
            if own:
                row["own"] = True
            if inner is not None:
                row["inner"] = inner
            if mode is not None:
                row["m"] = f"{mode:03o}"
            row |= _git_class(f"{real}/{rel}", real)
            if done.returncode == 0:
                out = os.fsdecode(done.stdout.rstrip(b"\n"))
                row["git"] = _spell(out, real)
            else:
                row["git"] = None
            rows.append(row)
    finally:
        for _, rel, _, _, _, mode in asked:
            if mode is not None:
                os.chmod(root / rel / "commondir", 0o600)
    return rows


def generate_git_posix() -> dict[str, bytes]:
    """git's own reading of a ``commondir`` beside this build's, where
    the git on PATH is `GIT_RELEASE`; elsewhere the committed file as it
    is (its rows are git's answers, which another release may give
    otherwise)."""
    name = "gitfile_trust_git_posix.jsonl"
    if _git_release() != GIT_RELEASE:
        return {name: (_GOLDEN / name).read_bytes()}
    refuse_root()
    with _sandbox.world() as world:
        rows = _git_rows(world.root / "gitfile-trust-git")
    header = {
        "fixture": "gitfile_trust_git_posix",
        "git": GIT_RELEASE,
        "repos": list(GIT_REPOS),
        "links": {"lnk": "evil/sub", "lfold": "fold"},
        "cases": len(rows),
    }
    return {name: jsonl([header, *rows])}


#: The child that runs one reference read under a two-second alarm, its
#: answer printed as JSON; killed by the alarm, it waited.
_CHILD = """\
import json, signal, sys
from bettermemory import gitdir_pin
from bettermemory import gitfile_rule as g
kind, path = sys.argv[1], sys.argv[2]
signal.alarm(2)
if kind == "gitdir":
    out = g._small_text(path)
elif kind == "commondir":
    out = g._commondir(path)
else:
    pin = gitdir_pin.recorded(path)
    out = None if pin is None else pin.tree
signal.alarm(0)
print(json.dumps(out))
"""


def _reference_child(kind: str, path: str, real: str) -> Any:
    done = subprocess.run(
        [sys.executable, "-c", _CHILD, kind, path],
        capture_output=True,
        check=False,
        timeout=60,
    )
    if done.returncode == -signal.SIGALRM:  # type: ignore[attr-defined,unused-ignore]
        return "waits"
    if done.returncode != 0:
        raise RuntimeError(done.stderr.decode("utf-8", "replace"))
    out = json.loads(done.stdout)
    return None if out is None else _spell(out, real)


def _fifo_rows(base: Path) -> list[dict[str, Any]]:
    base.mkdir(parents=True)
    real = os.path.realpath(base)
    root = Path(real)
    _make_repo(root / "main")
    wt = root / "main/worktrees/wt"
    wt.mkdir(parents=True)
    (wt / "HEAD").write_text(HEAD)
    os.mkfifo(wt / "gitdir")  # type: ignore[attr-defined,unused-ignore]
    os.mkfifo(wt / "commondir")  # type: ignore[attr-defined,unused-ignore]
    pins = gitdir_pin.pins_dir()
    pins.mkdir(parents=True, exist_ok=True)
    _make_repo(root / "plain")
    _make_repo(root / "pinned")
    os.mkfifo(pins / gitdir_pin._name(os.stat(root / "pinned")))  # type: ignore[attr-defined,unused-ignore]
    body = {"format": gitdir_pin.PIN_FORMAT, "git_dir": f"{real}/plain", "tree": real}
    (pins / gitdir_pin._name(os.stat(root / "plain"))).write_text(
        json.dumps(body) + "\n"
    )
    rows: list[dict[str, Any]] = []
    for kind, rel, mine in (
        ("gitdir", "main/worktrees/wt/gitdir", None),
        ("commondir", "main/worktrees/wt", None),
        ("pin", "pinned", None),
        ("pin", "plain", _spell(real, real)),
    ):
        theirs = _reference_child(kind, f"{real}/{rel}", real)
        row: dict[str, Any] = {"k": kind, "path": rel, "r": mine}
        if theirs != mine:
            row["reference"] = theirs
            row["difference"] = "ENG-337"
        rows.append(row)
    return rows


def generate_fifo_posix() -> dict[str, bytes]:
    refuse_root()
    with _sandbox.world() as world:
        rows = _fifo_rows(world.root / "gitfile-fifo")
    header = {
        "fixture": "gitfile_fifo_posix",
        "count": len(rows),
        "stated_differences": FIFO_DIFFERENCES,
    }
    return {"gitfile_fifo_posix.jsonl": jsonl([header, *rows])}
