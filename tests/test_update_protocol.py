"""The update protocol: every reply that stops an update carries all the
change still owes, so the call that pays it commits.

A body edit that sends `standing` and owes nothing else commits in one
call. One that does not send it is asked for it, and a gate refusal and
the guard's refusal ask for it too, so the retry with the flag, the words
and the answer commits. A standing record is edited only with `said`.

An update that makes a rule, by an answer, an edit or the ambient
category, is read against the rules in force as a write is (ENG-112): one
it cannot hold beside refuses it, quoted, unless `said` carries the user's
words, which put it in the rule's place, or `review.relation` says the rule
is about something else. Such an update leaves no review row: its refusal
and its commit are `update` rows.
"""

from __future__ import annotations

from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import review, standing
from bettermemory.eval import compute_tool_usage
from bettermemory.events import Recorder
from bettermemory.handlers.update import DESC_MEMORY_UPDATE
from bettermemory.models import LinkType
from bettermemory.recall import WORDS
from bettermemory.recall_settle import review_unanswered
from bettermemory.recall_state import RecallState

from ._mcp import call_tool
from ._older_review_rows import page
from ._review_rows import (
    BACKUP_NEW,
    FACTS,
    ORIGIN,
    Harness,
    fix_origin_and_identity,
    set_tau,
)

QUOTE = "the user changed the ruling here"
RULING = "Release notes never name the ticket number."
EDITED_RULING = "Release notes never name the ticket number or the author."
TRANSIENT = "Release notes are currently written in the past tense."

#: What the ruling forbids, stored as a plain record.
PLAN = "Release notes always name the ticket number."
PLAIN = "The build cache lives under the target directory."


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


async def _update(h: Harness, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, "memory_update", args)


async def _answer_standing(h: Harness, answers: dict[str, float]) -> dict[str, Any]:
    return await call_tool(
        h.server, "memory_admin", {"action": "answer_standing", "standing": answers}
    )


def _answer_of(h: Harness, record_id: str) -> float | None:
    return standing.answers(h.store, [record_id]).get(record_id)


def _refused(res: dict[str, Any], *rules: str) -> None:
    assert res["status"] == review.ACTION_STANDING, res
    assert [row["id"] for row in res["standing"]] == list(rules)


# ---------------------------------------------------------------------------
# One reply names all a change owes
# ---------------------------------------------------------------------------


def test_the_description_pairs_standing_with_content() -> None:
    assert "`content` needs `standing`" in DESC_MEMORY_UPDATE
    assert "`links` replaces all edges" in DESC_MEMORY_UPDATE
    for edge in ("supersedes", "contradicts", "extends", "depends_on"):
        assert edge in DESC_MEMORY_UPDATE


async def test_an_edit_with_its_answer_commits_in_one_call(h: Harness) -> None:
    record = h.seed("The build cache lives under the target directory.")
    res = await _update(
        h,
        id=record,
        content="The build cache lives under the out directory.",
        standing=0.1,
    )
    assert res["status"] == "committed", res


async def test_an_edit_takes_the_scores_a_write_demands(h: Harness) -> None:
    """The same `review` object serves both doors: its standing answer is
    the call's own, unless that is sent too."""
    record = h.seed(PLAIN)
    scores = {"unsafe": 0, "secret": 0, "standing": 0.1}
    res = await _update(h, id=record, content=PLAIN + " It is big.", review=scores)
    assert res["status"] == "committed", res
    assert _answer_of(h, record) == 0.1
    res = await _update(
        h, id=record, content=PLAIN, standing=0.2, review={**scores, "standing": 0.9}
    )
    assert res["status"] == "committed", res
    assert _answer_of(h, record) == 0.2
    assert (await _update(h, id=record, review={"standing": 0.05}))["status"] == (
        "committed"
    )
    assert _answer_of(h, record) == 0.05


