"""Fixtures: how a client waits for its store's daemon
(``daemon_wait.jsonl``, ``daemon_wait_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_wait.rs``. This pins it to
`_daemon_client`'s `_answering`, `_session_version`, `wait_for_daemon`,
`start_and_wait`, `_held_elsewhere` and `_lock_free`, and to the child
`_spawn` starts.

``daemon_wait.jsonl`` runs on every platform: nothing in it touches the
machine. The first line is a header (the count, the poll pause, the
scripted state and the paths); then one line per case, by ``k``:

- ``session``: `_session_version` over ``states`` in turn, with the
  module's two globals empty first. A state is a list of ``[key, value]``
  pairs, the value `_common.neutral`'s form, or ``{"t": "int9", "n": n}``
  for the int of ``n`` nines. ``r`` has one entry per state: null (no
  warning), ``{"line": ...}`` (`text_field`), ``{"unformattable": cls}``
  where `logging` could not format the line, or ``{"raised": cls}``.
- ``wait``: `wait_for_daemon` with ``timeout``; ``start``:
  `start_and_wait` with ``timeout``. Scripted, each answer taken in turn:
  ``clock`` (`time.monotonic`), ``reads`` (`read_state`: ``"none"``,
  ``"state"`` or ``"state:<version>"``, the header's state with that
  version), ``probes`` (`identify`: ``"none"`` nothing answers,
  ``"foreign"`` something unproven does, ``"ours"``, or
  ``{"raised": cls}``), ``polls`` (the child's `poll()`; null while it
  runs, and null once the list is spent; a ``wait`` row has a child
  where ``polls`` is given), ``held`` (`_held_elsewhere`), ``spawn``
  (`_spawn`: ``"ok"`` or ``{"raised": cls}``), ``log_line``
  (`_last_log_line`'s answer) and ``began`` (the version the session
  began with for the header's store). ``trace`` lists the calls:
  ``["clock", t]``, ``["read"]``, ``["probe", timeout]``, ``["poll"]``,
  ``["held", answer]``, ``["spawn"]``, ``["wait", timeout]`` (the
  timeout `start_and_wait` hands `wait_for_daemon`), ``["log_line"]`` and
  ``["sleep", seconds]``. ``r``: null, ``{"answered": version,
  "warning": ...}`` (the warning as in ``session``), ``{"exited":
  message}`` (`DaemonExited`) or ``{"raised": cls}``.

``daemon_wait_posix.jsonl`` (`generate.POSIX_ONLY`: `flock`, a FIFO,
sessions and process groups):

- ``held``: `_held_elsewhere` (``f`` ``"held"``) or `_lock_free`
  (``"free"``) of ``<scratch>/<path>`` with ``setup`` there first
  (``"none"``, ``"file"``, ``"held"`` by another open, ``"dir"``,
  ``"fifo"``, ``"under_file"``): ``r`` the answer or ``{"raised": cls}``,
  and ``exists`` whether the path exists afterwards.
- ``refuse``: `subprocess.Popen` as `_spawn` calls it, of ``argv`` and
  ``env`` (lists of `_common.neutral` texts) in the folder ``cwd``, each
  refused before a process starts: ``r`` the class.
- ``live``: `_spawn` of the store ``<scratch>/st/memory.db`` under the
  state folder ``<scratch>/s`` with an explicit environment, its command
  replaced by a Python child that writes relations, never ids, to its
  log: ``relations`` (each true where the reference's child holds it) and
  ``log``, the log's path.
"""

from __future__ import annotations

import json
import logging
import os
import re
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _daemon_client as dc

from ._common import captured_by, jsonl, neutral, text_field

STORE = "/stores/a/memory.db"
STATE_DIR = "/state"
LOG = "/state/daemon-x.log"
PID = 4242
STATE: dict[str, Any] = {
    "pid": PID,
    "port": 7397,
    "token": "t0k",
    "version": "9.0.0",
    "store": STORE,
    "started": 1.5,
}


def _value(spec: Any) -> Any:
    if isinstance(spec, dict) and spec.get("t") == "int9":
        return _big(spec["n"])
    return spec


def _big(n: int) -> int:
    """The int of ``n`` nines, built without its decimal text, which
    `int()` refuses past 4,300 digits."""
    return 10**n - 1


def _spec(value: Any) -> Any:
    return (
        value
        if isinstance(value, dict) and value.get("t") == "int9"
        else neutral(value)
    )


