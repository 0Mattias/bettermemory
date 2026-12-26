"""Two computers on one: two new users of this machine, paired over its real ssh
server with the wheels in a folder, as docs/sync.md has a person do it.

    python3 tools/two_computers.py WHEELS VERSION --make-users-and-change-sshd

It adds two users, writes the ssh server's settings anew and starts it, so it is
for a machine that is thrown away (.github/workflows/two-computers.yml). It
needs `ssh`, an ssh server, `uv` and administrator's rights. Each user installs
the release and saves a memory. They pair, sync both ways, and each forgets the
other's memory. No file of either may hold its words afterwards.

Whatever a user does, they do over ssh: that is a shell with nothing set, which
is also what a device finds that calls.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import secrets
import shutil
import subprocess
import threading
import time
from pathlib import Path

WINDOWS = os.name == "nt"
MAC = platform.system() == "Darwin"
ALPINE = Path("/etc/alpine-release").is_file()
ONE, TWO = USERS = ("bmone", "bmtwo")
PORT = "2223"
SHARED = Path("C:/bettermemory-trial" if WINDOWS else "/opt/bettermemory-trial")
SSHD = Path("C:/ProgramData/ssh") if WINDOWS else SHARED
KEYS = SSHD / "trial-keys"
EXE = ".exe" if WINDOWS else ""
HOMES = Path("C:/Users" if WINDOWS else "/Users" if MAC else "/home")
#: What a user types. On Windows the shell knows it once `uv tool
#: update-shell` has run, as the docs say.
COMMAND = "bettermemory" if WINDOWS else "~/.local/bin/bettermemory"
PYTHON = (
    r"%APPDATA%\uv\tools\bettermemory\Scripts\python.exe"
    if WINDOWS
    else "~/.local/share/uv/tools/bettermemory/bin/python"
)

CLIENT = """
import json, subprocess, sys
p = subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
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
p.stdin.close()
p.wait(60)
"""


def sh(*args: str, given: str | None = None, ok: bool = True) -> str:
    done = subprocess.run(
        args,
        input=given,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    if ok and done.returncode:
        raise SystemExit(f"{args}: {done.returncode}\n{done.stdout}{done.stderr}")
    return done.stdout


def ssh(user: str, *options: str) -> list[str]:
    return ["ssh", "-F", str(SHARED / "config"), *options, user]


def run(user: str, line: str, *, given: str = "", status: int = 0) -> str:
    print(f"\n[{user}] {line}"[:300], flush=True)
    done = subprocess.run(
        [*ssh(user), line],
        input=given,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    said = f"{done.stdout.strip()}\n{done.stderr.strip()}".strip()
    print(said[:3000], flush=True)
    if done.returncode != status:
        raise SystemExit(f"[{user}] {line}: ended with {done.returncode}")
    return done.stdout


class Terminal(threading.Thread):
    """A command on a terminal of its own that is answered yes."""

    def __init__(self, user: str, line: str) -> None:
        super().__init__(daemon=True)
        print(f"\n[{user}, on a terminal] {line}", flush=True)
        self.line, self.said = line, ""
        self.process = subprocess.Popen(
            [*ssh(user, "-tt"), line],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        self.start()

    def run(self) -> None:
        assert self.process.stdout and self.process.stdin
        asked, raw = 0, b""
        while read := os.read(self.process.stdout.fileno(), 4096):
            raw += read
            # Without what moves the cursor and colors the text.
            text = raw.decode("utf-8", "replace")
            text = re.sub(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)", "", text)
            text = re.sub(r"\x1b\[\d*C", " ", text)
            text = re.sub(r"\x1b\[[0-?]*[ -/]*[@-~]", "\n", text)
            self.said = text.replace("\r", "")
            if self.said.count("Type yes:") > asked:
                asked += 1
                time.sleep(0.5)
                self.process.stdin.write(b"yes\r" if WINDOWS else b"yes\n")
                self.process.stdin.flush()

    def waits_for(self, words: str) -> None:
        until = time.monotonic() + 90
        while words not in self.said:
            if time.monotonic() > until or self.process.poll() is not None:
                raise SystemExit(f"{self.line}: no {words!r} in\n{self.said}")
            time.sleep(0.1)

    def done(self) -> str:
        self.join(180)
        print(f"--- {self.line}\n{self.said}\n---", flush=True)
        if self.is_alive() or self.process.wait(30):
            raise SystemExit(f"{self.line}: did not end well")
        return self.said


def six_words(said: str) -> str:
    found = re.search(r"six\s+words:\s+((?:[a-z]+\s+){5}[a-z]+)\s", said)
    assert found, said
    return " ".join(found[1].split())


def tools(user: str, *calls: tuple[str, dict[str, object]]) -> list[str]:
    client = SHARED / "client.py"
    said = run(user, f"{PYTHON} {client} {COMMAND}", given=json.dumps(calls))
    return ["\n".join(json.loads(line)) for line in said.splitlines()]


def save(user: str, content: str) -> str:
    scores = {"unsafe": 0, "secret": 0, "standing": 0}
    call = {"content": content, "scopes": ["tools"], "review": scores}
    return str(json.loads(tools(user, ("memory_write", call))[0])["id"])


def finds(user: str, words: str) -> str:
    return tools(user, ("memory_search", {"query": words}))[0]


def holding(word: str) -> list[str]:
    found = []
    for user in USERS:
        for folder, inside, files in os.walk(HOMES / user):
            inside[:] = [d for d in inside if d not in {".cache", "cache", "python"}]
            for name in files:
                path = Path(folder, name)
                try:
                    if not path.is_symlink() and word.encode() in path.read_bytes():
                        found.append(str(path))
                except OSError:
                    # What Windows itself holds open of a user's settings.
                    continue
    return found


def add_user(user: str) -> None:
    # `net user` asks about one of more than 14 characters.
    word = secrets.token_hex(5) + "aA1!"
    if WINDOWS:
        sh("net", "user", user, word, "/add")
    elif MAC:
        sh("sysadminctl", "-addUser", user, "-password", word)
        sh("createhomedir", "-c", "-u", user)
        # macOS asks this of who comes in by ssh, where the group is there.
        group = "com.apple.access_ssh"
        sh("dseditgroup", "-o", "edit", "-a", user, "-t", "user", group, ok=False)
    elif ALPINE:
        sh("adduser", "-D", user)
        sh("chpasswd", given=f"{user}:{word}\n")
    else:
        sh("useradd", "-m", "-s", "/bin/bash", "-p", "*", user)


def start_sshd() -> None:
    # Where the machine is behind a proxy, so are its users.
    proxy = {k: v for k in ("HTTPS_PROXY", "SSL_CERT_FILE") if (v := os.environ.get(k))}
    if "SSL_CERT_FILE" in proxy:
        shutil.copy(proxy["SSL_CERT_FILE"], SHARED / "ca.pem")
        (SHARED / "ca.pem").chmod(0o644)
        proxy["SSL_CERT_FILE"] = str(SHARED / "ca.pem")
    told = " ".join(f"{name}={value}" for name, value in proxy.items())
    config = (
        f"Port {PORT}\nListenAddress 127.0.0.1\nPasswordAuthentication no\n"
        "AuthorizedKeysFile .ssh/authorized_keys "
        f"{KEYS.as_posix()}/%u\n" + (f"SetEnv {told}\n" if told else "")
    )
    if WINDOWS:
        (SSHD / "sshd_config").write_text(config, encoding="utf-8")
        plain_path()
        restart_sshd()
        return
    if not MAC:
        Path("/run/sshd").mkdir(parents=True, exist_ok=True)
    sh("ssh-keygen", "-A")
    if not ALPINE:
        config += "UsePAM no\n"
    (SHARED / "sshd_config").write_text(
        f"{config}PidFile {SHARED}/sshd.pid\n", encoding="utf-8"
    )
    sh("/usr/sbin/sshd", "-f", str(SHARED / "sshd_config"))
    time.sleep(1)


def plain_path(*more: str) -> None:
    """Have the server know the programs of Windows and no others. The machines
    of GitHub have Git's `sh` on the PATH, which a person's seldom has."""
    root = r"C:\Windows"
    system = rf"{root}\System32"
    known = [system, root, rf"{system}\WindowsPowerShell\v1.0", rf"{system}\OpenSSH"]
    key = r"HKLM\SYSTEM\CurrentControlSet\Services\sshd"
    path = "PATH=" + ";".join([*known, *more])
    sh("reg", "add", key, "/v", "Environment", "/t", "REG_MULTI_SZ", "/d", path, "/f")


def restart_sshd() -> None:
    sh("net", "stop", "sshd", ok=False)
    sh("net", "start", "sshd")
    time.sleep(1)


def set_up(wheels: Path, uv: Path) -> None:
    shutil.copytree(wheels, SHARED / "dist")
    shutil.copy(uv, SHARED / f"uv{EXE}")
    (SHARED / "client.py").write_text(CLIENT, encoding="utf-8")
    if WINDOWS:
        # Its first start makes the host keys, and the folder as it has to be.
        sh("sc", "config", "sshd", "start=", "demand")
        sh("net", "start", "sshd", ok=False)
    KEYS.mkdir(parents=True)
    mine = SHARED / "id"
    sh("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(mine))
    if not WINDOWS:
        SHARED.chmod(0o755)
        sh("chmod", "-R", "a+rX", str(SHARED / "dist"), str(KEYS))
        (SHARED / f"uv{EXE}").chmod(0o755)
        (SHARED / "client.py").chmod(0o644)
    for user in USERS:
        add_user(user)
        shutil.copy(mine.with_suffix(".pub"), KEYS / user)
        if not WINDOWS:
            (KEYS / user).chmod(0o644)
    start_sshd()
    known = sh("ssh-keyscan", "-p", PORT, "127.0.0.1")
    (SHARED / "known_hosts").write_text(known, encoding="utf-8", newline="\n")
    (SHARED / "config").write_text(
        f"Host *\n  HostName 127.0.0.1\n  Port {PORT}\n  BatchMode yes\n"
        f"  IdentityFile {mine.as_posix()}\n  IdentitiesOnly yes\n"
        f"  UserKnownHostsFile {(SHARED / 'known_hosts').as_posix()}\n"
        + "".join(f"Host {user}\n  User {user}\n" for user in USERS),
        encoding="utf-8",
    )
    for user in USERS:
        run(user, "mkdir .ssh" if WINDOWS else "mkdir -p -m 700 .ssh")
        run(user, 'ssh-keygen -q -t ed25519 -N "" -f .ssh/id_ed25519')
    for user, other in (USERS, USERS[::-1]):
        files = {
            "authorized_keys": (HOMES / other / ".ssh/id_ed25519.pub").read_text(),
            "known_hosts": known,
            "config": f"Host {other}\n  HostName 127.0.0.1\n  Port {PORT}\n"
            f"  User {other}\n",
        }
        for name, text in files.items():
            target = HOMES / user / ".ssh" / name
            target.write_text(text, encoding="utf-8", newline="\n")
            if not WINDOWS:
                shutil.chown(target, user)
                target.chmod(0o600)
    run(ONE, f"ssh -o BatchMode=yes {TWO} exit")


def install(version: str) -> None:
    uv = str(SHARED / f"uv{EXE}")
    python = "/usr/bin/python3" if ALPINE else "3.13"
    for user in USERS:
        run(
            user,
            f"{uv} tool install --no-cache --python {python} "
            f"--find-links {SHARED / 'dist'} bettermemory=={version}",
        )
        if WINDOWS:
            run(user, f"{uv} tool update-shell")
    if WINDOWS:
        restart_sshd()
    for user in USERS:
        run(user, f"{COMMAND} --version")
        run(user, f"{COMMAND} project list")
        assert "not paired" in run(user, f"{COMMAND} device list")


def both_ways() -> None:
    for user, other in (USERS, USERS[::-1]):
        run(user, f"{COMMAND} sync now {other}")


def powershell() -> None:
    """The same with PowerShell as the shell that the server starts."""
    shell = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
    key = r"HKLM\SOFTWARE\OpenSSH"
    sh("reg", "add", key, "/v", "DefaultShell", "/d", shell, "/f")
    restart_sshd()
    both_ways()
    sh("reg", "delete", key, "/v", "DefaultShell", "/f")
    restart_sshd()


def trial() -> None:
    first = save(ONE, "The zanzibarite kettle is in the hall.")
    second = save(TWO, "The heliotrope ladder is in the shed.")
    joins = Terminal(TWO, f"{COMMAND} device join")
    joins.waits_for("Ctrl-C stops this")
    adds = Terminal(ONE, f"{COMMAND} device add {TWO} {TWO} --as {ONE}")
    assert six_words(adds.done()) == six_words(joins.done())
    run(ONE, f"{COMMAND} sync now {TWO}")
    assert first in finds(TWO, "zanzibarite kettle")
    assert second in finds(ONE, "heliotrope ladder")
    if WINDOWS:
        powershell()
    tools(TWO, ("memory_remove", {"id": first}))
    tools(ONE, ("memory_remove", {"id": second}))
    both_ways()
    for user in USERS:
        run(user, f"{COMMAND} device list")
        assert "log verify: ok" in run(user, f"{COMMAND} log verify")
        run(user, f"{COMMAND} down")
    for word in ("zanzibarite", "heliotrope"):
        assert not holding(word), holding(word)


def main() -> None:
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("wheels", type=Path)
    parser.add_argument("version")
    parser.add_argument("--make-users-and-change-sshd", action="store_true")
    args = parser.parse_args()
    if WINDOWS:
        # Not Git's `ssh`.
        os.environ["PATH"] = rf"C:\Windows\System32\OpenSSH;{os.environ['PATH']}"
    if not args.make_users_and_change_sshd:
        parser.error("this changes the machine it runs on: say so (see the top)")
    uv = shutil.which("uv")
    if uv is None:
        parser.error("no uv")
    set_up(args.wheels, Path(uv).resolve())
    install(args.version)
    trial()
    print("\ntwo computers over ssh: ok")


if __name__ == "__main__":
    main()
