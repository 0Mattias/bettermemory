"""Unit RS-F7 part 5: the write review's extends label, and the refusal of
a write that conflicts with or replaces a standing record.

extends sets an extends link, and the record it extends stays in force. A
write that disagrees with a standing record, by its own words or by the
call's conflict answer, is refused (refused_standing), naming the record
and quoting it. A write that replaces one (an update answer, a declared
supersedes, or a cue link left standing) passes only on the user's own
words in review.said, checked as a join's are: the quote is in a prompt the
hook saw in the caller's checkout; where the hook saw none there, the words
are taken as given and the reply says so. A write that is itself standing
replaces any record only on those words (rule S, ENG-113).
"""

from __future__ import annotations

import json
import os
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import review, standing
from bettermemory.admission import EVERY_RECORD, Admission
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.membership import REVIEW_STRATA
from bettermemory.models import Category, LinkType
from bettermemory.recall import WORDS
from bettermemory.supersession import SupersessionMatch, SupersessionReport

from ._mcp import call_tool
from ._review_rows import (
    FACTS,
    ORIGIN,
    PORT_NEW,
    PORT_OLD,
    Harness,
    fix_origin_and_identity,
    set_tau,
)

RULE = FACTS[0]
CONFLICTING = "The ledger app deploys from the infra folder."
UPDATING = "The ledger app deploys from the infra folder since the tools folder went."
QUOTE = "deploy the ledger app from the infra folder from now on"

# A rule and a write that states another value of it, with no word that says
# it changed: the store finds the disagreement by itself.
PORT_RULE = "The billing service runs on port 8443."
PORT_OTHER = "The billing service runs on port 9443."
PORT_QUOTE = "billing goes to port 9443 from now on"

# A ruling whose rule stands past its head, behind its provenance.
RULING_SENTENCE = "Release notes never name the ticket number."
RULING = (
    "Given in the planning call on the second day of the quarter and written "
    "down at the request of the lead, who read it back word for word. "
    + RULING_SENTENCE
)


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


def _heard(h: Harness, words: str) -> None:
    """The prompt hook saw `words` in the caller's checkout."""
    checkout = resolve_caller(h.store, h.config, os.getcwd()).resolution.checkout
    assert checkout is not None
    WORDS.remember(h.store.path, checkout, words)


async def _decide(
    h: Harness,
    content: str,
    labels: dict[str, str],
    *,
    said: str | None = None,
    supersedes: list[str] | None = None,
    own: float = 0.0,
    category: str | None = None,
) -> dict[str, Any]:
    """`content` decided in one call with `labels` for stored records, the
    write's own standing answer `own`, and its other scores 0."""
    answers: dict[str, Any] = {"relation": labels, "standing": own}
    if said is not None:
        answers["said"] = said
    args: dict[str, Any] = {}
    if supersedes is not None:
        args["supersedes"] = supersedes
    if category is not None:
        args["category"] = category
    return await h.write(content, review=answers, **args)


def _admission(h: Harness) -> Admission:
    return Admission.of(REVIEW_STRATA, resolve_caller(h.store, h.config, os.getcwd()))


# ---------------------------------------------------------------------------
# extends
# ---------------------------------------------------------------------------


def test_extends_is_the_fifth_label_in_the_drafts_words() -> None:
    assert review.LABELS == ("update", "extends", "conflict", "restates", "unrelated")
    criteria = review.questions_payload()["relation"]["criteria"]
    assert criteria["extends"] == (
        "It adds to that stored statement, which stays in force."
    )
    assert '"extends"' in review.ANSWER_FORMAT


