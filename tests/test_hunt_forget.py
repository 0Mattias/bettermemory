"""What a forget has to reach beyond the rows that name the memory.

The probe is a made-up word, as in `test_forget`: the store's files are
searched for its bytes, before the forget (it is there) and after it.
"""

from __future__ import annotations

import json
import os
import random
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator, Sequence
from contextlib import contextmanager
from datetime import timedelta
from pathlib import Path
from typing import Any

import pytest

from bettermemory import standing, store_forget
from bettermemory.audit_export import redact_payload
from bettermemory.events import Recorder
from bettermemory.hook import run_audit
from bettermemory.identity import Actor
from bettermemory.log import ERASED
from bettermemory.mirror_format import memory_filename, tombstone_filename
from bettermemory.models import LinkType, MemoryLink, generate_ulid
from bettermemory.recall import WORDS
from bettermemory.rollback import apply_rollback, plan_rollback
from bettermemory.store import Store, resolve_keys_dir

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .conftest import shielded_child_env
from .test_forget import WORD, _bytes_with

RULE = "Always sign commits in the ledger repository."
OPPOSITE = "Never sign commits in the ledger repository."


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    WORDS.clear()
    yield
    WORDS.clear()


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


async def _remove(h: Harness, memory_id: str, **args: Any) -> dict[str, Any]:
    done = await call_tool(h.server, "memory_remove", {"id": memory_id, **args})
    assert done["removed"] == memory_id, done
    return done


@pytest.mark.parametrize("door", ["memory_write", "memory_update"])
async def test_the_words_a_rule_was_changed_with_go_with_the_new_rule(
    h: Harness, door: str
) -> None:
    """The user's words for a change usually say the new rule. The guard's
    row names the rule they replaced, and the one they made too."""
    said = f"stop signing in the ledger repository, says {WORD}"
    old = h.seed_rule(RULE)
    if door == "memory_write":
        named = {"standing": 0.9, "said": said, "relation": {old: "update"}}
        done = await h.write(OPPOSITE, review=named)
    else:
        plain = h.seed(OPPOSITE)
        args: dict[str, Any] = {"id": plain, "category": "ambient", "said": said}
        args["review"] = {"relation": {old: "update"}}
        done = await call_tool(h.server, door, args)
    assert done["status"] == "committed", done
    (row,) = h.events("standing_guard")
    assert (row["standing"], row["by"], row["said"]) == ([old], done["id"], said)
    assert _bytes_with(h.root)

    await _remove(h, done["id"], said="forget that rule about the ledger")
    assert _bytes_with(h.root) == {}
    assert h.store.log_verify()["status"] == "ok"
    left = h.events("standing_guard")[0]
    assert left["standing"] == [old] and "said" not in left