class _Lines(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.got: list[dict[str, Any]] = []

    def emit(self, record: logging.LogRecord) -> None:
        try:
            self.got.append(text_field("line", record.getMessage()))
        except Exception as error:  # noqa: BLE001 - what logging reports
            self.got.append({"unformattable": type(error).__name__})


@contextmanager
def _session(began: str | None = None) -> Iterator[_Lines]:
    versions: dict[str, str] = {} if began is None else {STORE: began}
    lines = _Lines()
    logger = logging.getLogger(dc.__name__)
    with (
        mock.patch.object(dc, "_SESSION_VERSIONS", versions),
        mock.patch.object(dc, "_RESTART_TOLD", set()),
        captured_by(logger, lines, logging.WARNING),
    ):
        yield lines


def _warning(lines: _Lines) -> dict[str, Any] | None:
    assert len(lines.got) <= 1
    return lines.got[0] if lines.got else None


def _state(version: Any = "9.0.0", **more: Any) -> list[list[Any]]:
    state = {**STATE, "version": version, **more}
    return [[k, v] for k, v in state.items()]


# _session_version: a sequence of states each.
SESSIONS: list[list[list[list[Any]]]] = [
    [
        _state("9.0.0"),
        _state("9.0.0"),
        _state("9.1.0"),
        _state("9.1.0"),
        _state("9.2.0"),
        _state("9.0.0"),
        _state("9.2.0"),
    ],
    [
        _state("9.0.0", store="/stores/b"),
        _state("9.1.0"),
        _state("9.1.0", store="/stores/b"),
    ],
    [
        _state(None),
        _state("None"),
        [["store", STORE], ["port", 1], ["pid", 2]],
        _state("9"),
    ],
    [
        _state(9),
        _state("9"),
        _state(9.0),
        _state(True),
        _state(["9"]),
        _state({"v": 9}),
    ],
    [
        _state("9.0.0", store=""),
        _state("9.1.0", store=""),
        _state("9.0.0", store=7),
        _state("9.1.0", store=None),
    ],
    [
        [["version", "1"]],
        [["store", STORE], ["version", "1"]],
        [["store", STORE], ["version", "2"]],
        [["store", STORE], ["version", "2"]],
        [["store", STORE], ["version", "3"], ["port", 5]],
    ],
    [
        _state("1"),
        _state({"t": "int9", "n": 4300}),
        _state({"t": "int9", "n": 4301}),
        _state("2"),
    ],
    [
        _state("1"),
        _state("2", port={"t": "int9", "n": 4301}),
        _state("3", pid={"t": "int9", "n": 4301}),
        _state("2"),
    ],
    [_state("1"), _state("\udc80"), _state("é\U0001f600"), _state("1 % s %d")],
    [_state("1", store="\udcff"), _state("2", store="\udcff"), _state("2")],
]


def _session_row(states: list[list[list[Any]]]) -> dict[str, Any]:
    results: list[Any] = []
    with _session() as lines:
        for pairs in states:
            state = {k: _value(v) for k, v in pairs}
            before = len(lines.got)
            try:
                dc._session_version(state)
            except Exception as error:  # noqa: BLE001
                results.append({"raised": type(error).__name__})
                continue
            results.append(lines.got[before] if len(lines.got) > before else None)
    return {
        "k": "session",
        "states": [[[k, _spec(v)] for k, v in pairs] for pairs in states],
        "r": results,
    }


class _Child:
    """A scripted `Popen`: `poll()` answers ``polls`` in turn."""

    def __init__(self, polls: list[int | None], trace: list[Any]) -> None:
        self.polls = list(polls)
        self.trace = trace
        self.returncode: int | None = None

    def poll(self) -> int | None:
        self.trace.append(["poll"])
        if self.polls:
            self.returncode = self.polls.pop(0)
        return self.returncode


def _run(row: dict[str, Any]) -> dict[str, Any]:
    """Run a ``wait`` or ``start`` row; its trace and outcome."""
    trace: list[Any] = []
    clock = list(row["clock"])
    reads = list(row.get("reads", []))
    probes = list(row.get("probes", []))
    held = list(row.get("held", []))

    def monotonic() -> float:
        now = clock.pop(0)
        trace.append(["clock", now])
        return now

    def sleep(seconds: float) -> None:
        trace.append(["sleep", seconds])

    def read_state(state_dir: Any, store_path: Any) -> dict[str, Any] | None:
        assert (Path(state_dir), str(store_path)) == (Path(STATE_DIR), STORE)
        trace.append(["read"])
        answer = reads.pop(0)
        if answer == "none":
            return None
        version = answer.split(":", 1)[1] if ":" in answer else STATE["version"]
        return {**STATE, "version": version}

    def identify(state: Any, *, timeout: float) -> dc.Identified:
        trace.append(["probe", timeout])
        answer = probes.pop(0)
        if isinstance(answer, dict):
            raise {"ValueError": ValueError, "TypeError": TypeError}[answer["raised"]]()
        if answer == "none":
            return dc.Identified(None, False)
        return dc.Identified({"status": "ok"}, answer == "ours")

    def last_log_line(started: Any) -> str | None:
        trace.append(["log_line"])
        line: str | None = row.get("log_line")
        return line

    def held_elsewhere(lock_path: Any) -> bool:
        answer = held.pop(0)
        trace.append(["held", answer])
        return answer

    def spawn(state_dir: Any, store_path: Any, *, port: Any, env: Any) -> dc.Started:
        trace.append(["spawn"])
        if row["spawn"] != "ok":
            raise {
                "FileNotFoundError": FileNotFoundError,
                "PermissionError": PermissionError,
            }[row["spawn"]["raised"]]()
        return dc.Started(_Child(row.get("polls", []), trace), LOG, 0)  # type: ignore[arg-type]

    original = dc.wait_for_daemon

    def wait(*args: Any, **kwargs: Any) -> Any:
        trace.append(["wait", kwargs["timeout"]])
        return original(*args, **kwargs)

    out: dict[str, Any] = {}
    with (
        _session(row.get("began")) as lines,
        mock.patch.object(time, "monotonic", monotonic),
        mock.patch.object(time, "sleep", sleep),
        mock.patch.object(dc, "read_state", read_state),
        mock.patch.object(dc, "identify", identify),
        mock.patch.object(dc, "_last_log_line", last_log_line),
        mock.patch.object(dc, "_held_elsewhere", held_elsewhere),
        mock.patch.object(
            dc, "lock_file_for", lambda d, s: Path("/state/daemon-x.lock")
        ),
        mock.patch.object(dc, "_spawn", spawn),
        mock.patch.object(dc, "wait_for_daemon", wait),
    ):
        try:
            if row["k"] == "wait":
                started = None
                if "polls" in row:
                    started = dc.Started(_Child(row["polls"], trace), LOG, 0)  # type: ignore[arg-type]
                got = original(
                    Path(STATE_DIR), STORE, timeout=row["timeout"], started=started
                )
            else:
                got = dc.start_and_wait(
                    Path(STATE_DIR), STORE, port=None, env=None, timeout=row["timeout"]
                )
        except IndexError:
            raise AssertionError(f"the script ran out: {row}") from None
        except dc.DaemonExited as error:
            out["r"] = {"exited": str(error)}
        except Exception as error:  # noqa: BLE001
            out["r"] = {"raised": type(error).__name__}
        else:
            out["r"] = (
                None
                if got is None
                else {"answered": got["version"], "warning": _warning(lines)}
            )
    assert not (clock or reads or probes or held), f"a script left over: {row}"
    return {**row, "trace": trace, **out}


T = 100.0

#: wait_for_daemon's cases.
WAITS: list[dict[str, Any]] = [
    {"timeout": 0.5, "clock": [T], "reads": ["state"], "probes": ["ours"]},
    {
        "timeout": 0.5,
        "clock": [T, 100.1],
        "reads": ["none", "state"],
        "probes": ["ours"],
    },
    {"timeout": 0.5, "clock": [T, 100.2, 100.4, 100.5], "reads": ["none"] * 3},
    {"timeout": 0.5, "clock": [T, 100.2, 100.4, 100.49, 100.5], "reads": ["none"] * 4},
    {
        "timeout": 0.5,
        "clock": [T, 100.1, 100.2],
        "reads": ["state", "state", "state"],
        "probes": ["foreign", "none", "ours"],
    },
    {"timeout": 0.0, "clock": [T, T], "reads": ["none"]},
    {"timeout": -1.0, "clock": [T, T], "reads": ["state"], "probes": ["none"]},
    {
        "timeout": 0.5,
        "clock": [T, 100.1],
        "reads": ["none", "none", "none"],
        "polls": [None, 1],
        "log_line": "boom: the config does not parse",
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["none", "state"],
        "probes": ["ours"],
        "polls": [1],
        "log_line": "never read",
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.1],
        "reads": ["none", "none", "none", "state"],
        "probes": ["ours"],
        "polls": [75],
    },
    {"timeout": 0.5, "clock": [T, 100.3, 100.6], "reads": ["none"] * 4, "polls": [75]},
    {"timeout": 0.5, "clock": [T], "reads": ["none", "none"], "polls": [-9]},
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["none", "none"],
        "polls": [0],
        "log_line": "stopped",
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["none", "state"],
        "probes": ["foreign"],
        "polls": [-15],
        "log_line": "x",
    },
    {"timeout": 0.5, "clock": [T, 100.25, 100.5], "reads": ["none"] * 2, "polls": []},
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["state"],
        "probes": [{"raised": "ValueError"}],
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["none", "state"],
        "probes": [{"raised": "TypeError"}],
        "polls": [3],
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["state:9.1.0"],
        "probes": ["ours"],
        "began": "9.0.0",
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "reads": ["state:9.0.0"],
        "probes": ["ours"],
        "began": "9.0.0",
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.1],
        "reads": ["none", "none", "none", "state:9.2.0"],
        "probes": ["ours"],
        "polls": [None, 75],
        "began": "9.0.0",
    },
    # A reading of 17 significant digits one step below the deadline: a
    # reader that rounds it to 100.2 ends the wait a round early.
    {
        "timeout": 0.2,
        "clock": [T, 100.1, 100.19999999999999, 100.2],
        "reads": ["none"] * 3,
    },
]

