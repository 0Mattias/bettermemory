"""Fixtures: the daemon client's state files (``daemon_state.jsonl``,
``daemon_state_darwin.jsonl``, ``daemon_state_writes.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_state.rs``. This pins it to
`_daemon_client`'s `resolve_state_dir`, `canonical_store_path` (with
`_folded_entry`), `state_file_for`, `log_file_for`, `lock_file_for`,
`spawn_lock_file_for`, `read_state_file`, `write_state` (through
`_fsutil.replace_atomic`) and `remove_state`, and to the module's
constants.

Each case runs in a fresh scratch directory, resolved first (macOS's
``/private`` prefix is part of it), with ``HOME`` at ``<scratch>/h`` and
``XDG_STATE_HOME`` at ``<scratch>/h/.local/state``; every path under
it is written with ``<scratch>`` (``@`` in a tree or a query) and every
digest of such a path as ``<digest16>``: the reader computes it again from
the canonical path it resolves. The first line is a header (the count and
the constants); then one line per case, by ``k``:

- ``dir``: `resolve_state_dir()` with the variable set to ``v`` (absent:
  unset) and ``HOME`` to ``home``: ``r`` the answer, ``"<default>"`` where
  it is the platform's default (platformdirs answers otherwise on Linux
  and macOS, so it is not written), or ``{"raised": class}``;
- ``canon``: `canonical_store_path(q)` in a tree (``d`` folders, ``f``
  files, ``l`` links to their targets, ``m`` octal modes set last) from
  the working directory ``cwd``: ``r`` the answer (``text_field``) or the
  class raised, and ``n`` the names `state_file_for`, `log_file_for`,
  `lock_file_for` and `spawn_lock_file_for` give it under ``<scratch>/s``
  (each the name alone), or the class raised;
- ``read``: `read_state_file` of a file holding ``x`` (hex), of a folder
  (``x`` ``"dir"``) or of nothing (``x`` null): ``r`` `json.dumps` of the
  answer (its keys in the file's order) or null;
- ``remove``: `remove_state(<scratch>/s, <scratch>/m/memory.sqlite,
  pid=pid)` over a state file holding ``x`` (hex) or none: ``gone``
  whether it is gone afterwards;
- ``write``: `write_state(<scratch>/w/a/b, state)` with ``os.getpid()``
  answering 4242, ``state`` a `neutral` description, and ``pre`` what is
  at the state file's path first (``"dir"``, a folder; ``"old"``, an old
  file): ``r`` the state file's name or the class raised, ``text`` its
  text, ``modes`` the octal modes of the folders it made and of the state
  file, ``left`` what the state folder holds afterwards.

``daemon_state_darwin.jsonl`` holds the ``canon`` cases whose answer
needs a volume that folds case and Unicode normalization (macOS's
default), with ``folds`` in the header: elsewhere `_folded_entry` finds
nothing and the spelling is kept. It is gated on the platform.

Both files are POSIX only (`generate.POSIX_ONLY`): the trees hold links
and a folder this user cannot list (`refuse_root`), and the answers are
``posixpath``'s. No case reads a link loop, whose answer follows the
Python release.

``daemon_state_writes.jsonl`` (not gated) holds the native build's stated
difference D1: `write_state` whose rename fails removes its
``<name>.<pid>.tmp``, where the reference leaves it until the same pid
writes again. A rename over a real folder fails otherwise per host
(IsADirectoryError on POSIX, PermissionError tried five times on
Windows), so the rename is scripted: `write_state(<state folder>,
{"store": STORE})` with the rename failing with ``replace`` (an errno
name) and the temporary file's unlink with ``unlink`` (null: it
succeeds); ``r`` the class raised and ``left`` what the state folder
holds afterwards, digests written ``<digest16>``. `_d1_failed_replace`
computes this build's answer, and ``reference`` holds the reference's
own answer (its `write_state` run in a scratch folder with
`_fsutil.replace_atomic` raising the same errno) on the keys where the
two differ.
"""

from __future__ import annotations

import errno
import json
import os
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _daemon_client as dc

from ._common import jsonl, neutral, text_field
from .gen_fs_realpath import refuse_root

PID = 4242
ABSENT = "/nonexistent-bm-fixture"

