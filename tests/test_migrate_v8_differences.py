"""`migrate v8` over 8.x files that disagree with each other or with the store
an earlier run filled: damaged and half-removed records, one id in two files,
and what a version 8 session changed after the upgrade.

What has to hold: one bad file costs only itself and is named; the dry run says
what the run does; a record 8.x changed after its import is reported as
changed, never as already present, and neither copy is written over; and the
8.x files keep their bytes.
"""

from __future__ import annotations

import json
import os
import shutil
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import migrate_v8
from bettermemory.migrate_v8 import MigrationReport, migrate
from bettermemory.migrate_v8_compare import (
    ANSWERED,
    CHECKED,
    CONFLICT,
    EDITED,
    GONE,
    REMOVED,
    REMOVED_AGAIN,
    RESTORED,
)
from bettermemory.mirror import render_memory, render_tombstone
from bettermemory.mirror_format import (
    EPISODES_DIR,
    TOMBSTONE_DIR,
    memory_filename,
    tombstone_filename,
)
from bettermemory.models import (
    LinkType,
    Memory,
    MemoryLink,
    TombstonedMemory,
    generate_ulid,
)
from bettermemory.origin import Origin
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.v8 import parse_memory_file

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "v8"
MANIFEST: dict[str, Any] = json.loads(
    (FIXTURE / "manifest.json").read_text(encoding="utf-8")
)
PLAIN = MANIFEST["memories"]["plain"]
VERIFIED = MANIFEST["memories"]["verified"]
FULL = MANIFEST["memories"]["full"]
DEAD = MANIFEST["tombstones"]["tombstoned"]


@pytest.fixture
def v8(tmp_path: Path) -> Path:
    root = tmp_path / "v8"
    shutil.copytree(FIXTURE / "store", root, symlinks=True)
    return root


def _bytes(root: Path) -> dict[str, bytes]:
    return {
        path.relative_to(root).as_posix(): path.read_bytes()
        for path in sorted(root.rglob("*"))
        if path.is_file() and not path.name.startswith("memory.sqlite")
    }


def _dry_and_real(root: Path) -> MigrationReport:
    """The run's report, after a dry run that said the same and an 8.x tree
    neither of them wrote to."""
    before = _bytes(root)
    store = root / STORE_FILENAME
    dry = migrate(root, store, dry_run=True)
    real = migrate(root, store)
    assert _bytes(root) == before
    told, did = dry.to_dict(), real.to_dict()
    for only in ("dry_run", "store", "log_rows", "size_bytes", "seconds"):
        told.pop(only), did.pop(only)
    assert told == did
    return real


def _ids(root: Path) -> dict[str, set[str]]:
    with Store.open(root / STORE_FILENAME) as store:
        assert store.log_verify()["status"] == "ok"
        return {
            table: {str(r[0]) for r in store.conn.execute(f"SELECT id FROM {table}")}
            for table in ("memories", "tombstones", "episodes")
        }


def _body(root: Path, memory_id: str) -> str:
    with Store.open(root / STORE_FILENAME) as store:
        return store.get_memory(memory_id).body


def _written(path: Path, at: datetime) -> None:
    """Give a file the write time `at`."""
    os.utime(path, (at.timestamp(), at.timestamp()))


def _remove_in_v8(root: Path, record: dict[str, str], *, stopped: bool = False) -> Path:
    """What 8.x does to remove a memory: the tombstone first, then the active
    file; `stopped` between the two leaves both."""
    active = root / record["filename"]
    memory = parse_memory_file(active)
    dead = TombstonedMemory(
        **{
            name: value
            for name, value in memory.model_dump().items()
            if name in TombstonedMemory.model_fields
        },
        removed=memory.updated + timedelta(days=1),
        removed_reason="no longer true",
    )
    tombstone = root / TOMBSTONE_DIR / tombstone_filename(active.name, memory.id)
    tombstone.write_bytes(render_tombstone(dead, links=memory.links))
    _written(active, memory.updated)
    if not stopped:
        active.unlink()
    return tombstone


def _edit_in_v8(root: Path, record: dict[str, str], **fields: Any) -> Path:
    path = root / record["filename"]
    memory = parse_memory_file(path)
    changed = memory.model_copy(
        update={"updated": memory.updated + timedelta(days=2), **fields}
    )
    path.write_bytes(render_memory(changed))
    return path


def _edit_here(store: Store, body: str) -> None:
    store.update(store.get_memory(PLAIN["id"]).model_copy(update={"body": body}))


# ---------------------------------------------------------------------------
# Damaged and half-removed records
# ---------------------------------------------------------------------------