#: start_and_wait's cases.
STARTS: list[dict[str, Any]] = [
    {
        "timeout": 0.5,
        "clock": [T, T, T],
        "held": [False],
        "spawn": "ok",
        "reads": ["state"],
        "probes": ["ours"],
        "polls": [],
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "held": [True],
        "reads": ["state"],
        "probes": ["ours"],
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.1, 100.2, 100.3, 100.3],
        "held": [True, True, False],
        "spawn": "ok",
        "reads": ["none", "none", "state"],
        "probes": ["ours"],
        "polls": [],
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.3, 100.5],
        "held": [True, True],
        "reads": ["none", "state"],
        "probes": ["foreign"],
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.49, 100.49, 100.49, 100.51],
        "held": [True, False],
        "spawn": "ok",
        "reads": ["none", "none"],
        "polls": [],
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "held": [False],
        "spawn": {"raised": "FileNotFoundError"},
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.1, 100.1],
        "held": [False],
        "spawn": "ok",
        "reads": ["none", "none"],
        "polls": [1],
        "log_line": "the store cannot be opened",
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.1, 100.1, 100.3, 100.5],
        "held": [False],
        "spawn": "ok",
        "reads": ["none"] * 2,
        "polls": [],
    },
    {
        "timeout": 0.0,
        "clock": [T, T, T, 100.02],
        "held": [False],
        "spawn": "ok",
        "reads": ["none"],
        "polls": [],
    },
    {
        "timeout": 0.5,
        "clock": [T, 100.1, 100.1],
        "held": [False],
        "spawn": "ok",
        "reads": ["none", "none", "state"],
        "probes": ["ours"],
        "polls": [75],
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "held": [True],
        "reads": ["state"],
        "probes": [{"raised": "ValueError"}],
    },
    {
        "timeout": 0.5,
        "clock": [T],
        "held": [True],
        "reads": ["state:9.3.0"],
        "probes": ["ours"],
        "began": "9.0.0",
    },
]


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    rows.extend(_session_row(states) for states in SESSIONS)
    rows.extend(_run({"k": "wait", **w}) for w in WAITS)
    rows.extend(_run({"k": "start", **s}) for s in STARTS)
    header = {
        "count": len(rows),
        "poll": dc._POLL_SECONDS,
        "state": STATE,
        "state_dir": STATE_DIR,
        "store": STORE,
        "log": LOG,
        "pid": PID,
    }
    return {"daemon_wait.jsonl": jsonl([header, *rows])}


