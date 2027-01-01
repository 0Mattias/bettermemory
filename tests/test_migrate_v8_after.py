"""What `bettermemory migrate v8` leaves done, and what its report says of
what 8.x had and version 9 has not.

The records it brings in have their projects when the command returns, so a
background process that has the store open serves them at once; a memory 8.x
scoped `global` stays with its repository, counted. The report names the settings that
are no longer used, a store that git would take up, and a damaged file among
the ones it found.
"""

from __future__ import annotations

import json
import os
import shlex
import shutil
import sqlite3
import sys
from collections.abc import Callable, Iterator
from dataclasses import replace
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, NoReturn

import pytest

from bettermemory import config, doctor
from bettermemory.cli import main
from bettermemory.config_upgrade import unused
from bettermemory.membership_records import GLOBAL
from bettermemory.migrate_v8 import MigrationReport, migrate
from bettermemory.mirror import MIRROR_MARKER, render_memory
from bettermemory.mirror_format import TOMBSTONE_DIR, memory_filename
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.origin import Origin
from bettermemory.store import STORE_FILENAME, Store

from .test_membership_migration import git, make_repo, neutral_git

__all__ = ["neutral_git"]
pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_WHEN = datetime(2026, 5, 1, tzinfo=timezone.utc)
Run = Callable[..., dict[str, Any]]


@pytest.fixture
def v8(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Path]:
    """This machine's store directory, as 8.x left it."""
    root = tmp_path.resolve() / "v8"
    (root / TOMBSTONE_DIR).mkdir(parents=True)
    monkeypatch.setenv("BETTERMEMORY_DIR", os.fspath(root))
    monkeypatch.setattr(
        config, "default_config_path", lambda: tmp_path / "config" / "config.toml"
    )
    yield root


@pytest.fixture
def run(monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]) -> Run:
    """The command, and its report."""

    def ran(*args: str) -> dict[str, Any]:
        monkeypatch.setattr(
            sys, "argv", ["bettermemory", "migrate", "v8", "--json", *args]
        )
        capsys.readouterr()
        main()
        report: dict[str, Any] = json.loads(capsys.readouterr().out)
        return report

    return ran


def _wrote(root: Path, folder: Path | None, *scopes: str) -> Memory:
    memory = Memory(
        id=generate_ulid(),
        created=_WHEN,
        updated=_WHEN,
        scopes=list(scopes),
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=f"A note scoped {' and '.join(scopes)}.\n",
        origin=Origin(
            cwd=os.fspath(folder or root.parent),
            repo=None,
            worktree_root=None if folder is None else str(folder),
        ),
    )
    (root / memory_filename(memory)).write_bytes(render_memory(memory))
    return memory


def _homes(store: sqlite3.Connection) -> dict[str, str]:
    return {
        str(memory): str(project)
        for memory, project in store.execute("SELECT record_id, project FROM homes")
    }


