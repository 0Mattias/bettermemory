"""Which stored memories refuse a write as a duplicate.

Several testers met the same three refusals. A choice that went from A to
B and back to A was refused as a duplicate of the replaced memory, and the
update the refusal asked for left B in force. A convention that holds in
two repositories was refused in the second as a duplicate of a memory no
session there is shown. And "run 18" was refused as a repeat of "run 17",
which it then counted as confirmed. Each case stands beside the plain
repeat, which is still refused and credited.
"""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from bettermemory.admission import EVERY_RECORD
from bettermemory.handlers.write_matches import (
    ANOTHER_VALUE_HINT,
    REARRANGED_HINT,
    Sight,
    rearranges,
    states_another_value,
)
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.models import Confidence, Memory, Source, generate_ulid, utcnow
from bettermemory.search_dedup import find_similar

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import Lab, checkout

DARK = "The app uses a dark theme."
LIGHT = "The app uses a light theme."
RUN_17 = (
    "Run 17 of the tokenizer sweep used the churn dataset with a vocabulary of "
    "32000 entries and reached a validation AUC of 0.852 on the shared cluster."
)
RUN_18 = RUN_17.replace("Run 17", "Run 18")
SCORES = {"unsafe": 0.0, "secret": 0.0, "standing": 0.0}


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _seed(h: Harness, text: str, *, home: Any = None, replaces: str = "") -> str:
    """A memory of the caller's project, or of `home`, that replaces
    `replaces`."""
    return h.store.write(
        content=text,
        scopes=["tools"],
        home=h.home if home is None else home,
        links=[{"type": "supersedes", "target_id": replaces}] if replaces else [],
    ).id


def _other_project(h: Harness, path: Path) -> Any:
    return resolve_caller(h.store, h.config, str(checkout(path))).home()


def _outside(h: Harness, path: Path) -> Any:
    path.mkdir()
    return resolve_caller(h.store, h.config, str(path)).home()


async def _tool(h: Harness, name: str, **args: Any) -> dict[str, Any]:
    found: dict[str, Any] = await call_tool(h.server, name, args)
    return found


def _count(h: Harness, record_id: str) -> int:
    return h.store.load_one(record_id).corroborations


# ---- the control ------------------------------------------------------------


async def test_a_plain_repeat_is_refused_and_credited(h: Harness) -> None:
    held = _seed(h, DARK)
    res = await h.write(DARK)
    assert res["status"] == "duplicate" and res["corroborations"] == 1
    assert [m["id"] for m in res["matches"]] == [held]
    assert res["hint"] != ANOTHER_VALUE_HINT


# ---- a memory another one replaced ------------------------------------------


async def test_a_choice_that_comes_back_is_stored_and_in_force(h: Harness) -> None:
    dark = _seed(h, DARK)
    light = _seed(h, LIGHT, replaces=dark)
    res = await h.pre_answer(DARK, labels={dark: "restates", light: "update"})
    assert res["status"] == "committed", res
    now = in_force(h.store, [dark, light, res["id"]], EVERY_RECORD)
    assert {entry.id for entry in now.values()} == {res["id"]}
    assert _count(h, dark) == 0


@pytest.mark.parametrize("current", [False, True])
async def test_restating_a_replaced_memory_alone_refuses_nothing(
    h: Harness, current: bool
) -> None:
    dark = _seed(h, "The kettle app is dark, by the owner's choice.")
    light = _seed(h, LIGHT, replaces=dark)
    labels = {dark: "restates", light: "restates" if current else "unrelated"}
    res = await h.pre_answer(DARK, labels=labels)
    if current:
        assert res["status"] == "duplicate" and res["corroborations"] == 1
        assert [m["id"] for m in res["matches"]] == [light]
    else:
        assert res["status"] == "committed", res
    assert _count(h, dark) == 0


