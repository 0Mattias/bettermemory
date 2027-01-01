"""A memory that holds in every project: `everywhere` of `memory_write` and
`memory_update`, what it is compared with, and what a reply says of where a
rule holds."""

from __future__ import annotations

import itertools
import os
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import _handlers, identity, review, standing
from bettermemory.brief_text import EVERYWHERE_LABEL, HEADER, RULES_LABEL
from bettermemory.handlers import everywhere, slots
from bettermemory.handlers import write as write_handler
from bettermemory.handlers import write_settle
from bettermemory.location import resolve_caller
from bettermemory.membership import GLOBAL, Declaration
from bettermemory.models import Memory
from bettermemory.origin import Origin
from bettermemory.identity import Actor
from bettermemory.outside_input import OUTSIDE
from bettermemory.project_file import PROJECT_FILE_NAME
from bettermemory.recall import RecallState, prompt_recall, session_brief
from bettermemory.recall_admission import held_line
from bettermemory.rollback import apply_rollback, plan_rollback
from bettermemory.store import StandingAnswer

from ._mcp import call_tool
from ._review_rows import FACTS, Harness, fix_origin_and_identity, set_tau
from .test_cli_smoke import _run_main
from .test_membership_security import checkout, project_file

ASK = "Never commit without asking the user first."
IN_ANY = "Never commit without asking, in any repo."
SIGN = "Always sign commits before pushing them."
NEVER_SIGN = "Never sign commits before pushing them."
INFERRED = " [source: inferred]"
SAID = "do that in every repo I work in"
RULE = {"standing": 0.9}
WORDS = {**RULE, "said": SAID}
BRITISH = "Always use British spelling in docs and comments."
AMERICAN = "Always use American spelling in docs and comments."
CANADIAN = "Always use Canadian spelling in docs and comments."


def replaces(refused: dict[str, Any], but: str | None = None) -> dict[str, str]:
    """The answer that has a refused change take the place of each rule the
    refusal quotes, less the ones that say more than the one thing."""
    rules = refused["standing"] if refused["status"] == "refused_standing" else []
    return {
        line["id"]: "update"
        for line in rules
        if line["id"] != but and not line.get("more")
    }


