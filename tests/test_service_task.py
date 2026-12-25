"""`bettermemory service` on Windows: the scheduled task and its process.

The task's XML, its launch file and the schtasks commands are pure
functions of their inputs (`service_units`), and the CLI takes the
platform from a function, so both are tested on every OS, with
`subprocess.run` replaced. `service_task`, the process the task runs, is
run for real on every OS: nothing in it but the job and the console flag
is Windows' own. The tests at the end run schtasks itself, on Windows.
"""

from __future__ import annotations

import codecs
import ctypes
import json
import os
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path, PureWindowsPath
from typing import Any, cast
from xml.etree import ElementTree

import pytest

from bettermemory import _daemon_client, service_task, service_units as units
from bettermemory._daemon_client import (
    DAEMON_HELD_STATUS,
    health,
    health_proof,
    log_file_for,
    pid_alive,
    read_state,
    resolved_store_path,
    shutdown_daemon,
    write_state,
)
from bettermemory.cli import service_cmd
from bettermemory.server import main as cli_main

from .conftest import shielded_child_env

_SID = "S-1-5-21-1111111111-222222222-3333333333-1001"
_NS = "{http://schemas.microsoft.com/windows/2004/02/mit/task}"
_SCHTASKS = r"C:\Windows\System32\schtasks.exe"
_TASK = f"bettermemory-{_SID}"
_HOME = r"C:\Users\Jürgen Müller & Söhne"

windows_only = pytest.mark.skipif(
    sys.platform != "win32", reason="runs Windows' own Task Scheduler"
)


def _windows(text: str) -> Path:
    """A Windows path on every OS; `service_units` only joins and prints
    the paths it is given."""
    return cast(Path, PureWindowsPath(text))


def _spec(
    *,
    user: str = _SID,
    launcher: str = _HOME + r"\venv\Scripts\pythonw.exe",
    state_dir: str = _HOME + r"\state",
    env: dict[str, str] | None = None,
) -> units.UnitSpec:
    return units.build_spec(
        units.TASK_SCHEDULER,
        executable=_HOME + r"\venv\Scripts\python.exe",
        env=env or {},
        home=_windows(_HOME),
        cwd=_windows(_HOME),
        state_dir=_windows(state_dir),
        log_path=_windows(state_dir + r"\daemon-0123456789abcdef.log"),
        task=units.TaskInputs(
            user=user,
            launcher=launcher,
            store=_windows(_HOME + r"\.claude-memory\memory.sqlite"),
            system_root="C:\\Windows",
        ),
    )


def _text(root: ElementTree.Element, path: str) -> str | None:
    return root.findtext("/".join(_NS + tag for tag in path.split("/")))


def _arguments(line: str) -> list[str]:
    """`line` split the way a Windows program's start splits it, for the
    lines here: quotes group, and no quote is inside an argument."""
    words, word, quoted = [], "", False
    for char in line:
        if char == '"':
            quoted = not quoted
        elif char == " " and not quoted:
            words.append(word)
            word = ""
        else:
            word += char
    return [*words, word]


# ---------------------------------------------------------------------------
# The pure layer
# ---------------------------------------------------------------------------


def test_the_tasks_xml() -> None:
    root = ElementTree.fromstring(units.render(_spec()).partition("?>")[2])
    assert root.tag == _NS + "Task"
    assert root.get("version") == "1.2"
    # One trigger, this user's logon: one for any user takes an
    # administrator.
    triggers = root.find(_NS + "Triggers")
    assert triggers is not None
    assert [child.tag for child in triggers] == [_NS + "LogonTrigger"]
    assert _text(root, "Triggers/LogonTrigger/UserId") == _SID
    principal = "Principals/Principal/"
    assert _text(root, principal + "UserId") == _SID
    assert _text(root, principal + "LogonType") == "InteractiveToken"
    assert _text(root, principal + "RunLevel") == "LeastPrivilege"
    settings = {
        "MultipleInstancesPolicy": "IgnoreNew",
        "DisallowStartIfOnBatteries": "false",
        "StopIfGoingOnBatteries": "false",
        "StartWhenAvailable": "true",
        "ExecutionTimeLimit": "PT0S",
        "Enabled": "true",
        "Priority": "5",
        "RestartOnFailure/Interval": "PT1M",
        "RestartOnFailure/Count": "10",
    }
    for name, value in settings.items():
        assert _text(root, f"Settings/{name}") == value, name
    assert _text(root, "Actions/Exec/Command") == (_HOME + r"\venv\Scripts\pythonw.exe")
    assert _arguments(_text(root, "Actions/Exec/Arguments") or "") == [
        "-m",
        "bettermemory.service_task",
        _HOME + r"\AppData\Local\bettermemory\service.json",
    ]
    assert _text(root, "Actions/Exec/WorkingDirectory") == _HOME + r"\state"
    actions = root.find(_NS + "Actions")
    owner = root.find(f"{_NS}Principals/{_NS}Principal")
    assert actions is not None and owner is not None
    assert actions.get("Context") == owner.get("id")


