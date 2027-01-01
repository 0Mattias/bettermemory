"""What an open question does to other checkouts, and when it ends.

A clone the ladder can't place keeps a placeholder of its own and asks. Until
somebody answers, that is one clone's question: the next clone the project
takes in joins it as if the first had never been seen, and a worktree, a copy
or another clone of the asked one, which is in the same placeholder, asks the
same.
"""

from __future__ import annotations

import json
import shutil
from pathlib import Path

import pytest

from bettermemory import location, membership
from bettermemory.handlers import questions
from bettermemory.membership import ASK, SILENT, Declaration, Resolution
from bettermemory.project_file import PROJECT_FILE_NAME

from .test_membership_resolution import (
    Lab,
    clone,
    commit,
    copy,
    git,
    lab,
    lab_of,
    make_repo,
    neutral_git,
    remove,
)

__all__ = ["lab", "lab_of", "neutral_git"]

URL = "https://h.invalid/o/shop.git"
MOVED = "https://h.invalid/new/shop.git"


def _shop(tmp_path: Path, lab: Lab) -> Path:
    """The main clone, with a memory and a commit nobody has seen yet."""
    shop = make_repo(tmp_path / "shop", commits=2, remote=URL)
    lab.write("shop", shop)
    commit(shop)
    return shop


def _asked(res: Resolution) -> str:
    assert (res.outcome, len(res.lines)) == (ASK, 1), res
    return res.lines[0]


def _open(lab: Lab) -> list[str]:
    return [pr.id for pr in lab.model().pending()]


def test_a_clone_joins_though_another_clone_is_still_asked(
    tmp_path: Path, lab: Lab
) -> None:
    shop = _shop(tmp_path, lab)
    quick, _ = lab.view(clone(shop, tmp_path / "quick", "--depth", "1", url=URL))
    assert "names its remote" in _asked(quick)

    full = clone(shop, tmp_path / "full", url=URL)
    res, brief = lab.view(full)
    assert (res.outcome, res.project, brief) == (SILENT, "P001", ["shop"])
    lab.write("full", full)
    assert lab.view(shop)[1] == ["full", "shop"]


def test_one_answer_settles_every_clone_of_a_moved_repository(
    tmp_path: Path, lab: Lab
) -> None:
    shop = _shop(tmp_path, lab)
    trial = clone(shop, tmp_path / "trial", url=MOVED)
    laptop = clone(shop, tmp_path / "laptop", url=MOVED)
    question = lab.view(trial)[0].proposal
    lab.write("trial", trial)
    res, brief = lab.view(laptop)
    assert f"project answer {question} join P001" in _asked(res)
    assert brief == ["trial"]
    assert _open(lab) == [question]

    lab.answer(trial, "join")
    for at in trial, laptop:
        res, brief = lab.view(at)
        assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop", "trial"])


@pytest.mark.parametrize("at", ["app", "app2"])
def test_a_second_clone_of_an_asked_app_is_the_same_project(
    tmp_path: Path, lab: Lab, at: str
) -> None:
    """An app begun from a starter kit, or a fork: asked about the kit, and
    cloned again (beside itself, or where it was deleted) before the answer."""
    kit = make_repo(tmp_path / "kit", commits=2, remote=URL)
    lab.write("kit", kit)
    app = clone(kit, tmp_path / "app", url=MOVED)
    commit(app)
    question = lab.write("app", app).proposal
    host = clone(app, tmp_path / "host")
    if at == "app":
        remove(app)

    again = clone(host, tmp_path / at, url=MOVED)
    res, brief = lab.view(again)
    assert (res.outcome, res.proposal, brief) == (ASK, question, ["app"])
    lab.write("again", again)
    assert _open(lab) == [question]
    if at == "app":
        return

    lab.answer(app, "new")
    third = clone(host, tmp_path / "third", url=MOVED)
    for root in app, again, third:
        res, brief = lab.view(root)
        assert (res.outcome, res.lines, brief) == (SILENT, (), ["again", "app"])


