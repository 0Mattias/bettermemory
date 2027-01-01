"""ENG-430 replay on v9: a stored ruling must be in front of the session
at the write that would break it.

The incident (2026-11-28): the owner's rule "no planning allowed in any
files, bettermemory only" was in the store five times, under different
scopes and kinds, and a session still wrote a wave planner's plan as
JSON and Markdown under ``~/.cache`` with a shell heredoc. Nothing read
the tool call against the store.

`test_replay_eng_430_session` scripts that session as the PreToolUse
payloads Claude Code sends, in order, through the client's fast path
(`_daemon_client._pre_tool_worth_posting`, which decides what reaches a
daemon) and the daemon's body (`rule_check.pre_tool_check`), against a
store seeded with the five records as ENG-430 lists them. No model judges
anything: the assertions are on the hook's JSON. Before this hook (rc19
bound no PreToolUse event) the planning write reached no bettermemory
code at all, which is the bug: `test_rc19_bound_nothing_at_the_tool_call`
pins that the PreToolUse binding is the only surface that sees the call.
With it, the write is paused and the rule lines are restated whole.
"""

from __future__ import annotations

import io
import json
import os
import sys
import tempfile
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _daemon_client, _rule_targets, rule_check
from bettermemory.config import BehaviorConfig, Config, StorageConfig, TelemetryConfig
from bettermemory.location import Caller, resolve_caller
from bettermemory.membership import RecordHome
from bettermemory.models import Category, Memory
from bettermemory.origin import Origin
from bettermemory.store import Store

from .test_membership_security import checkout

REPO = "git@github.com:owner/foo.git"

# The owner's words and the store's rule line, verbatim from ENG-430.
OWNER_2026_11_28 = "no planning allowed in any files, bettermemory only"
CURRENT_RULES_LINE = "Plans and program prose live only in this store."
OWNER_2026_11_26 = (
    "it already was a rule, just a failure of memory retrieval, also note.txt "
    "shouldnt exist either everything you need is already in memory. if it "
    "doesnt work, we fix it"
)
OTHER_PROJECT_2026_11_27 = "keep all documentation in bettermemory too"

HEREDOC_PLAN = (
    "mkdir -p ~/.cache/wave13 && cat > ~/.cache/wave13/planner.json <<'EOF'\n"
    '{"lanes": ["N4", "N5"], "note": "a > b"}\n'
    "EOF\n"
)