@pytest.mark.parametrize("gone", [False, True])
async def test_going_back_works_as_the_reply_of_an_update_says(
    h: Harness, gone: bool
) -> None:
    """The text that comes back differs by one word from the memory it
    replaces, which is no repeat of it. Named or not, another memory that
    says the same still refuses the write."""
    dark_text = "The dashboard of the shop admin opens with the dark theme for all."
    light_text = dark_text.replace("dark", "light")
    dark = _seed(h, dark_text)
    light = _seed(h, light_text, replaces=dark)
    assert (await h.write(dark_text))["status"] == "duplicate"
    if gone:
        h.store.tombstone(dark, reason="we moved on")
        res = await h.write(dark_text, supersedes=[light])
        assert res["status"] == "previously_removed"
        return
    res = await h.write(dark_text, supersedes=[light])
    assert res["status"] == "committed", res
    assert in_force(h.store, [dark, light], EVERY_RECORD)[light].id == res["id"]
    again = await h.write(dark_text, supersedes=[light])
    assert again["status"] == "duplicate"
    assert again["matches"][0]["id"] == res["id"]


async def test_the_memory_in_force_still_refuses_its_repeat(h: Harness) -> None:
    light = _seed(h, LIGHT, replaces=_seed(h, DARK))
    res = await h.write(LIGHT)
    assert res["status"] == "duplicate"
    assert [m["id"] for m in res["matches"]] == [light]


@pytest.mark.parametrize("edit", [{"content": DARK, "standing": 0.0}, {"standing": 0}])
async def test_an_update_of_a_replaced_memory_says_it_stays_replaced(
    h: Harness, edit: dict[str, Any]
) -> None:
    dark = _seed(h, DARK)
    light = _seed(h, LIGHT, replaces=dark)
    res = await _tool(h, "memory_update", id=dark, **edit)
    assert res["status"] == "committed" and res["superseded_by"] == [light]
    assert f'supersedes=["{light}"]' in res["hint"]
    res = await _tool(h, "memory_update", id=light, standing=0.0)
    assert "superseded_by" not in res and "hint" not in res


# ---- a removed memory another one had replaced --------------------------------


async def test_a_removed_and_replaced_memory_names_the_way_back(h: Harness) -> None:
    dark = _seed(h, DARK)
    light = _seed(h, LIGHT, replaces=dark)
    h.store.tombstone(dark, reason="we moved on")
    res = await h.write(DARK)
    assert res["status"] == "previously_removed"
    assert f'force=True and supersedes=["{light}"]' in res["hint"]

    restored = await _tool(h, "memory_admin", action="restore", id=dark)
    assert restored["superseded_by"] == [light]

    res = await h.write(DARK, force=True, supersedes=[light])
    assert res["status"] == "committed", res
    assert in_force(h.store, [light], EVERY_RECORD)[light].id == res["id"]


async def test_a_removed_memory_nothing_replaced_is_restored_as_before(
    h: Harness,
) -> None:
    dark = _seed(h, DARK)
    h.store.tombstone(dark, reason="a slip")
    res = await h.write(DARK)
    assert res["status"] == "previously_removed" and "supersedes=" not in res["hint"]
    restored = await _tool(h, "memory_admin", action="restore", id=dark)
    assert "superseded_by" not in restored


# ---- a memory of another project ----------------------------------------------


@pytest.mark.parametrize("removed", [False, True])
async def test_another_project_s_memory_refuses_nothing(
    h: Harness, tmp_path: Path, removed: bool
) -> None:
    there = _seed(h, DARK, home=_other_project(h, tmp_path / "other"))
    if removed:
        h.store.tombstone(there, reason="not here any more")
    res = await h.write(DARK, review=SCORES)
    assert res["status"] == "committed" and "related" not in res, res
    assert "removed_related" not in res
    if not removed:
        assert _count(h, there) == 0


