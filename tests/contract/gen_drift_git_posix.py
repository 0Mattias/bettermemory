"""Fixtures: the count leg's git as `verify.py` binds it
(``drift_git_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/drift_host/count_git.rs``. `verify.py`
binds its git reads by import (lines 118-165): `origin`'s
`repo_toplevel`, `resolve_repo_pathspecs` and `commit_patch_stream`,
`origin_dates`' `commit_author_timestamps_touching_pathspecs`,
`commit_author_sha_pairs_touching_pathspecs` and `paths_in_history`, and
`origin_patch`'s `too_large` and `local_patch_window`. There is no
function of the binding's own: each query here calls the reference
function `verify.py` would call, with the arguments the binding forwards,
and each ``hit`` row calls `verify.resolve_hit_drift` whole over them.

The host's git runs in repositories made in a temporary directory,
isolated as `gen_origin_patch` isolates it (HOME, the global and the
system config): ``repo`` (four commits: files added, one edited, one
deleted, one edited under a folder), ``shallow`` (``git clone --depth 2``
of it over ``file://``) and ``empty`` (a folder outside any repository).
The first line is a header (the steps, the tags, the counts of queries
and hits); each other line is one call with its answer (``r``) and the
five tallies after it (``t``):

- ``k``: ``toplevel``, ``specs``, ``dates`` (the author timestamps),
  ``pairs``, ``history``, ``large`` (`too_large`), ``stream``
  (`commit_patch_stream`), ``window`` (`local_patch_window`) or ``hit``;
- ``cwd`` (a folder below the root), ``top`` (the root given, or null),
  ``shas`` (``[tag, count]`` pairs), ``specs`` (anchors for ``specs`` and
  ``hit``, pathspecs as `verify.py` spells them otherwise);
- a ``hit`` row's ``head`` (a tag; given with ``top`` as the located
  pair), ``since``, ``dates`` (the whole history's ``%at`` seconds the
  pass would read) and ``literal`` (``GIT_LITERAL_PATHSPECS`` set).

A date is ISO text; a ``hit`` answer is null, ``["unread", why]`` or
``[count, basis, claims_checked, claims_drifted]``. Claims are empty, so
no hit calls `spelled` or `literal_floor`. Every memo is cleared before
each row. POSIX only and platform-gated, as ``origin_patch_posix.jsonl``
is: the host's git writes every answer.
"""

from __future__ import annotations

import logging
import os
import subprocess
import tempfile
from contextlib import AbstractContextManager, ExitStack
from datetime import datetime
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import (
    _git,
    location_git,
    origin,
    origin_dates,
    origin_history,
    origin_patch,
    verify,
)
from bettermemory.origin_history import HistoryUnread

from ._common import captured_by, jsonl
from .gen_discovery import _clear_above
from .gen_fs_realpath import refuse_root
from .gen_origin_git import _counts, _Lines, _totals
from .gen_origin_gitfiles_attrs import _git as _pinned_git
from .gen_origin_gitfiles_attrs import _memos
from .gen_origin_gitfiles_walk import _machine, _packed
from .gen_origin_patch import _window
from .gen_origin_reach import _environment

_FILE = "drift_git_posix.jsonl"
HOME = "<root>/home"
LIT = ":(literal)"

#: ``repo``'s commits, then the shallow clone of its last two.
_STEPS: list[list[Any]] = [
    ["git", ".", "init", "-q", "-b", "trunk", "repo"],
    [
        "commit",
        "repo",
        "c1",
        {"a.txt": "1\n2\n", "dir/b.txt": "b\n", "gone.txt": "g\n"},
    ],
    ["commit", "repo", "c2", {"a.txt": "1\nchanged\n"}],
    ["rm", "repo", "c3", "gone.txt"],
    ["commit", "repo", "c4", {"dir/b.txt": "b2\n"}],
    ["clone", "2", "repo", "shallow"],
    ["dir", "empty"],
]

_R = "<root>/repo"
_S = "<root>/shallow"
_ALL = [["c1", 1], ["c2", 1], ["c3", 1], ["c4", 1]]


def _q(k: str, cwd: str, top: str | None = None, **kw: Any) -> dict[str, Any]:
    return {
        "k": k,
        "cwd": cwd,
        "top": top,
        "shas": kw.get("shas", []),
        "specs": kw.get("specs", []),
    }


def _h(
    cwd: str, top: str | None, head: str | None, specs: list[str], since: str, **kw: Any
) -> dict[str, Any]:
    row = _q("hit", cwd, top, specs=specs)
    row.update(head=head, since=since, literal=kw.get("literal", False))
    return row