def test_a_worktree_of_an_asked_clone_asks_the_same(tmp_path: Path, lab: Lab) -> None:
    shop = _shop(tmp_path, lab)
    quick = clone(shop, tmp_path / "quick", "--depth", "1", url=URL)
    question = lab.view(quick)[0].proposal
    tree = tmp_path / "tree"
    git(quick, "worktree", "add", "-q", str(tree), "-b", "t")

    for _ in "first", "later":
        res, _ = lab.view(tree)
        line = _asked(res)
        assert json.dumps(str(quick)) in line and json.dumps(str(tree)) in line
        assert f"bettermemory project answer {question} join P001" in line
        assert res.proposal == question
    lab.write("tree", tree)
    assert _open(lab) == [question]

    lab.answer(quick, "join")
    res, brief = lab.view(tree)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop", "tree"])


def test_a_copy_of_an_asked_clone_keeps_its_notes_and_the_question(
    tmp_path: Path, lab: Lab
) -> None:
    shop = _shop(tmp_path, lab)
    quick = clone(shop, tmp_path / "quick", "--depth", "1", url=URL)
    question = lab.write("quick", quick).proposal
    moved = copy(quick, tmp_path / "moved")  # as a move to another disk does it
    remove(quick)

    res, brief = lab.view(moved)
    assert brief == ["quick"]
    assert f"project answer {question} join P001" in _asked(res)


def test_the_second_app_begun_from_one_starter_kit_asks(
    tmp_path: Path, lab: Lab
) -> None:
    starter = "https://h.invalid/o/kit.git"
    kit = make_repo(tmp_path / "kit", commits=2)
    apps = {}
    for name in "shop", "blog":
        app = apps[name] = clone(kit, tmp_path / name, url=starter)
        lab.view(app)
        git(app, "remote", "set-url", "origin", f"https://h.invalid/o/{name}.git")
        commit(app)
        if name == "shop":
            lab.write(name, app)
    res, _ = lab.view(apps["blog"])
    line = _asked(res)
    assert 'now names "h.invalid/o/blog"' in line
    assert 'elsewhere still names "h.invalid/o/shop"' in line

    lab.answer(apps["blog"], "new")
    lab.write("blog", apps["blog"])
    assert lab.view(apps["blog"])[1] == ["blog"]
    assert lab.view(apps["shop"])[1] == ["shop"]
    again = clone(apps["blog"], tmp_path / "again", url="https://h.invalid/o/blog.git")
    assert lab.view(again)[1] == ["blog"]


def _asks_late(at: Path) -> None:
    """Skip where the disk keeps no birth time: a git directory's number may
    be a deleted one's there, so the question is not asked."""
    key = location.object_key(str(at / ".git"))
    if key is None or key[2] is None:
        pytest.skip("no birth time here: BETTERMEMORY_TEST_NO_BIRTH, or the disk")


def _connected_late(tmp_path: Path, lab: Lab, shop: Path) -> Path:
    """`git init`, a session with a note, and only then the remote and a pull."""
    late = tmp_path / "late"
    late.mkdir()
    git(late, "init", "-q", "-b", "main")
    lab.write("late", late)
    git(late, "remote", "add", "origin", URL)
    git(late, "pull", "-q", str(shop), "main")
    return late


@pytest.mark.parametrize("looked", ["between", "after"])
def test_a_repository_connected_after_its_first_session_asks_once(
    tmp_path: Path, lab: Lab, looked: str
) -> None:
    shop = _shop(tmp_path, lab)
    _asks_late(shop)
    lab.view(shop)
    late = tmp_path / "late"
    if looked == "between":
        late.mkdir()
        git(late, "init", "-q", "-b", "main")
        lab.write("late", late)
        git(late, "remote", "add", "origin", URL)
        assert lab.view(late)[0].outcome == SILENT
        git(late, "pull", "-q", str(shop), "main")
    else:
        _connected_late(tmp_path, lab, shop)
    res, brief = lab.view(late)
    assert "holds its commits, names its remote" in _asked(res)
    assert (res.candidates, brief) == ((), ["late"])
    commit(late)
    assert lab.view(late)[0].proposal == res.proposal  # never joined unasked
    # The next clone is not asked which of the two it is.
    other, brief = lab.view(clone(shop, tmp_path / "other", url=URL))
    assert (other.outcome, brief) == (SILENT, ["shop"])

    lab.answer(late, "join")
    assert lab.view(late)[1] == lab.view(shop)[1] == ["late", "shop"]
    commit(late)
    assert lab.view(late)[0].outcome == SILENT