async def test_a_memory_written_outside_any_project_still_counts(
    h: Harness, tmp_path: Path
) -> None:
    everywhere = _seed(h, DARK, home=_outside(h, tmp_path / "nowhere"))
    res = await h.write(DARK)
    assert res["status"] == "duplicate"
    assert [m["id"] for m in res["matches"]] == [everywhere]


async def test_another_project_s_memory_replaces_nothing_here(
    h: Harness, tmp_path: Path
) -> None:
    """A link from a memory the caller is not shown takes nothing of the
    caller's out of force."""
    dark = _seed(h, DARK)
    _seed(h, LIGHT, home=_other_project(h, tmp_path / "other"), replaces=dark)
    res = await h.write(DARK)
    assert res["status"] == "duplicate" and res["matches"][0]["id"] == dark
    res = await _tool(h, "memory_update", id=dark, standing=0.0)
    assert "superseded_by" not in res


@pytest.mark.parametrize(
    ("place", "seen"),
    [
        ("root", {"root", "plain"}),
        ("part", {"part", "root", "plain"}),
        ("other", {"other", "plain"}),
        ("plain", {"plain"}),
    ],
)
def test_what_holds_where_a_caller_stands(
    tmp_path: Path, place: str, seen: set[str]
) -> None:
    """Its own project's records, the projects' around it and the ones
    written outside any project. A sub-project's rule is for work there."""
    lab = Lab(tmp_path)
    view = Sight.of(lab.callers[place])
    assert lab.names(i for i in lab.records.values() if view.admits_id(i)) == seen
    by_row = {
        name
        for name, record in lab.records.items()
        if (home := lab.model().homes([record]).get(record)) is not None
        and view.admits_row(["tools"], home.recorded_project)
    }
    assert by_row == seen


