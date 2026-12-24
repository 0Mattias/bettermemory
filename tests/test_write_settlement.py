"""What a write settles by itself: slots, rules in other words, repeats that
state another value, and what lies outside the caller's sight."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import standing
from bettermemory.handlers import write as write_handler
from bettermemory.handlers import write_settle
from bettermemory.location import resolve_caller
from bettermemory.models import LinkType
from bettermemory.opposition import opposing_clause
from bettermemory.store import StandingAnswer

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout

SIGN = "Always sign commits in the ledger repository."
NEVER_SIGN = "Never sign commits in the ledger repository."
SAID = "stop signing commits in the ledger repository"
STEP_ONE = "The ledger rewrite is at step one, the schema."
STEP_TWO = "The ledger rewrite is at step two, the import."
KEY = ["key:ledger-rewrite"]


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _elsewhere(h: Harness, path: Path) -> Any:
    """The home of a record of another project."""
    return resolve_caller(h.store, h.config, str(checkout(path))).home()


def _links(h: Harness, memory_id: str) -> list[tuple[LinkType, str]]:
    return [(x.type, x.target_id) for x in h.store.load_one(memory_id).links]


# ---- a slot ----------------------------------------------------------------


async def test_a_write_to_a_held_key_replaces_the_holder_in_place(h: Harness) -> None:
    first = await h.write(STEP_ONE, scopes=KEY)
    created = h.store.load_one(first["id"]).created
    second = await h.write(STEP_TWO, scopes=KEY)
    assert second["status"] == "committed" and second["id"] == first["id"]
    (memory,) = h.store.load_all()
    assert memory.body.strip() == STEP_TWO and memory.created == created
    row = h.events("write")[-1]
    assert row["key"] == "ledger-rewrite"
    assert row["review_settled"] == {first["id"]: "update"}


async def test_the_value_a_slot_held_before_stays_in_the_log(h: Harness) -> None:
    await h.write(STEP_ONE, scopes=KEY)
    await h.write(STEP_TWO, scopes=KEY)
    puts = h.store.conn.execute(
        "SELECT payload FROM log WHERE kind = 'memory_put' ORDER BY seq"
    ).fetchall()
    assert len(puts) == 2 and STEP_ONE in str(puts[0][0])


async def test_what_was_verified_of_the_old_value_goes(h: Harness) -> None:
    first = await h.write(STEP_ONE, scopes=KEY)
    h.store.mark_verified(first["id"], verified_paths=["README.md"])
    await h.write(STEP_TWO, scopes=KEY)
    memory = h.store.load_one(first["id"])
    assert memory.last_verified_at is None and memory.verified_paths == []


async def test_a_slot_keeps_its_links_and_adds_the_new_ones(h: Harness) -> None:
    old = h.seed("The ledger plan of March is retired.")
    first = await h.write(STEP_ONE, scopes=KEY, supersedes=[old])
    other = h.seed("The ledger sketch of April is retired.")
    await h.write(STEP_TWO, scopes=KEY, supersedes=[other])
    assert _links(h, first["id"]) == [
        (LinkType.SUPERSEDES, old),
        (LinkType.SUPERSEDES, other),
    ]


async def test_another_key_is_another_slot(h: Harness) -> None:
    first = await h.write(STEP_ONE, scopes=KEY)
    second = await h.write(
        "The search rewrite waits for a reviewer.", scopes=["key:search-rewrite"]
    )
    assert second["id"] != first["id"] and len(h.store.load_all()) == 2


async def test_a_key_of_another_project_is_another_slot(
    h: Harness, tmp_path: Path
) -> None:
    theirs = h.store.write(
        content=STEP_ONE, scopes=KEY, home=_elsewhere(h, tmp_path / "other")
    )
    ours = await h.write(STEP_TWO, scopes=KEY)
    assert ours["status"] == "committed" and ours["id"] != theirs.id
    assert h.store.load_one(theirs.id).body.strip() == STEP_ONE


async def test_a_hunch_takes_no_slot_and_holds_none(h: Harness) -> None:
    fact = await h.write(STEP_ONE, scopes=KEY)
    hunch = await h.write(
        "The ledger rewrite may stall on the importer.", scopes=KEY, category="hunch"
    )
    assert hunch["id"] != fact["id"]
    assert h.store.load_one(fact["id"]).body.strip() == STEP_ONE
    again = await h.write(STEP_TWO, scopes=KEY)
    assert again["id"] == fact["id"]


async def test_a_rule_in_a_slot_is_replaced_only_on_the_users_words(h: Harness) -> None:
    rule = await h.write(
        "Ledger releases go out on Tuesday.",
        scopes=["key:ledger-release-day"],
        review={"standing": 0.9},
    )
    new = "Ledger releases go out on Thursday."
    refused = await h.write(new, scopes=["key:ledger-release-day"])
    assert refused["status"] == "refused_standing"
    assert [line["id"] for line in refused["standing"]] == [rule["id"]]
    done = await h.write(
        new,
        scopes=["key:ledger-release-day"],
        review={"standing": 0.9, "said": "move ledger releases to Thursday"},
    )
    assert done["status"] == "committed" and done["id"] == rule["id"]


# ---- a rule in other words ---------------------------------------------------


@pytest.mark.parametrize(
    ("text", "stored"),
    [
        (NEVER_SIGN, SIGN),
        (SIGN, NEVER_SIGN),
        ("Never sign commits in the ledger repository; signing is off.", SIGN),
        ("Push to main when the tests pass.", "Never push to main."),
        (
            "Migrations run against the billing database without a dry run.",
            "Ruling of the planning call. The rule: no migration runs against "
            "the billing database without a dry run first. It holds until "
            "replaced.",
        ),
        (
            "The ledger app deploys from the infra folder.",
            "The ledger app deploys from the tools folder.",
        ),
    ],
)
def test_two_clauses_that_cannot_both_hold_are_opposed(text: str, stored: str) -> None:
    sentence = opposing_clause(text, stored)
    assert sentence is not None and sentence in stored


@pytest.mark.parametrize(
    ("text", "stored"),
    [
        (SIGN, SIGN),
        ("Never push to main; push to a branch.", "Never push to main."),
        ("The repository keeps screenshots in docs.", "Never commit secrets."),
        ("Do not use long dashes in replies.", "Replies use short sentences."),
        ("", SIGN),
        (SIGN, ""),
    ],
)
def test_two_that_can_are_not(text: str, stored: str) -> None:
    assert opposing_clause(text, stored) is None


async def test_the_opposite_of_a_rule_is_refused_and_quotes_it(h: Harness) -> None:
    rule = h.seed_rule(SIGN)
    refused = await h.write(NEVER_SIGN, review={"standing": 0.9})
    assert refused["status"] == "refused_standing"
    assert refused["standing"] == [
        {"id": rule, "text": SIGN, "said": 1, "last_said": None}
    ]
    assert len(h.store.load_all()) == 1
    assert h.store.load_one(rule).corroborations == 0


async def test_the_users_words_put_the_write_in_the_rules_place(h: Harness) -> None:
    rule = h.seed_rule(SIGN)
    done = await h.write(NEVER_SIGN, review={"standing": 0.9, "said": SAID})
    assert done["status"] == "committed"
    assert _links(h, done["id"]) == [(LinkType.SUPERSEDES, rule)]
    assert standing.guarded_ids(h.store, [rule, done["id"]]) == [done["id"]]
    (row,) = h.events("standing_guard")
    assert row["standing"] == [rule] and row["said"] == SAID


async def test_a_long_write_takes_a_rules_place_as_well(h: Harness) -> None:
    rule = h.seed_rule(SIGN)
    body = " ".join([NEVER_SIGN, *(f"Reason {n} was given." for n in range(1, 9))])
    done = await h.write(body, review={"standing": 0.9, "said": SAID})
    assert done["status"] == "committed" and "update_suggested" not in done
    assert _links(h, done["id"]) == [(LinkType.SUPERSEDES, rule)]


async def test_a_rule_that_says_more_is_never_replaced_whole(h: Harness) -> None:
    rest = [f"Clause {n} of the ruling stands." for n in range(1, 9)]
    rule = h.seed_rule(" ".join([SIGN, *rest]))
    refused = await h.write(NEVER_SIGN, review={"standing": 0.9, "said": SAID})
    assert refused["status"] == "refused_standing"
    (line,) = refused["standing"]
    assert line["id"] == rule and line["text"] == SIGN and line["more"] is True
    assert write_settle.MORE_HINT in refused["hint"]
    assert standing.guarded_ids(h.store, [rule]) == [rule]


async def test_the_caller_can_say_a_rule_is_about_something_else(h: Harness) -> None:
    rule = h.seed_rule("Use port 8080 for the billing service.")
    body = "Use port 9090 for the search service."
    refused = await h.write(body)
    assert refused["status"] == "refused_standing"
    assert "unrelated" in refused["hint"]
    (line,) = refused["standing"]
    done = await h.write(body, review={"relation": {line["id"]: "unrelated"}})
    assert done["status"] == "committed" and "conflicts_filed" not in done
    assert _links(h, done["id"]) == []
    assert standing.guarded_ids(h.store, [rule]) == [rule]


async def test_an_update_can_say_so_too(h: Harness) -> None:
    rule = h.seed_rule("Use port 8080 for the billing service.")
    record = h.seed("The search service is young.")
    edit = {
        "id": record,
        "content": "Use port 9090 for the search service.",
        "standing": 0.9,
    }
    refused = await call_tool(h.server, "memory_update", edit)
    assert refused["status"] == "refused_standing"
    assert [line["id"] for line in refused["standing"]] == [rule]
    done = await call_tool(
        h.server,
        "memory_update",
        {**edit, "review": {"relation": {rule: "unrelated"}}},
    )
    assert done["status"] == "committed"
    assert set(standing.guarded_ids(h.store, [rule, record])) == {rule, record}


async def test_an_update_takes_the_callers_word_that_a_rule_conflicts(
    h: Harness,
) -> None:
    rule = h.seed_rule("Release notes are written in British English.")
    record = h.seed("Someone reads the notes.")
    edit = {"id": record, "content": "Notes go out in any language.", "standing": 0.9}
    refused = await call_tool(
        h.server, "memory_update", {**edit, "review": {"relation": {rule: "conflict"}}}
    )
    assert refused["status"] == "refused_standing"
    with pytest.raises(ToolError, match="ids of no active memory"):
        await call_tool(
            h.server,
            "memory_update",
            {
                **edit,
                "review": {"relation": {"01ARZ3NDEKTSV4RRFFQ69G5FAV": "conflict"}},
            },
        )


async def test_a_hunch_is_refused_by_no_rule(h: Harness) -> None:
    h.seed_rule(SIGN)
    done = await h.write(
        "Signing commits may slow the ledger repository down.", category="hunch"
    )
    assert done["status"] == "committed"


async def test_a_rule_in_a_scope_switched_off_refuses_nothing(h: Harness) -> None:
    h.seed_rule(SIGN)
    h.state.disabled_scopes.add("tools")
    done = await h.write(NEVER_SIGN, scopes=["ledger"], force=True)
    assert done["status"] == "committed"


# ---- a repeat with another value ----------------------------------------------


async def test_a_repeat_with_another_value_is_not_counted_as_one(h: Harness) -> None:
    stored = h.seed("The ledger gateway listens on port 8443 behind the proxy.")
    res = await h.write("The ledger gateway listens on port 9443 behind the proxy.")
    assert res["status"] == "duplicate" and res["matches"][0]["id"] == stored
    assert "corroborations" not in res and "another value" in res["hint"]
    assert h.store.load_one(stored).corroborations == 0


async def test_a_repeat_that_denies_it_is_not_counted_either(h: Harness) -> None:
    stored = h.seed("Ledger deploys are automatic after a merge.")
    res = await h.write("Ledger deploys are not automatic after a merge.")
    assert res["status"] == "duplicate" and "another value" in res["hint"]
    assert h.store.load_one(stored).corroborations == 0


async def test_a_true_repeat_is_counted(h: Harness) -> None:
    stored = h.seed("The ledger gateway listens on port 8443 behind the proxy.")
    res = await h.write("The ledger gateway listens on port 8443 behind the proxy.")
    assert res["status"] == "duplicate" and res["corroborations"] == 1
    assert h.store.load_one(stored).corroborations == 1


async def test_a_rule_repeated_with_another_value_is_refused_as_a_rule(
    h: Harness,
) -> None:
    rule = h.seed_rule("Ledger release notes are written in British English.")
    res = await h.write("Ledger release notes are written in American English.")
    assert res["status"] == "refused_standing"
    assert [line["id"] for line in res["standing"]] == [rule]
    assert h.store.load_one(rule).corroborations == 0


# ---- out of sight ---------------------------------------------------------------


async def test_a_value_of_another_project_is_neither_replaced_nor_disputed(
    h: Harness, tmp_path: Path
) -> None:
    home = _elsewhere(h, tmp_path / "other")
    fact = h.store.write(
        content="The staging API listens on port 8443 behind the gateway.",
        scopes=["tools"],
        home=home,
    )
    rule = h.store.write(content=SIGN, scopes=["tools"], home=home)
    h.store.put_standing(rule.id, StandingAnswer(0.9, "asked", "test/test"))
    moved = await h.write("The staging API moved to port 9443 behind the gateway.")
    assert moved["status"] == "committed"
    assert _links(h, moved["id"]) == [] and "conflicts_filed" not in moved
    other = await h.write(NEVER_SIGN, force=True)
    assert other["status"] == "committed"
    assert standing.guarded_ids(h.store, [rule.id]) == [rule.id]
    assert h.store.load_one(fact.id).body.strip().endswith("behind the gateway.")


async def test_a_memory_already_replaced_is_not_disputed_again(h: Harness) -> None:
    old = h.seed("The staging API listens on port 8443 behind the gateway.")
    moved = await h.write("The staging API moved to port 9443 behind the gateway.")
    assert _links(h, moved["id"]) == [(LinkType.SUPERSEDES, old)]
    third = await h.write("The staging API answers on port 9444 at the gateway.")
    filed = {row["id"] for row in third.get("conflicts_filed", [])}
    assert old not in filed


# ---- a write that others overtake -----------------------------------------------


async def test_a_write_overtaken_is_decided_again_and_leaves_one_row(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    body = "The ledger export runs at 04:30 on the reporting host."
    settle = write_settle.settle
    calls: list[int] = []

    def overtaken(*args: Any, **kwargs: Any) -> Any:
        found = settle(*args, **kwargs)
        calls.append(1)
        if len(calls) == 1:
            h.seed("Another caller stores something else meanwhile.")
        return found

    monkeypatch.setattr(write_settle, "settle", overtaken)
    res = await h.write(body)
    assert res["status"] == "committed" and len(calls) == 2
    assert len(h.events("review_issued")) == 1
    assert [e["status"] for e in h.events("write")] == ["committed"]


async def test_a_write_overtaken_every_time_says_so_and_stores_nothing(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    def always(*_args: Any) -> None:
        raise write_settle.Overtaken

    monkeypatch.setattr(write_settle, "check_not_overtaken", always)
    monkeypatch.setattr(write_handler, "_DECISIONS", 3)
    with pytest.raises(ToolError, match="send it again"):
        await h.write("The ledger export runs at 04:30 on the reporting host.")
    assert h.store.load_all() == []


# ---- words that read as a rule ----------------------------------------------------


async def test_a_rule_scored_as_none_is_named_in_the_reply(h: Harness) -> None:
    res = await h.write("Never push to main.", source="explicit-statement")
    assert f'memory_update(id="{res["id"]}", standing=1)' in res["hint"]
    scored = await h.write(
        "Always run the linter before a push.",
        source="explicit-statement",
        review={"standing": 0.9},
    )
    assert "hint" not in scored