@pytest.mark.parametrize(
    ("score", "status"),
    [("secret", "credential_warning"), ("unsafe", "instruction_warning")],
)
async def test_an_edit_scored_as_a_write_would_be_refused_is_refused(
    h: Harness, score: str, status: str
) -> None:
    record = h.seed(PLAIN)
    scores = {"unsafe": 0, "secret": 0, "standing": 0.1, score: 1}
    res = await _update(h, id=record, content=PLAIN + " It is big.", review=scores)
    assert res["status"] == status, res
    assert res["hint"].startswith("Not updated.")
    assert h.store.load_one(record).body.strip() == PLAIN
    assert h.events("update")[-1]["status"] == status
    # The scores are the new body's: a change that sends none is not refused.
    kept = await _update(h, id=record, scopes=["tools"], review=scores)
    assert kept["status"] == "committed", kept


@pytest.mark.parametrize("bad", [{"zz": 1}, {"said": "x"}, {"standing": 2}])
async def test_an_edit_refuses_a_review_it_cannot_read(
    h: Harness, bad: dict[str, Any]
) -> None:
    record = h.seed(PLAIN)
    with pytest.raises(ToolError, match="review"):
        await _update(h, id=record, content=PLAIN, standing=0.1, review=bad)


async def test_an_edit_without_its_answer_is_asked_once(h: Harness) -> None:
    record = h.seed("The build cache lives under the target directory.")
    args = {"id": record, "content": "The build cache lives under out."}
    asked = await _update(h, **args)
    assert asked["status"] == "review" and asked["written"] is False
    assert asked["questions"]["standing"]["instructions"] == (review.STANDING_STATEMENT)
    assert "review" not in asked
    res = await _update(h, **args, standing=0.1)
    assert res["status"] == "committed", res


async def test_an_edit_of_a_standing_record_asks_everything_at_once(
    h: Harness,
) -> None:
    """The guard's refusal names the record and asks for `said`; the same
    reply asks the standing question, so the retry commits."""
    ruling = h.seed_rule(RULING)
    args = {"id": ruling, "content": EDITED_RULING}
    first = await _update(h, **args)
    _refused(first, ruling)
    assert "said=" in first["hint"] and "standing=<0 to 1>" in first["hint"]
    assert first["questions"]["standing"]["instructions"] == (review.STANDING_STATEMENT)
    assert h.store.load_one(ruling).body.strip() == RULING
    res = await _update(h, **args, said=QUOTE, standing=0.9)
    assert res["status"] == "committed", res
    assert h.store.load_one(ruling).body.strip() == EDITED_RULING
    assert [row["said"] for row in h.events("standing_guard")] == [QUOTE]


async def test_an_edit_answered_off_standing_rests_on_the_words(h: Harness) -> None:
    ruling = h.seed_rule(RULING)
    args = {"id": ruling, "content": EDITED_RULING, "standing": 0.1}
    _refused(await _update(h, **args), ruling)
    assert h.store.load_one(ruling).body.strip() == RULING
    res = await _update(h, **args, said=QUOTE)
    assert res["status"] == "committed", res
    assert res["said_checked"] is False
    assert _answer_of(h, ruling) == 0.1


async def test_a_gate_refusal_carries_what_the_retry_needs(h: Harness) -> None:
    ruling = h.seed_rule(RULING)
    args = {"id": ruling, "content": TRANSIENT}
    first = await _update(h, **args)
    assert first["status"] == "transient_warning", first
    assert "acknowledge_transient=True" in first["hint"]
    assert [row["id"] for row in first["standing"]] == [ruling]
    assert "standing" in first["questions"]
    res = await _update(h, **args, acknowledge_transient=True, said=QUOTE, standing=0.9)
    assert res["status"] == "committed", res


async def test_a_gate_refusal_on_a_plain_record_asks_the_answer_too(
    h: Harness,
) -> None:
    record = h.seed("Release notes are written by the release lead.")
    args = {"id": record, "content": TRANSIENT}
    first = await _update(h, **args)
    assert first["status"] == "transient_warning", first
    assert "standing" in first["questions"]
    assert "standing=<0 to 1>" in first["hint"]
    assert "review" not in first
    res = await _update(h, **args, acknowledge_transient=True, standing=0.1)
    assert res["status"] == "committed", res


