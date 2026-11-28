"""A record's claimed paths as repository pathspecs and the pinned patch
stream of named commits (`origin.py`'s units origin-4 and origin-5).

``origin_pathspecs_posix.jsonl`` asks the host's git in repositories made
in a temporary directory, with HOME and git's global and system config
isolated as `gen_origin_reach` isolates them. Each row carries the steps
that make its scenario (run after the previous rows' steps) and its
queries, each with the answer and the five tallies of `gen_origin_git`:

- ``specs``: `resolve_repo_pathspecs(cwd, paths, toplevel=)` with the
  process's HOME set for the query (None: unset) and the user table
  scripted (`_USERS`; the running user has no password entry), so no row
  reads the host's homes; a claimed path or a pathspec holding a
  surrogate is written as ``{"path_cps": [...]}`` (`text_field`), the
  others as text;
- ``stream``: `commit_patch_stream(cwd, shas, pathspecs, toplevel=)`,
  each revision written as ``[name, count]`` (a tag, or the text itself,
  repeated `count` times).

A folder is relative to the scratch root; ``<root>`` in a path, a link's
target or a config value is the root. The repository is a root commit,
an edit with two hunks a line apart, a deletion and a rename, a binary
file, names with a space, a tab, a quote and a non-ASCII letter, links
(to a folder, dangling, a loop, out of the tree, the tree from outside),
an evil merge and a configuration that sets each key the stream pins the
other way, a textconv driver and an external diff among them.

``origin_pathspecs_posix_python.jsonl`` holds the paths whose answer
follows the Python release, which 3.13.13 answers: a file with parts after
it, which 3.13's strict `realpath` refuses (ENOTDIR) and 3.11 and 3.12
read past (``..`` taken lexically), and a missing path whose non-strict
read then meets a link loop, which 3.13 leaves unresolved and anchors and
3.11 and 3.12's `Path.resolve` refuse (RuntimeError).

The temporary directory must lie outside any repository: the generator
refuses one with a ``.git`` or ``HEAD`` entry above it.
"""

from __future__ import annotations

import logging
import os
import subprocess
import tempfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import _git, location_git, origin, origin_history

from ._common import captured_by, has_surrogate, jsonl, text_field
from .gen_discovery import _clear_above
from .gen_fs_realpath import refuse_root
from .gen_origin_git import _counts, _Lines, _totals
from .gen_origin_gitfiles_attrs import _git as _pinned_git
from .gen_origin_gitfiles_attrs import _memos
from .gen_origin_gitfiles_walk import _machine, _packed
from .gen_origin_reach import _environment

_POSIX = "origin_pathspecs_posix.jsonl"
_PYTHON = "origin_pathspecs_posix_python.jsonl"

#: `pwd.getpwnam`'s table: a user whose home is the repository (with a
#: trailing separator, which `expanduser` strips) and one whose home
#: starts with ``~``, which `Path.expanduser` refuses.
_USERS = {"fixture": "<root>/repo/", "tilde": "~fixture"}

UNKNOWN = "e" * 40
TOP = "<root>/repo"
HOME = "<root>/home"

#: The repository's first three commits.
_FILES = [
    [
        "commit",
        "repo",
        "c1",
        {
            "a.txt": "1\n2\n3\n4\n5\n",
            "dir/b.txt": "b\n",
            "dir/c.txt": "c\n",
            "sp ace.txt": "s\n",
            "tab\tname.txt": "t\n",
            'q"t.txt': "q\n",
            "café.txt": "c\n",
            "bin.dat": "\x00\x01\x02\n",
            "keep.txt": "k\n",
        },
    ],
    ["commit", "repo", "c2", {"a.txt": "one\n2\nthree\n4\n5\n", "café.txt": "c2\n"}],
    [
        "commit",
        "repo",
        "c3",
        {
            "dir/c.txt": None,
            "sp ace.txt": None,
            "renamed.txt": "s\n",
            'q"t.txt': "q3\n",
            "tab\tname.txt": "t3\n",
            "bin.dat": "\x00\x03\n",
        },
    ],
]

#: The links the paths read; none is committed.
_LINKS = [
    ["link", "repo/link-dir", "dir"],
    ["link", "repo/dangling", "nowhere"],
    ["link", "repo/loop", "loop"],
    ["link", "repo/out-link", "<root>/home"],
    ["link", "alias", "<root>/repo"],
]

