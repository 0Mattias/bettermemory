"""Two new users of this machine, paired over a real ssh, from the wheels in dist/.

    sudo -E python3 tools/trial_ssh.py VERSION UV

Both install the release as a person does, one saves, both sync, each forgets
one memory, and no file of either home may hold the words afterwards.
"""

from __future__ import annotations

import json
import os
import platform
import pty
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

VERSION, UV = sys.argv[1], Path(sys.argv[2]).resolve()
MAC = platform.system() == "Darwin"
SHARED = Path("/opt/bmtrial2")
USERS = ("bmone", "bmtwo")
PORT = "2223"


def sh(*args: str, **more: object) -> str:
    done = subprocess.run(args, capture_output=True, text=True, **more)  # type: ignore[call-overload]
    if done.returncode:
        raise SystemExit(f"{args}: {done.returncode}\n{done.stdout}{done.stderr}")
    return str(done.stdout)


def home(user: str) -> Path:
    return Path("/Users" if MAC else "/home", user)


def words(user: str, *args: str) -> list[str]:
    here = str(home(user))
    kept = [
        f"{k}={os.environ[k]}"
        for k in ("HTTPS_PROXY", "SSL_CERT_FILE")
        if k in os.environ
    ]
    path = f"{here}/.local/bin:{SHARED}:/usr/bin:/bin:/usr/sbin:/sbin"
    return [
        *(
            "sudo",
            "-u",
            user,
            "env",
            "-i",
            f"HOME={here}",
            f"USER={user}",
            "TERM=xterm",
        ),
        *(f"PATH={path}", f"UV_FIND_LINKS={SHARED}/dist", *kept, *args),
    ]


def run(user: str, *args: str, given: str = "") -> str:
    print(f"\n$ [{user}] {' '.join(args)}"[:200], flush=True)
    said = sh(*words(user, *args), cwd=home(user), input=given, timeout=300)
    print(said.strip()[:1500], flush=True)
    return said


def terminal(user: str, *args: str) -> tuple[threading.Thread, dict[str, object]]:
    out: dict[str, object] = {"said": b""}
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(home(user))
        os.execvp("sudo", words(user, *args))

    def talk() -> None:
        asked = 0
        while True:
            try:
                read = os.read(fd, 4096)
            except OSError:
                break
            if not read:
                break
            out["said"] = bytes(out["said"]) + read  # type: ignore[arg-type]
            if bytes(out["said"]).count(b"Type yes: ") > asked:  # type: ignore[arg-type]
                asked += 1
                os.write(fd, b"yes\n")
        out["status"] = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])

    thread = threading.Thread(target=talk)
    thread.start()
    return thread, out


CLIENT = """
import json, subprocess, sys
p = subprocess.Popen(["bettermemory"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
n = 0
def ask(m, a):
    global n
    n += 1
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": n, "method": m, "params": a}) + "\\n")
    p.stdin.flush()
    for line in p.stdout:
        d = json.loads(line)
        if d.get("id") == n:
            return d["result"]
ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\\n')
for name, args in json.load(sys.stdin):
    r = ask("tools/call", {"name": name, "arguments": args})
    assert not r.get("isError"), r
    print(json.dumps([c["text"] for c in r["content"]]))
"""


def tools(user: str, *calls: tuple[str, dict[str, object]]) -> list[str]:
    said = run(user, "python3", str(SHARED / "client.py"), given=json.dumps(calls))
    return ["\n".join(json.loads(line)) for line in said.splitlines()]


def save(user: str, content: str) -> str:
    scores = {"unsafe": 0, "secret": 0, "standing": 0}
    call = ("memory_write", {"content": content, "scopes": ["tools"], "review": scores})
    return str(json.loads(tools(user, call)[0])["id"])


def holding(word: str) -> list[str]:
    found = []
    for user in USERS:
        for path in home(user).rglob("*"):
            if ".cache" in path.parts or not path.is_file() or path.is_symlink():
                continue
            if word.encode() in path.read_bytes():
                found.append(str(path))
    return found


def set_up() -> None:
    (SHARED / "dist").mkdir(parents=True, exist_ok=True)
    for wheel in Path("dist").iterdir():
        shutil.copy(wheel, SHARED / "dist")
    shutil.copy(UV, SHARED / "uv")
    (SHARED / "client.py").write_text(CLIENT, encoding="utf-8")
    sh("chmod", "-R", "a+rX", str(SHARED))
    for user in USERS:
        if MAC:
            sh("sysadminctl", "-addUser", user, "-password", os.urandom(12).hex())
            sh("createhomedir", "-c", "-u", user)
        else:
            sh("useradd", "-m", "-s", "/bin/bash", "-p", "*", user)
        run(user, "mkdir", "-p", "-m", "700", ".ssh")
        run(
            user, "ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", ".ssh/id_ed25519"
        )
        # GitHub's machines give new files in /home wider rights than ssh takes.
        run(user, "chmod", "600", ".ssh/id_ed25519")
    Path("/run/sshd").mkdir(parents=True, exist_ok=True) if not MAC else None
    sh("ssh-keygen", "-A")
    config = SHARED / "sshd_config"
    config.write_text(
        f"Port {PORT}\nListenAddress 127.0.0.1\nPasswordAuthentication no\n"
        f"UsePAM no\nPidFile {SHARED}/sshd.pid\n",
        encoding="utf-8",
    )
    sh("/usr/sbin/sshd", "-f", str(config))
    time.sleep(1)
    keys = sh("ssh-keyscan", "-p", PORT, "127.0.0.1")
    for user, other in (USERS, USERS[::-1]):
        key = run(other, "cat", ".ssh/id_ed25519.pub")
        host = f"Host {other}\n  HostName 127.0.0.1\n  Port {PORT}\n  User {other}\n"
        for name, text in (
            ("authorized_keys", key),
            ("config", host),
            ("known_hosts", keys),
        ):
            run(user, "sh", "-c", f"umask 077; cat > .ssh/{name}", given=text)
    run(USERS[0], "ssh", USERS[1], "true")


def main() -> None:
    one, two = USERS
    set_up()
    for user in USERS:
        run(
            user,
            "uv",
            "tool",
            "install",
            "--python",
            "3.13",
            f"bettermemory=={VERSION}",
        )
        run(user, "bettermemory", "doctor")
    first = save(one, "The zanzibarite kettle is in the hall.")
    second = save(two, "The heliotrope ladder is in the shed.")
    joins, joined = terminal(two, "bettermemory", "device", "join")
    time.sleep(4)
    adds, added = terminal(one, "bettermemory", "device", "add", two, two, "--as", one)
    adds.join(120)
    joins.join(30)
    for out in (joined, added):
        print(bytes(out["said"]).decode())  # type: ignore[arg-type]
        assert out.get("status") == 0, out
    run(one, "bettermemory", "sync", "now", two)
    assert first in tools(two, ("memory_search", {"query": "zanzibarite kettle"}))[0]
    assert second in tools(one, ("memory_search", {"query": "heliotrope ladder"}))[0]
    tools(two, ("memory_remove", {"id": first}))
    tools(one, ("memory_remove", {"id": second}))
    run(two, "bettermemory", "sync", "now", one)
    for user in USERS:
        run(user, "bettermemory", "device", "list")
        assert "log verify: ok" in run(user, "bettermemory", "log", "verify")
        run(user, "bettermemory", "down")
    for word in ("zanzibarite", "heliotrope"):
        assert not holding(word), holding(word)
    print("\ntrial over ssh: ok")


if __name__ == "__main__":
    main()
