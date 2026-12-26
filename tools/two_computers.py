"""Two computers on one: two new users of this machine, paired over its real ssh
server with the wheels in a folder, as docs/sync.md has a person do it.

    python3 tools/two_computers.py WHEELS VERSION --make-users-and-change-sshd

It adds two users, writes the ssh server's settings anew and starts it, so it is
for a machine that is thrown away (.github/workflows/two-computers.yml). It
needs `ssh`, an ssh server, `uv` and administrator's rights. Each user installs
the release and saves a memory. They pair and sync both ways. One removes a
memory and the other restores it, both edit one, and each forgets the other's:
no file of either may hold its words afterwards. In between one is called that
has no bettermemory, that lets nobody in, and that was taken off the list.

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
from collections.abc import Mapping, Sequence
from pathlib import Path

WINDOWS = os.name == "nt"
MAC = platform.system() == "Darwin"
ALPINE = Path("/etc/alpine-release").is_file()
ONE, TWO = USERS = ("bmone", "bmtwo")
#: Of their passwords. `net user` asks about one of more than 14 characters.
WORDS = {user: secrets.token_hex(5) + "aA1!" for user in USERS}
PORT = "2223"
#: Not in /opt, which anybody may write to on GitHub's Linux: a server that is
#: careful takes no keys from there.
SHARED = Path("C:/bettermemory-trial" if WINDOWS else "/var/bettermemory-trial")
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


def ran(args: Sequence[str], given: str | None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        args,
        input=given,
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )


def sh(*args: str, given: str | None = None, ok: bool = True) -> str:
    done = ran(args, given)
    if ok and done.returncode:
        raise SystemExit(f"{args}: {done.returncode}\n{done.stdout}{done.stderr}")
    return done.stdout


def ssh(user: str, *options: str) -> list[str]:
    return ["ssh", "-F", str(SHARED / "config"), *options, user]


def run(
    user: str, line: str, *, given: str = "", status: int = 0, errors: bool = False
) -> str:
    print(f"\n[{user}] {line}"[:300], flush=True)
    done = ran([*ssh(user), line], given)
    said = f"{done.stdout.strip()}\n{done.stderr.strip()}".strip()
    print(said[:3000], flush=True)
    if done.returncode != status:
        raise SystemExit(f"[{user}] {line}: ended with {done.returncode}")
    return said if errors else done.stdout


def sits(user: str, line: str) -> None:
    """Have `user` do it at their own keyboard. What the `ssh` server of
    Windows 11 starts follows no link that a user made, and uv makes one for
    the Python it brings, so uv cannot install that from there."""
    if not WINDOWS:
        run(user, line)
        return
    print(f"\n[{user}, not over ssh] {line}", flush=True)
    said = SHARED / "said"
    shell = f"""
    $word = ConvertTo-SecureString ([Console]::In.ReadLine()) -AsPlainText -Force
    $who = New-Object Management.Automation.PSCredential '{user}', $word
    $done = Start-Process cmd.exe '/c "{line} > {said} 2>&1"' -Credential $who `
        -LoadUserProfile -WorkingDirectory {SHARED} -Wait -PassThru
    exit $done.ExitCode
    """
    try:
        sh("powershell", "-NoProfile", "-Command", shell, given=f"{WORDS[user]}\n")
    finally:
        if said.is_file():
            print(said.read_text("utf-8", "replace").strip(), flush=True)
            said.unlink()


class Terminal:
    """A command on a terminal of its own that is answered yes."""

    def __init__(self, user: str, line: str) -> None:
        print(f"\n[{user}, on a terminal] {line}", flush=True)
        self.line = line
        for _ in range(3):
            self.said = ""
            self.process = subprocess.Popen(
                [*ssh(user, "-tt"), f"echo opened && {line}"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            self.reader = threading.Thread(target=self.reads, daemon=True)
            self.reader.start()
            # On Windows for ARM an `ssh` was seen that never asked for the
            # terminal. Nothing of `line` has run then.
            if self.has_said("opened", 30):
                return
            self.process.kill()
        raise SystemExit(f"{line}: no terminal for it")

    def reads(self) -> None:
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

    def has_said(self, words: str, seconds: float) -> bool:
        until = time.monotonic() + seconds
        while words not in self.said and time.monotonic() < until:
            if not self.reader.is_alive():
                break
            time.sleep(0.1)
        return words in self.said

    def done(self, status: int = 0) -> str:
        self.reader.join(180)
        ended = None if self.reader.is_alive() else self.process.wait(30)
        print(f"--- {self.line}\n{self.said}\n--- {ended}", flush=True)
        # What ends on a terminal of Windows does not tell with what.
        if ended != status and not (WINDOWS and ended is not None):
            raise SystemExit(f"{self.line}: did not end with {status}")
        return " ".join(self.said.split())


def six_words(said: str) -> str:
    found = re.search(r"six words: ((?:[a-z]+ ){5}[a-z]+) ", said)
    assert found, said
    return found[1]


def tools(user: str, *calls: tuple[str, Mapping[str, object]]) -> list[str]:
    client = SHARED / "client.py"
    said = run(user, f"{PYTHON} {client} {COMMAND}", given=json.dumps(calls))
    return ["\n".join(json.loads(line)) for line in said.splitlines()]


def save(user: str, content: str) -> str:
    scores = {"unsafe": 0, "secret": 0, "standing": 0}
    call = {"content": content, "scopes": ["tools"], "review": scores}
    return str(json.loads(tools(user, ("memory_write", call))[0])["id"])


def edit(user: str, memory: str, content: str) -> None:
    call = {"id": memory, "content": content, "standing": 0}
    said = json.loads(tools(user, ("memory_update", call))[0])
    assert said["status"] == "committed", said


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
                    # Windows itself holds some of a user's settings open.
                    if "memory" in str(path).lower():
                        raise
    return found


def add_user(user: str) -> None:
    word = WORDS[user]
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
        # What it says goes to logs/sshd.log beside it.
        config += "SyslogFacility LOCAL0\nLogLevel DEBUG\n"
        (SSHD / "sshd_config").write_text(config, encoding="utf-8")
        # It reads no key that others could write.
        ours = [f"*{who}:(OI)(CI)F" for who in ("S-1-5-18", "S-1-5-32-544")]
        sh("icacls", str(KEYS), "/setowner", "*S-1-5-32-544", "/t")
        sh("icacls", str(KEYS), "/inheritance:r", "/grant", *ours)
        sh("icacls", rf"{KEYS}\*", "/reset")
        knows()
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


def knows(*more: str) -> None:
    """Have this Windows look for programs where it does when it is new, and in
    `more`. GitHub's has Git's `sh` on the PATH, which a person's seldom has."""
    system = r"C:\Windows\System32"
    path = [system, r"C:\Windows", rf"{system}\WindowsPowerShell\v1.0"]
    path += [rf"{system}\OpenSSH", *more]
    of_all = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
    setting(of_all, "Path", ";".join(path), "REG_EXPAND_SZ")


def setting(key: str, name: str, value: str, kind: str = "REG_SZ") -> None:
    sh("reg", "add", rf"HKLM\{key}", "/v", name, "/t", kind, "/d", value, "/f")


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
    if not WINDOWS:
        sh("chmod", "-R", "a+rX", str(SHARED))
    mine = SHARED / "id"
    sh("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(mine))
    for user in USERS:
        add_user(user)
        shutil.copy(mine.with_suffix(".pub"), KEYS / user)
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
        if not WINDOWS:
            # GitHub's /home hands down rights that go past the umask.
            run(user, "chmod 600 .ssh/id_ed25519")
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
            if WINDOWS:
                sh("icacls", str(target), "/setowner", user)
            else:
                shutil.chown(target, user)
                target.chmod(0o600)
    run(ONE, f"ssh -o BatchMode=yes {TWO} exit")


def put_in(user: str, version: str, python: str) -> None:
    uv = str(SHARED / f"uv{EXE}")
    sits(
        user,
        f"{uv} tool install --reinstall --no-cache {python} "
        f"--find-links {SHARED / 'dist'} bettermemory=={version}",
    )
    if WINDOWS:
        sits(user, f"{uv} tool update-shell")


def install(user: str, version: str) -> None:
    machine = platform.machine().lower()
    python = "/usr/bin/python3" if ALPINE else "3.13.14"
    if WINDOWS and machine == "arm64" and user == ONE:
        # Else uv takes one for x86-64 there, as it does for the other user.
        python = "cpython-3.13.14-windows-aarch64-none"
    put_in(user, version, f"--python {python}")
    # The wheel is the one for this system.
    tag = f"{'musl' if ALPINE else ''}.*{machine if user == ONE else ''}"
    installed = f"**/bettermemory/_bin/bettermemory-native{EXE}"
    program = next((HOMES / user).glob(installed))
    wheel = next(program.parents[2].glob("bettermemory-*.dist-info/WHEEL"))
    assert re.search(rf"Tag: py3-none-.*{tag}\n", wheel.read_text())
    run(user, f"{COMMAND} --version")
    run(user, f"{COMMAND} project list")
    assert "not paired" in run(user, f"{COMMAND} device list")


def both_ways() -> None:
    for user, other in (USERS, USERS[::-1]):
        run(user, f"{COMMAND} sync now {other}")


def by_the_line(line: str) -> None:
    """With a key that may do nothing but answer, held to that by the `line`
    that `device join` shows."""
    keys = HOMES / TWO / ".ssh" / "authorized_keys"
    key = keys.read_text(encoding="utf-8")
    keys.write_text(f"{line} {key}", encoding="utf-8", newline="\n")
    run(ONE, f"{COMMAND} sync now {TWO}")
    keys.write_text(key, encoding="utf-8", newline="\n")


def shells_of_windows(line: str) -> None:
    """The same with Git's `sh` on the PATH, and with each PowerShell as the
    shell that the server starts."""
    run(ONE, "where sh", status=1)
    knows(r"C:\Program Files\Git\bin")
    run(ONE, "where sh")
    both_ways()
    knows()
    for shell in (
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        r"C:\Program Files\PowerShell\7\pwsh.exe",
    ):
        setting(r"SOFTWARE\OpenSSH", "DefaultShell", shell)
        restart_sshd()
        both_ways()
        by_the_line(line)
    setting(r"SOFTWARE\OpenSSH", "DefaultShell", r"C:\Windows\System32\cmd.exe")
    restart_sshd()


def fails(user: str, why: str) -> None:
    """The other one is called in vain, and `user` is told why."""
    other = USERS[1 - USERS.index(user)]
    said = run(user, f"{COMMAND} sync now {other}", status=1, errors=True)
    assert why in said, said


def pair() -> str:
    """Pair the two. What `device join` says goes before a key in
    `authorized_keys`."""
    joins = Terminal(TWO, f"{COMMAND} device join")
    assert joins.has_said("Ctrl-C stops this", 90), joins.said
    adds = Terminal(ONE, f"{COMMAND} device add {TWO} {TWO} --as {ONE}")
    assert six_words(adds.done()) == six_words(joins.done())
    # A long line is shown on two.
    said = "".join(joins.said.split())
    where = re.search(r'restrict,command="(.+?)syncanswer"', said)
    assert where, joins.said
    return f'restrict,command="{where[1]} sync answer"'


def removed_and_restored(memory: str, words: str) -> None:
    gone = {"id": memory, "restorable": True, "reason": "not needed now"}
    tools(ONE, ("memory_remove", gone))
    run(ONE, f"{COMMAND} sync now {TWO}")
    assert memory not in finds(TWO, words)
    run(TWO, f"{COMMAND} tombstones restore {memory}")
    run(TWO, f"{COMMAND} sync now {ONE}")
    assert memory in finds(ONE, words)


def edited_by_both(memory: str) -> None:
    texts = {ONE: "The gate is painted chartreuse.", TWO: "The gate is made of teak."}
    for user, text in texts.items():
        edit(user, memory, text)
    run(ONE, f"{COMMAND} sync now {TWO}")
    for user in USERS:
        found = finds(user, "gate painted made")
        assert "chartreuse" in found and "teak" in found, found
        assert "cf-" in run(user, f"{COMMAND} review conflicts")


def lets_nobody_in() -> None:
    keys = HOMES / TWO / ".ssh" / "authorized_keys"
    keys.rename(keys.with_name("away"))
    fails(ONE, "the other device was not reached. ssh said:")
    keys.with_name("away").rename(keys)


def taken_off() -> None:
    Terminal(ONE, f"{COMMAND} device remove {TWO}").done()
    kept = save(ONE, "The vermilion saddle is in the loft.")
    fails(ONE, "removed from the device list")
    fails(TWO, "this device is not on the device list any more")
    assert kept not in finds(TWO, "vermilion saddle")
    assert "not on the list any more" in run(TWO, f"{COMMAND} device list")


def trial(version: str) -> None:
    install(ONE, version)
    adds = f"{COMMAND} device add {TWO} {TWO} --as {ONE}"
    said = Terminal(ONE, adds).done(1)
    assert "found no bettermemory on the other device" in said
    if WINDOWS and "Server" not in str(platform.win32_edition()):
        # uv puts a link before a Python that is not asked for.
        sits(TWO, f"{SHARED}\\uv.exe python install 3.13")
        put_in(TWO, version, "")
        assert "bettermemory did not find its Python" in Terminal(ONE, adds).done(1)
    install(TWO, version)
    first = save(ONE, "The zanzibarite kettle is in the hall.")
    gate = save(ONE, "The gate is by the road.")
    second = save(TWO, "The heliotrope ladder is in the shed.")
    line = pair()
    run(ONE, f"{COMMAND} sync now {TWO}")
    assert first in finds(TWO, "zanzibarite kettle")
    assert second in finds(ONE, "heliotrope ladder")
    by_the_line(line)
    if WINDOWS:
        shells_of_windows(line)
    removed_and_restored(second, "heliotrope ladder")
    edited_by_both(gate)
    lets_nobody_in()
    assert holding("zanzibarite") and holding("heliotrope")
    tools(TWO, ("memory_remove", {"id": first}))
    tools(ONE, ("memory_remove", {"id": second}))
    both_ways()
    taken_off()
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
    try:
        set_up(args.wheels, Path(uv).resolve())
        trial(args.version)
    except BaseException:
        if (log := SSHD / "logs" / "sshd.log").is_file():
            print("\n".join(log.read_text("utf-8", "replace").splitlines()[-80:]))
        raise
    print("\ntwo computers over ssh: ok")


if __name__ == "__main__":
    main()
