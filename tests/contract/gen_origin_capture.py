"""Fixtures: `origin.capture`, `_resolved` and `capture_caller` over a
scripted machine (``origin_capture_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/origin_capture.rs``. Nothing runs:
`identity.workspace_declaration`, `Path.cwd`, `os.path.realpath`,
`time.monotonic`, `time.time`, `_capture_signature`,
`_probe_worktree_root`, `_git_remote_url_and_alternates`, `_git_branch`
and `_UNANSWERED.count` answer as the step says, and each read is logged
with its arguments in order. The cache is the real `_ORIGIN_CACHE`,
cleared before each row; `_register_caller_alternates` is the real one
over an empty registry, each call logged. POSIX only: `str(Path(...))`
spells every path as the host's `Path` does.

A row is a sequence of captures over one cache, ``{"n": name, "s":
[step, ...], "o": [outcome, ...]}``. A step's keys, each optional (the
header's ``defaults`` give the rest):

- ``cwd``: the explicit `cwd` (absent: None); ``src``: the source passed;
- ``caller``: `capture_caller(cwd)` in place of `capture(cwd, source=src)`;
- ``decl``: what `workspace_declaration` answers: null, ``[path,
  source]`` or ``{"raise": class}``;
- ``pcwd``: what `os.getcwd` answers to `Path.cwd`, null raising
  FileNotFoundError;
- ``real``: what `realpath` answers, a text or ``{"raise": class}``
  (absent: its argument);
- ``tree``: in place of ``real``, the real `posixpath.realpath` over a
  scripted tree, ``[[path, kind], ...]``, ``kind`` ``"d"`` (a folder),
  ``"f"`` (a file) or ``"l"`` with the link's target after it, each path
  the `os.fsdecode` of its bytes and a parent folder never listed;
  `os.lstat` and `os.readlink` encode their argument as the real ones do
  and `os.getcwd` answers ``pcwd``, unlogged (a release reads it at a
  point of its own). A tree holds no loop that a walk would `lstat`
  through, which 3.11 and 3.12 leave where 3.13 walks on;
- ``t``: the monotonic and wall clocks, each its `repr`;
- ``sig``: the answers of the signature reads in turn, the last one
  repeated: a token or ``{"raise": class}``;
- ``root``: ``[root, indeterminate, refusal]`` (``"@"`` for the probed
  directory) or ``{"raise": class}``; ``remote``: ``[repo, alternates,
  unread]``; ``branch``; ``move``: the probe (``root``, ``remote`` or
  ``branch``) that moves the count by one;
- ``bulk``: ``n`` captures of ``/w/d<i>``, ``i`` in ``range(n)``, with
  the step's other answers.

An outcome holds ``calls`` (the reads and registrations in order),
``origin`` (``[cwd, repo, branch, worktree_root, source, alternates,
indeterminate, refusal]``) or ``raise`` (the class), and the cache's
change: ``put``, each entry remembered in the step, newest last, as
``[key, captured_at, captured_wall, alternates, token, origin]`` (the
clocks as their `repr`), and ``gone``, the keys evicted. A bulk outcome
holds ``origin`` and ``entry`` (each capture's, ``"@"`` standing for its
directory), ``range`` (``[first, end)``, the indices of the directories
it remembered and still holds) and ``gone``. A text holding a surrogate
is ``{"cps": [...]}``.
"""

from __future__ import annotations

import errno
import os
import posixpath
import stat
import types
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import identity, origin

from ._common import has_surrogate, jsonl

#: The real `os.path.realpath`, taken before any step patches it.
_REALPATH = posixpath.realpath

DEFAULTS: dict[str, Any] = {
    "decl": None,
    "pcwd": "/w/proc",
    "t": ["100.0", "1000.0"],
    "sig": ["s"],
    "root": ["@", False, None],
    "remote": [None, [], False],
    "branch": None,
}

_RAISED = {
    "OSError": lambda: OSError(errno.ENOENT, "No such file or directory"),
    "ValueError": lambda: ValueError("scripted"),
    "RuntimeError": lambda: RuntimeError("scripted"),
}

_URL = "https://h/o/r"
_REFUSAL = "fatal: detected dubious ownership in repository at '/w/r'"


def _t(text: str | None) -> Any:
    if text is None or not has_surrogate(text):
        return text
    return {"cps": [ord(ch) for ch in text]}


