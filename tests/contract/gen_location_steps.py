"""Fixtures: the live steps of `location._capture_uncached`
(``location_steps.jsonl``, ``location_steps_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/location/steps.rs``.

``location_steps`` (not gated) pins the tag peel of `githead.head_commit`
(1065-1074) over loose objects written by hand (zlib streams of stored
blocks, `gen_gitobjects_reader`'s builders, so every zlib reads them
alike): `head_sha` answers None and `_resolve` the case's target, so the
reference's own loop reads the objects through `gitobjects.ObjectReader`.
A row is ``{"objects": [[rel, bytes], ...], "target": sha, "a": answer}``,
the bytes spelled as `gen_gitobjects._sp` spells them, under ``g/objects``.

``location_steps_posix`` (POSIX only: links and modes on disk, the C
library's ``statx``) pins `_capture_uncached` over trees written by hand
in a fresh scratch folder ``@`` (no git binary): ``"t"`` lists ``["d",
rel]``, ``["t", rel, text]`` (``@`` in the text is the folder), ``["f",
rel, bytes]`` and ``["p", rel]`` (a FIFO). The git on PATH is data (release 2.54, ``_reads_compat``
True), the pin records an empty folder, ``GIT_CEILING_DIRECTORIES`` the
case's folder's parent, every other discovery variable unset,
``socket.gethostname`` answers ``host-a``, ``random._urandom`` (the
token's randomness) a fixed pattern, and `location_git._rewrites` one
remote and one config file. A row records the capture (paths relative to
``@``), the arguments `read_remotes` was given and what it answered, and
the token file's text after the capture. Every value that follows the
disk is a label: each object key by its first appearance (``K1``,
``K2``, ...) and an init stamp's inode and times as ``i`` and ``t``; the
ticks are their value (False on a file system that keeps nanoseconds). ``"gap"`` rows hold the reference's
answer where this build declines (an OSError out of discovery, a
``realpath`` that raises).
"""

from __future__ import annotations

import os
import random
import shutil
import socket
import sys
import tempfile
from collections.abc import Iterator
from contextlib import ExitStack
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import gitdir_pin, githead, location, location_git
from bettermemory import gitfile_rule as g

from ._common import jsonl
from .gen_gitobjects import _sp
from .gen_gitobjects_reader import _commit, _loose, _name

_VARS = (
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CEILING_DIRECTORIES",
)
HOST = "host-a"
URL = "https://example.invalid/r.git"
PROJECT = '[project]\nid = "bmp_0123456789ABCDEFGHJKMNPQRS"\nname = "p"\n'


def _header(name: str, rows: list[Any]) -> dict[str, Any]:
    return {"cases": len(rows), "fixture": name}


def pattern(n: int) -> bytes:
    """The random bytes both sides read: a fixed pattern of `n` bytes."""
    return bytes((7 * i + 3) % 256 for i in range(n))


def _tag(target: bytes | str, kind: str = "commit", raw: bytes | None = None) -> bytes:
    sha = target if isinstance(target, str) else target.hex()
    head = raw if raw is not None else f"object {sha}\n".encode()
    return head + f"type {kind}\ntag v\ntagger T <t@u> 1700000000 +0000\n\nm\n".encode()


# ---------------------------------------------------------------------------
# The peel


