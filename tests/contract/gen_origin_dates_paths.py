"""Fixtures: `origin_dates`' hold on the shallow file and its pathspec
readers (``origin_dates_paths.jsonl``, ``origin_dates_paths_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/origin_dates/paths.rs``. This pins
it to `_hold_shallow`, `_shallow_held`,
`commit_author_timestamps_touching_pathspecs`,
`commit_author_sha_pairs_touching_pathspecs`, `paths_in_history`,
`_touching_log`, `_touching_records`, `_checked_cut` and `_dated_sha`.

``origin_dates_paths.jsonl`` runs no git and reads no file. The git
processes are ``subprocess.run`` answering a script under the real
``origin._git``, so the runner's five tallies are the reference's
(`gen_origin_git._totals`); membership's refusal and agreement and
``Path.resolve`` answer as for a root that is its own; and the leaves of
the files are the case's: ``origin_history.shallow_file``, ``cuts_in``
and ``located_key``, ``origin._hold_directory`` (a held path records the
stamp ``[1, 2]``), ``origin.directories_held`` and
``origin.toplevel_and_head_from_files``. The process's remembered
histories are the case's ``memo`` (root, head and checked cut). Every
name is one relative part (``R``, ``T``, ``S``), so no row follows the
host's spelling of a path. A row names ``f`` (``ts``, ``pairs``,
``paths``, ``hold``, ``held``, ``checked``, ``records`` or ``dated``)
and holds its inputs, the scripted answers in order, the answer ``r``,
the calls ``c`` in order and the tallies ``t``. Text with a lone
surrogate is a list of code points. The null device the log's diff
options name is spelled ``-O<devnull>`` in a call, as `gen_origin_reach`
spells it, so the calls do not follow the host. Every row holds on every
platform and Python release: the file is not gated.

``origin_dates_paths_posix.jsonl`` asks the host's git in repositories
made in a temporary directory, with HOME and git's global and system
config isolated as `gen_origin_reach` isolates them (POSIX only: the
files are found through the owner's check, which declines off POSIX, and
the host's git writes the logs).
"""

from __future__ import annotations

import logging
import os
import subprocess
from collections import OrderedDict
from collections.abc import Iterator
from datetime import datetime
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import (
    _git,
    git_read_budget,
    gitfile_rule,
    origin,
    origin_dates,
    origin_history,
)

from ._common import captured_by, git_answered_by, jsonl
from .gen_origin_git import _counts, _Lines, _totals

_FILE = "origin_dates_paths.jsonl"
_POSIX = "origin_dates_paths_posix.jsonl"

A = "a" * 40
B = "b" * 40
C = "c" * 40
D = "d" * 64
H = "e" * 40
UPPER = "A" * 40
M = "\x01"
# The log's last diff option names the null device, ``/dev/null`` on POSIX
# and ``nul`` on Windows: a call spells it ``-O<devnull>``.
_DEVNULL_ARG = f"-O{os.devnull}"


def _t(text: str) -> Any:
    if any(0xD800 <= ord(c) <= 0xDFFF for c in text):
        return [ord(c) for c in text]
    return text


def _out(value: Any) -> Any:
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, str):
        return _t(value)
    if isinstance(value, datetime):
        return value.isoformat()
    if isinstance(value, (frozenset, set)):
        return sorted(value)
    if isinstance(value, dict):
        return {k: list(v) for k, v in sorted(value.items())}
    if isinstance(value, (list, tuple)):
        return [_out(v) for v in value]
    raise TypeError(value)


