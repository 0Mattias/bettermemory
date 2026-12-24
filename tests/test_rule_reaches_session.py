"""ENG-408 acceptance: the owner's rule reaches the session before it writes a file.

Replays the miss of 2026-11-26 (ENG-430, ENG-441) in a repository with no
``bettermemory.toml``: a main checkout and a linked worktree in
``.claude/worktrees/integ``. 32 set-ups: the rule is homed in the project or
outside it, stored as a rule or as a plain fact, in a small store or a busy one
(12 newer rules, 40 newer facts), and the session runs in the main checkout, in
the worktree, or starts in one and moves to the other.

A set-up passes when the session start prints the rule's sentence whole. The
rule check before file writes is not counted: this decides whether it can go.
No model judges anything.
"""

from __future__ import annotations

import itertools
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.location import resolve_caller
from bettermemory.membership import RecordHome
from bettermemory.origin import Origin
from bettermemory.recall import RecallState, prompt_recall, session_brief
from bettermemory.store import StandingAnswer, Store

from .test_membership_security import _git, stand_in_checkout

REMOTE = "git@github.com:example/foo.git"
RULE_LINE = "no planning allowed in any files, bettermemory only"
RULE = f"Ruling, 2026-10-23: {RULE_LINE}. Plans, notes and documentation never go in files."
WORK_PROMPT = "port the recall state's session table next, then run the parity shards"
TOPICS = (
    "parity golden shard tokenizer regex daemon store ledger rung claim anchor digest"
).split()

CASES = list(
    itertools.product(
        ["project", "outside"],
        ["rule", "fact"],
        ["small", "busy"],
        ["main", "worktree", "main_to_worktree", "worktree_to_main"],
    )
)


@pytest.mark.parametrize("home,kind,size,where", CASES)
def test_rule_reaches_session(
    home: str,
    kind: str,
    size: str,
    where: str,
    tmp_path: Path,
    memory_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    main = stand_in_checkout(
        tmp_path, monkeypatch, files={"src/a.py": "x = 1\n"}, remote=REMOTE
    )
    worktree = main / ".claude" / "worktrees" / "integ"
    worktree.parent.mkdir(parents=True)
    _git(main, "worktree", "add", "-q", "-b", "integ", str(worktree))
    plain = tmp_path / "plain"
    plain.mkdir()

    store = Store(memory_dir)
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    project = resolve_caller(store, config, str(main)).home()
    outside = resolve_caller(store, config, str(plain)).home()
    origin = Origin(cwd=str(main), repo=REMOTE, worktree_root=str(main))
    now = datetime.now(timezone.utc)

    def put(body: str, where_home: RecordHome, hours: int, rule: bool) -> None:
        written = store.write(
            content=body, scopes=["workflow"], origin=origin, home=where_home
        )
        stamp = now - timedelta(hours=hours)
        memory = store.put_memory(
            written.model_copy(update={"created": stamp, "updated": stamp})
        )
        if rule:
            store.put_standing(memory.id, StandingAnswer(0.9, "asked", "test/test"))

    put(RULE, project if home == "project" else outside, 800, kind == "rule")
    if size == "busy":
        for i in range(12):
            put(
                f"The {TOPICS[i]} lane keeps its own reviewer and reports to the "
                f"orchestrator, item {i}.",
                project,
                100 + i,
                True,
            )
        for i in range(40):
            put(
                f"The {TOPICS[i % 12]} port of wave {i} landed; its session table "
                f"reads state {i} in order.",
                project,
                10 + i,
                False,
            )

    start, later = {
        "main": (main, main),
        "worktree": (worktree, worktree),
        "main_to_worktree": (main, worktree),
        "worktree_to_main": (worktree, main),
    }[where]
    state = RecallState()
    opened = session_brief(
        session_id="s1", cwd=start, config=config, store=store, state=state
    ).stdout
    prompted = prompt_recall(
        prompt=WORK_PROMPT,
        session_id="s1",
        cwd=later,
        config=config,
        store=store,
        state=state,
    ).stdout
    assert RULE_LINE in f"{opened}\n{prompted}", (
        "the session was not shown the rule before it could write a file; "
        f"it saw:\n{opened or '(nothing)'}\n{prompted or '(nothing)'}"
    )