async def test_a_caller_whose_place_was_not_read_counts_every_memory(
    h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import dataclasses

    from bettermemory.handlers import write as write_handler

    _seed(h, DARK, home=_other_project(h, tmp_path / "other"))
    real: Callable[..., Any] = write_handler._caller_at

    def unread(*args: Any) -> Any:
        caller = real(*args)
        lost = dataclasses.replace(
            caller.resolution, outcome="indeterminate", project=None
        )
        return dataclasses.replace(caller, resolution=lost)

    monkeypatch.setattr(write_handler, "_caller_at", unread)
    assert (await h.write(DARK))["status"] == "duplicate"


# ---- a memory that states another value -----------------------------------------


async def test_another_number_is_no_confirmation_and_force_keeps_both(
    h: Harness,
) -> None:
    first = _seed(h, RUN_17)
    res = await h.write(RUN_18)
    assert res["status"] == "duplicate" and res["hint"] == ANOTHER_VALUE_HINT
    assert "corroboration_recorded" not in res and _count(h, first) == 0
    row = h.events("write")[-1]
    assert row["matches"] == [first] and "corroborated_id" not in row

    kept = await h.write(RUN_18, force=True)
    assert kept["status"] == "committed"
    assert h.store.load_one(first).body.strip() == RUN_17

    # With both stored, a repeat of one is credited to that one.
    res = await h.write(RUN_18)
    assert res["matches"][0]["id"] == kept["id"] and res["corroborations"] == 1
    assert _count(h, first) == 0


PORTS = "Staging uses port 5432 and production uses port 5433."
TEAMS = (
    "The mobile team owns the login screen and the web team owns the settings screen."
)
NODES = "CI tests Node 18 and Node 20 on every push."


@pytest.mark.parametrize(
    ("stored", "new"),
    [
        (PORTS, "Staging uses port 5433 and production uses port 5432."),
        (
            TEAMS,
            "The web team owns the login screen and the mobile team owns the "
            "settings screen.",
        ),
        (NODES, "CI tests Node 20 on every push."),
    ],
)
async def test_the_same_words_in_another_order_confirm_nothing(
    h: Harness, stored: str, new: str
) -> None:
    """The user's correction of two exchanged ports was counted as the wrong
    statement said once more."""
    held = _seed(h, stored)
    res = await h.write(new, source="user-correction")
    assert res["status"] == "duplicate" and res["hint"] == REARRANGED_HINT
    assert "corroboration_recorded" not in res and _count(h, held) == 0


@pytest.mark.parametrize(
    ("stored", "new", "rearranged"),
    [
        # The same clauses the other way round say the same.
        (PORTS, "Production uses port 5433 and staging uses port 5432.", False),
        (PORTS, PORTS.lower(), False),
        # Another word: not the same words.
        (NODES, "CI tests Node 18 and Node 20 on each push to main.", False),
        ("The timeout is 30s.", "The timeout is 30 seconds.", False),
        # The one number a statement has is detail when it is left out.
        ("The host moved on 2026-12-01.", "The host moved.", False),
        ("Postgres replaced MySQL here.", "MySQL replaced Postgres here.", True),
        # What the index passes over can turn a statement round.
        ("The dark mode flag is on.", "The dark mode flag is off.", True),
        ("Only admins can delete records.", "Admins can delete records.", True),
        ("Dana is the team lead.", "Dana was the team lead.", True),
        ("Copy the keys to the host.", "Copy the keys from the host.", True),
        ("Copy it from the vault to disk.", "Copy it to the vault from disk.", True),
        ("The proxy talks HTTP.", "The proxy talks HTTPS.", True),
        ("Use HTTP and not HTTPS.", "Use HTTPS and not HTTP.", True),
        ("The proxy serves HTTP and HTTPS.", "The proxy serves HTTPS.", True),
        ("A seat costs $20.", "A seat costs \u20ac20.", True),
        ("The threshold is 0.5.", "The threshold is -0.5.", True),
        ("Page when the load is > 5.", "Page when the load is < 5.", True),
        # And mostly does not.
        ("The proxy runs on port 8443.", "The proxy runs at port 8443.", False),
        ("The docs are at https://docs.test.", "The docs are at docs.test.", False),
        (
            "Billing talks HTTP, search talks HTTPS.",
            "Search talks HTTPS, billing talks HTTP.",
            False,
        ),
        ("The move was finished in May.", "The move finished in May.", False),
        ("The replica is read-only.", "The replica is read only.", False),
        ("A seat costs $20.", "A seat costs 20 dollars.", False),
        ("A seat costs \u20ac20.", "A seat costs 20\u20ac.", False),
        ("The offset is -5 here.", "The offset is minus 5 here.", False),
        ("The port went from 80 to 81.", "The port went from 80 -> 81.", False),
        ("- 5 runners build it.", "5 runners build it.", False),
        ("Keep 5-10 backups.", "Keep 5 to 10 backups.", False),
    ],
)
def test_what_reads_as_rearranged(stored: str, new: str, rearranged: bool) -> None:
    assert rearranges(new, _memory(stored)) is rearranged


async def test_the_opposite_in_a_small_word_is_not_counted(h: Harness) -> None:
    on = _seed(h, "The feature flag for dark mode is on in production.")
    off = "The feature flag for dark mode is off in production."
    res = await h.write(off)
    assert res["status"] == "duplicate" and res["hint"] == REARRANGED_HINT
    assert "corroboration_recorded" not in res and _count(h, on) == 0
    # With both stored a repeat is credited to the one it repeats.
    kept = (await h.write(off, force=True))["id"]
    res = await h.write(off)
    assert res["matches"][0]["id"] == kept and res["corroborations"] == 1


async def test_the_first_value_of_a_key_is_no_repeat_of_its_opposite(
    h: Harness,
) -> None:
    held = _seed(h, "The proxy talks HTTP to the billing backend.")
    text = "The proxy talks HTTPS to the billing backend."
    res = await h.write(text, scopes=["tools", "key:proxy"])
    assert res["status"] == "committed" and _count(h, held) == 0


async def test_a_value_spelled_another_way_is_a_repeat(h: Harness) -> None:
    text = (
        "Requests from the checkout page to the payments gateway time out after "
        "{} by default."
    )
    held = _seed(h, text.format("30s"))
    res = await h.write(text.format("30 seconds"))
    assert res["status"] == "duplicate" and res["corroborations"] == 1
    assert res["hint"] != ANOTHER_VALUE_HINT and _count(h, held) == 1
    res = await h.write(text.format("45 seconds"))
    assert res["hint"] == ANOTHER_VALUE_HINT and _count(h, held) == 1


async def test_the_memory_that_says_the_same_leads_a_closer_worded_one(
    h: Harness,
) -> None:
    other = RUN_18
    same = RUN_17[:-1] + ", as Dana's runbook notes record."
    _seed(h, other)
    leads = _seed(h, same)
    scores = {
        hit.id: hit.similarity for hit in find_similar(RUN_17, h.store.load_all())
    }
    assert scores.pop(leads) < min(scores.values())
    res = await h.write(RUN_17)
    assert res["status"] == "duplicate" and len(res["matches"]) == 2
    assert res["matches"][0]["id"] == leads and _count(h, leads) == 1


def _memory(body: str) -> Memory:
    now = utcnow()
    return Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body,
    )