#: `resolve_state_dir` as the module defines it, taken when this module is
#: imported: the test suite wraps the module's name in a guard
#: (``tests/conftest.py``) that fails a test whose state folder lies outside
#: pytest's own, and the answers here are computed for folders outside it
#: (``/x/y``, a scratch folder of `tempfile`) and never written to.
_RESOLVE_STATE_DIR = dc.resolve_state_dir


@contextmanager
def _scratch(home: str = "@/h") -> Iterator[str]:
    saved = dict(os.environ)
    saved_cwd = os.getcwd()
    with tempfile.TemporaryDirectory() as raw:
        root = os.path.realpath(raw)
        try:
            os.makedirs(os.path.join(root, "h"))
            os.environ.pop(dc.STATE_DIR_ENV, None)
            os.environ["HOME"] = home.replace("@", root)
            os.environ["XDG_STATE_HOME"] = os.path.join(root, "h/.local/state")
            dc.canonical_store_path.cache_clear()
            yield root
        finally:
            dc.canonical_store_path.cache_clear()
            os.chdir(saved_cwd)
            os.environ.clear()
            os.environ.update(saved)
            for here, dirs, _ in os.walk(root):
                for d in dirs:
                    os.chmod(os.path.join(here, d), 0o700)


def _back(root: str, text: str) -> str:
    return text.replace(root, "<scratch>")


def _raised(error: BaseException) -> dict[str, str]:
    return {"raised": type(error).__name__}


# resolve_state_dir: (value or None, HOME).
DIRS: list[tuple[str | None, str]] = [
    (None, "@/h"),
    ("", "@/h"),
    ("a//b/./", "@/h"),
    ("/x/y/", "@/h"),
    ("//x/./y", "@/h"),
    ("///x", "@/h"),
    (".", "@/h"),
    ("x/~", "@/h"),
    ("/~", "@/h"),
    ("~", "@/h"),
    ("~/", "@/h"),
    ("~/x//y/.", "@/h"),
    ("~", "@/h/"),
    ("~/x", "/"),
    ("~", ""),
    ("~/x", "rel/./h"),
    ("~nosuchuser-bm-fixture", "@/h"),
    ("~nosuchuser-bm-fixture/x", "@/h"),
    ("/s/\udcff/t", "@/h"),
    ("~/\udcfe", "@/h"),
]


def _dir_rows() -> Iterator[dict[str, Any]]:
    for value, home in DIRS:
        with _scratch(home) as root:
            if value is not None:
                os.environ[dc.STATE_DIR_ENV] = value
            row: dict[str, Any] = {"k": "dir", "home": home}
            if value is not None:
                row.update(text_field("v", value))
            try:
                assert _RESOLVE_STATE_DIR.__module__ == dc.__name__
                got = str(_RESOLVE_STATE_DIR())
            except Exception as error:  # noqa: BLE001
                row["r"] = _raised(error)
            else:
                if not value:
                    import platformdirs

                    assert got == str(Path(platformdirs.user_state_dir("bettermemory")))
                    got = "<default>"
                row.update(text_field("r", _back(root, got)))
            yield row


class Tree:
    def __init__(
        self,
        q: str,
        *,
        d: tuple[str, ...] = (),
        f: tuple[str, ...] = (),
        links: dict[str, str] | None = None,
        modes: dict[str, int] | None = None,
        cwd: str = "@",
    ) -> None:
        self.q, self.d, self.f, self.cwd = q, d, f, cwd
        self.links = links or {}
        self.modes = modes or {}

    def make(self, root: str) -> None:
        for d in self.d:
            os.makedirs(os.path.join(root, d), exist_ok=True)
        for f in self.f:
            Path(root, f).write_bytes(b"")
        for link, target in self.links.items():
            os.symlink(target.replace("@", root), os.path.join(root, link))
        for path, mode in self.modes.items():
            os.chmod(os.path.join(root, path), mode)

    def spec(self) -> dict[str, Any]:
        out: dict[str, Any] = {"k": "canon", "cwd": self.cwd, **text_field("q", self.q)}
        if self.d:
            out["d"] = list(self.d)
        if self.f:
            out["f"] = list(self.f)
        if self.links:
            out["l"] = self.links
        if self.modes:
            out["m"] = {p: f"{m:o}" for p, m in self.modes.items()}
        return out


STORE = {"d": ("store",), "f": ("store/memory.sqlite",)}
LOCKED = {
    "d": ("locked", "locked/inner"),
    "f": ("locked/inner/memory.sqlite",),
    "links": {"locked/ln": "inner"},
    "modes": {"locked": 0o300},
}