class _Script:
    """The scripted processes and leaves of one row."""

    def __init__(self, row: dict[str, Any]) -> None:
        self.row = row
        self.queues = {
            k: list(row.get(k, []))
            for k in ("git", "shallow", "cuts", "hold", "dirs", "files", "located")
        }
        self.calls: list[Any] = []
        self.prefix = ["git", *_git.PINS, *origin_history.AS_STORED_CONFIG]

    def _next(self, kind: str) -> Any:
        assert self.queues[kind], (self.row["case"], kind)
        return self.queues[kind].pop(0)

    def run(self, command: list[str], **kw: Any) -> Any:
        assert command[: len(self.prefix)] == self.prefix
        stdin = kw["input"]
        self.calls.append(
            [
                "git",
                [
                    _t("-O<devnull>" if a == _DEVNULL_ARG else a)
                    for a in command[len(self.prefix) :]
                ],
                None if stdin is None else _t(stdin.decode("utf-8", "surrogateescape")),
                kw["timeout"],
                kw["cwd"],
            ]
        )
        reply = self._next("git")
        if reply == "T":
            raise subprocess.TimeoutExpired(command, kw["timeout"])
        if reply == "M":
            raise FileNotFoundError("no executable")
        code, stdout = reply
        return subprocess.CompletedProcess(
            command, code, stdout.encode("utf-8", "surrogateescape"), b""
        )

    def shallow_file(self, start: Any, walk: bool = False) -> Any:
        self.calls.append(["shallow", str(start), walk])
        return self._next("shallow")

    def cuts_in(self, path: Any) -> Any:
        self.calls.append(["cuts_in", str(path)])
        answer = self._next("cuts")
        if answer == "V":
            raise ValueError("embedded null byte")
        return None if answer is None else frozenset(answer)

    def hold_directory(self, path: Any, held: dict[str, Any]) -> None:
        self.calls.append(["hold", str(path)])
        answer = self._next("hold")
        if answer == "E":
            raise PermissionError(13, "scripted")
        if answer == "V":
            raise ValueError("embedded null byte")
        held[os.fspath(path)] = (1, 2)

    def directories_held(self, held: dict[str, Any]) -> bool:
        self.calls.append(["dirs", sorted(held)])
        return bool(self._next("dirs"))

    def files(self, cwd: Any) -> Any:
        self.calls.append(["files", str(cwd)])
        pair = self._next("files")
        return None if pair is None else (Path(pair[0]), pair[1])

    def located(self, cwd: Any) -> Any:
        self.calls.append(["located", str(cwd)])
        pair = self._next("located")
        return None if pair is None else (pair[0], pair[1])

    def __call__(self, call: Any) -> Any:
        memo: OrderedDict[Any, Any] = OrderedDict()
        token = git_read_budget._ACTIVE.set(None)
        try:
            with (
                _counts(),
                captured_by(_git.log, _Lines(), logging.DEBUG),
                captured_by(origin.log, _Lines(), logging.DEBUG),
                git_answered_by(self.run),
                mock.patch("os.path.isdir", return_value=True),
                mock.patch.object(gitfile_rule, "discovery_refusal", return_value=None),
                mock.patch.object(gitfile_rule, "toplevel_agrees", return_value=True),
                mock.patch.object(Path, "resolve", lambda self, strict=False: self),
                mock.patch.object(origin_history, "shallow_file", self.shallow_file),
                mock.patch.object(origin_history, "cuts_in", self.cuts_in),
                mock.patch.object(origin_history, "located_key", self.located),
                mock.patch.object(origin, "_hold_directory", self.hold_directory),
                mock.patch.object(origin, "directories_held", self.directories_held),
                mock.patch.object(origin, "toplevel_and_head_from_files", self.files),
                mock.patch.object(origin_history, "_TIMESTAMPS_MEMO", memo),
            ):
                for root, head, cut in self.row.get("memo", []):
                    assert origin_history.remember(
                        (root, head), [], None, frozenset(cut)
                    )
                try:
                    answer = _out(call())
                except ValueError as error:
                    answer = {"raised": type(error).__name__}
                totals = _totals()
        finally:
            git_read_budget._ACTIVE.reset(token)
        assert not any(self.queues.values()), (self.row, self.queues)
        return {**self.row, "r": answer, "c": self.calls, "t": totals}


def _place(name: str | None) -> Path | None:
    return None if name is None else Path(name)