def test_the_task_is_written_as_utf16_and_prints_as_ascii() -> None:
    spec = _spec(user="FIRMA & CO\\Jürgen <Müller>")
    text = units.render(spec)
    assert text.isascii()
    assert "FIRMA &amp; CO\\J&#252;rgen &lt;M&#252;ller&gt;" in text
    (launch, launch_bytes), (unit, unit_bytes) = units.unit_files(spec)
    assert unit == spec.path and launch == units.launch_path(spec)
    assert unit_bytes.startswith(codecs.BOM_UTF16_LE)
    assert unit_bytes.decode("utf-16") == text
    # An XML parser reads the file as it is, declaration and all.
    root = ElementTree.fromstring(unit_bytes)
    assert _text(root, "Triggers/LogonTrigger/UserId") == (
        "FIRMA & CO\\Jürgen <Müller>"
    )
    assert launch_bytes.isascii()


def test_the_launch_file_carries_what_the_task_cannot() -> None:
    env = {"PATH": "C:\\Git\\cmd;C:\\Ünï", "BETTERMEMORY_MODEL": "a-model"}
    spec = _spec(env=env)
    launch = json.loads(units.render_launch(spec))
    assert launch == {
        "command": [
            _HOME + r"\venv\Scripts\python.exe",
            "-m",
            "bettermemory",
            "up",
            "--foreground",
        ],
        "environment": {
            "BETTERMEMORY_STATE_DIR": _HOME + r"\state",
            "PATH": "C:\\Git\\cmd;C:\\Ünï",
        },
        "working_directory": _HOME + r"\state",
        "log": _HOME + r"\state\daemon-0123456789abcdef.log",
        "restart_seconds": units.RESTART_SECONDS,
        "store": _HOME + r"\.claude-memory\memory.sqlite",
    }
    # None of it is in the task, which other tools can list.
    assert "Git" not in units.render(spec)


def test_a_value_the_scheduler_would_change_is_refused() -> None:
    with pytest.raises(ValueError, match="variable"):
        units.render(_spec(state_dir=r"C:\%TEMP%\state"))
    with pytest.raises(ValueError, match="control character"):
        units.render(_spec(launcher="C:\\a\nb\\pythonw.exe"))
    assert "50% off" in units.render(_spec(state_dir=r"C:\50% off"))


def test_a_task_needs_its_inputs(tmp_path: Path) -> None:
    bare = units.build_spec(
        units.TASK_SCHEDULER,
        executable="python.exe",
        env={},
        home=tmp_path,
        cwd=tmp_path,
        state_dir=tmp_path,
        log_path=tmp_path / "d.log",
    )
    with pytest.raises(ValueError, match="scheduled task needs"):
        units.render(bare)


def test_the_units_place_is_the_local_profile(tmp_path: Path) -> None:
    home = tmp_path / "home"
    beside = Path("bettermemory") / "service.xml"
    for env in ({}, {"LOCALAPPDATA": "relative"}):
        assert units.unit_path(units.TASK_SCHEDULER, home=home, env=env) == (
            home / "AppData" / "Local" / beside
        )
    local = tmp_path / "local"
    assert units.unit_path(
        units.TASK_SCHEDULER, home=home, env={"LOCALAPPDATA": str(local)}
    ) == (local / beside)