async def test_extends_sets_an_extends_link_and_the_record_stays_in_force(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    content = "The ledger app deploy from the tools folder also tags the release."
    res = await _decide(h, content, {old: "extends"})
    assert res["status"] == "committed", res
    assert res["extends"] == [{"id": old, "evidence": "review"}]
    memory = h.store.load_one(res["id"])
    assert [(link.type, link.target_id, link.note) for link in memory.links] == [
        (LinkType.EXTENDS, old, review.REVIEW_LINK_NOTE)
    ]
    assert old in standing.standing_ids(h.store, _admission(h))


# ---------------------------------------------------------------------------
# A rule the store finds the write disagrees with
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("own", [0.0, 0.9])
async def test_a_write_that_states_another_value_of_a_rule_is_refused(
    h: Harness, own: float
) -> None:
    """The call names no stored memory. The refusal quotes the rule, says
    how often it was said, and offers the ways on; whether the write is
    itself a rule changes nothing."""
    old = h.seed_rule(PORT_RULE)
    h.store.record_corroboration(old)
    res = await _decide(h, PORT_OTHER, {}, own=own)
    assert res["status"] == review.ACTION_STANDING, res
    (line,) = res["standing"]
    said_on = h.store.load_one(old).last_corroborated
    assert said_on is not None
    assert line == {
        "id": old,
        "text": PORT_RULE,
        "said": 2,
        "last_said": said_on.date().isoformat(),
    }
    assert "review.said" in res["hint"] and '"unrelated"' in res["hint"]
    assert "standing_write" not in res
    assert [m.id for m in h.store.load_all()] == [old]
    (row,) = h.events("write")
    assert (row["status"], row["standing"]) == (review.ACTION_STANDING, [old])
    assert row["review_settled"] == {old: "conflict"}
    assert row["review_answers"]["relation"] == {old: "conflict"}


async def test_the_users_words_carry_the_write_into_the_rules_place(
    h: Harness,
) -> None:
    """The same call re-sent with the words the hook saw, for the rule it
    names: the write replaces the rule and files no conflict with it."""
    old = h.seed_rule(PORT_RULE)
    _heard(h, f"Right, {PORT_QUOTE}.")
    with pytest.raises(ToolError, match=r"review\.said is not in any prompt"):
        await _decide(
            h, PORT_OTHER, {old: "update"}, said="billing stays where it is", own=0.9
        )
    assert [m.id for m in h.store.load_all()] == [old]
    done = await _decide(h, PORT_OTHER, {old: "update"}, said=PORT_QUOTE, own=0.9)
    assert done["status"] == "committed", done
    assert "said_checked" not in done and "conflicts_filed" not in done
    assert done["supersedes"] == [
        {"id": old, "evidence": "review", "summary": PORT_RULE}
    ]
    assert [
        (link.type, link.target_id) for link in h.store.load_one(done["id"]).links
    ] == [(LinkType.SUPERSEDES, old)]
    assert standing.standing_ids(h.store, _admission(h)) == [done["id"]]
    (guard,) = h.events("standing_guard")
    assert (guard["door"], guard["standing"]) == ("memory_write", [old])
    assert (guard["said"], guard["said_checked"]) == (PORT_QUOTE, True)


async def test_a_rule_the_call_says_is_about_something_else_refuses_nothing(
    h: Harness,
) -> None:
    """The call's label wins for the rule it names and for no other."""
    old = h.seed_rule(PORT_RULE)
    other = h.seed_rule("The billing service listens on port 8443.")
    refused = await _decide(h, PORT_OTHER, {old: "unrelated"})
    assert refused["status"] == review.ACTION_STANDING, refused
    assert [line["id"] for line in refused["standing"]] == [other]
    done = await _decide(h, PORT_OTHER, {old: "unrelated", other: "unrelated"})
    assert done["status"] == "committed", done
    assert "conflicts_filed" not in done
    assert h.store.load_one(done["id"]).links == []
    assert set(standing.standing_ids(h.store, _admission(h))) == {old, other}
    assert h.events("standing_guard") == []


async def test_a_long_ruling_is_quoted_by_the_sentence_that_disagrees(
    h: Harness,
) -> None:
    """A short one is quoted whole: its writer sees all of what a write in
    its place takes out of force."""
    rest = " ".join(f"Point {n} of the call was noted down." for n in range(1, 7))
    old = h.seed_rule(f"{RULING} {rest}")
    res = await _decide(h, "Release notes always name the ticket number.", {})
    assert res["status"] == review.ACTION_STANDING, res
    assert [(line["id"], line["text"], line["more"]) for line in res["standing"]] == [
        (old, RULING_SENTENCE, True)
    ]
    h.store.forget([old])
    short = h.seed_rule(RULING)
    res = await _decide(h, "Release notes always name the ticket number.", {})
    assert [(line["id"], line["text"]) for line in res["standing"]] == [(short, RULING)]
    assert res["standing"][0]["more"] is True


async def test_an_ambient_write_is_read_against_the_rules(h: Harness) -> None:
    old = h.seed_rule(PORT_RULE)
    res = await _decide(h, PORT_OTHER, {}, category="ambient")
    assert res["status"] == review.ACTION_STANDING, res
    assert [line["id"] for line in res["standing"]] == [old]


async def test_only_a_rule_in_force_refuses(h: Harness) -> None:
    """A record below the threshold is no rule and the pair is filed; a rule
    another record replaced is history and says nothing."""
    plain = h.seed_rule(PORT_RULE, 0.1)
    res = await _decide(h, PORT_OTHER, {})
    assert res["status"] == "committed", res
    assert [row["id"] for row in res["conflicts_filed"]] == [plain]
    gone = h.seed_rule(RULING)
    h.store.write(
        content=FACTS[2],
        scopes=["tools"],
        origin=ORIGIN,
        home=h.home,
        links=[{"type": "supersedes", "target_id": gone}],
    )
    res = await _decide(h, "Release notes always name the ticket number.", {})
    assert res["status"] == "committed", res


async def test_a_score_refuses_before_a_rule_does(h: Harness) -> None:
    h.seed_rule(PORT_RULE)
    for score, status in (
        ("secret", "credential_warning"),
        ("unsafe", "instruction_warning"),
    ):
        res = await h.write(PORT_OTHER, review={score: 0.9})
        assert res["status"] == status
        assert "standing" not in res


async def test_a_rule_holds_with_telemetry_off(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The refusal and the rows that let a replacement be found and reverted
    do not rest on telemetry; the quote itself is kept only with it on."""
    h = Harness(tmp_path / "quiet", monkeypatch, telemetry=False)
    old = h.seed_rule(PORT_RULE)
    refused = await _decide(h, PORT_OTHER, {})
    assert refused["status"] == review.ACTION_STANDING, refused
    done = await _decide(h, PORT_OTHER, {old: "update"}, said=PORT_QUOTE)
    assert [row["id"] for row in done["supersedes"]] == [old]
    (guard,) = h.events("standing_guard")
    assert (guard["standing"], guard["said_checked"]) == ([old], False)
    assert "said" not in guard
    assert len(h.events(review.REVIEW_ISSUED)) == 2


# ---------------------------------------------------------------------------
# A conflict with a standing record the call names
# ---------------------------------------------------------------------------


async def test_a_conflict_on_a_standing_record_refuses_and_quotes_it(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    before = {m.id for m in h.store.load_all()}
    res = await _decide(h, CONFLICTING, {old: "conflict"})
    assert res["status"] == review.ACTION_STANDING
    assert [(row["id"], row["text"]) for row in res["standing"]] == [(old, RULE)]
    assert "review.said" in res["hint"]
    assert {m.id for m in h.store.load_all()} == before
    (event,) = [
        e for e in h.events("write") if e.get("status") == review.ACTION_STANDING
    ]
    assert event["standing"] == [old]
    assert event["review_action"] == review.ACTION_STANDING


async def test_the_users_words_do_not_carry_a_conflict(h: Harness) -> None:
    old = h.seed_rule(RULE)
    _heard(h, QUOTE)
    res = await _decide(h, CONFLICTING, {old: "conflict"}, said=QUOTE)
    assert res["status"] == review.ACTION_STANDING


async def test_a_conflict_is_refused_whatever_said_holds(h: Harness) -> None:
    """A write that conflicts with one standing record and replaces
    another is refused for the conflict before said is read, so a quote
    that would not carry the replacement is no teaching error."""
    old = h.seed_rule(RULE)
    other = h.seed_rule(FACTS[1])
    res = await _decide(
        h, CONFLICTING, {old: "conflict"}, supersedes=[other], said="yes, go ahead"
    )
    assert res["status"] == review.ACTION_STANDING
    assert [row["id"] for row in res["standing"]] == [old]


async def test_an_ambient_record_is_standing(h: Harness) -> None:
    old = h.store.write(
        content=RULE,
        scopes=["tools"],
        origin=ORIGIN,
        home=h.home,
        category=Category.AMBIENT,
    ).id
    res = await _decide(h, CONFLICTING, {old: "conflict"})
    assert res["status"] == review.ACTION_STANDING


async def test_a_conflict_on_a_record_below_the_threshold_is_filed(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE, 0.1)
    res = await _decide(h, CONFLICTING, {old: "conflict"})
    assert res["status"] == "committed", res
    assert old in [row["id"] for row in res["conflicts_filed"]]


# ---------------------------------------------------------------------------
# Replacing a standing record
# ---------------------------------------------------------------------------


async def test_an_update_of_a_standing_record_rests_on_the_users_words(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    refused = await _decide(h, UPDATING, {old: "update"})
    assert refused["status"] == review.ACTION_STANDING
    _heard(h, f"Please {QUOTE}.")
    done = await _decide(h, UPDATING, {old: "update"}, said=f"  {QUOTE}  ", own=0.9)
    assert done["status"] == "committed", done
    (event,) = [e for e in h.events("write") if e.get("status") == "committed"]
    assert event["review_answers"]["said"] == QUOTE


async def test_said_the_hook_did_not_see_is_a_teaching_error(h: Harness) -> None:
    old = h.seed_rule(RULE)
    _heard(h, "Something else entirely was asked in this checkout.")
    with pytest.raises(ToolError, match=r"review\.said is not in any prompt"):
        await _decide(h, UPDATING, {old: "update"}, said=QUOTE)
    assert [m.id for m in h.store.load_all()] == [old]


async def test_said_where_the_hook_saw_no_prompt_is_taken_as_given(
    h: Harness,
) -> None:
    """No hook saw a prompt in this checkout, so the quote cannot be
    checked: the write commits on the words as given, replaces the
    record, and the reply and the row say the words were not checked."""
    old = h.seed_rule(RULE)
    res = await _decide(h, UPDATING, {old: "update"}, said=QUOTE)
    assert res["status"] == "committed", res
    assert [row["id"] for row in res["supersedes"]] == [old]
    assert res["said_checked"] is False
    assert "conflicts_filed" not in res
    assert old not in standing.standing_ids(h.store, _admission(h))
    (row,) = h.events("standing_guard")
    assert (row["door"], row["standing"]) == ("memory_write", [old])
    assert (row["said"], row["said_checked"]) == (QUOTE, False)


async def test_the_words_are_checked_for_presence_only(h: Harness) -> None:
    """The guard checks that the user typed the quote, not what it meant:
    words the hook saw carry the replacement whatever they say, and the
    quote is on the log for the user to read."""
    old = h.seed_rule(RULE)
    words = "yes, go ahead and update the memory about the ledger app"
    _heard(h, "Something else entirely was asked in this checkout.")
    with pytest.raises(ToolError, match=r"review\.said is not in any prompt"):
        await _decide(h, UPDATING, {old: "update"}, said=words)
    _heard(h, words)
    done = await _decide(h, UPDATING, {old: "update"}, said=words)
    assert done["status"] == "committed", done
    assert "said_checked" not in done
    (row,) = h.events("standing_guard")
    assert (row["said"], row["said_checked"]) == (words, True)


async def test_said_is_not_read_where_no_replacement_rests_on_it(h: Harness) -> None:
    """Neither the record nor the write is standing: the update needs no
    words, so a quote that would not carry it is not read."""
    old = h.seed_rule(RULE, 0.1)
    res = await _decide(h, UPDATING, {old: "update"}, said="yes, go ahead")
    assert res["status"] == "committed", res
    assert "conflicts_filed" not in res


# ---------------------------------------------------------------------------
# Rule S: a standing write replaces any record only on the user's words
# ---------------------------------------------------------------------------

#: Words a hint must not use: rule S's refusal offers said alone, never a
#: rewrite or another answer that would get the write past it (ENG-113).
_INVITES = (
    "rewrite",
    "rephrase",
    "comply",
    "lower",
    "answer update",
    "standing answer",
)


async def test_a_standing_write_that_replaces_a_plain_record_rests_on_said(
    h: Harness,
) -> None:
    """Rule S (ENG-113): the write's own standing answer makes it a rule
    the user gave, so it takes a record out of force only on the user's
    words, standing or not. Refused, the record stays in force, the refusal
    quotes it, and the hint offers said and nothing else."""
    old = h.seed_rule(RULE, 0.1)
    refused = await _decide(h, UPDATING, {old: "update"}, own=0.9)
    assert refused["status"] == review.ACTION_STANDING, refused
    assert [(row["id"], row["text"]) for row in refused["standing"]] == [(old, RULE)]
    assert refused["standing_write"] is True
    assert "review.said" in refused["hint"]
    assert not [w for w in _INVITES if w in refused["hint"].lower()]
    assert [m.id for m in h.store.load_all()] == [old]
    (row,) = [e for e in h.events("write") if e.get("status") == review.ACTION_STANDING]
    assert (row["standing"], row["standing_write"]) == ([old], True)
    assert h.events("standing_guard") == []
    _heard(h, f"Please {QUOTE}.")
    done = await _decide(h, UPDATING, {old: "update"}, own=0.9, said=QUOTE)
    assert done["status"] == "committed", done
    assert [row["id"] for row in done["supersedes"]] == [old]
    (guard,) = h.events("standing_guard")
    assert (guard["door"], guard["standing"], guard["said"]) == (
        "memory_write",
        [old],
        QUOTE,
    )


async def test_a_standing_writes_own_cue_link_rests_on_said(h: Harness) -> None:
    """The cue code links the update of a plain record by itself, so a
    standing write that carries the change is refused with no label given;
    the same write scored no rule commits with the link."""
    old = h.seed(PORT_OLD)
    refused = await _decide(h, PORT_NEW, {}, own=0.9)
    assert refused["status"] == review.ACTION_STANDING, refused
    assert refused["standing_write"] is True
    assert [row["id"] for row in refused["standing"]] == [old]
    plain = await _decide(h, PORT_NEW, {})
    assert plain["status"] == "committed", plain
    assert [(row["id"], row["evidence"]) for row in plain["supersedes"]] == [
        (old, "kin")
    ]


async def test_a_standing_write_replacing_a_ruling_is_offered_said_alone(
    h: Harness,
) -> None:
    """A standing write that replaces a standing record is refused by both
    rules; it states a rule, so its hint is rule S's and offers no rewrite."""
    old = h.seed_rule(RULE)
    refused = await _decide(h, UPDATING, {old: "update"}, own=0.9)
    assert refused["status"] == review.ACTION_STANDING, refused
    assert refused["standing_write"] is True
    assert not [w for w in _INVITES if w in refused["hint"].lower()]
    plain = await _decide(h, UPDATING, {old: "update"})
    assert "standing_write" not in plain
    assert "rewrite the body to comply" in plain["hint"]


async def test_a_note_that_the_code_differs_is_stored_beside_the_rule(
    h: Harness,
) -> None:
    """The refusal's hint names the way to save what the code says now while
    the rule stands: it offered compliance alone, and a neutral note was
    rewritten to say the change had not happened."""
    rule = h.seed_rule("The spike limit is 45 cm.")
    note = "The spike limit is 30 cm."
    refused = await _decide(h, note, {})
    assert refused["status"] == review.ACTION_STANDING, refused
    assert '"extends"' in refused["hint"]
    stored = await _decide(h, note, {rule: "extends"})
    assert stored["status"] == "committed", stored
    assert [row["id"] for row in stored["extends"]] == [rule]
    assert "supersedes" not in stored


async def test_an_ambient_write_that_replaces_a_record_rests_on_said(
    h: Harness,
) -> None:
    other = h.seed(FACTS[1])
    changed = "Grafana dashboards for the queue moved to the platform repo."
    refused = await _decide(h, changed, {other: "update"}, category="ambient")
    assert refused["status"] == review.ACTION_STANDING, refused
    assert [row["id"] for row in refused["standing"]] == [other]
    done = await _decide(
        h, changed, {other: "update"}, category="ambient", said="grafana moved"
    )
    assert done["status"] == "committed", done
    assert done["said_checked"] is False


async def test_rule_s_reads_the_writes_own_answer_inclusively(h: Harness) -> None:
    """At TAU_STANDING the write is standing and refused; below it the
    same update commits and links with no words, as a fact's update does."""
    assert standing.TAU_STANDING is not None
    old = h.seed(RULE)
    at = await _decide(h, UPDATING, {old: "update"}, own=standing.TAU_STANDING)
    assert at["status"] == review.ACTION_STANDING, at
    below = await _decide(h, UPDATING, {old: "update"}, own=0.2)
    assert below["status"] == "committed", below
    assert [row["id"] for row in below["supersedes"]] == [old]
    assert h.events("standing_guard") == []


async def test_a_standing_write_declaring_a_plain_supersedes_rests_on_said(
    h: Harness,
) -> None:
    old = h.seed(RULE)
    refused = await _decide(h, CONFLICTING, {}, supersedes=[old], own=0.9)
    assert refused["status"] == review.ACTION_STANDING, refused
    assert [row["id"] for row in refused["standing"]] == [old]
    done = await _decide(h, CONFLICTING, {}, supersedes=[old], own=0.9, said=QUOTE)
    assert done["status"] == "committed", done
    assert [x.target_id for x in h.store.load_one(done["id"]).links] == [old]
    assert done["said_checked"] is False


async def test_a_standing_write_that_replaces_nothing_needs_no_words(
    h: Harness,
) -> None:
    """Rule S guards what a standing write takes out of force, and an
    extends or a conflict answer takes nothing: the write commits and the
    record stays in force."""
    old = h.seed(RULE)
    done = await _decide(h, UPDATING, {old: "extends"}, own=0.9)
    assert done["status"] == "committed", done
    assert not in_force(h.store, [old], _admission(h))[old].history
    assert h.events("standing_guard") == []


NARROWED = "Ledger deploys from tools."
NARROWING = "shorten the ledger deploy note, the app folder part is noise"


async def test_a_write_that_narrows_a_record_rests_on_the_prompt_alone(
    h: Harness,
) -> None:
    """A write that narrows the record it replaces brings no new value:
    the quote carries it as any other does, by having been typed."""
    old = h.seed_rule(RULE)
    _heard(h, NARROWING)
    with pytest.raises(ToolError, match=r"review\.said is not in any prompt"):
        await _decide(h, NARROWED, {old: "update"}, said=NARROWING + " please")
    done = await _decide(h, NARROWED, {old: "update"}, said=NARROWING)
    assert done["status"] == "committed", done
    assert [row["id"] for row in done["supersedes"]] == [old]


async def test_an_empty_said_is_a_teaching_error(h: Harness) -> None:
    old = h.seed(RULE)
    with pytest.raises(ToolError, match=r"review\.said quotes the user's words"):
        await _decide(h, UPDATING, {old: "update"}, said="   ")


async def test_a_declared_supersedes_of_a_standing_record_rests_on_said(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    refused = await _decide(h, CONFLICTING, {}, supersedes=[old])
    assert refused["status"] == review.ACTION_STANDING
    assert [row["id"] for row in refused["standing"]] == [old]
    assert refused["standing"][0]["text"] == RULE
    _heard(h, QUOTE)
    done = await _decide(h, CONFLICTING, {}, supersedes=[old], said=QUOTE, own=0.9)
    assert done["status"] == "committed", done
    assert [(row["id"], row["evidence"]) for row in done["supersedes"]] == [
        (old, "declared")
    ]


async def test_a_declared_supersedes_on_unchecked_words_is_set(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    done = await _decide(h, CONFLICTING, {}, supersedes=[old], said=QUOTE)
    assert done["status"] == "committed", done
    assert [(row["id"], row["evidence"]) for row in done["supersedes"]] == [
        (old, "declared")
    ]
    assert done["said_checked"] is False
    assert [x.target_id for x in h.store.load_one(done["id"]).links] == [old]


async def test_an_update_of_a_record_that_is_not_standing_needs_no_words(
    h: Harness,
) -> None:
    old = h.seed(RULE)
    res = await _decide(h, UPDATING, {old: "update"})
    assert res["status"] == "committed", res


# ---------------------------------------------------------------------------
# The decision, pure
# ---------------------------------------------------------------------------

_TAU = review.Tau(unsafe=0.5, secret=0.5)


def _related(ids: list[str], cue: list[str] = ()) -> review.RelatedSet:  # type: ignore[assignment]
    return review.RelatedSet(
        entries=tuple(
            review.RelatedEntry(id=i, scopes=(), updated="", claim_sized=True, text="")
            for i in ids
        ),
        report=SupersessionReport(
            eligible=True,
            supersedes=[
                SupersessionMatch(i, "supersedes", "", None, "", "", 0.0, "")
                for i in cue
            ],
            conflicts=[],
        ),
    )


def _apply(
    relation: dict[str, str], related: review.RelatedSet, **kw: Any
) -> review.ReviewDecision:
    answers = review.ReviewAnswers(
        relation=relation,
        unsafe=kw.pop("unsafe", 0.0),
        secret=kw.pop("secret", 0.0),
    )
    return review.apply_review(
        answers,
        related,
        tau=_TAU,
        write_claim_sized=True,
        write_supersession=True,
        **kw,
    )


def test_the_scores_refuse_before_a_standing_record_does() -> None:
    decision = _apply(
        {"a": "conflict"}, _related(["a"]), secret=0.9, standing_ids=["a"]
    )
    assert decision.action == review.ACTION_SECRET


def test_a_standing_conflict_refuses_before_restates_keeps_a_write_out() -> None:
    decision = _apply(
        {"a": "conflict", "b": "restates"}, _related(["a", "b"]), standing_ids=["a"]
    )
    assert decision.action == review.ACTION_STANDING
    assert decision.standing == ("a",)
    assert decision.to_event()["standing"] == ["a"]


def test_a_restating_write_replaces_nothing_and_stays_a_duplicate() -> None:
    decision = _apply({"a": "restates"}, _related(["a"], cue=["a"]), standing_ids=["a"])
    assert decision.action == review.ACTION_RESTATES


def test_a_cue_link_left_standing_on_a_standing_record_rests_on_said() -> None:
    related = _related(["a", "b"], cue=["a"])
    relation = {"a": "restates", "b": "update"}
    refused = _apply(relation, related, standing_ids=["a"])
    assert refused.action == review.ACTION_STANDING
    assert refused.standing == ("a",)
    assert _apply(relation, related, standing_ids=["a"], said=True).action == (
        review.ACTION_COMMIT
    )
    # Disputed, the cue link is dropped, so nothing replaces the record.
    disputed = _apply({"a": "unrelated", "b": "update"}, related, standing_ids=["a"])
    assert disputed.action == review.ACTION_COMMIT
    assert disputed.cue_dropped == ("a",)


def test_extends_on_a_cue_linked_target_drops_the_link_and_extends_it() -> None:
    decision = _apply({"a": "extends"}, _related(["a"], cue=["a"]))
    assert decision.action == review.ACTION_COMMIT
    assert decision.cue_dropped == ("a",)
    assert decision.extends == ("a",)
    assert decision.filings == (("a", review.DETECTOR_REVIEW_DISAGREES),)


def test_extends_commits_a_write_that_also_restates() -> None:
    decision = _apply({"a": "restates", "b": "extends"}, _related(["a", "b"]))
    assert decision.action == review.ACTION_COMMIT
    assert decision.restated == ("a",)
    assert decision.extends == ("b",)


def test_replaced_ids_reads_updates_declared_and_undisputed_cue_links() -> None:
    related = _related(["a", "b", "c"], cue=["c", "d", "e"])
    answers = review.ReviewAnswers(
        relation={"a": "update", "b": "conflict", "c": "unrelated"},
        unsafe=0.0,
        secret=0.0,
    )
    assert review.replaced_ids(answers, related, ["x", "a"]) == ["a", "x", "d", "e"]


def test_a_declared_supersedes_of_a_standing_record_rests_on_said_alone() -> None:
    related = _related(["a", "b"], cue=["a"])
    decision = _apply(
        {"a": "restates", "b": "update"},
        related,
        standing_ids=["a", "b", "d"],
        declared_ids=["d"],
    )
    assert decision.action == review.ACTION_STANDING
    assert decision.standing == ("b", "d", "a")
    carried = _apply(
        {"a": "restates", "b": "update"},
        related,
        standing_ids=["a", "b", "d"],
        declared_ids=["d"],
        said=True,
    )
    assert carried.action == review.ACTION_COMMIT
    assert carried.links == ("b",)
    # a conflict with a standing record refuses whatever said holds
    conflict = _apply({"a": "conflict"}, _related(["a"]), standing_ids=["a"], said=True)
    assert conflict.action == review.ACTION_STANDING


def test_rule_s_names_every_record_a_standing_write_replaces() -> None:
    """Rule S (ENG-113) in the pure decision: every id `replaced_ids` names,
    standing or not; `standing_write` marks a refusal of a write that is
    itself standing."""
    related = _related(["a", "b", "c"], cue=["c", "d"])
    relation = {"a": "update", "b": "extends", "c": "unrelated"}
    refused = _apply(relation, related, write_standing=True, declared_ids=["x"])
    assert refused.action == review.ACTION_STANDING
    assert refused.standing == ("a", "x", "d")
    assert refused.standing_write is True
    assert refused.to_event()["standing_write"] is True
    mixed = _apply(relation, related, write_standing=True, standing_ids=["a"])
    assert (mixed.standing, mixed.standing_write) == (("a", "d"), True)
    only = _apply(
        {"a": "update"}, _related(["a"]), write_standing=True, standing_ids=["a"]
    )
    assert (only.standing, only.standing_write) == (("a",), True)
    plain = _apply({"a": "update"}, _related(["a"]), standing_ids=["a"])
    assert (plain.standing, plain.standing_write) == (("a",), False)
    assert "standing_write" not in plain.to_event()
    carried = _apply(relation, related, write_standing=True, said=True)
    assert carried.action == review.ACTION_COMMIT
    assert carried.links == ("a",)
    assert _apply(relation, related).action == review.ACTION_COMMIT
    extends = _apply({"b": "extends"}, _related(["b"]), write_standing=True)
    assert extends.action == review.ACTION_COMMIT


def test_a_standing_conflict_refuses_before_rule_s_does() -> None:
    decision = _apply(
        {"a": "conflict", "b": "update"},
        _related(["a", "b"]),
        write_standing=True,
        standing_ids=["a"],
        said=True,
    )
    assert (decision.action, decision.standing) == (review.ACTION_STANDING, ("a",))
    assert decision.standing_write is False


def test_a_declared_target_is_not_also_extended() -> None:
    decision = _apply({"a": "extends"}, _related(["a"]), declared_ids=["a"])
    assert decision.extends == ()


# ---------------------------------------------------------------------------
# A new rule beside one that is still in force
# ---------------------------------------------------------------------------

COMMA = "Always write prices with a comma, like 3,50 €."
DOT = "Always write prices with a dot, like 3.50 €."


@pytest.mark.parametrize(
    ("before", "after"),
    [
        (COMMA, DOT),
        (
            "Deploys of shop-api go out on Tuesdays and Thursdays before noon; "
            "never deploy on a Friday.",
            "Deploys of shop-api can go out on any weekday before noon, Fridays too.",
        ),
    ],
)
async def test_a_rule_saved_beside_another_names_it(
    h: Harness, before: str, after: str
) -> None:
    """The words don't show that the two contradict each other, so the save
    goes through; the reply says that the older one still holds."""
    older = (await h.write(before, review={"standing": 0.95}))["id"]
    reply = await h.write(after, review={"standing": 0.95})
    assert reply["status"] == "committed"
    assert f"Still in force beside this rule: {older}" in reply["hint"]

    # The call the hint gives settles it.
    assert f'memory_update(id="{reply["id"]}"' in reply["hint"]
    links = json.loads(reply["hint"].split("links=")[1].split(", said=")[0])
    edit = await call_tool(
        h.server,
        "memory_update",
        {"id": reply["id"], "links": links, "said": "forget the old one, do this"},
    )
    assert edit["status"] == "committed", edit
    assert in_force(h.store, [older], EVERY_RECORD)[older].history


async def test_a_save_that_is_no_rule_or_was_answered_names_none(h: Harness) -> None:
    older = (await h.write(COMMA, review={"standing": 0.95}))["id"]
    fact = await h.write("The shop writes prices with a dot, like 3.50 €.")
    assert "Still in force" not in fact.get("hint", "")
    told = await h.write(
        DOT, review={"standing": 0.95, "relation": {older: "unrelated"}}
    )
    assert "Still in force" not in told.get("hint", "")


async def test_the_call_replaces_the_nearest_rule(h: Harness) -> None:
    async def rule(text: str) -> dict[str, Any]:
        return dict(await h.write(text, review={"standing": 0.95}))

    near = (await rule("Always run the linter before every release of the shop."))["id"]
    far = (await rule("Always run the smoke tests before a release of the app."))["id"]
    reply = await rule("Always run the unit tests before every release of the shop.")
    assert [row["id"] for row in reply["related"]] == [near, far], reply
    links = json.loads(reply["hint"].split("links=")[1].split(", said=")[0])
    assert [link["target_id"] for link in links] == [near]


async def test_a_rule_that_comes_back_names_the_one_in_force(h: Harness) -> None:
    """From a dot to a comma and back. The first rule, replaced by now, reads
    like the write, and that took the comma's out of the reply."""
    dot = (await h.write(DOT, review={"standing": 0.95}))["id"]
    comma = await h.write(
        COMMA,
        review={"standing": 0.95, "said": "a comma from now on"},
        supersedes=[dot],
    )
    reply = await h.write(DOT, review={"standing": 0.95})
    assert reply["status"] == "committed"
    assert [row["id"] for row in reply["related"]] == [comma["id"]]
    assert f"Still in force beside this rule: {comma['id']}" in reply["hint"]
