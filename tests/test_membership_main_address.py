"""Which repository gets the memories of a folder that is gone: the one at the
same main address, as 8.x read it, and no other without a word.

A fork names the original beside its own address, and an app names the
starter it was begun from. Their memories turned up in both. Kept apart
instead, they must not look lost, so the repository that names their address
is told of them once, with the way to bring them over: at a session's start,
or, for a client that has no hook to say it, beside the first search.
"""

from __future__ import annotations

import json
import shutil
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory import location
from bettermemory.membership import LEGACY, Declaration, Membership
from bettermemory.membership_migrate import settle_at_open
from bettermemory.origin import Origin
from bettermemory.recall import WORDS

from .test_membership_migrate_apart import World
from .test_membership_migration import git, make_repo, neutral_git
from .test_membership_resolution import remove

__all__ = ["neutral_git"]
pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_APP = "https://example.invalid/acme/app.git"
_KIT = "https://example.invalid/kits/starter.git"
_MINE = "https://example.invalid/me/app.git"
_LOST = "d" * 40


@pytest.fixture
def world(tmp_path: Path) -> Iterator[World]:
    made = World(tmp_path.resolve())
    yield made
    made.store.close()


def _live(world: World, *remotes: tuple[str, str], name: str = "live") -> Path:
    path = world.tmp / "work" / name
    make_repo(path, commits=2, remote=None)
    for remote, url in remotes:
        git(path, "remote", "add", remote, url)
    return path


def _model(world: World) -> Membership:
    return Membership(world.store, world.identity.id)


@pytest.mark.parametrize("known", [True, False], ids=["known", "late"])
@pytest.mark.parametrize("head", [None, _LOST], ids=["unchecked", "checked"])
@pytest.mark.parametrize(
    ("remotes", "joins"),
    [
        ([("origin", _APP)], True),
        ([("origin", "git@EXAMPLE.invalid:acme/app.git")], True),
        ([("origin", "ssh://git@example.invalid:22/acme/app")], True),
        ([("origin", _APP), ("mine", _MINE)], True),
        ([("upstream", _APP)], True),
        ([("origin", _MINE), ("upstream", _APP)], False),
        ([("origin", _MINE), ("a-first", _APP)], False),
        ([("origin", _MINE)], None),
        ([], None),
    ],
    ids=[
        "same",
        "ssh",
        "ssh-url",
        "fork-at-the-original",
        "no-origin",
        "fork",
        "fork-listed-first",
        "renamed",
        "none",
    ],
)
def test_a_gone_folders_memories_go_to_its_main_address_alone(
    world: World,
    remotes: list[tuple[str, str]],
    joins: bool | None,
    head: str | None,
    known: bool,
) -> None:
    """`joins` False where the repository names the address beside its own,
    None where it does not. `known` where 8.x had memories of it too."""
    live = _live(world, *remotes)
    if known:
        world.memory(remotes[0][1] if remotes else None, root=live)
    gone = world.memory(_APP, head=head)
    world.migrate()
    here, _line = world.opened(live)
    assert (world.home(gone) == here) is bool(joins)
    questions = _model(world).pending()
    assert len(questions) == (joins is False)


def test_a_gone_folder_with_no_address_joins_nothing(world: World) -> None:
    live = _live(world, ("origin", _APP))
    world.memory(_APP, root=live)
    gone = world.memory(None)
    world.migrate()
    assert world.home(gone) != world.opened(live)[0]
    assert not _model(world).pending()


def _forked(world: World) -> tuple[Path, list[str], Any]:
    fork = _live(world, ("origin", _MINE), ("upstream", _APP))
    world.memory(_MINE, root=fork)
    gone = [
        world.memory(_APP),
        world.memory(_APP, root=world.moved),
        world.memory(_APP, root=world.moved, head=_LOST),
    ]
    world.migrate()
    [question] = _model(world).pending()
    return fork, gone, question