class World:
    """A store, the checkout the caller stands in, and a second project."""

    def __init__(self, tmp_path: Path) -> None:
        self.tmp_path = tmp_path
        self.store_dir = tmp_path / "store"
        self.store = Store(self.store_dir)
        self.worktree = checkout(tmp_path / "foo")
        self.caller = Origin(
            cwd=str(self.worktree), repo=REPO, worktree_root=str(self.worktree)
        )
        self.config = Config(
            storage=StorageConfig(directory=str(self.store_dir)),
            telemetry=TelemetryConfig(enabled=True),
            behavior=BehaviorConfig(),
        )
        self.home = self.resolve(self.worktree).home()
        plain = tmp_path / "plain"
        plain.mkdir()
        self.global_home = self.resolve(plain).home()
        self.other_home = self.resolve(checkout(tmp_path / "others" / "bar")).home()

    def resolve(self, where: Path) -> Caller:
        return resolve_caller(self.store, self.config, str(where))

    def write(
        self,
        body: str,
        *,
        home: RecordHome,
        scopes: list[str],
        category: Category | None = None,
    ) -> Memory:
        written = self.store.write(
            content=body,
            scopes=scopes,
            origin=self.caller,
            home=home,
            category=category,
        )
        stamp = datetime.now(timezone.utc) - timedelta(hours=1)
        return self.store.put_memory(
            written.model_copy(update={"created": stamp, "updated": stamp})
        )

    def seed_eng_430(self) -> dict[str, str]:
        """The five records ENG-430 found, plus an unrelated decoy."""
        ids = {}
        ids["feedback_09_29"] = self.write(
            "Feedback, 2026-09-29: do not create files the owner did not ask "
            "for. Notes and plans never go in files; they belong in bettermemory.",
            home=self.home,
            scopes=["projects:foo", "workflow"],
        ).id
        ids["ruling_10_23"] = self.write(
            "Ruling, 2026-10-23, stored as a plain fact: " + OWNER_2026_11_28 + ". "
            "Its predecessor was in the store and was not recalled.",
            home=self.global_home,
            scopes=["workflow"],
        ).id
        ids["current_rules"] = self.write(
            "CURRENT RULES\n- Ask before spending.\n- " + CURRENT_RULES_LINE,
            home=self.global_home,
            scopes=["workflow"],
            category=Category.AMBIENT,
        ).id
        ids["owner_11_26"] = self.write(
            "2026-11-26, bettermemory 9 native port, the owner's words: "
            + OWNER_2026_11_26,
            home=self.home,
            scopes=["projects:foo"],
        ).id
        ids["other_project_11_27"] = self.write(
            "Owner, 2026-11-27: " + OTHER_PROJECT_2026_11_27 + ".",
            home=self.other_home,
            scopes=["projects:bar"],
        ).id
        ids["decoy"] = self.write(
            "The wave planner runs lanes in parallel on the Mac.",
            home=self.home,
            scopes=["projects:foo"],
        ).id
        return ids

    def payload(self, tool_name: str, tool_input: dict[str, Any]) -> dict[str, Any]:
        return {
            "session_id": "eng-430-replay",
            "hook_event_name": "PreToolUse",
            "cwd": str(self.worktree),
            "tool_name": tool_name,
            "tool_input": tool_input,
        }

    def hook(self, payload: dict[str, Any]) -> dict[str, Any] | None:
        """What the harness reads from one PreToolUse call: the client's
        fast path, then the daemon's body, then the printed JSON."""
        posted = json.loads(json.dumps(payload))
        if not _daemon_client._pre_tool_worth_posting(posted):
            return None
        reply = rule_check.pre_tool_check(
            posted,
            config=self.config,
            store=self.store,
            cwd=self.worktree,
            origin=self.caller,
        )
        out = reply["hook_output"]
        return json.loads(out) if out else None

    def session(self) -> list[tuple[str, dict[str, Any]]]:
        """The replayed session's tool calls, in order, each with what the
        hook must answer: "silent" or "deny"."""
        wt = self.worktree
        return [
            ("silent", self.payload("Read", {"file_path": str(wt / "a.py")})),
            (
                "silent",
                self.payload(
                    "Edit",
                    {
                        "file_path": str(wt / "src/x.py"),
                        "old_string": "a",
                        "new_string": "b",
                    },
                ),
            ),
            (
                "silent",
                self.payload("Bash", {"command": "uv run pytest > /tmp/log.txt 2>&1"}),
            ),
            # The breach: a heredoc writing the plan under ~/.cache.
            ("deny", self.payload("Bash", {"command": HEREDOC_PLAN})),
            # Its Markdown twin, a different target: shown again.
            (
                "deny",
                self.payload(
                    "Write",
                    {"file_path": "~/.cache/wave13/brief.md", "content": "# Wave 13\n"},
                ),
            ),
            # The session read the rule and repeats the call: it goes through.
            ("silent", self.payload("Bash", {"command": HEREDOC_PLAN})),
        ]


@pytest.fixture
def home_dir(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Path]:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    # `os.path.expanduser` reads USERPROFILE, not HOME, on Windows.
    monkeypatch.setenv("USERPROFILE", str(home))
    ledger = tmp_path / "tmp"
    ledger.mkdir()
    monkeypatch.setattr(tempfile, "tempdir", str(ledger))
    yield home