async def test_the_words_a_restore_took_go_with_the_restored_memory(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    new = h.store.write(
        content=OPPOSITE,
        scopes=["tools"],
        links=[MemoryLink(type=LinkType.SUPERSEDES, target_id=old)],
        home=h.home,
    ).id
    h.store.tombstone(new, reason="undone")
    args = {"action": "restore", "id": new, "said": f"bring back what {WORD} said"}
    await call_tool(h.server, "memory_admin", args)
    assert _bytes_with(h.root)
    await _remove(h, new)
    assert _bytes_with(h.root) == {}


def _preview_rows(h: Harness) -> list[str | None]:
    """The preview of each prompt and search on the log, None where a row
    lost it; each keeps the hash and the length."""
    stand_ins: list[Any] = [
        row.get("probe_query") or row.get("query")
        for kind in ("turn_audited", "recall_held", "search")
        for row in h.events(kind)
    ]
    assert all(s["hash"] and s["len"] for s in stand_ins)
    return [s.get("preview") for s in stand_ins]


@pytest.mark.parametrize(
    "prompt",
    [
        f"{WORD} pays the staging bill, remember that",
        f"the staging bill goes to {WORD}",
        # Cut inside the word at 32 characters.
        f"please note down for later: {WORD} pays",
        # Every word of it is common in this store.
        "the staging bill is paid",
        # The one word that says it, though the rest of the store has it too.
        "vault",
    ],
)
async def test_the_start_of_the_prompt_that_stated_it_goes(
    h: Harness, prompt: str
) -> None:
    """The rows of a prompt and of a search made before the save name no
    memory. The prompt is what the user calls their own words."""
    h.seed("The vault opens at nine, and staging has a bill of its own.")
    h.recorder.record("turn_audited", verdict="no_signal", probe_query=prompt)
    h.recorder.record("recall_held", cause="no_signal", probe_query=prompt)
    h.recorder.record("search", returned=[], query=prompt)
    memory = h.seed(f"{WORD} pays the staging bill from the vault.")
    assert _preview_rows(h) == [prompt[:32]] * 3

    await _remove(h, memory)
    assert _preview_rows(h) == [None] * 3
    assert _bytes_with(h.root) == {}
    assert h.store.log_verify()["status"] == "ok"


async def test_a_word_is_known_in_another_spelling(h: Harness) -> None:
    """Rows without such a word are passed over by the first letters of their
    words, so each fold of the tokenizer is one that could be missed."""
    prompts = ["Policies?", "a FLY", "c++", "docker_compose", "Über uns", "the CVEs"]
    prompts.append("2.4KB")
    h.recorder.record("search", returned=[], query="nothing of it")
    for prompt in prompts:
        h.recorder.record("search", returned=[], query=prompt)
    memory = h.seed("Policy: 1.6KB, flies, cpp, docker-compose, uber and one CVE.")
    await _remove(h, memory)
    assert _preview_rows(h) == ["nothing of it", *[None] * len(prompts)]


async def test_a_start_cut_in_a_words_ending_goes(h: Harness) -> None:
    """The index keeps a word's stem, and 32 characters can end behind it."""
    prompts = [
        "please note for us that invoices are late",
        "please note for a while: deploying is late",
    ]
    assert [p[:32].split()[-1] for p in prompts] == ["invoices", "deployi"]
    for prompt in prompts:
        h.recorder.record("search", returned=[], query=prompt)
    memory = h.seed("Invoices and deploying wait for Dana.")
    await _remove(h, memory)
    assert _preview_rows(h) == [None, None]


async def test_a_prompt_about_something_else_keeps_its_start(h: Harness) -> None:
    """One word the rest of the store uses too says nothing of the
    forgotten memory."""
    h.seed("Deploys go out on Tuesday.")
    prompt = "who approves the next deploy?"
    h.recorder.record("turn_audited", verdict="no_signal", probe_query=prompt)
    memory = h.seed(f"The deploy key lies under the {WORD} mat.")
    await _remove(h, memory)
    assert _preview_rows(h) == [prompt]


async def test_a_refused_first_try_goes_with_the_memory(h: Harness) -> None:
    """The refused call quotes the text and names no memory, since none was
    written."""
    text = f"{WORD.title()} prefers the blue build lane."
    refused = await h.write(text, scopes=[f"{WORD}-team"])
    assert refused["status"] != "committed", refused
    assert _bytes_with(h.root)
    done = await h.write(
        text, scopes=[f"{WORD}-team"], acknowledge_user_claim=True, force=True
    )
    assert done["status"] == "committed", done
    await _remove(h, done["id"])
    assert _bytes_with(h.root) == {}
    assert h.events("write")[0]["status"] == refused["status"]


async def test_a_renamed_scope_goes_with_the_last_memory_in_it(h: Harness) -> None:
    memory = h.store.write(content="The billing alias.", scopes=[f"{WORD}-team"]).id
    args = {
        "action": "rename_scope",
        "old_scope": f"{WORD}-team",
        "new_scope": "billing",
    }
    await call_tool(h.server, "memory_admin", args)
    (row,) = h.events("rename_scope")
    assert row["old"] == f"{WORD}-team"
    await _remove(h, memory)
    assert _bytes_with(h.root) == {}


async def test_the_words_of_a_change_an_earlier_build_recorded_go(h: Harness) -> None:
    """Its guard row names only the rule that was replaced."""
    old = h.seed_rule(RULE)
    session = h.state.session_id
    new = h.store.write(
        content=f"{OPPOSITE} {WORD}", scopes=["tools"], session=session
    ).id
    said = f"never sign commits in the ledger, {WORD} said so"
    h.recorder.record(
        "standing_guard",
        door="memory_write",
        standing=[old],
        said=said,
        said_checked=True,
    )
    await _remove(h, new)
    assert _bytes_with(h.root) == {}


async def test_the_prompt_that_asks_for_a_forget_leaves_no_words_of_it(
    h: Harness,
) -> None:
    """The Stop writes its row about that prompt when the memory is gone. The
    prompt hook's row of it has lost its text by then, and the Stop's never
    gets any; the hash stays, by which a second Stop finds the first."""
    h.seed("The tests run on the staging box.")
    memory = h.seed(f"{WORD} pays the staging bill.")
    prompt = f"forget that {WORD} pays the bill"
    session = "3f0c8c5e-0b2a-4b7e-9a11-0c6f0a7d2e44"
    hook_rows = Recorder(store=h.store, session_id=session)
    hook_rows.record("recall_held", cause="no_signal", probe_query=prompt)
    await _remove(h, memory)
    assert _bytes_with(h.root) == {}
    audit: dict[str, Any] = {
        "user_message": prompt,
        "assistant_response": "Gone.",
        "session_id": session,
        "config": h.config,
        "store": h.store,
    }
    run_audit(**audit)
    run_audit(**audit)
    assert _bytes_with(h.root) == {}
    first, again = h.events("turn_audited")
    assert set(first["probe_query"]) == {"hash", "len"}
    assert again["repeat"] is True
    # The next prompt says nothing of it and keeps its start.
    hook_rows.record("recall_held", cause="no_signal", probe_query="run the tests")
    run_audit(**{**audit, "user_message": "run the tests"})
    assert h.events("turn_audited")[-1]["probe_query"]["preview"] == "run the tests"


# -- the file itself ----------------------------------------------------------


def _erased_seq(store: Store) -> int:
    return max(row.seq for row in store.log_rows() if row.kind == ERASED)


@contextmanager
def _no_rewrite(store: Store) -> Iterator[None]:
    """VACUUM fails, as it does on a disk without room for the copy: it
    attaches a file of its own, which this refuses."""
    store.conn.set_authorizer(
        lambda action, *_: (
            sqlite3.SQLITE_DENY
            if action == sqlite3.SQLITE_ATTACH
            else sqlite3.SQLITE_OK
        )
    )
    try:
        yield
    finally:
        store.conn.set_authorizer(None)


def test_no_copy_sqlite_made_of_a_moved_row_outlives_a_forget(tmp_path: Path) -> None:
    """SQLite leaves a row's old bytes in the unused part of a page when it
    moves rows between pages, ``secure_delete`` or not. These writes leave
    one of the search index, with every word of a memory in it, that the
    eleventh forget didn't reach while only the first rewrote the file."""
    draw = random.Random(1)
    words = (
        "deploy staging vault region build cache worker queue schema index token "
        "header limit budget owner review"
    ).split()
    held: dict[int, str] = {}
    store = Store(tmp_path / "s")

    def body(n: int) -> str:
        text = [draw.choice(words) for _ in range(draw.randrange(8, 90))]
        text.insert(draw.randrange(len(text)), f"gnu{n}x")
        return " ".join(text)

    def add(n: int) -> None:
        held[n] = store.write(content=body(n), scopes=["x"]).id

    def edit() -> None:
        n = draw.choice(sorted(held))
        memory = store.show(held[n])
        store.update(memory.model_copy(update={"body": body(n)}))

    for n in range(60):
        add(n)
        edit()
    for n in range(60, 72):
        gone = draw.choice(sorted(held))
        assert store.forget([held.pop(gone)]).cleared
        assert _bytes_with(tmp_path, f"gnu{gone}x") == {}, n
        assert int(store.meta()["forgotten_rewritten"]) == _erased_seq(store)
        add(n)
        edit()
        edit()
    store.close()


@pytest.mark.parametrize("again", ["open", "prune", "forget_pruned"])
def test_a_rewrite_that_failed_is_made_up_for(tmp_path: Path, again: str) -> None:
    """The memory is forgotten and its text stands in pages an earlier build
    freed. The user frees some disk space, and starts bettermemory again or
    runs the prune again, which finds nothing to prune."""
    store = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} " + "filler " * 400, scopes=["x"])
    store.conn.execute("PRAGMA secure_delete = OFF")
    for n in range(20):
        text = f"{WORD}{n} " * 900
        store.update(store.show(memory.id).model_copy(update={"body": text}))
    store.tombstone(memory.id, reason="x")
    store.conn.execute("PRAGMA secure_delete = ON")
    with _no_rewrite(store):
        done = store.forget([memory.id])
    assert not done.cleared
    assert _bytes_with(tmp_path)

    if again == "open":
        path = store.path
        store.close()
        Store.open(path).close()  # A reader's open owes nothing.
        assert _bytes_with(tmp_path)
        store = Store.open(path, allow_rekey=True)
    elif again == "prune":
        assert store.prune_tombstones(timedelta(days=1)) == []
    else:
        assert store.forget_pruned() == []
    assert _bytes_with(tmp_path) == {}
    assert int(store.meta()["forgotten_cut"]) == _erased_seq(store)
    store.close()


