"""`migrate v8` stopped partway: killed, out of disk, or left half done by an
earlier build.

What has to hold wherever the stop lands: the 8.x files are the bytes they
were; version 9 never serves the store's name as an empty store while they
wait; and running the migration again, with nothing removed by hand, ends in
the store an undisturbed run makes.

A stop is made real in a child process. An audit hook counts what Python asks
of the system (every open, rename, delete, folder made) and a trace callback
every statement SQLite runs on each connection, and the child ends itself with
``os._exit`` at the count it was given: no ``finally``, no ``close``, no
rollback of Python's runs, as for a kill. The points swept are spread over the
whole run, with every one of the last ones, where the store gets its name.
"""

from __future__ import annotations

import json
import os
import shutil
import sqlite3
import subprocess
import sys
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from typing import NoReturn

import pytest

from bettermemory import migrate_v8, migrate_v8_staging, restore_lock
from bettermemory.log import MIGRATE_V8, KeyRing
from bettermemory.migrate_v8 import migrate
from bettermemory.migrate_v8_staging import MigrationRunningError, staging_dir
from bettermemory.mirror_format import EPISODES_DIR
from bettermemory.store import STORE_FILENAME, Store, UnmigratedV8DirectoryError
from bettermemory.store_unfinished import half_made

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "v8" / "store"

_CHILD = """
import os, sqlite3, sys
root, keys, stop = sys.argv[1], sys.argv[2], int(sys.argv[3])
seen = [0]
def step(*_):
    seen[0] += 1
    if seen[0] == stop:
        os._exit(17)
COUNTED = {"open", "os.rename", "os.remove", "os.mkdir", "os.rmdir", "os.link"}
armed = [False]
def hook(event, _args):
    if armed[0] and event in COUNTED:
        step()
real = sqlite3.connect
def connect(*args, **kwargs):
    conn = real(*args, **kwargs)
    conn.set_trace_callback(step)
    return conn
from bettermemory.migrate_v8 import migrate
sqlite3.connect = connect
sys.addaudithook(hook)
armed[0] = True
migrate(root, os.path.join(root, "memory.sqlite"), keys_dir=keys)
armed[0] = False
print(seen[0])
"""


def _cli(argv: list[str], monkeypatch: pytest.MonkeyPatch) -> object:
    from bettermemory.cli import main

    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    with pytest.raises(SystemExit) as ended:
        main()
    return ended.value.code


def _child(root: Path, keys: Path, stop: int) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-c", _CHILD, str(root), str(keys), str(stop)],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )


@pytest.fixture
def v8(tmp_path: Path) -> Path:
    return _copy(tmp_path / "v8")


def _copy(root: Path) -> Path:
    shutil.copytree(FIXTURE, root, symlinks=True)
    return root


def _bytes(root: Path) -> dict[str, bytes]:
    """Every 8.x file's bytes: all but the store's own files."""
    return {
        path.relative_to(root).as_posix(): path.read_bytes()
        for path in sorted(root.rglob("*"))
        if path.is_file() and not path.relative_to(root).parts[0].startswith("memory.")
    }


def _holds(root: Path, keys: Path) -> dict[str, list[str]]:
    """The records of the store at `root`, whose log must verify."""
    with Store.open(root / STORE_FILENAME, keys_dir=keys) as store:
        assert store.log_verify()["status"] == "ok"
        return {
            table: sorted(
                str(r[0]) for r in store.conn.execute(f"SELECT id FROM {table}")
            )
            for table in ("memories", "tombstones", "episodes")
        } | {
            "events": sorted(
                str(r[0])
                for r in store.conn.execute(
                    "SELECT payload FROM log WHERE payload LIKE '%imported_from%' "
                    "AND kind != 'migrate_v8'"
                )
            )
        }