def _row(row: dict[str, Any]) -> dict[str, Any]:
    f = row["f"]
    script = _Script(row)
    if f in ("ts", "pairs", "paths"):
        reader = {
            "ts": origin_dates.commit_author_timestamps_touching_pathspecs,
            "pairs": origin_dates.commit_author_sha_pairs_touching_pathspecs,
            "paths": origin_dates.paths_in_history,
        }[f]
        specs = [
            "".join(map(chr, s)) if isinstance(s, list) else s for s in row["specs"]
        ]
        return script(
            lambda: reader(_place(row["cwd"]), specs, toplevel=_place(row["top"]))
        )
    if f == "hold":
        return script(lambda: origin_dates._hold_shallow(Path("R"), walk=row["walk"]))
    if f == "held":
        held = None if row["given"] is None else {k: (1, 2) for k in row["given"]}
        return script(
            lambda: origin_dates._shallow_held(
                Path("R"), frozenset(row["cut"]), held, walk=row["walk"]
            )
        )
    if f == "checked":
        return script(lambda: origin_dates._checked_cut(Path("T")))
    if f == "records":
        raw = row["raw"]
        text = "".join(map(chr, raw)) if isinstance(raw, list) else raw
        return script(lambda: origin_dates._touching_records(text))
    if f == "dated":
        line = row["line"]
        text = "".join(map(chr, line)) if isinstance(line, list) else line
        return script(lambda: origin_dates._dated_sha(text))
    raise AssertionError(f)


def _log(stdout: str) -> list[Any]:
    return [0, stdout]


#: The root git prints where a reader is given none.
TOP = [0, "T\n"]
#: A shallow file whose cut holds before and after, held throughout.
HELD = {"shallow": ["S", "S"], "cuts": [[A], [A]], "hold": ["ok"], "dirs": [True]}
#: The same shallow file, declined before its stamps are compared.
CUT = {**HELD, "dirs": []}
#: No shallow file, both times it is looked for.
NONE = {"shallow": [None, None]}