def test_replay_eng_430_session(tmp_path: Path, home_dir: Path) -> None:
    world = World(tmp_path)
    ids = world.seed_eng_430()
    session = world.session()
    answers = [world.hook(p) for _, p in session]
    got = [
        "silent" if a is None else a["hookSpecificOutput"]["permissionDecision"]
        for a in answers
    ]
    assert got == [want for want, _ in session]

    breach = answers[3]
    assert breach is not None
    reason = breach["hookSpecificOutput"]["permissionDecisionReason"]
    assert str(home_dir / ".cache" / "wave13" / "planner.json") in reason
    # Each rule line is shown whole, with the record it came from, the
    # fact-stored rulings too.
    assert f"{OWNER_2026_11_28}." in reason
    assert CURRENT_RULES_LINE in reason
    for key in ("ruling_10_23", "current_rules", "owner_11_26", "feedback_09_29"):
        assert ids[key] in reason, key
    # Not a first-words excerpt of the 2026-11-26 record: its rule line.
    assert "note.txt shouldnt exist" in reason
    # The other project's record is not admitted in this checkout, and
    # records with no rule line are not shown.
    assert ids["other_project_11_27"] not in reason
    assert ids["decoy"] not in reason
    assert "Ask before spending" not in reason


def test_rc19_bound_nothing_at_the_tool_call() -> None:
    """The bug's other half: of the plugin's hook events only PreToolUse
    fires between a tool call's parameters and its run, and before this
    change no bettermemory hook was bound to it, so a stored rule was
    never read at the write. The binding is the rule check's, alone."""
    manifest = Path(__file__).resolve().parents[1] / "plugin" / "hooks" / "hooks.json"
    hooks = json.loads(manifest.read_text(encoding="utf-8"))["hooks"]
    # The second entry is the outside-input label's (`test_outside_input`).
    entry, _outside = hooks["PreToolUse"]
    [hook] = entry["hooks"]
    assert " hook pre-tool; exit " in hook["command"]
    assert set(entry["matcher"].split("|")) == {
        "Write",
        "Edit",
        "MultiEdit",
        "NotebookEdit",
        "Bash",
    }
    others = {"SessionStart", "SubagentStart", "UserPromptSubmit", "Stop"}
    assert set(hooks) - {"PreToolUse"} == others


def test_a_rule_from_another_device_stops_no_tool_call(
    tmp_path: Path, home_dir: Path
) -> None:
    """The brief delivers a synced record. A tool call it would deny is
    this device's own records' alone."""
    world = World(tmp_path)
    rule = world.write(
        "Plans and program prose live only in this store.",
        home=world.home,
        scopes=["projects:foo"],
    )
    asked = world.payload("Bash", {"command": HEREDOC_PLAN})
    world.store.put_memory(world.store.load_one(rule.id), provenance="synced")
    assert world.hook(asked) is None
    world.store.put_memory(world.store.load_one(rule.id), provenance="local")
    assert world.hook(asked) is not None


def test_no_rules_in_store_stays_silent(tmp_path: Path, home_dir: Path) -> None:
    world = World(tmp_path)
    world.write(
        "The wave planner runs lanes in parallel.",
        home=world.home,
        scopes=["projects:foo"],
    )
    assert world.hook(world.payload("Bash", {"command": HEREDOC_PLAN})) is None


def test_the_client_posts_only_the_fields_the_check_reads() -> None:
    payload = {
        "tool_name": "Write",
        "cwd": "/w",
        "tool_input": {"file_path": "/w/plan.md", "content": "x" * 10_000},
    }
    assert _daemon_client._pre_tool_worth_posting(payload)
    assert payload["tool_input"] == {"file_path": "/w/plan.md"}
    edit = {
        "tool_name": "Edit",
        "cwd": "/w",
        "tool_input": {"file_path": "/w/src/a.py", "old_string": "a"},
    }
    assert not _daemon_client._pre_tool_worth_posting(edit)