_QUERIES: list[dict[str, Any]] = [
    _q("toplevel", "repo"),
    _q("toplevel", "repo/dir"),
    _q("toplevel", "shallow"),
    _q("toplevel", "empty"),
    _q(
        "specs",
        "repo",
        _R,
        specs=["a.txt", "dir", "<root>/repo/dir/b.txt", "../x", "~/x", "/elsewhere"],
    ),
    _q("specs", "repo/dir", None, specs=["b.txt", "../a.txt"]),
    _q("specs", "empty", None, specs=["a.txt"]),
    _q("specs", "repo", _R, specs=[]),
    _q("dates", "repo", _R, specs=[LIT + "a.txt"]),
    _q("dates", "repo", None, specs=[LIT + "gone.txt", LIT + "dir"]),
    _q("dates", "repo", _R, specs=[LIT + "never.txt"]),
    _q("dates", "repo", _R, specs=[]),
    _q("dates", "shallow", _S, specs=[LIT + "a.txt"]),
    _q("dates", "empty", None, specs=[LIT + "a.txt"]),
    _q("pairs", "repo", _R, specs=[LIT + "a.txt", LIT + "gone.txt"]),
    _q("pairs", "repo", _R, specs=[LIT + "never.txt"]),
    _q("pairs", "shallow", _S, specs=[LIT + "dir/b.txt"]),
    _q("history", "repo", _R, specs=[LIT + "gone.txt"]),
    _q("history", "repo", _R, specs=[LIT + "never.txt"]),
    _q("history", "shallow", None, specs=[LIT + "a.txt"]),
    _q("history", "empty", None, specs=[LIT + "a.txt"]),
    _q("large", "repo", None, shas=_ALL, specs=[LIT + "a.txt"]),
    _q("large", "repo", _R, shas=[["c2", 1]], specs=[]),
    _q(
        "stream",
        "repo",
        _R,
        shas=[["c2", 1], ["c3", 1]],
        specs=[LIT + "a.txt", LIT + "gone.txt"],
    ),
    _q("stream", "repo", None, shas=[["c4", 1]], specs=[LIT + "dir/b.txt"]),
    _q("stream", "shallow", _S, shas=[["c1", 1]], specs=[LIT + "a.txt"]),
    _q("stream", "empty", None, shas=[["c1", 1]], specs=[LIT + "a.txt"]),
    _q("window", "repo", None, shas=_ALL, specs=[LIT + "a.txt"]),
    _q("window", "shallow", _S, shas=[["c1", 1], ["c4", 1]], specs=[LIT + "dir/b.txt"]),
    _h("repo", _R, "c4", ["a.txt"], "2001-02-03T04:05:00+00:00"),
    _h("repo", _R, "c4", ["a.txt"], "2001-02-03T04:05:02+00:00"),
    _h("repo", _R, "c4", ["gone.txt", "dir"], "2001-02-03T04:05:00+00:00"),
    _h("repo", _R, "c4", ["never.txt"], "2001-02-03T04:05:00+00:00"),
    _h("repo", None, None, ["dir/b.txt"], "2001-02-03T04:05:00+00:00"),
    _h("repo", _R, "c4", ["a.txt"], "2001-02-03T04:05:00+00:00", literal=True),
    _h("shallow", _S, "c4", ["a.txt"], "2001-02-03T04:05:00+00:00"),
    _h("shallow", _S, "c4", ["dir/b.txt"], "2001-02-03T04:05:05+00:00"),
    _h("empty", None, None, ["a.txt"], "2001-02-03T04:05:00+00:00"),
]


def _date(value: datetime) -> str:
    return value.isoformat()


def _answer(kind: str, value: Any) -> Any:
    if value is None:
        return None
    if isinstance(value, Path):
        return str(value)
    if kind == "dates":
        return [_date(d) for d in value]
    if kind == "pairs":
        return [[_date(d), sha] for d, sha in value]
    if kind == "window":
        return _window(value)
    if kind == "hit":
        if isinstance(value, HistoryUnread):
            return ["unread", value.value]
        return [
            value.count,
            value.basis,
            value.claims_checked,
            list(value.claims_drifted),
        ]
    return value