CANON: list[Tree] = [
    Tree("@/store/memory.sqlite", **STORE),  # type: ignore[arg-type]
    Tree("@/store/none.sqlite", **STORE),  # type: ignore[arg-type]
    Tree("@/nodir/sub/memory.sqlite", **STORE),  # type: ignore[arg-type]
    Tree("@/store/", **STORE),  # type: ignore[arg-type]
    Tree("@/store/../store/./memory.sqlite", **STORE),  # type: ignore[arg-type]
    Tree("@//store//memory.sqlite", **STORE),  # type: ignore[arg-type]
    Tree("@/alias/memory.sqlite", **STORE, links={"alias": "@/store"}),  # type: ignore[arg-type]
    Tree("@/rel/memory.sqlite", **STORE, links={"rel": "store"}),  # type: ignore[arg-type]
    Tree("@/up/store/memory.sqlite", d=("sub",), f=(), links={"up": "sub/.."}),
    Tree("@/dang/memory.sqlite", links={"dang": "@/gone/x"}),
    Tree("@/file/memory.sqlite", f=("file",)),
    Tree("store/memory.sqlite", **STORE),  # type: ignore[arg-type]
    Tree("memory.sqlite", **STORE, cwd="@/store"),  # type: ignore[arg-type]
    Tree("../store/memory.sqlite", **STORE, cwd="@/store"),  # type: ignore[arg-type]
    Tree(".", **STORE, cwd="@/store"),  # type: ignore[arg-type]
    Tree("@/locked/inner/memory.sqlite", **LOCKED),  # type: ignore[arg-type]
    Tree("@/locked/ln/memory.sqlite", **LOCKED),  # type: ignore[arg-type]
    Tree("@/locked/none/memory.sqlite", **LOCKED),  # type: ignore[arg-type]
    Tree("/"),
    Tree("//"),
    Tree(ABSENT + "/store/memory.sqlite"),
    Tree("/" + ABSENT + "/./x/../memory.sqlite"),
    Tree(ABSENT + "/mém/文/memory.sqlite"),
    Tree(ABSENT + "/\U0001f600"),
    Tree(ABSENT + "/\udcff/memory.sqlite"),
    Tree(ABSENT + "/\ud800/memory.sqlite"),
    Tree(ABSENT + "/a\x00b/memory.sqlite"),
    Tree("/a\x00b/\ud800"),
    Tree("/\ud800/a\x00b"),
    # One component: os.lstat's converter encodes before it looks for a NUL.
    Tree(ABSENT + "/a\x00\ud800/m"),
    Tree(ABSENT + "/\ud800\x00/m"),
]

#: Answered by a volume that folds case and normalization.
FOLDED: list[Tree] = [
    Tree("@/store/memory.sqlite", d=("Store",), f=("Store/memory.sqlite",)),
    Tree("@/STORE/Memory.SQLITE", **STORE),  # type: ignore[arg-type]
    Tree("@/store/MEMORY.sqlite/x", **STORE),  # type: ignore[arg-type]
    Tree("@/été/memory.sqlite", d=("été",)),
    Tree("@/ÉTÉ/m", d=("été",)),
    Tree("@/straße/m", d=("STRASSE",)),
    Tree("@/alias/MEMORY.sqlite", **STORE, links={"alias": "@/Store"}),  # type: ignore[arg-type]
    Tree("@/locked/INNER/memory.sqlite", **LOCKED),  # type: ignore[arg-type]
    Tree("@/Store/none/memory.sqlite", **STORE),  # type: ignore[arg-type]
    # The same folder to the volume; NFC then casefold keeps them apart
    # (U+03B9 U+0308 U+0301 against U+03CA U+0301), so the asked name stays.
    Tree("@/\u0390/m", d=("\u03aa\u0301",)),
]


def _canon_row(tree: Tree) -> dict[str, Any]:
    with _scratch() as root:
        tree.make(root)
        os.chdir(tree.cwd.replace("@", root))
        row = tree.spec()
        query = tree.q.replace("@", root)
        got = ""
        try:
            got = dc.canonical_store_path(query)
        except Exception as error:  # noqa: BLE001
            row["r"] = _raised(error)
        else:
            row.update(text_field("r", _back(root, got)))
        state = Path(root, "s")
        names: list[Any] = []
        for function in (
            dc.state_file_for,
            dc.log_file_for,
            dc.lock_file_for,
            dc.spawn_lock_file_for,
        ):
            try:
                path = function(state, query)
            except Exception as error:  # noqa: BLE001
                names.append(_raised(error))
                continue
            assert path.parent == state
            digest = path.name[len("daemon-") :][:16]
            hidden = root in got
            names.append(
                path.name.replace(digest, "<digest16>") if hidden else path.name
            )
        row["n"] = names
        return row