def _peel_cases() -> Iterator[tuple[str, list[tuple[str, bytes]], str]]:
    blob = _name("blob", b"b\n")
    tree_body = b"100644 a\x00" + blob
    tree = _name("tree", tree_body)
    commit_body = _commit(tree, [])
    commit = _name("commit", commit_body)
    base = [
        _loose("blob", b"b\n"),
        _loose("tree", tree_body),
        _loose("commit", commit_body),
    ]

    def chain(n: int, last: bytes) -> tuple[list[tuple[str, bytes]], str]:
        objs, target = [], last
        for i in range(n):
            body = _tag(target) + b"#" * i
            objs.append(_loose("tag", body))
            target = _name("tag", body)
        return objs, target.hex()

    yield "a commit", base, commit.hex()
    for n in (1, 2, 7, 8, 9):
        objs, top = chain(n, commit)
        yield f"{n} tags", base + objs, top
    for note, raw in (
        ("an uppercase name", f"object {commit.hex().upper()}\n".encode()),
        ("spaces and a tab around", f"object  \t{commit.hex()} \x0b\x0c\r\n".encode()),
        ("a byte str.strip strips", f"object {commit.hex()}\x1c\n".encode()),
        ("no newline", f"object {commit.hex()}".encode()),
        ("a short name", f"object {commit.hex()[:39]}\n".encode()),
        ("a 64-digit name", f"object {commit.hex()}{'0' * 24}\n".encode()),
        ("no object line", f"type commit\nobject {commit.hex()}\n".encode()),
        ("object without its space", f"object\t{commit.hex()}\n".encode()),
    ):
        body = raw + b"type commit\n"
        yield (
            f"a tag with {note}",
            base + [_loose("tag", body)],
            _name("tag", body).hex(),
        )
    yield "a tree", base, tree.hex()
    yield "a blob", base, blob.hex()
    yield "nothing there", base, "1" * 40
    blob_tag = _tag(blob, "blob")
    yield (
        "a tag of a blob",
        base + [_loose("tag", blob_tag)],
        _name("tag", blob_tag).hex(),
    )
    # A blob whose text starts as a tag's does: only a tag is followed.
    fake = f"object {commit.hex()}\n".encode()
    yield (
        "a blob that reads as a tag",
        base + [_loose("blob", fake)],
        _name("blob", fake).hex(),
    )


def _peel(objects: list[tuple[str, bytes]], target: str) -> str | None:
    with tempfile.TemporaryDirectory() as tmp:
        root = os.path.realpath(tmp)
        for rel, data in objects:
            path = os.path.join(root, "g", "objects", *rel.split("/"))
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as fh:
                fh.write(data)
        os.makedirs(os.path.join(root, "g", "objects", "pack"), exist_ok=True)
        gd = githead.GitDir(Path(root, "g"), Path(root, "g"), Path(root))
        with (
            mock.patch.object(githead, "head_sha", lambda _gd: None),
            mock.patch.object(
                githead, "_resolve", lambda _gd: (b"refs/tags/v", target)
            ),
        ):
            return githead.head_commit(gd)


def generate() -> dict[str, bytes]:
    rows = [
        {
            "note": note,
            "objects": [[rel, _sp(data)] for rel, data in objects],
            "target": target,
            "a": _peel(objects, target),
        }
        for note, objects, target in _peel_cases()
    ]
    return {"location_steps.jsonl": jsonl([_header("location_steps", rows), *rows])}


# ---------------------------------------------------------------------------
# The capture


HEAD_MAIN = "ref: refs/heads/main\n"


def _repo(at: str, head: str = HEAD_MAIN, bare: bool = False) -> list[Any]:
    config = "[core]\n\trepositoryformatversion = 0\n"
    if bare:
        config += "\tbare = true\n"
    return [
        ["d", f"{at}/objects/pack"],
        ["d", f"{at}/refs/heads"],
        ["d", f"{at}/refs/tags"],
        ["t", f"{at}/HEAD", head],
        ["t", f"{at}/config", config],
        ["t", f"{at}/description", "a repository\n"],
        ["t", f"{at}/info/exclude", "# nothing\n"],
    ]


def _objects(at: str, objs: list[tuple[str, bytes]]) -> list[Any]:
    return [["f", f"{at}/objects/{rel}", _sp(data)] for rel, data in objs]


