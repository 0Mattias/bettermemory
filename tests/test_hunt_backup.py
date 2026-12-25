"""Backups that must come back, and what a restore says when it cannot check
everything: a store that once lost its key, a key kept apart from its bundle,
a restore stopped half way, a key file cut short by a full disk, a restore
beside a store that is still in use.
"""

from __future__ import annotations

import shutil
import sqlite3
import sys
from datetime import datetime, timezone
from pathlib import Path

import pytest

from bettermemory.backup import create_backup, restore_bundle
from bettermemory.config import KEYS_DIR_ENV
from bettermemory.log import KeyRing, fingerprint
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.store import STORE_FILENAME, Store


def _memory(body: str) -> Memory:
    now = datetime.now(timezone.utc)
    return Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body.strip() + "\n",
    )


def _put(store_file: Path, *bodies: str) -> None:
    """Save as the owner does: a missing key is replaced and the log rekeyed."""
    with Store.open_or_create(store_file) as opened:
        for body in bodies:
            opened.put_memory(_memory(body))


def _bodies(path: Path) -> set[str]:
    conn = sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)
    try:
        return {
            str(row[0]).strip() for row in conn.execute("SELECT body FROM memories")
        }
    finally:
        conn.close()


def _run_cli(argv: list[str], monkeypatch: pytest.MonkeyPatch) -> int:
    from bettermemory.cli import main

    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    with pytest.raises(SystemExit) as exc:
        main()
    return int(exc.value.code or 0)


@pytest.fixture
def store_file(tmp_path: Path, keys_dir: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    directory = tmp_path / "store"
    monkeypatch.setenv("BETTERMEMORY_DIR", str(directory))
    path = directory / STORE_FILENAME
    _put(path, "alpha", "beta")
    return path


def _store_id(store_file: Path) -> str:
    with Store.open(store_file) as opened:
        return opened.store_id


# ---------------------------------------------------------------------------
# A store that once lost its key
# ---------------------------------------------------------------------------


def _lose_the_key(store_file: Path, keys_dir: Path) -> None:
    """The store's directory carried to a machine without the keys folder,
    and used there: the next writing open writes a new key."""
    shutil.rmtree(keys_dir)
    _put(store_file, "gamma")


@pytest.mark.parametrize("include_key", [False, True])
def test_a_store_that_once_lost_its_key_can_be_restored_from_its_backup(
    store_file: Path,
    keys_dir: Path,
    include_key: bool,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    _lose_the_key(store_file, keys_dir)
    made = create_backup(store_file, include_key=include_key)
    [run] = made["unchecked"]
    assert (run["first_seq"], run["last_seq"]) == (1, 3)
    _put(store_file, "delta")

    argv = ["backup", "restore", made["bundle"]]
    assert _run_cli(argv, monkeypatch) == 3
    assert "nothing can show who wrote these rows" in capsys.readouterr().out
    assert _run_cli([*argv, "--yes"], monkeypatch) == 0
    said = capsys.readouterr().out
    assert "seq 1 to 3: signed with the key" in said
    assert "log verify of the restored store: unverifiable, as the bundle read" in said
    assert _bodies(store_file) == {"alpha", "beta", "gamma"}

    # It writes on, and reads as the store did before the backup.
    _put(store_file, "epsilon")
    with Store.open(store_file) as opened:
        log = opened.log_verify()
    assert log["status"] == "unverifiable" and log["problems"] == []


def test_a_bundle_with_unchecked_rows_still_waits_on_trust_for_its_own_key(
    store_file: Path, keys_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lose_the_key(store_file, keys_dir)
    carried = Path(create_backup(store_file, include_key=True)["bundle"])
    monkeypatch.setenv(KEYS_DIR_ENV, str(tmp_path / "other-keys"))
    target = tmp_path / "other" / STORE_FILENAME
    assert restore_bundle(carried, target, apply=True)["status"] == "refused"
    report = restore_bundle(carried, target, apply=True, trust_bundle_key=True)
    assert report["status"] == "restored", report["detail"]
    assert [r["last_seq"] for r in report["unchecked"]] == [3]
    assert _bodies(target) == {"alpha", "beta", "gamma"}


def test_a_lost_key_after_a_held_one_is_still_refused(
    store_file: Path, keys_dir: Path
) -> None:
    """Rows under a key nobody here holds that follow rows this store's key
    signed are what a forger of the file leaves: said at create, and no
    restore takes them."""
    ring = KeyRing(keys_dir, _store_id(store_file))
    held = ring.current_path().read_bytes()
    _lose_the_key(store_file, keys_dir)
    ring.origin_path().unlink()
    second = ring.current_path().read_bytes()
    ring.current_path().unlink()
    _put(store_file, "delta")
    ring.origin_path().unlink()
    first = ring.retired_path(fingerprint(held))
    first.write_bytes(held)
    assert ring.key_for_fingerprint(fingerprint(second)) is None

    made = create_backup(store_file)
    assert any("will refuse this bundle" in line for line in made["warnings"])
    report = restore_bundle(Path(made["bundle"]), store_file, apply=True)
    assert report["status"] == "refused"
    assert report["verify"]["status"] == "tampered"


def test_an_unsigned_backup_says_that_no_restore_takes_it(
    store_file: Path,
    keys_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    shutil.rmtree(keys_dir)
    assert _run_cli(["backup", "create"], monkeypatch) == 0
    captured = capsys.readouterr()
    assert "`backup restore` refuses it" in captured.err
    assert "refuses the bundle" in captured.out
    [made] = (store_file.parent / "backups").iterdir()
    assert restore_bundle(made, store_file, apply=True)["status"] == "refused"
