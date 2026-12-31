"""What the replies about a ``key:`` slot say."""

from __future__ import annotations

import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest

from bettermemory import cli
from bettermemory.models import Source

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

KEY = ["key:status"]
RULE = "Always merge the ledger branch with a squash."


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


async def _tool(h: Harness, tool: str, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, tool, args)


def _cli(*argv: str) -> None:
    with pytest.MonkeyPatch.context() as patch, ThreadPoolExecutor(1) as pool:
        patch.setattr(sys, "argv", ["bettermemory", *argv])
        pool.submit(cli.main).result()


async def test_a_new_value_names_the_scopes_it_drops(h: Harness) -> None:
    await h.write("The rewrite is at step one.", scopes=[*KEY, "search", "net"])
    new = await h.write("The rewrite is at step two.", scopes=[*KEY, "net"])
    assert new["replaced"]["scopes_dropped"] == ["search"]
    again = await h.write("The rewrite is at step three.", scopes=[*KEY, "net"])
    assert "scopes_dropped" not in again["replaced"]


async def test_the_same_value_again_keeps_what_the_call_leaves_out(h: Harness) -> None:
    text = "The rewrite is at step one."
    first = await h.write(
        text, scopes=[*KEY, "net"], confidence="high", source="explicit-statement"
    )
    await _tool(h, "memory_update", id=first["id"], verified=True)
    checked = h.store.load_one(first["id"]).last_verified_at
    assert checked is not None
    again = await h.write(text, scopes=KEY)
    assert again["id"] == first["id"] and "replaced" not in again
    memory = h.store.load_one(first["id"])
    assert memory.scopes == [*KEY, "net"]
    assert memory.confidence.value == "high"
    assert memory.source == Source.EXPLICIT
    assert memory.last_verified_at == checked


async def test_a_rule_sent_again_into_its_slot_is_a_repeat(h: Harness) -> None:
    review = {"standing": 0.9}
    first = await h.write(RULE, scopes=KEY, review=review)
    again = await h.write(RULE, scopes=KEY, review=review)
    assert again["status"] == "duplicate"
    assert [row["id"] for row in again["matches"]] == [first["id"]]
    other = await h.write("Always rebase it.", scopes=KEY, review=review)
    assert other["status"] == "refused_standing"


async def test_a_rule_under_a_key_is_no_passing_state(h: Harness) -> None:
    text = "The build is currently red, so merge nothing."
    passing = await h.write(text, scopes=KEY)
    assert passing["status"] == "committed"
    rule = await h.write(text, scopes=["key:other"], review={"standing": 0.9})
    assert rule["status"] == "transient_warning"
    # Nor does an edit make it one unread; a rule there already keeps its key.
    args: dict[str, Any] = {"id": passing["id"], "standing": 0.9}
    made = await _tool(h, "memory_update", **args)
    assert made["status"] == "transient_warning"
    args["acknowledge_transient"] = True
    assert (await _tool(h, "memory_update", **args))["status"] == "committed"
    tagged = {"id": passing["id"], "scopes": [*KEY, "ci"]}
    assert (await _tool(h, "memory_update", **tagged))["status"] == "committed"


async def test_a_key_renamed_to_a_plain_scope_says_what_becomes_lasting(
    h: Harness, capsys: pytest.CaptureFixture[str]
) -> None:
    held = (await h.write("The build is currently red.", scopes=KEY))["id"]
    _cli("rename-scope", KEY[0], "tools")
    said = capsys.readouterr().out
    assert held in said and "no longer its value" in said
    _cli("rename-scope", "tools", KEY[0])
    assert "no longer its value" not in capsys.readouterr().out


async def test_a_second_slot_of_one_key_names_the_first(h: Harness) -> None:
    first = (await h.write("The rollout is at 40 percent.", scopes=KEY))["id"]
    named = [*KEY, "projects:web"]
    second = await h.write("The rollout is at 90 percent.", scopes=named)
    assert second["id"] != first and first in second["hint"]
    third = await h.write("The rollout is at 95 percent.", scopes=named)
    assert first not in third.get("hint", "")


async def test_a_state_that_comes_round_is_stored(h: Harness) -> None:
    text = "The release train waits for the sign-off."
    old = (await h.write(text, scopes=KEY))["id"]
    await _tool(h, "memory_remove", id=old, reason="done", restorable=True)
    elsewhere = await h.write(text, scopes=["key:other"])
    assert elsewhere["status"] == "previously_removed"
    again = await h.write(text, scopes=KEY)
    assert again["status"] == "committed"


@pytest.mark.parametrize(
    ("one", "other"),
    [
        ("The timeout is 30 seconds.", "The timeout is 30s."),
        ("The timeout is 30s.", "The timeout is 30 seconds."),
        ("Tokens live 24 hours.", "Tokens live 24h."),
        ("The cache expires after 30 minutes.", "The cache expires after 30 min."),
    ],
)
async def test_a_value_spelled_another_way_is_a_repeat(
    h: Harness, one: str, other: str
) -> None:
    first = (await h.write(one))["id"]
    again = await h.write(other)
    assert again["status"] == "duplicate"
    assert again["matches"][0]["id"] == first
    assert again["corroborations"] == 1
    assert (await h.write(other.replace("30", "45").replace("24", "48")))[
        "status"
    ] == "committed"