_NAMED = ["tab\tname.txt", 'q"t.txt', "café.txt", "sp ace.txt", "renamed.txt"]

#: The stream queries the plain and the reconfigured repository both ask.
_STREAMS: list[list[Any]] = [
    ["stream", "repo", [["c1", 1]], ["a.txt", "bin.dat", *_NAMED], None],
    ["stream", "repo", [["c2", 1]], ["a.txt"], None],
    ["stream", "repo", [["c3", 1]], ["dir", "bin.dat", *_NAMED], None],
    ["stream", "repo", [["c3", 1], ["c1", 1]], ["dir/c.txt"], None],
]


def _specs(
    cwd: str | None, paths: list[Any], top: str | None = None, home: str | None = HOME
) -> list[Any]:
    return ["specs", cwd, paths, top, home]


#: Each scenario: its label, the steps that make it (run in order, after
#: the previous scenarios'), and its queries. A step is ``["git", folder,
#: *args]``, ``["commit", folder, tag, {path: text or None}]`` (None removes
#: the path; only the paths named are added), ``["write", path, text]``,
#: ``["link", path, target]``, ``["exec", path]`` (mode 0o755) or ``["dir",
#: path]``.
SCENARIOS: list[list[Any]] = [
    [
        "outside",
        [["dir", "empty"], ["dir", "home"]],
        [
            _specs(None, ["a.txt"]),
            _specs("empty", ["a.txt"]),
            ["stream", None, [["c1", 1]], ["a.txt"], None],
            ["stream", "empty", [[UNKNOWN, 1]], ["a.txt"], None],
        ],
    ],
    [
        "paths",
        [
            ["git", ".", "init", "-q", "-b", "trunk", "repo"],
            *_FILES,
            *_LINKS,
            ["write", "outside.txt", "o\n"],
        ],
        [
            _specs("repo", ["a.txt", f"{TOP}/dir/b.txt", "dir/", "keep.txt"]),
            _specs("repo", [".", TOP, f"{TOP}/", "", "./"]),
            _specs("repo", [7, None, "a.txt", ["a.txt"]]),
            _specs("repo", ["a.txt", "a.txt", "dir/b.txt", "a.txt"]),
            _specs("repo", ["<root>/outside.txt", "../outside.txt", "/"]),
            _specs("repo", ["missing.txt", "missing/deeper.txt", "dir/../a.txt"]),
            _specs("repo", ["dangling", "loop", "loop/x", "a.txt/x"]),
            _specs("repo", ["link-dir/b.txt", "out-link/x", "<root>/alias/a.txt"]),
            _specs("repo", ["<root>/REPO/dir/b.txt", "<root>/REPO", "A.TXT"]),
            _specs("repo", ["nul\x00.txt", "café.txt", "tab\tname.txt"]),
            _specs("repo/dir", ["a.txt", "b.txt", "."]),
            _specs("empty", ["a.txt"], TOP),
            _specs(None, ["a.txt"], TOP),
            _specs("repo", ["a.txt", "dir"], f"{TOP}/"),
            _specs("repo", ["~/a.txt", "~", "~/", "./~/keep.txt"], TOP, TOP),
            _specs("repo", ["~/a.txt", "~fixture/dir/b.txt"], TOP, HOME),
            _specs("repo", ["~nouser/a.txt", "~tilde/a.txt", "~fix\x00ture/a"], TOP),
            _specs("repo", ["~/a.txt", "~fixture"], TOP, None),
            _specs("repo", ["~/a.txt"], TOP, "~elsewhere"),
            _specs("repo", ["~/a.txt"], TOP, ""),
            _specs("repo", ["~/a.txt", "~"], TOP, "home"),
            _specs("repo", ["/~/a.txt", "~~/a.txt"], TOP, TOP),
            # Surrogate escapes whose bytes spell UTF-8 keep their spelling
            # where the path names the part; a link's target is decoded.
            _specs(
                "repo",
                [
                    "\udcc3\udca9",
                    "\xe9",
                    "caf\udcc3\udca9.txt",
                    "caf\xe9.txt",
                    "link-dir/\udcc3\udca9",
                    "dir/\udcc3\udca9/../b.txt",
                ],
            ),
        ],
    ],
    [
        "streams",
        [],
        [
            *_STREAMS,
            ["stream", "repo", [["c2", 1], ["c1", 1]], ["a.txt"], None],
            ["stream", "repo", [["c2", 1]], ["dir/b.txt"], None],
            ["stream", "repo/dir", [["c3", 1]], ["dir/c.txt"], None],
            ["stream", "empty", [["c2", 1]], ["a.txt"], TOP],
            ["stream", "repo", [["c2", 256]], ["a.txt"], None],
            ["stream", "repo", [["c2", 257]], ["a.txt"], None],
            ["stream", "repo", [], ["a.txt"], None],
            ["stream", "repo", [["c2", 1]], [], None],
            ["stream", "repo", [[UNKNOWN, 1]], ["a.txt"], None],
            ["stream", "repo", [["-x", 1]], ["a.txt"], None],
            ["stream", "repo", [["c2", 1]], ["a\nb"], None],
            ["stream", "empty", [["c2", 1]], ["a.txt"], None],
            # Too many commits ask git nothing, not even for the root.
            ["stream", "empty", [["c2", 257]], ["a.txt"], None],
        ],
    ],
    [
        "merge",
        [
            ["git", "repo", "checkout", "-q", "-b", "side", "c2"],
            ["commit", "repo", "s1", {"side.txt": "s\n"}],
            ["git", "repo", "checkout", "-q", "trunk"],
            ["git", "repo", "merge", "-q", "--no-ff", "--no-commit", "side"],
            ["write", "repo/keep.txt", "evil\n"],
            ["git", "repo", "add", "keep.txt"],
            ["git", "repo", "commit", "-qm", "m1"],
            ["git", "repo", "tag", "m1"],
        ],
        [
            ["stream", "repo", [["m1", 1]], ["keep.txt"], None],
            ["stream", "repo", [["m1", 1]], ["side.txt"], None],
            ["stream", "repo", [["s1", 1], ["m1", 1]], ["side.txt", "keep.txt"], None],
        ],
    ],
    [
        "configured",
        [
            ["write", "conv.sh", '#!/bin/sh\nexec tr a-z A-Z < "$1"\n'],
            ["exec", "conv.sh"],
            ["write", "ext.sh", "#!/bin/sh\necho EXTERNAL\n"],
            ["exec", "ext.sh"],
            ["write", "repo/.gitattributes", "* diff=upper\n"],
            ["git", "repo", "config", "diff.noprefix", "true"],
            ["git", "repo", "config", "diff.mnemonicPrefix", "true"],
            ["git", "repo", "config", "diff.srcPrefix", "X/"],
            ["git", "repo", "config", "diff.dstPrefix", "Y/"],
            ["git", "repo", "config", "core.quotePath", "true"],
            ["git", "repo", "config", "color.ui", "always"],
            ["git", "repo", "config", "color.diff", "always"],
            ["git", "repo", "config", "diff.interHunkContext", "9"],
            ["git", "repo", "config", "diff.upper.textconv", "<root>/conv.sh"],
            ["git", "repo", "config", "diff.external", "<root>/ext.sh"],
        ],
        [*_STREAMS, _specs("repo", ["a.txt", "café.txt"])],
    ],
]

