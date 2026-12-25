"""Fixtures: how a client starts a daemon (``daemon_spawn.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_spawn.rs``. This pins it to
`_daemon_client`'s `daemon_process_env`, `_pin_keys_dir`,
`enter_state_dir`, `_spawn` (and so `start_daemon`), `_open_log`,
`_last_log_line` and `DaemonExited`.

Each case runs in a fresh scratch folder, resolved first, holding the
header's ``tree`` (``d`` folders, ``l`` links to their targets); every path
under it is written with ``@`` in an input and ``<scratch>`` in an answer.
``HOME`` is ``home`` (``@`` the scratch folder) and the working folder
``cwd``. A text is a JSON string, or ``{"cps": [...]}`` where it holds a
surrogate; an environment is a list of ``[name, value]`` pairs in order.
The first line is a header (the count, the tree and the constants); then
one line per case, by ``k``:

- ``env``: `daemon_process_env(env, state_dir=state, store_path=store)`:
  ``r`` the environment answered or ``{"raised": class}``;
- ``pin``: `_pin_keys_dir(v)`: ``r`` the text or the class raised;
- ``enter``: `enter_state_dir(state, store)` with ``os.environ`` holding
  exactly ``env``: ``r`` the folder answered, ``environ`` the environment
  after it, ``cwd`` the working folder after it and ``modes`` the octal
  modes of the folders it made;
- ``log``: `_open_log(<scratch>/logs/daemon.log)` over ``pre`` (null:
  nothing there; an octal mode: a log holding ``abc`` with that mode;
  ``"dir"``: a folder; ``"noparent"``: the path under a missing folder),
  with ``sys.platform`` ``"win32"`` where ``win32`` holds: ``mode`` the
  log's octal mode after the open and ``after`` its bytes (hex) once
  ``x`` is written through the handle, or ``r`` the class raised;
- ``tail``: `_last_log_line` of a log holding ``x`` (pairs of hex and a
  repeat count, joined) read from ``offset`` (``x`` null: no log;
  ``"dir"``: a folder): ``r`` the line or null;
- ``exited``: `str(DaemonExited(store, status, error, Path(log)))`:
  ``log`` is `str(Path(log))` and ``r`` the message;
- ``spawn``: `_spawn(<scratch>/state/a, store, port=port, env=env)` with
  `subprocess.Popen` replaced by a recorder answering pid 4242 (or
  raising FileNotFoundError where ``fails`` holds), the log holding
  ``pre`` (hex) with mode 0o644 first where ``pre`` is given (the state
  folder and its parent made first with mode 0o755):
  ``argv`` (``sys.executable`` written ``<python>``), ``child_env``,
  ``child_cwd``, ``stdio`` and ``options`` what the recorder was given, ``started`` the
  answer (its pid, log name with the digest written ``<digest16>``, and
  offset) or ``r`` the class raised, ``closed`` whether the log handle was
  closed after, ``mode`` the log's octal mode and ``modes`` the state
  folders'.

POSIX only (`generate.POSIX_ONLY`): the trees hold links, the answers
are ``posixpath``'s and the log's modes are POSIX modes. No case reads a
link loop, whose resolution follows the Python release (3.11 and 3.12
raise RuntimeError, 3.13 answers a path). Nothing records
``os.environ`` as found or a real pid.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _daemon_client as dc

from ._common import has_surrogate, jsonl

PID = 4242
SCRATCH = "<scratch>"

TREE: dict[str, Any] = {
    "d": ["h", "w", "w/sub", "keys-real", "st", "store"],
    "l": {
        "keys-link": "@/keys-real",
        "st-link": "@/st",
        "rel-link": "w",
        "dang": "@/gone",
    },
}


def _t(text: str) -> Any:
    return {"cps": [ord(c) for c in text]} if has_surrogate(text) else text


def _back(root: str, text: str) -> str:
    return text.replace(root, SCRATCH)


def _raised(error: BaseException) -> dict[str, str]:
    return {"raised": type(error).__name__}


def _octal(path: str | Path) -> str:
    return f"{os.stat(path).st_mode & 0o777:o}"


@contextmanager
def _scratch(home: str = "@/h", cwd: str = "@") -> Iterator[str]:
    saved = dict(os.environ)
    saved_cwd = os.getcwd()
    with tempfile.TemporaryDirectory() as raw:
        root = os.path.realpath(raw)
        try:
            for d in TREE["d"]:
                os.makedirs(os.path.join(root, d))
            for link, target in TREE["l"].items():
                os.symlink(target.replace("@", root), os.path.join(root, link))
            os.environ["HOME"] = home.replace("@", root)
            dc.canonical_store_path.cache_clear()
            os.chdir(cwd.replace("@", root))
            yield root
        finally:
            dc.canonical_store_path.cache_clear()
            os.chdir(saved_cwd)
            os.environ.clear()
            os.environ.update(saved)


def _pairs(env: list[tuple[str, str]], root: str) -> list[list[Any]]:
    return [[_t(_back(root, k)), _t(_back(root, v))] for k, v in env]


S = "@/st"
M = "@/store/memory.sqlite"
DIR, KEYS, STATE = dc._STORE_DIR_ENV, dc._KEYS_DIR_ENV, dc.STATE_DIR_ENV
NOUSER = "~nosuchuser-bm-fixture"

# daemon_process_env: (env, state, store, cwd, home).
ENVS: list[tuple[list[tuple[str, str]], str, str, str, str]] = [
    ([], S, M, "@", "@/h"),
    ([("A", "1"), (DIR, ""), ("B", "2")], S, M, "@", "@/h"),
    ([(DIR, "rel")], S, M, "@/w", "@/h"),
    ([(DIR, "~/x")], S, M, "@", "@/h"),
    ([(DIR, "@/st-link")], S, M, "@", "@/h"),
    ([(DIR, "@/dang"), (KEYS, "@/dang")], S, M, "@", "@/h"),
    ([(KEYS, "")], S, M, "@", "@/h"),
    ([(KEYS, "@/keys-link")], S, M, "@", "@/h"),
    ([(KEYS, "keys-link")], S, M, "@", "@/h"),
    ([(KEYS, ".")], S, M, "@/w", "@/h"),
    ([(KEYS, "..")], S, M, "@/w/sub", "@/h"),
    ([(KEYS, "/")], S, M, "@", "@/h"),
    ([(KEYS, "~")], S, M, "@", "@/keys-link"),
    ([(KEYS, "@/rel-link/sub")], S, M, "@", "@/h"),
    ([(KEYS, "@/keys-link/")], S, M, "@", "@/h"),
    ([(KEYS, "@/keys-link/.")], S, M, "@", "@/h"),
    ([(KEYS, "@/keys-link/..")], S, M, "@", "@/h"),
    ([(KEYS, "./keys-link//")], S, M, "@", "@/h"),
    ([(KEYS, "@/st-link/../keys-link")], S, M, "@", "@/h"),
    ([], "~/st", M, "@", "@"),
    ([], "~", M, "@", "@/st-link"),
    ([], "st", M, "@", "@/h"),
    ([], "", M, "@/w", "@/h"),
    ([], "./~", M, "@", "@/st"),
    ([], "~", M, "@", ""),
    ([], "~/w", M, "@", "/"),
    ([], "~", M, "@", "rel/h"),
    ([], NOUSER + "/x", M, "@", "@/h"),
    ([(KEYS, NOUSER)], S, M, "@", "@/h"),
    ([(DIR, NOUSER), (KEYS, "@/\ud800")], S, M, "@", "@/h"),
    ([(KEYS, "@/\ud800"), (DIR, NOUSER)], S, M, "@", "@/h"),
    ([], S, "/memory.sqlite", "@", "@/h"),
    ([], S, "memory.sqlite", "@/w", "@/h"),
    ([], S, "", "@/w", "@/h"),
    ([], S, "~/m/memory.sqlite", "@", "@/h"),
    ([], S, "@/st-link/memory.sqlite", "@", "@/h"),
    ([("K\udcff", "v\udcfe"), (DIR, "@/\udcff/x")], S, M, "@", "@/h"),
    ([(DIR, "@/\ud800")], S, M, "@", "@/h"),
    ([(DIR, "@/a\x00b")], S, M, "@", "@/h"),
    ([(KEYS, "@/a\x00b/k")], S, M, "@", "@/h"),
    ([], "@/a\x00b", M, "@", "@/h"),
    ([(STATE, "old"), ("X", "y")], S, M, "@", "@/h"),
    ([(KEYS, "@/keys-real"), (DIR, "@/st"), ("Z", "")], S, M, "@", "@/h"),
    ([("HOME", "@/st")], "~", M, "@", "@/h"),
    # What git exports to a hook of a linked worktree names one repository;
    # the daemon serves every one, so none of it is handed down.
    (
        [
            ("A", "1"),
            ("GIT_DIR", "@/r/.git/worktrees/w"),
            ("GIT_WORK_TREE", "@/w"),
            ("GIT_COMMON_DIR", "@/r/.git"),
            ("GIT_OBJECT_DIRECTORY", "@/r/.git/objects"),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", ""),
            ("GIT_SHALLOW_FILE", "@/r/.git/shallow"),
            ("GIT_INDEX_FILE", "@/r/.git/worktrees/w/index"),
            ("GIT_CEILING_DIRECTORIES", "@/h"),
            ("GIT_AUTHOR_NAME", "x"),
        ],
        S,
        M,
        "@",
        "@/h",
    ),
]


def _env_row(
    env: list[tuple[str, str]], state: str, store: str, cwd: str, home: str
) -> dict[str, Any]:
    with _scratch(home, cwd) as root:
        filled = [(k, v.replace("@", root)) for k, v in env]
        row: dict[str, Any] = {
            "k": "env",
            "env": [[_t(k), _t(v)] for k, v in env],
            "state": _t(state),
            "store": _t(store),
            "cwd": cwd,
            "home": home,
        }
        try:
            got = dc.daemon_process_env(
                dict(filled),
                state_dir=Path(state.replace("@", root)),
                store_path=store.replace("@", root),
            )
        except Exception as error:  # noqa: BLE001
            row["r"] = _raised(error)
        else:
            row["r"] = _pairs(list(got.items()), root)
        return row


PINS: list[tuple[str, str]] = [
    ("@/keys-link", "@"),
    ("keys-link", "@"),
    ("@/keys-real/inner", "@"),
    ("@/keys-link/inner", "@"),
    ("@/dang", "@"),
    ("@/dang/inner", "@"),
    (".", "@/w"),
    ("..", "@/w/sub"),
    ("/", "@"),
    ("~", "@"),
    ("~/keys-link", "@/w"),
    ("sub/../..", "@/w"),
    (NOUSER, "@"),
    ("@/\udcff", "@"),
]


def _pin_row(value: str, cwd: str) -> dict[str, Any]:
    with _scratch("@", cwd) as root:
        row: dict[str, Any] = {"k": "pin", "v": _t(value), "cwd": cwd, "home": "@"}
        try:
            got = dc._pin_keys_dir(value.replace("@", root))
        except Exception as error:  # noqa: BLE001
            row["r"] = _raised(error)
        else:
            row["r"] = _t(_back(root, got))
        return row


# enter_state_dir: (environ, state, store, cwd).
ENTERS: list[tuple[list[tuple[str, str]], str, str, str]] = [
    ([("HOME", "@/h")], "@/state/a", M, "@"),
    ([("HOME", "@/h"), (DIR, "store"), ("P", "q")], "@/state", M, "@"),
    ([("HOME", "@/h"), (KEYS, "keys-link")], "~/s", M, "@"),
    ([(STATE, "x"), ("HOME", "@/h")], "@/st-link", "memory.sqlite", "@/w"),
    ([("HOME", "@/h")], NOUSER, M, "@"),
    ([("GIT_DIR", "@/r/.git"), ("HOME", "@/h"), ("Q", "r")], "@/state", M, "@"),
]


def _modes(root: str, rels: tuple[str, ...]) -> dict[str, str]:
    return {
        r: _octal(os.path.join(root, r))
        for r in rels
        if os.path.isdir(os.path.join(root, r))
    }


def _enter_row(
    env: list[tuple[str, str]], state: str, store: str, cwd: str
) -> dict[str, Any]:
    with _scratch("@/h", cwd) as root:
        os.environ.clear()
        os.environ.update({k: v.replace("@", root) for k, v in env})
        row: dict[str, Any] = {
            "k": "enter",
            "env": [[_t(k), _t(v)] for k, v in env],
            "state": _t(state),
            "store": _t(store),
            "cwd": cwd,
        }
        try:
            got = dc.enter_state_dir(
                Path(state.replace("@", root)), store.replace("@", root)
            )
        except Exception as error:  # noqa: BLE001
            row["r"] = _raised(error)
        else:
            row["r"] = _t(_back(root, str(got)))
        row["environ"] = _pairs(list(os.environ.items()), root)
        row["cwd_after"] = _back(root, os.getcwd())
        row["modes"] = _modes(root, ("state", "state/a", "h/s"))
        return row


LOGS: list[tuple[int | str | None, bool]] = [
    (None, False),
    (0o644, False),
    (0o600, False),
    (0o640, False),
    (0o604, False),
    (0o704, False),
    (0o700, False),
    (0o660, False),
    (0o644, True),
    ("dir", False),
    ("noparent", False),
]


def _log_row(pre: int | str | None, win32: bool) -> dict[str, Any]:
    with _scratch() as root:
        folder = Path(root, "logs")
        folder.mkdir()
        path = folder / "daemon.log"
        if isinstance(pre, int):
            path.write_bytes(b"abc")
            os.chmod(path, pre)
        elif pre == "dir":
            path.mkdir()
        elif pre == "noparent":
            path = Path(root, "none", "daemon.log")
        row: dict[str, Any] = {
            "k": "log",
            "pre": f"{pre:o}" if isinstance(pre, int) else pre,
        }
        if win32:
            row["win32"] = True
        try:
            with mock.patch.object(sys, "platform", "win32" if win32 else sys.platform):
                handle = dc._open_log(path)
        except Exception as error:  # noqa: BLE001
            row["r"] = _raised(error)
            return row
        with handle:
            row["mode"] = _octal(path)
            handle.write(b"x")
        row["after"] = path.read_bytes().hex()
        return row


Segments = list[tuple[bytes, int]]
TAILS: list[tuple[Segments | str | None, int]] = [
    ([], 0),
    ([(b"\n\n  \n", 1)], 0),
    ([(b"first\nlast\n", 1)], 0),
    ([(b"last without end", 1)], 0),
    ([(b"a\r\nb\r\n", 1)], 0),
    ([(b"a\rb\r", 1)], 0),
    ([(b"one\nlast line\n\n   \t\n", 1)], 0),
    ([("x y ".encode(), 1)], 0),
    ([(b"x\x0by\x0c", 1)], 0),
    ([(b"x\x1cy\x1dz\x1e", 1)], 0),
    ([("x\u0085y".encode(), 1)], 0),
    ([(b"ok\nbad\xff\xfe end\n", 1)], 0),
    ([(b"\xed\xa0\x80z", 1)], 0),
    ([(b"a\n\xf0\x9f\x98", 1)], 0),
    ([(b"\xc3", 1)], 0),
    ([("  padded 　 ".encode(), 1)], 0),
    ([("　\n".encode(), 1)], 0),
    ([("é".encode(), 600)], 0),
    ([(b"a", 600), (b"\n", 1)], 0),
    ([("\U0001f600".encode(), 501)], 0),
    ([(b"old line\nnew line\n", 1)], 9),
    ([(b"old line", 1)], 4),
    ([(b"old line\nnew line\n", 1)], 18),
    ([(b"old line\nnew line\n", 1)], 100),
    ([(b"target\n", 1), (b" ", 70000)], 0),
    ([(b"target\n", 1), (b" ", 60000)], 0),
    ([(b"early\n", 1), (b"x", 70000)], 0),
    ([(b"target\n", 1), (b" ", 70000)], 69990),
    ([(b"t\n", 1), (b" ", 65535)], 0),
    ([(b"t\n", 1), (b" ", 65534)], 0),
    (None, 0),
    ("dir", 0),
]


def _tail_row(content: Segments | str | None, offset: int) -> dict[str, Any]:
    with _scratch() as root:
        path = Path(root, "daemon.log")
        if content == "dir":
            path.mkdir()
        elif isinstance(content, list):
            path.write_bytes(b"".join(data * count for data, count in content))
        started = dc.Started(child=None, log=path, log_offset=offset)  # type: ignore[arg-type]
        got = dc._last_log_line(started)
        x: Any = content
        if isinstance(content, list):
            x = [[data.hex(), count] for data, count in content]
        return {
            "k": "tail",
            "x": x,
            "offset": offset,
            "r": None if got is None else _t(got),
        }


EXITS: list[tuple[str, int, str | None, str]] = [
    ("/s/memory.sqlite", 1, None, "/st/daemon-0123456789abcdef.log"),
    ("/s/memory.sqlite", 1, "", "/st/d.log"),
    ("rel/./m.sqlite", 75, "config: bad value", "st//./d.log"),
    ("/s", -9, "Traceback (most recent call last):", "/st/d.log"),
    ("/s", 0, "é \U0001f600", ""),
    ("/s/\udcff", 2, "a\udcfeb", "/st/\udcff.log"),
    ("", 1, " ", "/"),
]


def _exited_row(store: str, status: int, error: str | None, log: str) -> dict[str, Any]:
    raised = dc.DaemonExited(store, status, error, Path(log))
    assert raised.status == status and raised.error == error
    return {
        "k": "exited",
        "store": _t(store),
        "status": status,
        "error": None if error is None else _t(error),
        "log": _t(str(Path(log))),
        "r": _t(str(raised)),
    }


# _spawn: (env, store, port, pre, fails).
SPAWNS: list[tuple[list[tuple[str, str]], str, int | None, bytes | None, bool]] = [
    ([], M, None, None, False),
    ([("A", "1"), (DIR, "store")], M, 7400, b"earlier\n", False),
    ([(KEYS, "keys-link")], "memory.sqlite", 0, None, False),
    ([("K\udcff", "\udcfe")], M, 65535, b"x" * 70, False),
    ([], M, None, b"kept\n", True),
    ([(DIR, NOUSER)], M, None, None, False),
    (
        [("GIT_DIR", "@/r/.git"), ("GIT_INDEX_FILE", "@/i"), ("A", "1")],
        M,
        None,
        None,
        False,
    ),
]


def _spawn_row(
    env: list[tuple[str, str]],
    store: str,
    port: int | None,
    pre: bytes | None,
    fails: bool,
) -> dict[str, Any]:
    with _scratch() as root:
        state = Path(root, "state", "a")
        filled = {k: v.replace("@", root) for k, v in env}
        store_path = store.replace("@", root)
        row: dict[str, Any] = {
            "k": "spawn",
            "env": [[_t(k), _t(v)] for k, v in env],
            "store": _t(store),
            "port": port,
        }
        if pre is not None:
            row["pre"] = pre.hex()
            state.mkdir(parents=True)
            for folder in (state.parent, state):
                os.chmod(folder, 0o755)
            log = dc.log_file_for(state, store_path)
            log.write_bytes(pre)
            os.chmod(log, 0o644)
        if fails:
            row["fails"] = True
        seen: dict[str, Any] = {}

        def popen(command: list[str], **kwargs: Any) -> Any:
            argv = list(command)
            assert argv[0] == sys.executable
            argv[0] = "<python>"
            seen["argv"] = argv
            seen["child_env"] = _pairs(list(kwargs.pop("env").items()), root)
            seen["child_cwd"] = _back(root, kwargs.pop("cwd"))
            out = kwargs.pop("stdout")
            seen["handle"] = out
            log_stat = os.stat(dc.log_file_for(state, store_path))
            seen["stdio"] = {
                "stdin": "devnull"
                if kwargs.pop("stdin") == subprocess.DEVNULL
                else "?",
                "stdout": "log"
                if os.path.samestat(os.fstat(out.fileno()), log_stat)
                else "?",
                "stderr": "stdout"
                if kwargs.pop("stderr") == subprocess.STDOUT
                else "?",
            }
            seen["options"] = kwargs
            if fails:
                raise FileNotFoundError(2, "No such file or directory")
            return mock.Mock(pid=PID)

        with mock.patch.object(subprocess, "Popen", popen):
            try:
                started = dc._spawn(state, store_path, port=port, env=filled)
            except Exception as error:  # noqa: BLE001
                row["r"] = _raised(error)
            else:
                assert started.child.pid == PID
                name = started.log.name
                assert started.log.parent == state and name.startswith("daemon-")
                row["started"] = {
                    "pid": started.child.pid,
                    "log": "daemon-<digest16>" + name[len("daemon-") + 16 :],
                    "offset": started.log_offset,
                }
        handle = seen.pop("handle", None)
        row.update(seen)
        if handle is not None:
            row["closed"] = handle.closed
        log_path = dc.log_file_for(state, store_path) if state.is_dir() else None
        if log_path is not None and log_path.exists():
            row["mode"] = _octal(log_path)
        row["modes"] = _modes(root, ("state", "state/a"))
        return row


def _header(count: int) -> dict[str, Any]:
    return {
        "count": count,
        "pid": PID,
        "tree": TREE,
        "consts": {
            "_LOG_TAIL_BYTES": dc._LOG_TAIL_BYTES,
            "STATE_DIR_ENV": dc.STATE_DIR_ENV,
            "_PATH_ENVS": list(dc._PATH_ENVS),
        },
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    rows.extend(_env_row(*case) for case in ENVS)
    rows.extend(_pin_row(*case) for case in PINS)
    rows.extend(_enter_row(*case) for case in ENTERS)
    rows.extend(_log_row(*case) for case in LOGS)
    rows.extend(_tail_row(*case) for case in TAILS)
    rows.extend(_exited_row(*case) for case in EXITS)
    rows.extend(_spawn_row(*case) for case in SPAWNS)
    return {"daemon_spawn.jsonl": jsonl([_header(len(rows)), *rows])}