def test_a_memory_8x_was_stopped_removing_is_removed_and_named(v8: Path) -> None:
    whole = _ids_after_plain_run(v8)
    tombstone = _remove_in_v8(v8, PLAIN, stopped=True)
    report = _dry_and_real(v8)
    [settled] = report.settled
    assert (settled.id, settled.state) == (PLAIN["id"], REMOVED)
    assert settled.kept == f"{TOMBSTONE_DIR}/{tombstone.name}"
    assert settled.file == PLAIN["filename"]
    now = _ids(v8)
    assert now["memories"] == whole["memories"] - {PLAIN["id"]}
    assert now["tombstones"] == whole["tombstones"] | {PLAIN["id"]}
    assert now["episodes"] == whole["episodes"]
    assert PLAIN["id"] in report.render_text()


def test_a_memory_8x_was_stopped_restoring_is_active_and_named(v8: Path) -> None:
    """A restore writes the active file and then deletes the tombstone, so
    the active one is the later; 8.x shows it, and so does version 9."""
    whole = _ids_after_plain_run(v8)
    tombstone = _remove_in_v8(v8, PLAIN, stopped=True)
    _written(v8 / PLAIN["filename"], datetime.now(timezone.utc))
    [settled] = _dry_and_real(v8).settled
    assert (settled.id, settled.state) == (PLAIN["id"], "active")
    assert settled.file == f"{TOMBSTONE_DIR}/{tombstone.name}"
    assert _ids(v8) == whole


def test_a_copy_that_kept_no_file_times_keeps_the_memory_active(v8: Path) -> None:
    whole = _ids_after_plain_run(v8)
    """The active files copied first and the tombstones after, as some do."""
    _remove_in_v8(v8, PLAIN, stopped=True)
    copied = datetime.now(timezone.utc)
    for path in v8.glob("*.md"):
        _written(path, copied)
    for path in (v8 / TOMBSTONE_DIR).glob("*.md"):
        _written(path, copied + timedelta(seconds=5))
    [settled] = _dry_and_real(v8).settled
    assert settled.state == "active"
    assert _ids(v8) == whole


def _ids_after_plain_run(v8: Path) -> dict[str, set[str]]:
    """What the untouched fixture holds, from a copy."""
    root = v8.with_name("untouched")
    shutil.copytree(v8, root, symlinks=True)
    migrate(root, root / STORE_FILENAME)
    return _ids(root)


def test_one_id_in_two_files_takes_the_one_updated_last(v8: Path) -> None:
    old = v8 / PLAIN["filename"]
    memory = parse_memory_file(old)
    newer = memory.model_copy(
        update={"body": "The newer words.", "updated": memory.updated + timedelta(1)}
    )
    copy = old.with_name("2026-01-01-a-copy-" + memory.id.lower() + ".md")
    copy.write_bytes(render_memory(newer))
    report = _dry_and_real(v8)
    [settled] = report.settled
    assert (settled.file, settled.kept) == (old.name, copy.name)
    assert _body(v8, memory.id).strip() == "The newer words."


def _odd_files(root: Path) -> dict[str, str]:
    """Files no store can hold, each with the kind the report names it by."""
    memory = parse_memory_file(root / PLAIN["filename"])

    def like(memory_id: str, **fields: Any) -> tuple[str, str]:
        other = memory.model_copy(update={"id": memory_id, **fields})
        return memory_filename(other), render_memory(other).decode("utf-8")

    files: dict[str, str] = {}
    # A lone surrogate, which YAML spells and no database text holds.
    name, text = like("01M3DKQK58CTHCC16KV6S5W7AA")
    text = text.replace("source: ", 'source: "x\\\\ud800y" # ', 1).replace("\\\\", "\\")
    files[name] = text
    # A count past SQLite's integers.
    name, text = like("01M3DKQK58CTHCC16KV6S5W7AB", corroborations=3)
    assert "corroborations: 3" in text
    files[name] = text.replace("corroborations: 3", "corroborations: " + "9" * 31)
    # No frontmatter, and one cut short.
    files["2026-01-01-empty-01m3dkqk58cthcc16kv6s5w7ac.md"] = ""
    files["2026-01-01-cut-01m3dkqk58cthcc16kv6s5w7ad.md"] = "---\nid: 01M3DK"
    for file, text in files.items():
        (root / file).write_text(text, encoding="utf-8")
    kinds = dict.fromkeys(files, "memory")
    tomb = f"{TOMBSTONE_DIR}/2026-01-01-x.01M3DKQK58CTHCC16KV6S5W7AF.tombstone.md"
    (root / tomb).write_text("---\nid: [\n---\n")
    kinds[tomb] = "tombstone"
    folder = root / EPISODES_DIR / "not a session"
    folder.mkdir()
    (folder / "01M3DKQTZ8T42SSJJ2Y2SGB6RE.md").write_text("---\n---\n")
    kinds[f"{EPISODES_DIR}/not a session"] = "episode"
    bad = f"{EPISODES_DIR}/sess_a/01M3DKQTZ8T42SSJJ2Y2SGB6RF.md"
    (root / bad).write_text("no frontmatter")
    kinds[bad] = "episode"
    return kinds