def _origin(found: origin.Origin) -> list[Any]:
    return [
        _t(found.cwd),
        _t(found.repo),
        _t(found.branch),
        _t(found.worktree_root),
        _t(found.source),
        [_t(a) for a in found._repo_url_alternates],
        found._git_indeterminate,
        _t(found._git_refusal),
    ]


def _entry(key: str, entry: origin._OriginEntry) -> list[Any]:
    kind, token = entry.signature
    assert kind == "sig"
    return [
        _t(key),
        repr(entry.captured_at),
        repr(entry.captured_wall),
        [_t(a) for a in entry.alternates],
        token,
        _origin(entry.origin),
    ]


def _raise(spec: Any) -> None:
    if isinstance(spec, dict):
        raise _RAISED[spec["raise"]]()


def _tree_os(tree: list[list[str]], cwd: str | None) -> Any:
    """`os.lstat`, `os.readlink` and `os.getcwd` over ``tree``: each
    argument encoded by `os.fsencode` (UnicodeEncodeError, a ValueError,
    as the real calls raise it), a NUL a ValueError, a relative one read
    against ``cwd``. A folder on the way that is a link is refused: no
    walk the rows hold asks through one."""
    nodes = {os.fsencode(entry[0]): entry[1:] for entry in tree}

    def place(path: str) -> bytes:
        raw = os.fsencode(path)
        if b"\x00" in raw:
            raise ValueError("embedded null byte")
        if not raw.startswith(b"/"):
            if cwd is None:
                raise FileNotFoundError(errno.ENOENT, "No such file or directory")
            raw = os.fsencode(cwd) + b"/" + raw
        names = [n for n in posixpath.normpath(raw).split(b"/") if n]
        for i in range(1, len(names)):
            kind = kind_of(b"/" + b"/".join(names[:i]))
            if kind == "l":
                raise AssertionError(f"a walk asks through the link in {path!r}")
            if kind == "f":
                raise NotADirectoryError(errno.ENOTDIR, "Not a directory")
            if kind is None:
                raise FileNotFoundError(errno.ENOENT, "No such file or directory")
        return b"/" + b"/".join(names)

    def kind_of(raw: bytes) -> str | None:
        if raw in nodes:
            return nodes[raw][0]
        if raw == b"/" or any(k.startswith(raw + b"/") for k in nodes):
            return "d"
        return None

    def lstat(path: str) -> Any:
        kind = kind_of(place(path))
        if kind is None:
            raise FileNotFoundError(errno.ENOENT, "No such file or directory")
        mode = {"d": stat.S_IFDIR, "f": stat.S_IFREG, "l": stat.S_IFLNK}[kind]
        return types.SimpleNamespace(st_mode=mode | 0o755)

    def readlink(path: str) -> str:
        node = nodes.get(place(path))
        if node is None or node[0] != "l":
            raise OSError(errno.EINVAL, "Invalid argument")
        return os.fsdecode(os.fsencode(node[1]))

    def getcwd() -> str:
        if cwd is None:
            raise FileNotFoundError(errno.ENOENT, "No such file or directory")
        return cwd

    return mock.patch.multiple(os, lstat=lstat, readlink=readlink, getcwd=getcwd)


class _Count:
    """`_UNANSWERED`: each read of ``count`` logged."""

    def __init__(self, log: list[Any]) -> None:
        self.n = 0
        self.log = log

    @property
    def count(self) -> int:
        self.log.append(["count"])
        return self.n