def test_a_clone_that_only_a_late_repository_knows_ends_in_the_project(
    tmp_path: Path, lab: Lab
) -> None:
    """A shallow clone of a commit the asked repository alone has shown: it is
    asked about the project, not put in with the asked one, and the answer
    given there settles it."""
    shop = _shop(tmp_path, lab)
    _asks_late(shop)
    lab.view(shop)
    late = _connected_late(tmp_path, lab, shop)
    commit(late)
    _asked(lab.view(late)[0])
    quick = clone(late, tmp_path / "quick", "--depth", "1", url=URL)
    lab.write("quick", quick)
    res, brief = lab.view(quick)
    assert '"shop" (P001)' in _asked(res) and brief == ["quick"]

    lab.answer(late, "join")
    lab.view(late)
    lab.view(quick)
    res, brief = lab.view(quick)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["late", "quick", "shop"])
    assert _open(lab) == []


def test_a_repository_kept_apart_is_not_asked_again(tmp_path: Path, lab: Lab) -> None:
    shop = _shop(tmp_path, lab)
    _asks_late(shop)
    lab.view(shop)
    late = _connected_late(tmp_path, lab, shop)
    _asked(lab.view(late)[0])
    lab.answer(late, "new")
    commit(late)
    res, brief = lab.view(late)
    assert (res.outcome, brief) == (SILENT, ["late"])


def test_a_repository_with_an_address_of_its_own_is_not_asked(
    tmp_path: Path, lab: Lab
) -> None:
    lib = _shop(tmp_path, lab)
    lab.view(lib)
    site = make_repo(tmp_path / "site", remote="https://h.invalid/o/site.git")
    lab.write("site", site)
    git(site, "remote", "add", "lib", URL)
    git(site, "fetch", "-q", str(lib))
    commit(site)
    res, brief = lab.view(site)
    assert (res.outcome, brief) == (SILENT, ["site"])


def test_a_file_an_asked_clone_showed_first_is_the_projects(
    tmp_path: Path, lab: Lab
) -> None:
    shop = _shop(tmp_path, lab)
    (shop / PROJECT_FILE_NAME).write_text(
        '[project]\nid = "bmp_01J00000000000000000000000"\nname = "shop"\n'
    )
    git(shop, "add", "-A")
    git(shop, "commit", "-q", "-m", "file")
    _asked(lab.view(clone(shop, tmp_path / "quick", "--depth", "1", url=URL))[0])

    res, brief = lab.view(clone(shop, tmp_path / "full", url=URL))
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop"])
    assert lab.model().file_binding("bmp_01J00000000000000000000000") == "P001"
    assert not [
        pr for pr in lab.model().pending() if pr.kind == membership.FILE_CONTRADICTION
    ]


def _other_projects_file(tmp_path: Path, lab: Lab) -> tuple[Path, Path]:
    """A checkout that got another project's file, copied with some config."""
    kiln = make_repo(tmp_path / "kiln")
    lab.init_file(kiln, "kiln")
    lab.write("kiln", kiln)
    shop = make_repo(tmp_path / "shop")
    lab.write("shop", shop)
    shutil.copy(kiln / PROJECT_FILE_NAME, shop)
    location.forget()
    return kiln, shop


def test_the_question_about_a_file_goes_with_the_file(tmp_path: Path, lab: Lab) -> None:
    kiln, shop = _other_projects_file(tmp_path, lab)
    assert "its project file names" in lab.view(shop)[0].lines[-1]
    [question] = _open(lab)

    (shop / PROJECT_FILE_NAME).unlink()
    location.forget()
    res, brief = lab.view(shop)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop"])
    assert lab.model().proposal(question).answer == "withdrawn"

    # The same file again, as on a branch that has it, asks again.
    shutil.copy(kiln / PROJECT_FILE_NAME, shop)
    location.forget()
    assert "its project file names" in lab.view(shop)[0].lines[-1]


def test_a_file_that_names_a_third_project_is_asked_about_as_such(
    tmp_path: Path, lab: Lab
) -> None:
    _, shop = _other_projects_file(tmp_path, lab)
    lab.view(shop)
    oven = make_repo(tmp_path / "oven")
    lab.init_file(oven, "oven")
    shutil.copy(oven / PROJECT_FILE_NAME, shop)
    location.forget()
    res, _ = lab.view(shop)
    assert '"oven"' in _asked(res)
    assert len(_open(lab)) == 1


