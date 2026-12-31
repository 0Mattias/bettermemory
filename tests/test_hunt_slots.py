"""What a `key:` slot holds and what a write to one may take away: whose slot
it is, what the reply says of the value it replaced, and the ways a slot
could hide a memory that has nothing to do with it."""

from __future__ import annotations

from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import _handlers, standing
from bettermemory.brief_select import _values
from bettermemory.admission import EVERY_RECORD, Admission
from bettermemory.conflicts import ConflictQueue
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.membership import SESSION_BRIEF
from bettermemory.origin import Origin
from bettermemory.rules import RuleView

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout

SHOP = "Shop rollout: payments done, search still open."
BLOG = "Blog rollout: theme done, comments still open."


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _stand(h: Harness, folder: Path) -> None:
    """Send the next writes from `folder`, which is in no repository."""
    folder.mkdir(parents=True, exist_ok=True)
    here = Origin(cwd=str(folder))
    h.monkeypatch.setattr(_handlers, "capture_origin", lambda *a, **k: here)


def _bodies(h: Harness) -> set[str]:
    return {memory.body.strip() for memory in h.store.load_all()}


# ---- whose slot it is ------------------------------------------------------


async def test_one_key_in_two_plain_folders_is_two_slots(
    h: Harness, tmp_path: Path
) -> None:
    novel = "Novel: chapter 7 is drafted, Mara's letter still has no reply."
    taxes = "Tax return: forms collected, waiting for the bank letter."
    _stand(h, tmp_path / "novel")
    first = await h.write(novel, scopes=["key:wip"])
    _stand(h, tmp_path / "taxes")
    second = await h.write(taxes, scopes=["key:wip"])
    assert second["status"] == "committed" and second["id"] != first["id"]
    assert "replaced" not in second and _bodies(h) == {novel, taxes}
    _stand(h, tmp_path / "novel")
    third = await h.write("Novel: chapter 8 is drafted.", scopes=["key:wip"])
    assert third["id"] == first["id"]
    assert _bodies(h) == {"Novel: chapter 8 is drafted.", taxes}


async def test_a_value_comes_back_beside_another_folders(
    h: Harness, tmp_path: Path
) -> None:
    _stand(h, tmp_path / "novel")
    novel = await h.write("Novel: chapter 7 is drafted.", scopes=["key:wip"])
    gone = {"id": novel["id"], "reason": "a test", "restorable": True}
    await call_tool(h.server, "memory_remove", gone)
    _stand(h, tmp_path / "taxes")
    taxes = await h.write("Tax return: forms collected.", scopes=["key:wip"])
    asked = {"action": "restore", "id": novel["id"]}
    restored = await call_tool(h.server, "memory_admin", asked)
    assert restored["status"] == "committed"
    assert _bodies(h) == {
        "Novel: chapter 7 is drafted.",
        "Tax return: forms collected.",
    }
    assert restored["id"] != taxes["id"]


async def test_a_rename_gives_two_named_projects_a_slot_each(h: Harness) -> None:
    await h.write(SHOP, scopes=["key:shop", "projects:shop"])
    await h.write(BLOG, scopes=["key:blog", "projects:blog"])
    for name in ("shop", "blog"):
        renamed = {"old_scope": f"key:{name}", "new_scope": "key:status"}
        await call_tool(h.server, "memory_admin", {"action": "rename_scope", **renamed})
    assert len(h.store.ids_scoped("key:status")) == 2


async def test_a_key_of_two_projects_named_by_their_scopes_is_two_slots(
    h: Harness,
) -> None:
    shop = await h.write(SHOP, scopes=["key:status", "projects:shop"])
    blog = await h.write(BLOG, scopes=["key:status", "projects:blog"])
    assert blog["status"] == "committed" and blog["id"] != shop["id"]
    assert _bodies(h) == {SHOP, BLOG}
    caller = resolve_caller(h.store, h.config, str(Path.cwd()))
    admission = Admission.of(SESSION_BRIEF, caller)
    values = _values(
        h.store,
        admission,
        RuleView(admission, h.store),
        frozenset(),
        datetime.now(timezone.utc),
    )
    assert values is not None and {m.id for m in values} == {shop["id"], blog["id"]}


async def test_the_scope_that_names_the_project_itself_changes_no_slot(
    h: Harness,
) -> None:
    assert h.home.project is not None
    caller = resolve_caller(h.store, h.config, str(Path.cwd()))
    name = caller.model.project(h.home.project).name
    first = await h.write(SHOP, scopes=["key:status", f"projects:{name}"])
    second = await h.write(BLOG, scopes=["key:status"])
    assert second["id"] == first["id"] and _bodies(h) == {BLOG}