def _readers() -> Iterator[dict[str, Any]]:
    def r(f: str, label: str, git: list[Any], **kw: Any) -> dict[str, Any]:
        row = {"case": label, "f": f, "cwd": "R", "specs": ["a.txt"], "top": "T"}
        row.update(git=git)
        row.update(kw)
        return row

    one = _log(f"{M}100\na.txt\n")
    yield r("ts", "no folder", [], cwd=None)
    yield r("ts", "no pathspec", [], specs=[])
    yield r("ts", "no folder with no root", [], cwd=None, top=None)
    yield r("ts", "no root", [[128, ""]], top=None)
    yield r("ts", "root not answered", ["T"], top=None)
    yield r("ts", "root found", [TOP, one], top=None, **NONE)
    yield r("ts", "a spec with a line feed", [], specs=["a\nb"])
    yield r("ts", "a spec with a carriage return", [], specs=["a\rb"])
    yield r("ts", "an empty spec", [], specs=["a", ""])
    yield r("ts", "a lone surrogate", [], specs=[_t("a\ud800")])
    yield r("ts", "escaped bytes", [one], specs=[_t("caf\udce9"), "dir/b c"], **NONE)
    yield r("ts", "a spec that is a dash", [one], specs=["-x", "--"], **NONE)
    yield r("ts", "a clean empty log", [_log("")], **NONE)
    yield r("ts", "a blank log", [_log("\n \n")], **NONE)
    yield r("ts", "git refused", [[128, ""]], **NONE)
    yield r("ts", "git timed out", ["T"], **NONE)
    yield r("ts", "git missing", ["M"], **NONE)
    yield r("ts", "a value that is no date", [_log(f"{M}x\na.txt\n")], **NONE)
    yield r("ts", "a negative date", [_log(f"{M}-5\na.txt\n")], **NONE)
    yield r("ts", "merges with no names", [_log(f"{M}100\n{M}200\n")], **NONE)
    yield r(
        "ts",
        "dates sorted",
        [_log(f"{M}300\na\n{M}100\nb\n{M}200\nc\n{M}50\n")],
        **NONE,
    )
    yield r("ts", "a name before a mark", [_log(f"a\n{M}100\nb\n")], **NONE)
    yield r("ts", "an empty value", [_log(f"{M}\na\n")], **NONE)
    yield r(
        "ts",
        "past the last date",
        [_log(f"{M}99999999999999999999\na\n{M} 0 \nb\n{M}253402300799\nc\n")],
        **NONE,
    )
    yield r("ts", "padded with a carriage return", [_log(f"{M}100\r\na\r\n")], **NONE)
    # The shallow file's cut check.
    yield r("ts", "an empty cut", [one], **{**HELD, "cuts": [[], []]})
    yield r("ts", "a cut never checked", [one], **CUT, files=[None], located=[None])
    yield r(
        "ts",
        "a cut checked by the files' pair",
        [one],
        **HELD,
        files=[["T", H]],
        memo=[["T", H, [A]]],
    )
    yield r(
        "ts",
        "a cut checked by the located pair",
        [one],
        **HELD,
        files=[None],
        located=[["T", H]],
        memo=[["T", H, [A, B]]],
    )
    yield r(
        "ts",
        "a pair with no history kept",
        [one],
        **CUT,
        files=[["T", H]],
        memo=[["T", A, [A]], ["X", H, [A]]],
    )
    yield r(
        "ts",
        "a cut past the checked one",
        [one],
        **CUT,
        files=[["T", H]],
        memo=[["T", H, [B]]],
    )
    yield r(
        "ts",
        "a history checked against no cut",
        [one],
        **CUT,
        files=[["T", H]],
        memo=[["T", H, []]],
    )
    yield r("ts", "the cut moved", [one], **{**CUT, "cuts": [[A], [A, B]]})
    yield r("ts", "the cut deepened", [one], **{**CUT, "cuts": [[A, B], [A]]})
    yield r("ts", "the cut unread before", [one], **{**CUT, "cuts": [None]})
    yield r("ts", "the cut unread after", [one], **{**CUT, "cuts": [[A], None]})
    yield r("ts", "the cut empty after", [one], **{**CUT, "cuts": [[], None]})
    yield r("ts", "a NUL before the log", [], shallow=["S"], cuts=["V"])
    yield r(
        "ts",
        "a NUL after the log",
        [one],
        **{**HELD, "cuts": [[], "V"], "dirs": []},
    )
    yield r(
        "ts",
        "the stamp unread",
        [one],
        **{**HELD, "cuts": [[], []], "hold": ["E"], "dirs": []},
    )
    yield r(
        "ts",
        "the stamp refused",
        [one],
        **{**HELD, "cuts": [[], []], "hold": ["V"], "dirs": []},
    )
    yield r(
        "ts", "the stamp moved", [one], **{**HELD, "cuts": [[], []], "dirs": [False]}
    )
    yield r(
        "ts",
        "the stamp moved after the cut",
        [one],
        **{**HELD, "cuts": [[], [A]], "dirs": []},
    )
    yield r(
        "ts",
        "the hold finds no file",
        [one],
        shallow=["S", None],
        cuts=[[], []],
        dirs=[True],
    )
    yield r(
        "ts",
        "the log finds no file",
        [one],
        shallow=[None, "S"],
        hold=["ok"],
    )
    yield r(
        "ts",
        "git refused under a cut",
        [[128, ""]],
        **{**HELD, "cuts": [[A]], "dirs": []},
    )
    yield r(
        "ts",
        "unframed records under a cut",
        [_log(f"a\n{M}1\n")],
        **{**HELD, "cuts": [[A]], "dirs": []},
    )
    yield r(
        "ts",
        "a phantom under a moved cut",
        [_log("")],
        **{**HELD, "cuts": [[], [A]], "dirs": []},
    )
    yield r(
        "ts", "a phantom under a held cut", [_log("")], **{**HELD, "cuts": [[], []]}
    )
    # The classification needs no checked history.
    yield r("paths", "no folder", [], cwd=None)
    yield r("paths", "no root", [[1, ""]], top=None)
    yield r("paths", "touched", [_log(f"{M}{A}\na\n")], **HELD)
    yield r("paths", "a phantom", [_log("")], **HELD)
    yield r(
        "paths", "the cut moved", [_log(f"{M}{A}\na\n")], **{**CUT, "cuts": [[A], []]}
    )
    yield r(
        "paths", "the stamp moved", [_log(f"{M}{A}\na\n")], **{**HELD, "dirs": [False]}
    )
    yield r("paths", "git timed out", ["T"], **NONE)
    yield r("paths", "no full hash", [_log(f"{M}abc\na\n")], **NONE)
    yield r("paths", "an upper-case hash", [_log(f"{M}{UPPER}\na\n")], **NONE)
    yield r("paths", "a long hash", [_log(f"{M}{D}\na\n{M}{A}\nb\n")], **NONE)
    yield r("paths", "lines split as splitlines", [_log(f"{M}{A}\x0b{B}\na\n")], **NONE)
    yield r("paths", "a separator at the end", [_log(f"{M}{A}\x1c\na\n")], **NONE)
    yield r("paths", "a separator alone", [_log(f"{M}{A}\x0b\x0b{B}\na\n")], **NONE)
    yield r("paths", "a line feed's kin", [_log(f"{M}{A}\x85 {B}\na\n")], **NONE)
    yield r("paths", "a padded hash", [_log(f"{M} {A}\na\n")], **NONE)
    # The pairs.
    yield r("pairs", "no pathspec", [], specs=[])
    yield r("pairs", "root found", [TOP, _log(f"{M}100 {A}\na\n")], top=None, **NONE)
    yield r("pairs", "a phantom", [_log("")], **NONE)
    yield r(
        "pairs",
        "sorted stably by instant",
        [_log(f"{M}200 {C}\nx\n{M}100 {A}\ny\n{M}200 {B}\nz\n{M}200 {C}\nw\n")],
        **NONE,
    )
    yield r(
        "pairs",
        "the latest date",
        [_log(f"{M}99999999999999999999 {A}\nx\n{M}253402300799 {B}\ny\n")],
        **NONE,
    )
    yield r("pairs", "no hash", [_log(f"{M}100\nx\n")], **NONE)
    yield r("pairs", "a short hash", [_log(f"{M}100 abc\nx\n")], **NONE)
    yield r("pairs", "a bad date", [_log(f"{M}x {A}\nx\n")], **NONE)
    yield r("pairs", "padded", [_log(f"{M} 100 {D} \nx\n")], **NONE)
    yield r(
        "pairs",
        "a cut never checked",
        [_log(f"{M}1 {A}\nx\n")],
        **CUT,
        files=[None],
        located=[None],
    )
    yield r(
        "pairs",
        "a cut checked",
        [_log(f"{M}1 {A}\nx\n")],
        **HELD,
        files=[["T", H]],
        memo=[["T", H, [A, C]]],
    )