def test_the_fork_is_told_once_of_all_that_is_kept_apart(world: World) -> None:
    """8.x read the folders of one repository as one project: so is what is
    left of them, and one question brings all of it over."""
    fork, gone, question = _forked(world)
    [left] = {world.home(m) for m in gone}
    assert question.kind == LEGACY and question.evidence["unresolved_project"] == left
    assert question.line.startswith(
        'bettermemory: kept apart from project "live" here: 3 memories of '
    )
    assert '"example.invalid/acme/app"' in question.line
    assert "which no search here shows" in question.line
    assert _model(world).restated(question).line == question.line
    # It holds nothing up, and the next open does not close it.
    here, _line = world.opened(fork)
    assert here not in (None, left)
    assert settle_at_open(world.store, world.identity) == []
    model = _model(world)
    model.declare(
        Declaration(
            "join",
            "user",
            checkout=question.checkout,
            proposal=question.id,
            said="bring them over",
        )
    )
    assert _model(world).canonical(left) == here


def test_a_later_folder_of_the_same_address_is_counted_in(world: World) -> None:
    _fork, gone, question = _forked(world)
    late = world.memory(_APP, root=world.tmp / "work" / "third")
    world.migrate()
    assert world.home(late) == world.home(gone[0])
    [again] = _model(world).pending()
    assert again.id == question.id and " 4 memories " in again.line


def test_a_repository_of_another_address_that_has_their_commit_is_told(
    world: World,
) -> None:
    """Their own, renamed since, or a fork that names nobody."""
    live = _live(world, ("origin", _MINE))
    world.memory(_MINE, root=live)
    gone = world.memory(_APP, head=git(live, "rev-parse", "HEAD"))
    world.migrate()
    assert world.home(gone) != world.opened(live)[0]
    [question] = _model(world).pending()
    assert "this repository holds 1 of their 1 recorded commits" in question.line


def test_two_repositories_at_the_address_are_not_chosen_between(world: World) -> None:
    for name in ("a", "b"):
        path = world.tmp / "work" / name
        make_repo(path, commits=1, remote=None)
        (path / name).write_text(name)
        git(path, "add", "-A")
        git(path, "commit", "-q", "--amend", "-m", name)
        git(path, "remote", "add", "origin", _APP)
        world.memory(_APP, root=path)
    gone = world.memory(_APP)
    world.migrate()
    model = _model(world)
    left = world.home(gone)
    assert all(k.legacy for k in model.checkouts() if k.project == left)
    assert LEGACY in {q.kind for q in model.pending()}


def _original_and_fork(world: World) -> tuple[Path, Path, str]:
    """The original, with the commit its memories were checked at, and a clone
    of it with an address of its own that names the original beside it."""
    original = _live(world, ("origin", _APP), name="original")
    fork = world.tmp / "work" / "fork"
    git(world.tmp, "clone", "-q", str(original), str(fork))
    git(fork, "remote", "set-url", "origin", _MINE)
    git(fork, "remote", "add", "upstream", _APP)
    return original, fork, git(original, "rev-parse", "HEAD")


def test_a_fork_opened_later_is_asked_though_it_holds_their_commit(
    world: World,
) -> None:
    original, fork, head = _original_and_fork(world)
    remove(original)
    gone = world.memory(_APP, root=original, head=head)
    world.migrate()
    here, line = world.opened(fork)
    assert here != world.home(gone)
    assert "may be project" in line


def test_a_second_clone_of_the_fork_is_the_forks(world: World) -> None:
    original, fork, head = _original_and_fork(world)
    remove(original)
    mine = world.memory(_MINE, root=fork)
    gone = world.memory(_APP, root=original, head=head)
    world.migrate()
    again = world.tmp / "work" / "again"
    git(world.tmp, "clone", "-q", str(fork), str(again))
    git(again, "remote", "set-url", "origin", _MINE)
    git(again, "remote", "add", "upstream", _APP)
    assert world.opened(again)[0] == world.home(mine) != world.home(gone)


