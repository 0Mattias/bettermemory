"""Fixtures: the live process behind one git call (``git_process_posix.jsonl``,
``git_process_posix_python.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/git_process.rs``. Each row drives the
reference's own `_git.run_git`, whose `subprocess.run` starts small ``git``
sh scripts the generator writes into folders of a scratch root, with
`os.environ` replaced by a fixed map whose PATH names those folders. No
budget is active. Every row not about timing passes ``timeout=30.0``.

A case names its layout, not its paths: ``dirs`` maps each folder under the
root to its entries ``[name, kind, text]`` (kind ``x`` a file of mode 0755,
``r`` a file of mode 0644, ``d`` a folder, ``l`` a symbolic link whose
target is the text); ``path`` lists the folders PATH names in order
(``""`` an empty entry); ``cwd`` is ``repo`` (a folder), ``missing``,
``file`` (a regular file), ``nosearch`` (a folder of mode 0600, which
``chdir`` refuses), ``nul`` (a name holding a NUL) or null. ``a`` are the arguments after `run_git`'s pins, each a
``text_field`` named ``t``; ``in`` is stdin (hex, ``{"repeat": hex,
"count": n}``, or null); ``t`` the timeout's repr; ``text`` the text flag;
``env`` extra variables (each pair of ``text_field`` objects ``t``).

The answer is an outcome row. ``ans`` is ``"None"``, ``"raised"`` (a
ValueError, UnicodeEncodeError or OverflowError out of `subprocess`, which
`run_git` passes through), or ``{"rc": n, "out": s, "err": s}`` with each stream (in
text mode its UTF-8 bytes) as hex under 256 bytes, else ``{"len": n,
"sha256": hex}``. ``moved`` holds the counts (unanswered, failed, timed
out, missing) as they moved, and ``log`` each logged line ``[level,
message]`` reduced: the scratch root written ``<root>``, and the C
library's text of an ``[Errno n] <text>: '<file>'`` left out, so that
``[Errno n]: '<file>'`` remains. The errno numbers kept (2, 8, 13, 20) are
the same on Linux and macOS, as is every script's output, so the first file
is ungated and POSIX only (sh scripts, signals and errno classes of a POSIX
exec). A link loop (ELOOP, 62 on macOS and 40 on Linux) appears only
before a git that runs, where its number is not in the answer.

``git_process_posix_python.jsonl`` holds the timeouts whose answer rests on
CPython 3.13's `subprocess` and `selectors` internals: zero and negative
(TimeoutExpired before anything is read), NaN and infinity (ValueError and
OverflowError at `math.ceil(timeout * 1e3)`), and the bound of `poll`'s
C ``int`` of milliseconds, which `_communicate` meets with the time left:
2147483.6470001 s is waited on once a tenth of a microsecond has passed
since the spawn. The row past the bound is 10 s past it (2147493.647), so
its answer holds however long the spawn takes: a timeout only just past it
(2147483.648) is waited on once a millisecond has passed, which a loaded
machine can take between the spawn and the first ``select``.
"""

from __future__ import annotations

import hashlib
import logging
import os
import re
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _git, git_read_budget as grb

from ._common import captured_by, jsonl, text_field

_POSIX = "git_process_posix.jsonl"
_PYTHON = "git_process_posix_python.jsonl"

#: `os.environ` beside PATH, which each case sets.
ENVIRON = {"LC_ALL": "C", "SENTINEL": "kept"}

SH = "#!/bin/sh\n"
GOOD = SH + "printf good\n"
OK = {"bin": [["git", "x", GOOD]]}