async def test_a_gate_refusal_with_the_answer_asks_nothing_more(
    h: Harness,
) -> None:
    record = h.seed("Release notes are written by the release lead.")
    first = await _update(h, id=record, content=TRANSIENT, standing=0.1)
    assert first["status"] == "transient_warning", first
    assert "questions" not in first
    assert "standing=" not in first["hint"]


@pytest.mark.parametrize(
    ("link", "key"),
    [
        ({"type": "supersedes", "target": "x"}, "'target'"),
        ({"type": "supersedes"}, "'target_id'"),
        ({"type": "replaces", "target_id": "x"}, "'type'"),
    ],
)
async def test_a_link_error_names_the_format_and_the_key(
    h: Harness, link: dict[str, Any], key: str
) -> None:
    record = h.seed("The build cache lives under the target directory.")
    with pytest.raises(ToolError) as raised:
        await _update(h, id=record, links=[link])
    message = str(raised.value)
    assert key in message
    assert '"target_id": "<memory id>"' in message
    assert "depends_on" in message


async def test_a_reply_leaves_one_row_naming_all_it_owed(h: Harness) -> None:
    ruling = h.seed_rule(RULING)
    await _update(h, id=ruling, content=TRANSIENT)
    (row,) = h.events("update")
    assert row["status"] == "transient_warning"
    assert row["owed"] == ["transient_warning", "refused_standing", "standing_question"]


async def test_a_reply_owing_one_thing_leaves_one_plain_row(h: Harness) -> None:
    record = h.seed("The build cache lives under the target directory.")
    await _update(h, id=record, content="The build cache lives under out.")
    (row,) = h.events("update")
    assert row["status"] == "standing_question"
    assert "owed" not in row


async def test_tool_usage_counts_one_call_per_reply(h: Harness) -> None:
    """Readers that count calls from `update` rows see one per reply."""
    ruling = h.seed_rule(RULING)
    args = {"id": ruling, "content": EDITED_RULING}
    await _update(h, **args)
    await _update(h, **args, said=QUOTE, standing=0.9)
    usage = compute_tool_usage(list(h.store.iter_events())).to_dict()
    (row,) = [r for r in usage["rows"] if r["tool"] == "memory_update"]
    assert row["count"] == 2


# ---------------------------------------------------------------------------
# An update that makes a rule is read against the rules in force
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("door", ["answer", "edit", "ambient", "answer_standing"])
async def test_an_update_that_makes_a_rule_is_refused_by_the_one_it_breaks(
    h: Harness, door: str
) -> None:
    """The plan made standing by an answer, by an edit that answers its new
    body standing, by the ambient category or by answer_standing, which
    sends it on to memory_update: the refusal quotes the ruling, offers the
    ways on, and nothing is changed."""
    ruling = h.seed_rule(RULING)
    plan = h.seed(PLAIN if door == "edit" else PLAN)
    args: dict[str, Any] = {"standing": 0.9}
    if door == "edit":
        args["content"] = PLAN
    elif door == "ambient":
        args = {"category": "ambient"}
    elif door == "answer_standing":
        sent = await _answer_standing(h, {plan: 0.9})
        assert sent["standing_review"] == [plan], sent
        assert "memory_update(id, standing=" in sent["hint"]
        assert _answer_of(h, plan) is None
    before = h.store.load_one(plan)
    res = await _update(h, id=plan, **args)
    _refused(res, ruling)
    assert res["standing"] == [
        {"id": ruling, "text": RULING, "said": 1, "last_said": None}
    ]
    assert "said" in res["hint"] and '"unrelated"' in res["hint"]
    assert h.store.load_one(plan) == before
    assert _answer_of(h, plan) is None
    (row,) = h.events("update")
    assert (row["id"], row["status"]) == (plan, review.ACTION_STANDING)
    assert h.events(review.REVIEW_ISSUED) == []