def test_the_original_opened_beside_its_fork_has_its_own(world: World) -> None:
    """Though the fork shares its history and names its address. The question
    in the fork is then about a live project, and closes."""
    original, fork, head = _original_and_fork(world)
    world.memory(_MINE, root=fork)
    gone = world.memory(_APP, head=head)
    world.migrate()
    [question] = _model(world).pending()
    here, _line = world.opened(original)
    assert here == world.home(gone)
    assert not _model(world).pending()
    [closed] = [
        row
        for row in world.store.membership_rows("proposals")
        if row["id"] == question.id
    ]
    assert closed["answered_by"] == "rule:legacy_found"


@pytest.mark.parametrize("folders", [2, 5])
@pytest.mark.parametrize("beside", [None, "other", "fork"])
def test_the_folders_of_one_address_are_one_project(
    world: World, beside: str | None, folders: int
) -> None:
    """None of them checked, so that nothing else has the model read the
    projects again after the first is made."""
    if beside is not None:
        also = [("upstream", _APP)] if beside == "fork" else []
        world.memory(_MINE, root=_live(world, ("origin", _MINE), *also))
    at = [world.memory(_APP, root=world.tmp / f"g{i}") for i in range(folders)]
    other = [world.memory(_KIT, root=world.tmp / f"k{i}") for i in range(folders)]
    world.migrate()
    assert len({world.home(m) for m in at}) == 1
    assert len({world.home(m) for m in other}) == 1
    assert world.home(at[0]) != world.home(other[0])


def _folderless(world: World, repo: str) -> str:
    """A memory from before 8.x kept the folder's root."""
    made = world.memory(repo)
    record = world.store.get_memory(made)
    assert record is not None
    origin = Origin(cwd="/nowhere/x", repo=repo)
    world.store.put_memory(record.model_copy(update={"origin": origin}))
    return made


def test_memories_that_name_no_folder_keep_the_rule(world: World) -> None:
    fork = _live(world, ("origin", _MINE), ("upstream", _APP))
    world.memory(_MINE, root=fork)
    gone = _folderless(world, _APP)
    world.migrate()
    left = world.home(gone)
    assert world.opened(fork)[0] != left
    [question] = _model(world).pending()
    assert ": 1 memory of " in question.line and "name no folder" in question.line
    assert _model(world).restated(question).line == question.line
    model = _model(world)
    model.declare(
        Declaration("new", "user", checkout=question.checkout, proposal=question.id)
    )
    assert not _model(world).pending()
    original = _live(world, ("origin", _APP), name="original")
    git(original, "commit", "-q", "--amend", "-m", "its own")
    assert world.opened(original)[0] == left


def test_each_project_that_names_the_address_is_told(world: World) -> None:
    """Three apps begun from one starter. One takes the starter's memories;
    a yes in another would then merge the two apps, so it is not asked."""
    apps = []
    for name in ("a", "b", "c"):
        path = _live(world, ("origin", f"{_MINE}/{name}"), ("kit", _KIT), name=name)
        (path / name).write_text(name)
        git(path, "add", "-A")
        git(path, "commit", "-q", "--amend", "-m", name)
        world.memory(f"{_MINE}/{name}", root=path)
        apps.append(path)
    kit = world.memory(_KIT)
    world.migrate()
    told = [q for q in _model(world).pending() if q.kind == LEGACY]
    assert len({q.checkout for q in told}) == 3
    first = told[0]
    _model(world).declare(
        Declaration(
            "join", "user", checkout=first.checkout, proposal=first.id, said="y"
        )
    )
    assert not [q for q in _model(world).pending() if q.kind == LEGACY]
    homes = {world.opened(path)[0] for path in apps}
    assert len(homes) == 3
    assert _model(world).canonical(world.home(kit)) in homes


@pytest.mark.parametrize("kept", [0, 1])
def test_removed_memories_are_not_counted(world: World, kept: int) -> None:
    fork = _live(world, ("origin", _MINE), ("upstream", _APP))
    world.memory(_MINE, root=fork)
    for i in range(4):
        gone = world.memory(_APP)
        if i >= kept:
            world.store.tombstone(gone, reason="not needed")
    world.migrate()
    lines = [q.line for q in _model(world).pending()]
    assert len(lines) == kept
    assert all(": 1 memory of " in line for line in lines)