def _scripted(step: dict[str, Any], log: list[Any], counter: _Count) -> Any:
    """The patches that answer one step's reads."""
    script = {**DEFAULTS, **step}
    sigs = list(script["sig"])

    def declaration() -> tuple[Path, str] | None:
        log.append(["decl"])
        decl = script["decl"]
        _raise(decl)
        if decl is None:
            return None
        assert str(Path(decl[0])) == decl[0], (
            "a declared path is spelled as Path spells it"
        )
        return Path(decl[0]), decl[1]

    class ScriptedPath(type(Path())):  # type: ignore[misc]
        @classmethod
        def cwd(cls) -> Any:
            log.append(["cwd"])
            if script["pcwd"] is None:
                raise FileNotFoundError(errno.ENOENT, "No such file or directory")
            return cls(script["pcwd"])

    def realpath(path: str, *, strict: bool = False) -> str:
        assert not strict
        log.append(["real", _t(path)])
        if "tree" in script:
            with _tree_os(script["tree"], script["pcwd"]):
                return _REALPATH(path)
        answer = script.get("real", path)
        _raise(answer)
        return str(answer)

    def clock(name: str, at: int) -> Any:
        def read() -> float:
            log.append([name])
            return float(script["t"][at])

        return read

    def signature(start: Path, *, reuse: bool = False) -> tuple[str, str]:
        log.append(["sig", _t(str(start)), reuse])
        token = sigs.pop(0) if len(sigs) > 1 else sigs[0]
        _raise(token)
        return ("sig", token)

    def moved(probe: str) -> None:
        if script.get("move") == probe:
            counter.n += 1

    def root(cwd: Path) -> tuple[str | None, bool, str | None]:
        log.append(["root", _t(str(cwd))])
        answer = script["root"]
        _raise(answer)
        moved("root")
        return (str(cwd) if answer[0] == "@" else answer[0], answer[1], answer[2])

    def remote(cwd: Path) -> tuple[str | None, tuple[str, ...], bool]:
        log.append(["remote", _t(str(cwd))])
        moved("remote")
        repo, alternates, unread = script["remote"]
        return repo, tuple(alternates), unread

    def branch(cwd: Path) -> str | None:
        log.append(["branch", _t(str(cwd))])
        moved("branch")
        return script["branch"]

    register = origin._register_caller_alternates

    def registered(repo: str, alternates: tuple[str, ...]) -> None:
        log.append(["reg", _t(repo), [_t(a) for a in alternates]])
        register(repo, alternates)

    stack = mock.patch.multiple(
        origin,
        Path=ScriptedPath,
        time=types.SimpleNamespace(monotonic=clock("mono", 0), time=clock("wall", 1)),
        _capture_signature=signature,
        _probe_worktree_root=root,
        _git_remote_url_and_alternates=remote,
        _git_branch=branch,
        _register_caller_alternates=registered,
        _UNANSWERED=counter,
    )
    return (
        stack,
        mock.patch.object(identity, "workspace_declaration", declaration),
        realpath,
    )


def _capture(step: dict[str, Any], cwd: str | None) -> origin.Origin:
    if step.get("caller"):
        return origin.capture_caller(cwd)  # type: ignore[arg-type]
    return origin.capture(cwd, source=step.get("src"))  # type: ignore[arg-type]


def _run(step: dict[str, Any]) -> tuple[list[Any], dict[str, Any]]:
    """One step: the log and what it answered."""
    log: list[Any] = []
    counter = _Count(log)
    outcome: dict[str, Any] = {}
    patches, declared, realpath = _scripted(step, log, counter)
    with patches, declared, mock.patch.object(os.path, "realpath", realpath):
        if "bulk" in step:
            origins = []
            for i in range(step["bulk"]):
                key = f"/w/d{i}"
                found = _origin(_capture(step, key))
                origins.append(_shape(found, key))
            assert all(o == origins[0] for o in origins), "every bulk capture alike"
            outcome["origin"] = origins[0]
        else:
            try:
                outcome["origin"] = _origin(_capture(step, step.get("cwd")))
            except (OSError, ValueError, RuntimeError) as exc:
                outcome["raise"] = type(exc).__name__
            outcome["calls"] = log
    return log, outcome


def _shape(value: Any, key: str) -> Any:
    """``value`` with ``key`` written ``"@"``."""
    if value == key:
        return "@"
    if isinstance(value, list):
        return [_shape(v, key) for v in value]
    return value