def _cases() -> Iterator[dict[str, Any]]:
    blob = _name("blob", PROJECT.encode())
    tree_body = b"100644 bettermemory.toml\x00" + blob
    tree = _name("tree", tree_body)
    commit_body = _commit(tree, [])
    commit = _name("commit", commit_body).hex()
    objs = [
        _loose("blob", PROJECT.encode()),
        _loose("tree", tree_body),
        _loose("commit", commit_body),
    ]
    tag_body = _tag(commit)
    tag = _name("tag", tag_body).hex()
    branch = ["t", "r/.git/refs/heads/main", commit + "\n"]
    repo = _repo("r/.git") + [branch] + _objects("r/.git", objs)

    def case(note: str, t: list[Any], cwd: str, **kw: Any) -> dict[str, Any]:
        return {"note": note, "t": t, "cwd": cwd, **kw}

    yield case("the cwd is gone", [], "nope")
    yield case("outside", [["d", "o/sub"]], "o/sub")
    folder = [
        ["d", "f/sub"],
        ["t", "f/bettermemory.toml", PROJECT],
        ["t", "f/x.txt", "xyz\n"],
    ]
    yield case("a folder with a project file", folder, "f/sub")
    yield case("a folder with its manifest", folder, "f/sub", manifest=True)
    # A project file that names no project is an error line of the walk.
    malformed = [["d", "f/sub"], ["t", "f/bettermemory.toml", "[project]\nid = 5\n"]]
    yield case("a project file that names no project", malformed, "f/sub")
    # `tomllib` lets `int()`'s ValueError past its digit limit rise, and
    # the capture with it; the text is the same under 3.11 to 3.14.
    digits = [
        ["d", "f/sub"],
        ["t", "f/bettermemory.toml", f"[project]\nid = {'1' * 5000}\n"],
    ]
    yield case("a project file past the digit limit", digits, "f/sub")
    yield case("a primary checkout on a branch", repo + [["d", "r/src"]], "r/src")
    yield case(
        "detached",
        _repo("r/.git", head=commit + "\n") + _objects("r/.git", objs),
        "r",
    )
    yield case(
        "a tag peeled",
        _repo("r/.git", head="ref: refs/tags/v1\n")
        + [["t", "r/.git/refs/tags/v1", tag + "\n"]]
        + _objects("r/.git", objs + [_loose("tag", tag_body)]),
        "r",
    )
    yield case(
        "a tag whose reader raises",
        _repo("r/.git", head="ref: refs/tags/v1\n")
        + [["t", "r/.git/refs/tags/v1", tag + "\n"]]
        + [["f", "r/.git/objects/info/alternates", _sp(b"/a\x00b\n")]],
        "r",
    )
    linked = _repo("m/.git") + [["t", "m/.git/refs/heads/main", commit + "\n"]]
    linked += [
        ["t", "m/.git/worktrees/w/HEAD", "ref: refs/heads/main\n"],
        ["t", "m/.git/worktrees/w/commondir", "../..\n"],
        ["t", "m/.git/worktrees/w/gitdir", "@/w/.git\n"],
        ["t", "w/.git", "gitdir: @/m/.git/worktrees/w\n"],
    ]
    yield case("a linked worktree", linked + _objects("m/.git", objs), "w")
    # Its repository moved: the `.git` file met first names what is gone. One
    # that names no directory is passed over.
    lost = [["d", "w/sub"], ["t", "w/.git", "gitdir: @/m/.git/worktrees/w\n"]]
    yield case("a linked worktree whose repository moved", lost, "w/sub")
    named = [["d", "p"], ["t", "p/.git", "no git file\n"]]
    yield case("a .git file that names no directory", named, "p")
    # A bare repository cloned as `.git` has no main working tree around its
    # worktrees, and a `core.worktree` puts it elsewhere (ENG-441).
    for note, core in (
        ("bare", "\tbare = true\n"),
        ("elsewhere", "\tworktree = @/z\n"),
    ):
        config = "[core]\n\trepositoryformatversion = 0\n" + core
        yield case(
            f"a linked worktree of a .git {note}",
            linked + [["t", "m/.git/config", config]] + _objects("m/.git", objs),
            "w",
        )
    yield case("bare", _repo("b.git", bare=True), "b.git")
    # A bare repository is never given a token, whatever the policy.
    yield case(
        "bare, the token's policy on",
        _repo("b.git", bare=True),
        "b.git",
        write_token=True,
    )
    # Discovery reads HEAD as git does (`read_head` True): a `.git` whose
    # HEAD git does not read is no repository, so the folder is outside.
    unread = [
        ["d", "x/.git/objects"],
        ["d", "x/.git/refs"],
        ["t", "x/.git/HEAD", "garbage\n"],
    ]
    yield case("a HEAD git does not read", unread, "x")
    walked_past = [[k, "r/" + at, *rest] for k, at, *rest in unread]
    yield case("one inside another repository", [*repo, *walked_past], "r/x")
    kept = _repo("kg") + [
        ["t", "kg/refs/heads/main", commit + "\n"],
        ["t", "k/.git", "gitdir: @/kg\n"],
    ]
    yield case("a git directory kept apart", kept + _objects("kg", objs), "k")
    tracked = repo + [
        ["t", "r/bettermemory.toml", PROJECT],
        ["t", "r/.git/shallow", commit + "\n"],
    ]
    yield case("a project file tracked in HEAD's tree", tracked, "r")
    # `os.path.isfile` is S_ISREG: a FIFO named shallow is not shallow.
    fifo = [*repo, ["t", "r/bettermemory.toml", PROJECT], ["p", "r/.git/shallow"]]
    yield case("shallow a FIFO", fifo, "r")
    yield case(
        "a tracked file whose reader raises",
        tracked + [["f", "r/.git/objects/info/alternates", _sp(b"/a\x00b\n")]],
        "r",
    )
    token = [
        "t",
        "r/.git/info/bettermemory",
        "bettermemory checkout token v1\n0123456789ABCDEFGHJKMNPQRS\n",
    ]
    yield case("the token present", repo + [token], "r", write_token=True)
    yield case("the token absent, not written", repo, "r")
    yield case("the token written", repo, "r", write_token=True)
    yield case(
        "an empty repository and its manifest",
        _repo("e/.git") + [["t", "e/a.txt", "a\n"]],
        "e",
        manifest=True,
    )
    yield case("the remotes not settled", repo, "r", declined="a condition not read")
    yield case("discovery raises an OSError", [["d", "o"]], "o", gap="discovery")
    yield case("realpath raises", [], ".", gap="realpath")