def _holds() -> Iterator[dict[str, Any]]:
    def h(label: str, walk: bool, **kw: Any) -> dict[str, Any]:
        return {"case": label, "f": "hold", "walk": walk, **kw}

    yield h("no shallow file", False, shallow=[None])
    yield h("held", False, shallow=["S"], hold=["ok"])
    yield h("held from a walk", True, shallow=["S"], hold=["ok"])
    yield h("a stamp unread", False, shallow=["S"], hold=["E"])
    yield h("a stamp refused", True, shallow=["S"], hold=["V"])

    def k(label: str, given: Any, cut: list[str], **kw: Any) -> dict[str, Any]:
        return {
            "case": label,
            "f": "held",
            "walk": kw.pop("walk", False),
            "given": given,
            "cut": cut,
            **kw,
        }

    yield k("nothing held", None, [A])
    yield k("held", ["S"], [A], shallow=["S"], cuts=[[A]], dirs=[True])
    yield k(
        "held from a walk", ["S"], [], walk=True, shallow=["S"], cuts=[[]], dirs=[True]
    )
    yield k("an empty hold", [], [], shallow=["S"], cuts=[[]], dirs=[True])
    yield k("the cut moved", ["S"], [A], shallow=["S"], cuts=[[A, B]])
    yield k("the cut unread", ["S"], [A], shallow=["S"], cuts=[None])
    yield k("no shallow file", ["S"], [], shallow=[None])
    yield k("a stamp moved", ["S"], [A], shallow=["S"], cuts=[[A]], dirs=[False])
    yield k("a NUL", ["S"], [A], shallow=["S"], cuts=["V"])

    def c(label: str, **kw: Any) -> dict[str, Any]:
        return {"case": label, "f": "checked", **kw}

    yield c("the files' pair", files=[["T", H]], memo=[["T", H, [A, B]]])
    yield c("the located pair", files=[None], located=[["T", H]], memo=[["T", H, []]])
    yield c("no pair", files=[None], located=[None], memo=[["T", H, [A]]])
    yield c("no history kept", files=[["T", H]], memo=[["T", B, [A]]])
    yield c("the files' pair first", files=[["T", A]], memo=[["T", H, [A]]])