def test_what_no_store_can_hold_is_left_out_alone_and_named(v8: Path) -> None:
    whole = _ids_after_plain_run(v8)
    odd = _odd_files(v8)
    report = _dry_and_real(v8)
    assert {s.file: s.kind for s in report.skipped} == odd
    assert all(s.why and "\n" not in s.why for s in report.skipped)
    assert _ids(v8) == whole
    text = report.render_text()
    assert f"skipped     {len(odd)} not imported" in text
    assert all(file in text for file in odd)
    # A later run names them again and brings in nothing.
    again = migrate(v8, v8 / STORE_FILENAME)
    assert {s.file for s in again.skipped} == set(odd)
    assert _ids(v8) == whole


@pytest.mark.skipif(
    sys.platform == "win32" or not hasattr(os, "geteuid") or os.geteuid() == 0,
    reason="root and Windows read a file whose mode forbids it",
)
def test_a_file_that_cannot_be_read_is_named(v8: Path) -> None:
    path = v8 / PLAIN["filename"]
    path.chmod(0)
    try:
        report = migrate(v8, v8 / STORE_FILENAME)
    finally:
        path.chmod(0o600)
    assert [s.file for s in report.skipped] == [path.name]


def test_a_disk_that_fails_is_no_damaged_record(
    v8: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Only what a record itself is wrong with is passed over: an error of the
    disk ends the run and leaves no store."""

    def fail(*_args: object, **_kwargs: object) -> None:
        raise OSError(5, "Input/output error")

    monkeypatch.setattr(Store, "put_tombstone", fail)
    with pytest.raises(OSError, match="Input/output"):
        migrate(v8, v8 / STORE_FILENAME)
    assert not (v8 / STORE_FILENAME).exists()


@pytest.mark.parametrize("name", [".conflicts.jsonl", ".ingest-watermark.json"])
@pytest.mark.parametrize(
    "damage",
    [b"\n\xff\xfe{", b'\n{"id": ' + b"9" * 5000 + b"}", b"\n" + b"[" * 200_000],
    # pytest puts a test's id in the environment, which Windows bounds.
    ids=["bytes", "number", "nesting"],
)
def test_a_damaged_sidecar_is_named_and_the_rest_comes_over(
    v8: Path, name: str, damage: bytes
) -> None:
    whole = _ids_after_plain_run(v8)
    with (v8 / name).open("ab") as handle:
        handle.write(damage)
    for other in (".quarantine.json", ".pending_writes.jsonl", ".events.jsonl"):
        with (v8 / other).open("ab") as handle:
            handle.write(damage + b"\n")
    report = _dry_and_real(v8)
    assert [s.file for s in report.skipped] == [name, ".events.jsonl"]
    assert _ids(v8) == whole


def test_a_file_where_the_journal_should_be_is_named(v8: Path) -> None:
    whole = _ids_after_plain_run(v8)
    shutil.rmtree(v8 / EPISODES_DIR)
    (v8 / EPISODES_DIR).write_text("not a folder")
    report = _dry_and_real(v8)
    assert [(s.kind, s.file) for s in report.skipped] == [("episode", EPISODES_DIR)]
    assert _ids(v8)["memories"] == whole["memories"]


def test_a_dry_run_reads_what_a_source_became_from_the_store(v8: Path) -> None:
    """A source ingested since names memories the store already holds, one
    active and one removed."""
    migrate(v8, v8 / STORE_FILENAME)
    path = v8 / ".ingest-watermark.json"
    watermark = json.loads(path.read_text(encoding="utf-8"))
    for record in (PLAIN, DEAD):
        entry = {"content_hash": "sha256:1", "memory_id": record["id"]}
        watermark["sources"][f"/w/{record['id']}"] = entry
    path.write_text(json.dumps(watermark), encoding="utf-8")
    report = _dry_and_real(v8)
    assert report.imports["imported"] == 2 and not report.skipped


def test_a_record_that_never_fits_leaves_no_row_of_later_runs(v8: Path) -> None:
    _odd_files(v8)
    assert migrate(v8, v8 / STORE_FILENAME).log_rows
    again = migrate(v8, v8 / STORE_FILENAME)
    assert again.log_rows == 0 and again.skipped


# ---------------------------------------------------------------------------
# Changed in 8.x after the import
# ---------------------------------------------------------------------------


def _changes(report: MigrationReport) -> dict[str, tuple[str, bool]]:
    return {c.id: (c.change, c.changed_here) for c in report.changed}


def test_what_8x_changed_after_the_import_is_named_and_nothing_is_written_over(
    v8: Path,
) -> None:
    store_file = v8 / STORE_FILENAME
    first = migrate(v8, store_file)
    assert not first.changed
    before = _ids(v8)
    was = _body(v8, PLAIN["id"])
    _edit_in_v8(v8, PLAIN, body="Edited by a version 8 session.")
    _remove_in_v8(v8, VERIFIED)
    dead_file = v8 / TOMBSTONE_DIR / DEAD["filename"]
    with Store.open(store_file) as store:
        dead = store.load_tombstone(DEAD["id"])
    back = Memory(
        **{
            name: value
            for name, value in dead.model_dump().items()
            if name in Memory.model_fields
        }
    )
    dead_file.unlink()
    (v8 / DEAD["active_filename"]).write_bytes(render_memory(back))
    new = parse_memory_file(v8 / PLAIN["filename"]).model_copy(
        update={"id": "01M3DKQK58CTHCC16KV6S5W7AG", "body": "Written later."}
    )
    (v8 / memory_filename(new)).write_bytes(render_memory(new))

    report = _dry_and_real(v8)
    assert _changes(report) == {
        PLAIN["id"]: (EDITED, False),
        VERIFIED["id"]: (REMOVED, False),
        DEAD["id"]: (RESTORED, False),
    }
    # Imported, present and changed add up to what was found.
    assert (report.memories["imported"], report.memories["present"]) == (1, 1)
    assert report.tombstones["present"] == 1
    text = report.render_text()
    assert "3 changed in 8.x after they were imported" in text
    assert f"{PLAIN['id']} edited (body)" in text
    now = _ids(v8)
    assert now["memories"] == before["memories"] | {new.id}
    assert now["tombstones"] == before["tombstones"]
    assert _body(v8, PLAIN["id"]) == was
    # Unanswered, it is named again.
    assert _changes(migrate(v8, store_file)) == _changes(report)


def test_a_change_made_in_both_says_so_and_keeps_this_stores_words(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    with Store.open(store_file) as store:
        _edit_here(store, "Edited in version 9.")
    _edit_in_v8(v8, PLAIN, body="Edited in version 8.")
    report = _dry_and_real(v8)
    assert _changes(report) == {PLAIN["id"]: (EDITED, True)}
    assert "and changed here too" in report.render_text()
    assert _body(v8, PLAIN["id"]).strip() == "Edited in version 9."


def test_a_change_made_only_here_is_present(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    with Store.open(store_file) as store:
        _edit_here(store, "Edited in version 9.")
        store.tombstone(VERIFIED["id"], reason="gone")
    report = _dry_and_real(v8)
    assert not report.changed and report.log_rows == 0


def test_the_same_change_made_here_answers_the_report(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    path = _edit_in_v8(v8, PLAIN, body="The words both sides agree on.")
    assert migrate(v8, store_file).changed
    with Store.open(store_file) as store:
        _edit_here(store, parse_memory_file(path).body)
    assert not migrate(v8, store_file).changed


def test_an_edit_back_to_words_this_store_had_is_still_a_change(v8: Path) -> None:
    """The words were in this store once, but 8.x wrote them last. Written
    again with the words it was imported with, a file says nothing new."""
    store_file = v8 / STORE_FILENAME
    was = parse_memory_file(v8 / PLAIN["filename"]).body
    migrate(v8, store_file)
    with Store.open(store_file) as store:
        _edit_here(store, "Said here for a while.")
        _edit_here(store, "Edited in version 9.")
    later = datetime.now(timezone.utc) + timedelta(days=1)
    _edit_in_v8(v8, PLAIN, body="Said here for a while.", updated=later)
    assert _changes(migrate(v8, store_file)) == {PLAIN["id"]: (EDITED, True)}
    _edit_in_v8(v8, PLAIN, body=was, updated=later)
    assert not migrate(v8, store_file).changed


def test_the_order_of_scopes_and_the_last_line_break_are_no_change(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    scopes = ["zeta", "alpha"]
    path = _edit_in_v8(v8, PLAIN, body="The same words.", scopes=scopes)
    assert migrate(v8, store_file).changed
    with Store.open(store_file) as store:
        here = store.get_memory(PLAIN["id"])
        words = parse_memory_file(path).body.strip()
        store.update(here.model_copy(update={"body": words, "scopes": sorted(scopes)}))
    assert not migrate(v8, store_file).changed


def test_a_check_alone_is_counted_and_not_called_an_edit(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    memory = parse_memory_file(v8 / PLAIN["filename"])
    _edit_in_v8(
        v8,
        PLAIN,
        updated=memory.updated,
        last_verified_at=memory.updated + timedelta(days=3),
    )
    report = _dry_and_real(v8)
    assert _changes(report) == {PLAIN["id"]: (CHECKED, False)}
    text = report.render_text()
    assert "1 only verified or confirmed again in 8.x" in text
    assert "changed in 8.x after" not in text


def test_a_memory_8x_removed_and_pruned_is_named(v8: Path) -> None:
    """It is in no file any more, and this store still finds it."""
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    (v8 / PLAIN["filename"]).unlink()
    (v8 / TOMBSTONE_DIR / DEAD["filename"]).unlink()
    damaged = v8 / VERIFIED["filename"]
    damaged.write_bytes(b"---\nid: \xff\xfe")
    report = _dry_and_real(v8)
    # A removed one that was pruned says nothing new, and a damaged file is
    # there: it is named as skipped.
    assert _changes(report) == {PLAIN["id"]: (GONE, False)}
    assert f"{PLAIN['id']} gone: was {PLAIN['filename']}" in report.render_text()
    # The damaged one is among the found.
    assert report.memories["unparseable"] == 1
    assert report.memories["present"] == report.memories["found"] - 1


def test_a_memory_from_another_directory_is_not_called_pruned(
    v8: Path, tmp_path: Path
) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    other = tmp_path / "other"
    (other / TOMBSTONE_DIR).mkdir(parents=True)
    memory = parse_memory_file(v8 / PLAIN["filename"]).model_copy(
        update={"id": "01M3DKQK58CTHCC16KV6S5W7AG"}
    )
    (other / memory_filename(memory)).write_bytes(render_memory(memory))
    migrate(other, store_file)
    assert not migrate(v8, store_file).changed
    assert not migrate(other, store_file).changed


def test_a_removal_for_another_reason_is_named(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    path = v8 / TOMBSTONE_DIR / DEAD["filename"]
    text = path.read_text(encoding="utf-8")
    again = text.replace("no longer true", "it leaked a name")
    again = again.replace("removed: 2026-09-26", "removed: 2026-09-27")
    assert again.count("2026-09-27") == again.count("leaked") == 1
    path.write_bytes(again.encode("utf-8"))
    report = _dry_and_real(v8)
    assert _changes(report) == {DEAD["id"]: (REMOVED_AGAIN, False)}
    assert f"{DEAD['id']} removed again: " in report.render_text()


@pytest.mark.parametrize("first", ["8.x", "here"])
def test_a_memory_removed_in_both_is_settled_whatever_each_reason(
    v8: Path, first: str
) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    if first == "8.x":
        _remove_in_v8(v8, PLAIN)
        [change] = migrate(v8, store_file).changed
        assert (change.change, change.fields) == (REMOVED, ())
    with Store.open(store_file) as store:
        store.tombstone(PLAIN["id"], reason="obsolete, in other words")
    if first == "here":
        _remove_in_v8(v8, PLAIN)
    assert not _dry_and_real(v8).changed


def test_the_same_edit_made_here_answers_one_that_filled_in_an_origin_too(
    v8: Path,
) -> None:
    """Nobody edits where a memory was written, so it would be named for good."""
    store_file = v8 / STORE_FILENAME
    path = v8 / PLAIN["filename"]
    bare = parse_memory_file(path).model_copy(update={"origin": None})
    path.write_bytes(render_memory(bare))
    migrate(v8, store_file)
    filled = Origin(cwd="/work/app", repo="https://example.invalid/acme/app.git")
    path.write_bytes(
        render_memory(
            bare.model_copy(
                update={
                    "origin": filled,
                    "body": "Edited in both.\n",
                    "updated": bare.updated + timedelta(days=1),
                }
            )
        )
    )
    assert _changes(migrate(v8, store_file)) == {PLAIN["id"]: (EDITED, False)}
    with Store.open(store_file) as store:
        _edit_here(store, "Edited in both.\n")
    assert not _dry_and_real(v8).changed


def test_an_origin_8x_filled_in_is_named(v8: Path) -> None:
    """`bettermemory migrate origin` says where an old memory belongs, which
    is what its project here is read from."""
    store_file = v8 / STORE_FILENAME
    path = v8 / PLAIN["filename"]
    bare = parse_memory_file(path).model_copy(update={"origin": None})
    path.write_bytes(render_memory(bare))
    migrate(v8, store_file)
    filled = Origin(cwd="/work/app", repo="https://example.invalid/acme/app.git")
    path.write_bytes(render_memory(bare.model_copy(update={"origin": filled})))
    report = _dry_and_real(v8)
    assert _changes(report) == {PLAIN["id"]: (EDITED, False)}
    assert f"{PLAIN['id']} edited (origin)" in report.render_text()
    # A check made here answers nothing 8.x says.
    with Store.open(store_file) as store:
        store.mark_verified(PLAIN["id"])
    assert _changes(_dry_and_real(v8)) == {PLAIN["id"]: (EDITED, True)}


def test_a_filled_in_origin_is_named_after_what_8x_changed_in_words(
    v8: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`migrate origin` fills in one for every old memory at once, and the
    text report names so many and no more."""
    store_file = v8 / STORE_FILENAME
    other = MANIFEST["memories"]["verified"]
    paths = [v8 / PLAIN["filename"], v8 / other["filename"]]
    for path in paths:
        bare = parse_memory_file(path).model_copy(update={"origin": None})
        path.write_bytes(render_memory(bare))
    migrate(v8, store_file)
    filled = Origin(cwd="/work/app", repo="https://example.invalid/acme/app.git")
    first, second = sorted(paths, key=lambda path: parse_memory_file(path).id)
    for path, update in (
        (first, {"origin": filled}),
        (second, {"body": "Edited in version 8.\n"}),
    ):
        said = parse_memory_file(path)
        path.write_bytes(render_memory(said.model_copy(update=update)))
    monkeypatch.setattr("bettermemory.migrate_v8._NAMED", 1)
    report = _dry_and_real(v8)
    assert len(report.changed) == 2
    text = report.render_text()
    assert second.name in text and first.name not in text


def test_a_conflict_8x_answered_is_named_until_it_is_answered_here(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    queue = v8 / ".conflicts.jsonl"
    [row] = [json.loads(line) for line in queue.read_text("utf-8").splitlines()][:1]
    queue.write_text(json.dumps({**row, "status": "pending"}) + "\n", "utf-8")
    migrate(v8, store_file)
    assert not migrate(v8, store_file).changed
    queue.write_text(json.dumps({**row, "status": "dismissed"}) + "\n", "utf-8")
    report = _dry_and_real(v8)
    [change] = report.changed
    assert (change.kind, change.id, change.change) == (CONFLICT, row["id"], ANSWERED)
    assert f"conflict {row['id']} answered: .conflicts.jsonl" in report.render_text()
    assert report.conflicts["present"] == 0
    assert report.memories["present"] == report.memories["found"]
    with Store.open(store_file) as store:
        [here] = [c for c in store.list_conflicts() if c["id"] == row["id"]]
        assert here["status"] == "pending"
        store.put_conflict({**here, "status": "confirmed"})
    assert not migrate(v8, store_file).changed


def test_a_conflict_opened_again_here_is_no_answer_of_8x(v8: Path) -> None:
    """The import brought the answer over, and an edit here asked anew."""
    store_file = v8 / STORE_FILENAME
    queue = v8 / ".conflicts.jsonl"
    [row] = [json.loads(line) for line in queue.read_text("utf-8").splitlines()][:1]
    queue.write_text(json.dumps({**row, "status": "dismissed"}) + "\n", "utf-8")
    migrate(v8, store_file)
    with Store.open(store_file) as store:
        [here] = [c for c in store.list_conflicts() if c["id"] == row["id"]]
        store.put_conflict({**here, "status": "pending"})
    assert not _dry_and_real(v8).changed


def test_only_an_answer_8x_gave_after_the_last_one_here_is_news(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    queue = v8 / ".conflicts.jsonl"
    [row] = [json.loads(line) for line in queue.read_text("utf-8").splitlines()][:1]
    queue.write_text(json.dumps({**row, "status": "pending"}) + "\n", "utf-8")
    migrate(v8, store_file)
    with Store.open(store_file) as store:
        [here] = [c for c in store.list_conflicts() if c["id"] == row["id"]]
        ours = {**here, "status": "dismissed", "verdict_ts": "2026-10-02T00:00:00Z"}
        store.put_conflict(ours)
        store.put_conflict({**here, "status": "pending"})
    for day, news in (("2026-10-01", []), ("2026-10-03", [ANSWERED])):
        theirs = {**row, "status": "dismissed", "verdict_ts": f"{day}T00:00:00Z"}
        queue.write_text(json.dumps(theirs) + "\n", "utf-8")
        assert [item.change for item in _dry_and_real(v8).changed] == news


def test_a_conflict_whose_memory_is_gone_here_waits_for_no_answer(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    queue = v8 / ".conflicts.jsonl"
    [row] = [json.loads(line) for line in queue.read_text("utf-8").splitlines()][:1]
    queue.write_text(json.dumps({**row, "status": "pending"}) + "\n", "utf-8")
    migrate(v8, store_file)
    queue.write_text(json.dumps({**row, "status": "dismissed"}) + "\n", "utf-8")
    assert [item.change for item in migrate(v8, store_file).changed] == [ANSWERED]
    with Store.open(store_file) as store:
        store.tombstone(row["a_id"], reason="gone")
    assert not _dry_and_real(v8).changed


def test_a_copy_with_no_file_left_is_not_a_store_pruned_whole(v8: Path) -> None:
    """A directory that lost every memory file at once was moved or emptied:
    a list of all it held would say nothing."""
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    for path in [*v8.glob("*.md"), *(v8 / TOMBSTONE_DIR).glob("*.md")]:
        path.unlink()
    assert not _dry_and_real(v8).changed


def test_a_forgotten_memory_is_never_brought_back_or_named(v8: Path) -> None:
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    with Store.open(store_file) as store:
        store.forget([PLAIN["id"]])
    _edit_in_v8(v8, PLAIN, body="Edited in version 8.")
    report = _dry_and_real(v8)
    assert not report.changed
    assert PLAIN["id"] not in _ids(v8)["memories"]


def test_the_start_of_a_prompt_a_forget_cleared_stays_out(v8: Path) -> None:
    """The prompt that stated the memory: its event names no memory, and its
    row here lost the text with the memory."""
    store_file = v8 / STORE_FILENAME
    migrate(v8, store_file)
    prompt = " ".join(_body(v8, PLAIN["id"]).split()[:3])
    store_file.unlink()
    rows = [
        {"ts": "2026-12-01T00:00:00Z", "kind": "turn_audited", "probe_query": prompt},
        {"ts": "2026-12-02T00:00:00Z", "kind": "turn_audited", "probe_query": "hello"},
    ]
    with (v8 / ".events.jsonl").open("a", encoding="utf-8") as handle:
        handle.writelines(json.dumps(row) + "\n" for row in rows)
    before = migrate(v8, store_file)

    def previews() -> list[str | None]:
        with Store.open(store_file) as store:
            rows = [e for e in store.iter_events() if e["kind"] == "turn_audited"]
            return [row["probe_query"].get("preview") for row in rows][-2:]

    assert previews() == [prompt[:32], "hello"]
    with Store.open(store_file) as store:
        store.forget([PLAIN["id"]])
    assert previews() == [None, "hello"]
    report = _dry_and_real(v8)
    assert report.events["imported"] == 0
    assert report.events["present"] == before.events["imported"]
    assert previews() == [None, "hello"]


def test_a_memory_an_earlier_candidate_pruned_is_not_brought_back(v8: Path) -> None:
    """Before pruning erased anything it left the record on the log and in no
    table, so nothing but the log says the store ever held it."""
    store_file = v8 / STORE_FILENAME
    before = migrate(v8, store_file)
    with Store.open(store_file) as store:
        store.tombstone(PLAIN["id"], reason="wrong")
        store.delete_tombstone(PLAIN["id"])
        assert store.log_verify()["status"] == "ok"
    report = _dry_and_real(v8)
    assert PLAIN["id"] not in _ids(v8)["memories"]
    assert not report.changed
    assert report.memories["imported"] == 0
    assert report.memories["present"] == before.memories["imported"]
    # Its events are on the log as they came, and are present by their rows.
    assert report.events["imported"] == 0
    # One 8.x wrote since is as new as any other: only an erased record's
    # rows no longer read as 8.x's do.
    with (v8 / ".events.jsonl").open("a", encoding="utf-8") as handle:
        row = {"ts": "2026-12-01T00:00:00Z", "kind": "show", "id": PLAIN["id"]}
        handle.write(json.dumps(row) + "\n")
    _edit_in_v8(v8, PLAIN, body="Edited in version 8.")
    report = _dry_and_real(v8)
    assert not report.changed
    assert report.events["imported"] == 1


# ---------------------------------------------------------------------------
# A version 8 session still open
# ---------------------------------------------------------------------------


def test_records_that_change_while_they_are_read_are_read_again(
    v8: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """8.x writes in the middle of the first read; the store has the words the
    files ended with, and one such write is no session left open."""
    real, runs = migrate_v8._run, []

    def run(*args: Any) -> None:
        real(*args)
        runs.append(1)
        if len(runs) == 1:
            _edit_in_v8(v8, PLAIN, body="Written while it was read.")

    monkeypatch.setattr(migrate_v8, "_run", run)
    report = migrate(v8, v8 / STORE_FILENAME)
    assert len(runs) == 2 and not report.in_use
    assert _body(v8, PLAIN["id"]).strip() == "Written while it was read."


def test_a_session_that_keeps_writing_is_named_and_does_not_hold_the_run(
    v8: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    real, runs = migrate_v8._run, []

    def run(*args: Any) -> None:
        real(*args)
        runs.append(1)
        _edit_in_v8(v8, PLAIN, body=f"Write {len(runs)}.")

    monkeypatch.setattr(migrate_v8, "_run", run)
    report = migrate(v8, v8 / STORE_FILENAME)
    assert len(runs) == migrate_v8._READS and report.in_use
    assert "a version 8 session is open" in report.render_text()
    monkeypatch.undo()
    assert _changes(migrate(v8, v8 / STORE_FILENAME)) == {PLAIN["id"]: (EDITED, False)}


def test_every_run_says_to_restart_version_8_sessions(v8: Path) -> None:
    text = migrate(v8, v8 / STORE_FILENAME).render_text()
    assert "Restart every session that still runs version 8" in text


def _replace_in_v8(root: Path, record: dict[str, str], body: str) -> Memory:
    """What a version 8 session writes when a memory replaces another."""
    old = parse_memory_file(root / record["filename"])
    new = old.model_copy(
        update={
            "id": generate_ulid(),
            "body": body,
            "links": [
                MemoryLink(type=LinkType.SUPERSEDES, target_id=old.id, note="cue"),
                MemoryLink(type=LinkType.EXTENDS, target_id=FULL["id"]),
            ],
        }
    )
    (root / memory_filename(new)).write_bytes(render_memory(new))
    return new


def _links(root: Path, memory_id: str) -> list[tuple[str, str]]:
    with Store.open(root / STORE_FILENAME) as store:
        links = store.get_memory(memory_id).links
        return [(link.type.value, link.target_id) for link in links]


def test_a_late_8x_replacement_retires_no_memory_corrected_here(v8: Path) -> None:
    """A version 8 session left open replaces an imported memory, which is
    corrected here before the next run: the correction stays in force, the
    two are marked as contradicting each other, and the pair is named, once."""
    migrate(v8, v8 / STORE_FILENAME)
    new = _replace_in_v8(v8, PLAIN, "The port is now 4200.\n")
    with Store.open(v8 / STORE_FILENAME) as store:
        _edit_here(store, "The port is 4300.\n")
    report = _dry_and_real(v8)
    assert [(b.id, b.replaced, b.other) for b in report.beside] == [
        (new.id, PLAIN["id"], PLAIN["id"])
    ]
    assert f"{new.id} and {PLAIN['id']}: " in report.render_text()
    assert report.memories["imported"] == 1 and report.changed == []
    assert _links(v8, new.id) == [
        ("contradicts", PLAIN["id"]),
        ("extends", FULL["id"]),
    ]
    again = _dry_and_real(v8)
    assert again.beside == [] and again.changed == [] and again.log_rows == 0
    # Settled here by the user: still nothing 8.x changed.
    with Store.open(v8 / STORE_FILENAME) as store:
        store.update(store.get_memory(new.id).model_copy(update={"links": []}))
    assert migrate(v8, v8 / STORE_FILENAME).changed == []
    # And what 8.x changes about it later is.
    path = v8 / memory_filename(new)
    late = {"updated": new.updated + timedelta(days=3), "body": "It is 4201.\n"}
    path.write_bytes(render_memory(new.model_copy(update=late)))
    assert _changes(migrate(v8, v8 / STORE_FILENAME)) == {new.id: (EDITED, True)}


def test_a_late_8x_replacement_disputes_the_memory_that_replaced_it_here(
    v8: Path,
) -> None:
    migrate(v8, v8 / STORE_FILENAME)
    new = _replace_in_v8(v8, PLAIN, "The port is now 4200.\n")
    with Store.open(v8 / STORE_FILENAME) as store:
        here = store.write(
            content="The port is 4300.",
            scopes=["tools"],
            links=[MemoryLink(type=LinkType.SUPERSEDES, target_id=PLAIN["id"])],
        )
    report = _dry_and_real(v8)
    assert [(b.id, b.replaced, b.other) for b in report.beside] == [
        (new.id, PLAIN["id"], here.id)
    ]
    assert _links(v8, new.id) == [
        ("supersedes", PLAIN["id"]),
        ("contradicts", here.id),
        ("extends", FULL["id"]),
    ]
    assert _dry_and_real(v8).changed == []


@pytest.mark.parametrize("change", ["none", "a scope", "the same edit"])
def test_a_late_8x_replacement_of_a_memory_not_corrected_here_replaces_it(
    v8: Path, change: str
) -> None:
    migrate(v8, v8 / STORE_FILENAME)
    new = _replace_in_v8(v8, PLAIN, "The port is now 4200.\n")
    with Store.open(v8 / STORE_FILENAME) as store:
        if change == "a scope":
            was = store.get_memory(PLAIN["id"])
            store.update(was.model_copy(update={"scopes": [*was.scopes, "more"]}))
        elif change == "the same edit":
            _edit_in_v8(v8, PLAIN, body="The port is 4300.\n")
            _edit_here(store, "The port is 4300.\n")
    assert migrate(v8, v8 / STORE_FILENAME).beside == []
    assert _links(v8, new.id)[0] == ("supersedes", PLAIN["id"])