def _b(data: bytes) -> str:
    return data.hex()


GOOD = (
    b'{"pid": 12, "port": 7397, "token": "t", "version": "9", "store": "/s", '
    b'"started": "2001-02-03T04:05:06Z"}'
)


def _with(**changes: bytes | None) -> bytes:
    """GOOD with each named key's value replaced (None: the key dropped)."""
    parts = []
    for key in ("pid", "port", "token", "version", "store", "started"):
        value = changes.get(key, _ORIG[key])
        if value is not None:
            parts.append(b'"' + key.encode() + b'": ' + value)
    return b"{" + b", ".join(parts) + b"}"


_ORIG = {
    "pid": b"12",
    "port": b"7397",
    "token": b'"t"',
    "version": b'"9"',
    "store": b'"/s"',
    "started": b'"2001-02-03T04:05:06Z"',
}

READS: list[bytes | str | None] = [
    GOOD,
    None,
    "dir",
    b"",
    b"   ",
    b"{",
    b"[]",
    b'"text"',
    b"null",
    b"{}",
    GOOD[:-1] + b', "health_proof": 1, "extra": [1, {"a": null}]}',
    b" \r\n\t" + GOOD + b"\r\n",
    b"\xef\xbb\xbf" + GOOD,
    *(_with(**{key: None}) for key in _ORIG),
    _with(pid=b"true"),
    _with(pid=b"false", port=b"true"),
    _with(pid=b"1.0"),
    _with(pid=b"-0"),
    _with(pid=b'"12"'),
    _with(pid=b"null"),
    _with(pid=b"NaN"),
    _with(port=b"Infinity"),
    _with(port=b"-1e400"),
    _with(pid=b"1" + b"0" * 40),
    _with(pid=b"1" + b"0" * 4300),
    _with(token=b'""'),
    _with(token=b"5"),
    _with(token=b"null"),
    _with(token=b'"\\u00e9\\ud800"'),
    _with(token=b'"\xc3\xa9"'),
    _with(token=b'"\xff"'),
    _with(token=b'"\xed\xa0\x80"'),
    _with(token=b'"a\tb"'),
    _with(version=b"null", store=b"[]", started=b"{}"),
    GOOD[:-1] + b', "pid": "late"}',
    GOOD[:-1] + b', "pid": 99}',
    b'{"pid": "x", ' + GOOD[1:],
    GOOD + b" x",
]


def _read_row(content: bytes | str | None) -> dict[str, Any]:
    with _scratch() as root:
        path = Path(root, "daemon.json")
        if content == "dir":
            path.mkdir()
        elif isinstance(content, bytes):
            path.write_bytes(content)
        got = dc.read_state_file(path)
        x = content if content is None or isinstance(content, str) else _b(content)
        return {"k": "read", "x": x, "r": None if got is None else json.dumps(got)}


REMOVES: list[tuple[bytes | None, int | None]] = [
    (GOOD, None),
    (GOOD, 12),
    (GOOD, 13),
    (GOOD, -12),
    (_with(pid=b"true"), 1),
    (_with(pid=b"true"), 2),
    (_with(pid=b"false"), 0),
    (_with(pid=b"1" + b"0" * 30), 1),
    (_with(token=b'""'), 13),
    (b"{", 13),
    (None, 12),
    (None, None),
]


def _remove_row(content: bytes | None, pid: int | None) -> dict[str, Any]:
    with _scratch() as root:
        state = Path(root, "s")
        state.mkdir()
        store = os.path.join(root, "m/memory.sqlite")
        path = dc.state_file_for(state, store)
        if content is not None:
            path.write_bytes(content)
        dc.remove_state(state, store, pid=pid)
        return {
            "k": "remove",
            "x": None if content is None else _b(content),
            "pid": pid,
            "gone": not path.exists(),
        }


FIXTURE_STATE = {
    "health_proof": 1,
    "pid": 4242,
    "port": 7397,
    "started": "2001-02-03T04:05:06Z",
    "store": "@/m/memory.sqlite",
    "token": "fixture-token-not-a-secret",
    "version": "0.0.0+fixture",
}

