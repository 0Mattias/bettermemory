"""A rule in force holds against an edit, a restore and a move as it does
against a save."""

from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

import pytest

from bettermemory import cli, standing
from bettermemory.handlers.rules_broken import rules_broken
from bettermemory.location import resolve_caller
from bettermemory.models import Category, LinkType
from bettermemory.store import StandingAnswer

from ._mcp import call_tool
from ._review_rows import NO_SCORES, Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout

RULE = "Never deploy on Fridays."
AGAINST = "Deploys run on Fridays."
FACT = "Deploys take twelve minutes."
SAID = "friday deploys are fine from now on"


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    return Harness(tmp_path / "store", monkeypatch)


async def _update(h: Harness, memory_id: str, **kwargs: Any) -> dict[str, Any]:
    if "content" in kwargs:
        kwargs.setdefault("standing", 0)
        kwargs["review"] = {**NO_SCORES, **kwargs.get("review", {})}
        kwargs["review"].pop("standing")
    return await call_tool(h.server, "memory_update", {"id": memory_id, **kwargs})


def _body(h: Harness, memory_id: str) -> str:
    return h.store.load_one(memory_id).body.strip()


async def test_an_edit_that_breaks_a_rule_is_refused_as_a_save_is(h: Harness) -> None:
    rule, fact = h.seed_rule(RULE), h.seed(FACT)
    for refused in (await h.write(AGAINST), await _update(h, fact, content=AGAINST)):
        assert refused["status"] == "refused_standing"
        assert [(r["id"], r["text"]) for r in refused["standing"]] == [(rule, RULE)]
    assert _body(h, fact) == FACT


async def test_the_users_words_put_an_edited_fact_in_the_rules_place(
    h: Harness,
) -> None:
    rule, fact = h.seed_rule(RULE), h.seed(FACT)
    done = await _update(
        h,
        fact,
        content=AGAINST,
        said=SAID,
        review={"relation": {rule: "update"}},
    )
    assert done["status"] == "committed", done
    assert [(x.type, x.target_id) for x in h.store.load_one(fact).links] == [
        (LinkType.SUPERSEDES, rule)
    ]
    assert standing.guarded_ids(h.store, [rule]) == []


async def test_a_name_with_a_figure_in_it_is_a_value_of_a_rule(h: Harness) -> None:
    rule = h.seed_rule("Staging runs in eu-west-1.")
    refused = await h.write("Staging runs in us-east-1.")
    assert refused["status"] == "refused_standing"
    assert [r["id"] for r in refused["standing"]] == [rule]


async def test_an_edit_that_says_the_rule_is_about_something_else_goes_in(
    h: Harness,
) -> None:
    rule, fact = h.seed_rule(RULE), h.seed(FACT)
    answer = {"relation": {rule: "unrelated"}}
    done = await _update(h, fact, content=AGAINST, review=answer)
    assert done["status"] == "committed", done
    assert standing.guarded_ids(h.store, [rule]) == [rule]
    # It is not asked again: what the memory said of the rule before is no news.
    longer = f"{AGAINST} Nobody watches them."
    assert (await _update(h, fact, content=longer))["status"] == "committed"


async def test_an_edit_that_breaks_no_rule_is_not_held_up(h: Harness) -> None:
    h.seed_rule(RULE)
    fact = h.seed(FACT)
    done = await _update(h, fact, content="Deploys take nine minutes.")
    assert done["status"] == "committed" and "standing" not in done


async def test_a_guess_breaks_no_rule_until_it_is_made_a_fact(h: Harness) -> None:
    h.seed_rule(RULE)
    guess = h.store.write(
        content="Deploys may take twelve minutes.",
        scopes=["tools"],
        home=h.home,
        category=Category.HUNCH,
    ).id
    done = await _update(h, guess, content=AGAINST)
    assert done["status"] == "committed", done
    refused = await _update(h, guess, category="fact")
    assert refused["status"] == "refused_standing"
    assert h.store.load_one(guess).category == Category.HUNCH


async def test_a_restore_an_agent_asks_for_is_read_against_the_rules(
    h: Harness,
) -> None:
    old = h.seed(AGAINST)
    await call_tool(
        h.server, "memory_remove", {"id": old, "reason": "wrong", "restorable": True}
    )
    rule = h.seed_rule(RULE)
    ask = {"action": "restore", "id": old}
    refused = await call_tool(h.server, "memory_admin", ask)
    assert refused["status"] == "refused_standing"
    assert [(r["id"], r["text"]) for r in refused["standing"]] == [(rule, RULE)]
    assert not h.store.has_memory(old)
    done = await call_tool(h.server, "memory_admin", {**ask, "said": SAID})
    assert done["status"] == "committed" and h.store.has_memory(old)
    # The words brought it back and named no rule, so both stand, and it says so.
    assert [r["id"] for r in done["standing"]] == [rule]
    assert "still in force" in done["hint"]
    assert standing.guarded_ids(h.store, [rule]) == [rule]
    assert h.events("standing_guard")[-1]["said"] == SAID


async def test_a_restore_the_rules_allow_says_nothing_of_them(h: Harness) -> None:
    old = h.seed(FACT)
    await call_tool(
        h.server, "memory_remove", {"id": old, "reason": "wrong", "restorable": True}
    )
    h.seed_rule(RULE)
    ask = {"action": "restore", "id": old}
    done = await call_tool(h.server, "memory_admin", ask)
    assert done["status"] == "committed" and "standing" not in done


async def test_the_users_own_commands_do_as_told_and_name_the_rule(
    h: Harness,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    def bettermemory(*argv: str) -> str:
        monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
        cli.main()
        return capsys.readouterr().out

    rule, old = h.seed_rule(RULE), h.seed(AGAINST)
    h.store.tombstone(old, reason="no longer so")
    out = bettermemory("tombstones", "restore", old)
    assert h.store.has_memory(old)
    assert f'the opposite of the rule {rule}: "{RULE}"' in out
    there = resolve_caller(h.store, h.config, str(checkout(tmp_path / "other"))).home()
    moved = h.store.write(content=AGAINST, scopes=["tools"], home=there).id
    fine = h.store.write(content=FACT, scopes=["tools"], home=there).id
    to = ("--project", str(h.home.project))
    assert f"the opposite of the rule {rule}" in bettermemory(
        "memory", "move", moved, *to
    )
    assert "the opposite" not in bettermemory("memory", "move", fine, *to)


def test_the_rules_of_other_projects_do_not_hide_this_ones(
    h: Harness, tmp_path: Path
) -> None:
    text = "The staging database for the shop listens on port {}."
    for n in range(6):
        folder = str(checkout(tmp_path / f"other-{n}"))
        home = resolve_caller(h.store, h.config, folder).home()
        other = h.store.write(
            content=text.format(6000 + n), scopes=["tools"], home=home
        )
        h.store.put_standing(other.id, StandingAnswer(0.9, "asked", "test/test"))
    rule = h.seed_rule("The staging database of the shop always listens on port 5432.")
    fact = h.store.load_one(h.seed(text.format(5433)))
    model = resolve_caller(h.store, h.config, str(Path.cwd())).model
    found = rules_broken(h.store, h.config, model, fact)
    assert [line["id"] for line in found] == [rule]
