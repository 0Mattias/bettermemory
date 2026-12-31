"""A rule said again in other words is counted on the one in force, and one
about the same thing is named."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory.restating import restates

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

RULE = "Never deploy on Fridays."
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
    return await call_tool(h.server, "memory_update", {"id": memory_id, **kwargs})


@pytest.mark.parametrize(
    ("stored", "again"),
    [
        (RULE, "No deploys on Fridays."),
        (RULE, "Don't deploy on Fridays"),
        ("Do not add comments to the code.", "Never add comments to the code."),
        ("Always squash commits before merging.", "Squash commits before merging."),
        ("We never skip the changelog.", "Do not ever skip the changelog."),
    ],
)
def test_the_same_rule_in_other_words_is_a_repeat(stored: str, again: str) -> None:
    assert restates(again, stored) and restates(stored, again)


@pytest.mark.parametrize(
    ("stored", "other"),
    [
        (RULE, "Always deploy on Fridays."),
        (RULE, "Never deploy on Saturdays."),
        (RULE, "Never deploy on Fridays before noon."),
        ("Deploy from main to staging.", "Deploy from staging to main."),
        ("Copy the keys to the host.", "Copy the keys from the host."),
        ("Run the tests before pushing.", "Run the tests after pushing."),
        ("Always use tabs, never spaces.", "Always use tabs, never spaces."),
        ("Only deploy on Fridays.", "Deploy on Fridays."),
        ("You may push to main.", "Push to main."),
        ("I push the release tags.", "Push the release tags."),
        ("Keep 5 backups.", "Keep 7 backups."),
        ("Use http between services.", "Use https between services."),
        ("Never push.", "Don't push."),
        ("", ""),
    ],
)
def test_two_rules_that_may_differ_are_no_repeat(stored: str, other: str) -> None:
    assert not restates(other, stored) and not restates(stored, other)


async def test_a_rule_said_again_is_counted_on_the_one_in_force(h: Harness) -> None:
    rule = h.seed_rule(RULE)
    said = {"review": {"standing": 0.9}}
    again = await h.write("No deploys on Fridays.", **said)
    assert again["status"] == "duplicate" and again["corroborations"] == 1
    assert again["matches"] == [{"id": rule, "snippet": RULE}]
    assert "in other words" in again["hint"]
    assert h.store.memory_ids() == [rule]
    # The way out, for one that is meant to stand beside it, and a plain fact.
    forced = await h.write("No deploys on Fridays.", force=True, **said)
    assert forced["status"] == "committed"
    assert (await h.write("Fridays see no deploys."))["status"] == "committed"


async def test_a_rule_another_took_the_place_of_is_not_counted(h: Harness) -> None:
    rule = h.seed_rule(RULE)
    review = {"standing": 0.9, "said": SAID, "relation": {rule: "update"}}
    await h.write("Always deploy on Fridays.", review=review)
    review = {**review, "relation": {h.store.memory_ids()[-1]: "update"}}
    back = await h.write("No deploys on Fridays.", review=review)
    assert back["status"] == "committed", back


async def test_a_rule_about_the_same_thing_is_named(h: Harness) -> None:
    plans = h.seed_rule("No planning or notes in files.")
    h.seed_rule("Never merge on Fridays.")
    beside = "Still in force beside this rule: "
    body = "Don't write plans or notes into files."
    reply = await h.write(body, review={"standing": 0.9})
    assert reply["status"] == "committed"
    assert [row["id"] for row in reply["related"]] == [plans]
    assert f"{beside}{plans}," in reply["hint"]


async def test_a_fact_made_a_rule_names_it_as_a_save_does(h: Harness) -> None:
    tabs = h.seed_rule("Use tabs for indentation.")
    fact = h.seed("Use spaces for indentation.")
    reply = await _update(h, fact, standing=0.9)
    assert reply["status"] == "committed"
    assert [row["id"] for row in reply["related"]] == [tabs]
    assert f"Still in force beside this rule: {tabs}," in reply["hint"]
    # Said once: an answer that leaves it the rule it was makes no new one.
    assert "related" not in await _update(h, fact, standing=0.95)
    told = await _update(
        h,
        h.seed("Use hyphens for indentation."),
        standing=0.9,
        review={"relation": {tabs: "unrelated", fact: "unrelated"}},
    )
    assert told["status"] == "committed" and "related" not in told