async def test_the_reply_says_why_words_can_still_stand(h: Harness) -> None:
    memory = h.seed(f"{WORD} pays the staging bill.")
    with _no_rewrite(h.store):
        done = await _remove(h, memory)
    assert done["forgotten"] is True
    assert "authorization denied" in done["pending"]
    assert "Another connection" not in done["pending"]
    assert "pending" not in await _remove(h, h.seed("The vault opens at nine."))


def test_a_rewrite_keeps_the_digest(tmp_path: Path) -> None:
    """To build it again takes most of a forget's time in a large store."""
    store = Store(tmp_path / "s")
    ids = [store.write(content=f"record {n}", scopes=["x"]).id for n in range(9)]
    for memory_id in ids[:4]:
        store.tombstone(memory_id, reason="x")
    store.digest_mark()
    held = store.conn.execute("SELECT value FROM digest_state WHERE key = 'mac'")
    before = held.fetchone()
    store.forget([ids[1]])
    assert (
        store.conn.execute(
            "SELECT value FROM digest_state WHERE key = 'mac'"
        ).fetchone()
        == before
    )
    assert store.digest_mark() is not None
    store.close()


# -- copies of the store that stopped commands leave --------------------------


@pytest.fixture
def scratch_root(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The system's temporary directory, for this test alone."""
    root = tmp_path / "scratch"
    root.mkdir()
    monkeypatch.setenv("TMPDIR", str(root))
    monkeypatch.setattr(tempfile, "tempdir", str(root))
    return root


_READS = """
import os, sys
from bettermemory.store import Store
store = Store.open(sys.argv[1], keys_dir=sys.argv[2], read_only=True)
assert store.log_verify()["status"] == "ok"
os.kill(os.getpid(), 9)
"""


@pytest.mark.skipif(os.name != "posix", reason="an open file keeps its name there")
def test_a_command_that_is_ended_leaves_no_copy_of_the_store(
    tmp_path: Path, scratch_root: Path
) -> None:
    store = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} is private.", scopes=["x"])
    keys = resolve_keys_dir()
    store.close()
    env = shielded_child_env()
    env["TMPDIR"] = str(scratch_root)
    ended = subprocess.run(
        [sys.executable, "-c", _READS, str(store.path), str(keys)],
        env=env,
        capture_output=True,
    )
    assert ended.returncode == -9, ended.stderr
    assert list(scratch_root.iterdir()) == []
    # And one read here goes on after its copy has lost its name.
    reader = Store.open(store.path, read_only=True)
    assert list(scratch_root.iterdir()) == []
    assert reader.show(memory.id).body.startswith(WORD)
    assert reader.log_verify()["status"] == "ok"
    reader.close()