def test_an_answer_to_a_withdrawn_question_says_why(tmp_path: Path, lab: Lab) -> None:
    _, shop = _other_projects_file(tmp_path, lab)
    lab.view(shop)
    [question] = _open(lab)
    (shop / PROJECT_FILE_NAME).unlink()
    location.forget()
    lab.view(shop)
    with pytest.raises(ValueError, match="no longer there"):
        questions._question(lab.model(), question, None)


def _moved_on_the_host(tmp_path: Path, lab: Lab) -> tuple[Path, Path, Path]:
    """Three clones of a repository that got a new address: two known before
    and re-pointed, one made since. Each has its question."""
    a = _shop(tmp_path, lab)
    b = clone(a, tmp_path / "b", url=URL)
    lab.view(b)
    c = clone(a, tmp_path / "c", url=MOVED)
    for path in a, b:
        git(path, "remote", "set-url", "origin", MOVED)
    for path in a, b, c:
        _asked(lab.view(path)[0])
    lab.write("c", c)
    return a, b, c


@pytest.mark.parametrize("answered", ["a", "c"])
def test_one_answer_settles_a_moved_repository_for_every_clone(
    tmp_path: Path, lab: Lab, answered: str
) -> None:
    clones = dict(zip("abc", _moved_on_the_host(tmp_path, lab), strict=True))
    lab.answer(clones[answered], "join")
    for path in clones.values():
        lab.view(path)
    assert _open(lab) == []
    for path in clones.values():
        res, brief = lab.view(path)
        assert (res.outcome, res.lines, brief) == (SILENT, (), ["c", "shop"])


@pytest.mark.parametrize(
    ("url", "ssh"),
    [
        (
            "https://acme@dev.azure.com/acme/web/_git/shop",
            "git@ssh.dev.azure.com:v3/acme/web/shop",
        ),
        (
            "https://bitbucket.h.invalid/scm/web/shop.git",
            "ssh://git@bitbucket.h.invalid:7999/web/shop.git",
        ),
    ],
)
def test_a_store_that_keyed_an_address_otherwise_asks_nothing(
    tmp_path: Path, lab: Lab, monkeypatch: pytest.MonkeyPatch, url: str, ssh: str
) -> None:
    """Every checkout known before the two addresses of a host were read as
    one was asked whether its repository had moved."""
    shop = make_repo(tmp_path / "shop", commits=2, remote=url)
    twin = clone(shop, tmp_path / "twin", url=url)
    with monkeypatch.context() as before:
        before.setattr(location, "one_spelling", lambda host, path, web: (host, path))
        lab.write("shop", shop)
        lab.view(twin)
    location.forget()
    for path in shop, twin, clone(shop, tmp_path / "ssh", url=ssh):
        res, brief = lab.view(path)
        assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop"])


def test_a_clone_kept_apart_leaves_the_others_their_question(
    tmp_path: Path, lab: Lab
) -> None:
    a, b, c = _moved_on_the_host(tmp_path, lab)
    lab.answer(c, "new")
    _asked(lab.view(a)[0])
    _asked(lab.view(b)[0])
    assert lab.view(c)[1] == ["c"]


def test_a_remote_changed_back_takes_its_question_back(
    tmp_path: Path, lab: Lab
) -> None:
    shop = _shop(tmp_path, lab)
    lab.view(clone(shop, tmp_path / "b", url=URL))
    git(shop, "remote", "set-url", "origin", "https://h.invalid/typo.git")
    _asked(lab.view(shop)[0])
    git(shop, "remote", "set-url", "origin", URL)
    res, brief = lab.view(shop)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop"])
    assert _open(lab) == []


def test_a_shallow_clone_joins_once_another_clone_stands_on_its_commit(
    tmp_path: Path, lab: Lab
) -> None:
    shop = _shop(tmp_path, lab)
    quick = clone(shop, tmp_path / "quick", "--depth", "1", url=URL)
    lab.write("quick", quick)
    writes = lab.rows("proposal_put").count("proposal_put")
    _asked(lab.view(quick)[0])
    assert lab.rows("proposal_put").count("proposal_put") == writes

    lab.view(clone(shop, tmp_path / "full", url=URL))
    res, brief = lab.view(quick)
    assert "is project" in res.lines[-1] and brief == ["quick", "shop"]
    assert _open(lab) == []


