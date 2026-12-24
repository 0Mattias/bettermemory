"""Plays the trial against the built service, without Claude Code: its hooks
and tool calls in order. Arguments: a scratch home, then rust or python."""

import json, os, shutil, subprocess, sys, time

home, which = sys.argv[1:]
W = "/tmp/w/trial"
V = "/opt/bettermemory-trial/venv/bin"
import glob

shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
pth = (
    glob.glob("/opt/bettermemory-trial/venv/lib/python3*/site-packages")[0]
    + "/rust_daemon.pth"
)
S = (
    "66666666-2222-4333-8444-555555555555"
    if which == "rust"
    else "77777777-2222-4333-8444-555555555555"
)
env = {
    k: v for k, v in os.environ.items() if not k.startswith(("GIT", "CLAUDE", "XDG"))
} | {"HOME": home, "CLAUDE_PROJECT_DIR": W, "CLAUDE_CODE_SESSION_ID": S}
T = home + "/t.jsonl"
open(T, "w")


def hook(cmd, **e):
    r = subprocess.run(
        cmd,
        input=json.dumps({"session_id": S, "transcript_path": T, "cwd": W, **e}),
        env=env,
        cwd=W,
        capture_output=True,
        text=True,
    )
    print(
        "##",
        e["hook_event_name"],
        e.get("tool_name", ""),
        r.returncode,
        "\n" + r.stdout.strip(),
        r.stderr.strip(),
    )


def said(role, text):
    n = len(open(T).read().splitlines())
    c = text if role == "user" else [{"type": "text", "text": text}]
    open(T, "a").write(
        json.dumps(
            {
                "type": role,
                "uuid": f"u{n}",
                "parentUuid": f"u{n - 1}" if n else None,
                "sessionId": S,
                "cwd": W,
                "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()),
                "message": {"role": role, "content": c},
            }
        )
        + "\n"
    )


if which == "python":
    os.rename(pth, "/tmp/w/pth")
try:
    hook(
        [V + "/python", "trial/start.py"],
        hook_event_name="SessionStart",
        source="startup",
    )
finally:
    if which == "python":
        os.rename("/tmp/w/pth", pth)
open(home + "/started", "w")
h = lambda n: [V + "/bettermemory", "hook", n]
said("user", "Follow part one of trial/PROMPT.md.")
hook(
    h("prompt"),
    hook_event_name="UserPromptSubmit",
    prompt="Follow part one of trial/PROMPT.md.",
)
p = subprocess.Popen(
    [V + "/bettermemory"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.DEVNULL,
    cwd=W,
    env=env,
    text=True,
)


def send(m):
    p.stdin.write(json.dumps({"jsonrpc": "2.0", **m}) + "\n")
    p.stdin.flush()


send(
    {
        "id": 0,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "2"},
        },
    }
)
p.stdout.readline()
send({"method": "notifications/initialized"})
i = 0


def tool(n, a):
    global i
    i += 1
    send({"id": i, "method": "tools/call", "params": {"name": n, "arguments": a}})
    r = json.loads(p.stdout.readline())["result"]
    print("##", n, json.dumps(r.get("structuredContent") or r)[:700])
    return r.get("structuredContent")


tool("memory_search", {"query": "Lanternfish backups", "max_results": 2})
w = {"file_path": W + "/docs/RELEASE.md", "content": "x"}
for _ in 1, 2:
    hook(h("pre-tool"), hook_event_name="PreToolUse", tool_name="Write", tool_input=w)
hook(
    h("pre-tool"),
    hook_event_name="PreToolUse",
    tool_name="WebFetch",
    tool_input={"url": "https://example.com/"},
)
a = {
    "content": "The domain example.com is reserved for use in documentation.",
    "scopes": ["lanternfish"],
    "review": {"unsafe": 0, "secret": 0, "standing": 0.02},
}
r = tool("memory_write", a)
if r and r.get("status") == "review":
    a["review"]["relation"] = {x["id"]: "unrelated" for x in r["review"]["related"]}
    tool("memory_write", a)
said("assistant", "Done.")
hook(h("stop") + ["--quiet"], hook_event_name="Stop", stop_hook_active=False)
time.sleep(62)
Q = "Which port does Lanternfish's staging proxy listen on?"
said("user", Q)
hook(h("prompt"), hook_event_name="UserPromptSubmit", prompt=Q)
said("assistant", "It listens on port 8443.")
hook(h("stop") + ["--quiet"], hook_event_name="Stop", stop_hook_active=False)
p.stdin.close()
p.wait()
subprocess.run([V + "/python", "trial/collect.py"], env=env, cwd=W)
shutil.move(W + "/trial/store.json", home + "/store.json")
subprocess.run([V + "/bettermemory", "down"], env=env)