def test_schtasks_is_named_by_its_full_path() -> None:
    spec = _spec()
    task = ("/TN", _TASK)
    assert units.load_steps(spec, uid=0) == [
        units.Step((_SCHTASKS, "/End", *task), required=False),
        units.Step((_SCHTASKS, "/Create", *task, "/XML", str(spec.path), "/F")),
        units.Step((_SCHTASKS, "/Run", *task)),
    ]
    assert units.unload_steps(spec, uid=0) == [
        units.Step((_SCHTASKS, "/End", *task), required=False),
        units.Step((_SCHTASKS, "/Delete", *task, "/F")),
    ]
    assert units.after_removal_steps(spec) == []
    assert [step.argv for step in units.status_steps(spec, uid=0)] == [
        (_SCHTASKS, "/Query", *task, "/XML"),
        (_SCHTASKS, "/Query", *task, "/V", "/FO", "CSV", "/NH"),
    ]


def test_the_tasks_name_is_the_users_own() -> None:
    """Task names are the machine's: two users need two names."""
    assert units.task_name(_spec()) == _TASK
    assert units.task_name(_spec(user="PC\\a b")) == "bettermemory-PC-a b"


def _row(last: str, name: str = _TASK) -> str:
    # A German Windows, as schtasks writes it to a pipe.
    fields = [
        "PC",
        f"\\{name}",
        "Nicht zutreffend",
        "Wird ausgef\ufffdhrt",
        "Nur interaktiv",
        "25.12.2026 21:00:00",
        last,
        "PC\\u",
        "C:\\venv\\Scripts\\pythonw.exe -m bettermemory.service_task",
    ]
    return ",".join(f'"{field}"' for field in fields) + "\n"


def test_schtasks_answers_are_read_without_its_words() -> None:
    assert units.parse_task_row(_row("267009"), _TASK) == units.TASK_RUNNING
    assert units.parse_task_row("\n" + _row("-2147024894"), _TASK) == -2147024894
    assert units.parse_task_row(_row("x"), _TASK) is None
    assert units.parse_task_row(_row("0", "another"), _TASK) is None
    assert units.parse_task_row("FEHLER: nichts da\n", _TASK) is None

    text = units.render(_spec())
    assert units.parse_task_xml(text) is True
    off = text.replace("<Hidden>", "<Hidden >").replace(
        "<Enabled>true</Enabled>\n    <Hidden", "<Enabled>false</Enabled>\n    <Hidden"
    )
    assert off != text
    assert units.parse_task_xml(off) is False
    # Whatever stands before it, and with the default left out.
    left_out = text.replace("<Enabled>true</Enabled>", "")
    assert units.parse_task_xml("\ufeff\r\n" + left_out) is True
    assert units.parse_task_xml("<Task broken") is None
    assert units.parse_task_xml("FEHLER") is None


# ---------------------------------------------------------------------------
# The CLI, with the platform, the user and subprocess replaced
# ---------------------------------------------------------------------------


class _Schtasks:
    """`subprocess.run` for schtasks, with one task or none."""

    def __init__(self) -> None:
        self.registered = False
        self.last = "267011"
        #: How many queries on an ended task no longer reads as running.
        self.ending = 0
        self.fail: set[str] = set()
        self.calls: list[str] = []

    def __call__(self, argv: list[str], **kw: Any) -> subprocess.CompletedProcess[str]:
        assert argv[0].endswith("\\System32\\schtasks.exe")
        assert argv[2:4] == ["/TN", _TASK]
        action = argv[1]
        self.calls.append(action)
        ok = (self.registered or action == "/Create") and action not in self.fail
        out = ""
        if ok and action == "/Create":
            # What schtasks reads is there when it is run.
            ElementTree.fromstring(Path(argv[5]).read_bytes())
            self.registered = True
        elif ok and action == "/Run":
            # The policy ignores a run beside one that has not ended.
            assert self.last != "267009"
            self.last = "267009"
        elif ok and action == "/End":
            self.ending = 2
        elif ok and action == "/Delete":
            self.registered = False
        elif ok and action == "/Query":
            self.ending -= 1
            if self.ending == 0:
                self.last = "0"
            out = units.render(_spec()) if "/XML" in argv else _row(self.last)
        return subprocess.CompletedProcess(argv, 0 if ok else 1, out, "" if ok else "x")