def test_a_placeholder_merged_by_hand_asks_no_more(tmp_path: Path, lab: Lab) -> None:
    shop = _shop(tmp_path, lab)
    quick = clone(shop, tmp_path / "quick", "--depth", "1", url=URL)
    asked = lab.view(quick)[0]
    here = lab.view(shop)[0]
    lab._declaring().declare(
        Declaration("absorb", "os:t", checkout=here.checkout, target=asked.project)
    )
    location.forget()
    res, brief = lab.view(quick)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["shop"])


def _monorepo(tmp_path: Path, lab: Lab) -> tuple[Path, Path, Path]:
    """A repository whose package `api` is a part, and a copy of the package."""
    root = make_repo(tmp_path / "mono", remote=URL)
    api = root / "packages" / "api"
    api.mkdir(parents=True)
    lab.init_file(api, "api")
    lab.write("api", api)
    billing = copy(api, root / "packages" / "billing")
    location.forget()
    return root, api, billing


def test_a_copied_package_is_asked_about_and_gets_a_part_of_its_own(
    tmp_path: Path, lab: Lab
) -> None:
    _, api, billing = _monorepo(tmp_path, lab)
    line = _asked(lab.view(billing)[0])
    assert '"api"' in line and "same project file is in another folder" in line
    assert lab.view(billing)[1] == []
    assert lab.view(api)[0].project == lab.project_of("api")

    lab.init_file(billing, "billing", new=True)
    lab.write("billing", billing)
    assert lab.view(api)[1] == ["api"]
    assert lab.view(billing)[1] == ["billing"]
    assert _open(lab) == []


def test_a_copied_package_in_another_clone_is_asked_about_there(
    tmp_path: Path, lab: Lab
) -> None:
    root, _, _ = _monorepo(tmp_path, lab)
    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "copied")
    other = clone(root, tmp_path / "other", url=URL)
    assert lab.view(other / "packages" / "api")[1] == ["api"]
    _asked(lab.view(other / "packages" / "billing")[0])

    # The user means one part in two folders: said once.
    lab.answer(other / "packages" / "billing", "join")
    res, brief = lab.view(other / "packages" / "billing")
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["api"])


def test_one_part_in_two_folders_is_said_once_for_every_checkout(
    tmp_path: Path, lab: Lab
) -> None:
    """Each new worktree asked again whether the two are one part, and hid the
    part's memories from the second folder until somebody answered there too."""
    root, _, billing = _monorepo(tmp_path, lab)
    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "copied")
    early = tmp_path / "early"
    git(root, "worktree", "add", "-q", str(early), "-b", "early")
    _asked(lab.view(early / "packages" / "billing")[0])
    _asked(lab.view(billing)[0])
    lab.answer(billing, "join")

    git(root, "worktree", "add", "-q", str(tmp_path / "late"), "-b", "late")
    other = clone(root, tmp_path / "other", url=URL)
    for checkout in early, tmp_path / "late", other:
        res, brief = lab.view(checkout / "packages" / "billing")
        assert (res.outcome, res.lines, brief) == (SILENT, (), ["api"])
    assert _open(lab) == []

    # A third folder is another question.
    copy(billing, root / "packages" / "invoices")
    location.forget()
    _asked(lab.view(root / "packages" / "invoices")[0])


@pytest.mark.parametrize("gone", ["api", "billing"])
def test_a_renamed_or_deleted_copy_is_no_question(
    tmp_path: Path, lab: Lab, gone: str
) -> None:
    root, api, billing = _monorepo(tmp_path, lab)
    _asked(lab.view(billing)[0])
    remove(root / "packages" / gone)
    location.forget()
    left = billing if gone == "api" else api
    res, brief = lab.view(left)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["api"])
    assert _open(lab) == []


def test_a_package_that_was_renamed_stays_its_part(tmp_path: Path, lab: Lab) -> None:
    root, api, billing = _monorepo(tmp_path, lab)
    remove(api)
    location.forget()
    res, brief = lab.view(billing)
    assert (res.outcome, res.lines, brief) == (SILENT, (), ["api"])