def _build(base: str, tree: list[Any]) -> None:
    for item in tree:
        path = os.path.join(base, *item[1].split("/"))
        if item[0] == "d":
            os.makedirs(path, exist_ok=True)
            continue
        os.makedirs(os.path.dirname(path), exist_ok=True)
        if item[0] == "p":
            # POSIX only, as the file is: Windows has no FIFO to make.
            if sys.platform != "win32":
                os.mkfifo(path)
            continue
        data = item[2].replace("@", base).encode() if item[0] == "t" else _unsp(item[2])
        with open(path, "wb") as fh:
            fh.write(data)


def _unsp(spelled: Any) -> bytes:
    if isinstance(spelled, str):
        return bytes.fromhex(spelled)
    out = bytearray()
    for piece in spelled:
        out += (
            bytes.fromhex(piece)
            if isinstance(piece, str)
            else bytes.fromhex(piece[0]) * piece[1]
        )
    return bytes(out)


class _Labels:
    def __init__(self, base: str) -> None:
        self.base = base
        self.keys: dict[Any, str] = {}

    def text(self, s: Any) -> Any:
        return s.replace(self.base, "@") if isinstance(s, str) else s

    def key(self, k: Any) -> Any:
        if k is None:
            return None
        return self.keys.setdefault(tuple(k), f"K{len(self.keys) + 1}")


def _capture(c: Any, lab: _Labels) -> dict[str, Any]:
    t = lab.text
    return {
        "cwd": t(c.cwd),
        "state": c.state,
        "root": t(c.root),
        "kind": c.kind,
        "git_dir": t(c.git_dir),
        "common_dir": t(c.common_dir),
        "cwd_key": lab.key(c.cwd_key),
        "object_key": lab.key(c.object_key),
        "common_object_key": lab.key(c.common_object_key),
        "root_object_key": lab.key(c.root_object_key),
        "head": c.head,
        "branch": c.branch,
        "ref_tips": list(c.ref_tips),
        "remote_keys": list(c.remote_keys),
        "alias_keys": list(c.alias_keys),
        "other_keys": list(c.other_keys),
        "config_files": [[t(p), list(s) if s else s] for p, s in c.config_files],
        "config_sources": list(c.config_sources),
        "shallow": c.shallow,
        "token": c.token,
        "token_written": c.token_written,
        "token_status": c.token_status,
        "stamps": [[s[0], "i", "t", "t", s[4]] for s in c.stamps],
        "ticks": c.ticks,
        "files": [[f.id, f.name, t(f.dir), t(f.path), lab.key(f.key)] for f in c.files],
        "file_errors": [t(e) for e in c.file_errors],
        "file_tracked": c.file_tracked,
        "evicted": c.evicted,
        "detail": t(c.detail),
        "manifest": None
        if c.manifest is None
        else [c.manifest[0], [list(e) for e in c.manifest[1]]],
        "hostname": c.hostname,
        "kept_apart": c.kept_apart,
        "main_tree": c.main_tree,
    }