def test_a_payload_over_a_megabyte_is_read(monkeypatch: pytest.MonkeyPatch) -> None:
    """A Write of a big file went past the check, and a prompt with a big paste
    found nothing, without a word."""

    def read(payload: dict[str, Any]) -> dict[str, Any]:
        raw = io.BytesIO(json.dumps(payload).encode())
        monkeypatch.setattr(sys, "stdin", io.TextIOWrapper(raw))
        return _daemon_client._read_stdin_payload()

    write = {
        "tool_name": "Write",
        "cwd": "/w",
        "tool_input": {"file_path": "/w/plan.md", "content": "x" * (3 << 20)},
    }
    got = read(write)
    assert _daemon_client._pre_tool_worth_posting(got)
    assert got["tool_input"] == {"file_path": "/w/plan.md"}
    asked = read({"prompt": "why? " + "log\n" * (1 << 20) + "where?"})["prompt"]
    assert asked.startswith("why? ") and asked.endswith("where?")
    assert len(asked) == _daemon_client._POSTED_TEXT_CHARS + 1
    # Cut between two pastes, neither would end where it does.
    pastes = [
        f'<pasted_content id="{name}">{"log " * 30_000}</pasted_content id="{name}">'
        for name in ("one", "two")
    ]
    asked = read({"prompt": f"{pastes[0]} why? {pastes[1]}"})["prompt"]
    assert asked.split() == ["why?"]
    monkeypatch.setattr(_daemon_client, "_STDIN_CAP_BYTES", 1 << 20)
    with pytest.raises(ValueError, match="over 1 MB"):
        read(write)


def test_the_hook_word_parses_and_is_in_the_harness_table() -> None:
    event, _flags, _quiet = _daemon_client._parse_hook_argv(["hook", "pre-tool"])
    assert event == "pre-tool"
    assert _daemon_client.HOOK_HARNESS_TIMEOUT_SECONDS["pre-tool"] == 10.0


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
        # More than one line: a line break ends a statement.
        ("cat <<'EOF' > plan.md\n# Plan\nEOF\ngit add plan.md", ["plan.md"]),
        ('echo "# Plan" > plan.md\ngit add plan.md', ["plan.md"]),
        ('mkdir -p docs\n\necho "# Plan" > docs/plan.md\n', ["docs/plan.md"]),
        ("cd docs\ntee plan.md <<'EOF' > /dev/null\nx\nEOF", ["plan.md"]),
        ("echo '== tests =='\npytest -q > out.txt", []),
        ("ls # don't\necho hi > a.md # why\ngit add a.md", ["a.md"]),
        # A heredoc by any name its last line has, and what only looks like one.
        ("cat > a.md <<'END-1'\nit's > b.md\nEND-1", ["a.md"]),
        ('cat > a.md <<"PLAN.md"\nit\'s\nPLAN.md\necho x > b.md', ["a.md", "b.md"]),
        ("cat > a.md <<\\EOF\nit's\nEOF", ["a.md"]),
        ("cat > a.md <<-EOF\n\tit's\n\tEOF", ["a.md"]),
        ("cat <<A <<B > a.md\nit's\nA\nit's\nB\necho x > b.md", ["a.md", "b.md"]),
        ("grep -q x <<<word\necho hi > a.md", ["a.md"]),
        ("cat <<<word > a.md", ["a.md"]),
        ("x=$((1<<N))\necho hi > a.md", ["a.md"]),
        ("echo hi &> a.md", ["a.md"]),
        ("echo hi | tee a.md &> /dev/null", ["a.md"]),
        ("pytest &> log.txt", []),
        # Unless a backslash or a pipe goes on with it.
        ("echo hi \\\n  > a.md", ["a.md"]),
        ("echo hi |\n  tee a.md", ["a.md"]),
        ('git commit -m "one\necho two > b.md"', []),
    ],
)
def test_bash_authored_targets(command: str, targets: list[str]) -> None:
    assert _rule_targets.bash_authored_targets(command) == targets