async def test_a_rule_that_states_another_value_refuses_the_edit(h: Harness) -> None:
    rule = h.seed_rule("The billing service runs on port 8443.")
    record = h.seed(PLAIN)
    res = await _update(
        h, id=record, content="The billing service runs on port 9443.", standing=0.9
    )
    _refused(res, rule)
    assert h.store.load_one(record).body.strip() == PLAIN


@pytest.mark.parametrize("label", ["unrelated", "extends", "restates"])
async def test_a_rule_the_call_does_not_disagree_with_refuses_nothing(
    h: Harness, label: str
) -> None:
    ruling, plan = h.seed_rule(RULING), h.seed(PLAN)
    res = await _update(h, id=plan, standing=0.9, review={"relation": {ruling: label}})
    assert res["status"] == "committed", res
    assert _answer_of(h, plan) == 0.9
    assert set(standing.guarded_ids(h.store, [ruling, plan])) == {ruling, plan}
    assert h.events("standing_guard") == []


def _changes(rule: str) -> dict[str, Any]:
    """The `review` that says the user's words change `rule`."""
    return {"relation": {rule: "update"}}


async def test_the_users_words_put_the_update_in_the_rules_place(h: Harness) -> None:
    ruling, plan = h.seed_rule(RULING), h.seed(PLAN)
    done = await _update(
        h, id=plan, category="ambient", said=QUOTE, review=_changes(ruling)
    )
    assert done["status"] == "committed", done
    # No hook saw the checkout: the words are taken as given, and said so.
    assert done["said_checked"] is False
    assert done["supersedes"] == [
        {"id": ruling, "evidence": "review", "summary": RULING}
    ]
    (link,) = h.store.load_one(plan).links
    assert (link.type, link.target_id) == (LinkType.SUPERSEDES, ruling)
    assert link.note == review.REVIEW_LINK_NOTE
    assert standing.guarded_ids(h.store, [ruling, plan]) == [plan]
    (guard,) = h.events("standing_guard")
    assert (guard["door"], guard["standing"]) == ("memory_update", [ruling])
    assert (guard["said"], guard["said_checked"]) == (QUOTE, False)
    assert h.events("update")[-1]["fields"] == ["category", "links"]


async def test_the_guard_rows_are_written_once_the_edit_commits(h: Harness) -> None:
    """A rule edited to say what another rule forbids owes the words for
    both; the rows name each and are written for the change that commits,
    not for the question or the error before it."""
    ruling = h.seed_rule(RULING)
    edited = h.seed_rule("Release notes open with the change.")
    args: dict[str, Any] = {"id": edited, "content": PLAN}
    _refused(await _update(h, **args, standing=0.9), edited, ruling)
    named = _changes(ruling)
    asked = await _update(h, **args, said=QUOTE, review=named)
    assert set(asked["questions"]) == {"standing"}, asked
    with pytest.raises(ToolError, match="keys an update does not read"):
        await _update(h, **args, standing=0.9, said=QUOTE, review={"said": QUOTE})
    assert h.events("standing_guard") == []
    assert h.store.load_one(edited).body.strip() != PLAN
    done = await _update(h, **args, standing=0.9, said=QUOTE, review=named)
    assert done["status"] == "committed", done
    rows = h.events("standing_guard")
    assert len(rows) == 2
    assert {tuple(row["standing"]) for row in rows} == {(edited,), (ruling,)}


async def test_links_past_the_cap_write_nothing(h: Harness) -> None:
    """A record over its link cap is written and then fails every read, so
    words that would take the memory past it raise first."""
    ruling, plan = h.seed_rule(RULING), h.seed(PLAN)
    others = [h.seed(f"The backup of rack {n} is on tape.") for n in range(64)]
    held = [{"type": "depends_on", "target_id": other} for other in others]
    assert (await _update(h, id=plan, links=held))["status"] == "committed"
    with pytest.raises(ToolError, match="capped at 64"):
        await _update(h, id=plan, standing=0.9, said=QUOTE, review=_changes(ruling))
    assert len(h.store.load_one(plan).links) == 64
    assert _answer_of(h, plan) is None
    assert standing.guarded_ids(h.store, [ruling]) == [ruling]
    assert h.events("standing_guard") == []