def test_a_store_that_is_open_has_the_projects_when_the_command_returns(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    """A daemon gives projects at its start alone, so what a second import
    brought was in no search until the daemon was restarted."""
    work = tmp_path / "work"
    make_repo(work)
    first = _wrote(v8, work, "tools")
    run()
    with Store.open(v8) as served:
        assert set(_homes(served.conn)) == {first.id}
        late = _wrote(v8, work, "tools")
        assert run("--dry-run")["memories"]["imported"] == 1
        assert set(_homes(served.conn)) == {first.id}
        assert run()["memories"]["imported"] == 1
        homes = _homes(served.conn)
        assert homes[late.id] == homes[first.id]


def test_what_version_8_saved_in_a_mirror_of_this_store_has_its_project_at_once(
    v8: Path, tmp_path: Path, run: Run, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Back to 8.x with `export --mirror` and forth again: the mirror is
    this store's own, so no `membership import` follows."""
    work = tmp_path / "work"
    make_repo(work)
    first = _wrote(v8, work, "tools")
    run()
    mirror = tmp_path / "mirror"
    argv = ["bettermemory", "export", "--mirror", str(mirror)]
    monkeypatch.setattr(sys, "argv", argv)
    main()
    late = _wrote(mirror, work, "tools")
    run("--from", str(mirror), "--to", str(v8))
    with Store.open(v8, read_only=True) as store:
        homes = _homes(store.conn)
        assert homes[late.id] == homes[first.id]


def test_an_import_no_session_opens_says_how_to_bring_it_into_the_store(
    v8: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """`--from` alone makes the store in that folder, where the next command
    does not look."""

    def said(*args: str) -> str:
        monkeypatch.setattr(sys, "argv", ["bettermemory", "migrate", "v8", *args])
        main()
        return capsys.readouterr().err

    other = tmp_path / "other"
    other.mkdir()
    late = _wrote(other, tmp_path, "tools")
    assert "no session here opens" not in said("--from", str(other), "--dry-run")
    assert f"run this again with `--to {shlex.quote(str(v8))}`" in said(
        "--from", str(other)
    )
    assert "no session here opens" not in said("--from", str(other), "--to", str(v8))
    assert "no session here opens" not in said("--from", str(v8))
    with Store.open(v8, read_only=True) as store:
        assert store.has_memory(late.id)


def test_a_folder_that_moved_is_named_with_its_project_at_once(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    work = tmp_path / "work"
    make_repo(work)
    memory = _wrote(v8, work, "tools")
    work.rename(tmp_path / "moved")
    [dry] = run("--dry-run")["unfollowed"]
    [real] = run()["unfollowed"]
    assert dry == {"folder": str(work), "memories": 1, "project": None}
    with Store.open(v8, read_only=True) as store:
        assert real == {**dry, "project": _homes(store.conn)[memory.id]}


def test_projects_that_cannot_be_given_now_are_left_to_the_next_session(
    v8: Path,
    tmp_path: Path,
    run: Run,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    make_repo(tmp_path / "work")
    memory = _wrote(v8, tmp_path / "work", "tools")

    def held(*_args: object, **_kwargs: object) -> NoReturn:
        raise sqlite3.OperationalError("database is locked")

    said: list[str] = []
    with monkeypatch.context() as patched:
        patched.setattr("bettermemory.cli._common.run_migration_at_open", held)
        patched.setattr(sys.stderr, "write", said.append)
        report = run()
    assert report["memories"]["imported"] == 1
    assert "imported, but not yet given their projects: database is locked" in "".join(
        said
    )
    with Store.open(v8, read_only=True) as store:
        assert store.has_memory(memory.id) and not _homes(store.conn)
    run()
    with Store.open(v8, read_only=True) as store:
        assert set(_homes(store.conn)) == {memory.id}


def test_a_machine_with_no_id_says_so_and_keeps_the_folders_named(
    v8: Path,
    tmp_path: Path,
    run: Run,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """`run_migration_at_open` gives up on one without an error."""
    _wrote(v8, tmp_path / "gone", "tools")

    def no_id() -> NoReturn:
        raise OSError("no state directory")

    monkeypatch.setattr("bettermemory.location.process_machine", no_id)
    said: list[str] = []
    with monkeypatch.context() as patched:
        patched.setattr(sys.stderr, "write", said.append)
        [folder] = run()["unfollowed"]
    assert "not yet given their projects: no state directory" in "".join(said)
    assert folder == {
        "folder": str(tmp_path / "gone"),
        "memories": 1,
        "project": None,
    }


def test_a_memory_scoped_global_stays_with_its_repository_and_is_counted(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    """In no project it would leave the session brief there, and nothing
    would count what happens to the files it cites."""
    work = tmp_path / "work"
    make_repo(work)
    memories = [_wrote(v8, work, scope) for scope in ("global", "tools")]
    outside = _wrote(v8, None, "global")
    assert run("--dry-run")["scoped_global"] == run()["scoped_global"] == 1
    with Store.open(v8, read_only=True) as store:
        homes = _homes(store.conn)
    assert homes[outside.id] == GLOBAL
    assert homes[memories[0].id] == homes[memories[1].id] != GLOBAL
    assert run()["scoped_global"] == 0


def test_a_damaged_file_is_among_the_found_and_doctor_names_it(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    _wrote(v8, tmp_path, "tools")
    damaged = v8 / memory_filename(_wrote(v8, tmp_path, "tools"))
    damaged.write_bytes(b"---\nid: \xff\xfe")
    (v8 / "README.md").write_text("somebody's page\n")
    counts = run()["memories"]
    unreadable = counts["unparseable"]
    assert unreadable and counts["found"] == counts["imported"] + unreadable
    ctx = doctor._Context(cwd=None, directory=v8)
    doctor.check_store(ctx)
    check = doctor.check_upgrade(ctx)
    assert check.details["left_out"] == [damaged.name]
    assert check.details["waiting"] == [] and check.status == "ok"


def test_the_settings_somebody_chose_that_are_no_longer_used_are_named(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    path = config.default_config_path()
    path.parent.mkdir()
    path.write_text(
        "[behavior]\n"
        "default_max_results = 12\n"  # fixed now, at another value
        'search_mode = "hybrid"\n'  # fixed at what the line says
        "auto_scope = false\n"  # still a setting
        "[proposals]\n"
        "enabled = false\n"
    )
    named = ["[behavior] default_max_results", "[proposals] enabled"]
    assert run("--dry-run")["unused_settings"] == named
    assert run("--from", str(v8))["unused_settings"] == []
    assert run()["unused_settings"] == named
    path.write_text("proposals = 5\n[consolidate]\n")
    assert unused(path) == ["proposals"]
    path.write_bytes(b"\xff")
    assert unused(path) == []


def test_the_report_says_each_in_a_line() -> None:
    report = MigrationReport("s", "t", False)
    quiet = report.render_text()
    for word in ("scoped `global`", "no longer used", "git repository", "journal"):
        assert word not in quiet
    report.episodes["imported"] = 1
    assert "1 episode kept, but no session is shown one" in report.render_text()
    said = replace(
        report, scoped_global=2, unused=["[a] b", "[c] d"], in_git=True
    ).render_text()
    assert "2 scoped `global`: a search in another repository" in said
    assert "2 you set to a value of your own are no longer used" in said
    assert "[a] b, [c] d" in said
    assert (
        f"shares nothing through git, and {STORE_FILENAME} holds every memory" in said
    )


def test_the_journal_an_import_brings_is_where_the_report_says(
    v8: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """No session opens with 8.x's notes for the next one any more, and no
    search finds them."""
    note = generate_ulid()
    folder = v8 / "episodes" / "sess_1"
    folder.mkdir(parents=True)
    (folder / f"{note}.md").write_text(
        f"---\nid: {note}\nsession_id: sess_1\ncreated: 2026-01-02 03:04:05+00:00\n"
        "takeaway: mail is left\n---\n\nHalf.\n"
    )
    assert "`bettermemory episodes list` prints them" in (
        migrate(v8, v8 / STORE_FILENAME).render_text()
    )
    monkeypatch.setattr(sys, "argv", ["bettermemory", "episodes", "list"])
    main()
    assert "mail is left" in capsys.readouterr().out
    assert "episodes list" not in migrate(v8, v8 / STORE_FILENAME).render_text()


def test_a_store_git_would_take_up_is_said(v8: Path) -> None:
    assert migrate(v8, v8 / STORE_FILENAME, dry_run=True).in_git is False
    git(v8, "init", "-q")
    assert migrate(v8, v8 / STORE_FILENAME, dry_run=True).in_git is True
    assert migrate(v8, v8 / STORE_FILENAME).in_git is True
    # The write-ahead log beside it holds memory text as well.
    (v8 / ".gitignore").write_text(f"{STORE_FILENAME}\n")
    assert migrate(v8, v8 / STORE_FILENAME).in_git is True
    (v8 / ".gitignore").write_text(f"{STORE_FILENAME}*\n")
    assert migrate(v8, v8 / STORE_FILENAME).in_git is False
    elsewhere = v8.parent / "not" / "there" / STORE_FILENAME
    assert migrate(v8, elsewhere, dry_run=True).in_git is False


def test_the_figures_hold_what_giving_the_projects_wrote(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    make_repo(tmp_path / "work")
    _wrote(v8, tmp_path / "work", "tools")
    report = run()
    with Store.open(v8, read_only=True) as store:
        rows = store.status()["log_rows"]
    # The row the store's creation writes is no import's.
    assert report["log_rows"] == rows - 1
    assert report["size_bytes"] == (v8 / STORE_FILENAME).stat().st_size


@pytest.mark.parametrize(
    "text", [b"[behavior\n", b"\xff\xfe", b"[storage]\ndirectory = 5\n"]
)
def test_a_config_nobody_can_read_is_one_line(
    v8: Path,
    run: Run,
    text: bytes,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    monkeypatch.delenv("BETTERMEMORY_DIR")
    path = config.default_config_path()
    path.parent.mkdir()
    path.write_bytes(text)
    with pytest.raises(SystemExit) as stopped:
        run()
    said = capsys.readouterr().err
    assert stopped.value.code == 1 and said.count("\n") == 1
    assert str(path) in said and "cannot be read" in said


def test_a_folder_in_the_stores_place_is_called_one(
    v8: Path, run: Run, capsys: pytest.CaptureFixture[str]
) -> None:
    (v8 / STORE_FILENAME).mkdir()
    with pytest.raises(SystemExit) as stopped:
        run()
    said = capsys.readouterr().err
    assert stopped.value.code == 1 and "is a folder" in said and "move it" in said


def test_a_strange_name_beside_the_files_cannot_break_the_report(v8: Path) -> None:
    report = replace(
        MigrationReport("s", "t", False), unknown=["a\nb \x1b[2J", "caf\udce9.txt"]
    )
    text = report.render_text()
    text.encode("utf-8")
    assert "\x1b" not in text and "a\nb" not in text


def test_a_mirror_of_another_store_waits_for_its_projects(
    v8: Path, tmp_path: Path, run: Run
) -> None:
    """`membership import` gives them, and only to records that have none."""
    make_repo(tmp_path / "work")
    memory = _wrote(v8, tmp_path / "work", "tools")
    (v8 / MIRROR_MARKER).write_text("{}")
    target = tmp_path / "other" / STORE_FILENAME
    run("--from", str(v8), "--to", str(target))
    with Store.open(target, read_only=True) as store:
        assert store.has_memory(memory.id) and not _homes(store.conn)


def test_doctor_names_imported_memories_that_have_no_project(
    v8: Path, tmp_path: Path, run: Run, monkeypatch: pytest.MonkeyPatch
) -> None:
    def fails(*_args: object, **_kwargs: object) -> NoReturn:
        raise sqlite3.OperationalError("database or disk is full")

    def check() -> doctor.Check:
        ctx = doctor._Context(cwd=None, directory=v8)
        doctor.check_store(ctx)
        return doctor.check_upgrade(ctx)

    make_repo(tmp_path / "work")
    _wrote(v8, tmp_path / "work", "tools")
    run()
    assert check().status == "ok"
    _wrote(v8, tmp_path / "work", "tools")
    with monkeypatch.context() as patched:
        patched.setattr("bettermemory.membership_migrate.ensure_migrated", fails)
        run()
    found = check()
    assert found.status == "warn" and found.details["unhomed"] == 1
    assert "1 imported memory has no project" in found.summary
    run()
    assert check().status == "ok"
