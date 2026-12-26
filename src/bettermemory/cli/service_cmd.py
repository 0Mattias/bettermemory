"""``bettermemory service install|uninstall|status|print``: the local daemon
as a supervised service, under launchd on macOS, systemd on Linux and the
Task Scheduler on Windows.

The unit's text, its path and the commands that load it come from
`service_units`, pure functions of the paths, the environment and the
platform. This module resolves those inputs the way the daemon will
(the state directory, the store the daemon will serve from its working
directory, this interpreter), writes the file, and runs the supervisor's
commands. `print` writes nothing; `status` changes nothing.

One unit per user, under a fixed name, serving the store a daemon started
in the state directory resolves: ``BETTERMEMORY_DIR`` when the installing
shell sets it, else ``[storage] directory``, else the home default. A
project's own ``.claude-memory`` is not the unit's store; the hooks keep
spawning a daemon for it on first use, as they do today.

A supervised daemon and the ones the hooks spawn share a store safely:
the store's lock admits one daemon, and a second one exits 75 without
serving. So `install`, before it loads the unit, stops a daemon of the
same store that is running outside the supervisor; otherwise the unit's
daemon would find the store held and wait for its turn in restarts
(`service_units.RESTART_SECONDS` apart). `--no-load` skips both.

The Task Scheduler can only kill: before a registered task is ended, here
and in `uninstall`, the daemon it started is asked to stop the way `down`
asks it (`_served_by_task`).
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import shlex
import subprocess
import sys
import time
from collections.abc import Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

if TYPE_CHECKING:
    from .. import service_units as units

#: `service status`'s exit codes besides 0 (installed and loaded).
EXIT_NOT_INSTALLED = 1
#: Every subcommand's exit code on a platform with no unit here.
EXIT_UNSUPPORTED = 2
EXIT_NOT_LOADED = 3

#: How long one launchctl or systemctl command may take beyond the unit's
#: stop bound (`service_units.STOP_TIMEOUT_SECONDS`): a bootout or a
#: restart waits for the daemon to stop.
COMMAND_MARGIN_SECONDS = 30

#: How long an install over a running Windows task waits for its end.
TASK_END_SECONDS = 10

#: The most of a failed command's error output carried into a report.
_ERROR_CHARS = 500
#: Every subcommand's exit code when the config does not load: the store
#: the unit would serve is not known, and the daemon would not start on it.
EXIT_NO_CONFIG = 2


class _ConfigUnreadable(Exception):
    """The config the unit's daemon would read does not load; the message
    is the loader's, which names the file."""


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register ``service`` and its four subcommands."""
    help_text = (
        "Run the local daemon as a supervised service: a launchd LaunchAgent "
        "on macOS, a systemd user unit on Linux, a Task Scheduler task on "
        "Windows, started at login and again after a crash. `install` writes and loads the unit, `uninstall` "
        "unloads and removes it, `status` reports it, `print` writes it to "
        "stdout only. Exit 2 on other platforms, with the command to "
        "supervise yourself, and when the config (config.toml or the managed "
        "file) does not load, with the loader's message."
    )
    parser = sub.add_parser("service", help=help_text, description=help_text)
    service_sub = parser.add_subparsers(dest="service_cmd")

    install_text = (
        "Write the unit for this install and this store, stop a daemon of the "
        "store running outside the supervisor, and load the unit, which starts "
        "the daemon. Exit 0 when written and loaded, 1 when loading failed, "
        "the interpreter lives in a package manager's cache or the store is "
        "inside a backup bundle (nothing is written then), 2 when the config "
        "does not load."
    )
    install = service_sub.add_parser(
        "install", help=install_text, description=install_text
    )
    install.add_argument(
        "--no-load",
        action="store_true",
        help="Write the unit only; print the commands that load it.",
    )
    install.add_argument("--json", action="store_true", help="Print JSON.")

    uninstall_text = (
        "Unload the unit, which stops its daemon, and remove the file. Exit 0 "
        "when removed or not installed, 1 when the file or the scheduled task "
        "could not be removed, 2 when the config does not load."
    )
    uninstall = service_sub.add_parser(
        "uninstall", help=uninstall_text, description=uninstall_text
    )
    uninstall.add_argument(
        "--no-load",
        action="store_true",
        help="Remove the file only; leave the supervisor's state alone.",
    )
    uninstall.add_argument("--json", action="store_true", help="Print JSON.")

    status_text = (
        "Report the unit: installed or not, whether it matches what `install` "
        "would write now, whether the supervisor has it loaded, and the "
        "daemon's state. Changes nothing. Exit 0 installed and loaded, 1 not "
        "installed, 3 installed but not loaded, 2 when the config does not "
        "load."
    )
    status = service_sub.add_parser("status", help=status_text, description=status_text)
    status.add_argument("--json", action="store_true", help="Print JSON.")

    print_text = (
        "Write the unit `install` would write to stdout, for review or for "
        "deployment by other means. Writes no file. Exit 0, or 2 when the "
        "config does not load."
    )
    printer = service_sub.add_parser("print", help=print_text, description=print_text)
    printer.add_argument(
        "--json",
        action="store_true",
        help="Print the unit and its resolved inputs as JSON.",
    )
    return parser


# ---------------------------------------------------------------------------
# The inputs, each behind a function the tests replace
# ---------------------------------------------------------------------------


def _platform() -> str:
    return sys.platform


def _home() -> Path:
    return Path.home()


def _uid() -> int:
    if sys.platform == "win32":
        return 0
    return os.getuid()


def _interpreter() -> tuple[str, str]:
    """This interpreter, as the unit runs it, and its environment's root.
    Not resolved: a venv's python is a link to the base interpreter, and
    resolving it would lose the venv."""
    return sys.executable, sys.prefix


def _windowless(executable: str) -> str:
    """The pythonw.exe beside `executable`, the interpreter that opens no
    console window; `executable` itself where there is none."""
    beside = Path(executable).with_name("pythonw.exe")
    return str(beside) if beside.is_file() else executable


def _system_root() -> str:
    return os.environ.get("SystemRoot") or r"C:\Windows"


def _task_user() -> str:
    """This Windows user for the task: the SID, which stays when the
    account is renamed and needs no spelling of the name. whoami's CSV
    row is the name and the SID, neither translated, and only the SID is
    read, so the console's encoding does not matter. Without an answer,
    the name Windows gives the session, ``DOMAIN\\name``."""
    program = _system_root().rstrip("\\") + "\\System32\\whoami.exe"
    try:
        out = subprocess.run(
            [program, "/USER", "/FO", "CSV", "/NH"],
            capture_output=True,
            text=True,
            errors="replace",
            timeout=COMMAND_MARGIN_SECONDS,
            check=False,
        ).stdout
    except (OSError, subprocess.SubprocessError):
        out = ""
    for row in csv.reader(out.splitlines()):
        if len(row) > 1 and row[-1].startswith("S-1-"):
            return row[-1].strip()
    domain, name = os.environ.get("USERDOMAIN"), os.environ.get("USERNAME", "")
    return f"{domain}\\{name}" if domain else name


class _Context(NamedTuple):
    spec: units.UnitSpec
    state_dir: Path
    store: Path


def _service_store(pinned: dict[str, str], state_dir: Path) -> Path:
    """The store a daemon started in `state_dir` with `pinned` resolves:
    the config's own rule, read from the state directory. The config is
    loaded without its first-run write (``create=False``), since `print`
    and `status` write nothing: an absent file is the defaults, with the
    organisation-managed file's pins over them, as the daemon reads it. A
    config that does not load raises `_ConfigUnreadable`."""
    from ..config import STORE_FILENAME, load_config

    named = pinned.get("BETTERMEMORY_DIR")
    if named:
        return Path(named).resolve() / STORE_FILENAME
    try:
        config = load_config(create=False)
    except (ValueError, OSError) as exc:
        raise _ConfigUnreadable(str(exc)) from exc
    return config.resolved_directory(cwd=state_dir) / STORE_FILENAME


def _context(supervisor: str) -> _Context:
    from .. import service_units as units
    from .._daemon_client import log_file_for, resolve_state_dir

    home = _home()
    try:
        cwd = Path.cwd()
    except OSError:
        cwd = home
    state_dir = resolve_state_dir().expanduser().resolve()
    pinned = units.pinned_environment(
        os.environ, state_dir=state_dir, cwd=cwd, home=home
    )
    store = _service_store(pinned, state_dir)
    executable = _interpreter()[0]
    task = None
    if supervisor == units.TASK_SCHEDULER:
        task = units.TaskInputs(
            user=_task_user(),
            launcher=_windowless(executable),
            store=store,
            system_root=_system_root(),
        )
    spec = units.build_spec(
        supervisor,
        executable=executable,
        env=os.environ,
        home=home,
        cwd=cwd,
        state_dir=state_dir,
        log_path=log_file_for(state_dir, store),
        task=task,
    )
    return _Context(spec=spec, state_dir=state_dir, store=store)


# ---------------------------------------------------------------------------
# Running the supervisor's commands
# ---------------------------------------------------------------------------


def _joined(argv: Sequence[str]) -> str:
    """`argv` as one line the platform's own command line reads back."""
    if _platform() == "win32":
        return subprocess.list2cmdline(argv)
    return shlex.join(argv)