#: The scenario of ``origin_pathspecs_posix_python.jsonl``.
PYTHON_SCENARIOS: list[list[Any]] = [
    [
        "releases",
        [
            ["git", ".", "init", "-q", "-b", "trunk", "repo"],
            ["commit", "repo", "c1", {"a.txt": "a\n", "keep.txt": "k\n"}],
            ["link", "repo/loop", "loop"],
        ],
        [
            _specs("repo", ["a.txt/../keep.txt", "a.txt/.."], TOP),
            _specs("repo", ["missing/../loop", "missing/../loop/x"], TOP),
        ],
    ],
]


def _refused(name: str) -> bool:
    """Whether `pwd.getpwnam` raises ValueError before any lookup: a NUL,
    or a surrogate `surrogateescape` cannot encode."""
    return "\x00" in name or any(
        0xD800 <= ord(c) <= 0xDFFF and not 0xDC80 <= ord(c) <= 0xDCFF for c in name
    )


def _user_table(root: Path) -> Callable[[str], Any]:
    def getpwnam(name: str) -> Any:
        if _refused(name):
            raise ValueError("getpwnam(): name not encodable")
        if name not in _USERS:
            raise KeyError(f"getpwnam(): name not found: {name!r}")
        return SimpleNamespace(pw_dir=_USERS[name].replace("<root>", str(root)))

    return getpwnam