async def test_an_update_cannot_move_a_value_into_a_held_slot(h: Harness) -> None:
    await h.write(SHOP, scopes=["key:status", "projects:shop"])
    blog = await h.write(BLOG, scopes=["key:status", "projects:blog"])
    with pytest.raises(ToolError, match="is the slot of the memory"):
        await call_tool(
            h.server,
            "memory_update",
            {"id": blog["id"], "scopes": ["key:status", "projects:shop"]},
        )


# ---- what the reply says of it ---------------------------------------------


async def test_a_reply_says_what_the_write_replaced(h: Harness) -> None:
    first = await h.write(SHOP, scopes=["key:status"])
    assert "replaced" not in first
    second = await h.write(BLOG, scopes=["key:status"])
    assert second["id"] == first["id"] and second["replaced"]["text"] == SHOP
    again = await h.write(BLOG, scopes=["key:status"])
    assert again["status"] == "committed" and "replaced" not in again


async def test_a_value_that_waits_for_the_user_is_not_quoted(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    await h.write(SHOP, scopes=["key:status"])
    monkeypatch.setattr(type(h.store), "outside_withheld", lambda _s, ids: set(ids))
    second = await h.write(BLOG, scopes=["key:status"])
    assert second["replaced"]["text"] is None


# ---- what a value under a key takes out of force ---------------------------


async def test_a_passing_note_under_a_key_retires_no_lasting_fact(h: Harness) -> None:
    port = await h.write("The staging API listens on port 8080.")
    note = await h.write(
        "Load test: moved the staging API to port 9090 while measuring.",
        scopes=["key:wip"],
    )
    assert note["status"] == "committed" and "supersedes" not in note
    assert [row["id"] for row in note["conflicts_filed"]] == [port["id"]]
    await h.write("Load test finished, writing the report.", scopes=["key:wip"])
    entry = in_force(h.store, [port["id"]], EVERY_RECORD)[port["id"]]
    assert not entry.history


async def test_a_value_under_a_key_replaces_what_the_call_names(h: Harness) -> None:
    port = await h.write("The staging API listens on port 8080.")
    moved = await h.write(
        "The staging API moved to port 9090.",
        scopes=["key:staging-port"],
        supersedes=[port["id"]],
    )
    assert [row["id"] for row in moved["supersedes"]] == [port["id"]]
    assert in_force(h.store, [port["id"]], EVERY_RECORD)[port["id"]].history


async def test_a_change_under_a_key_still_needs_the_words_for_a_rule(
    h: Harness,
) -> None:
    rule = h.seed_rule("Deploys run on the Render host.")
    refused = await h.write(
        "Deploys moved to the Hetzner host.", scopes=["key:deploy-target"]
    )
    assert refused["status"] == "refused_standing"
    assert [line["id"] for line in refused["standing"]] == [rule]


# ---- which rule the user's words change ------------------------------------

BILLING = "Never deploy the billing service on Fridays."
SEARCH = "Never deploy the search service on Fridays."
NOW = "You may deploy the search service on Fridays now."


async def test_the_users_words_retire_no_rule_the_call_does_not_name(
    h: Harness,
) -> None:
    rule = h.seed_rule(BILLING)
    new = "Always deploy the search service on Fridays."
    said = {"standing": 0.9, "said": "always deploy search on Fridays"}
    refused = await h.write(new, review=said)
    assert refused["status"] == "refused_standing"
    assert [(row["id"], row["text"]) for row in refused["standing"]] == [
        (rule, BILLING)
    ]
    assert '"update"' in refused["hint"] and '"unrelated"' in refused["hint"]
    done = await h.write(new, review={**said, "relation": {rule: "unrelated"}})
    assert done["status"] == "committed" and "supersedes" not in done
    assert set(standing.guarded_ids(h.store, [rule, done["id"]])) == {rule, done["id"]}


async def test_the_words_replace_the_rule_the_call_names_and_no_other(
    h: Harness,
) -> None:
    billing, search = h.seed_rule(BILLING), h.seed_rule(SEARCH)
    said = {"standing": 0.9, "said": "you may deploy search on Fridays"}
    both = await h.write(NOW, review=said)
    assert {row["id"] for row in both["standing"]} == {billing, search}
    one = await h.write(NOW, review={**said, "relation": {search: "update"}})
    assert one["status"] == "refused_standing"
    assert [row["id"] for row in one["standing"]] == [billing]
    done = await h.write(
        NOW, review={**said, "relation": {search: "update", billing: "unrelated"}}
    )
    assert done["supersedes"] == [
        {"id": search, "evidence": "review", "summary": SEARCH}
    ]
    assert standing.guarded_ids(h.store, [billing, search]) == [billing]


async def test_an_update_names_the_rule_the_words_change_too(h: Harness) -> None:
    rule = h.seed_rule(BILLING)
    own = h.seed_rule("Deploys of the search service wait for a review.")
    edit = {
        "id": own,
        "content": "Always deploy the search service on Fridays.",
        "standing": 0.9,
        "said": "always deploy search on Fridays",
    }
    refused = await call_tool(h.server, "memory_update", edit)
    assert refused["status"] == "refused_standing"
    assert [row["id"] for row in refused["standing"]] == [rule]
    done = await call_tool(
        h.server, "memory_update", {**edit, "review": {"relation": {rule: "update"}}}
    )
    assert done["supersedes"] == [
        {"id": rule, "evidence": "review", "summary": BILLING}
    ]


async def test_a_filed_pair_of_a_slot_asks_for_no_link_and_a_dismissed_one_is_quiet(
    h: Harness,
) -> None:
    await h.write("The staging API listens on port 8080.")
    note = await h.write(
        "Moved the staging API to port 9090 while measuring.", scopes=["key:wip"]
    )
    assert "supersedes" not in note["hint"]
    queue = ConflictQueue(h.store)
    queue.resolve(
        note["conflicts_filed"][0]["pair_id"], status="dismissed", note="both hold"
    )
    again = await h.write(
        "Moved the staging API to port 9091 while measuring.", scopes=["key:wip"]
    )
    assert again["status"] == "committed" and "conflicts_filed" not in again


async def test_a_dismissed_pair_the_call_names_is_not_reported_as_filed(
    h: Harness,
) -> None:
    port = await h.write("The billing service listens on port 9090 in every region.")
    said: dict[str, Any] = {
        "review": {"relation": {port["id"]: "conflict"}},
        "scopes": ["key:load"],
    }
    first = await h.write("Billing load test runs against port 8088.", **said)
    ConflictQueue(h.store).resolve(
        first["conflicts_filed"][0]["pair_id"], status="dismissed", note="both hold"
    )
    again = await h.write("Billing load test runs against port 8099.", **said)
    assert again["status"] == "committed" and "conflicts_filed" not in again


# ---- a slot that came to hold several values --------------------------------

PHASE_ONE = "Alpha rollout stands at phase one."
PHASE_TWO = "Alpha rollout stands at phase two."
OLDER = "Alpha rollout waits for the budget."


def _current(h: Harness, ids: list[str]) -> list[str]:
    forced = in_force(h.store, ids, EVERY_RECORD)
    return [i for i in ids if not forced[i].history]


async def test_a_write_leaves_a_slot_with_one_value(h: Harness) -> None:
    older = await h.write(OLDER, scopes=["key:alpha"])
    newer = await h.write(PHASE_ONE, scopes=["key:rollout"])
    h.store.rename_scope("key:alpha", "key:rollout")
    done = await h.write(PHASE_TWO, scopes=["key:rollout"])
    ids = [older["id"], newer["id"]]
    assert done["id"] in ids and _current(h, ids) == [done["id"]]
    (row,) = done["supersedes"]
    assert row["evidence"] == "key" and row["id"] != done["id"]
    assert {row["summary"], done["replaced"]["text"]} == {OLDER, PHASE_ONE}


async def test_a_restored_value_does_not_stand_beside_the_next(h: Harness) -> None:
    old = await h.write(PHASE_ONE, scopes=["key:rollout"])
    h.store.tombstone(old["id"], reason="over")
    new = await h.write(OLDER, scopes=["key:rollout"])
    assert new["id"] != old["id"]
    h.store.restore(old["id"])
    done = await h.write(PHASE_TWO, scopes=["key:rollout"])
    assert _current(h, [old["id"], new["id"]]) == [done["id"]]


async def test_a_rule_that_shares_a_slot_stays_in_force(h: Harness) -> None:
    rule = await h.write(
        "Alpha never ships without a review.",
        scopes=["key:alpha"],
        review={"standing": 0.9},
    )
    await h.write(PHASE_ONE, scopes=["key:rollout"])
    memory = h.store.load_one(rule["id"])
    h.store.put_memory(memory.model_copy(update={"scopes": ["key:rollout"]}))
    done = await h.write(PHASE_TWO, scopes=["key:rollout"])
    assert done["status"] == "committed" and "supersedes" not in done
    assert standing.guarded_ids(h.store, [rule["id"]]) == [rule["id"]]


async def test_another_projects_memory_takes_no_slots_value_away(
    h: Harness, tmp_path: Path
) -> None:
    first = await h.write(PHASE_ONE, scopes=["key:rollout"])
    there = resolve_caller(h.store, h.config, str(checkout(tmp_path / "other")))
    h.store.write(
        content="Beta follows alpha's rollout.",
        scopes=["tools"],
        home=there.home(),
        links=[{"type": "supersedes", "target_id": first["id"]}],
    )
    second = await h.write(PHASE_TWO, scopes=["key:rollout"])
    assert second["id"] == first["id"] and PHASE_ONE not in _bodies(h)


async def test_a_slot_with_more_values_than_links_can_name_takes_the_next(
    h: Harness,
) -> None:
    """A merge or an older store can leave any number; no write is refused."""
    first = await h.write(PHASE_ONE, scopes=["key:rollout"])
    memory = h.store.load_one(first["id"])
    assert memory.origin is not None
    home = resolve_caller(h.store, h.config, memory.origin.cwd)
    ids = [
        h.store.write(
            content=f"Alpha rollout note {n}.",
            scopes=["key:rollout"],
            origin=memory.origin,
            home=home.home(),
        ).id
        for n in range(70)
    ]
    done = await h.write(PHASE_TWO, scopes=["key:rollout"])
    assert done["status"] == "committed"
    # The newest is the slot's holder; the ones before it go sixteen a write.
    assert done["id"] == ids[-1]
    assert [row["id"] for row in done["supersedes"]] == ids[-2:-18:-1]
    for n in range(4):
        again = await h.write(f"{PHASE_TWO} Day {n}.", scopes=["key:rollout"])
        assert again["status"] == "committed"


# ---- disagreements of a slot ------------------------------------------------


def _db(port: int) -> str:
    return f"The staging database listens on port {port}."


async def test_a_slots_new_value_is_not_disputed_for_its_old_one(h: Harness) -> None:
    await h.write(_db(5433))
    filed = await h.write(_db(5434), scopes=["key:staging-db"])
    assert len(filed["conflicts_filed"]) == 1
    again = await h.write(_db(5435), scopes=["key:staging-db"])
    assert len(again["conflicts_filed"]) == 1
    (pair,) = ConflictQueue(h.store).pending()
    assert "5435" in pair.summary_a + pair.summary_b
    settled = await h.write(_db(5433), scopes=["key:staging-db"])
    assert settled["status"] == "committed" and "conflicts_filed" not in settled
    assert h.store.pending_conflict_pairs() == []


# ---- a repeat of another kind ----------------------------------------------


async def test_a_confirmed_hunch_is_told_how_to_become_a_fact(h: Harness) -> None:
    guess = await h.write(
        "The flaky login test may be caused by the clock mock.", category="hunch"
    )
    res = await h.write("The flaky login test is caused by the clock mock.")
    assert res["status"] == "duplicate"
    call = f'memory_update(id="{guess["id"]}", content=<this body>, category="fact")'
    assert "hunch" in res["hint"] and call in res["hint"]
    await call_tool(h.server, "memory_update", {"id": guess["id"], "category": "fact"})
    again = await h.write("The flaky login test is caused by the clock mock.")
    assert again["status"] == "duplicate" and "hunch" not in again["hint"]


async def test_a_claim_about_the_user_stored_as_a_fact_is_replaced(h: Harness) -> None:
    claim = "Robin prefers commit messages written in German."
    fact = (await h.write(claim, acknowledge_user_claim=True))["id"]
    res = await h.write(claim, category="user-inference")
    assert res["status"] == "duplicate"
    assert f'supersedes=["{fact}"]' in res["hint"]
    done = await h.write(claim, category="user-inference", supersedes=[fact])
    assert done["status"] == "committed"
    again = await h.write(claim, category="user-inference")
    assert again["status"] == "duplicate" and "supersedes" not in again["hint"]


async def test_a_value_that_names_another_project_keeps_its_slot(h: Harness) -> None:
    """The scope the refusal suggests makes it that project's value, and the
    one the key holds here would stay beside it for good."""
    await h.write("The shop takes cards through Stripe.", scopes=["projects:shop"])
    held = (await h.write("The rewrite is at step one.", scopes=["key:status"]))["id"]
    value = "The rewrite waits for the shop release."
    res = await h.write(value, scopes=["key:status"])
    assert res["status"] == "scope_mismatch"
    assert "what the key holds here stays" in res["hint"]
    done = await h.write(value, scopes=["key:status"], acknowledge_scope_mismatch=True)
    assert done["id"] == held
    plain = await h.write(value, scopes=["status"])
    assert plain["status"] == "scope_mismatch" and "the key" not in plain["hint"]


async def test_a_rule_stored_as_a_fact_is_told_how_to_become_one(h: Harness) -> None:
    text = "Deploys go out from the tools folder."
    fact = await h.write(text)
    res = await h.write(text, review={"standing": 1.0})
    call = f'memory_update(id="{fact["id"]}", standing=1)'
    assert res["status"] == "duplicate" and call in res["hint"]
    await call_tool(h.server, "memory_update", {"id": fact["id"], "standing": 1})
    assert standing.guarded_ids(h.store, [fact["id"]]) == [fact["id"]]
    again = await h.write(text, review={"standing": 1.0})
    assert again["status"] == "duplicate" and call not in again["hint"]
