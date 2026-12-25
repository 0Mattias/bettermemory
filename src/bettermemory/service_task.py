"""The process a Windows scheduled task runs (`service_units.render_task`):
it starts the daemon and starts it again after a crash.

``pythonw -m bettermemory.service_task LAUNCH.json`` reads the launch file
`service install` wrote (`service_units.render_launch`) and runs the
daemon's own command with what the Task Scheduler has no place for: the
pinned environment, the working directory, and the daemon log as stdout
and stderr. It then does what launchd and systemd do for the other units:
an exit 0 is final, any other exit is followed by a new start
`restart_seconds` later. The scheduler would do neither: it takes a
program that ended for a task that completed, whatever its status.

This process has no console and no stdout (pythonw), so what it has to
say goes to the daemon log. The daemon runs under the console interpreter
with a console that has no window (CREATE_NO_WINDOW): the git it starts
shares that console, where a git started by a process without one opens a
window of its own.

It imports the standard library only: it lives as long as the daemon
does, and has nothing to do meanwhile.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

#: The daemon's exit statuses that end the task. 0: it was asked to stop.
#: SIGTERM's number: `bettermemory down` ended one that did not answer,
#: which on Windows is TerminateProcess with the signal as the status.
STOPPED = frozenset({0, int(signal.SIGTERM)})
#: The daemon's own line in the log says that another serves the store
#: (`_daemon_client.DAEMON_HELD_STATUS`, pinned equal by the tests).
HELD = 75


def _note(log: str, text: str) -> None:
    """One line in the daemon log, in the daemon's own format."""
    stamp = time.strftime("%Y-%m-%d %H:%M:%S")
    try:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(f"{stamp},000 [WARNING] bettermemory.service: {text}\n")
    except OSError:
        pass


def _job_limits() -> Any:
    """A JOBOBJECT_EXTENDED_LIMIT_INFORMATION that says only
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE."""
    import ctypes

    size, dword = ctypes.c_size_t, ctypes.c_uint32

    class Basic(ctypes.Structure):
        _fields_ = [
            ("PerProcessUserTimeLimit", ctypes.c_int64),
            ("PerJobUserTimeLimit", ctypes.c_int64),
            ("LimitFlags", dword),
            ("MinimumWorkingSetSize", size),
            ("MaximumWorkingSetSize", size),
            ("ActiveProcessLimit", dword),
            ("Affinity", size),
            ("PriorityClass", dword),
            ("SchedulingClass", dword),
        ]

    class Extended(ctypes.Structure):
        _fields_ = [
            ("Basic", Basic),
            ("IoInfo", ctypes.c_uint64 * 6),
            ("ProcessMemoryLimit", size),
            ("JobMemoryLimit", size),
            ("PeakProcessMemoryUsed", size),
            ("PeakJobMemoryUsed", size),
        ]

    limits = Extended()
    limits.Basic.LimitFlags = 0x2000
    return limits


def _end_with_this_process() -> None:
    """Have Windows end the daemon when this process ends, so that ending
    the task ends both: this process enters a job of its own, which its
    children are born into and which closes with its one handle, held here
    until the exit. Where that is refused the daemon outlives the task,
    as one a hook started would."""
    if sys.platform != "win32":
        return
    import ctypes

    kernel32 = ctypes.WinDLL("kernel32")
    handle = ctypes.c_void_p
    kernel32.CreateJobObjectW.restype = handle
    kernel32.CreateJobObjectW.argtypes = [handle, ctypes.c_wchar_p]
    kernel32.SetInformationJobObject.argtypes = [
        handle,
        ctypes.c_int,
        handle,
        ctypes.c_uint32,
    ]
    kernel32.GetCurrentProcess.restype = handle
    kernel32.AssignProcessToJobObject.argtypes = [handle, handle]
    job = kernel32.CreateJobObjectW(None, None)
    limits = _job_limits()
    # 9 is JobObjectExtendedLimitInformation.
    if job and kernel32.SetInformationJobObject(
        job, 9, ctypes.byref(limits), ctypes.sizeof(limits)
    ):
        kernel32.AssignProcessToJobObject(job, kernel32.GetCurrentProcess())


def _run_daemon(launch: dict[str, Any]) -> int:
    """Start the daemon, wait for it to end and return its status."""
    kwargs: dict[str, Any] = {}
    if sys.platform == "win32":
        kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW
    with open(launch["log"], "ab") as log:
        child = subprocess.Popen(
            launch["command"],
            env={**os.environ, **launch["environment"]},
            cwd=launch["working_directory"],
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
            **kwargs,
        )
    return child.wait()


def supervise(launch: dict[str, Any]) -> int:
    """Run the daemon until it is asked to stop."""
    wait = float(launch["restart_seconds"])
    while True:
        try:
            status = _run_daemon(launch)
        except OSError as exc:
            _note(
                launch["log"],
                f"the daemon could not be started: {exc}; again in {wait:g} s",
            )
        else:
            if status in STOPPED:
                return 0
            if status != HELD:
                _note(
                    launch["log"],
                    f"the daemon exited with status {status}; again in {wait:g} s",
                )
        time.sleep(wait)


def main(argv: list[str]) -> int:
    """The task's program. Status 1, the task's last result, when the
    launch file cannot be read: removed under a task that is still
    registered (`service uninstall --no-load`)."""
    try:
        [path] = argv
        launch = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return 1
    _end_with_this_process()
    return supervise(launch)


__all__ = ["HELD", "STOPPED", "main", "supervise"]


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