_DIGEST = re.compile(r"daemon-[0-9a-f]{16}")

#: _held_elsewhere and _lock_free: (function, setup, path under the scratch).
HELD: list[tuple[str, str, str]] = [
    ("held", "none", "s/x.lock"),
    ("held", "file", "s/x.lock"),
    ("held", "held", "s/x.lock"),
    ("held", "dir", "s/x.lock"),
    ("held", "fifo", "s/x.lock"),
    ("held", "none", "f/x.lock"),
    ("held", "under_file", "f/x.lock"),
    ("held", "none", "s/x\x00.lock"),
    ("held", "none", "s/x\udc80.lock"),
    ("held", "none", "s/x\ud800.lock"),
    ("free", "none", "s/x.lock"),
    ("free", "file", "s/x.lock"),
    ("free", "held", "s/x.lock"),
    ("free", "dir", "s/x.lock"),
    ("free", "fifo", "s/x.lock"),
    ("free", "under_file", "f/x.lock"),
    ("free", "none", "s/x\x00.lock"),
    ("free", "none", "s/x\ud800.lock"),
]


@contextmanager
def _scratch() -> Iterator[str]:
    with tempfile.TemporaryDirectory() as raw:
        dc.canonical_store_path.cache_clear()
        try:
            yield os.path.realpath(raw)
        finally:
            dc.canonical_store_path.cache_clear()