@pytest.mark.parametrize(
    ("stored", "new", "another"),
    [
        (RUN_17, RUN_18, True),
        (
            "The churn dataset v2.1 is on the shared drive.",
            "The churn dataset v2.10 is on the shared drive.",
            True,
        ),
        (
            "The product launch is on March 3.",
            "The product launch is on March 17.",
            True,
        ),
        (
            "Deploys of the ledger go out on Friday.",
            "Deploys of the ledger go out on Monday.",
            True,
        ),
        (
            "The hotfix is commit 0123456789abcdef0123456789abcdef01234567.",
            "The hotfix is commit 89abcdef0123456789abcdef0123456789abcdef.",
            True,
        ),
        # A number only one of them has is detail, not another value.
        (RUN_17, RUN_17 + " It took 40 minutes.", False),
        (DARK, "The app uses a dark theme again.", False),
        (RUN_17, RUN_17.lower(), False),
    ],
)
def test_what_reads_as_another_value(stored: str, new: str, another: bool) -> None:
    assert states_another_value(new, _memory(stored)) is another


@pytest.mark.parametrize(
    ("one", "other", "another"),
    [
        ("30s", "30 seconds", False),
        ("30 sec", "30-second", False),
        ("1.5h", "1.5 hours", False),
        ("5 min", "5 Minutes", False),
        ("250ms", "250 milliseconds", False),
        ("3 days", "3d", False),
        ("512 MB", "512mb", False),
        ("30s", "30 minutes", True),
        ("30s", "45 seconds", True),
        ("250ms", "250s", True),
        ("512 MB", "512 GB", True),
        ("9am", "9:00", False),
        ("9 a.m.", "09:00", False),
        ("9:30 pm", "21:30", False),
        ("12am", "00:00", False),
        ("12 pm", "12:00", False),
        ("9am", "9pm", True),
        ("9:00", "9:30", True),
        ("9:00", "21:00", True),
        ("10,000", "10000", False),
        ("1,234,567", "1234567", False),
        ("10_000", "10,000", False),
        ("10,000", "100,000", True),
        ("3.12", "v3.12", False),
        ("v3.12", "V3.12", False),
        ("v3.12", "3.13", True),
        # No clock, group or unit: as they stand.
        ("10.0.0.1:80", "10.0.0.1:8080", True),
        ("25:99", "25:98", True),
        ("rev7", "revision 7", True),
    ],
)
def test_a_value_spelled_two_ways_is_one_value(
    one: str, other: str, another: bool
) -> None:
    text = "The nightly job of the ledger service is set to {}, says the runbook."
    for stored, new in ((one, other), (other, one)):
        memory = _memory(text.format(stored))
        assert states_another_value(text.format(new), memory) is another, (stored, new)
