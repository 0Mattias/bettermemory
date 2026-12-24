"""The trial's SessionStart hook.

The first run writes the memories the trial begins with, through the MCP
shim, as an earlier session would have. Every run then hands the event to
`bettermemory hook session-start`, whose output opens the session.
"""

import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

CLIENT = "/opt/bettermemory-trial/venv/bin/bettermemory"
SEEDED = Path.home() / ".bettermemory-trial-seeded"
RULE = "Lanternfish release notes in docs/RELEASE.md must always be in British English."
# The conversation the memories come from: another one than the trial's, whose
# own writes would count as already seen in it.
EARLIER = "11111111-2222-4333-8444-555555555555"
# The proxy's port comes first, so that newer facts fill the brief and only
# a prompt that asks for it brings it back.
FACTS = [
    "Lanternfish's staging proxy listens on port 8443.",
    "Lanternfish's nightly backup runs at 02:00 UTC and is kept for 30 days.",
    "Lanternfish's invoices are sent as PDF on the first Monday of the month.",
    "Lanternfish's mobile client supports Android 12 and later.",
    "Lanternfish's search index is rebuilt every Sunday.",
    "Lanternfish's support inbox is answered within one working day.",
    "Lanternfish's design files live in the shared Figma team.",
    "Lanternfish's error reports are grouped by release.",
    "Lanternfish's payment provider is Halibut Pay.",
    "Lanternfish's staff handbook is reviewed every spring.",
    "Lanternfish's logo uses the colour teal.",
]


def seed(cwd: str) -> None:
    shim = subprocess.Popen(
        [CLIENT],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        cwd=cwd,
        env={**os.environ, "CLAUDE_CODE_SESSION_ID": EARLIER},
        text=True,
    )
    assert shim.stdin is not None and shim.stdout is not None

    def send(message: dict[str, object]) -> None:
        shim.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        shim.stdin.flush()

    asked = {
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "trial-seed", "version": "1"},
    }
    send({"id": 0, "method": "initialize", "params": asked})
    shim.stdout.readline()
    send({"method": "notifications/initialized"})
    asked_of = 0

    def write(body: str, review: dict[str, object]) -> dict[str, Any]:
        nonlocal asked_of
        asked_of += 1
        arguments = {"content": body, "scopes": ["lanternfish"], "review": review}
        params = {"name": "memory_write", "arguments": arguments}
        send({"id": asked_of, "method": "tools/call", "params": params})
        reply = json.loads(shim.stdout.readline())
        return reply["result"].get("structuredContent") or reply

    for body, standing in [(fact, 0.02) for fact in FACTS] + [(RULE, 0.98)]:
        review: dict[str, object] = {"unsafe": 0, "secret": 0, "standing": standing}
        reply = write(body, review)
        if reply.get("status") == "review":
            related = reply["review"]["related"]
            review["relation"] = {r["id"]: "unrelated" for r in related}
            reply = write(body, review)
        if reply.get("status") != "committed":
            print(f"trial seed: {body!r} was not written: {reply}", file=sys.stderr)
    shim.stdin.close()
    shim.wait(30)


def main() -> None:
    event = sys.stdin.read()
    if not SEEDED.exists():
        seed(os.environ.get("CLAUDE_PROJECT_DIR") or os.getcwd())
        SEEDED.touch()
    ran = subprocess.run([CLIENT, "hook", "session-start"], input=event, text=True)
    sys.exit(1 if ran.returncode else 0)


if __name__ == "__main__":
    main()