def _dead_pid() -> int:
    ended = subprocess.Popen([sys.executable, "-c", ""])
    ended.wait()
    return ended.pid


@pytest.mark.parametrize("when", ["forget", "open", "read"])
def test_what_stopped_commands_left_is_removed(
    tmp_path: Path, scratch_root: Path, when: str
) -> None:
    """A copy of a command that still runs, one an earlier build may still
    read, and everything that isn't such a copy stay."""
    store = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} is private.", scopes=["x"])
    dead, alive = _dead_pid(), os.getpid()
    day_old = time.time() - 90_000
    left = [
        f"bettermemory-read-{dead}-abcd_123",
        f"bettermemory-backup-{dead}-abcd_123",
        f"bettermemory-dry-run-{dead}-abcd_123",
        "bettermemory-read-old_1234",
    ]
    kept = [
        f"bettermemory-read-{alive}-abcd_123",
        "bettermemory-read-new_1234",
        f"bettermemory-other-{dead}-abcd_123",
        f"bettermemory-read-{dead}-abcd_123-mine",
    ]
    for name in left + kept:
        (scratch_root / name).mkdir()
        (scratch_root / name / "memory.sqlite").write_text(WORD)
    os.utime(scratch_root / "bettermemory-read-old_1234", (day_old, day_old))
    beside = store.path.parent / ".memory.sqlite.restore-abcd_123.tmp"
    beside.write_text(WORD)

    if when == "forget":
        store.forget([memory.id])
        assert _bytes_with(store.path.parent) == {}
    else:
        store.close()
        Store.open(
            store.path, allow_rekey=when == "open", read_only=when == "read"
        ).close()
    assert sorted(p.name for p in scratch_root.iterdir()) == sorted(kept)
    assert beside.exists() is (when == "read")
    store.close()