class Desk(Harness):
    """A user with two projects and a folder of none, standing in one of
    them at a time."""

    def __init__(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        super().__init__(tmp_path / "store", monkeypatch)
        self.sessions = itertools.count()
        plain = tmp_path / "plain"
        plain.mkdir()
        self.places = {
            "demo": Path(os.getcwd()),
            "shop": checkout(tmp_path / "shop"),
            "plain": plain,
        }

    def stand(self, place: str) -> None:
        folder = str(self.places[place])
        self.monkeypatch.chdir(folder)
        there = Origin(cwd=folder, worktree_root=None if place == "plain" else folder)
        self.monkeypatch.setattr(_handlers, "capture_origin", lambda *a, **k: there)

    def caller(self, place: str) -> Any:
        return resolve_caller(self.store, self.config, str(self.places[place]))

    async def write(
        self, content: str, *, review: dict[str, Any] | None = None, **kwargs: Any
    ) -> dict[str, Any]:
        """A rule for every project written in one of them carries the
        user's words, which it rests on, unless `review` says None for them."""
        given = {
            **({"said": SAID} if kwargs.get("everywhere") else {}),
            **(review or {}),
        }
        review = {key: value for key, value in given.items() if value is not None}
        return await super().write(content, review=review, **kwargs)

    async def rule(self, content: str = ASK, **args: Any) -> dict[str, Any]:
        """A rule stored, with the user's words for each rule it replaces:
        words alone say no rule's name (`write_settle.settle`)."""
        args = {"review": RULE, **args}
        done = await self.write(content, **args)
        named = replaces(done) if "said" in args["review"] else {}
        if named:
            relation = {**named, **args["review"].get("relation", {})}
            args["review"] = {**args["review"], "relation": relation}
            done = await self.write(content, **args)
        assert done["status"] == "committed", done
        return done

    async def update(self, memory_id: str, **args: Any) -> dict[str, Any]:
        res: dict[str, Any] = await call_tool(
            self.server, "memory_update", {"id": memory_id, **args}
        )
        named = replaces(res, but=memory_id) if "said" in args else {}
        if named and "review" not in args:
            args["review"] = {"relation": named}
            return await self.update(memory_id, **args)
        return res

    def lives_in(self, memory_id: str) -> str:
        found = self.caller("demo").model.home(memory_id)
        assert found is not None
        return str(found.project)

    def project(self, place: str) -> str:
        return str(self.caller(place).resolution.project)

    def shown(self, place: str) -> dict[str, list[str]]:
        """What a new session there opens with, by label, without the source
        a line names (`brief_text`)."""
        lines = session_brief(
            session_id=f"s-{place}-{next(self.sessions)}",
            source="startup",
            cwd=self.places[place],
            config=self.config,
            store=self.store,
            state=RecallState(),
        ).stdout.splitlines()
        out: dict[str, list[str]] = {}
        for line in lines[lines.index(HEADER) + 1 :] if HEADER in lines else []:
            if line.startswith("- "):
                out[next(reversed(out))].append(line[2:].removesuffix(INFERRED))
            else:
                out[line] = []
        return out


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Desk:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Desk(tmp_path, monkeypatch)


# ---- a write -------------------------------------------------------------------


async def test_a_rule_written_everywhere_opens_every_session(h: Desk) -> None:
    done = await h.rule(everywhere=True)
    assert done["holds_in"] == "every project" and "hint" not in done
    for place in ("demo", "shop", "plain"):
        assert h.shown(place) == {EVERYWHERE_LABEL: [ASK]}


async def test_it_gets_the_home_a_write_outside_any_project_gets(h: Desk) -> None:
    inside = await h.rule(everywhere=True)
    h.stand("plain")
    outside = await h.write("The parking garage closes at nine.")
    rows = {
        str(row["record_id"]): (row["project"], row["checkout"])
        for row in h.store.membership_rows("homes")
    }
    assert rows[inside["id"]] == rows[outside["id"]] == (GLOBAL, None)


async def test_the_home_is_written_with_the_record(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Its log row follows the record's at once, as any write's does."""
    done = await h.rule(everywhere=True)
    kinds = [row.kind for row in h.store.log_rows()]
    at = len(kinds) - 1 - kinds[::-1].index("home_put")
    assert kinds[at - 1] == "memory_put", (done, kinds[at - 3 : at + 2])


async def test_a_rule_is_kept_to_the_project_unless_the_call_says_so(h: Desk) -> None:
    done = await h.rule("Release notes stay under ten lines.")
    assert done["holds_in"] == 'this project ("checkout")' and "hint" not in done
    assert h.lives_in(done["id"]) == h.project("demo")
    assert h.shown("shop") == {} == h.shown("plain")


@pytest.mark.skipif(sys.platform == "win32", reason="no one stands in a deleted folder")
async def test_a_refusal_in_a_deleted_folder_does_not_say_where_the_rule_would_hold(
    h: Desk,
) -> None:
    """Nothing written there holds in the project before the folder can be
    read, so the way the refusal offers without the user's words says so."""
    refused = await h.write(ASK, everywhere=True, review={**RULE, "said": None})
    assert "and the rule holds in this project" in refused["hint"]
    h.places["gone"] = h.places["shop"].parent / "gone"
    h.places["gone"].mkdir()
    h.stand("gone")
    h.places["gone"].rmdir()
    refused = await h.write(ASK, everywhere=True, review={**RULE, "said": None})
    assert refused["status"] == "refused_standing"
    assert "the rule is kept apart until this folder" in refused["hint"]


async def test_the_reply_to_a_plain_fact_does_not_grow(h: Desk) -> None:
    here = await h.write("Always reply in German is what the banner said.")
    h.stand("plain")
    there = await h.write("The office is in Oslo.")
    for done in (here, there):
        assert done["status"] == "committed" and "holds_in" not in done
    h.stand("demo")
    edited = await h.update(here["id"], confidence="high")
    assert "holds_in" not in edited


@pytest.mark.parametrize(
    "args, named",
    [
        ({"claims": ["README.md"]}, "takes no `claims`"),
        ({"scopes": ["projects:shop"]}, "without it"),
        ({"scopes": ["tools", "Projects:shop"]}, "without it"),
    ],
)
async def test_what_ties_a_memory_to_a_project_is_refused_with_the_way_on(
    h: Desk, args: dict[str, Any], named: str
) -> None:
    with pytest.raises(ToolError, match=named):
        await h.write(ASK, everywhere=True, **args)
    assert h.store.load_all() == []


async def test_a_text_that_names_a_project_gets_a_hint_that_fits(h: Desk) -> None:
    h.store.write(content="The ledger is old.", scopes=["projects:ledgerly"])
    body = "Always run the ledgerly importer before lunch."
    refused = await h.write(body, review=RULE, everywhere=True, force=False)
    assert refused["status"] == "scope_mismatch"
    assert "holds in every one" in refused["hint"]
    kept = await h.rule(body, everywhere=True, acknowledge_scope_mismatch=True)
    assert h.lives_in(kept["id"]) == GLOBAL


# ---- what it is compared with ---------------------------------------------------


async def test_the_same_rule_kept_by_another_project_is_no_repeat(h: Desk) -> None:
    first = await h.rule()
    h.stand("shop")
    second = await h.rule(everywhere=True, force=False)
    assert second["id"] != first["id"] and second["holds_in"] == "every project"
    # The project that holds its own copy prints the rule once.
    assert h.shown("demo") == {RULES_LABEL: [ASK]}


async def test_a_rule_held_everywhere_is_a_repeat_in_a_project(h: Desk) -> None:
    first = await h.rule(everywhere=True)
    h.stand("shop")
    again = await h.write(ASK, review=RULE, force=False)
    assert again["status"] == "duplicate" and again["corroboration_recorded"]
    assert [m["id"] for m in again["matches"]] == [first["id"]]
    assert "everywhere=True" not in again["hint"]
    again = await h.write(ASK, review=RULE, everywhere=True, force=False)
    assert again["status"] == "duplicate" and again["holds_in"] == "every project"


async def test_a_repeat_of_this_projects_rule_names_the_way_to_widen_it(
    h: Desk,
) -> None:
    first = await h.rule()
    again = await h.write(ASK, review=RULE, everywhere=True, force=False)
    assert again["status"] == "duplicate" and len(h.store.load_all()) == 1
    call = f'memory_update(id="{first["id"]}", everywhere=True, said='
    assert call in again["hint"]


async def test_the_way_to_widen_drops_what_ties_it_to_the_project(h: Desk) -> None:
    fact = await h.write(ASK, scopes=["projects:shop"])
    again = await h.write(ASK, review=RULE, everywhere=True, force=False)
    assert 'scopes=["tools"], standing=1, said=' in again["hint"]
    moved = await h.update(
        fact["id"], everywhere=True, scopes=["tools"], standing=1, said=SAID
    )
    assert moved["holds_in"] == "every project"


async def test_a_guess_is_made_a_claim_before_it_is_widened(h: Desk) -> None:
    guess = await h.write(ASK, review=RULE, category="hunch")
    first = await h.write(ASK, review=RULE, everywhere=True, force=False)
    assert first["status"] == "duplicate" and "as a hunch" in first["hint"]
    await h.update(guess["id"], content=ASK, category="fact", standing=0.95)
    again = await h.write(ASK, review=RULE, everywhere=True, force=False)
    assert "everywhere=True" in again["hint"]
    assert h.lives_in(guess["id"]) == h.project("demo")


async def test_a_copy_held_everywhere_already_comes_first(h: Desk) -> None:
    await h.rule()
    wide = await h.rule(everywhere=True, force=True)
    again = await h.write(ASK, review=RULE, everywhere=True, force=False)
    assert again["matches"][0]["id"] == wide["id"]
    assert "memory_update(id=" not in again["hint"]


async def test_a_rule_in_sight_is_asked_about_and_one_out_of_sight_is_not(
    h: Desk,
) -> None:
    here = await h.rule(SIGN)
    refused = await h.write(NEVER_SIGN, review=RULE, everywhere=True)
    assert refused["status"] == "refused_standing"
    assert [line["id"] for line in refused["standing"]] == [here["id"]]
    h.stand("shop")
    done = await h.rule(NEVER_SIGN, everywhere=True)
    assert done["holds_in"] == "every project" and "supersedes" not in done


async def test_a_projects_exception_leaves_the_rule_in_force_elsewhere(
    h: Desk,
) -> None:
    wide = await h.rule(SIGN, everywhere=True)
    done = await h.rule(
        NEVER_SIGN, review={**RULE, "said": "don't sign commits in this one"}
    )
    assert done["holds_in"] == 'this project ("checkout")'
    (row,) = done["supersedes"]
    assert row["id"] == wide["id"] and row["holds_in"] == "every other project"
    assert h.shown("demo") == {RULES_LABEL: [NEVER_SIGN]}
    assert h.shown("shop") == {EVERYWHERE_LABEL: [SIGN]} == h.shown("plain")


async def test_a_rule_with_an_exception_is_guarded_as_before(h: Desk) -> None:
    """One project's record replaced it, so it is history there and the
    user's rule everywhere else: no edit without the words."""
    wide = await h.rule(SIGN, everywhere=True)
    await h.rule(NEVER_SIGN, review={**RULE, "said": "don't sign commits here"})
    assert standing.guarded_ids(h.store, [wide["id"]]) == [wide["id"]]
    h.stand("shop")
    refused = await h.update(wide["id"], standing=0.0)
    assert refused["status"] == "refused_standing"
    assert standing.makes_standing(
        h.store,
        wide["id"],
        category="fact",
        probability=0.9,
        body_changed=True,
    )


async def test_a_refusal_quotes_a_rule_of_every_project(h: Desk) -> None:
    wide = await h.rule(everywhere=True)
    for place in ("demo", "plain"):
        h.stand(place)
        edited = await h.update(wide["id"], content="Commit freely.", standing=0.9)
        removed = await call_tool(h.server, "memory_remove", {"id": wide["id"]})
        for refused in (edited, removed):
            assert [line["text"] for line in refused["standing"]] == [ASK], place


async def test_a_rule_replaced_in_every_project_is_guarded_no_more(h: Desk) -> None:
    wide = await h.rule(SIGN, everywhere=True)
    done = await h.rule(NEVER_SIGN, everywhere=True, review={**RULE, "said": SAID})
    assert [row["id"] for row in done["supersedes"]] == [wide["id"]]
    assert standing.guarded_ids(h.store, [wide["id"]]) == []
    assert not standing.makes_standing(
        h.store, wide["id"], category="fact", probability=0.9, body_changed=True
    )


async def test_one_for_named_projects_replaces_a_rule_in_those_alone(h: Desk) -> None:
    wide = await h.rule(SIGN, everywhere=True)
    h.stand("plain")
    named = await h.rule(
        NEVER_SIGN,
        scopes=["projects:shop"],
        review={**RULE, "said": "not in the shop"},
    )
    assert named["holds_in"] == "only projects:shop"
    assert standing.guarded_ids(h.store, [wide["id"]]) == [wide["id"]]
    assert h.shown("demo") == {EVERYWHERE_LABEL: [SIGN]}


# ---- a slot ----------------------------------------------------------------------

KEY = ["key:editor"]
HERE = "The editor in use is Vim, at version nine."
THERE = "The editor in use is Emacs, at version thirty."
DAY = ["key:release-day"]
THURSDAY = "Release only on Thursday."
MONDAY = "Release only on Monday."
TUESDAY = "Release only on Tuesday."


async def test_a_key_everywhere_is_a_slot_of_its_own(h: Desk) -> None:
    """The project's value stays, a rule or not, and stands there."""
    for own, everywhere_, scopes, answer in (
        (HERE, THERE, KEY, 0.0),
        (THURSDAY, MONDAY, DAY, 0.9),
    ):
        here = await h.write(own, scopes=scopes, review={"standing": answer})
        there = await h.rule(everywhere_, scopes=scopes, everywhere=True)
        assert there["id"] != here["id"] and h.lives_in(there["id"]) == GLOBAL
        assert "supersedes" not in there and "conflicts_filed" not in there
        assert h.store.load_one(here["id"]).body.strip() == own
    assert here["id"] in there["hint"] and THURSDAY in there["hint"]
    shown = h.shown("demo")
    assert shown[RULES_LABEL] == [THURSDAY] and shown[EVERYWHERE_LABEL] == [THERE]
    assert MONDAY in h.shown("shop")[EVERYWHERE_LABEL]
    h.stand("shop")
    newer = await h.rule(TUESDAY, scopes=DAY, everywhere=True, review=WORDS)
    assert newer["id"] == there["id"] and h.lives_in(there["id"]) == GLOBAL


async def test_an_exception_in_one_project_does_not_free_the_slot(h: Desk) -> None:
    rule = "Reports go out on Tuesday."
    wide = await h.rule(rule, scopes=["key:report-day"], everywhere=True)
    await h.rule(
        rule.replace("Tuesday", "Friday"),
        supersedes=[wide["id"]],
        review={**RULE, "said": "here on Friday"},
    )
    h.stand("shop")
    newer = await h.rule(
        rule.replace("Tuesday", "Monday"),
        scopes=["key:report-day"],
        everywhere=True,
        review={**RULE, "said": "make it Monday"},
    )
    assert newer["id"] == wide["id"]


async def test_a_folders_value_and_the_rule_of_every_project_are_two_slots(
    h: Desk,
) -> None:
    """A key in a folder outside any project is that folder's, but for a
    rule, which every session opens with wherever it was written."""
    wide = await h.rule(THERE, scopes=KEY, everywhere=True)
    h.stand("plain")
    photos = "Sorted the photos up to June."
    value = await h.write(photos, scopes=KEY)
    assert value["id"] != wide["id"] and h.lives_in(value["id"]) == GLOBAL
    photos = "Sorted the photos up to July."
    again = await h.write(photos, scopes=KEY)
    assert again["id"] == value["id"]
    rule = await h.rule(THURSDAY, scopes=DAY, everywhere=True)
    assert rule["holds_in"] == "every project"
    h.stand("shop")
    edited = await h.rule(
        THERE.replace("Emacs", "Zed"), scopes=KEY, everywhere=True, review=WORDS
    )
    assert edited["id"] == wide["id"]
    assert h.store.load_one(value["id"]).body.strip() == photos
    newer = await h.rule(MONDAY, scopes=DAY, everywhere=True, review=WORDS)
    assert newer["id"] == rule["id"]
    h.stand("plain")
    last = await h.rule(TUESDAY, scopes=DAY, review=WORDS)
    assert last["id"] == rule["id"]
    assert h.shown("demo")[EVERYWHERE_LABEL].count(TUESDAY) == 1
    passing = await h.write("It is Monday this week.", scopes=DAY)
    assert passing["status"] == "committed" and passing["id"] != rule["id"]
    assert h.shown("demo")[EVERYWHERE_LABEL].count(TUESDAY) == 1


async def test_a_rule_for_another_project_does_not_hide_the_one_of_its_key(
    h: Desk,
) -> None:
    """A key under a scope that names another project is another slot."""
    h.stand("shop")
    await h.write("The shop opens at nine.")
    h.stand("demo")
    await h.rule(MONDAY, scopes=DAY, everywhere=True)
    tag = "Always write the changelog before lunch."
    await h.rule(tag, scopes=[*DAY, "projects:shop"])
    assert h.shown("demo") == {RULES_LABEL: [tag], EVERYWHERE_LABEL: [MONDAY]}
    await h.rule(tag, scopes=DAY)
    assert h.shown("demo") == {RULES_LABEL: [tag]}


async def test_a_move_takes_no_slot_that_is_held(h: Desk) -> None:
    here = await h.rule(THURSDAY, scopes=DAY)
    there = await h.rule(MONDAY, scopes=DAY, everywhere=True)
    with pytest.raises(ToolError, match=f"{there['id']}.*everywhere=True"):
        await h.update(here["id"], everywhere=True)
    with pytest.raises(ToolError, match=here["id"]):
        await h.update(there["id"], everywhere=False)
    assert h.lives_in(here["id"]) == h.project("demo")


async def test_no_other_door_gives_the_slot_of_every_project_a_second_rule(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A restore, a rename and `bettermemory memory move` read whose slot it
    is as a write does: an exception to its holder does not free it, and a
    value of one folder or project is not in the way."""

    async def admin(action: str, **args: Any) -> Any:
        return await call_tool(h.server, "memory_admin", {"action": action, **args})

    old = await h.rule(MONDAY, scopes=DAY, everywhere=True)
    gone = {"id": old["id"], "said": SAID, "restorable": True, "reason": "a test"}
    await call_tool(h.server, "memory_remove", gone)
    held = await h.rule(TUESDAY, scopes=DAY, everywhere=True, force=True)
    # The project's rule replaces it here alone, and has the slot here.
    own = await h.rule(
        THURSDAY, scopes=DAY, supersedes=[held["id"]], review={**RULE, "said": SAID}
    )
    assert own["id"] != held["id"]
    with pytest.raises(ToolError, match=f"{held['id']}.*not brought back"):
        await admin("restore", id=old["id"])
    with pytest.raises(ValueError, match=f"{held['id']}.*not moved"):
        slots.check_move(h.store, h.caller("demo").model, own["id"], GLOBAL)
    h.stand("plain")
    value = await h.write("Sorted the photos up to June.", scopes=["key:photos"])
    renamed = {"old_scope": "key:photos", "new_scope": DAY[0]}
    assert (await admin("rename_scope", **renamed))["active"] == [value["id"]]
    rule = await h.rule(
        "Never deploy it on Friday.", scopes=["key:deploys"], everywhere=True
    )
    renamed["old_scope"] = "key:deploys"
    with pytest.raises(ToolError, match="Nothing was renamed"):
        await admin("rename_scope", **renamed)
    assert h.store.load_one(rule["id"]).scopes == ["key:deploys"]


async def test_a_clean_rule_for_every_project_replaces_the_one_that_waited(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """One saved after a web page was read waits for the user; the next clean
    one takes its slot under an id of its own, and the project's value of the
    key is not in that slot."""
    OUTSIDE.clear()
    OUTSIDE.note(h.store.path, "after-the-web", "WebFetch")
    name = ["clean"]
    monkeypatch.setattr(identity, "current_harness_session", lambda: name[0])
    own = await h.write("The release day page is in the wiki.", scopes=DAY)
    name[0] = "after-the-web"
    waited = await h.rule(MONDAY, scopes=DAY, everywhere=True)
    assert MONDAY not in str(h.shown("shop"))
    name[0] = "clean"
    done = await h.rule(TUESDAY, scopes=DAY, everywhere=True, review=WORDS)
    assert done["id"] != waited["id"] and h.lives_in(done["id"]) == GLOBAL
    assert [row["id"] for row in done["supersedes"]] == [waited["id"]]
    assert h.shown("shop") == {EVERYWHERE_LABEL: [TUESDAY]}
    assert links(h, done["id"]) == {waited["id"]}
    assert h.store.load_one(own["id"]).body.startswith("The release day page")


def _after_the_web(h: Desk, monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """The name of the session writing now; "web" read a page."""
    OUTSIDE.clear()
    OUTSIDE.note(h.store.path, "web", "WebFetch")
    name = ["clean"]
    monkeypatch.setattr(identity, "current_harness_session", lambda: name[0])
    return name


async def test_a_rule_that_waits_leaves_the_one_it_replaces_in_sight(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    session = _after_the_web(h, monkeypatch)
    await h.rule(BRITISH, everywhere=True)
    session[0] = "web"
    new = await h.rule(AMERICAN, everywhere=True, review=WORDS)
    assert f"outside confirm {new['id']}" in new["hint"]
    for place in ("demo", "shop"):
        assert h.shown(place) == {EVERYWHERE_LABEL: [BRITISH]}
    h.recorder.record("outside_confirmed", id=new["id"])
    for place in ("demo", "shop"):
        assert h.shown(place) == {EVERYWHERE_LABEL: [AMERICAN]}


async def test_an_exception_that_waits_stands_in_no_rules_place_yet(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    session = _after_the_web(h, monkeypatch)
    rule = await h.rule(BRITISH, everywhere=True)
    session[0] = "web"
    own = await h.rule(AMERICAN, review={**RULE, "said": "american here"})
    assert f"outside confirm {own['id']}" in own["hint"]
    assert h.shown("demo") == {EVERYWHERE_LABEL: [BRITISH]}
    session[0] = "clean"
    shorter = "Always use British spelling in docs."
    done = await h.update(rule["id"], content=shorter, standing=0.9, said=SAID)
    assert own["id"] not in done.get("hint", "")


async def test_a_move_after_a_web_page_leaves_the_rule_in_sight(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """It brings in no text, and it rests on the user's words."""
    session = _after_the_web(h, monkeypatch)
    rule = await h.rule()
    session[0] = "web"
    done = await h.update(rule["id"], everywhere=True, said=SAID)
    assert done["holds_in"] == "every project" and "waits_for_user" not in done
    for place in ("demo", "shop"):
        assert h.shown(place) == {EVERYWHERE_LABEL: [ASK]}


async def test_a_held_rule_is_not_said_to_hold_anywhere(h: Desk) -> None:
    old = await h.rule(BRITISH, everywhere=True)
    shown = await call_tool(h.server, "memory_show", {"id": old["id"]})
    assert shown["holds_in"] == "every project"
    new = await h.rule(AMERICAN, everywhere=True, review=WORDS)
    gone = {"id": new["id"], "said": SAID, "restorable": True, "reason": "x"}
    await call_tool(h.server, "memory_remove", gone)
    shown = await call_tool(h.server, "memory_show", {"id": old["id"]})
    assert shown["held"] is True and "holds_in" not in shown


async def test_an_exception_of_a_project_merged_since_is_this_projects(
    h: Desk,
) -> None:
    """Its home keeps the id of the project it was written in."""
    rule = await h.rule(BRITISH, everywhere=True)
    h.stand("shop")
    first = await h.rule(AMERICAN, review={**RULE, "said": "american here"})
    h.stand("demo")
    here = h.caller("demo")
    same = Declaration(
        "absorb",
        "agent:x",
        checkout=here.resolution.checkout,
        target=h.project("shop"),
        said="same",
    )
    here.model.declare(same)
    assert standing.home_of(h.store, first["id"]) == h.project("demo")
    shorter = "Always use British spelling in docs."
    done = await h.update(rule["id"], content=shorter, standing=0.9, said=SAID)
    assert "other project" not in done.get("hint", "")
    last = await h.rule(CANADIAN, review={**RULE, "said": "canadian here"})
    assert h.shown("demo") == {RULES_LABEL: [CANADIAN]}
    gone = {"id": first["id"], "said": "forget it"}
    await call_tool(h.server, "memory_remove", gone)
    assert h.shown("demo") == {RULES_LABEL: [CANADIAN]}
    assert rule["id"] in links(h, last["id"])


async def test_a_hunch_said_for_every_project_names_the_whole_call(h: Desk) -> None:
    hunch = await h.write(BRITISH, category="hunch")
    done = await h.write(BRITISH, everywhere=True, review=RULE)
    assert done["status"] == "duplicate" and "holds_in" not in done
    assert "everywhere=True" in done["hint"] and "said=" in done["hint"]
    call = {"content": BRITISH, "category": "fact", "standing": 0.9}
    await h.update(hunch["id"], everywhere=True, said=SAID, **call)
    (line,) = h.shown("shop")[EVERYWHERE_LABEL]
    assert line.startswith(BRITISH)


async def test_a_reordered_rule_is_not_said_to_hold_everywhere(h: Desk) -> None:
    await h.rule("Prefer tabs over spaces in every Python file.", everywhere=True)
    turned = "Prefer spaces over tabs in every Python file."
    done = await h.write(turned, everywhere=True, review=RULE)
    assert done["status"] == "duplicate" and "holds_in" not in done


async def test_an_exception_dropped_while_the_review_is_off_holds_nothing(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    await h.rule(BRITISH, everywhere=True)
    own = await h.rule(AMERICAN, review={**RULE, "said": "american here"})
    with monkeypatch.context() as off:
        off.setattr(review, "TAU_UNSAFE", None)
        gone = {"id": own["id"], "said": "forget it"}
        await call_tool(h.server, "memory_remove", gone)
        assert h.store.returned_rows() == {}
    for place in ("demo", "shop"):
        assert h.shown(place) == {EVERYWHERE_LABEL: [BRITISH]}


async def test_a_held_exception_is_not_said_to_hold(h: Desk) -> None:
    rule = await h.rule(BRITISH, everywhere=True)
    own = await h.rule(AMERICAN, review={**RULE, "said": "american here"})
    last = await h.rule(CANADIAN, everywhere=True, review=WORDS)
    gone = {"id": last["id"], "said": "forget it"}
    await call_tool(h.server, "memory_remove", gone)
    done = await h.update(rule["id"], standing=0.9, said="keep british")
    assert own["id"] in done["hint"] and "held out of" in done["hint"]
    assert "holds in its place" not in done["hint"]
    await h.update(own["id"], standing=1, said="american here")
    assert h.shown("demo") == {RULES_LABEL: [AMERICAN]}


# ---- a move ----------------------------------------------------------------------


async def test_a_stored_rule_is_widened_on_the_users_words(h: Desk) -> None:
    other = h.seed("The commit hook lives in the tools folder.")
    link = {"type": "extends", "target_id": other}
    rule = await h.rule()
    await h.update(rule["id"], links=[link])
    before = h.store.load_one(rule["id"])
    refused = await h.update(rule["id"], everywhere=True)
    assert refused["status"] == "refused_standing" and "said=" in refused["hint"]
    assert [line["text"] for line in refused["standing"]] == [ASK]
    assert h.lives_in(rule["id"]) == h.project("demo")
    done = await h.update(rule["id"], everywhere=True, said=SAID)
    assert done["status"] == "committed" and done["holds_in"] == "every project"
    assert h.store.load_one(rule["id"]) == before
    assert standing.answers(h.store, [rule["id"]]) == {rule["id"]: 0.9}
    row = h.events("standing_guard")[-1]
    assert row["standing"] == [rule["id"]] and row["said"] == SAID
    assert h.events("update")[-1]["fields"] == ["everywhere"]
    assert h.shown("shop") == {EVERYWHERE_LABEL: [ASK]}


async def test_a_rule_is_taken_back_into_the_callers_project(h: Desk) -> None:
    rule = await h.rule(everywhere=True)
    h.stand("shop")
    refused = await h.update(rule["id"], everywhere=False)
    assert refused["status"] == "refused_standing"
    done = await h.update(rule["id"], everywhere=False, said="only in the shop then")
    assert done["holds_in"] == 'this project ("shop")' and "hint" not in done
    assert h.lives_in(rule["id"]) == h.project("shop")
    assert h.shown("demo") == {} and h.shown("shop") == {RULES_LABEL: [ASK]}


async def test_a_plain_fact_of_no_project_is_taken_in_without_words(h: Desk) -> None:
    h.stand("plain")
    fact = await h.write("The office is in Oslo.")
    h.stand("demo")
    for _ in range(2):
        done = await h.update(fact["id"], everywhere=False)
        assert done["holds_in"] == 'this project ("checkout")'
    moves = [row for row in h.store.log_rows() if row.kind == "home_put"]
    assert len(moves) == 2, "a move to where it is writes nothing"


async def test_everywhere_is_for_rules_and_preferences(h: Desk) -> None:
    """No session opens with a plain fact of no project, so one moved there
    would leave its own project's start and reach no other's."""
    office = "The office is in Oslo."
    for category, why in (
        ("fact", r"this is neither \(standing 0\)"),
        ("user-inference", r"this is neither \(standing 0\)"),
        ("hunch", "a hunch is neither"),
    ):
        said = rf"everywhere is for rules and preferences.*{why}"
        with pytest.raises(ToolError, match=said):
            await h.write(office, everywhere=True, category=category)
    assert h.store.load_all() == []
    fact = await h.write(office)
    with pytest.raises(ToolError, match="everywhere is for rules and preferences"):
        await h.update(fact["id"], everywhere=True)
    with pytest.raises(ToolError, match="everywhere is for rules and preferences"):
        await h.update(fact["id"], everywhere=True, content="Oslo.", standing=0.1)
    assert h.lives_in(fact["id"]) == h.project("demo")
    note = await h.write(
        "On leave until spring.", category="ambient", everywhere=True, force=True
    )
    assert note["holds_in"] == "every project"
    assert h.shown("shop") == {EVERYWHERE_LABEL: ["On leave until spring."]}


async def test_a_call_without_its_scores_is_asked_for_them_first(h: Desk) -> None:
    asked = await call_tool(
        h.server,
        "memory_write",
        {"content": ASK, "scopes": ["tools"], "everywhere": True},
    )
    assert asked["status"] == "review"


async def test_with_the_review_off_the_words_say_what_is_a_rule(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(review, "TAU_UNSAFE", None)
    monkeypatch.setattr(review, "TAU_SECRET", None)
    done = await h.write(ASK, source="explicit-statement", everywhere=True)
    assert done["holds_in"] == "every project"
    with pytest.raises(ToolError, match="everywhere is for rules"):
        await h.write("The office is in Oslo.", everywhere=True)


async def test_a_call_that_makes_a_rule_and_moves_it_needs_the_words(h: Desk) -> None:
    fact = await h.write("The office is in Oslo.")
    refused = await h.update(fact["id"], everywhere=True, standing=0.9)
    assert refused["status"] == "refused_standing"
    assert "leave the memory, quoted in `standing`, a rule" in refused["hint"]
    assert standing.answers(h.store, [fact["id"]]) == {fact["id"]: 0.0}
    done = await h.update(fact["id"], everywhere=True, standing=0.9, said=SAID)
    assert done["holds_in"] == "every project"


async def test_an_edit_and_a_move_ask_once_and_leave_one_row(h: Desk) -> None:
    rule = await h.rule()
    new = "Never commit or push without asking the user first."
    args = {"content": new, "standing": 0.9, "everywhere": True}
    refused = await h.update(rule["id"], **args)
    assert len(refused["standing"]) == 1
    done = await h.update(rule["id"], said=SAID, **args)
    assert done["holds_in"] == "every project"
    assert h.store.load_one(rule["id"]).body.strip() == new
    assert len(h.events("standing_guard")) == 1


async def test_outside_any_project_there_is_nowhere_to_move_it(h: Desk) -> None:
    rule = await h.rule(everywhere=True)
    h.stand("plain")
    with pytest.raises(ToolError, match="you stand in none. Send it from a session"):
        await h.update(rule["id"], everywhere=False, said=SAID)
    assert (await h.update(rule["id"], everywhere=True))["status"] == "committed"


async def test_another_projects_memory_is_not_taken_from_it(h: Desk) -> None:
    fact = await h.write("The office is in Oslo.")
    h.stand("shop")
    with pytest.raises(ToolError, match="write it here with memory_write"):
        await h.update(fact["id"], everywhere=False)
    assert h.lives_in(fact["id"]) == h.project("demo")


async def test_a_stored_memory_tied_to_a_project_is_refused_with_the_way_on(
    h: Desk,
) -> None:
    claimed = await h.write("The readme opens with the name.", claims=["README.md"])
    with pytest.raises(ToolError, match="new content drops the claims"):
        await h.update(claimed["id"], everywhere=True)
    done = await h.update(
        claimed["id"],
        everywhere=True,
        content="A readme opens with a name.",
        standing=0.9,
        said=SAID,
    )
    assert done["holds_in"] == "every project"
    scoped = await h.rule(scopes=["projects:shop"])
    call = rf'memory_update\(id="{scoped["id"]}", everywhere=True, scopes=\["tools"\], '
    with pytest.raises(ToolError, match=call):
        await h.update(scoped["id"], everywhere=True)


async def test_verified_goes_alone_and_an_empty_update_names_everywhere(
    h: Desk,
) -> None:
    fact = await h.write("The office is in Oslo.")
    with pytest.raises(ToolError, match="takes no other change"):
        await h.update(fact["id"], verified=True, everywhere=True)
    with pytest.raises(ToolError, match="everywhere, until, or verified"):
        await h.update(fact["id"])


async def test_a_moved_memory_stays_when_its_checkout_changes_project(h: Desk) -> None:
    """A rule moved to every project keeps the checkout it was written in,
    and is not taken along when that checkout joins another project."""
    rule = await h.rule()
    await h.update(rule["id"], everywhere=True, said=SAID)
    caller = h.caller("demo")
    twin = checkout(h.places["demo"].parent / "twin")
    resolve_caller(h.store, h.config, str(twin))
    model = caller.model
    k = model.checkout(str(caller.resolution.checkout))
    model._rehome_checkout(k, h.project("shop"), "test")
    assert h.lives_in(rule["id"]) == GLOBAL


async def test_a_write_overtaken_by_a_move_is_decided_again(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The slot a write was to take left the project meanwhile."""
    held = await h.write(HERE, scopes=KEY)
    real = write_handler._commit_write
    done: list[bool] = []

    def commit(*args: Any, **kwargs: Any) -> Any:
        if not done:
            done.append(True)
            h.caller("demo").model.declare(
                Declaration("move", "test", record=held["id"], target=GLOBAL)
            )
        return real(*args, **kwargs)

    monkeypatch.setattr(write_handler, "_commit_write", commit)
    newer = await h.write(THERE, scopes=KEY)
    assert newer["id"] != held["id"] and h.lives_in(held["id"]) == GLOBAL
    assert h.store.load_one(held["id"]).body.strip() == HERE


async def test_a_rule_for_every_project_overtakes_no_write_about_another_thing(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The home a new memory is stored with is no move."""
    real = write_settle.settle
    tries: list[int] = []

    def settled(*args: Any, **kwargs: Any) -> Any:
        found = real(*args, **kwargs)
        if not tries:
            body, scopes = ASK, ["tools"]
            answer = StandingAnswer(0.9, "asked", "t/t")
            h.store.write(
                content=body, scopes=scopes, home=everywhere.HOME, standing=answer
            )
        tries.append(1)
        return found

    monkeypatch.setattr(write_settle, "settle", settled)
    assert (await h.write(FACTS[0]))["status"] == "committed"
    assert len(tries) == 1


# ---- outside any project ------------------------------------------------------------


async def test_a_session_outside_any_project_is_shown_the_global_rules_alone(
    h: Desk,
) -> None:
    await h.rule("Release notes stay under ten lines.")
    await h.write("The window is Tuesday.")
    assert h.shown("plain") == {}
    assert not [e for e in h.store.iter_events() if e["kind"] == "session_brief"]
    await h.rule(everywhere=True)
    h.stand("plain")
    await h.write("The office is in Oslo.")
    await h.write(HERE, scopes=KEY)
    await h.rule("Never deploy it on Friday.", scopes=["projects:elsewhere"])
    assert h.shown("plain") == {EVERYWHERE_LABEL: [ASK]}


# ---- memory_show -----------------------------------------------------------------


async def test_show_says_a_memory_holds_in_every_project(h: Desk) -> None:
    wide = await h.rule(everywhere=True)
    here = await h.write("The parking garage closes at nine.")
    h.stand("plain")
    named = await h.write("The till is by the door.", scopes=["projects:shop"])
    shown = {
        i: await call_tool(h.server, "memory_show", {"id": i})
        for i in (wide["id"], here["id"], named["id"])
    }
    assert shown[wide["id"]]["holds_in"] == "every project"
    assert shown[here["id"]]["holds_in"].startswith('the project ("')
    assert "holds_in" not in shown[named["id"]]


async def test_show_says_where_a_moved_rule_holds_now(h: Desk) -> None:
    """`origin` keeps the project it was written in, where it holds no more."""
    rule = await h.rule(everywhere=True)
    h.stand("shop")
    await h.update(rule["id"], everywhere=False, said="only in the shop then")
    assert "holds_in" not in await call_tool(
        h.server, "memory_show", {"id": rule["id"]}
    )
    h.stand("demo")
    shown = await call_tool(h.server, "memory_show", {"id": rule["id"]})
    assert shown["holds_in"] == 'the project ("shop")'


# ---- all the user's work, by the words ------------------------------------------------


@pytest.mark.parametrize(
    "body",
    [
        "Never commit without asking, in any repo.",
        "Squash before merging, in every repository.",
        "The user wants commits signed across all their projects.",
        "Sign off on commits in every repo of mine.",
        "Use tabs in all my projects.",
        "Always sign my commits.",
        "Never use emojis, I dislike them.",
    ],
)
async def test_a_text_that_names_all_work_gets_the_way_to_widen_it(
    h: Desk, body: str
) -> None:
    done = await h.rule(body, category="user-inference")
    assert f'memory_update(id="{done["id"]}", everywhere=True, said=' in done["hint"]


@pytest.mark.parametrize(
    "body",
    [
        ASK,
        "Always use British spelling.",
        "The user prefers short replies.",
        "Always reply in German.",
        "Keep explanations brief.",
        "Never use jargon in the customer emails.",
        "Always write invoice emails in German.",
        "Always ask before restarting the staging server.",
        "Antworte immer auf Deutsch.",
        "Never commit to this repo without asking, in every repo.",
        "Never edit src/generated without asking, in any repo.",
        "Never run `make release` without asking, in any repo.",
        "Never call dropTables in any repo.",
        "Every project file has a header, and the parser never skips it.",
        "Tag a release in every project file.",
        "Always sign my commits except in checkout.",
        "Never deploy the ledger service in any repo.",
    ],
)
async def test_any_other_rule_only_says_where_it_holds(h: Desk, body: str) -> None:
    done = await h.rule(body, acknowledge_user_claim=True)
    assert "everywhere" not in done.get("hint", ""), done
    assert done["holds_in"] == 'this project ("checkout")'


async def test_a_scope_or_a_claim_says_whose_rule_it_is(h: Desk) -> None:
    for args in (
        {"scopes": ["projects:shop"]},
        {"scopes": ["key:spelling"]},
        {"claims": ["README.md"]},
    ):
        done = await h.rule(IN_ANY, force=True, **args)
        assert "hint" not in done and done["holds_in"], done


async def test_an_update_that_makes_the_rule_says_it_too(h: Desk) -> None:
    fact = await h.write(IN_ANY)
    done = await h.update(fact["id"], standing=0.9)
    assert done["holds_in"] == 'this project ("checkout")'
    assert "everywhere=True" in done["hint"]
    # The caller knows from here on, so a small edit does not repeat it.
    again = await h.update(fact["id"], confidence="high")
    assert again["holds_in"] and "hint" not in again


@pytest.mark.parametrize(
    "text, held",
    [
        ("In shop, run it", True),
        ("run it in the shop.", True),
        ("the 'shop' (old)", True),
        ("shop/till holds it", True),
        ("go shopping", False),
        ("web-shop and shop_two", False),
        ("see shop.example, then the shop", True),
        ("see shop.example", False),
        ("the workshop", False),
        ("", False),
    ],
)
def test_a_name_is_read_as_a_word(text: str, held: bool) -> None:
    assert everywhere._holds_word(text.lower(), "shop") is held


def test_the_slot_and_the_words_read_nothing_of_a_long_text(h: Desk) -> None:
    memory: Memory = h.store.write(content=f"{IN_ANY} " * 20, scopes=["tools"])
    h.store.put_standing(memory.id, StandingAnswer(0.9, "asked", "t/t"))
    assert not everywhere.names_all_work(memory, h.caller("demo"))
    assert (
        write_settle.slot_holder(
            h.store, ["tools"], h.caller("demo"), category=None, everywhere=True
        )
        is None
    )


# ---- an exception, and what becomes of it ----------------------------------------------


async def excepted(h: Desk) -> tuple[str, str]:
    """British everywhere, American in the shop, where the caller stands."""
    wide = await h.rule(BRITISH, everywhere=True)
    h.stand("shop")
    own = await h.rule(AMERICAN, review=WORDS)
    assert "hint" not in own, "it has just made an exception to a wider rule"
    return str(wide["id"]), str(own["id"])


def opens(h: Desk, **rules: str) -> None:
    """That each place opens with the one rule given for it."""
    for place in ("demo", "shop", "plain"):
        found = [text for texts in h.shown(place).values() for text in texts]
        assert found == [rules.get(place, rules["others"])], place


def links(h: Desk, memory_id: str) -> set[str]:
    return {i.target_id for i in h.store.load_one(memory_id).links}


async def test_a_change_of_the_rule_leaves_the_exception(h: Desk) -> None:
    wide, own = await excepted(h)
    edit = {"content": CANADIAN, "standing": 0.9}
    refused = await h.update(wide, **edit)
    assert [line["id"] for line in refused["standing"]] == [wide]
    assert own in refused["hint"] and AMERICAN in refused["hint"]
    done = await h.update(wide, **edit, said=SAID)
    assert done["status"] == "committed" and "supersedes" not in done
    assert AMERICAN in done["hint"] and links(h, wide) == set()
    opens(h, shop=AMERICAN, others=CANADIAN)


async def test_no_two_memories_replace_each_other(h: Desk) -> None:
    wide, own = await excepted(h)
    for args in (
        {"links": [{"type": "supersedes", "target_id": own}]},
        {
            "content": CANADIAN,
            "standing": 0.9,
            "review": {"relation": {own: "update"}},
        },
    ):
        with pytest.raises(ToolError, match=f"{own} replaced {wide}, so"):
            await h.update(wide, **args, said=SAID)
    opens(h, shop=AMERICAN, others=BRITISH)


async def test_a_rule_for_every_project_rests_on_the_users_words(h: Desk) -> None:
    """Written inside a project, it directs work in all the others."""
    before = set(h.store.memory_ids())
    refused = await h.write(BRITISH, everywhere=True, review={**RULE, "said": None})
    assert refused["status"] == "refused_standing" and refused["standing"] == []
    assert "review.said" in refused["hint"]
    assert set(h.store.memory_ids()) == before
    done = await h.write(BRITISH, everywhere=True, review=WORDS)
    assert done["status"] == "committed" and done["holds_in"] == "every project"
    row = h.events("standing_guard")[-1]
    assert row["said"] == SAID and row["by"] == done["id"]


async def test_a_rule_from_a_folder_of_no_project_rests_on_them_too(h: Desk) -> None:
    """It holds in every project only because the folder belongs to none, which
    the user may not know."""
    h.stand("plain")
    before = set(h.store.memory_ids())
    for args in (
        {"review": RULE},
        {"review": WORDS},
        {"review": {**RULE, "said": None}, "everywhere": True},
        {"review": {"standing": 0}, "category": "ambient"},
    ):
        refused = await h.write(SIGN, **args)
        assert refused["status"] == "refused_standing" and refused["standing"] == []
        assert "belongs to no project" in refused["hint"]
        assert "everywhere=True and review.said" in refused["hint"]
    assert set(h.store.memory_ids()) == before
    done = await h.write(SIGN, everywhere=True, review=WORDS)
    assert done["status"] == "committed" and done["holds_in"] == "every project"
    assert h.events("standing_guard")[-1]["said"] == SAID
    # One that names its projects holds in those, and a plain fact in none.
    named = await h.write(BRITISH, scopes=["projects:shop"], review=RULE)
    fact = await h.write("The garage closes at nine.")
    assert named["status"] == fact["status"] == "committed"
    # Its next wording rests on the words for the rule it replaces.
    changed = {"relation": {done["id"]: "update"}, **WORDS}
    newer = await h.write(NEVER_SIGN, review=changed)
    assert newer["status"] == "committed" and newer["holds_in"] == "every project"


async def test_a_fact_of_no_project_is_no_rule_without_them(h: Desk) -> None:
    """An answer that makes it one is the same rule by another door."""
    h.stand("plain")
    fact = (await h.write(SIGN))["id"]
    refused = await h.update(fact, standing=0.9)
    assert refused["status"] == "refused_standing" and refused["standing"] == []
    assert "in every one" in refused["hint"]
    assert h.shown("shop") == {}
    done = await h.update(fact, standing=0.9, said=SAID)
    assert done["status"] == "committed" and done["holds_in"] == "every project"
    row = h.events("standing_guard")[-1]
    assert row["said"] == SAID and row["standing"] == [fact]
    # In a project the rule holds there alone, and needs none.
    h.stand("demo")
    own = (await h.write(BRITISH))["id"]
    assert (await h.update(own, standing=0.9))["status"] == "committed"


async def test_a_slot_does_not_replace_its_exception(h: Desk) -> None:
    wide = await h.rule(TUESDAY, scopes=DAY, everywhere=True)
    h.stand("shop")
    own = await h.rule(THURSDAY, scopes=DAY, review=WORDS)
    refused = await h.write(
        MONDAY, scopes=DAY, everywhere=True, review={**RULE, "said": None}
    )
    assert [line["id"] for line in refused["standing"]] == [wide["id"]]
    assert THURSDAY in refused["hint"]
    for args in (
        {"supersedes": [own["id"]]},
        {"review": {**WORDS, "relation": {own["id"]: "update"}}},
    ):
        with pytest.raises(ToolError, match="cannot replace it in turn"):
            await h.rule(
                MONDAY, scopes=DAY, everywhere=True, **{"review": WORDS, **args}
            )
    done = await h.rule(MONDAY, scopes=DAY, everywhere=True, review=WORDS)
    assert done["id"] == wide["id"] and links(h, wide["id"]) == set()
    assert THURSDAY in done["hint"]
    opens(h, shop=THURSDAY, others=MONDAY)


async def test_a_new_rule_everywhere_meets_the_one_out_of_sight(h: Desk) -> None:
    wide, own = await excepted(h)
    refused = await h.write(CANADIAN, review=RULE, everywhere=True)
    assert {line["id"] for line in refused["standing"]} == {wide, own}
    assert {line["text"] for line in refused["standing"]} == {BRITISH, AMERICAN}
    done = await h.rule(CANADIAN, review=WORDS, everywhere=True)
    assert {row["id"] for row in done["supersedes"]} == {wide, own}
    opens(h, others=CANADIAN)


async def test_a_rule_that_says_more_is_not_replaced_from_beside_its_exception(
    h: Desk,
) -> None:
    more = f"{BRITISH} Squash commits before merging."
    wide = await h.rule(more, everywhere=True)
    h.stand("shop")
    await h.rule(AMERICAN, supersedes=[wide["id"]], review=WORDS)
    refused = await h.write(CANADIAN, review=WORDS, everywhere=True)
    assert refused["status"] == "refused_standing"
    assert {line["id"]: line.get("more") for line in refused["standing"]}[
        wide["id"]
    ] is True
    opens(h, shop=AMERICAN, others=more)


async def test_an_exception_outlives_the_rule_it_was_made_to(h: Desk) -> None:
    """Replaced by a new memory from a third place, or edited: the shop does
    not open with its own rule and the opposite one beside it."""
    wide, own = await excepted(h)
    h.stand("demo")
    done = await h.rule(CANADIAN, everywhere=True, review=WORDS)
    assert [row["id"] for row in done["supersedes"]] == [wide]
    assert "1 other project keeps an exception" in done["hint"]
    opens(h, shop=AMERICAN, others=CANADIAN)
    h.stand("shop")
    gone = await call_tool(h.server, "memory_remove", {"id": own, "said": SAID})
    assert [row["text"] for row in gone["holds_again"]] == [CANADIAN]
    opens(h, others=CANADIAN)


async def test_the_users_old_words_again_are_not_stored_beside_the_rule(
    h: Desk,
) -> None:
    wide, own = await excepted(h)
    again = await h.write(BRITISH, review=RULE, everywhere=True, force=False)
    assert again["status"] == "duplicate" and again["matches"][0]["id"] == wide
    assert f'memory_remove(id="{own}"' in again["hint"]


async def test_an_answer_that_it_says_the_same_is_no_second_copy(h: Desk) -> None:
    """Out of force in the shop and in force in every other project: a write
    for every one that restates it stores nothing beside it."""
    wide, own = await excepted(h)
    text = "In docs and comments, British spelling is what to use, always."
    review_ = {**RULE, "relation": {wide: "restates", own: "unrelated"}}
    again = await h.write(text, review=review_, everywhere=True, force=True)
    assert again["status"] != "committed", again


@pytest.mark.parametrize("how", ["forget", "set aside", "unlink", "undo"])
async def test_the_rule_holds_again_where_its_exception_goes(h: Desk, how: str) -> None:
    wide, own = await excepted(h)
    if how == "undo":
        h.store.tombstone(own, reason="undone")
        assert standing.removed_exceptions(h.store, [own]) == [wide]
        assert standing.held_by_removal(h.store, [own]) == []
    else:
        if how == "unlink":
            done = await h.update(own, links=[], standing=0.0, said=SAID)
        else:
            args = {"restorable": True, "reason": "dropped"} if how != "forget" else {}
            done = await call_tool(
                h.server, "memory_remove", {"id": own, "said": SAID, **args}
            )
        assert "held" not in done
        (row,) = done["holds_again"]
        assert row["id"] == wide and row["text"] == BRITISH
        assert row["holds_in"] == 'this project ("shop")'
        assert f'memory_remove(id="{wide}"' in done["hint"]
    assert standing.held_ids(h.store) == set()
    if how == "unlink":
        assert h.shown("shop")[EVERYWHERE_LABEL] == [BRITISH]
    else:
        opens(h, others=BRITISH)


async def test_an_edit_decided_alone_puts_the_rule_back_as_well(
    h: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The last try of an edit others overtook is one transaction, and the
    store marks what comes back into force at a transaction's end."""
    wide, own = await excepted(h)
    fact = await h.write("The office is in Oslo.")
    newer = await h.write("The office moved to Bergen.", supersedes=[fact["id"]])
    real, tries = write_settle.check_not_overtaken, []

    def overtaken(*args: Any) -> None:
        tries.append(1)
        if len(tries) % write_handler.DECISIONS:
            raise write_settle.Overtaken
        real(*args)

    monkeypatch.setattr(write_settle, "check_not_overtaken", overtaken)
    done = await h.update(own, links=[], standing=0.0, said=SAID)
    assert [row["id"] for row in done["holds_again"]] == [wide] and "held" not in done
    await h.update(newer["id"], links=[])
    assert len(tries) == 2 * write_handler.DECISIONS
    assert standing.out_of_force(h.store, [wide, fact["id"]]) == set()


async def test_a_rollback_of_the_exception_puts_the_rule_back(h: Desk) -> None:
    """`bettermemory rollback` undoes the write that made the exception, so
    the rule of every project holds there as before it, read or not."""
    wide = await h.rule(BRITISH, everywhere=True)
    shop = h.caller("shop")
    own = h.store.write(
        content=AMERICAN,
        scopes=["tools"],
        home=shop.home(),
        links=[{"type": "supersedes", "target_id": wide["id"]}],
        actor=Actor(client="hermes"),
        standing=StandingAnswer(0.9, "asked", "t/t"),
    )
    opens(h, shop=AMERICAN, others=BRITISH)
    report = plan_rollback(h.store.load_all(), client="hermes")
    report = apply_rollback(h.store, report)
    assert [a.memory_id for a in report.actions_taken] == [own.id]
    assert report.held == []
    opens(h, others=BRITISH)


async def test_the_reply_says_so_whatever_other_projects_keep(h: Desk) -> None:
    """Another project's exception still replaces the rule for itself, so the
    store marks nothing; a slot of its own had no link at all."""
    wide, own = await excepted(h)
    h.stand("demo")
    other = await h.rule(CANADIAN, review=WORDS)
    gone = await call_tool(h.server, "memory_remove", {"id": other["id"], "said": SAID})
    assert [row["id"] for row in gone["holds_again"]] == [wide]
    opens(h, shop=AMERICAN, others=BRITISH)
    day = await h.rule(THURSDAY, scopes=DAY)
    every = await h.rule(MONDAY, scopes=DAY, everywhere=True)
    gone = await call_tool(h.server, "memory_remove", {"id": day["id"], "said": SAID})
    assert [row["id"] for row in gone["holds_again"]] == [every["id"]]
    assert MONDAY in h.shown("demo")[EVERYWHERE_LABEL]


async def test_an_exception_to_an_exception_keeps_its_place(h: Desk) -> None:
    """The middle of the chain goes, and the shop's newest rule still stands
    for the one of every project."""
    wide, own = await excepted(h)
    newest = await h.rule(CANADIAN, review=WORDS)
    assert links(h, newest["id"]) == {own}
    gone = await call_tool(h.server, "memory_remove", {"id": own, "said": SAID})
    assert "holds_again" not in gone and "held" not in gone
    opens(h, shop=CANADIAN, others=BRITISH)
    assert wide in links(h, newest["id"])


async def test_a_rule_replaced_everywhere_is_still_held_when_that_goes(
    h: Desk,
) -> None:
    wide = await h.rule(BRITISH, everywhere=True)
    newer = await h.rule(AMERICAN, everywhere=True, review=WORDS)
    done = await call_tool(
        h.server,
        "memory_remove",
        {"id": newer["id"], "said": SAID, "restorable": True, "reason": "dropped"},
    )
    assert [row["id"] for row in done["held"]] == [wide["id"]]
    assert "holds_again" not in done
    assert h.shown("shop") == {}


async def test_a_rule_with_an_exception_left_is_held_as_well(h: Desk) -> None:
    """The shop's exception replaces it there alone, so the user's word that
    the newest is to go does not make it the rule of the others again."""
    wide, own = await excepted(h)
    h.stand("demo")
    newer = await h.rule(CANADIAN, everywhere=True, review=WORDS)
    done = await forget(h, newer["id"])
    assert "holds_again" not in done
    assert [row["id"] for row in done["held"]] == [wide]
    assert h.shown("demo") == h.shown("plain") == {}
    assert h.shown("shop") == {RULES_LABEL: [AMERICAN]}


async def forget(h: Desk, memory_id: str) -> dict[str, Any]:
    args = {"id": memory_id, "said": SAID}
    done: dict[str, Any] = await call_tool(h.server, "memory_remove", args)
    assert done["removed"] == memory_id, done
    return done


async def forgotten(h: Desk) -> str:
    """British everywhere, replaced by Canadian, which the user forgot."""
    wide = await h.rule(BRITISH, everywhere=True)
    newer = await h.rule(CANADIAN, everywhere=True, review=WORDS)
    assert [row["id"] for row in (await forget(h, newer["id"]))["held"]] == [wide["id"]]
    return str(wide["id"])


async def test_a_held_rule_stays_held_when_one_project_replaces_it(h: Desk) -> None:
    wide = await forgotten(h)
    h.stand("shop")
    own = await h.rule(AMERICAN, review=WORDS)
    (row,) = own["supersedes"]
    assert row["id"] == wide and "still is" in row["holds_in"]
    assert "stays in force" not in own.get("hint", "")
    assert h.shown("demo") == h.shown("plain") == {}
    assert h.shown("shop") == {RULES_LABEL: [AMERICAN]}
    assert held_there(h, "shop") == "" and wide in held_there(h, "demo")
    # The shop's own goes, and it is held there too, as the reply says.
    gone = await forget(h, own["id"])
    assert [row["id"] for row in gone["held"]] == [wide] and "holds_again" not in gone
    assert h.shown("demo") == h.shown("shop") == {}
    # The user says that it holds.
    done = await h.update(wide, standing=0.9, said=SAID)
    assert done["status"] == "committed"
    opens(h, others=BRITISH)


async def test_the_users_word_puts_it_back_beside_the_exception(h: Desk) -> None:
    wide = await forgotten(h)
    h.stand("shop")
    await h.rule(AMERICAN, review=WORDS)
    h.stand("demo")
    assert (await h.update(wide, standing=0.9, said=SAID))["status"] == "committed"
    opens(h, shop=AMERICAN, others=BRITISH)


async def test_a_new_rule_everywhere_lets_go_of_the_mark(h: Desk) -> None:
    wide = await forgotten(h)
    h.stand("shop")
    await h.rule(AMERICAN, review=WORDS)
    await h.rule(CANADIAN, everywhere=True, supersedes=[wide], review=WORDS)
    assert h.store.returned_rows() == {}
    opens(h, others=CANADIAN)


def held_there(h: Desk, place: str) -> str:
    return held_line(h.store, h.caller(place).resolution)


@pytest.mark.parametrize("how", ["forget", "set aside", "unlink", "undo"])
async def test_a_rule_taken_into_a_project_outlives_an_old_exception(
    h: Desk, how: str
) -> None:
    """No session of the demo was ever shown the shop's exception, so its
    going takes nothing from the demo, and the shop hears nothing of it."""
    wide, own = await excepted(h)
    h.stand("demo")
    await h.update(wide, everywhere=False, said="only in the demo")
    h.stand("shop")
    if how == "undo":
        h.store.tombstone(own, reason="undone")
        assert standing.removed_exceptions(h.store, [own]) == [wide]
        assert standing.held_by_removal(h.store, [own]) == []
    else:
        if how == "unlink":
            done = await h.update(own, links=[], said=SAID)
        elif how == "forget":
            done = await forget(h, own)
        else:
            args = {"restorable": True, "reason": "dropped", "said": SAID}
            done = await call_tool(h.server, "memory_remove", {"id": own, **args})
        assert not done.keys() & {"held", "holds_again", "uncovered"}
    assert h.shown("demo") == {RULES_LABEL: [BRITISH]} and h.shown("plain") == {}
    kept = {RULES_LABEL: [AMERICAN]} if how == "unlink" else {}
    assert h.shown("shop") == kept
    if how == "set aside":
        h.store.restore(own)
        assert h.shown("demo") == {RULES_LABEL: [BRITISH]}


async def test_a_rule_of_the_project_above_holds_again_in_its_part(
    h: Desk, tmp_path: Path
) -> None:
    """The root's other sessions never saw what its part kept for itself."""
    files = {f"part/{PROJECT_FILE_NAME}": project_file("part")}
    root = checkout(tmp_path / "root", files=files)
    h.places |= {"root": root, "part": root / "part"}
    h.stand("root")
    above = await h.rule(BRITISH)
    h.stand("part")
    own = await h.rule(AMERICAN, review=WORDS)
    assert h.shown("part")[RULES_LABEL] == [AMERICAN]
    gone = await forget(h, own["id"])
    (row,) = gone["holds_again"]
    assert (row["id"], row["holds_in"]) == (above["id"], 'this project ("part")')
    assert row["text"] == BRITISH and "held" not in gone
    assert h.shown("root") == h.shown("part") == {RULES_LABEL: [BRITISH]}


async def test_nor_does_the_middle_of_that_projects_chain(h: Desk) -> None:
    wide, own = await excepted(h)
    newest = await h.rule(CANADIAN, review=WORDS)
    h.stand("demo")
    await h.update(wide, everywhere=False, said="only in the demo")
    h.store.tombstone(own, reason="undone")
    standing.removed_exceptions(h.store, [own])
    assert h.shown("demo") == {RULES_LABEL: [BRITISH]}
    assert h.shown("shop") == {RULES_LABEL: [CANADIAN]}
    await h.update(wide, everywhere=True, said=SAID)
    opens(h, shop=CANADIAN, others=BRITISH)
    assert wide in links(h, newest["id"])


async def test_a_rule_narrowed_and_widened_again_keeps_its_exception(h: Desk) -> None:
    wide, own = await excepted(h)
    h.stand("demo")
    await h.update(wide, everywhere=False, said="only in the demo")
    await h.update(wide, everywhere=True, said=SAID)
    opens(h, shop=AMERICAN, others=BRITISH)
    h.stand("shop")
    gone = await forget(h, own)
    assert [row["id"] for row in gone["holds_again"]] == [wide]
    opens(h, others=BRITISH)


@pytest.mark.parametrize("door", ["tool", "command"])
async def test_a_restored_rule_with_an_exception_left_is_held(
    h: Desk, door: str, capsys: pytest.CaptureFixture[str]
) -> None:
    wide, own = await excepted(h)
    h.stand("demo")
    args = {"restorable": True, "reason": "dropped", "said": SAID}
    await call_tool(h.server, "memory_remove", {"id": wide, **args})
    await h.rule(CANADIAN, everywhere=True)
    if door == "tool":
        args = {"action": "restore", "id": wide}
        done = await call_tool(h.server, "memory_admin", args)
        assert [row["id"] for row in done["held"]] == [wide]
    else:
        command = ["tombstones", "restore", wide]
        _run_main(command, monkeypatch=h.monkeypatch, storage=h.root)
        out = capsys.readouterr().out
        assert "held out of force" in out and wide in out
    assert h.shown("demo") == h.shown("plain") == {EVERYWHERE_LABEL: [CANADIAN]}
    assert BRITISH not in str(h.shown("shop"))


async def test_a_new_rule_counts_the_projects_that_say_otherwise(h: Desk) -> None:
    own = await h.rule(AMERICAN)
    h.stand("shop")
    wide = await h.rule(BRITISH, everywhere=True)
    assert (
        "1 other project keeps an exception to this rule or a rule of its"
        in (wide["hint"])
    )
    assert own["id"] not in wide["hint"] and AMERICAN not in wide["hint"]
    # One that says nothing against it is not counted.
    assert "hint" not in await h.rule("Never push to main.", everywhere=True)


async def test_all_the_projects_that_say_otherwise_are_counted(
    h: Desk, tmp_path: Path
) -> None:
    for n in range(7):
        home = resolve_caller(
            h.store, h.config, str(checkout(tmp_path / f"p{n}"))
        ).home()
        text = f"Every service in the fleet uses port {7000 + n} for metrics."
        own = h.store.write(content=text, scopes=["tools"], home=home)
        h.store.put_standing(own.id, StandingAnswer(0.9, "asked", "test/test"))
    text = "Every service in the fleet uses port 9100 for metrics."
    wide = await h.rule(text, everywhere=True)
    assert wide["hint"].startswith("7 other projects keep")


# ---- a widening, and a narrowing ----------------------------------------------------


async def test_a_widening_meets_the_rules_of_every_project(h: Desk) -> None:
    own = await h.rule(AMERICAN)
    h.stand("shop")
    wide = await h.rule(BRITISH, everywhere=True)
    h.stand("demo")
    refused = await h.update(own["id"], everywhere=True)
    assert [line["text"] for line in refused["standing"]] == [AMERICAN, BRITISH]
    assert h.lives_in(own["id"]) == h.project("demo")
    done = await h.update(own["id"], everywhere=True, said=SAID)
    assert [row["id"] for row in done["supersedes"]] == [wide["id"]]
    opens(h, others=AMERICAN)


async def test_a_widened_exception_names_the_rule_it_takes_out_everywhere(
    h: Desk,
) -> None:
    wide, own = await excepted(h)
    refused = await h.update(own, everywhere=True)
    assert [line["id"] for line in refused["standing"]] == [own, wide]
    done = await h.update(own, everywhere=True, said=SAID)
    assert [row["id"] for row in done["supersedes"]] == [wide]
    assert len(h.store.load_one(own).links) == 1
    opens(h, others=AMERICAN)


async def test_a_rule_that_says_more_keeps_a_widening_out(h: Desk) -> None:
    own = await h.rule(AMERICAN)
    h.stand("shop")
    more = f"{BRITISH} Squash commits before merging."
    wide = await h.rule(more, everywhere=True)
    h.stand("demo")
    refused = await h.update(own["id"], everywhere=True, said=SAID)
    assert refused["status"] == "refused_standing"
    assert [line["id"] for line in refused["standing"]] == [wide["id"]]
    assert "keep this one in its project" in refused["hint"]
    assert h.lives_in(own["id"]) == h.project("demo")
    # Named as replaced whole, it gives way.
    whole = [{"type": "supersedes", "target_id": wide["id"]}]
    done = await h.update(own["id"], everywhere=True, said=SAID, links=whole)
    assert done["holds_in"] == "every project"
    opens(h, others=AMERICAN)


async def test_a_narrowing_says_which_rule_holds_again_elsewhere(h: Desk) -> None:
    wide = await h.rule(BRITISH, everywhere=True)
    newer = await h.rule(AMERICAN, everywhere=True, review=WORDS)
    h.stand("shop")
    refused = await h.update(newer["id"], everywhere=False)
    assert [row["text"] for row in refused["holds_again"]] == [BRITISH]
    assert "would then be in force again" in refused["hint"]
    done = await h.update(newer["id"], everywhere=False, said="only in the shop")
    (row,) = done["holds_again"]
    assert row["id"] == wide["id"] and row["holds_in"] == "every other project"
    opens(h, shop=AMERICAN, others=BRITISH)


async def test_a_narrowing_names_the_rule_another_project_has_again(h: Desk) -> None:
    own = await h.rule(AMERICAN)
    wide = await h.rule(BRITISH, everywhere=True, review=WORDS)
    h.stand("shop")
    done = await h.update(wide["id"], everywhere=False, said="only in the shop")
    (row,) = done["holds_again"]
    assert row["id"] == own["id"] and row["holds_in"] == 'the project ("checkout")'
    assert row["text"] is None, "another project's text is quoted nowhere"
    assert h.shown("demo") == {RULES_LABEL: [AMERICAN]} and h.shown("plain") == {}
    # Taken into the project whose rule it replaced, it stands there still.
    await h.update(wide["id"], everywhere=True, said=SAID)
    h.stand("demo")
    done = await h.update(wide["id"], everywhere=False, said="only in here then")
    assert "holds_again" not in done
    assert h.shown("demo") == {RULES_LABEL: [BRITISH]}


async def test_a_second_copy_is_not_widened_beside_the_first(h: Desk) -> None:
    first = await h.rule(BRITISH)
    h.stand("shop")
    second = await h.rule(BRITISH)
    await h.update(second["id"], everywhere=True, said=SAID)
    h.stand("demo")
    done = await h.update(first["id"], everywhere=True, said=SAID)
    assert done["status"] == "duplicate" and done["holds_in"] == "every project"
    assert [match["id"] for match in done["matches"]] == [second["id"]]
    row = h.events("update")[-1]
    assert (row["status"], row["matches"]) == ("duplicate", [second["id"]])
    assert h.lives_in(first["id"]) == h.project("demo")
    opens(h, others=BRITISH)


# ---- what a project's start shows ------------------------------------------------------


async def test_a_rule_replaced_from_everywhere_is_not_recent_here(h: Desk) -> None:
    await h.rule(AMERICAN)
    await h.rule(BRITISH, everywhere=True, review=WORDS)
    assert h.shown("demo") == {EVERYWHERE_LABEL: [BRITISH]}


async def test_nor_does_a_prompt_bring_it_back(h: Desk) -> None:
    for topic in FACTS[1:12]:
        h.seed(topic)
    old = await h.rule("Staging deploys go through the blue gateway tunnel.")
    ask = "how do staging deploys go through the gateway tunnel?"

    def recalled() -> str:
        return prompt_recall(
            prompt=ask,
            session_id=f"s-{next(h.sessions)}",
            cwd=h.places["demo"],
            config=h.config,
            store=h.store,
            state=RecallState(),
            now=datetime.now(timezone.utc) + timedelta(days=1),
        ).stdout

    assert old["id"] in recalled()
    new = "Staging deploys go through the green gateway tunnel."
    words = {**RULE, "said": ask, "relation": {old["id"]: "update"}}
    await h.rule(new, everywhere=True, review=words)
    assert recalled() == ""


# ---- a text that names the project ------------------------------------------------------


@pytest.mark.parametrize(
    "body, evidence",
    [
        ("In Shop, always run the linter.", {"this_project": "shop"}),
        ("Always read notes/plan.txt first.", {"this_project_path": "notes/plan.txt"}),
        ("Keep `plan.txt` short.", {"this_project_path": "plan.txt"}),
    ],
)
async def test_a_text_of_this_project_is_no_rule_for_every_one(
    h: Desk, body: str, evidence: dict[str, str]
) -> None:
    (h.places["shop"] / "notes").mkdir()
    for path in ("plan.txt", "notes/plan.txt"):
        (h.places["shop"] / path).write_text("x")
    h.stand("shop")
    refused = await h.write(body, review=RULE, everywhere=True, force=False)
    assert refused["status"] == "scope_mismatch"
    assert {m["kind"]: m["evidence"] for m in refused["matches"]} == evidence
    assert "leave `everywhere` out" in refused["hint"]
    here = await h.rule(body)
    asked = await h.update(here["id"], everywhere=True)
    assert "belongs to this project" in asked["hint"]
    done = await h.update(here["id"], everywhere=True, said=SAID)
    assert done["holds_in"] == "every project" and "say" in done["hint"]
    kept = await h.rule(
        body, everywhere=True, force=True, acknowledge_scope_mismatch=True
    )
    assert h.lives_in(kept["id"]) == GLOBAL


async def test_a_plain_word_is_no_path_of_the_project(h: Desk) -> None:
    (h.places["shop"] / "docs").mkdir()
    h.stand("shop")
    body = "Always use British spelling in docs, and shopping lists stay short."
    assert (await h.rule(body, everywhere=True))["holds_in"] == "every project"