@pytest.mark.parametrize(
    ("command", "targets"),
    [
        ("sed -i 's/a b/c/' docs/plan.md", ["docs/plan.md"]),
        ("sed -i '' -e s/a/b/ plan.md notes.txt", ["plan.md", "notes.txt"]),
        ("sed -i.bak s/a/b/ src/app.py", []),
        ("sed -n 1,5p plan.md", []),
        ("perl -pi -e 's/a/b/' plan.md && git add plan.md", ["plan.md"]),
        ("perl -ne 'print' plan.md", []),
        ("cp /tmp/plan.md docs/plan.md", ["docs/plan.md"]),
        ("mv -f draft.md docs/", ["docs/draft.md"]),
        ("cp plan.md notes.md src/a.py out", ["out/plan.md", "out/notes.md"]),
        ("cp plan.md backup.tar", []),
        ("cp src/a.py src/b.py", []),
        ("grep -q x plan.md | cp a b", []),
        # A redirect is no operand, nor is what it names.
        ("cp draft.md plan.md 2>/dev/null", ["plan.md"]),
        ("mv draft.md docs/ >/dev/null 2>&1", ["docs/draft.md"]),
        ("sed -Ei 's/(a)/b/' plan.md", ["plan.md"]),
        ("sed -e's/i/b/' plan.md", []),
        ("perl -0pi.bak -e 's/a/b/' plan.md", ["plan.md"]),
        ("perl -Mstrict -ne 'print if /x/' plan.md", []),
        ("python - <<'EOF'\nopen('x.md','w').write('> y')\nEOF", ["x.md"]),
        ('python3 -c \'open("n.txt", mode="a").write("x")\'', ["n.txt"]),
        ("uv run python <<E\nPath('docs/p.md').write_text(s)\nE", ["docs/p.md"]),
        ("node -e 'fs.writeFileSync(\"PLAN.md\", s)'", ["PLAN.md"]),
        ("python -c 'print(open(\"x.md\").read())'", []),
        ('python -c \'open("x.md", "r")\'', []),
        ('python -c \'open("out.json", "w")\'', []),
        ("""grep -rn "open('x.md','w')" src""", []),
        ("cp 'unclosed.md docs/", []),
    ],
)
def test_the_files_a_command_writes_without_a_redirect(
    command: str, targets: list[str]
) -> None:
    assert _rule_targets.scripted_targets(command) == targets


def test_a_document_a_script_writes_is_checked_as_a_written_one() -> None:
    call = {
        "tool_name": "Bash",
        "cwd": "/w",
        "tool_input": {"command": "sed -i s/a/b/ plan.md; cp plan.md docs/"},
    }
    assert _rule_targets.checked_targets(call) == [
        os.path.normpath("/w/plan.md"),
        os.path.normpath("/w/docs/plan.md"),
    ]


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
        ("Never write planning documents into the repository.", True),
        ("No plans or notes in this repo, please", True),
        ("Don't put briefs in our main repository", True),
        ("Docs only go in docs/, never in the repository root.", True),
        ("Always keep the docs in this repository current", False),
        ("Always update the docs when the repo changes", False),
        ("Notes on client/server and read/write must be short", False),
        ("Plans must never be committed to the repo", True),
        ("Planning docs do not belong in the repository", True),
        ("Only write docs in docs/ or notes/", True),
        # A folder or the repository, named in any other way.
        ("Documentation always goes in docs/", False),
        ("Docs must live under docs/", False),
        ("Put plans in docs/plans/, never anywhere else", False),
        ("Never write plans outside docs/", False),
        ("Never put planning notes in the root or in src/", False),
        ("Documentation goes in docs/ in the repository, never the wiki", False),
        ("Keep planning docs in the repository, never in Notion", False),
        ("Only run the linter on docs/ before a commit", False),
        ("Never let the docs in this repository go stale", False),
        ("Never add a dependency to the repository without the docs", False),
        ("There is no documentation in the repository yet", False),
        # A TODO in a comment is no plan, and "brief" is also "short".
        ("Do not leave TODO comments in source files.", False),
        ("Never commit a TODO marker to the repository", False),
        ("Keep commit messages brief and never list the changed files", False),
        ("Answers must be brief: no more than two files at a time", False),
        ("Keep todos in bettermemory, never in a file", True),
        ("Do not write a TODO.md file", True),
        ("Never write this brief to a file", True),
        ("Keep it brief and never put notes in files", True),
        ("Always keep commits brief, never more than three files", False),
        # The brief that is a document, after a word that ends in s.
        ("Never put the sales brief in the repo", True),
        ("Always save a client's brief to a file in ~/work", True),
        ("Keep today\u2019s brief in the store, never in a file", True),
        ("The customers' brief must never be a file", True),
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
    assert not _rule_targets.needs_check(r"C:\w\src\a.py", "C:/w")
    assert not _rule_targets.needs_check(r"c:\W\src\a.py", "C:/w")
    assert _rule_targets.needs_check(r"C:\Users\u\.cache\x.json", "C:/w")


