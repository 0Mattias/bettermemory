"""What the features do to each other over months of use: a memory replaced
in one project and then forgotten there, a rule that changes, a slot two
projects share for a while."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _handlers, standing
from bettermemory.admission import Admission
from bettermemory.health import report_for_store
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.membership import SESSION_BRIEF, Declaration
from bettermemory.origin import Origin
from bettermemory.project_file import PROJECT_FILE_NAME
from bettermemory.store import StandingAnswer
from bettermemory.store_returned import release_rewritten

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout, project_file

SPACES = "Always indent with four spaces."
TABS = "Always indent with tabs."


class Places(Harness):
    """A repository, a project of its own inside it, another repository and
    a folder outside any, and one server that is called from each."""

    def __init__(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        super().__init__(tmp_path / "store", monkeypatch)
        part = {f"part/{PROJECT_FILE_NAME}": project_file("part")}
        plain = tmp_path / "plain"
        plain.mkdir()
        self.at: dict[str, Path] = {
            "root": checkout(tmp_path / "root", files=part),
            "part": tmp_path / "root" / "part",
            "other": checkout(tmp_path / "other"),
            "plain": plain,
        }

    def caller(self, place: str) -> Any:
        return resolve_caller(self.store, self.config, str(self.at[place]))

    def go(self, place: str) -> None:
        here = Origin(cwd=str(self.at[place]))
        self.monkeypatch.chdir(self.at[place])
        self.monkeypatch.setattr(_handlers, "capture_origin", lambda *a, **k: here)

    def keep(self, place: str, text: str, *old: str, rule: bool = False) -> str:
        """`text` written at `place`, replacing the memories `old`."""
        record_id = self.store.write(
            content=text,
            scopes=["tools"],
            home=self.caller(place).home(),
            links=[{"type": "supersedes", "target_id": i} for i in old],
        ).id
        if rule:
            self.store.put_standing(record_id, StandingAnswer(0.9, "asked", "t/t"))
        return record_id

    async def forget(self, place: str, record_id: str, **more: Any) -> dict[str, Any]:
        self.go(place)
        res: dict[str, Any] = await call_tool(
            self.server, "memory_remove", {"id": record_id, **more}
        )
        assert res["removed"] == record_id, res
        return res

    def holds(self, place: str, record_id: str) -> bool:
        """Whether a session at `place` is given `record_id` as current."""
        view = Admission.of(SESSION_BRIEF, self.caller(place))
        found = in_force(self.store, [record_id], view)[record_id]
        return not found.history and not found.held


@pytest.fixture
def places(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Places:
    set_tau(monkeypatch)
    return Places(tmp_path, monkeypatch)


# ---- what is left when one project forgets its own version -----------------


@pytest.mark.parametrize(
    ("general", "special", "elsewhere"),
    [("plain", "root", "other"), ("root", "part", "root")],
)
async def test_forgetting_an_exception_leaves_the_general_rule_in_force(
    places: Places, general: str, special: str, elsewhere: str
) -> None:
    rule = places.keep(general, SPACES, rule=True)
    exception = places.keep(special, TABS, rule, rule=True)
    assert places.holds(elsewhere, rule) and not places.holds(special, rule)
    res = await places.forget(special, exception, said="forget the tabs rule")
    assert places.holds(elsewhere, rule) and places.holds(special, rule)
    assert "held" not in res and standing.held_ids(places.store) == set()
    (row,) = res["holds_again"]
    assert (row["id"], row["text"]) == (rule, SPACES) and "uncovered" not in res


async def test_an_exception_of_one_part_does_not_keep_the_old_owner_current(
    places: Places,
) -> None:
    old = places.keep("root", "Shipping is owned by Dmitri.")
    part = places.keep("part", "Shipping is owned by Farid.", old)
    new = places.keep("root", "Shipping is owned by Elena.", old)
    res = await places.forget("root", new)
    (row,) = res["uncovered"]
    assert row["id"] == old and "in_force" not in row
    assert not places.holds("root", old) and places.holds("part", part)
    assert standing.uncovered_ids(places.store) == {old}


async def test_a_rule_replaced_for_everyone_is_read_before_it_comes_back(
    places: Places,
) -> None:
    old = places.keep("root", SPACES, rule=True)
    places.keep("part", "Always indent with two spaces.", old, rule=True)
    new = places.keep("root", TABS, old, rule=True)
    res = await places.forget("root", new, said="forget the tabs rule")
    assert [row["id"] for row in res["held"]] == [old]
    assert not places.holds("root", old)


async def test_what_two_projects_replaced_is_named_where_it_holds_again(
    places: Places,
) -> None:
    old = places.keep("plain", "The office printer is at 10.0.0.5.")
    here = places.keep("root", "The office printer is at 10.0.0.9.", old)
    there = places.keep("other", "The office printer is at 10.0.0.7.", old)
    res = await places.forget("root", here)
    assert [(r["id"], r["in_force"]) for r in res["uncovered"]] == [(old, True)]
    assert places.holds("root", old) and places.holds("other", there)
    assert not places.holds("other", old)


async def test_one_of_two_replacements_in_a_project_uncovers_nothing(
    places: Places,
) -> None:
    old = places.keep("plain", "The office printer is at 10.0.0.5.")
    first = places.keep("root", "The office printer is at 10.0.0.9.", old)
    places.keep("root", "The office printer is at 10.0.0.8.", old)
    res = await places.forget("root", first)
    assert "uncovered" not in res and not places.holds("root", old)


@pytest.mark.parametrize("wide", ["plain", "other"])
async def test_the_middle_of_a_chain_goes_and_the_fact_holds_elsewhere(
    places: Places, wide: str
) -> None:
    """The newest value stands for the oldest in its own project alone."""
    old = places.keep(wide, "The office printer is at 10.0.0.5.")
    middle = places.keep("root", "The office printer is at 10.0.0.9.", old)
    places.keep("root", "The office printer is at 10.0.0.8.", middle)
    await places.forget("root", middle)
    assert places.holds("other", old) and not places.holds("root", old)
    assert standing.out_of_force(places.store, [old]) == set()


@pytest.mark.parametrize("how", ["forget", "unlink"])
async def test_what_the_project_above_replaced_too_is_not_held(
    places: Places, how: str
) -> None:
    fact = places.keep("part", "Shipping is owned by Dmitri.")
    rule = places.keep("part", SPACES, rule=True)
    mine = places.keep("part", "Shipping is owned by Farid.", fact, rule)
    places.keep("root", "Shipping is owned by Elena.", fact, rule)
    if how == "forget":
        res = await places.forget("part", mine, said="forget it")
    else:
        places.go("part")
        args = {"id": mine, "links": [], "standing": 0.0}
        res = await call_tool(places.server, "memory_update", args)
    assert not res.keys() & {"held", "uncovered"}
    assert standing.out_of_force(places.store, [fact, rule]) == set()
    assert not places.holds("part", rule) and not places.holds("part", fact)


async def test_a_rollback_of_the_middle_leaves_the_fact_in_force_elsewhere(
    places: Places,
) -> None:
    old = places.keep("plain", "The office printer is at 10.0.0.5.")
    middle = places.keep("root", "The office printer is at 10.0.0.9.", old)
    places.keep("root", "The office printer is at 10.0.0.8.", middle)
    places.store.tombstone(middle, reason="undone")
    standing.bring_back_undone(places.store, [middle])
    standing.removed_exceptions(places.store, [middle])
    assert places.holds("other", old) and not places.holds("root", old)


# ---- a rule whose change is one word ---------------------------------------

OPENAPI = "Never edit the client files by hand; the openapi script writes them."
BUF = "Never edit the client files by hand; the buf script writes them."


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


async def test_a_rule_the_call_says_it_changes_is_no_duplicate(h: Harness) -> None:
    old = h.seed_rule(OPENAPI)
    said = "it is the buf script now, not openapi"
    review = {"standing": 0.95, "said": said, "relation": {old: "update"}}
    res = await h.write(BUF, review=review)
    assert res["status"] == "committed", res
    assert [row["id"] for row in res["supersedes"]] == [old]
    assert h.store.load_one(old).corroborations == 0


async def test_a_changed_rule_still_needs_the_users_words(h: Harness) -> None:
    old = h.seed_rule(OPENAPI)
    res = await h.write(BUF, review={"standing": 0.95, "relation": {old: "update"}})
    assert res["status"] == "refused_standing"
    assert [row["id"] for row in res["standing"]] == [old]


@pytest.mark.parametrize("label", ["update", "conflict", "extends"])
async def test_the_very_same_text_is_a_repeat_whatever_the_answer(
    h: Harness, label: str
) -> None:
    old = h.seed(OPENAPI)
    res = await h.write(f" {OPENAPI}\n", review={"relation": {old: label}})
    assert res["status"] == "duplicate"


async def test_a_memory_the_call_does_not_answer_for_still_refuses(
    h: Harness,
) -> None:
    old = h.seed(OPENAPI)
    answers = [{}, {old: "unrelated"}, {old: "restates"}]
    for relation in answers:
        res = await h.write(BUF, review={"relation": relation})
        assert res["status"] == "duplicate", relation


async def test_a_search_above_a_part_reads_its_exception_as_the_parts(
    places: Places,
) -> None:
    async def replaced(place: str) -> dict[str, list[str]]:
        places.go(place)
        query = {"query": "write tests with"}
        found = await call_tool(places.server, "memory_search", query)
        return {hit["id"]: hit.get("superseded_by", []) for hit in found["result"]}

    rule = places.keep("root", "Always write tests with pytest.", rule=True)
    part = places.keep("part", "Always write tests with unittest.", rule, rule=True)
    assert await replaced("root") == {rule: [], part: []}
    assert await replaced("part") == {rule: [part], part: []}
    later = places.keep("part", "Always write tests with nose.", part, rule=True)
    assert await replaced("root") == {rule: [], part: [later], later: []}
    new = places.keep("root", "Always write tests with ward.", rule, rule=True)
    assert (await replaced("root"))[rule] == [new]


# ---- a slot two projects share for a while ---------------------------------


@pytest.mark.parametrize("named", [None, "supersedes", "relation"])
async def test_a_write_after_a_merge_takes_the_slot_of_its_own_checkout(
    places: Places, named: str | None
) -> None:
    async def note(place: str, text: str, **more: Any) -> str:
        places.go(place)
        res = await places.write(text, scopes=["key:wip"], **more)
        assert res["status"] == "committed", res
        return str(res["id"])

    blog = await note("other", "Theme work: step 1 of 3.")
    shop = await note("root", "Checkout rewrite: step 5 of 6, invoices left.")
    ids = {name: places.caller(name).resolution.project for name in ("other", "root")}
    model = places.caller("root").model
    model.merge(ids["other"], ids["root"], evidence="a test")
    assert await note("other", "Theme work: step 2 of 3.") == blog
    kept = places.store.load_one(shop).body.strip()
    assert kept == "Checkout rewrite: step 5 of 6, invoices left."

    # The other checkout's next write goes into its own as well, though the
    # first one took that out of force, and so on in turn. Naming the value
    # it takes the place of changes nothing.
    ways: dict[str, dict[str, Any]] = {
        "supersedes": {"supersedes": [blog]},
        "relation": {"review": {"relation": {blog: "update"}}},
    }
    more = ways.get(named or "", {})
    assert await note("root", "Checkout rewrite: step 6 of 6.", **more) == shop
    assert places.holds("root", shop) and not places.holds("root", blog)
    assert await note("other", "Theme work: step 3 of 3.") == blog
    assert places.holds("root", blog) and not places.holds("root", shop)

    undo = Declaration("unjoin", "os:tester", target=ids["other"])
    places.caller("root").model.declare(undo)
    for place, mine, text in (
        ("other", blog, "Theme work: step 3 of 3."),
        ("root", shop, "Checkout rewrite: step 6 of 6."),
    ):
        assert places.holds(place, mine)
        assert places.store.load_one(mine).body.strip() == text


# ---- what the health report advises ----------------------------------------


def _months_on(h: Harness) -> Any:
    now = datetime.now(timezone.utc) + timedelta(days=60)
    return report_for_store(h.store, now=now)


async def test_two_slots_with_near_names_are_no_typo(h: Harness) -> None:
    await h.write("The api listens on port 4100.", scopes=["key:api-port"])
    await h.write("The app listens on port 5200.", scopes=["key:app-port"])
    await h.write("Lunch is at noon.", scopes=["tool"])
    await h.write("The oven is on the ground floor.", scopes=["tools"])
    report = _months_on(h)
    assert set(report.rare_scopes) == {"tool", "tools"}
    (advice,) = [r for r in report.recommendations if r.kind == "fix_typo_scopes"]
    assert "key:" not in (advice.scope or "")


async def test_a_rule_is_neither_dead_weight_nor_cold(h: Harness) -> None:
    rule = h.seed_rule("Always run the linter before pushing to main.")
    fact = h.seed("The linter runs on the green runner before a push.")
    unread = h.seed_rule("Never paste a customer's name into a ticket.")
    # The Stop settled something once, so the report judges at all.
    h.recorder.record("turn_audited", triggered_from="stop_hook")
    h.recorder.record("search", returned=[rule, fact])
    report = _months_on(h)
    assert [s.id for s in report.dead_weight] == [fact]
    assert unread not in {s.id for s in report.cold_memories}


async def test_what_a_reply_used_is_not_cold(h: Harness) -> None:
    used, cold = h.seed("Invoices go out on Monday."), h.seed("Tea is upstairs.")
    h.recorder.record("use", ids=[used], outcome="applied", auto=False)
    assert [s.id for s in _months_on(h).cold_memories] == [cold]


# ---- a rule that changes, or is none after all -----------------------------


async def test_a_held_rule_that_is_no_rule_holds_as_a_fact(h: Harness) -> None:
    old = h.seed_rule("Release notes go into CHANGELOG.md.")
    links = [{"type": "supersedes", "target_id": old}]
    text = "Release notes go into docs/news.md."
    new = h.store.write(content=text, scopes=["tools"], home=h.home, links=links).id
    await call_tool(h.server, "memory_remove", {"id": new})
    assert standing.held_ids(h.store) == {old}
    said = "that is no rule, just where they are"
    answer = {"id": old, "standing": 0.1, "said": said}
    assert (await call_tool(h.server, "memory_update", answer))["status"] == "committed"
    assert standing.out_of_force(h.store) == set() == set(h.store.returned_rows())


async def test_a_changed_rule_starts_with_no_repeats(h: Harness) -> None:
    rule, fact = h.seed_rule("Never deploy on Fridays."), h.seed("Lunch is at noon.")
    for record_id in (rule, fact):
        h.store.record_corroboration(record_id)
    said = "fridays are fine now, just not on mondays"
    change = {"id": rule, "content": "Never deploy on Mondays.", "said": said}
    same = {"id": rule, "scopes": ["tools", "ops"]}
    await call_tool(h.server, "memory_update", same)
    assert h.store.load_one(rule).corroborations == 1
    res = await call_tool(h.server, "memory_update", {**change, "standing": 0.9})
    assert res["status"] == "committed", res
    changed = h.store.load_one(rule)
    assert changed.corroborations == 0 and changed.last_corroborated is None
    edit = {"id": fact, "content": "Lunch is at noon sharp.", "standing": 0.0}
    await call_tool(h.server, "memory_update", edit)
    assert h.store.load_one(fact).corroborations == 1


# ---- a store that a release candidate wrote --------------------------------


async def test_a_fact_rewritten_after_it_came_back_stays_in_force(h: Harness) -> None:
    """The candidate put a fact back in force when its replacement was
    removed, showed it, and left the mark there when its text was changed."""
    texts = ("Staging runs on marlin.", "Backups run at noon.", "Tea is upstairs.")
    rewritten, untouched, tagged = (h.seed(text) for text in texts)
    for old in (rewritten, untouched, tagged):
        links = [{"type": "supersedes", "target_id": old}]
        new = h.store.write(content=f"Not {old}.", scopes=["tools"], links=links).id
        h.store.tombstone(new, reason="called off")
    memory = h.store.load_one(rewritten)
    h.store.update(memory.model_copy(update={"body": "Staging runs on marlin 16.\n"}))
    memory = h.store.load_one(tagged)
    h.store.update(memory.model_copy(update={"scopes": ["tools", "ops"]}))
    assert standing.out_of_force(h.store) == {rewritten, untouched, tagged}
    assert release_rewritten(h.store) == [rewritten]
    assert standing.out_of_force(h.store) == {untouched, tagged}
    # Read once: what this build marks later is settled by its own rules.
    memory = h.store.load_one(untouched)
    h.store.update(memory.model_copy(update={"body": "Backups run at one.\n"}))
    assert release_rewritten(h.store) == []