WRITES: list[tuple[dict[Any, Any], str | None]] = [
    (FIXTURE_STATE, None),
    ({"store": "@/m/memory.sqlite"}, None),
    ({"z": [1, 2.5, None, True], "store": "@/mém/文.sqlite", "a": "\U0001f600"}, None),
    ({"store": "@/m/memory.sqlite", "x": "\udcff"}, None),
    ({"store": "@/m/\udcff.sqlite"}, None),
    (FIXTURE_STATE, "old"),
    ({"pid": 1}, None),
    ({"store": 5}, None),
    ({"store": "@/m/memory.sqlite", "when": "<datetime>"}, None),
    ({"store": "@/m/memory.sqlite", 1: "int key"}, None),
    ({"store": "@/m/memory.sqlite", "n": float("nan")}, None),
]


def _fill(value: Any, root: str) -> Any:
    if isinstance(value, str):
        if value == "<datetime>":
            from datetime import datetime

            return datetime(2001, 2, 3, 4, 5, 6)
        return value.replace("@", root)
    if isinstance(value, dict):
        return {k: _fill(v, root) for k, v in value.items()}
    if isinstance(value, list):
        return [_fill(v, root) for v in value]
    return value


def _hide(name: str) -> str:
    """A state folder's file name with its digest as ``<digest16>``."""
    assert name.startswith("daemon-")
    return "daemon-<digest16>" + name[len("daemon-") + 16 :]


def _write_row(state: dict[str, Any], pre: str | None) -> dict[str, Any]:
    with _scratch() as root:
        filled = _fill(state, root)
        directory = Path(root, "w/a/b")
        row: dict[str, Any] = {"k": "write", "state": neutral(_back_all(filled, root))}
        if pre is not None:
            row["pre"] = pre
            directory.mkdir(parents=True)
            for rel in ("w", "w/a", "w/a/b"):
                os.chmod(os.path.join(root, rel), 0o755)
            target = dc.state_file_for(directory, filled["store"])
            if pre == "dir":
                target.mkdir()
            else:
                target.write_text("old")
        with mock.patch.object(os, "getpid", return_value=PID):
            try:
                path = dc.write_state(directory, filled)
            except Exception as error:  # noqa: BLE001
                row["r"] = _raised(error)
                path = None
        if path is not None:
            assert path.parent == directory
            row["r"] = _hide(path.name)
            row["text"] = _back(root, path.read_text(encoding="utf-8"))
        modes = {}
        for rel in ("w", "w/a", "w/a/b"):
            at = Path(root, rel)
            if at.is_dir():
                modes[rel] = f"{at.stat().st_mode & 0o777:o}"
        if path is not None:
            modes["file"] = f"{path.stat().st_mode & 0o777:o}"
        row["modes"] = modes
        left = sorted(os.listdir(directory)) if directory.is_dir() else None
        if left is not None:
            hidden = []
            for name in left:
                kind = "/" if (directory / name).is_dir() else ""
                hidden.append(_hide(name) + kind)
            row["left"] = hidden
        return row


def _back_all(value: Any, root: str) -> Any:
    if isinstance(value, str):
        return _back(root, value)
    if isinstance(value, dict):
        return {k: _back_all(v, root) for k, v in value.items()}
    if isinstance(value, list):
        return [_back_all(v, root) for v in value]
    return value


def _header(count: int) -> dict[str, Any]:
    return {
        "count": count,
        "pid": PID,
        "consts": {
            "STATE_DIR_ENV": dc.STATE_DIR_ENV,
            "_STORE_DIR_ENV": dc._STORE_DIR_ENV,
            "_KEYS_DIR_ENV": dc._KEYS_DIR_ENV,
            "_PATH_ENVS": list(dc._PATH_ENVS),
            "DEFAULT_PORT": dc.DEFAULT_PORT,
            "SHUTDOWN_PATH": dc.SHUTDOWN_PATH,
            "HOOK_PATH": dc.HOOK_PATH,
            "HOOK_EVENTS": list(dc.HOOK_EVENTS),
            "_ALIASES": [list(item) for item in dc._ALIASES.items()],
            "SHUTDOWN_TIMEOUT_SECONDS": repr(dc.SHUTDOWN_TIMEOUT_SECONDS),
            "UNINTERRUPTED_STEP_SECONDS": repr(dc.UNINTERRUPTED_STEP_SECONDS),
            "_POLL_SECONDS": repr(dc._POLL_SECONDS),
            "_STDIN_CAP_BYTES": dc._STDIN_CAP_BYTES,
            "_STATE_KEYS": list(dc._STATE_KEYS),
            "DAEMON_HELD_STATUS": dc.DAEMON_HELD_STATUS,
            "LOCK_WAIT_SECONDS": repr(dc.LOCK_WAIT_SECONDS),
        },
    }