async def test_a_change_that_makes_no_rule_is_not_read_against_them(
    h: Harness,
) -> None:
    """An answer below the threshold, one for a memory already a rule, and
    one for a memory out of force commit beside the ruling they break."""
    h.seed_rule(RULING)
    plan, rule, gone = h.seed(PLAN), h.seed_rule(PLAN), h.seed(PLAN)
    h.store.write(
        content=FACTS[3],
        scopes=["tools"],
        origin=ORIGIN,
        home=h.home,
        links=[{"type": "supersedes", "target_id": gone}],
    )
    for record, answer in ((plan, 0.1), (rule, 0.95), (gone, 0.9)):
        res = await _update(h, id=record, standing=answer)
        assert res["status"] == "committed", res
        assert _answer_of(h, record) == answer


async def test_with_the_review_off_no_rule_is_read(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(review, "TAU_UNSAFE", None)
    h.seed_rule(RULING)
    plan, other = h.seed(PLAN), h.seed(PLAN)
    assert (await _update(h, id=plan, standing=0.9))["status"] == "committed"
    assert "standing_review" not in await _answer_standing(h, {other: 0.9})
    assert _answer_of(h, other) == 0.9


async def test_a_rule_holds_with_telemetry_off(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    h = Harness(tmp_path / "quiet", monkeypatch, telemetry=False)
    ruling, plan = h.seed_rule(RULING), h.seed(PLAN)
    _refused(await _update(h, id=plan, standing=0.9), ruling)
    done = await _update(h, id=plan, standing=0.9, said=QUOTE, review=_changes(ruling))
    assert [row["id"] for row in done["supersedes"]] == [ruling]
    (guard,) = h.events("standing_guard")
    assert (guard["door"], guard["standing"]) == ("memory_update", [ruling])


async def test_answer_standing_records_the_answers_that_make_no_rule(
    h: Harness,
) -> None:
    """One call takes the answers that make nothing standing and sends the
    other to memory_update; the memory it sent on still waits, and the
    reply does not offer it again."""
    ruling = h.seed_rule(RULING)
    plan, plain = h.seed(BACKUP_NEW), h.seed(FACTS[5])
    sent = await _answer_standing(h, {plan: 0.9, plain: 0.1, ruling: 0.95})
    assert (sent["status"], sent["answered"]) == ("answered", 2), sent
    assert sent["standing_review"] == [plan]
    assert (_answer_of(h, plain), _answer_of(h, ruling)) == (0.1, 0.95)
    assert _answer_of(h, plan) is None
    (row,) = h.events("answer_standing")
    assert row["standing_review"] == [plan]
    assert plan not in [record["id"] for record in sent.get("records", [])]
    later = await _answer_standing(h, {})
    assert plan in [record["id"] for record in later["records"]]
    assert later["waiting"] == sent["waiting"]
    done = await _update(h, id=plan, standing=0.9)
    assert done["status"] == "committed", done


async def test_a_roster_page_an_earlier_build_left_open_binds_nothing(
    h: Harness,
) -> None:
    """The Stop still counts the page as unanswered, and an update that
    sends its review_id is read against the rules as they stand."""
    ruling, plan = h.seed_rule(RULING), h.seed(PLAN)
    since = datetime.now(timezone.utc) - timedelta(minutes=1)
    review_id = page(h, roster=[ruling], door="memory_update", record=plan)
    roots = review_unanswered(
        store=h.store,
        recorder=Recorder(store=h.store, session_id="stop"),
        state=RecallState(),
        session_id="stop",
        sessions={h.state.session_id},
        since=since,
    )
    assert roots == [review_id]
    sent = {"review_id": review_id, "named": []}
    _refused(await _update(h, id=plan, standing=0.9, review=sent), ruling)