def _run_steps(steps: list[units.Step]) -> list[dict[str, Any]]:
    """Run `steps` in order and report each; stop after a required one
    fails. A command that cannot be run at all (no launchctl or systemctl
    on PATH) reports returncode None. Output that does not decode (a path
    in another encoding in `launchctl print`) is replaced, not raised."""
    from .. import service_units as units

    results: list[dict[str, Any]] = []
    for step in steps:
        try:
            done = subprocess.run(
                list(step.argv),
                capture_output=True,
                text=True,
                errors="replace",
                timeout=units.STOP_TIMEOUT_SECONDS + COMMAND_MARGIN_SECONDS,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            code: int | None = None
            out, err = "", str(exc)
        else:
            code, out, err = done.returncode, done.stdout or "", done.stderr or ""
        results.append(
            {
                "command": _joined(step.argv),
                "returncode": code,
                "required": step.required,
                "stdout": out,
                "error": (err.strip() or out.strip())[:_ERROR_CHARS]
                if code != 0
                else "",
            }
        )
        if code != 0 and step.required:
            break
    return results


def _failed(results: list[dict[str, Any]]) -> dict[str, Any] | None:
    for result in results:
        if result["required"] and result["returncode"] != 0:
            return result
    return None


def _public(results: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """`results` for a report: the command, its status and its error,
    without a status command's full output."""
    return [
        {key: result[key] for key in ("command", "returncode", "error")}
        for result in results
    ]


def _hand_over(state_dir: Path, store: Path) -> dict[str, Any] | None:
    """Stop a running daemon of `store` before the unit is loaded, so the
    unit's daemon takes the store's lock at once instead of exiting 75
    and retrying. Only a daemon that proves it is the one its state file
    names (`_daemon_client.identify`) is asked; None when none runs. A
    port held by a listener that does not speak HTTP answers nothing to
    `identify`, so the install passes over it too."""
    from .._daemon_client import identify, read_state, remove_state, shutdown_daemon

    state = read_state(state_dir, store)
    if state is None:
        return None
    if not identify(state, timeout=1.0).ours:
        return None
    stopped = shutdown_daemon(state, state_dir=state_dir)
    if stopped:
        remove_state(state_dir, store, pid=int(state["pid"]))
    return {"pid": int(state["pid"]), "stopped": stopped}


def _served_by_task(ctx: _Context) -> tuple[Path, Path]:
    """The state directory and the store of the daemon the installed task
    starts, from its launch file: they need not be the ones this shell
    resolves. Without the file, those."""
    from .. import service_units as units

    try:
        launch = json.loads(units.launch_path(ctx.spec).read_text(encoding="utf-8"))
        return Path(launch["working_directory"]), Path(launch["store"])
    except (OSError, ValueError, KeyError, TypeError):
        return ctx.state_dir, ctx.store


def _registered(ctx: _Context) -> dict[str, Any]:
    """The query that asks the scheduler for the task: returncode 0 when
    it is registered, None when schtasks could not be run."""
    from .. import service_units as units

    return _run_steps(units.status_steps(ctx.spec, uid=_uid())[:1])[0]


def _await_end(ctx: _Context) -> None:
    """Wait until the scheduler has noticed that the task it was told to
    end has ended: a run asked for before that is one beside a running
    instance, which the task's policy ignores without an error."""
    from .. import service_units as units

    query = units.status_steps(ctx.spec, uid=_uid())[1:]
    deadline = time.monotonic() + TASK_END_SECONDS
    while time.monotonic() < deadline:
        row = _run_steps(query)[0]["stdout"]
        name = units.task_name(ctx.spec)
        if units.parse_task_row(row, name) != units.TASK_RUNNING:
            return
        time.sleep(0.2)


# ---------------------------------------------------------------------------
# The subcommands
# ---------------------------------------------------------------------------


def _emit(
    payload: dict[str, Any], *, json_out: bool, text: str, err: bool = False
) -> None:
    if json_out:
        sys.stdout.write(json.dumps(payload, indent=2, sort_keys=True) + "\n")
    elif text:
        stream = sys.stderr if err else sys.stdout
        stream.write(text if text.endswith("\n") else text + "\n")


def _describe(ctx: _Context) -> dict[str, Any]:
    from .. import service_units as units

    spec = ctx.spec
    described = {
        "supervisor": spec.supervisor,
        "unit_path": str(spec.path),
        "command": list(spec.command),
        "environment": dict(spec.environment),
        "working_directory": str(spec.working_directory),
        "store": str(ctx.store),
        "log_file": str(spec.log_path),
    }
    if spec.task is not None:
        described.update(
            task_name=units.task_name(spec),
            launch_file=str(units.launch_path(spec)),
            launcher=spec.task.launcher,
        )
    return described


def _unsupported(json_out: bool) -> int:
    from .. import service_units as units
    from .._daemon_client import resolve_state_dir

    command = units.daemon_command(_interpreter()[0])
    text = units.manual_instructions(command, state_dir=resolve_state_dir())
    payload = {
        "supported": False,
        "platform": _platform(),
        "command": list(command),
        "instructions": text,
    }
    _emit(payload, json_out=json_out, text=text)
    return EXIT_UNSUPPORTED


def _owner_only_log(path: Path) -> None:
    """Create the daemon's log owner-only before the supervisor first opens
    it, and tighten one that exists. The supervisor opens the log for
    appending, which keeps the mode a file already has; what mode it would
    create one with is the supervisor's own (launchd's and systemd's
    documentation do not say that the unit's umask applies to it)."""
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    os.close(fd)
    if sys.platform != "win32":
        os.chmod(path, 0o600)


def _install(ctx: _Context, *, load: bool, json_out: bool) -> int:
    from .. import service_units as units
    from .._fsutil import atomic_write_bytes, ensure_owner_only_dir
    from ..backup import bundle_refusal

    spec = ctx.spec
    payload: dict[str, Any] = {**_describe(ctx), "written": False, "loaded": False}
    # A store inside a backup bundle (`BETTERMEMORY_DIR` naming one): the
    # unit's daemon would refuse it at every start, and the supervisor
    # would start it again every `service_units.RESTART_SECONDS`. Refused
    # before the state directory, the log or the unit is written and
    # before any daemon is stopped, in the openers' words
    # (`backup.bundle_refusal`).
    refusal = bundle_refusal(ctx.store)
    if refusal is not None:
        payload["error"] = refusal
        _emit(
            payload,
            json_out=json_out,
            text=f"bettermemory service: {refusal}",
            err=True,
        )
        return 1
    _, prefix = _interpreter()
    if units.ephemeral_interpreter(prefix, os.environ):
        payload["error"] = (
            f"this bettermemory runs from a package manager's cache ({prefix}), "
            "which can be deleted under the unit. Install it to stay (`uv tool "
            "install bettermemory` or `pipx install bettermemory`) and run "
            "`bettermemory service install` from that install."
        )
        _emit(
            payload,
            json_out=json_out,
            text=f"bettermemory service: {payload['error']}",
            err=True,
        )
        return 1
    served = None
    if load and spec.task is not None and _registered(ctx)["returncode"] == 0:
        # Read before the launch file is replaced.
        served = _served_by_task(ctx)
    try:
        files = units.unit_files(spec)
        # The daemon's working directory and its log's directory: launchd
        # and systemd both fail the start when either is missing, and so
        # does the Task Scheduler.
        ensure_owner_only_dir(ctx.state_dir, parents=True)
        _owner_only_log(spec.log_path)
        spec.path.parent.mkdir(parents=True, exist_ok=True)
        for path, data in files:
            atomic_write_bytes(path, data)
    except (OSError, ValueError) as exc:
        payload["error"] = f"writing the unit failed: {exc}"
        _emit(
            payload,
            json_out=json_out,
            text=f"bettermemory service: {payload['error']}",
            err=True,
        )
        return 1
    payload["written"] = True
    lines = [
        f"bettermemory service: wrote {spec.path} ({spec.supervisor})",
        f"  runs   {_joined(spec.command)}",
        f"  store  {ctx.store}",
        f"  log    {spec.log_path}",
    ]
    if spec.task is not None:
        lines.append(f"  task   {units.task_name(spec)}")
        if spec.task.launcher == spec.command[0]:
            lines.append(
                f"  there is no pythonw.exe beside {spec.command[0]}: the task "
                "opens a console window"
            )
    steps = units.load_steps(spec, uid=_uid())
    if not load:
        payload["load_commands"] = [_joined(step.argv) for step in steps]
        lines.append("  not loaded (--no-load); load it with:")
        lines += [
            f"    {_joined(step.argv)}"
            + ("" if step.required else "   (fails harmlessly when not loaded)")
            for step in steps
        ]
    else:
        if served is not None and served != (ctx.state_dir, ctx.store):
            _hand_over(*served)
        handed = _hand_over(ctx.state_dir, ctx.store)
        payload["handed_over"] = handed
        if handed is not None:
            lines.append(
                f"  stopped the daemon serving the store outside the supervisor "
                f"(pid {handed['pid']})"
                if handed["stopped"]
                else f"  the daemon serving the store (pid {handed['pid']}) did not "
                "stop; the unit's daemon starts once it has"
            )
        if served is None:
            results = _run_steps(steps)
        else:
            results = _run_steps(steps[:1])
            _await_end(ctx)
            results += _run_steps(steps[1:])
        payload["commands"] = _public(results)
        failed = _failed(results)
        if failed is not None:
            payload["error"] = (
                f"`{failed['command']}` exited {failed['returncode']}: {failed['error']}"
            )
            lines.append(f"  loading failed: {payload['error']}")
            _emit(payload, json_out=json_out, text="\n".join(lines), err=True)
            return 1
        payload["loaded"] = True
        lines.append(f"  loaded ({results[-1]['command']})")
    if spec.supervisor == units.SYSTEMD:
        lines.append(
            "  a systemd user unit runs while you are logged in; "
            "`loginctl enable-linger` keeps it running without a session"
        )
    _emit(payload, json_out=json_out, text="\n".join(lines))
    return 0


def _unregister(ctx: _Context) -> list[dict[str, Any]]:
    """End and delete the scheduled task, its daemon asked to stop first.
    Nothing when no task is registered; a scheduler that cannot be asked
    is a failed step."""
    from .. import service_units as units

    asked = _registered(ctx)
    if asked["returncode"] is None:
        return [{**asked, "required": True}]
    if asked["returncode"] != 0:
        return []
    _hand_over(*_served_by_task(ctx))
    return _run_steps(units.unload_steps(ctx.spec, uid=_uid()))


def _uninstall(ctx: _Context, *, load: bool, json_out: bool) -> int:
    from .. import service_units as units

    spec = ctx.spec
    installed = spec.path.exists()
    payload: dict[str, Any] = {
        **_describe(ctx),
        "installed": installed,
        "removed": False,
        "commands": [],
    }
    lines: list[str] = []
    if load:
        if spec.task is None:
            results = _run_steps(units.unload_steps(spec, uid=_uid()))
        else:
            results = _unregister(ctx)
        payload["commands"] = _public(results)
        failed = _failed(results)
        if failed is not None:
            # The task would start the daemon at the next logon, whatever
            # became of the files, so they stay with it.
            payload["error"] = (
                f"`{failed['command']}` exited {failed['returncode']}: {failed['error']}"
            )
            text = f"bettermemory service: the task is not removed: {payload['error']}"
            _emit(payload, json_out=json_out, text=text, err=True)
            return 1
        unloaded = [r["command"] for r in results if r["returncode"] == 0]
        if unloaded:
            lines.append(f"bettermemory service: unloaded ({unloaded[0]})")
    if installed:
        try:
            if spec.task is not None:
                units.launch_path(spec).unlink(missing_ok=True)
            spec.path.unlink()
        except OSError as exc:
            payload["error"] = f"removing {spec.path} failed: {exc}"
            lines.append(f"bettermemory service: {payload['error']}")
            _emit(payload, json_out=json_out, text="\n".join(lines), err=True)
            return 1
        payload["removed"] = True
        lines.append(f"bettermemory service: removed {spec.path}")
    else:
        lines.append(f"bettermemory service: not installed (no unit at {spec.path})")
    if load:
        payload["commands"] += _public(_run_steps(units.after_removal_steps(spec)))
    _emit(payload, json_out=json_out, text="\n".join(lines))
    return 0


def _supervisor_view(spec: units.UnitSpec) -> dict[str, Any]:
    """What the supervisor says about the unit: loaded (None when it
    cannot be asked), active, and the details it gave."""
    from .. import service_units as units

    results = _run_steps(units.status_steps(spec, uid=_uid()))
    if any(result["returncode"] is None for result in results):
        return {"loaded": None, "active": None, "detail": {}}
    if spec.supervisor == units.LAUNCHD:
        printed = results[0]
        detail = (
            units.parse_launchctl_print(printed["stdout"])
            if printed["returncode"] == 0
            else {}
        )
        return {
            "loaded": printed["returncode"] == 0,
            "active": detail.get("state") == "running",
            "detail": detail,
        }
    if spec.supervisor == units.TASK_SCHEDULER:
        if results[0]["returncode"] != 0:
            return {"loaded": False, "active": False, "detail": {}}
        on = units.parse_task_xml(results[0]["stdout"])
        last = units.parse_task_row(results[1]["stdout"], units.task_name(spec))
        detail = {} if on is None else {"enabled": "yes" if on else "no"}
        if last is not None:
            named = {
                units.TASK_RUNNING: "running",
                units.TASK_NEVER_RAN: "never run",
            }
            detail["state"] = named.get(last, "not running")
            detail["last_result"] = str(last)
        return {
            # Registered and not known to be disabled.
            "loaded": on is not False,
            "active": None if last is None else last == units.TASK_RUNNING,
            "detail": detail,
        }
    enabled = results[0]["stdout"].strip()
    active = results[1]["stdout"].strip() if len(results) > 1 else ""
    return {
        "loaded": enabled == "enabled",
        "active": active == "active",
        "detail": {"enabled": enabled, "active": active},
    }


def _status(ctx: _Context, *, json_out: bool) -> int:
    from .. import service_units as units
    from .daemon_cmd import daemon_report

    spec = ctx.spec
    installed = spec.path.is_file()
    current: bool | None = None
    if installed:
        try:
            current = all(
                path.is_file() and path.read_bytes() == data
                for path, data in units.unit_files(spec)
            )
        except (OSError, ValueError):
            current = None
    view = _supervisor_view(spec)
    daemon = daemon_report(ctx.state_dir, ctx.store, tidy=False)
    if not installed:
        code = EXIT_NOT_INSTALLED
    elif view["loaded"]:
        code = 0
    else:
        code = EXIT_NOT_LOADED
    payload = {
        **_describe(ctx),
        "installed": installed,
        "current": current,
        "loaded": view["loaded"],
        "active": view["active"],
        "supervisor_detail": view["detail"],
        "daemon": daemon,
        "check": code,
    }
    state = "installed" if installed else "not installed"
    if current is False:
        state += ", differs from what `service install` would write now"
    loaded = {True: "yes", False: "no", None: "unknown"}[view["loaded"]]
    detail = ", ".join(f"{key} {value}" for key, value in view["detail"].items())
    lines = [
        f"bettermemory service: {spec.supervisor} unit {spec.path}: {state}",
        f"  loaded: {loaded}" + (f" ({detail})" if detail else ""),
        f"  {daemon['message']}",
    ]
    _emit(payload, json_out=json_out, text="\n".join(lines))
    return code


def _print(ctx: _Context, *, json_out: bool) -> int:
    from .. import service_units as units

    try:
        text = units.render(ctx.spec)
    except ValueError as exc:
        sys.stderr.write(f"bettermemory service: {exc}\n")
        return 1
    if json_out:
        payload = {**_describe(ctx), "unit": text}
        if ctx.spec.task is not None:
            payload["launch"] = units.render_launch(ctx.spec)
        _emit(payload, json_out=True, text="")
        return 0
    sys.stdout.write(text)
    if ctx.spec.task is not None:
        # stdout holds the unit, the XML alone.
        sys.stderr.write(
            f"The environment and the log are in {units.launch_path(ctx.spec)}, "
            "which `install` writes too; `service print --json` shows them.\n"
        )
    return 0


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    """Dispatch handler for ``bettermemory service ...``."""
    from .. import service_units as units

    command = getattr(args, "service_cmd", None)
    if command is None:
        sub_parser.print_help()
        raise SystemExit(2)
    json_out = bool(getattr(args, "json", False))
    supervisor = units.supervisor_for(_platform())
    if supervisor is None:
        raise SystemExit(_unsupported(json_out))
    try:
        ctx = _context(supervisor)
    except _ConfigUnreadable as exc:
        # The reason on stderr and 2, not a traceback whose exit 1 `status`
        # documents as "not installed".
        sys.stderr.write(
            f"bettermemory service {command}: error: the config does not load: {exc}\n"
        )
        raise SystemExit(EXIT_NO_CONFIG) from None
    load = not getattr(args, "no_load", False)
    if command == "install":
        raise SystemExit(_install(ctx, load=load, json_out=json_out))
    if command == "uninstall":
        raise SystemExit(_uninstall(ctx, load=load, json_out=json_out))
    if command == "status":
        raise SystemExit(_status(ctx, json_out=json_out))
    if command == "print":
        raise SystemExit(_print(ctx, json_out=json_out))
    sub_parser.error(f"unknown service subcommand: {command!r}")


__all__ = [
    "COMMAND_MARGIN_SECONDS",
    "EXIT_NOT_INSTALLED",
    "EXIT_NO_CONFIG",
    "EXIT_NOT_LOADED",
    "EXIT_UNSUPPORTED",
    "add_subparser",
    "run",
]