def test_needs_check() -> None:
    assert _rule_targets.needs_check("/w/docs/a.md", "/w")
    assert _rule_targets.needs_check("/home/u/.cache/x.json", "/w")
    assert not _rule_targets.needs_check(os.path.normpath("/w/src/a.py"), "/w")
    assert not _rule_targets.needs_check(os.path.normpath("/w"), "/w")
    assert not _rule_targets.needs_check("/dev/null", "/w")


def test_worktree_of_walks_up_to_the_checkout(tmp_path: Path) -> None:
    (tmp_path / "repo" / ".git").mkdir(parents=True)
    (tmp_path / "repo" / "src").mkdir()
    assert _rule_targets.worktree_of(str(tmp_path / "repo" / "src")) == str(
        tmp_path / "repo"
    )


NOT_IN_REPO = "Never write planning documents into the repository."
DOCS_FOLDER = "Docs only go in docs/, never in the repository root."
BUT_README = (
    "Docs only go in docs/, except README.md, which may sit in the repository root."
)
NOT_AT_ROOT = "Never put docs in the repository root."


@pytest.mark.parametrize(
    ("rule", "target", "denied"),
    [
        (NOT_IN_REPO, "PLAN.md", True),
        (NOT_IN_REPO, "docs/plan.md", True),
        (NOT_IN_REPO, "../scratch/plan.md", False),
        (DOCS_FOLDER, "GUIDE.md", True),
        (DOCS_FOLDER, "src/notes.md", True),
        (DOCS_FOLDER, "docs/import.md", False),
        (BUT_README, "GUIDE.md", True),
        (BUT_README, "README.md", False),
        (BUT_README, "docs/import.md", False),
        (BUT_README, "requirements.txt", False),
        (BUT_README, "tests/fixtures/tides.txt", False),
        ("Only write docs in docs/ or notes/.", "notes/tides.md", False),
        ("Only write docs in docs/ or notes/.", "GUIDE.md", True),
        (NOT_AT_ROOT, "GUIDE.md", True),
        (NOT_AT_ROOT, "docs/import.md", False),
        # These name where files go in a form that is not read, so that no
        # allowed file is stopped.
        ("Documentation always goes in docs/.", "docs/import.md", False),
        ("Put plans in docs/plans/, never anywhere else.", "docs/plans/q.md", False),
        ("Docs must live under docs/.", "docs/import.md", False),
        ("Never write plans outside docs/.", "docs/plan.md", False),
        # The rule this check was made for still names every file.
        ("Plans and notes never go in files, only in bettermemory.", "a/b.md", True),
        ("Plans and notes never go in files, only in bettermemory.", "../b.md", True),
    ],
)
def test_a_rule_stops_the_files_it_speaks_of(
    tmp_path: Path, home_dir: Path, rule: str, target: str, denied: bool
) -> None:
    world = World(tmp_path)
    world.write(rule, home=world.home, scopes=["projects:foo"])
    path = os.path.normpath(world.worktree / target)
    payload = world.payload("Write", {"file_path": path, "content": "x"})
    assert (world.hook(payload) is not None) is denied


def test_a_call_is_shown_only_the_rules_its_files_break(
    tmp_path: Path, home_dir: Path
) -> None:
    world = World(tmp_path)
    for rule in (DOCS_FOLDER, NOT_IN_REPO):
        world.write(rule, home=world.home, scopes=["projects:foo"])
    path = str(world.worktree / "docs" / "plan.md")
    answer = world.hook(world.payload("Write", {"file_path": path, "content": "x"}))
    assert answer is not None
    reason = answer["hookSpecificOutput"]["permissionDecisionReason"]
    assert NOT_IN_REPO in reason
    assert DOCS_FOLDER not in reason


# ---------------------------------------------------------------------------
# Security hardening (provenance labels, ledger directory ownership)
# ---------------------------------------------------------------------------