def _clone(world: World, source: Path, name: str, **remotes: str) -> Path:
    path = world.tmp / "work" / name
    git(world.tmp, "clone", "-q", str(source), str(path))
    git(path, "remote", "remove", "origin")
    for remote, url in remotes.items():
        git(path, "remote", "add", remote, url)
    return path


def test_a_folder_away_at_the_import_keeps_its_address(world: World) -> None:
    """Version 9 knows the repository; its folder is unmounted, or deleted and
    cloned again later. The memories are its own, and so is the clone."""
    original = _live(world, ("origin", _APP), name="original")
    here, _line = world.opened(original)
    away = world.tmp / "away"
    original.rename(away)
    gone, folderless = world.memory(_APP), _folderless(world, _APP)
    world.migrate()
    assert world.home(gone) == world.home(folderless) == here
    again = _clone(world, away, "again", origin=_APP)
    assert world.opened(again)[0] == here
    assert not _model(world).pending()


def test_a_fork_away_at_the_import_is_told_when_it_is_back(world: World) -> None:
    fork = _live(world, ("origin", _MINE), ("upstream", _APP), name="fork")
    here, _line = world.opened(fork)
    fork.rename(world.tmp / "away")
    gone, folderless = world.memory(_APP), _folderless(world, _APP)
    world.migrate()
    assert world.home(gone) == world.home(folderless) != here
    (world.tmp / "away").rename(fork)
    assert "kept apart from" in world.opened(fork)[1]


def test_a_renamed_repository_is_told_of_its_old_address(world: World) -> None:
    live = _live(world, ("origin", _APP))
    here, _line = world.opened(live)
    git(live, "remote", "set-url", "origin", _MINE)
    gone, folderless = world.memory(_APP), _folderless(world, _APP)
    world.migrate()
    assert world.home(gone) == world.home(folderless) != here
    assert "is or was one of this repository's remotes" in world.opened(live)[1]


def test_a_clone_of_a_live_project_at_the_address_is_that_projects(
    world: World,
) -> None:
    """Two are at the address, so the gone folder's memories are neither's.
    A clone of one is still that one's, and the questions stay."""
    live = []
    for name in ("a", "b"):
        path = _live(world, ("origin", _APP), name=name)
        (path / name).write_text(name)
        git(path, "add", "-A")
        git(path, "commit", "-q", "--amend", "-m", name)
        world.memory(_APP, root=path)
        live.append(path)
    gone = world.memory(_APP)
    world.migrate()
    asked = [q.id for q in _model(world).pending() if q.kind == LEGACY]
    clone = _clone(world, live[0], "a2", origin=_APP)
    assert world.opened(clone)[0] == world.opened(live[0])[0] != world.home(gone)
    assert [q.id for q in _model(world).pending() if q.kind == LEGACY] == asked != []


def test_a_checkout_split_off_takes_its_clones_along(world: World) -> None:
    gone = world.memory(_APP)
    world.migrate()
    first = _live(world, ("origin", _APP), name="first")
    here, _line = world.opened(first)
    assert here == world.home(gone)
    model = _model(world)
    [checkout] = [k.id for k in model.checkouts() if not k.legacy]
    model.declare(Declaration("new", "user", checkout=checkout))
    mine, _line = world.opened(first)
    second = _clone(world, first, "second", origin=_APP)
    assert world.opened(second)[0] == mine != here


def test_where_nothing_says_which_of_two_it_is_the_clone_is_asked(
    world: World,
) -> None:
    """The repository known here names a second address, and its folder was
    away at the import: a fork, or the original with a mirror."""
    known = _live(world, ("origin", _APP), ("mirror", _KIT), name="known")
    here, _line = world.opened(known)
    away = world.tmp / "away"
    known.rename(away)
    gone = world.memory(_APP)
    world.migrate()
    left = world.home(gone)
    assert left != here
    clone = _clone(world, away, "clone", origin=_APP)
    opened, line = world.opened(clone)
    assert opened not in (left, here)
    assert here is not None and left is not None
    assert here in line and left in line


