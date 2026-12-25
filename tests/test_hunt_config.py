"""What setting up and diagnosing tell a user whose store, config file or
client entry is not where it should be: doctor names the saved copy of a
lost store and keeps its key ring."""

from __future__ import annotations

import shutil
from pathlib import Path

from bettermemory import key_lifecycle as lifecycle
from bettermemory.doctor_model import FAIL, Check, _Context
from bettermemory.doctor_store import check_store
from bettermemory.store import STORE_FILENAME, Store

STAMP = "20261225T021301Z"


def _lost_store(directory: Path) -> tuple[Path, Path, str]:
    """A store whose file was deleted under a daemon, which saved what it
    had open: the store's path, the saved copy and the store's id."""
    path = directory.resolve() / STORE_FILENAME
    with Store.create(path) as store:
        store.write(content="the deploy host is orion-7", scopes=["infra"])
        store_id = store.store_id
    saved = path.with_name(f"{STORE_FILENAME}.orphaned-{STAMP}.sqlite")
    shutil.move(path, saved)
    for sidecar in path.parent.glob(f"{STORE_FILENAME}-*"):
        sidecar.unlink()
    return path, saved, store_id


def _store_check(directory: Path) -> Check:
    context = _Context(cwd=None, config=None, directory=directory.resolve())
    [check] = [c for c in check_store(context) if c.id == "store"]
    return check


def test_doctor_names_the_saved_copy_of_a_lost_store(
    tmp_path: Path, keys_dir: Path
) -> None:
    path, saved, _ = _lost_store(tmp_path / "store")
    # The files an 8.x import leaves do not hide it: a second import would
    # bring back only what version 8 knew.
    (path.parent / ".events.jsonl").write_bytes(b"")
    check = _store_check(path.parent)
    assert check.status == FAIL
    assert saved.name in check.summary
    assert check.remedy is not None and f"copy the saved file to {path.name}" in (
        check.remedy
    )
    assert check.details["orphans"] == [str(saved)]


def test_the_key_ring_of_a_saved_store_is_kept(tmp_path: Path, keys_dir: Path) -> None:
    """Doctor's advice to clear orphaned key rings left the saved copy
    without the key its log verifies under."""
    path, saved, store_id = _lost_store(tmp_path / "store")
    [ring] = lifecycle.survey_rings(None).rings
    assert (ring.store_id, ring.state) == (store_id, lifecycle.RING_KEPT)
    assert saved.name in ring.reason
    assert lifecycle.clear_orphan_rings(None, apply=True)["moved"] == []
    saved.unlink()
    (path.parent / "README.md").write_text("another file\n", encoding="utf-8")
    [ring] = lifecycle.survey_rings(None).rings
    assert ring.state == lifecycle.RING_ORPHANED


def test_the_restore_advice_keeps_what_was_saved_since(
    tmp_path: Path, keys_dir: Path
) -> None:
    path, saved, store_id = _lost_store(tmp_path / "store")
    with Store.create(path) as fresh:
        fresh.write(content="the CI runner is basil", scopes=["infra"])
    check = _store_check(path.parent)
    assert check.remedy is not None
    name = path.name
    assert f"move {name}, {name}-wal and {name}-shm to another folder" in check.remedy
    aside = tmp_path / "aside"
    aside.mkdir()
    for file in path.parent.glob(f"{name}*"):
        if file != saved:
            shutil.move(file, aside / file.name)
    shutil.copyfile(saved, path)
    with Store(path) as restored:
        assert (restored.store_id, restored.key_state.state) == (store_id, "present")
    with Store.open(aside / name, read_only=True) as fresh:
        assert fresh.count_memories() == 1