def _row(name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    origin._clear_origin_cache()
    outcomes = []
    with mock.patch.object(origin, "_CALLER_REPO_ALTERNATES", {}):
        for step in steps:
            before = dict(origin._ORIGIN_CACHE)
            _, outcome = _run(step)
            after = origin._ORIGIN_CACHE
            put = [(k, e) for k, e in after.items() if before.get(k) is not e]
            gone = [_t(k) for k in before if k not in after]
            if "bulk" in step:
                shapes = [_shape(_entry(k, e)[1:], k) for k, e in put]
                assert all(s == shapes[0] for s in shapes), "every bulk entry alike"
                first, last = (
                    int(k.removeprefix("/w/d")) for k in (put[0][0], put[-1][0])
                )
                assert [k for k, _ in put] == [
                    f"/w/d{i}" for i in range(first, last + 1)
                ]
                outcome["range"] = [first, last + 1]
                outcome["entry"] = shapes[0]
            elif put:
                outcome["put"] = [_entry(k, e) for k, e in put]
            if gone:
                outcome["gone"] = gone
            outcomes.append(outcome)
    origin._clear_origin_cache()
    return {"n": name, "s": steps, "o": outcomes}


def _rows() -> list[dict[str, Any]]:
    r: dict[str, Any] = {"cwd": "/w/r"}
    remote: dict[str, Any] = {
        "remote": [_URL, ["git@h:o/r", "gh:o/r"], False],
        "branch": "main",
    }
    rows: list[tuple[str, list[dict[str, Any]]]] = [
        (
            "a declaration replaces a passed source",
            [{"decl": ["/w/decl", "header"], "src": "env"}],
        ),
        ("a declaration without a source", [{"decl": ["/w/decl", "roots"]}]),
        ("no declaration keeps a passed source", [{"src": "client-info"}]),
        ("no declaration and no source", [{}]),
        ("an explicit cwd keeps no source", [{"cwd": "/w/x"}]),
        ("an explicit cwd keeps its source", [{"cwd": "/w/x", "src": "transport"}]),
        (
            "an explicit cwd asks no declaration",
            [{"cwd": "/w/x", "decl": ["/w/decl", "header"]}],
        ),
        ("a NUL in an explicit cwd", [{"cwd": "/w/a\x00b", "src": "env"}]),
        ("a NUL in a declared path", [{"decl": ["/w/\x00", "header"]}]),
        ("a NUL in the process cwd", [{"pcwd": "/w/p\x00"}]),
        ("realpath raises OSError", [{"cwd": "/w/x", "real": {"raise": "OSError"}}]),
        (
            "realpath raises ValueError",
            [{"cwd": "/w/x", "src": "env", "real": {"raise": "ValueError"}}],
        ),
        ("the process cwd is deleted", [{"pcwd": None}]),
        ("the declaration raises", [{"decl": {"raise": "RuntimeError"}}]),
        (
            "realpath's answer spelled as Path spells it",
            [
                {"cwd": "/w/l1", "real": "/w//a/./b/"},
                {"cwd": "/w/l2", "real": "//w/a"},
                {"cwd": "/w/l3", "real": "///w/a/"},
            ],
        ),
        (
            "the process cwd spelled as Path spells it",
            [{"pcwd": "/w//p/"}, {"pcwd": "//w/p"}],
        ),
        ("an empty explicit cwd", [{"cwd": ""}]),
        (
            "a relative declaration",
            [{"decl": ["rel/dir", "env"], "real": "/w/rel/dir"}],
        ),
        ("a miss kept, then a hit", [r, r]),
        ("two directories", [{"cwd": "/w/a"}, {"cwd": "/w/b"}, {"cwd": "/w/a"}]),
        ("the declared directory is the key", [{"decl": ["/w/r", "header"]}, r]),
        ("a hit takes this call's source", [{"cwd": "/w/r", "src": "env"}, r]),
        (
            "a hit never refreshes its entry",
            [r, {**r, "t": ["400.0", "1300.0"]}, {**r, "t": ["700.0", "1600.0"]}],
        ),
        ("a changed signature", [r, {**r, "sig": ["t"]}]),
        (
            "the second signature differs",
            [{**r, "sig": ["s", "u"]}, {**r, "sig": ["u"]}],
        ),
        (
            "no repository is kept",
            [{"cwd": "/w/n", "root": [None, False, None]}, {"cwd": "/w/n"}],
        ),
        ("a refused root is never kept", [{**r, "root": ["/w/r", True, _REFUSAL]}, r]),
        ("no directory is never kept", [{**r, "root": [None, True, None]}]),
        (
            "an unread remote is never kept",
            [{**r, "remote": [None, [], True], "branch": "main"}],
        ),
        (
            "a remote's alternates on a miss and a hit",
            [
                {"cwd": "/w/r/sub", "root": ["/w/r", False, None], **remote},
                {"cwd": "/w/r/sub"},
            ],
        ),
        ("a remote without alternates", [{**r, "remote": [_URL, [], False]}]),
        (
            "the root probe left unanswered",
            [{**r, "root": [None, True, None], "move": "root"}],
        ),
        ("the remote probe left unanswered", [{**r, "move": "remote"}]),
        ("the branch probe left unanswered", [{**r, "move": "branch"}, r]),
        ("a probe raises", [{**r, "root": {"raise": "ValueError"}}, r]),
        ("the signature raises", [{**r, "sig": [{"raise": "RuntimeError"}]}]),
        (
            "a surrogate-escaped cwd",
            [
                {"cwd": "/w/caf\udce9", "remote": [_URL, [], False]},
                {"cwd": "/w/caf\udce9"},
            ],
        ),
        (
            "realpath keeps the text of a name whose escapes are UTF-8",
            [
                {"cwd": "/w/\udcc3\udca9", "tree": []},
                {"cwd": "/w/\udcc3\udca9", "tree": [["/w/\u00e9", "d"]]},
                {"cwd": "/w/\u00e9", "tree": [["/w/\u00e9", "d"]]},
            ],
        ),
        (
            "realpath decodes a link's target as os.fsdecode does",
            [{"cwd": "/w/l", "tree": [["/w/l", "l", "caf\udce9"]]}],
        ),
        (
            "realpath follows a link named through its escapes",
            [
                {
                    "cwd": "/w/\udcc3\udca9/x",
                    "tree": [["/w/\u00e9", "l", "/w/v"], ["/w/v", "d"]],
                }
            ],
        ),
        (
            "realpath keys the links it saw by their text",
            [
                {
                    "cwd": "/w/\udcc3\udca9",
                    "tree": [["/w/\u00e9", "l", "b"], ["/w/b", "l", "\u00e9"]],
                }
            ],
        ),
        (
            "realpath reads a relative path against the process cwd",
            [
                {"cwd": "\udcc3\udca9", "pcwd": "/w/p", "tree": [["/w/p", "d"]]},
                {"cwd": "../x", "pcwd": "/w/p", "tree": [["/w/p", "d"]]},
            ],
        ),
        (
            "realpath of a relative path in a deleted directory",
            [{"cwd": "rel", "pcwd": None, "tree": []}],
        ),
        (
            "realpath of an unencodable name",
            [{"cwd": "/w/\ud800", "src": "env", "tree": []}],
        ),
        (
            "realpath leaves a link before a parent",
            [{"cwd": "/w/l/../x", "tree": [["/w/l", "l", "/w/v/a"], ["/w/v/a", "d"]]}],
        ),
        (
            "realpath follows a relative link",
            [{"cwd": "/w/s/a/y", "tree": [["/w/s/a", "l", "../v"], ["/w/v", "d"]]}],
        ),
        (
            "realpath passes a file in the middle",
            [{"cwd": "/w/f/x", "tree": [["/w/f", "f"]]}],
        ),
        (
            "capture_caller without a cwd",
            [{"caller": True, "decl": ["/w/decl", "header"]}, {"caller": True}],
        ),
        (
            "capture_caller with a cwd",
            [{"caller": True, "cwd": "/w/hook", "decl": ["/w/decl", "header"]}],
        ),
        (
            "the cap",
            [
                {"bulk": 257},
                {"cwd": "/w/d1"},
                {"cwd": "/w/d0"},
                {"cwd": "/w/d1"},
                {"cwd": "/w/d3"},
            ],
        ),
    ]
    for dm, dw, name in (
        (0.0, 0.0, "a hit at once"),
        (599.9, 0.0, "a hit at 599.9 seconds on the monotonic clock"),
        (600.0, 0.0, "a miss at 600 seconds on the monotonic clock"),
        (0.0, 599.9, "a hit at 599.9 seconds on the wall clock"),
        (0.0, 600.0, "a miss at 600 seconds on the wall clock"),
        (-0.5, 0.0, "a monotonic clock gone back"),
        (0.0, -0.5, "a wall clock gone back"),
    ):
        rows.append((name, [r, {**r, "t": [repr(100.0 + dm), repr(1000.0 + dw)]}]))
    return [_row(name, steps) for name, steps in rows]


def _spelled_steps(row: dict[str, Any]) -> dict[str, Any]:
    """The row with every step's texts written as `_t` writes them."""

    def spell(value: Any) -> Any:
        if isinstance(value, str):
            return _t(value)
        if isinstance(value, list):
            return [spell(v) for v in value]
        if isinstance(value, dict):
            return {k: spell(v) for k, v in value.items()}
        return value

    return {**row, "s": spell(row["s"])}


def generate_posix() -> dict[str, bytes]:
    rows = [_spelled_steps(row) for row in _rows()]
    header = {
        "fixture": "origin_capture_posix",
        "rows": len(rows),
        "defaults": DEFAULTS,
        "cache_seconds": origin.ORIGIN_CACHE_SECONDS,
        "cap": origin._ORIGIN_CACHE_CAP,
    }
    return {"origin_capture_posix.jsonl": jsonl([header, *rows])}