def test_separate_does_not_say_whose_the_address_is(world: World) -> None:
    """The known repository is at the address, with a mirror beside it. A yes
    to keeping the two apart must not hand its next clone to the other."""
    known = _live(world, ("origin", _APP), ("mirror", _KIT), name="known")
    here, _line = world.opened(known)
    away = world.tmp / "away"
    known.rename(away)
    gone = world.memory(_APP)
    world.migrate()
    away.rename(known)
    assert world.opened(known)[0] == here
    model = _model(world)
    [question] = [q for q in model.pending() if q.kind == LEGACY]
    model.declare(
        Declaration("new", "user", checkout=question.checkout, proposal=question.id)
    )
    clone = _clone(world, known, "clone", origin=_APP)
    opened, line = world.opened(clone)
    assert opened not in (here, world.home(gone))
    assert "may be project" in line


@pytest.mark.parametrize("fork_first", [True, False])
def test_a_fork_is_asked_after_the_original_is_back_too(
    world: World, fork_first: bool
) -> None:
    gone = world.memory(_APP)
    world.migrate()
    fork = _live(world, ("origin", _MINE), ("upstream", _APP), name="fork")
    original = _clone(world, fork, "original", origin=_APP)
    first = world.opened(fork)[0] if fork_first else None
    assert world.opened(original)[0] == world.home(gone)
    git(fork, "commit", "-q", "--allow-empty", "-m", "more")
    here, line = world.opened(fork)
    assert here != world.home(gone)
    assert first in (None, here)
    assert "may be project" in line


@pytest.mark.parametrize("original_first", [True, False])
def test_both_come_back_on_a_new_machine(world: World, original_first: bool) -> None:
    """The original's folder and its fork's are both gone at the import. Each
    clone has its own memories, and the fork is told of the original's."""
    source = _live(world, name="source")
    head = git(source, "rev-parse", "HEAD")
    theirs = world.memory(_APP, root=world.tmp / "work" / "app", head=head)
    mine = world.memory(_MINE, root=world.tmp / "work" / "mine", head=head)
    world.migrate()
    original = _clone(world, source, "original", origin=_APP)
    fork = _clone(world, source, "fork", origin=_MINE, upstream=_APP)
    opened = {}
    for path in (original, fork) if original_first else (fork, original):
        opened[path] = world.opened(path)
    assert opened[original] == (world.home(theirs), "")
    assert opened[fork][0] == world.home(mine)
    assert ("kept apart from" in opened[fork][1]) is not original_first


def test_an_address_named_after_the_import_is_told(world: World) -> None:
    """A clone of a known fork adds the `upstream` the first had not, and a
    known repository takes the address itself: each is told, once."""
    fork = _live(world, ("origin", _MINE), name="fork")
    here, _line = world.opened(fork)
    gone, folderless = world.memory(_APP), _folderless(world, _KIT)
    world.migrate()
    assert world.opened(fork) == (here, "")
    clone = _clone(world, fork, "clone", origin=_MINE, upstream=_APP)
    opened, line = world.opened(clone)
    assert opened == here != world.home(gone)
    assert "kept apart from" in line and "The folder" in line
    git(fork, "remote", "add", "upstream", _APP)
    assert world.opened(fork) == (here, "")
    git(fork, "remote", "add", "kit", _KIT)
    assert "They name no folder" in world.opened(fork)[1]
    model = _model(world)
    for question in model.pending():
        model.declare(
            Declaration("new", "user", checkout=question.checkout, proposal=question.id)
        )
    git(fork, "remote", "remove", "kit")
    assert world.opened(fork) == (here, "")
    git(fork, "remote", "add", "kit", _KIT)
    assert world.opened(fork) == (here, "")
    assert world.home(folderless) != here


