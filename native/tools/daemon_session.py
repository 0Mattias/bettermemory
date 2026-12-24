"""One session through the native daemon as Claude Code runs it: the
reference's stdio shim and hook client, the daemon native.

Run from the repository root with the project's Python, after a build of
the daemon (``cargo build -p bettermemory-serve`` in ``native``)::

    .venv/bin/python native/tools/daemon_session.py \\
        native/target/debug/bettermemory-daemon

It makes a home and a git folder of its own, starts the daemon there on
the port given (``--port``, one the machine's own daemon does not hold),
and prints each hook's output and stderr and each tool's reply: a session
start on an empty store, two writes and a search, a second session's
start, a prompt, a write its rule line bears on, a web fetch and the end
of a turn. The last lines are what the daemon logged. A hook body the
build does not hold says so on stderr. Nothing outside the home is read
or written, and the daemon is stopped at the end.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

FIRST = "11111111-2222-4333-8444-555555555555"
SECOND = "22222222-2222-4333-8444-555555555555"
SCORES = {"unsafe": 0, "secret": 0, "standing": 0}
QUESTION = "Which port does the Lanternfish staging proxy listen on?"
CLIENT = str(Path(sys.executable).parent / "bettermemory")


class Session:
    def __init__(self, root: Path) -> None:
        self.work = root / "work"
        self.transcript = root / "transcript.jsonl"
        self.transcript.touch()
        dropped = ("GIT", "CLAUDE", "BETTERMEMORY", "XDG_")
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(dropped)}
        self.env["HOME"] = str(root / "home")

    def hook(self, name: str, session: str, **event: Any) -> None:
        given = {
            "session_id": session,
            "transcript_path": str(self.transcript),
            "cwd": str(self.work),
            **event,
        }
        ran = subprocess.run(
            [CLIENT, "hook", name],
            input=json.dumps(given),
            cwd=self.work,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        print(f"## hook {name}: {ran.returncode}")
        for label, text in (("out", ran.stdout), ("err", ran.stderr)):
            if text.strip():
                print(f"   {label}: {text.strip()}")

    def tools(self, calls: list[tuple[str, dict[str, Any]]]) -> None:
        shim = subprocess.Popen(
            [CLIENT],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            cwd=self.work,
            env=self.env,
            text=True,
        )
        assert shim.stdin is not None and shim.stdout is not None

        def send(message: dict[str, Any]) -> None:
            assert shim.stdin is not None
            shim.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
            shim.stdin.flush()

        client = {"name": "daemon-session", "version": "0"}
        asked = {"protocolVersion": "2025-06-18", "capabilities": {}}
        send(
            {"id": 0, "method": "initialize", "params": asked | {"clientInfo": client}}
        )
        shim.stdout.readline()
        send({"method": "notifications/initialized"})
        for n, (name, arguments) in enumerate(calls, 1):
            params = {"name": name, "arguments": arguments}
            send({"id": n, "method": "tools/call", "params": params})
            print(f"## {name}\n   {shim.stdout.readline().strip()}")
        shim.stdin.close()
        shim.wait(30)

    def said(self, role: str, text: str) -> None:
        content: Any = text if role == "user" else [{"type": "text", "text": text}]
        n = len(self.transcript.read_text().splitlines())
        line = {
            "type": role,
            "uuid": f"u{n}",
            "parentUuid": f"u{n - 1}" if n else None,
            "sessionId": SECOND,
            "cwd": str(self.work),
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()),
            "message": {"role": role, "content": content},
        }
        with self.transcript.open("a") as out:
            out.write(json.dumps(line) + "\n")

    def run(self) -> None:
        start = {"hook_event_name": "SessionStart", "source": "startup"}
        self.hook("session-start", FIRST, **start)
        proxy = "Lanternfish's staging proxy listens on port 8443."
        rule = "Release notes in docs/RELEASE.md must always be in British English."
        scopes = ["lanternfish"]
        self.tools(
            [
                (
                    "memory_write",
                    {"content": proxy, "scopes": scopes, "review": SCORES},
                ),
                (
                    "memory_write",
                    {
                        "content": rule,
                        "scopes": scopes,
                        "review": {**SCORES, "standing": 0.98},
                    },
                ),
                ("memory_search", {"query": "staging proxy port"}),
            ]
        )
        self.hook("session-start", SECOND, **start)
        self.said("user", QUESTION)
        self.hook("prompt", SECOND, hook_event_name="UserPromptSubmit", prompt=QUESTION)
        target = {"file_path": f"{self.work}/docs/RELEASE.md", "content": "Colors."}
        tool: dict[str, Any] = {"hook_event_name": "PreToolUse", "tool_name": "Write"}
        self.hook("pre-tool", SECOND, **tool, tool_input=target)
        tool["tool_name"] = "WebFetch"
        fetched = {"url": "https://example.invalid/"}
        self.hook("pre-tool", SECOND, **tool, tool_input=fetched)
        self.said("assistant", "It listens on port 8443.")
        self.hook("stop", SECOND, hook_event_name="Stop", stop_hook_active=False)


def main() -> None:
    asked = argparse.ArgumentParser(description=(__doc__ or "").split("\n\n")[0])
    asked.add_argument("daemon", type=Path)
    asked.add_argument("--port", type=int, default=17397)
    given = asked.parse_args()
    with tempfile.TemporaryDirectory(prefix="bm-session-") as raw:
        root = Path(raw).resolve()
        (root / "home").mkdir()
        (root / "work").mkdir()
        session = Session(root)
        subprocess.run(
            ["git", "init", "-q"], cwd=session.work, env=session.env, check=True
        )
        log = root / "daemon.log"
        with log.open("w") as out:
            daemon = subprocess.Popen(
                [str(given.daemon.resolve()), "--port", str(given.port)],
                env=session.env,
                stdin=subprocess.DEVNULL,
                stdout=out,
                stderr=out,
                start_new_session=True,
            )
        try:
            deadline = time.monotonic() + 30
            while " on 127.0.0.1:" not in log.read_text():
                if daemon.poll() is not None or time.monotonic() > deadline:
                    raise SystemExit(f"the daemon did not start:\n{log.read_text()}")
                time.sleep(0.1)
            session.run()
        finally:
            daemon.terminate()
            daemon.wait(30)
            print("## the daemon logged\n" + log.read_text())


if __name__ == "__main__":
    main()
