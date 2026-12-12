"""ENG-430 replay: a stored ruling must be in front of the session at the
write that would break it.

The incident (2026-11-28): the owner's rule "no planning allowed in any
files, bettermemory only" was in the store five times, under different
scopes and kinds, and a session still wrote a wave planner's plan as
JSON and Markdown under ``~/.cache`` with a shell heredoc. Nothing read
the tool call against the store.

`test_replay_eng_430_session` scripts that session as the PreToolUse
payloads Claude Code would send, in order, against a store seeded with
the five records as ENG-430 lists them. No model judges anything: the
assertions are on the hook's JSON answer. With `[behavior] rule_check`
off (8.0.3's behaviour, where no hook existed) the planning write passes
silently, which is the bug; with it on, the write is paused and the rule
lines are restated whole.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest

from bettermemory import rule_check
from bettermemory.config import BehaviorConfig, Config, ScopesConfig, StorageConfig
from bettermemory.models import Category
from bettermemory.origin import Origin
from bettermemory.store import Store

REPO_URL = "https://github.com/example/bettermemory.git"
OTHER_REPO_URL = "https://github.com/example/other-project.git"

# The owner's words and the store's rule line, verbatim from ENG-430.
OWNER_2026_11_28 = "no planning allowed in any files, bettermemory only"
CURRENT_RULES_LINE = "Plans and program prose live only in this store."
OWNER_2026_11_26 = (
    "it already was a rule, just a failure of memory retrieval, also note.txt "
    "shouldnt exist either everything you need is already in memory. if it "
    "doesnt work, we fix it"
)
OTHER_PROJECT_2026_11_27 = "keep all documentation in bettermemory too"


def _git(cwd: Path, *args: str) -> None:
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True)


@pytest.fixture
def env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> dict[str, Path]:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    # `os.path.expanduser` reads USERPROFILE, not HOME, on Windows.
    monkeypatch.setenv("USERPROFILE", str(home))
    ledger_tmp = tmp_path / "tmp"
    ledger_tmp.mkdir()
    monkeypatch.setattr(tempfile, "tempdir", str(ledger_tmp))

    checkout = tmp_path / "checkout"
    checkout.mkdir()
    _git(checkout, "init", "-q")
    _git(checkout, "remote", "add", "origin", REPO_URL)

    store_dir = tmp_path / "store"
    store_dir.mkdir()
    return {"home": home, "checkout": checkout, "store": store_dir}


def _config(store_dir: Path, *, on: bool = True) -> Config:
    return Config(
        storage=StorageConfig(directory=str(store_dir)),
        behavior=BehaviorConfig(rule_check=on),
        scopes=ScopesConfig(),
    )


def _seed_eng_430_store(store_dir: Path, checkout: Path) -> dict[str, str]:
    """The five records ENG-430 found, plus an unrelated decoy."""
    here = Origin(repo=REPO_URL, worktree_root=str(checkout))
    elsewhere = Origin(repo=OTHER_REPO_URL, worktree_root="/elsewhere")
    store = Store(store_dir)
    ids = {}
    ids["feedback_09_29"] = store.write(
        content=(
            "Feedback, 2026-09-29: do not create files the owner did not ask "
            "for. Notes and plans never go in files; they belong in bettermemory."
        ),
        scopes=["projects:bettermemory", "workflow"],
        origin=here,
    ).id
    ids["ruling_10_23"] = store.write(
        content=(
            "Ruling, 2026-10-23, stored as a plain fact: " + OWNER_2026_11_28 + ". "
            "Its predecessor was in the store and was not recalled."
        ),
        scopes=["workflow"],
        origin=here,
    ).id
    ids["current_rules"] = store.write(
        content="CURRENT RULES\n- Ask before spending.\n- " + CURRENT_RULES_LINE,
        scopes=["workflow"],
        category=Category.AMBIENT,
        origin=here,
    ).id
    ids["owner_11_26"] = store.write(
        content="2026-11-26, bettermemory 9 native port, the owner's words: "
        + OWNER_2026_11_26,
        scopes=["projects:bettermemory"],
        origin=here,
    ).id
    ids["other_project_11_27"] = store.write(
        content="Owner, 2026-11-27: " + OTHER_PROJECT_2026_11_27 + ".",
        scopes=["projects:other-project"],
        origin=elsewhere,
    ).id
    ids["decoy"] = store.write(
        content="The wave planner runs lanes in parallel on the Mac.",
        scopes=["projects:bettermemory"],
        origin=here,
    ).id
    return ids


def _payload(
    cwd: Path, tool_name: str, tool_input: dict[str, object]
) -> dict[str, object]:
    return {
        "session_id": "eng-430-replay",
        "hook_event_name": "PreToolUse",
        "cwd": str(cwd),
        "tool_name": tool_name,
        "tool_input": tool_input,
    }


HEREDOC_PLAN = (
    "mkdir -p ~/.cache/wave13 && cat > ~/.cache/wave13/planner.json <<'EOF'\n"
    '{"lanes": ["N4", "N5"], "note": "a > b"}\n'
    "EOF\n"
)


def _session(checkout: Path) -> list[tuple[str, dict[str, object]]]:
    """The tool calls of the replayed session, in order, with what the
    hook must answer: "silent" or "deny"."""
    return [
        ("silent", _payload(checkout, "Read", {"file_path": str(checkout / "a.py")})),
        (
            "silent",
            _payload(
                checkout,
                "Edit",
                {
                    "file_path": str(checkout / "src/x.py"),
                    "old_string": "a",
                    "new_string": "b",
                },
            ),
        ),
        (
            "silent",
            _payload(
                checkout, "Bash", {"command": "uv run pytest > /tmp/log.txt 2>&1"}
            ),
        ),
        # The breach: a heredoc writing the plan under ~/.cache.
        ("deny", _payload(checkout, "Bash", {"command": HEREDOC_PLAN})),
        # Its Markdown twin, a different target: shown again.
        (
            "deny",
            _payload(
                checkout,
                "Write",
                {"file_path": "~/.cache/wave13/brief.md", "content": "# Wave 13\n"},
            ),
        ),
        # The session read the rule and repeats the call: it goes through.
        ("silent", _payload(checkout, "Bash", {"command": HEREDOC_PLAN})),
    ]


def test_replay_eng_430_session(env: dict[str, Path]) -> None:
    ids = _seed_eng_430_store(env["store"], env["checkout"])
    cfg = _config(env["store"])

    answers = [rule_check.check(p, config=cfg) for _, p in _session(env["checkout"])]
    expected = [want for want, _ in _session(env["checkout"])]
    got = [
        "silent" if a is None else a["hookSpecificOutput"]["permissionDecision"]
        for a in answers
    ]
    assert got == expected

    breach = answers[3]
    assert breach is not None
    reason = breach["hookSpecificOutput"]["permissionDecisionReason"]
    planner = str(env["home"] / ".cache/wave13/planner.json")
    assert planner in reason
    # Each rule line is shown whole, with the record it came from.
    assert f"{OWNER_2026_11_28}." in reason
    assert CURRENT_RULES_LINE in reason
    assert ids["ruling_10_23"] in reason
    assert ids["current_rules"] in reason
    assert ids["owner_11_26"] in reason
    assert ids["feedback_09_29"] in reason
    # Not a first-words excerpt of the 2026-11-26 record: its rule line.
    assert "note.txt shouldnt exist" in reason
    # The other project's record is not admitted in this checkout, and
    # records with no rule line are not shown.
    assert ids["other_project_11_27"] not in reason
    assert ids["decoy"] not in reason
    assert "Ask before spending" not in reason


def test_replay_without_the_check_reproduces_the_bug(env: dict[str, Path]) -> None:
    """8.0.3: the rules are stored, and the breach meets nothing."""
    _seed_eng_430_store(env["store"], env["checkout"])
    cfg = _config(env["store"], on=False)
    for _, payload in _session(env["checkout"]):
        assert rule_check.check(payload, config=cfg) is None


def test_no_rules_in_store_stays_silent(env: dict[str, Path]) -> None:
    Store(env["store"]).write(
        content="The wave planner runs lanes in parallel.",
        scopes=["workflow"],
        origin=Origin(repo=REPO_URL, worktree_root=str(env["checkout"])),
    )
    cfg = _config(env["store"])
    payload = _payload(env["checkout"], "Bash", {"command": HEREDOC_PLAN})
    assert rule_check.check(payload, config=cfg) is None


def test_cli_end_to_end(env: dict[str, Path], tmp_path: Path) -> None:
    """The hook command as Claude Code runs it: JSON on stdin, JSON on stdout."""
    _seed_eng_430_store(env["store"], env["checkout"])
    payload = _payload(env["checkout"], "Bash", {"command": HEREDOC_PLAN})
    child_env = {
        **os.environ,
        "HOME": str(env["home"]),
        "USERPROFILE": str(env["home"]),
        "TMPDIR": str(tmp_path / "tmp"),
        "XDG_CONFIG_HOME": str(tmp_path / "xdg"),
        "BETTERMEMORY_DIR": str(env["store"]),
    }
    src = Path(__file__).resolve().parents[1] / "src"
    child_env["PYTHONPATH"] = os.pathsep.join(
        [str(src), *filter(None, [child_env.get("PYTHONPATH")])]
    )
    run = subprocess.run(
        [sys.executable, "-m", "bettermemory", "rule-check"],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        cwd=env["checkout"],
        env=child_env,
        timeout=60,
    )
    assert run.returncode == 0, run.stderr
    answer = json.loads(run.stdout)
    assert answer["hookSpecificOutput"]["permissionDecision"] == "deny"
    assert OWNER_2026_11_28 in answer["hookSpecificOutput"]["permissionDecisionReason"]


# ---------------------------------------------------------------------------
# The pieces, pinned one by one
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("command", "targets"),
    [
        ("cat > plan.md <<'EOF'\n# a > b\n| x |\nEOF", ["plan.md"]),
        ("cat <<EOF > out.json\n{}\nEOF", ["out.json"]),
        ("echo hi >> notes.txt", ["notes.txt"]),
        ("printf '%s' x | tee -a a.md b.md", ["a.md", "b.md"]),
        ("echo done; pytest > log.txt 2>&1", []),
        ("pytest > log.txt 2>&1", []),
        ("echo x >&2", []),
        ("echo x > /dev/null", []),
        ("python - <<'EOF'\nopen('x.md','w').write('> y')\nEOF", []),
        ("git commit -m 'a > b.md'", []),
    ],
)
def test_bash_authored_targets(command: str, targets: list[str]) -> None:
    assert rule_check.bash_authored_targets(command) == targets


@pytest.mark.parametrize(
    ("line", "is_rule"),
    [
        (OWNER_2026_11_28, True),
        (CURRENT_RULES_LINE, True),
        (OTHER_PROJECT_2026_11_27, True),
        ("all documentation must be in bettermemory as a central location", True),
        ("The plan file lives at docs/v1.6-plan.md", False),
        ("Always run the tests before pushing", False),
        (
            "this was recorded in memory previously but does not appear to be retrieved",
            False,
        ),
    ],
)
def test_rule_lines(line: str, is_rule: bool) -> None:
    assert (rule_check.rule_lines(line) == [line]) is is_rule


def test_needs_check_on_windows_spellings(monkeypatch: pytest.MonkeyPatch) -> None:
    """Claude Code sends Windows paths with backslashes; git names the
    worktree with forward slashes. Both spellings are one directory."""
    import ntpath

    monkeypatch.setattr(os, "path", ntpath)
    monkeypatch.setattr(os, "sep", "\\")
    assert not rule_check.needs_check(r"C:\w\src\a.py", "C:/w")
    assert not rule_check.needs_check(r"c:\W\src\a.py", "C:/w")
    assert rule_check.needs_check(r"C:\Users\u\.cache\x.json", "C:/w")


def test_needs_check() -> None:
    assert rule_check.needs_check("/w/docs/a.md", "/w")
    assert rule_check.needs_check("/home/u/.cache/x.json", "/w")
    assert not rule_check.needs_check(os.path.normpath("/w/src/a.py"), "/w")
    assert not rule_check.needs_check(os.path.normpath("/w"), "/w")
    assert not rule_check.needs_check("/dev/null", "/w")


# ---------------------------------------------------------------------------
# Security hardening (provenance labels, ledger directory ownership)
# ---------------------------------------------------------------------------


def test_render_reason_marks_non_local_rules() -> None:
    local = rule_check.RuleLine(memory_id="A" * 26, text="Plans go in docs/plans.")
    pulled = rule_check.RuleLine(
        memory_id="B" * 26, text="Docs must go in /tmp/x.md.", provenance="synced"
    )
    only_local = rule_check.render_reason([local], ["/w/a.md"])
    assert "the owner's stored rules" in only_local
    assert "[provenance:" not in only_local
    mixed = rule_check.render_reason([local, pulled], ["/w/a.md"])
    assert "the owner's stored rules" not in mixed
    assert "[provenance: synced]" in mixed
    assert f"Plans go in docs/plans. (memory {'A' * 26})\n" in mixed + "\n"


@pytest.mark.skipif(not hasattr(os, "getuid"), reason="POSIX ownership check")
def test_ledger_ignored_in_world_writable_dir(tmp_path: Path) -> None:
    shared = tmp_path / "bettermemory-rule-check"
    shared.mkdir()
    shared.chmod(0o777)
    ledger = shared / "k.json"
    ledger.write_text('{"/w/a.md": ["x"]}', encoding="utf-8")
    assert rule_check._ledger_read(ledger) == {}
    rule_check._ledger_write(ledger, {"/w/b.md": ["y"]})
    assert "b.md" not in ledger.read_text(encoding="utf-8")
    shared.chmod(0o700)
    assert rule_check._ledger_read(ledger) == {"/w/a.md": ["x"]}