def test_a_merge_closes_the_questions_of_the_others(world: World) -> None:
    for name in ("a", "b"):
        path = _live(world, ("origin", f"{_MINE}/{name}"), ("kit", _KIT), name=name)
        (path / name).write_text(name)
        git(path, "add", "-A")
        git(path, "commit", "-q", "--amend", "-m", name)
        world.memory(f"{_MINE}/{name}", root=path)
    kit = world.memory(_KIT)
    world.migrate()
    model = _model(world)
    first = next(q for q in model.pending() if q.kind == LEGACY)
    model.declare(
        Declaration(
            "absorb", "user", checkout=first.checkout, target=world.home(kit), said="y"
        )
    )
    assert not [q for q in _model(world).pending() if q.kind == LEGACY]


def test_a_clone_of_a_local_folder_that_is_gone_joins_it(world: World) -> None:
    """Its `origin` is that folder; the memories name no other address."""
    original = _live(world, name="original")
    clone = world.tmp / "work" / "clone"
    git(world.tmp, "clone", "-q", str(original), str(clone))
    head = git(original, "rev-parse", "HEAD")
    remove(original)
    gone = world.memory(None, root=original, head=head)
    world.migrate()
    assert world.opened(clone)[0] == world.home(gone)


def test_the_hook_client_names_the_remotes_beside_the_main_one(tmp_path: Path) -> None:
    make_repo(tmp_path / "r", commits=1, remote=_MINE)
    git(tmp_path / "r", "remote", "add", "upstream", _APP)
    read = location.capture(str(tmp_path / "r"), write_token=False, use_cache=False)
    assert read.other_keys == ("example.invalid/acme/app",)
    posted = location.Capture.from_token(json.loads(json.dumps(read.to_token())))
    assert posted is not None and posted.other_keys == read.other_keys
    here = location.to_location(posted, machine="m")
    assert here.main_keys == {"example.invalid/me/app"}


@pytest.mark.parametrize("hook", [False, True])
async def test_a_search_tells_a_client_with_no_hook(
    world: World, monkeypatch: pytest.MonkeyPatch, hook: bool
) -> None:
    from bettermemory.builder import build_server
    from bettermemory.config import Config
    from bettermemory.session import SessionState

    fork, _gone, question = _forked(world)
    monkeypatch.setattr(location, "process_machine", lambda: world.identity)
    monkeypatch.chdir(fork)
    WORDS.clear()
    if hook:
        WORDS.remember(world.store.path, question.checkout, "port the parser")
    server = build_server(config=Config(), store=world.store, state=SessionState())

    async def told() -> list[str]:
        result: Any = await server.call_tool("memory_search", {"query": "memory"})
        texts = [json.loads(block.text) for block in result.content]
        return [t["note"] for t in texts if isinstance(t, dict) and "note" in t]

    first = await told()
    assert first == ([] if hook else [f"Tell the user: {question.line}"])
    assert await told() == []


def test_a_fork_the_ladder_places_takes_in_no_gone_folder(world: World) -> None:
    """Two memories from before 8.x kept a root: the fork's is placed by its
    folder, which makes the fork's project in this run, and the gone folder's
    names the address the fork has as its ``upstream``. They stay apart."""
    live = world.tmp / "work" / "fork"
    make_repo(live, commits=2, remote=None)
    git(live, "remote", "add", "origin", _MINE)
    git(live, "remote", "add", "upstream", _APP)

    def rootless(cwd: Path, repo: str) -> str:
        made = world.memory(repo)
        memory = world.store.load_one(made)
        assert memory.origin is not None
        origin = memory.origin.model_copy(
            update={"cwd": str(cwd), "worktree_root": None}
        )
        world.store.put_memory(memory.model_copy(update={"origin": origin}))
        return made

    own = rootless(live, _MINE)
    gone = rootless(world.tmp / "work" / "gone-app", _APP)
    world.migrate()
    assert world.home(own) != world.home(gone)
    here, line = world.opened(live)
    assert here == world.home(own)
    assert line