def _posix() -> bytes:
    from .gen_origin_pathspecs import _home

    run = subprocess.run
    with tempfile.TemporaryDirectory() as folder:
        root = Path(os.path.realpath(folder))
        _clear_above(str(root))
        environment = _environment(root)
        tick = [0]
        tags: dict[str, str] = {}

        def put(text: str) -> str:
            return text.replace("<root>", str(root))

        def git(at: str, *args: str, **extra: str) -> str:
            env = dict(environment)
            stamp = f"2001-02-03T04:05:{tick[0]:02d}Z"
            env.update(GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp, **extra)
            done = run(
                ["git", "-c", f"core.hooksPath={os.devnull}", *map(put, args)],
                cwd=root / at,
                env=env,
                capture_output=True,
                check=True,
                text=True,
            )
            return done.stdout

        def do(op: str, *args: Any) -> None:
            if op == "git":
                git(*args)
            elif op == "commit":
                at, tag, files = args
                for name, text in files.items():
                    path = root / at / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(text.encode("utf-8"))
                    git(at, "add", "--", name)
                git(at, "commit", "-qm", tag)
                git(at, "tag", tag)
            elif op == "rm":
                at, tag, name = args
                git(at, "rm", "-q", name)
                git(at, "commit", "-qm", tag)
                git(at, "tag", tag)
            elif op == "clone":
                depth, source, target = args
                url = "file://" + str(root / source)
                git(
                    ".",
                    "clone",
                    "-q",
                    "--depth",
                    depth,
                    url,
                    target,
                    GIT_ALLOW_PROTOCOL="file",
                )
            elif op == "dir":
                (root / args[0]).mkdir()
            else:
                raise AssertionError(op)
            tick[0] += 1

        literal = [False]

        def call(command: list[str], **kw: Any) -> Any:
            env = dict(environment)
            env.update(origin_history.AS_STORED_ENV)
            if literal[0]:
                env["GIT_LITERAL_PATHSPECS"] = "1"
            return run(command, **{**kw, "env": env})

        for op, *args in _STEPS:
            do(op, *args)
        for tag in git("repo", "tag").split():
            tags[tag] = git("repo", "rev-parse", tag).strip()
        history = sorted(int(x) for x in git("repo", "log", "--format=%at").split())

        def ask(q: dict[str, Any]) -> Any:
            kind = q["k"]
            at = root / q["cwd"]
            top = None if q["top"] is None else Path(put(q["top"]))
            shas = [tags.get(n, n) for n, count in q["shas"] for _ in range(count)]
            specs = [put(s) for s in q["specs"]]
            if kind == "toplevel":
                return origin.repo_toplevel(at)
            if kind == "specs":
                return origin.resolve_repo_pathspecs(at, specs, toplevel=top)
            if kind == "dates":
                return origin_dates.commit_author_timestamps_touching_pathspecs(
                    at, specs, toplevel=top
                )
            if kind == "pairs":
                return origin_dates.commit_author_sha_pairs_touching_pathspecs(
                    at, specs, toplevel=top
                )
            if kind == "history":
                return origin_dates.paths_in_history(at, specs, toplevel=top)
            if kind == "large":
                return origin_patch.too_large(at, shas, specs, toplevel=top)
            if kind == "stream":
                return origin.commit_patch_stream(at, shas, specs, toplevel=top)
            if kind == "window":
                return origin_patch.local_patch_window(at, shas, specs, toplevel=top)
            return verify.resolve_hit_drift(
                cwd=at,
                toplevel=top,
                head=None if q["head"] is None else tags[q["head"]],
                timestamps=lambda: origin_history.author_dates(history),
                anchors=tuple(specs),
                claims=[],
                since=datetime.fromisoformat(q["since"]),
                verified_head=None,
                walked={},
            )

        rows = []
        for q in _QUERIES:
            literal[0] = bool(q.get("literal"))
            env = {"GIT_LITERAL_PATHSPECS": "1"} if literal[0] else {}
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
                mock.patch.dict(os.environ, env),
                mock.patch("subprocess.run", call),
            ]
            origin_patch._clear_memo()
            origin_history._clear_timestamps_memo()
            with ExitStack() as stack:
                for context in contexts:
                    stack.enter_context(context)
                if not literal[0]:
                    os.environ.pop("GIT_LITERAL_PATHSPECS", None)
                answer = _answer(q["k"], ask(q))
                row = dict(q)
                if q["k"] == "hit":
                    row["dates"] = history
                rows.append({**row, "r": answer, "t": _totals()})
            origin_patch._clear_memo()
            origin_history._clear_timestamps_memo()
        hits = sum(1 for r in rows if r["k"] == "hit")
        data = jsonl(
            [
                {
                    "queries": len(rows) - hits,
                    "hits": hits,
                    "tags": dict(sorted(tags.items())),
                    "steps": _STEPS,
                },
                *rows,
            ]
        )
        return data.replace(str(root).encode(), b"<root>")


def generate_posix() -> dict[str, bytes]:
    refuse_root()
    return {_FILE: _posix()}


__all__ = ["generate_posix"]