#: `daemon_state_writes.jsonl`'s store; nothing is made at it.
WRITES_STORE = ABSENT + "/memory.sqlite"

#: The class CPython raises for each errno name the rows use.
_ERRNO_CLASS = {
    "EISDIR": "IsADirectoryError",
    "EACCES": "PermissionError",
    "EXDEV": "OSError",
}

FAILED_REPLACES: list[tuple[str, str | None]] = [
    ("EISDIR", None),
    ("EACCES", None),
    ("EXDEV", None),
    ("EISDIR", "EACCES"),
]

D1 = (
    "write_state whose rename fails removes its <name>.<pid>.tmp before "
    "raising; the reference leaves it until the same pid writes again"
)


def _reference_failed_replace(replace: str) -> dict[str, Any]:
    """The reference's own `write_state` into a scratch state folder with
    `_fsutil.replace_atomic` raising `replace`: the class raised and the
    files left, their digest hidden. The reference never unlinks after the
    rename, so the row's ``unlink`` does not reach it."""
    from bettermemory import _fsutil

    code = getattr(errno, replace)

    def refuse(src: Any, dst: Any) -> None:
        raise OSError(code, os.strerror(code), str(dst))

    with _scratch() as root:
        directory = Path(root, "s")
        with (
            mock.patch.object(os, "getpid", return_value=PID),
            mock.patch.object(_fsutil, "replace_atomic", refuse),
        ):
            try:
                dc.write_state(directory, {"store": WRITES_STORE})
            except Exception as error:  # noqa: BLE001
                raised = _raised(error)
            else:
                raise AssertionError("the rename was refused")
        left = [_hide(name) for name in sorted(os.listdir(directory))]
    return {"r": raised, "left": left}


def _d1_failed_replace(replace: str, unlink: str | None) -> dict[str, Any]:
    """This build's answer: the temporary file unlinked after the failed
    rename, the unlink's own error raised in its place where it fails;
    ``reference`` holds the reference's answer on the keys where it
    differs."""
    tmp = f"daemon-<digest16>.json.{PID}.tmp"
    answer: dict[str, Any] = {
        "r": {"raised": _ERRNO_CLASS[unlink or replace]},
        "left": [] if unlink is None else [tmp],
    }
    reference = _reference_failed_replace(replace)
    differing = {k: v for k, v in reference.items() if answer[k] != v}
    assert differing, (replace, unlink)
    return {
        "k": "write",
        "replace": replace,
        "unlink": unlink,
        **answer,
        "reference": differing,
        "difference": "D1",
    }


def generate_writes() -> dict[str, bytes]:
    rows = [_d1_failed_replace(r, u) for r, u in FAILED_REPLACES]
    header = {
        "count": len(rows),
        "pid": PID,
        "store": WRITES_STORE,
        "stated_differences": {"D1": D1},
    }
    return {"daemon_state_writes.jsonl": jsonl([header, *rows])}


def generate() -> dict[str, bytes]:
    refuse_root()
    rows: list[dict[str, Any]] = []
    rows.extend(_dir_rows())
    rows.extend(_canon_row(tree) for tree in CANON)
    rows.extend(_read_row(content) for content in READS)
    rows.extend(_remove_row(content, pid) for content, pid in REMOVES)
    rows.extend(_write_row(state, pre) for state, pre in WRITES)
    return {"daemon_state.jsonl": jsonl([_header(len(rows)), *rows])}


def _folds() -> bool:
    with tempfile.TemporaryDirectory() as raw:
        Path(raw, "Aa").mkdir()
        return Path(raw, "aA").exists()


def generate_darwin() -> dict[str, bytes]:
    refuse_root()
    rows = [_canon_row(tree) for tree in FOLDED]
    header = {"count": len(rows), "folds": _folds()}
    return {"daemon_state_darwin.jsonl": jsonl([header, *rows])}