@pytest.fixture
def task(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Point `service` at a scratch Windows profile; its unit's path."""
    local = tmp_path / "Jürgen & Co" / "Local"
    scripts = tmp_path / "venv" / "Scripts"
    scripts.mkdir(parents=True)
    (scripts / "pythonw.exe").touch()
    monkeypatch.setattr(service_cmd, "_platform", lambda: "win32")
    monkeypatch.setattr(service_cmd, "_home", lambda: tmp_path / "home")
    monkeypatch.setattr(service_cmd, "_task_user", lambda: _SID)
    monkeypatch.setattr(
        service_cmd, "_interpreter", lambda: (str(scripts / "python.exe"), "venv")
    )
    monkeypatch.setenv("LOCALAPPDATA", str(local))
    monkeypatch.setenv("BETTERMEMORY_STATE_DIR", str(tmp_path / "state"))
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    return local / "bettermemory" / "service.xml"


def _main(argv: list[str], monkeypatch: pytest.MonkeyPatch) -> int:
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    try:
        cli_main()
    except SystemExit as exc:
        return int(exc.code or 0)
    return 0


def _refused(*args: object, **kw: object) -> None:
    raise AssertionError("a command ran")


def test_print_writes_nothing(
    task: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.setattr(subprocess, "run", _refused)
    assert _main(["service", "print"], monkeypatch) == 0
    captured = capsys.readouterr()
    assert captured.out.startswith("<?xml")
    assert str(task.with_suffix(".json")) in captured.err
    assert _main(["service", "print", "--json"], monkeypatch) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["unit"] == captured.out
    assert payload["supervisor"] == "task-scheduler"
    assert payload["unit_path"] == str(task)
    assert payload["task_name"] == _TASK
    assert payload["launcher"].endswith("pythonw.exe")
    assert json.loads(payload["launch"])["environment"] == payload["environment"]
    assert payload["environment"]["BETTERMEMORY_DIR"]
    assert not task.exists()


def test_install_no_load_writes_both_files_and_names_the_commands(
    task: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    monkeypatch.setattr(subprocess, "run", _refused)
    assert _main(["service", "install", "--no-load"], monkeypatch) == 0
    out = capsys.readouterr().out
    assert f"wrote {task} (task-scheduler)" in out
    # Quoted for the command line it is pasted into.
    assert f'/XML "{task}" /F' in out
    assert "console window" not in out
    ElementTree.fromstring(task.read_bytes())
    launch = json.loads(task.with_suffix(".json").read_text(encoding="utf-8"))
    state_dir = (tmp_path / "state").resolve()
    assert launch["working_directory"] == str(state_dir)
    assert launch["log"] == str(log_file_for(state_dir, resolved_store_path()))
    assert Path(launch["log"]).is_file()


def test_an_environment_without_pythonw_says_what_follows(
    task: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    (tmp_path / "venv" / "Scripts" / "pythonw.exe").unlink()
    assert _main(["service", "install", "--no-load"], monkeypatch) == 0
    assert "the task opens a console window" in capsys.readouterr().out


def test_install_status_and_uninstall(
    task: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    scheduler = _Schtasks()
    monkeypatch.setattr(subprocess, "run", scheduler)
    assert _main(["service", "status"], monkeypatch) == service_cmd.EXIT_NOT_INSTALLED
    assert _main(["service", "install", "--no-load"], monkeypatch) == 0
    assert _main(["service", "status"], monkeypatch) == service_cmd.EXIT_NOT_LOADED
    scheduler.calls.clear()

    assert _main(["service", "install"], monkeypatch) == 0
    assert scheduler.calls == ["/Query", "/End", "/Create", "/Run"]
    capsys.readouterr()
    assert _main(["service", "status", "--json"], monkeypatch) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["installed"] and payload["current"] and payload["loaded"]
    assert payload["active"] is True
    assert payload["supervisor_detail"] == {
        "enabled": "yes",
        "state": "running",
        "last_result": "267009",
    }
    scheduler.last = "267011"
    assert _main(["service", "status"], monkeypatch) == 0
    assert "state never run" in capsys.readouterr().out

    # The launch file is part of the unit.
    scheduler.last = "267009"
    launch = task.with_suffix(".json")
    launch.write_text(launch.read_text().replace("30", "31"))
    assert _main(["service", "status", "--json"], monkeypatch) == 0
    assert json.loads(capsys.readouterr().out)["current"] is False

    # Over a running one: run again once that one has ended.
    scheduler.calls.clear()
    assert _main(["service", "install"], monkeypatch) == 0
    asked = ["/Query", "/End", "/Query", "/Query", "/Create", "/Run"]
    assert scheduler.calls == asked

    scheduler.calls.clear()
    assert _main(["service", "uninstall"], monkeypatch) == 0
    assert scheduler.calls == ["/Query", "/End", "/Delete"]
    assert not task.exists() and not launch.exists()
    assert "removed" in capsys.readouterr().out
    assert _main(["service", "uninstall"], monkeypatch) == 0
    assert "not installed" in capsys.readouterr().out


def test_a_task_that_cannot_be_deleted_keeps_its_files(
    task: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    scheduler = _Schtasks()
    monkeypatch.setattr(subprocess, "run", scheduler)
    assert _main(["service", "install"], monkeypatch) == 0
    scheduler.fail.add("/Delete")
    assert _main(["service", "uninstall"], monkeypatch) == 1
    assert "the task is not removed" in capsys.readouterr().err
    assert task.exists()

    def missing(argv: list[str], **kw: object) -> None:
        raise FileNotFoundError(argv[0])

    monkeypatch.setattr(subprocess, "run", missing)
    assert _main(["service", "uninstall"], monkeypatch) == 1
    assert _main(["service", "status"], monkeypatch) == service_cmd.EXIT_NOT_LOADED
    assert task.exists()


@pytest.mark.parametrize("command", ["install", "uninstall"])
def test_the_tasks_daemon_is_asked_to_stop_before_the_task_is_ended(
    command: str,
    task: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """/End kills. The daemon asked is the one the installed task serves,
    though this shell names another store and state directory."""
    scheduler = _Schtasks()
    monkeypatch.setattr(subprocess, "run", scheduler)
    assert _main(["service", "install"], monkeypatch) == 0
    store, state_dir = resolved_store_path(), (tmp_path / "state").resolve()
    token = "t" * 64
    write_state(
        state_dir,
        {
            "pid": os.getpid(),
            "port": 1,
            "token": token,
            "version": "9.0.0",
            "store": str(store),
            "started": "2026-01-01T00:00:00Z",
        },
    )

    def answers(port: int, timeout: float = 1.0, nonce: str = "") -> dict[str, Any]:
        proof = health_proof(token, nonce)
        me = {"status": "ok", "store": str(store), "pid": os.getpid()}
        return {**me, "proof": proof}

    def stopped(state: dict[str, Any], **kw: Any) -> bool:
        scheduler.calls.append(f"stop {state['store']}")
        return True

    monkeypatch.setattr(_daemon_client, "health", answers)
    monkeypatch.setattr(_daemon_client, "shutdown_daemon", stopped)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "other"))
    monkeypatch.setenv("BETTERMEMORY_STATE_DIR", str(tmp_path / "other-state"))
    scheduler.calls.clear()
    assert _main(["service", command], monkeypatch) == 0
    assert scheduler.calls[:3] == ["/Query", f"stop {store}", "/End"]


@pytest.mark.parametrize(
    ("answer", "expected"),
    [
        (f'"pc\\j\ufffdrgen m\ufffdller","{_SID}"\n', _SID),
        ("", "PC\\Jürgen Müller"),
        ("FEHLER\n", "PC\\Jürgen Müller"),
    ],
)
def test_the_user_is_the_sid_or_the_name_windows_gives(
    answer: str, expected: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    def whoami(argv: list[str], **kw: Any) -> subprocess.CompletedProcess[str]:
        assert argv == [r"D:\Win\System32\whoami.exe", "/USER", "/FO", "CSV", "/NH"]
        return subprocess.CompletedProcess(argv, 0, answer, "")

    monkeypatch.setenv("SystemRoot", "D:\\Win")
    monkeypatch.setenv("USERDOMAIN", "PC")
    monkeypatch.setenv("USERNAME", "Jürgen Müller")
    monkeypatch.setattr(subprocess, "run", whoami)
    assert service_cmd._task_user() == expected


# ---------------------------------------------------------------------------
# The task's process
# ---------------------------------------------------------------------------


def test_the_policy_of_the_other_units(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A stop is final, whether the daemon ended itself or `down` had to
    end it; anything else is followed by a start `restart_seconds` later,
    with a line in the log unless the daemon wrote its own."""
    log = tmp_path / "d.log"
    launch = {"log": str(log), "restart_seconds": 30}
    assert service_task.HELD == DAEMON_HELD_STATUS
    for final in (0, 15):
        ends: list[Any] = [OSError("no interpreter"), 75, 1, final]
        waits: list[float] = []

        def run(launch: dict[str, Any], ends: list[Any] = ends) -> int:
            end = ends.pop(0)
            if isinstance(end, OSError):
                raise end
            return int(end)

        monkeypatch.setattr(service_task, "_run_daemon", run)
        monkeypatch.setattr(time, "sleep", waits.append)
        assert service_task.supervise(launch) == 0
        assert waits == [30, 30, 30] and not ends
    lines = log.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 4
    assert "could not be started: no interpreter; again in 30 s" in lines[0]
    assert "exited with status 1; again in 30 s" in lines[1]


def test_a_launch_file_that_is_gone_ends_the_task(tmp_path: Path) -> None:
    assert service_task.main([str(tmp_path / "service.json")]) == 1
    assert service_task.main([]) == 1


def test_the_jobs_limits_have_windows_layout() -> None:
    limits = service_task._job_limits()
    if ctypes.sizeof(ctypes.c_void_p) == 8:
        assert ctypes.sizeof(limits) == 144
    assert type(limits).Basic.offset == 0
    assert type(limits.Basic).LimitFlags.offset == 16


def _serving(
    state_dir: Path, store: Path, log: Path, *, but: int = 0, within: float = 60
) -> dict[str, Any]:
    """The state of a daemon of `store` that answers and is not pid `but`."""
    deadline = time.monotonic() + within
    while time.monotonic() < deadline:
        state = read_state(state_dir, store)
        if state is not None and state["pid"] != but:
            if health(state["port"], timeout=0.5) is not None:
                return state
        time.sleep(0.05)
    raise AssertionError(log.read_text(errors="replace") if log.exists() else "no log")


def _gone(pid: int) -> None:
    deadline = time.monotonic() + 30
    while pid_alive(pid) and time.monotonic() < deadline:
        time.sleep(0.05)
    assert not pid_alive(pid)


def _start(tmp_path: Path) -> tuple[subprocess.Popen[bytes], Path, Path, Path]:
    """`service_task` on a launch file as `install` writes it, but for a
    free port and a short wait, in a process without stdout and stderr, as
    pythonw's is; with the state directory, the store and the log."""
    state_dir = (tmp_path / "state ü").resolve()
    state_dir.mkdir()
    store = (tmp_path / "store").resolve() / "memory.sqlite"
    shield = shielded_child_env()["PYTHONPATH"]
    spec = units.build_spec(
        units.TASK_SCHEDULER,
        executable=sys.executable,
        env={"BETTERMEMORY_DIR": str(store.parent), "PATH": os.environ["PATH"]},
        home=tmp_path / "home",
        cwd=tmp_path,
        state_dir=state_dir,
        log_path=log_file_for(state_dir, store),
        task=units.TaskInputs(_SID, sys.executable, store, "C:\\Windows"),
    )
    launch = json.loads(units.render_launch(spec))
    launch["command"] += ["--port", "0"]
    launch["environment"]["PYTHONPATH"] = shield
    launch["restart_seconds"] = 0.2
    path = tmp_path / "service.json"
    path.write_text(json.dumps(launch), encoding="utf-8")
    code = (
        "import sys; sys.stdin = sys.stdout = sys.stderr = None\n"
        "from bettermemory import service_task\n"
        "raise SystemExit(service_task.main(sys.argv[1:]))"
    )
    child = subprocess.Popen(
        [sys.executable, "-c", code, str(path)],
        env=shielded_child_env(),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return child, state_dir, store, spec.log_path


def test_the_tasks_process_serves_restarts_and_stops(tmp_path: Path) -> None:
    """The daemon serves the pinned store and writes its log; killed, it
    is started again; asked to stop, it stays stopped and the task ends
    with 0."""
    child, state_dir, store, log = _start(tmp_path)
    try:
        first = _serving(state_dir, store, log)
        assert first["store"] == str(store)
        # 9, for a status that is not the one `down` ends a daemon with.
        os.kill(first["pid"], 9)
        second = _serving(state_dir, store, log, but=first["pid"])
        assert child.poll() is None
        assert shutdown_daemon(second, state_dir=state_dir)
        assert child.wait(timeout=60) == 0
    finally:
        if child.poll() is None:
            child.kill()
        child.wait(timeout=60)
        left = read_state(state_dir, store)
        if left is not None:
            shutdown_daemon(left, state_dir=state_dir)
    text = log.read_text(errors="replace")
    assert text.count("bettermemory daemon ") == 2
    assert "the daemon exited with status" in text


# ---------------------------------------------------------------------------
# Windows itself
# ---------------------------------------------------------------------------


@windows_only
def test_the_daemon_ends_with_the_tasks_process(tmp_path: Path) -> None:
    """Ending the task kills its process alone; the job ends the daemon."""
    child, state_dir, store, log = _start(tmp_path)
    try:
        state = _serving(state_dir, store, log)
    finally:
        child.kill()
        child.wait(timeout=60)
    _gone(state["pid"])


@windows_only
def test_what_the_daemon_starts_opens_no_window(tmp_path: Path) -> None:
    """A console program the daemon starts, git, shares the daemon's
    console, which has no window."""
    asks = (
        "import ctypes; k, u = ctypes.windll.kernel32, ctypes.windll.user32; "
        "print(k.GetConsoleCP() != 0, u.IsWindowVisible(k.GetConsoleWindow()))"
    )
    starts = "import subprocess, sys; subprocess.run([sys.executable, *sys.argv[1:]])"
    log = tmp_path / "d.log"
    status = service_task._run_daemon(
        {
            "command": [sys.executable, "-c", starts, "-c", asks],
            "environment": {},
            "working_directory": str(tmp_path),
            "log": str(log),
        }
    )
    assert status == 0
    assert log.read_text().split() == ["True", "0"]


@pytest.fixture
def scheduled(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> Callable[[str], tuple[int, str]]:
    """The CLI on this machine's own scheduler and user, with a task name
    of the test's own and its files in the scratch directory."""
    monkeypatch.setattr(units, "TASK_NAME", f"bettermemory-test-{os.getpid()}")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "Jürgen & Co"))
    monkeypatch.setenv("BETTERMEMORY_STATE_DIR", str(tmp_path / "state ü"))
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))

    def run(line: str) -> tuple[int, str]:
        import contextlib
        import io

        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = _main(["service", *line.split()], monkeypatch)
        return code, out.getvalue()

    return run


@windows_only
def test_print_and_no_load_on_windows(
    scheduled: Callable[[str], tuple[int, str]],
) -> None:
    code, out = scheduled("print --json")
    assert code == 0
    payload = json.loads(out)
    assert payload["task_name"].startswith(f"{units.TASK_NAME}-S-1-")
    assert Path(payload["launcher"]).is_file()
    assert scheduled("status")[0] == service_cmd.EXIT_NOT_INSTALLED
    assert scheduled("install --no-load")[0] == 0
    code, out = scheduled("status --json")
    assert code == service_cmd.EXIT_NOT_LOADED
    assert json.loads(out)["current"] is True
    assert scheduled("uninstall")[0] == 0


@windows_only
@pytest.mark.skipif(not os.environ.get("CI"), reason="registers a task for this user")
def test_a_round_with_the_task_scheduler(
    scheduled: Callable[[str], tuple[int, str]], tmp_path: Path
) -> None:
    """Registered by this user, run, found running, ended and gone. A
    session nobody is logged on to runs no interactive task: then the
    registration alone is checked, and the test says so."""
    state_dir = (tmp_path / "state ü").resolve()
    store = resolved_store_path()
    ran = True
    try:
        code, out = scheduled("install --json")
        assert code == 0, out
        log = Path(json.loads(out)["log_file"])
        try:
            state = _serving(state_dir, store, log, within=90)
        except AssertionError:
            code, out = scheduled("status --json")
            last = json.loads(out)["supervisor_detail"].get("last_result")
            assert last == str(units.TASK_NEVER_RAN), (out, log.read_text())
            ran = False
        code, out = scheduled("status --json")
        assert code == 0, out
        report = json.loads(out)
        assert report["current"] is True
        if ran:
            assert report["active"] is True, out
            assert report["daemon"]["state"] == "running"
        # Over an existing one.
        code, out = scheduled("install --json")
        assert code == 0, out
        if ran:
            state = _serving(state_dir, store, log, but=state["pid"], within=90)
    finally:
        code, out = scheduled("uninstall --json")
    assert code == 0, out
    assert scheduled("status")[0] == service_cmd.EXIT_NOT_INSTALLED
    if not ran:
        pytest.skip("the scheduler ran nothing: nobody is logged on to this session")
    _gone(state["pid"])