def _run(case: dict[str, Any], top: str, act: Any = None) -> dict[str, Any]:
    """The case's row. `act`, where given, is run in place of the uncached
    capture, under the same host: `act(cwd, lab)` answers the row's ``a``
    (`gen_caller_host`)."""
    base = os.path.join(top, "@")
    os.makedirs(base)
    pins = os.path.join(top, "pins")
    os.makedirs(pins)
    _build(base, case["t"])
    lab = _Labels(base)
    asked: list[Any] = []
    real_read = location_git.read_remotes

    def rewrites(common: str, git_dir: str) -> Any:
        files: list[tuple[str, tuple[int, int, int, int, int] | None]] = [
            (os.path.join(common, "config"), (1, 2, 3, 4, 5))
        ]
        return location_git._Remotes(
            [(URL, None, False)], files, ("sys-config",), case.get("declined")
        )

    def read_remotes(common: str, git_dir: str, key: Any) -> Any:
        got = real_read(common, git_dir, key)
        asked.append(
            {
                "args": [lab.text(common), lab.text(git_dir)],
                "keys": list(got.keys),
                "aliases": list(got.aliases),
                "others": list(got.others),
                "sources": list(got.sources),
                "files": [[lab.text(p), list(s) if s else s] for p, s in got.files],
                "declined": got.declined,
            }
        )
        return got

    def gap_discover(start: str, *a: Any, **k: Any) -> Any:
        raise PermissionError(13, "Permission denied", start)

    def gap_getcwd() -> str:
        raise FileNotFoundError(2, "No such file or directory")

    with ExitStack() as stack:
        stack.enter_context(mock.patch.dict(os.environ))
        for name in _VARS:
            os.environ.pop(name, None)
        os.environ["GIT_CEILING_DIRECTORIES"] = top
        for obj, attr, value in (
            (g, "_git_is_at_least", lambda want: (2, 54) >= want),
            (g, "_reads_compat", lambda: True),
            (g, "_RECORDED_BUDGET", 60.0),
            (gitdir_pin, "pins_dir", lambda: Path(pins)),
            (socket, "gethostname", lambda: HOST),
            (location_git, "_rewrites", rewrites),
            (location, "read_remotes", read_remotes),
        ):
            stack.enter_context(mock.patch.object(obj, attr, value))
        stack.enter_context(mock.patch.object(random, "_urandom", pattern))
        if case.get("gap") == "discovery":
            stack.enter_context(mock.patch.object(location, "_discover", gap_discover))
        if case.get("gap") == "realpath":
            stack.enter_context(mock.patch.object(os, "getcwd", gap_getcwd))
        location_git._clear_above()
        cwd = case["cwd"] if case["cwd"] == "." else os.path.join(base, case["cwd"])
        uncached = location._capture_uncached
        if case.get("gap") == "realpath":
            # A test session's guard reads the cwd through `realpath`,
            # which the patched `os.getcwd` breaks: the original is kept.
            uncached = getattr(uncached, "__wrapped__", uncached)
        try:
            if act is not None:
                answer: Any = act(cwd, lab)
            else:
                got = uncached(
                    cwd,
                    write_token=case.get("write_token", False),
                    budget=1.0,
                    manifest=case.get("manifest", False),
                )
                answer = _capture(got, lab)
        except ValueError as exc:
            answer = {"raise": f"{type(exc).__name__}: {exc}"}
    token = None
    for git_dir in ("r/.git", "kg", "m/.git/worktrees/w", "b.git"):
        path = os.path.join(base, *git_dir.split("/"), "info", "bettermemory")
        if os.path.isfile(path):
            with open(path, encoding="ascii") as fh:
                token = [git_dir, fh.read()]
    row: dict[str, Any] = {"note": case["note"], "t": case["t"], "cwd": case["cwd"]}
    for k in ("write_token", "manifest", "declined", "gap"):
        if k in case:
            row[k] = case[k]
    row["remotes"] = asked
    row["a"] = answer
    row["token_file"] = token
    return row


def generate_posix() -> dict[str, bytes]:
    rows = []
    for case in _cases():
        top = os.path.realpath(tempfile.mkdtemp())
        try:
            rows.append(_run(case, top))
        finally:
            for d, _, _ in os.walk(top):
                os.chmod(d, 0o755)
            shutil.rmtree(top)
    return {
        "location_steps_posix.jsonl": jsonl(
            [_header("location_steps_posix", rows), *rows]
        )
    }
