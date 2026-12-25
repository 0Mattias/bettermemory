"""A rule in force holds against an edit, a restore and a move as it does
against a save."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory import standing
from bettermemory.models import Category, LinkType

from ._mcp import call_tool
from ._review_rows import NO_SCORES, Harness, fix_origin_and_identity, set_tau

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