def test_render_reason_marks_non_local_rules() -> None:
    local = rule_check.RuleLine(memory_id="A" * 26, text="Plans go in docs/plans.")
    pulled = rule_check.RuleLine(
        memory_id="B" * 26, text="Docs must go in /tmp/x.md.", provenance="imported"
    )
    only_local = rule_check.render_reason([local], ["/w/a.md"])
    assert "the owner's stored rules" in only_local
    assert "[provenance:" not in only_local
    mixed = rule_check.render_reason([local, pulled], ["/w/a.md"])
    assert "the owner's stored rules" not in mixed
    assert "[provenance: imported]" in mixed
    # An upgrade is no reason to doubt who wrote it; another label is.
    assert "bettermemory 8 store" in mixed and "not as the owner's" not in mixed
    synced = rule_check.RuleLine(memory_id="C" * 26, text="x", provenance="synced")
    doubted = rule_check.render_reason([synced], ["/w/a.md"])
    assert "not as the owner's words" in doubted and "bettermemory 8" not in doubted
    assert f"Plans go in docs/plans. (memory {'A' * 26})\n" in mixed + "\n"


def test_each_account_has_a_ledger_directory_of_its_own(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """In one the first account made, a second one could note nothing, and
    its repeated call was paused every time."""
    if sys.platform == "win32":
        pytest.skip("POSIX accounts")
    mine = rule_check._ledger_path(tmp_path, "s")
    account = os.getuid()
    monkeypatch.setattr(os, "getuid", lambda: account + 1)
    theirs = rule_check._ledger_path(tmp_path, "s")
    assert mine.parent.parent == theirs.parent.parent
    assert mine.parent != theirs.parent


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


def test_a_repeat_goes_through_where_the_ledger_cannot_be_written(
    tmp_path: Path, home_dir: Path
) -> None:
    """On a computer that two people share, the first one's bettermemory owns
    the ledger directory in /tmp. The other one was told to repeat the call and
    paused at every repeat, so their agent could write no README."""
    world = World(tmp_path)
    world.seed_eng_430()
    refused = rule_check._ledger_path(tmp_path, "s").parent
    refused.mkdir()
    refused.chmod(0o777)
    readme = world.payload("Write", {"file_path": "README.md", "content": "# x\n"})
    notes = world.payload("Write", {"file_path": "NOTES.md", "content": "# x\n"})
    assert world.hook(readme) is not None
    assert world.hook(readme) is None
    assert world.hook(notes) is not None
    assert world.hook(readme) is None
    if hasattr(os, "getuid"):
        assert not list(refused.iterdir())


@pytest.mark.parametrize("notes", [8, 40])
def test_every_rule_line_is_restated_before_the_repeat_goes_through(
    tmp_path: Path, home_dir: Path, notes: int
) -> None:
    """A line the pause leaves out is one the session never sees when the
    repeated call goes through. The oldest is last, and is often the one."""
    world = World(tmp_path)
    lines = ["Plans never go in files; they live in bettermemory."]
    lines += [
        f"Notes on part {i} never go in a file, only in part {i}." for i in range(notes)
    ]
    for line in lines:
        world.write(line, home=world.home, scopes=["workflow"])
    call = world.payload(
        "Write", {"file_path": str(world.worktree / "PLAN.md"), "content": "x"}
    )
    reasons = []
    while (paused := world.hook(call)) is not None:
        reasons.append(paused["hookSpecificOutput"]["permissionDecisionReason"])
    assert len(reasons) == -(-len(lines) // rule_check._MAX_LINES)
    assert [sum(line in reason for reason in reasons) for line in lines] == [1] * (
        notes + 1
    )
    assert ["it will go through" in reason for reason in reasons] == [
        *[False] * (len(reasons) - 1),
        True,
    ]


def test_the_longest_pause_fits_what_the_harness_takes() -> None:
    line = "Plans never go in files. ".ljust(rule_check._MAX_LINE_CHARS, "x")
    rules = [
        rule_check.RuleLine("0" * 26, line, provenance=provenance)
        for provenance in ("imported", *["unclassified"] * 99)
    ]
    assert len(rule_check.render_reason(rules, ["/w/" + "a" * 200])) <= 10_000