def _carried(text: Any) -> Any:
    """A path as a row holds it: the text, or ``{"path_cps": [...]}``
    where it holds a surrogate, which the parity job's JSON reader
    refuses as a plain string."""
    if isinstance(text, str) and has_surrogate(text):
        return text_field("path", text)
    return text


def _no_entry(uid: int) -> Any:
    raise KeyError(f"getpwuid(): uid not found: {uid}")


@contextmanager
def _home(root: Path, home: str | None) -> Iterator[None]:
    """The process's HOME for one query (None: unset), and the scripted
    user table `posixpath.expanduser` reads."""
    values = {} if home is None else {"HOME": home.replace("<root>", str(root))}
    with (
        mock.patch.dict(os.environ, values),
        mock.patch("pwd.getpwnam", _user_table(root)),
        mock.patch("pwd.getpwuid", _no_entry),
    ):
        if home is None:
            os.environ.pop("HOME", None)
        yield


def _rows(scenarios: list[list[Any]]) -> bytes:
    rows: list[Any] = []
    run = subprocess.run
    with tempfile.TemporaryDirectory() as folder:
        root = Path(os.path.realpath(folder))
        _clear_above(str(root))
        environment = _environment(root)
        tick = [0]
        tags: dict[str, str] = {}

        def put(text: str) -> str:
            return text.replace("<root>", str(root))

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
                text=True,
            )
            return done.stdout

        def step(op: str, *args: Any) -> None:
            if op == "git":
                git(*args)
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
            elif op == "link":
                (root / args[0]).symlink_to(put(args[1]))
            elif op == "exec":
                (root / args[0]).chmod(0o755)
            elif op == "dir":
                (root / args[0]).mkdir()
            else:
                raise AssertionError(op)
            tick[0] += 1

        def call(command: list[str], **kw: Any) -> Any:
            env = dict(environment)
            env.update(origin_history.AS_STORED_ENV)
            return run(command, **{**kw, "env": env})

        def place(name: str | None) -> Path | None:
            return None if name is None else root / name

        def ask(query: list[Any]) -> Any:
            kind, cwd, *rest = query
            if kind == "specs":
                paths, top, home = rest
                given = [put(p) if isinstance(p, str) else p for p in paths]
                with _home(root, home):
                    found = origin.resolve_repo_pathspecs(
                        place(cwd),
                        given,
                        toplevel=None if top is None else Path(put(top)),
                    )
                return None if found is None else [_carried(s) for s in found]
            shas, specs, top = rest
            named = [tags.get(name, name) for name, count in shas for _ in range(count)]
            with _home(root, HOME):
                stream = origin.commit_patch_stream(
                    place(cwd),
                    named,
                    specs,
                    toplevel=None if top is None else Path(put(top)),
                )
            assert stream is None or not has_surrogate(stream), stream
            return stream

        for label, steps, queries in scenarios:
            for op, *args in steps:
                step(op, *args)
            if (root / "repo" / ".git").is_dir():
                for tag in git("repo", "tag").split():
                    tags[tag] = git("repo", "rev-parse", tag).strip()
            answers = []
            for query in queries:
                with (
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
                    mock.patch("subprocess.run", call),
                ):
                    answer = ask(query)
                    shown = query
                    if query[0] == "specs":
                        shown = [
                            *query[:2],
                            [_carried(p) for p in query[2]],
                            *query[3:],
                        ]
                    answers.append([*shown, answer, _totals()])
            rows.append([label, steps, answers])
        data = jsonl(
            [{"scenarios": len(rows), "tags": dict(sorted(tags.items()))}, *rows]
        )
        return data.replace(str(root).encode(), b"<root>")


def generate_posix() -> dict[str, bytes]:
    refuse_root()
    return {_POSIX: _rows(SCENARIOS)}


def generate_posix_python() -> dict[str, bytes]:
    refuse_root()
    return {_PYTHON: _rows(PYTHON_SCENARIOS)}