def _held_row(f: str, setup: str, rel: str) -> dict[str, Any]:
    row: dict[str, Any] = {
        "k": "held",
        "f": f,
        "setup": setup,
        **text_field("path", rel),
    }
    with _scratch() as root:
        os.mkdir(os.path.join(root, "s"))
        target = os.path.join(root, rel)
        holder = None
        try:
            if setup == "file":
                Path(target).write_bytes(b"")
            elif setup == "held":
                holder = open(target, "a+b")  # noqa: SIM115
                if sys.platform != "win32":
                    import fcntl

                    fcntl.flock(holder.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            elif setup == "dir":
                os.mkdir(target)
            elif setup == "fifo" and sys.platform != "win32":
                os.mkfifo(target)
            elif setup == "under_file":
                Path(root, "f").write_bytes(b"")
            try:
                if f == "held":
                    row["r"] = dc._held_elsewhere(Path(target))
                else:
                    row["r"] = dc._lock_free(Path(target))
            except Exception as error:  # noqa: BLE001
                row["r"] = {"raised": type(error).__name__}
            try:
                row["exists"] = os.path.lexists(target)
            except (ValueError, UnicodeEncodeError):
                row["exists"] = False
        finally:
            if holder is not None:
                holder.close()
    return row


#: The live child: what it writes to its log, one JSON line, and a line
#: on stderr. Relations only, never ids. ``inherited_fd_closed`` is read
#: first, before an import can open a descriptor of that number.
_CHILD = r"""
import os
try:
    os.fstat(int(os.environ["BM_INHERITED_FD"]))
except OSError:
    inherited_fd_closed = True
else:
    inherited_fd_closed = False
import json, sys
st = os.environ["BETTERMEMORY_STATE_DIR"]
out = {
    "inherited_fd_closed": inherited_fd_closed,
    "session_leader": os.getsid(0) == os.getpid(),
    "session_differs": os.getsid(0) != int(os.environ["BM_PARENT_SID"]),
    "group_leader": os.getpgid(0) == os.getpid(),
    "group_differs": os.getpgid(0) != int(os.environ["BM_PARENT_PGID"]),
    "cwd_is_state_dir": os.getcwd() == st,
    "stdin_null": os.path.samestat(os.fstat(0), os.stat(os.devnull)),
    "stderr_is_stdout": os.path.samestat(os.fstat(1), os.fstat(2)),
    "parent_var_absent": "BM_PARENT_ONLY" not in os.environ,
    "given_var_kept": os.environ.get("BM_GIVEN") == "given value",
    "store_dir_pinned": os.environ.get("BETTERMEMORY_DIR") == os.path.join(os.path.dirname(st), "st"),
}
print(json.dumps(out, sort_keys=True), flush=True)
print("stderr line", file=sys.stderr, flush=True)
"""


def _live_row() -> dict[str, Any]:
    if sys.platform == "win32":
        raise RuntimeError("the live row is made on POSIX")
    with _scratch() as root:
        real_popen = subprocess.Popen

        def popen(command: list[str], **kwargs: Any) -> Any:
            return real_popen([sys.executable, "-c", _CHILD], **kwargs)

        # A descriptor of this process without FD_CLOEXEC, which
        # `close_fds=True` keeps from the child.
        inherited = os.open(os.devnull, os.O_RDONLY)
        os.set_inheritable(inherited, True)
        env = {
            "BM_GIVEN": "given value",
            "BM_PARENT_SID": str(os.getsid(0)),
            "BM_PARENT_PGID": str(os.getpgid(0)),
            "BM_INHERITED_FD": str(inherited),
            "PATH": os.defpath,
        }
        try:
            with (
                mock.patch.dict(os.environ, {"BM_PARENT_ONLY": "1"}),
                mock.patch.object(subprocess, "Popen", popen),
            ):
                started = dc._spawn(
                    Path(root, "s"),
                    str(Path(root, "st", "memory.db")),
                    port=None,
                    env=env,
                )
        finally:
            os.close(inherited)
        started.child.wait(timeout=60)
        lines = (
            Path(started.log).read_bytes()[started.log_offset :].decode().splitlines()
        )
        relations = json.loads(lines[0])
        relations["stdout_in_log"] = True
        relations["stderr_in_log"] = "stderr line" in lines[1:]
        relations["exit_status_zero"] = started.child.returncode == 0
        log = _DIGEST.sub(
            "daemon-<digest16>", str(started.log).replace(root, "<scratch>")
        )
        return {"k": "live", "relations": relations, "log": log}


#: `Popen`'s refusals of its arguments as `_spawn` calls it, before any
#: process starts: ``(argv, env, cwd)``. CPython checks, in turn: an empty
#: list (IndexError); each environment entry's name encoded, an ``=`` in
#: it, its value encoded; the program encoded, and a program named
#: without a folder refused where the environment's ``PATH`` holds a NUL
#: (``executable_list`` joins each of its entries with the name); each
#: argument encoded, then its NUL; a NUL in
#: an environment entry; the folder encoded, then its NUL.
REFUSALS: list[tuple[list[str], dict[str, str], str]] = [
    ([], {}, "/"),
    (["/p", "a\x00b"], {}, "/x\ud800"),
    (["/p\x00", "\ud800"], {}, "/"),
    (["/p"], {"A": "x\x00"}, "/x\ud800"),
    (["/p", "a\x00", "\ud800"], {}, "/"),
    (["/p", "\ud800"], {"A": "x\x00"}, "/"),
    (["/p", "\ud800"], {}, "/a\x00"),
    (["\ud800", "a\x00"], {}, "/"),
    (["/p"], {"A=B": "x"}, "/"),
    (["/p"], {"\ud800": "x"}, "/"),
    (["/p"], {"A=B": "\ud800"}, "/"),
    (["/p"], {"A": "\ud800", "B=C": "x"}, "/"),
    (["/p"], {"A\x00": "x"}, "/\ud800"),
    (["/p"], {}, "/a\x00"),
    (["/p"], {}, "/\ud800"),
    (["p", "\ud800"], {"PATH": "\x00"}, "/"),
    (["/x/p", "\ud800"], {"PATH": "\x00"}, "/"),
    (["p", "\ud800"], {"A": "\x00"}, "/"),
    (["p", "\ud800"], {"PATH": "a:b"}, "/"),
    (["\ud800", "a"], {"PATH": "\x00"}, "/"),
]


def _refused_row(argv: list[str], env: dict[str, str], cwd: str) -> dict[str, Any]:
    row: dict[str, Any] = {
        "k": "refuse",
        "argv": [neutral(a) for a in argv],
        "env": [[neutral(k), neutral(v)] for k, v in env.items()],
        "cwd": neutral(cwd),
    }
    with _scratch() as root, open(os.path.join(root, "log"), "ab") as log:
        try:
            child = subprocess.Popen(  # noqa: S603
                argv,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                env=env,
                cwd=cwd,
                close_fds=True,
                start_new_session=True,
            )
        except (IndexError, ValueError) as error:
            row["r"] = type(error).__name__
        else:
            child.kill()
            child.wait()
            raise AssertionError(f"Popen started {argv!r}")
    return row


def generate_posix() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_held_row(*h) for h in HELD]
    rows.extend(_refused_row(*r) for r in REFUSALS)
    rows.append(_live_row())
    header = {"count": len(rows)}
    return {"daemon_wait_posix.jsonl": jsonl([header, *rows])}