_RECORDS: list[Any] = [
    "",
    "\n",
    f"{M}a\nx",
    f"{M}a\n{M}b\nx\n",
    f"{M}a\n\nx\n{M}b\ny\n",
    f"{M}a\nx\ny\n{M}b\n",
    f"x\n{M}a\ny",
    f"{M}\nx",
    f"{M}\n{M}a\nx",
    f"\n\n{M}a\n",
    f"{M}a\r\nx",
    f"{M}a{M}b\nx",
    f" {M}a\nx",
    f"{M}a\nx\n{M}a\ny",
    f"{M}a\nx{M}b",
    f"{M}a\n \n",
    f"{M}{M}\nx",
    _t(f"{M}\udcff\nx"),
    f"{M}a\n{M}",
    f"{M}a\n{M}\nx",
]

_DATED: list[Any] = [
    f"100 {A}",
    f"  100 {A}  ",
    "100",
    f"100 {A} extra",
    f"100  {A}",
    f"x {A}",
    f"-1 {A}",
    f"+1 {A}",
    f"99999999999999999999 {A}",
    f"253402300799 {A}",
    f"253402300800 {A}",
    f"0 {D}",
    f"100 {UPPER}",
    f" 100 {A} ",
    f"100\t{A}",
    f"٥ {A}",
    "",
    f" {A}",
    f"0100 {A}",
    f"100 {A[:39]}",
    _t(f"100 {A}\udcff"),
]


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [*_readers(), *_holds()]
    rows += [
        {"case": f"records {i}", "f": "records", "raw": raw}
        for i, raw in enumerate(_RECORDS)
    ]
    rows += [
        {"case": f"dated {i}", "f": "dated", "line": line}
        for i, line in enumerate(_DATED)
    ]
    return {_FILE: jsonl([_row(row) for row in rows])}


