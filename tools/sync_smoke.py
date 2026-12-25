"""Two devices on one machine, through the installed `bettermemory`.

    python3 tools/sync_smoke.py [PROGRAM]

Pairs the two, syncs them, forgets a memory and syncs again. Every step runs
with each home's Python daemon up, which is how people will have it. A program
in the place of ssh runs the other end, so no ssh server is needed.
"""

from __future__ import annotations

import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

PROGRAM = shutil.which(sys.argv[1] if len(sys.argv) > 1 else "bettermemory") or ""


def env(home: Path) -> dict[str, str]:
    kept = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("CLAUDE", "XDG_", "BETTERMEMORY", "VIRTUAL_ENV"))
    }
    return kept | {"HOME": str(home), "PATH": f"{home}/bin:{kept['PATH']}"}


def run(home: Path, *args: str) -> str:
    done = subprocess.run(
        [PROGRAM, *args],
        env=env(home),
        cwd=home,
        capture_output=True,
        text=True,
        timeout=120,
    )
    if done.returncode:
        raise SystemExit(f"{args}: exit {done.returncode}\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


class Mcp:
    def __init__(self, home: Path) -> None:
        self.process = subprocess.Popen(
            [PROGRAM],
            env=env(home),
            cwd=home,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        self.id = 0
        self.ask(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "smoke", "version": "1"},
            },
        )
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def send(self, message: dict[str, object]) -> None:
        assert self.process.stdin
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def ask(self, method: str, params: dict[str, object]) -> dict[str, object]:
        self.id += 1
        self.send({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})
        assert self.process.stdout
        for line in self.process.stdout:
            answer = json.loads(line)
            if answer.get("id") == self.id:
                return dict(answer["result"])
        raise SystemExit("the server ended")

    def tool(self, name: str, **arguments: object) -> str:
        result = self.ask("tools/call", {"name": name, "arguments": arguments})
        text = "\n".join(c.get("text", "") for c in result["content"])  # type: ignore[attr-defined]
        if result.get("isError"):
            raise SystemExit(f"{name}: {text}")
        return text

    def write(self, content: str) -> str:
        call: dict[str, object] = {
            "content": content,
            "scopes": ["smoke"],
            "user_requested": True,
        }
        answer = json.loads(self.tool("memory_write", **call))
        if answer.get("status") == "review":
            call["review"] = {
                "review_id": answer["review"]["review_id"],
                "relation": {r["id"]: "unrelated" for r in answer["review"]["related"]},
                "unsafe": 0,
                "secret": 0,
                "standing": 0,
            }
            answer = json.loads(self.tool("memory_write", **call))
        return str(answer["id"])


def ssh_to(home: Path, other: Path) -> None:
    """A program in the place of ssh, which runs the other home's end."""
    folder = home / "bin"
    folder.mkdir()
    script = folder / "ssh"
    script.write_text(
        f"#!/bin/sh\ncd '{other}' && HOME='{other}' exec '{PROGRAM}' sync answer\n",
        encoding="utf-8",
    )
    script.chmod(0o755)


class Terminal(threading.Thread):
    """A command on a terminal of its own, each question answered yes."""

    def __init__(self, home: Path, *args: str) -> None:
        super().__init__(daemon=True)
        self.args, self.said, self.status = args, b"", -1
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(home)
            os.execve(PROGRAM, [PROGRAM, *args], env(home))
        self.start()

    def run(self) -> None:
        asked = 0
        while True:
            try:
                read = os.read(self.fd, 4096)
            except OSError:
                break
            if not read:
                break
            self.said += read
            if self.said.count(b"Type yes: ") > asked:
                asked += 1
                os.write(self.fd, b"yes\n")
        self.status = os.waitstatus_to_exitcode(os.waitpid(self.pid, 0)[1])

    def waits_for(self, words: bytes) -> None:
        until = time.monotonic() + 60
        while words not in self.said:
            if time.monotonic() > until:
                raise SystemExit(f"{self.args}: {self.said.decode()}")
            time.sleep(0.05)

    def done(self) -> None:
        self.join(60)
        if self.status:
            raise SystemExit(f"{self.args}: {self.said.decode()}")


def main() -> None:
    with tempfile.TemporaryDirectory() as folder:
        homes = [Path(folder, name) for name in ("laptop", "board")]
        for home in homes:
            home.mkdir()
            run(home, "up")
        try:
            laptop, board = (Mcp(home) for home in homes)
            one = laptop.write("The kettle is in the hall.")
            two = board.write("The ladder is in the shed.")
            ssh_to(homes[0], homes[1])
            ssh_to(homes[1], homes[0])
            joins = Terminal(homes[1], "device", "join")
            joins.waits_for(b"Ctrl-C stops this")
            adds = Terminal(
                homes[0], "device", "add", "board", "board", "--as", "laptop"
            )
            adds.done()
            joins.done()
            run(homes[0], "sync", "now", "board")
            assert one in board.tool("memory_search", query="kettle")
            assert two in laptop.tool("memory_search", query="ladder")
            # What a user does every day has to work in a paired store too.
            laptop.tool("memory_remove", id=one)
            run(homes[0], "sync", "now", "board")
            assert one not in board.tool("memory_search", query="kettle")
            for home in homes:
                assert "log verify: ok" in run(home, "log", "verify")
        finally:
            for home in homes:
                run(home, "down")
    print("sync: ok")


if __name__ == "__main__":
    main()