class _Capture(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.lines: list[list[str]] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append([record.levelname, record.getMessage()])


_ERRNO = re.compile(r"\[Errno (\d+)\] .*?: '")


def reduce(message: str, root: str) -> str:
    """A logged line with the root as ``<root>`` and no C library text."""
    return _ERRNO.sub(r"[Errno \1]: '", message.replace(root, "<root>"))


def _stream(data: str | bytes) -> Any:
    raw = data.encode("utf-8") if isinstance(data, str) else data
    if len(raw) < 256:
        return raw.hex()
    return {"len": len(raw), "sha256": hashlib.sha256(raw).hexdigest()}


def _stdin(spec: Any) -> bytes | None:
    if spec is None:
        return None
    if isinstance(spec, dict):
        return bytes.fromhex(spec["repeat"]) * spec["count"]
    return bytes.fromhex(spec)


def _layout(root: Path, dirs: dict[str, list[list[str]]]) -> None:
    (root / "repo").mkdir()
    (root / "file").write_bytes(b"")
    for folder, entries in dirs.items():
        where = root / folder
        where.mkdir(exist_ok=True)
        for name, kind, text in entries:
            target = where / name
            if kind == "d":
                target.mkdir()
                continue
            if kind == "l":
                target.symlink_to(text)
                continue
            target.write_bytes(text.encode("utf-8"))
            target.chmod(0o755 if kind == "x" else 0o644)


def _cwd(root: Path, name: str | None) -> str | None:
    if name is None:
        return None
    if name == "nosearch":
        (root / name).mkdir(mode=0o600)
        (root / name).chmod(0o600)
    if name == "nul":
        return f"{root}/a\0b"
    return f"{root}/{name}"


def _answer(case: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(os.path.realpath(scratch))
        _layout(root, case["dirs"])
        path = os.pathsep.join(str(root / d) if d else "" for d in case["path"])
        environ = {"PATH": path, **ENVIRON}
        capture = _Capture()
        before = (
            _git.unanswered_calls(),
            _git.failed_calls(),
            _git.timed_out_calls(),
            _git.missing_calls(),
        )
        token = grb._ACTIVE.set(None)
        try:
            with (
                captured_by(_git.log, capture, logging.DEBUG),
                mock.patch("os.environ", environ),
            ):
                try:
                    done = _git.run_git(
                        case["a"],
                        cwd=_cwd(root, case["cwd"]),
                        stdin=_stdin(case["in"]),
                        timeout=float(case["t"]),
                        text=case["text"],
                        env=dict(case["env"]),
                    )
                    if done is None:
                        ans: Any = "None"
                    else:
                        ans = {
                            "rc": done.returncode,
                            "out": _stream(done.stdout),
                            "err": _stream(done.stderr),
                        }
                except (ValueError, OverflowError):
                    ans = "raised"
        finally:
            grb._ACTIVE.reset(token)
        after = (
            _git.unanswered_calls(),
            _git.failed_calls(),
            _git.timed_out_calls(),
            _git.missing_calls(),
        )
        lines = [[lv, reduce(m, str(root))] for lv, m in capture.lines]
    return {
        "ans": ans,
        "moved": [a - b for a, b in zip(after, before, strict=True)],
        "log": lines,
    }


def _row(case: dict[str, Any]) -> dict[str, Any]:
    row: dict[str, Any] = {
        "k": "run",
        "name": case["name"],
        "dirs": case["dirs"],
        "path": case["path"],
        "cwd": case["cwd"],
        "a": [text_field("t", a) for a in case["a"]],
        "in": case["in"],
        "t": case["t"],
        "text": case["text"],
        "env": [[text_field("t", k), text_field("t", v)] for k, v in case["env"]],
    }
    row.update(_answer(case))
    return row


def _case(name: str, **kw: Any) -> dict[str, Any]:
    case: dict[str, Any] = {
        "name": name,
        "dirs": OK,
        "path": ["bin"],
        "cwd": "repo",
        "a": ["status"],
        "in": None,
        "t": "30.0",
        "text": False,
        "env": [],
    }
    case.update(kw)
    return case


def _script(body: str) -> dict[str, list[list[str]]]:
    return {"bin": [["git", "x", SH + body]]}


#: A file of mode 0755 in no format `execve` runs (ENOEXEC): a text
#: without ``#!``, and a binary that is no executable of any system.
NO_FORMAT = "exit 7\n"
GARBAGE = "\x7fELF\x00\x01\x02garbage"
#: The child exits at once; a grandchild keeps its stdin open, unread.
HOLD_STDIN = "exec 3<&0\n(exec >/dev/null 2>&1 <&3; /bin/sleep 3) &\nexit 0\n"


def s_plain(text: str) -> dict[str, list[list[str]]]:
    return {"bin": [["git", "x", text]]}


BAD_BYTES = r"printf '\377\376a\r\nb\r'; printf '\355\240\200\r\n' >&2" + "\n"
BOTH = (
    "/usr/bin/head -c 3000000 /dev/zero >&2 &\n"
    "/usr/bin/head -c 3000000 /dev/zero\nwait\n"
)


def _posix_cases() -> list[dict[str, Any]]:
    c: list[dict[str, Any]] = []
    s = _script
    c.append(_case("exit 0", dirs=s("printf out; printf err >&2\n")))
    c.append(_case("exit 3", dirs=s("printf out; printf err >&2; exit 3\n")))
    c.append(_case("exit 3 text", dirs=s("printf out; exit 3\n"), text=True))
    c.append(_case("signal", dirs=s("kill -TERM $$\n")))
    c.append(
        _case(
            "arguments", dirs=s("printf '%s\\n' \"$@\"\n"), a=["log", "-1", "a b", "é"]
        )
    )
    c.append(_case("escaped byte", dirs=s("printf '%s\\n' \"$@\"\n"), a=["\udcff"]))
    c.append(
        _case(
            "environment",
            dirs=s('printf \'%s|%s|%s\' "$SENTINEL" "$EXTRA" "$GIT_OPTIONAL_LOCKS"\n'),
            env=[["EXTRA", "x"]],
        )
    )
    c.append(
        _case(
            "stdin echoed", dirs=s("exec /bin/cat\n"), **{"in": b"hello\nworld".hex()}
        )
    )
    c.append(_case("empty stdin", dirs=s("exec /bin/cat\n"), **{"in": ""}))
    c.append(
        _case(
            "4 MB stdin ignored",
            dirs=s("exit 0\n"),
            **{"in": {"repeat": "61", "count": 4_000_000}},
        )
    )
    c.append(_case("3 MB on both streams", dirs=s(BOTH)))
    c.append(_case("invalid UTF-8 and CR bytes", dirs=s(BAD_BYTES)))
    c.append(_case("invalid UTF-8 and CR text", dirs=s(BAD_BYTES), text=True))
    c.append(_case("no git on PATH", dirs={"bin": []}))
    c.append(_case("no git on PATH, no cwd", dirs={"bin": []}, cwd=None))
    c.append(
        _case(
            "not executable, then a git",
            dirs={"bin1": [["git", "r", GOOD]], "bin2": [["git", "x", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "a folder named git, then a git",
            dirs={"bin1": [["git", "d", ""]], "bin2": [["git", "x", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(_case("only a git not executable", dirs={"bin": [["git", "r", GOOD]]}))
    c.append(
        _case(
            "not executable, then none",
            dirs={"bin1": [["git", "r", GOOD]], "bin2": []},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "a missing folder, then a git",
            dirs={"bin2": [["git", "x", GOOD]]},
            path=["gone", "bin2"],
        )
    )
    c.append(
        _case(
            "a file as a folder, then a git",
            dirs={"bin1": [["x", "r", ""]], "bin2": [["git", "x", GOOD]]},
            path=["bin1/x", "bin2"],
        )
    )
    c.append(
        _case(
            "no runnable format, then a git",
            dirs={"bin1": [["git", "x", NO_FORMAT]], "bin2": [["git", "x", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(_case("only a git in no runnable format", dirs=s_plain(NO_FORMAT)))
    c.append(
        _case(
            "an empty file, then a git",
            dirs={"bin1": [["git", "x", ""]], "bin2": [["git", "x", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "a binary of no format, then a git",
            dirs={"bin1": [["git", "x", GARBAGE]], "bin2": [["git", "x", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "a link loop, then a git",
            dirs={"bin1": [["git", "l", "git"]], "bin2": [["git", "x", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "not executable, then no runnable format",
            dirs={"bin1": [["git", "r", GOOD]], "bin2": [["git", "x", NO_FORMAT]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "no runnable format, then not executable",
            dirs={"bin1": [["git", "x", NO_FORMAT]], "bin2": [["git", "r", GOOD]]},
            path=["bin1", "bin2"],
        )
    )
    c.append(
        _case(
            "an empty PATH entry, git in the cwd",
            dirs={"repo": [["git", "x", GOOD]]},
            path=[""],
        )
    )
    c.append(
        _case(
            "an empty PATH entry, then a git",
            dirs={"repo": [["git", "x", NO_FORMAT]], "bin": [["git", "x", GOOD]]},
            path=["", "bin"],
        )
    )
    c.append(_case("missing cwd", cwd="missing"))
    c.append(_case("missing cwd, no git", dirs={"bin": []}, cwd="missing"))
    c.append(_case("a file as cwd", cwd="file"))
    c.append(_case("a cwd without search permission", cwd="nosearch"))
    c.append(_case("sleep past the timeout", dirs=s("exec /bin/sleep 30\n"), t="0.5"))
    c.append(
        _case(
            "both streams closed, then a sleep past the timeout",
            dirs=s("exec >&- 2>&-\nexec /bin/sleep 30\n"),
            t="0.5",
        )
    )
    c.append(
        _case(
            "a grandchild holds stdin unread",
            dirs=s(HOLD_STDIN),
            t="1.0",
            **{"in": {"repeat": "61", "count": 1_000_000}},
        )
    )
    c.append(
        _case(
            "a grandchild holds stdout", dirs=s("/bin/sleep 3 &\nprintf hi\n"), t="1.0"
        )
    )
    c.append(_case("a NUL in an argument", a=["a\0b"]))
    c.append(_case("a NUL in the cwd", cwd="nul"))
    c.append(_case("a NUL in a variable's name", env=[["A\0B", "1"]]))
    c.append(_case("a NUL in a variable's value", env=[["A", "1\0"]]))
    c.append(_case("= in a variable's name", env=[["A=B", "1"]]))
    c.append(_case("a surrogate argument", a=["\ud800"]))
    c.append(_case("a surrogate in a value", env=[["A", "\udfff"]]))
    return c


def _python_cases() -> list[dict[str, Any]]:
    s = _script("printf out; exit 3\n")
    return [
        _case("timeout 0", dirs=s, t="0.0"),
        _case("timeout -1", dirs=s, t="-1.0"),
        _case("timeout -inf", dirs=s, t="-inf"),
        _case("timeout nan", dirs=s, t="nan"),
        _case("timeout inf", dirs=s, t="inf"),
        _case("timeout 1e300", dirs=s, t="1e+300"),
        _case("timeout within poll's int", dirs=s, t="2147483.647"),
        _case("timeout past poll's int until time passes", dirs=s, t="2147483.6470001"),
        _case("timeout past poll's int", dirs=s, t="2147493.647"),
    ]


def generate_posix() -> dict[str, bytes]:
    rows = [_row(case) for case in _posix_cases()]
    header = {
        "k": "header",
        "cases": len(rows),
        "environ": [list(p) for p in ENVIRON.items()],
    }
    return {_POSIX: jsonl([header, *rows])}


def generate_posix_python() -> dict[str, bytes]:
    rows = [_row(case) for case in _python_cases()]
    header = {
        "k": "header",
        "cases": len(rows),
        "environ": [list(p) for p in ENVIRON.items()],
    }
    return {_PYTHON: jsonl([header, *rows])}