#: Each scenario: its label, the steps that make it (run in order, after
#: the previous scenarios'), and its queries. A step is ``["git", folder,
#: *args]``, ``["filegit", folder, *args]`` (git with
#: ``GIT_ALLOW_PROTOCOL=file``, which a ``file://`` clone or fetch needs:
#: a clone from a local path ignores ``--depth``), ``["commit", folder,
#: tag, {path: text or None}]`` (None removes the path), ``["write", path,
#: text]``, ``["dir", path]`` or ``["remember", folder]`` (the process
#: keeps an empty history for the folder's root and head, checked against
#: its cut as it stands, as `commit_author_timestamps` keeps one). A query
#: is ``[kind, folder, pathspecs, toplevel]`` for ``ts``, ``pairs`` and
#: ``paths``, or ``["hold", folder, walk]``: `_hold_shallow`'s held paths
#: and `_shallow_held` against the cut as it stands.
SCENARIOS: list[list[Any]] = [
    [
        "outside",
        [["dir", "empty"], ["dir", "home"]],
        [
            ["ts", "empty", ["a.txt"], None],
            ["paths", "empty", ["a.txt"], None],
            ["pairs", None, ["a.txt"], None],
            ["hold", "empty", False],
        ],
    ],
    [
        "linear",
        [
            ["git", ".", "init", "-q", "-b", "trunk", "repo"],
            ["commit", "repo", "c1", {"a.txt": "1\n", "dir/b.txt": "b\n"}],
            ["commit", "repo", "c2", {"a.txt": "2\n", 'q"t.txt': "q\n"}],
            ["commit", "repo", "c3", {"dir/b.txt": "b3\n", "tab\tname.txt": "t\n"}],
            ["commit", "repo", "c4", {"gone.txt": "g\n", "café.txt": "c\n"}],
            ["commit", "repo", "c5", {"gone.txt": None}],
        ],
        [
            ["ts", "repo", ["a.txt"], None],
            ["ts", "repo/dir", ["dir"], None],
            ["ts", "repo", ["dir/b.txt", "a.txt"], "<root>/repo"],
            ["ts", "repo", ["phantom.txt"], None],
            ["ts", "repo", ["gone.txt"], None],
            ["ts", "repo", ['q"t.txt', "tab\tname.txt", "café.txt"], None],
            ["ts", "repo", ["a.txt", "a\nb"], None],
            ["pairs", "repo", ["a.txt", "gone.txt"], None],
            ["pairs", "repo", ["phantom.txt"], None],
            ["paths", "repo", ["phantom.txt"], None],
            ["paths", "repo", ["gone.txt"], None],
            ["paths", "repo", [], None],
            ["hold", "repo", False],
            ["hold", "repo/dir", True],
        ],
    ],
    [
        "merges",
        [
            ["git", "repo", "checkout", "-q", "-b", "side", "c2"],
            ["commit", "repo", "s1", {"side.txt": "s\n"}],
            ["git", "repo", "checkout", "-q", "trunk"],
            ["git", "repo", "merge", "-q", "--no-ff", "-m", "m1", "side"],
            ["git", "repo", "tag", "m1"],
            ["git", "repo", "checkout", "-q", "-b", "other", "c5"],
            ["commit", "repo", "o1", {"other.txt": "o\n"}],
            ["git", "repo", "checkout", "-q", "trunk"],
            ["git", "repo", "merge", "-q", "--no-ff", "--no-commit", "other"],
            ["write", "repo/a.txt", "evil\n"],
            ["git", "repo", "add", "a.txt"],
            ["git", "repo", "commit", "-qm", "m2"],
            ["git", "repo", "tag", "m2"],
        ],
        [
            ["ts", "repo", ["side.txt"], None],
            ["pairs", "repo", ["side.txt"], None],
            ["pairs", "repo", ["a.txt"], None],
            ["pairs", "repo", ["other.txt", "dir"], None],
            ["paths", "repo", ["side.txt"], None],
        ],
    ],
    [
        "shallow",
        [
            [
                "filegit",
                ".",
                "clone",
                "-q",
                "--depth",
                "2",
                "file://<root>/repo",
                "clone",
            ],
        ],
        [
            ["ts", "clone", ["a.txt"], None],
            ["pairs", "clone", ["a.txt"], None],
            ["paths", "clone", ["a.txt"], None],
            ["paths", "clone", ["phantom.txt"], None],
            ["paths", "clone", ["dir/b.txt"], None],
            ["hold", "clone", False],
        ],
    ],
    [
        "checked",
        [["remember", "clone"]],
        [
            ["ts", "clone", ["a.txt"], None],
            ["ts", "clone", ["dir/b.txt"], None],
            ["pairs", "clone", ["a.txt"], None],
            ["paths", "clone", ["phantom.txt"], None],
        ],
    ],
    [
        "deepened",
        [["filegit", "clone", "fetch", "-q", "--depth", "4", "origin", "trunk"]],
        [
            ["ts", "clone", ["a.txt"], None],
            ["paths", "clone", ["a.txt"], None],
            ["hold", "clone", True],
        ],
    ],
    [
        "unshallow",
        [["filegit", "clone", "fetch", "-q", "--unshallow", "origin", "trunk"]],
        [
            ["ts", "clone", ["a.txt"], None],
            ["pairs", "clone", ["dir/b.txt"], None],
            ["hold", "clone", False],
        ],
    ],
]


