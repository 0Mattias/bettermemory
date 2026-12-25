"""What a forget has to reach beyond the rows that name the memory.

The probe is a made-up word, as in `test_forget`: the store's files are
searched for its bytes, before the forget (it is there) and after it.
"""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory.events import Recorder
from bettermemory.hook import run_audit
from bettermemory.models import LinkType, MemoryLink
from bettermemory.recall import WORDS

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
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
        done = await h.write(OPPOSITE, review={"standing": 0.9, "said": said})
    else:
        plain = h.seed(OPPOSITE)
        args = {"id": plain, "category": "ambient", "said": said}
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
    stand_ins = [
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
    h.recorder.record("search", returned=[], query="nothing of it")
    for prompt in prompts:
        h.recorder.record("search", returned=[], query=prompt)
    memory = h.seed("Policy: flies, cpp, docker-compose, uber and one CVE.")
    await _remove(h, memory)
    assert _preview_rows(h) == ["nothing of it", *[None] * len(prompts)]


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
    audit = {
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