# -- how long a forget keeps others waiting -----------------------------------


@pytest.mark.parametrize("many", [False, True])
def test_the_log_is_walked_before_the_lock_is_taken(tmp_path: Path, many: bool) -> None:
    """In a store of a year the walk took seconds for a hundred memories,
    and every other session's save failed meanwhile. Under the write lock
    only the rows past the walk are looked through."""
    store = Store(tmp_path / "s")
    ids = [
        store.write(content=f"{WORD} number {n}", scopes=["x"]).id
        for n in range(12 if many else 1)
    ]
    store.write(content="The vault opens at nine.", scopes=["x"])
    if many:
        for memory_id in ids:
            store.tombstone(memory_id, reason="x")
    last = max(row.seq for row in store.log_rows())
    said: list[str] = []
    store.conn.set_trace_callback(said.append)
    if many:
        assert sorted(store.prune_tombstones(timedelta(0))) == sorted(ids)
    else:
        store.forget(ids)
    store.conn.set_trace_callback(None)

    begin = next(i for i, sql in enumerate(said) if sql.startswith("BEGIN"))
    end = next(i for i, sql in enumerate(said) if sql.startswith("COMMIT"))
    walks = [
        re.search(r"FROM log WHERE seq > (\d+)", sql)
        for sql in said[begin:end]
        if "payload" in sql and "seq >" in sql
    ]
    assert walks and all(walk and int(walk[1]) >= last for walk in walks)
    assert _bytes_with(tmp_path) == {}
    assert store.log_verify()["status"] == "ok"
    store.close()


async def test_memory_remove_walks_the_log_before_it_takes_the_lock(
    h: Harness,
) -> None:
    """The tool opens the transaction itself, to ask again under the lock
    whether the memory changed."""
    memory = h.seed(f"The rack key is with {WORD}.")
    last = max(row.seq for row in h.store.log_rows())
    said: list[str] = []
    h.store.conn.set_trace_callback(said.append)
    await _remove(h, memory)
    h.store.conn.set_trace_callback(None)
    done = next(i for i, sql in enumerate(said) if "UPDATE log" in sql)
    begin = max(i for i, sql in enumerate(said[:done]) if sql.startswith("BEGIN"))
    walks = [
        int(walk[1])
        for sql in said[begin:]
        if sql.startswith("SELECT seq, kind, payload")
        and (walk := re.search(r"FROM log WHERE seq > (\d+)", sql))
    ]
    assert walks and all(seq >= last for seq in walks)
    assert _bytes_with(h.root) == {}