def _posix_rows(scenarios: list[list[Any]]) -> bytes:
    import tempfile

    from .gen_discovery import _clear_above
    from .gen_origin_gitfiles_attrs import _git as _pinned_git
    from .gen_origin_gitfiles_attrs import _memos
    from .gen_origin_gitfiles_walk import _machine, _packed
    from .gen_origin_reach import _environment
    from bettermemory import location_git

    rows: list[Any] = []
    run = subprocess.run
    memo: OrderedDict[Any, Any] = OrderedDict()
    with tempfile.TemporaryDirectory() as folder:
        root = Path(os.path.realpath(folder))
        _clear_above(str(root))
        environment = _environment(root)
        tick = [0]

        def put(text: str) -> str:
            return text.replace("<root>", str(root))

        def git(at: str, *args: str, files: bool = False) -> str:
            env = dict(environment)
            stamp = f"2001-02-03T04:05:{tick[0]:02d}Z"
            env.update(GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp)
            if files:
                env["GIT_ALLOW_PROTOCOL"] = "file"
            done = run(
                ["git", "-c", f"core.hooksPath={os.devnull}", *map(put, args)],
                cwd=root / at,
                env=env,
                capture_output=True,
                check=True,
                text=True,
            )
            return done.stdout

        def step(op: str, *args: Any) -> None:
            if op == "git":
                git(*args)
            elif op == "filegit":
                git(*args, files=True)
            elif op == "commit":
                at, tag, files = args
                for name, text in files.items():
                    if text is None:
                        git(at, "rm", "-q", "--", name)
                        continue
                    path = root / at / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(text.encode("utf-8"))
                    git(at, "add", "--", name)
                tick[0] += 1
                git(at, "commit", "-qm", tag)
                git(at, "tag", tag)
            elif op == "write":
                (root / args[0]).write_bytes(args[1].encode("utf-8"))
            elif op == "dir":
                (root / args[0]).mkdir()
            elif op == "remember":
                with reading():
                    at = root / args[0]
                    pair = origin.toplevel_and_head_from_files(at)
                    assert pair is not None, args
                    cut = origin_history.cuts(at)
                    assert cut is not None, args
                    key = (str(pair[0]), pair[1])
                    assert origin_history.remember(key, [], None, cut)
            else:
                raise AssertionError(op)
            tick[0] += 1

        def call(command: list[str], **kw: Any) -> Any:
            env = dict(environment)
            env.update(origin_history.AS_STORED_ENV)
            return run(command, **{**kw, "env": env})

        def reading() -> Any:
            from contextlib import ExitStack

            stack = ExitStack()
            contexts: tuple[Any, ...] = (
                _counts(),
                _machine(root),
                _pinned_git(),
                _memos(),
                _packed(),
                captured_by(_git.log, _Lines(), logging.DEBUG),
                captured_by(origin.log, _Lines(), logging.DEBUG),
                mock.patch.object(
                    location_git,
                    "_machine_configs",
                    return_value=(str(root / "machine"),),
                ),
                mock.patch.object(location_git, "_STAMPED_READS", {}),
                mock.patch.object(location_git, "_FRESH_READS", {}),
                mock.patch.object(origin_history, "_TIMESTAMPS_MEMO", memo),
                mock.patch("subprocess.run", call),
            )
            for context in contexts:
                stack.enter_context(context)
            return stack

        def ask(query: list[Any]) -> Any:
            kind, at, *rest = query
            cwd = None if at is None else root / at
            if kind == "hold":
                (walk,) = rest
                start = root / at
                held = origin_dates._hold_shallow(start, walk=walk)
                cut = origin_history.cuts(start, walk=walk)
                still = (
                    None
                    if cut is None
                    else origin_dates._shallow_held(start, cut, held, walk=walk)
                )
                return [None if held is None else sorted(held), still]
            specs, top = rest
            reader = {
                "ts": origin_dates.commit_author_timestamps_touching_pathspecs,
                "pairs": origin_dates.commit_author_sha_pairs_touching_pathspecs,
                "paths": origin_dates.paths_in_history,
            }[kind]
            return _out(
                reader(cwd, specs, toplevel=None if top is None else Path(put(top)))
            )

        for label, steps, queries in scenarios:
            for op, *args in steps:
                step(op, *args)
            answers = []
            for query in queries:
                with reading():
                    answers.append([*query, ask(query), _totals()])
            rows.append([label, steps, answers])
        data = jsonl([{"scenarios": len(rows)}, *rows])
        return data.replace(str(root).encode(), b"<root>")


def generate_posix() -> dict[str, bytes]:
    from .gen_fs_realpath import refuse_root

    refuse_root()
    return {_POSIX: _posix_rows(SCENARIOS)}