def _serves_or_refuses(root: Path, keys: Path, whole: dict[str, list[str]]) -> None:
    """What version 9 makes of the directory after the stop: the refusal that
    names the migration, or the whole store."""
    try:
        Store.open_or_create(root / STORE_FILENAME, keys_dir=keys).close()
    except UnmigratedV8DirectoryError as exc:
        assert "migrate v8" in str(exc)
    else:
        assert _holds(root, keys) == whole


def _finishes(root: Path, keys: Path, before: dict[str, bytes]) -> dict[str, list[str]]:
    migrate(root, root / STORE_FILENAME, keys_dir=keys)
    assert _bytes(root) == before
    assert not staging_dir(root / STORE_FILENAME).exists()
    # A kill inside the rename leaves the restore lock's file, which is no
    # restore's marker while it is empty.
    left = {
        p.name
        for p in root.iterdir()
        if p.name.startswith("memory.")
        and not (p.name.endswith(".restore-lock") and p.stat().st_size == 0)
    }
    assert left == {STORE_FILENAME}
    return _holds(root, keys)


def _points(steps: int) -> list[int]:
    spread = {1 + (steps - 1) * i // 15 for i in range(16)}
    return sorted(spread | set(range(max(1, steps - 16), steps + 1)))


def test_a_run_killed_at_any_step_is_finished_by_the_next(tmp_path: Path) -> None:
    whole_root = _copy(tmp_path / "whole")
    before = _bytes(whole_root)
    done = _child(whole_root, tmp_path / "whole-keys", 0)
    assert done.returncode == 0, done.stderr
    whole = _holds(whole_root, tmp_path / "whole-keys")
    assert all(whole.values())

    def stopped_at(stop: int) -> None:
        root, keys = _copy(tmp_path / f"r{stop}"), tmp_path / f"k{stop}"
        killed = _child(root, keys, stop)
        assert killed.returncode == 17, killed.stderr
        assert _bytes(root) == before
        _serves_or_refuses(root, keys, whole)
        assert _finishes(root, keys, before) == whole

    points = _points(int(done.stdout))
    with ThreadPoolExecutor(4) as pool:
        for stop, ended in [(p, pool.submit(stopped_at, p)) for p in points]:
            try:
                ended.result()
            except BaseException as exc:
                raise AssertionError(f"stopped at step {stop}: {exc}") from exc


@pytest.mark.skipif(sys.platform == "win32", reason="RLIMIT_FSIZE is POSIX")
@pytest.mark.parametrize("kib", [0, 4, 60, 150, 300])
def test_a_run_out_of_room_is_finished_by_the_next(
    v8: Path, tmp_path: Path, kib: int
) -> None:
    """A file-size limit stands in for the full disk."""
    before, keys = _bytes(v8), tmp_path / "keys"
    limit = (
        "import resource, signal; signal.signal(signal.SIGXFSZ, signal.SIG_IGN); "
        f"resource.setrlimit(resource.RLIMIT_FSIZE, ({kib * 1024}, {kib * 1024}))\n"
    )
    stopped = subprocess.run(
        [sys.executable, "-B", "-c", limit + _CHILD, str(v8), str(keys), "0"],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert stopped.returncode == 1, stopped.stdout
    assert not (v8 / STORE_FILENAME).exists()
    with pytest.raises(UnmigratedV8DirectoryError):
        Store.open_or_create(v8 / STORE_FILENAME, keys_dir=keys)
    assert _finishes(v8, keys, before)["memories"]


def test_a_keys_directory_that_fails_leaves_no_store(
    v8: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    before = _bytes(v8)

    def refuse(*_args: object, **_kwargs: object) -> None:
        raise OSError(28, "No space left on device")

    with monkeypatch.context() as patched:
        patched.setattr(KeyRing, "create_key", refuse)
        with pytest.raises(OSError, match="No space"):
            migrate(v8, v8 / STORE_FILENAME, keys_dir=tmp_path / "keys")
    assert sorted(p.name for p in v8.iterdir() if p.name.startswith("memory.")) == []
    assert _finishes(v8, tmp_path / "keys", before)["memories"]


# ---------------------------------------------------------------------------
# What an earlier build left at the store's name
# ---------------------------------------------------------------------------


def _half_made(path: Path, keys: Path) -> None:
    """A creation stopped before its first commit: the tables, no row."""
    scratch = path.parent.with_name("scratch") / STORE_FILENAME
    Store.create(scratch, keys_dir=keys).close()
    source = sqlite3.connect(scratch)
    try:
        tables = [
            str(r[0])
            for r in source.execute(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name IN "
                "('meta', 'log', 'memories', 'tombstones', 'episodes')"
            )
        ]
    finally:
        source.close()
    shutil.rmtree(scratch.parent)
    made = sqlite3.connect(path)
    for statement in tables:
        made.execute(statement)
    made.close()


def _no_rows_at_all(path: Path, _keys: Path) -> None:
    sqlite3.connect(path).close()
    path.touch()


def _never_filled(path: Path, keys: Path) -> None:
    Store.create(path, keys_dir=keys).close()


@pytest.fixture(params=[_half_made, _no_rows_at_all, _never_filled])
def left_behind(
    request: pytest.FixtureRequest,
    v8: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[Path]:
    keys = tmp_path / "keys"
    monkeypatch.setenv("BETTERMEMORY_KEYS_DIR", str(keys))
    monkeypatch.setenv("BETTERMEMORY_DIR", str(v8))
    request.param(v8 / STORE_FILENAME, keys)
    yield v8


def test_a_store_an_earlier_build_left_unfinished_is_refused_and_finished(
    left_behind: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    before = _bytes(left_behind)
    with pytest.raises(UnmigratedV8DirectoryError, match="its import did not finish"):
        Store.open_or_create(left_behind / STORE_FILENAME)
    assert _cli(["serve"], monkeypatch) == 1
    said = capsys.readouterr()
    assert said.out == "" and said.err.count("\n") == 1
    assert "run `bettermemory migrate v8` to bring it in" in said.err
    assert _cli(["doctor", "--json"], monkeypatch) == 1
    checks = {c["id"]: c for c in json.loads(capsys.readouterr().out)["checks"]}
    assert checks["store"]["status"] == "fail"
    assert "nobody ran the import, or it did not finish" in checks["store"]["summary"]
    assert "migrate v8" in checks["store"]["remedy"]
    assert _finishes(left_behind, tmp_path / "keys", before)["memories"]


def test_an_8x_file_is_known_by_its_name_when_nothing_in_it_can_be_read(
    tmp_path: Path,
) -> None:
    """8.x spells the id in a file's name in lower case."""
    root = tmp_path / "v8"
    root.mkdir()
    Store.create(root / STORE_FILENAME).close()
    (root / "2026-01-01-odd-01m3dkqk58cthcc16kv6s5w7ag.md").write_bytes(b"\xff\xfe")
    with pytest.raises(UnmigratedV8DirectoryError, match="its import did not finish"):
        Store.open_or_create(root / STORE_FILENAME)


def test_an_empty_store_that_took_its_import_is_served(tmp_path: Path) -> None:
    """8.x files the migration read and brought nothing from, such as a damaged
    one alone, are not waiting: the store is empty because they are."""
    root = tmp_path / "v8"
    root.mkdir()
    (root / f"2026-01-01-odd-{'0' * 26}.md").write_text("no frontmatter\n")
    report = migrate(root, root / STORE_FILENAME)
    assert [s.kind for s in report.skipped] == ["memory"]
    with Store.open_or_create(root / STORE_FILENAME) as store:
        assert store.count_memories() == 0
        kinds = [str(r[0]) for r in store.conn.execute("SELECT kind FROM log")]
    assert kinds.count(MIGRATE_V8) == 1


def test_a_file_that_is_no_store_is_not_taken_for_a_half_made_one(v8: Path) -> None:
    """What a file is that SQLite cannot read, or that holds a row or another
    program's tables, is not known: the migration replaces none of them."""
    path = v8 / STORE_FILENAME
    path.write_bytes(b"not a database, but somebody's\n" * 40)
    assert not half_made(path)
    with pytest.raises((ValueError, sqlite3.DatabaseError)):
        migrate(v8, path)
    assert path.read_bytes().startswith(b"not a database")
    path.unlink()
    other = sqlite3.connect(path)
    other.execute("CREATE TABLE recipes (name TEXT)")
    other.commit()
    other.close()
    assert not half_made(path)


# ---------------------------------------------------------------------------
# The rename
# ---------------------------------------------------------------------------


def test_the_log_of_a_store_that_is_gone_is_not_replayed_into_the_new_one(
    v8: Path, tmp_path: Path
) -> None:
    """``memory.sqlite-wal`` left where ``memory.sqlite`` was deleted by hand."""
    before, path = _bytes(v8), v8 / STORE_FILENAME
    old = Store.create(path, keys_dir=tmp_path / "old-keys")
    wal = path.with_name(path.name + "-wal")
    old.conn.execute("CREATE TABLE IF NOT EXISTS leftover (x)")
    kept = wal.read_bytes()
    old.close()
    path.unlink()
    wal.write_bytes(kept)
    assert _finishes(v8, tmp_path / "keys", before)["memories"]


def test_a_store_that_appears_during_the_run_is_left_as_it_is(
    v8: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    real = migrate_v8._run

    def run(*args: object, **kwargs: object) -> None:
        real(*args, **kwargs)  # type: ignore[arg-type]
        Store.create(path, keys_dir=keys).close()

    monkeypatch.setattr(migrate_v8, "_run", run)
    with pytest.raises(FileExistsError, match="run the migration again"):
        migrate(v8, path, keys_dir=keys)
    monkeypatch.undo()
    with Store.open(path, keys_dir=keys) as store:
        assert store.count_memories() == 0
    assert _finishes(v8, keys, _bytes(v8))["memories"]


def test_two_runs_at_once_end_with_one_store(v8: Path, tmp_path: Path) -> None:
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    folder = staging_dir(path)
    folder.mkdir()
    held = restore_lock.acquire(folder / STORE_FILENAME, wait=0)
    assert held is not None
    with pytest.raises(MigrationRunningError, match="wait until it has finished"):
        migrate(v8, path, keys_dir=keys)
    held.release(clear=True)
    before = _bytes(v8)
    with ThreadPoolExecutor(2) as pool:
        runs = [pool.submit(_child, v8, keys, 0) for _ in range(2)]
        ended = [run.result() for run in runs]
    assert any(run.returncode == 0 for run in ended), [r.stderr for r in ended]
    for run in ended:
        assert run.returncode == 0 or "MigrationRunningError" in run.stderr
    _finishes(v8, keys, before)


def test_a_run_that_waited_out_another_says_so(
    v8: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The other run takes its folder away between two of this one's steps,
    every time it looks, past the wait."""

    def vanished(*_args: object, **_kwargs: object) -> None:
        raise FileNotFoundError("memory.sqlite.restore-lock")

    monkeypatch.setattr(migrate_v8_staging, "_LOCK_WAIT_SECONDS", 0.05)
    monkeypatch.setattr(restore_lock, "acquire", vanished)
    with pytest.raises(MigrationRunningError, match="wait until"):
        migrate(v8, v8 / STORE_FILENAME)


def test_a_folder_that_goes_while_it_is_made_is_made_again(
    v8: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`Path.mkdir` finds the other run's folder there and then no folder, and
    says "File exists" of nothing."""
    store = v8 / STORE_FILENAME
    made = Path.mkdir
    turns: list[Path] = []

    def mkdir(self: Path, *args: object, **kwargs: object) -> None:
        if self == staging_dir(store) and not turns:
            turns.append(self)
            raise FileExistsError(17, "File exists", str(self))
        made(self, *args, **kwargs)  # type: ignore[arg-type]

    monkeypatch.setattr(Path, "mkdir", mkdir)
    assert migrate(v8, store, keys_dir=tmp_path / "keys").memories["imported"]
    assert turns


def test_a_file_where_the_folder_goes_is_said_at_once(v8: Path, tmp_path: Path) -> None:
    store = v8 / STORE_FILENAME
    staging_dir(store).write_bytes(b"")
    with pytest.raises(FileExistsError):
        migrate(v8, store, keys_dir=tmp_path / "keys")


@pytest.mark.parametrize("dry_run", [True, False])
@pytest.mark.parametrize("target", ["page.txt", "page.txt/a/b.sqlite", "dead"])
def test_a_target_in_a_file_is_refused_by_a_dry_run_too(
    v8: Path, tmp_path: Path, dry_run: bool, target: str
) -> None:
    page = tmp_path / "page.txt"
    page.write_bytes(b"mine")
    if target == "dead":
        if sys.platform == "win32":
            pytest.skip("links need a privilege there")
        (tmp_path / "dead").symlink_to(tmp_path / "nowhere")
    with pytest.raises(NotADirectoryError, match="is no folder"):
        migrate(v8, tmp_path / target, keys_dir=tmp_path / "keys", dry_run=dry_run)
    assert page.read_bytes() == b"mine"


def test_two_runs_into_a_store_already_there_import_once(
    v8: Path, tmp_path: Path
) -> None:
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    Store.create(path, keys_dir=keys).close()
    with ThreadPoolExecutor(2) as pool:
        runs = [pool.submit(_child, v8, keys, 0) for _ in range(2)]
        ended = [run.result() for run in runs]
    assert [run.returncode for run in ended] == [0, 0], [r.stderr for r in ended]
    with Store.open(path, keys_dir=keys) as store:
        kinds = [str(r[0]) for r in store.conn.execute("SELECT kind FROM log")]
        assert kinds.count(MIGRATE_V8) == 1
        assert kinds.count("memory_put") == store.count_memories()


def test_what_a_session_writes_during_a_run_is_not_written_over(
    v8: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Another run and an edit land after this one has read the files: it
    reads the store under its own transaction, so it finds them."""
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    Store.create(path, keys_dir=keys).close()
    real = migrate_v8.inventory

    def inventory(root: Path) -> migrate_v8.Inventory:
        found = real(root)
        monkeypatch.undo()
        migrate(v8, path, keys_dir=keys)
        with Store.open(path, keys_dir=keys) as store:
            for memory in store.load_all():
                store.update(memory.model_copy(update={"body": "Edited here."}))
        return found

    monkeypatch.setattr(migrate_v8, "inventory", inventory)
    report = migrate(v8, path, keys_dir=keys)
    assert report.memories["imported"] == 0
    with Store.open(path, keys_dir=keys) as store:
        assert {m.body.strip() for m in store.load_all()} == {"Edited here."}


def test_an_import_from_elsewhere_does_not_stand_for_the_files_beside_it(
    v8: Path, tmp_path: Path
) -> None:
    other = tmp_path / "other"
    other.mkdir()
    (other / ".events.jsonl").write_text("")
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    migrate(other, path, keys_dir=keys)
    with pytest.raises(UnmigratedV8DirectoryError):
        Store.open_or_create(path, keys_dir=keys)
    assert _finishes(v8, keys, _bytes(v8))["memories"]
    Store.open_or_create(path, keys_dir=keys).close()


def test_a_memory_file_under_another_name_is_waiting_too(
    v8: Path, tmp_path: Path
) -> None:
    root = tmp_path / "renamed"
    root.mkdir()
    shutil.copy(next(v8.glob("*.md")), root / "deploys.md")
    (root / ".events.jsonl").write_text("")
    Store.create(root / STORE_FILENAME, keys_dir=tmp_path / "keys").close()
    with pytest.raises(UnmigratedV8DirectoryError):
        Store.open_or_create(root / STORE_FILENAME, keys_dir=tmp_path / "keys")


@pytest.mark.parametrize(
    ("name", "text"),
    [
        ("README.md", "---\nid: readme\n---\nMine.\n"),
        ("notes.md", f"---\ntitle: x\n---\nid: {'A' * 26}\n"),
        (f"{EPISODES_DIR}/s/x.md", f"---\nid: {'A' * 26}\n---\n"),
    ],
)
@pytest.mark.parametrize("log", [False, True])
def test_a_page_of_someone_elses_keeps_no_session_from_starting(
    tmp_path: Path, name: str, text: str, log: bool
) -> None:
    """A first session makes the store, writes nothing, and the next one opens
    it; beside an 8.x event log only a journal entry is waiting."""
    path = tmp_path / "store" / STORE_FILENAME
    (path.parent / name).parent.mkdir(parents=True)
    (path.parent / name).write_text(text, encoding="utf-8")
    if log:
        (path.parent / ".events.jsonl").write_text("")
        Store.create(path, keys_dir=tmp_path / "keys").close()
        if name.startswith(EPISODES_DIR):
            with pytest.raises(UnmigratedV8DirectoryError):
                Store.open_or_create(path, keys_dir=tmp_path / "keys")
            return
    for _session in range(2):
        Store.open_or_create(path, keys_dir=tmp_path / "keys").close()


def test_a_run_with_nothing_new_keeps_no_session_waiting(
    v8: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    migrate(v8, path, keys_dir=keys)

    def batch(_store: Store) -> NoReturn:
        raise AssertionError("the store's write lock was taken")

    monkeypatch.setattr(Store, "batch", batch)
    assert not migrate(v8, path, keys_dir=keys).log_rows


def test_a_target_that_names_a_folder_can_be_run_again(
    v8: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    from bettermemory.cli import main

    monkeypatch.setenv("BETTERMEMORY_KEYS_DIR", str(tmp_path / "keys"))
    target = tmp_path / "new.sqlite"
    argv = ["migrate", "v8", "--from", str(v8), "--to", str(target), "--json"]
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    main()
    assert json.loads(capsys.readouterr().out)["memories"]["imported"]
    main()
    again = json.loads(capsys.readouterr().out)
    assert again["memories"]["imported"] == 0
    assert again["store"] == str(target / STORE_FILENAME)


@pytest.mark.skipif(sys.platform == "win32", reason="links need a privilege there")
def test_a_link_in_the_way_is_named_and_not_followed(v8: Path, tmp_path: Path) -> None:
    path, elsewhere = v8 / STORE_FILENAME, tmp_path / "elsewhere"
    elsewhere.mkdir()
    (elsewhere / STORE_FILENAME).write_text("somebody's")
    staging_dir(path).symlink_to(elsewhere)
    with pytest.raises(ValueError, match="symbolic link"):
        migrate(v8, path)
    assert (elsewhere / STORE_FILENAME).read_text() == "somebody's"
    staging_dir(path).unlink()
    path.symlink_to(tmp_path / "gone.sqlite")
    with pytest.raises(ValueError, match="move it aside"):
        migrate(v8, path)
    assert os.path.lexists(path)


def test_the_new_store_is_bound_to_its_name_and_leaves_no_other_key(
    v8: Path, tmp_path: Path
) -> None:
    path, keys = v8 / STORE_FILENAME, tmp_path / "keys"
    migrate(v8, path, keys_dir=keys)
    with Store.open(path, keys_dir=keys, read_only=True) as store:
        assert store.keyring.read_binding() == path.resolve()
        ring = store.store_id
    assert {p.name.split(".")[0] for p in keys.iterdir() if p.is_file()} == {ring}