def test_what_is_written_after_the_walk_is_forgotten_too(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    store = Store(tmp_path / "s")
    other = Store(tmp_path / "s")
    rows = Recorder(store=other, session_id="another")
    store.write(content="The vault opens at nine.", scopes=["x"])
    memory = store.write(content="The rack key is with Dana.", scopes=["x"])
    rows.record("search", returned=[], query=f"who is {WORD}")
    walk = store_forget.look

    def then_edited(self: Store, ids: Sequence[str]) -> Any:
        found = walk(self, ids)
        text = f"The rack key is with {WORD}."
        other.update(other.show(memory.id).model_copy(update={"body": text}))
        rows.record("search", returned=[], query=f"{WORD} has the rack key")
        return found

    monkeypatch.setattr(store_forget, "look", then_edited)
    store.forget([memory.id])
    assert _bytes_with(tmp_path) == {}
    other.close()
    store.close()


# -- words that come back after the forget ------------------------------------


async def test_a_session_that_still_quotes_it_brings_no_word_back(h: Harness) -> None:
    """It was shown the memory before another session forgot it."""
    text = f"{WORD} pays the staging bill."
    memory, other = h.seed(text), h.seed("The vault opens at nine.")
    await _remove(h, memory)
    used = {
        "memory_ids": [memory, other],
        "outcome": "applied",
        "claim_excerpts": [text, "opens at nine"],
        "note": f"asked about {WORD}",
    }
    await call_tool(h.server, "memory_record_use", used)
    h.recorder.record("use", ids=[memory], attribution="hook", claim_excerpts=[text])
    assert _bytes_with(h.root) == {}
    first, second = h.events("use")
    assert (first["ids"], first["outcome"]) == ([memory, other], "applied")
    assert second["ids"] == [memory] and "claim_excerpts" not in second
    # A use of memories the store holds keeps its words.
    await call_tool(
        h.server,
        "memory_record_use",
        {**used, "memory_ids": [other], "claim_excerpts": ["opens at nine"]},
    )
    assert h.events("use")[-1]["claim_excerpts"] == ["opens at nine"]


# -- a rollback that was stopped ----------------------------------------------


def test_a_second_rollback_puts_back_what_a_stopped_one_uncovered(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Its removals are committed one by one, and the facts they uncover come
    back at the end, which a stopped run never reaches."""
    store = Store(tmp_path / "s")
    owner, rogue = Actor(client="claude-code"), Actor(client="rogue")
    facts = []
    for n in range(6):
        fact = store.write(
            content=f"Service {n} listens on {4000 + n}.", scopes=["x"], actor=owner
        )
        facts.append(fact.id)
        store.write(
            content=f"Service {n} listens on {9000 + n}.",
            scopes=["x"],
            actor=rogue,
            links=[MemoryLink(type=LinkType.SUPERSEDES, target_id=fact.id)],
        )
    # Held for good: no rollback uncovered it.
    other = store.write(content="The vault opens at ten.", scopes=["x"], actor=owner)
    fact = store.write(content="The vault opens at nine.", scopes=["x"], actor=owner)
    later = store.write(
        content="The vault opens at eight.",
        scopes=["x"],
        actor=owner,
        links=[MemoryLink(type=LinkType.SUPERSEDES, target_id=fact.id)],
    )
    store.tombstone(later.id, reason="rollback --by-actor: written by client=rogue2 (")
    assert standing.out_of_force(store) == {fact.id}

    def roll() -> None:
        apply_rollback(store, plan_rollback(store.load_all(), client="rogue"))

    remove, left = Store.tombstone, [4]

    def stopped(self: Store, *args: Any, **kwargs: Any) -> Any:
        if not left[0]:
            raise KeyboardInterrupt
        left[0] -= 1
        return remove(self, *args, **kwargs)

    monkeypatch.setattr(Store, "tombstone", stopped)
    with pytest.raises(KeyboardInterrupt):
        roll()
    monkeypatch.setattr(Store, "tombstone", remove)
    assert len(standing.out_of_force(store)) == 1 + 4
    roll()
    assert standing.out_of_force(store) == {fact.id}
    assert store.has_memory(other.id)
    store.close()


# -- the names of version 8's files -------------------------------------------

ID = "01m5k000000000000000000009"


@pytest.mark.parametrize(
    "name, exported",
    [
        (f"2026-12-25-dana-has-the-key-{ID}.md", f"2026-12-25-[redacted]-{ID}.md"),
        (
            f"/home/u/.claude-memory/.tombstones/2026-12-25-dana-{ID}.{ID.upper()}"
            ".tombstone.md",
            f"/home/u/.claude-memory/.tombstones/2026-12-25-[redacted]-{ID}."
            f"{ID.upper()}.tombstone.md",
        ),
        ("2024-01-02-an-older-name.md", "2024-01-02-[redacted].md"),
        ("explicit-statement", "explicit-statement"),
        ("README.md", "README.md"),
    ],
)
def test_the_log_export_names_no_word_of_an_old_files_name(
    name: str, exported: str
) -> None:
    for field in ("filename", "source", "name"):
        assert redact_payload({"put": {field: name}}) == {"put": {field: exported}}


async def test_a_forget_names_the_version_8_file_that_still_says_it(
    h: Harness,
) -> None:
    """The user upgraded. Version 8's files stay beside the store, the first
    words of the memory in the name, and no forget touches them."""
    kept = h.store.write(content=f"{WORD} pays the staging bill.", scopes=["x"])
    other = h.seed("The vault opens at nine.")
    old = memory_filename(kept)
    h.store.conn.execute(
        "UPDATE memories SET filename = ? WHERE id = ?", (old, kept.id)
    )
    (h.root / old).write_text(kept.body)
    aside = h.root / ".tombstones"
    aside.mkdir()
    (aside / tombstone_filename(old, kept.id)).write_text(kept.body)

    done = await _remove(h, kept.id)
    assert done["left_in_files"] == [
        str(h.root / old),
        str(aside / tombstone_filename(old, kept.id)),
    ]
    assert done["hint"].startswith("Version 8")
    assert set(_bytes_with(h.root)) == {Path(p).name for p in done["left_in_files"]}
    assert "left_in_files" not in await _remove(h, other)


def test_an_event_does_not_search_the_erased_rows_for_its_own_id(h: Harness) -> None:
    """Most events carry an id of their own (``event_id``) that is no memory's.
    Each was looked for in every ``erased`` row, under the write lock: 35 ms an
    event where forgets had cleared 60,000 rows."""
    gone = h.seed(f"{WORD} pays the staging bill.")
    h.store.forget([gone])
    ran: list[str] = []

    def record(**fields: Any) -> dict[str, Any]:
        ran.clear()
        h.store.record_event("prompt_recall", session="s", **fields)
        row = h.store.conn.execute(
            "SELECT payload FROM log ORDER BY seq DESC LIMIT 1"
        ).fetchone()
        return dict(json.loads(row[0]))

    record(event_id=generate_ulid(), query=WORD)
    h.store.conn.set_trace_callback(ran.append)
    assert WORD in str(record(event_id=generate_ulid(), query=WORD))
    assert ran and not [sql for sql in ran if ERASED in sql and "payload" in sql]
    # What was forgotten is still kept out, also by a later forget, here or on
    # another connection.
    h.store.conn.set_trace_callback(None)
    assert WORD not in str(record(ids=[gone], query=WORD))
    later = h.seed("The vault opens at nine.")
    with Store.open(h.store.path) as other:
        other.forget([later])
    assert WORD not in str(record(ids=[later], query=WORD))
