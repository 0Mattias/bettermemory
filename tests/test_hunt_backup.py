"""Backups that must come back, and what a restore says when it cannot check
everything: a store that once lost its key, a key kept apart from its bundle,
a restore stopped half way, a key file cut short by a full disk, a restore
beside a store that is still in use.
"""

from __future__ import annotations

import errno
import json
import os
import shlex
import shutil
import sqlite3
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import backup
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


# ---------------------------------------------------------------------------
# A restore stopped between its two renames
# ---------------------------------------------------------------------------

_KILLED_RESTORE = """
import os, sys
from bettermemory import backup
from bettermemory.cli import main
real, left = backup.replace_atomic, [int(sys.argv.pop(1))]
def rename(source, target):
    if "restore" in f"{source}{target}":
        left[0] -= 1
        if not left[0]:
            os._exit(137)
    return real(source, target)
backup.replace_atomic = rename
sys.argv[0] = "bettermemory"
main()
"""


def _kill_restore(bundle: str, rename: int) -> None:
    """Run `backup restore BUNDLE --yes` in a process that dies, as from a
    power cut, just before its ``rename``-th rename of a store file."""
    argv = [sys.executable, "-c", _KILLED_RESTORE, str(rename)]
    ran = subprocess.run(
        [*argv, "backup", "restore", bundle, "--yes"],
        env={**os.environ, "PYTHONPATH": os.pathsep.join(sys.path)},
        capture_output=True,
        text=True,
        timeout=120,
    )
    assert ran.returncode == 137, ran.stderr


def _fail_after_the_swap(
    bundle: str, store_file: Path, monkeypatch: pytest.MonkeyPatch
) -> str:
    """A restore that stops once the copy is in place; the moved store."""

    def fail(*_: object) -> None:
        raise OSError("no space")

    with monkeypatch.context() as patched:
        patched.setattr(backup, "_install_keys", fail)
        report = restore_bundle(Path(bundle), store_file, apply=True)
    assert report["status"] == "failed"
    return str(report["moved_aside"][0]["to"])


def test_unlock_puts_back_a_store_the_restore_had_moved_aside(
    store_file: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    made = create_backup(store_file)["bundle"]
    _put(store_file, "gamma")
    _kill_restore(made, 2)
    assert not store_file.exists()

    assert _run_cli(["doctor"], monkeypatch) == 1
    said = capsys.readouterr().out
    assert "no store yet at" not in said
    [aside] = store_file.parent.glob(f"{STORE_FILENAME}.pre-restore-*")
    assert f"no store at {store_file}" in said and str(aside) in said

    assert _run_cli(["backup", "unlock"], monkeypatch) == 3
    assert f"to put the store back ({aside}" in capsys.readouterr().out
    assert _run_cli(["backup", "unlock", "--yes"], monkeypatch) == 0
    assert f"the store is back from {aside}" in capsys.readouterr().out
    _put(store_file, "delta")
    assert _bodies(store_file) == {"alpha", "beta", "gamma", "delta"}
    assert _run_cli(["log", "verify"], monkeypatch) == 0


@pytest.mark.parametrize("swapped", [False, True])
def test_a_restore_run_again_names_the_store_the_first_one_moved_aside(
    store_file: Path,
    swapped: bool,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    made = create_backup(store_file)["bundle"]
    _put(store_file, "gamma")
    if swapped:
        _fail_after_the_swap(made, store_file, monkeypatch)
    else:
        _kill_restore(made, 2)
    assert _run_cli(["backup", "restore", made, "--yes"], monkeypatch) == 0
    said = capsys.readouterr().out
    [own] = [
        path
        for path in store_file.parent.glob(f"{STORE_FILENAME}.pre-restore-*")
        if not path.name.endswith(("-wal", "-shm")) and "gamma" in _bodies(path)
    ]
    assert str(own) in said
    assert _bodies(store_file) == {"alpha", "beta"}


def test_unlock_after_the_swap_names_the_store_it_leaves_aside(
    store_file: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    made = create_backup(store_file)["bundle"]
    _put(store_file, "gamma")

    own = _fail_after_the_swap(made, store_file, monkeypatch)
    assert _run_cli(["backup", "unlock", "--yes"], monkeypatch) == 0
    assert f"before that restore is kept at {own}" in capsys.readouterr().out


def test_unlock_refuses_when_nothing_says_where_the_store_went(
    store_file: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """The record of an earlier build names no moved-aside file."""
    from bettermemory import restore_lock

    aside = store_file.with_name(f"{STORE_FILENAME}.pre-restore-20261224T000000Z")
    store_file.rename(aside)
    record = restore_lock.lock_path(store_file)
    record.write_text('{"stage": "moving the store aside"}\n')
    assert _run_cli(["backup", "unlock", "--yes"], monkeypatch) == 1
    assert str(aside) in capsys.readouterr().out
    assert record.read_text() and aside.is_file()


def test_unlock_on_a_machine_that_never_had_a_store_clears_the_record(
    store_file: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    made = create_backup(store_file, out_dir=tmp_path / "disk")["bundle"]
    shutil.rmtree(store_file.parent)
    fresh = tmp_path / "fresh" / STORE_FILENAME
    monkeypatch.setenv("BETTERMEMORY_DIR", str(fresh.parent))
    _kill_restore(made, 1)
    assert not fresh.exists()
    assert _run_cli(["backup", "unlock", "--yes"], monkeypatch) == 0
    assert _run_cli(["backup", "unlock"], monkeypatch) == 0


def test_a_record_cannot_name_a_file_elsewhere_to_put_back(
    store_file: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory import restore_lock
    from bettermemory.restore_aside import files_aside

    planted = tmp_path / f"{STORE_FILENAME}.pre-restore-x"
    planted.write_bytes(b"x")
    for name in (
        str(planted),
        f"../{planted.name}",
        f"{STORE_FILENAME}.pre-restore-/x",
    ):
        assert files_aside(store_file, {"aside": name, "earlier_aside": [name]}) == []
    store_file.unlink()
    restore_lock.lock_path(store_file).write_text(
        '{"aside": "../%s"}' % planted.name + "\n"
    )
    assert _run_cli(["backup", "unlock", "--yes"], monkeypatch) == 0
    assert planted.is_file() and not store_file.exists()


# ---------------------------------------------------------------------------
# A key kept apart from the bundle
# ---------------------------------------------------------------------------


def _new_machine(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> tuple[Path, Path]:
    """Another machine's store file, not there yet, and its empty keys folder."""
    home = tmp_path / "new-machine"
    monkeypatch.setenv("BETTERMEMORY_DIR", str(home / "store"))
    monkeypatch.setenv(KEYS_DIR_ENV, str(home / "keys"))
    return home / "store" / STORE_FILENAME, home / "keys"


def test_a_key_export_brings_a_backup_back_on_a_new_machine(
    store_file: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    exported = str(tmp_path / "keys.json")
    assert _run_cli(["key", "rotate", "--yes"], monkeypatch) == 0
    _put(store_file, "gamma")
    assert _run_cli(["key", "export", "--out", exported], monkeypatch) == 0
    made = create_backup(store_file)["bundle"]
    target, keys = _new_machine(tmp_path, monkeypatch)
    capsys.readouterr()

    # Each step the documentation names says which one works here.
    assert _run_cli(["key", "import", exported], monkeypatch) == 2
    assert "--key-file FILE" in capsys.readouterr().err
    assert _run_cli(["backup", "restore", made, "--yes"], monkeypatch) == 1
    assert "`--key-file FILE`" in capsys.readouterr().out

    given = ["--key-file", exported]
    assert _run_cli(["backup", "verify", made, *given], monkeypatch) == 0
    assert _run_cli(["backup", "restore", made, *given, "--yes"], monkeypatch) == 0
    assert "from the key file" in capsys.readouterr().out
    assert _bodies(target) == {"alpha", "beta", "gamma"}
    assert len(list(keys.glob("*.key"))) == 2
    assert _run_cli(["log", "verify"], monkeypatch) == 0


def test_a_keys_folder_from_before_a_rotation_takes_the_newer_key_from_a_file(
    store_file: Path,
    keys_dir: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    older = tmp_path / "keys-copy"
    shutil.copytree(keys_dir, older)
    assert _run_cli(["key", "rotate", "--yes"], monkeypatch) == 0
    exported = tmp_path / "keys.json"
    assert _run_cli(["key", "export", "--out", str(exported)], monkeypatch) == 0
    _put(store_file, "gamma")
    made = Path(create_backup(store_file, include_key=True)["bundle"])
    target, keys = _new_machine(tmp_path, monkeypatch)
    shutil.copytree(older, keys)

    report = restore_bundle(made, target, apply=True, trust_bundle_key=True)
    assert report["status"] == "refused"
    assert "before a `key rotate`" in report["detail"]
    # The bundle's own copy of the key is the bundle's word for itself.
    inside = made / f"{_manifest_id(made)}.key"
    report = restore_bundle(made, target, apply=True, key_files=[inside])
    assert report["status"] == "refused" and "is in the bundle" in report["detail"]
    report = restore_bundle(made, target, apply=True, key_files=[exported])
    assert report["status"] == "restored", report["detail"]
    assert report["log"]["status"] == "ok"
    assert _bodies(target) == {"alpha", "beta", "gamma"}


def _manifest_id(bundle: Path) -> str:
    return str(backup.read_manifest(bundle)["store_id"])


def test_a_key_file_of_another_store_or_of_none_restores_nothing(
    store_file: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    made = Path(create_backup(store_file)["bundle"])
    target, _keys = _new_machine(tmp_path, monkeypatch)
    foreign = tmp_path / f"{'0' * 32}.key"
    foreign.write_bytes(b"k" * 32)
    unnamed = tmp_path / "some.key"
    unnamed.write_bytes(b"k" * 32)
    for file, why in (
        (foreign, "holds a key of store 0000"),
        (unnamed, "No key in the file"),
        (tmp_path / "missing", "cannot take a key"),
    ):
        report = restore_bundle(made, target, apply=True, key_files=[file])
        assert report["status"] == "refused" and why in report["detail"]
    assert not target.exists()


# ---------------------------------------------------------------------------
# A key file cut short by a full disk or a kill
# ---------------------------------------------------------------------------


def _full_disk(monkeypatch: pytest.MonkeyPatch, takes: int = 0) -> None:
    """The next key file `write_key_once` writes meets a full disk, which
    takes `takes` bytes of it first."""
    real, left = os.write, [takes]

    def write(fd: int, data: bytes | memoryview) -> int:
        if len(data) > 32:
            return real(fd, data)
        if left[0]:
            took, left[0] = left[0], 0
            return real(fd, bytes(data)[:took])
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))

    monkeypatch.setattr("bettermemory.store_keys.os.write", write)


@pytest.mark.parametrize("takes", [0, 7])
def test_a_rotation_works_again_once_the_disk_has_room(
    store_file: Path, keys_dir: Path, takes: int, monkeypatch: pytest.MonkeyPatch
) -> None:
    before = {path.name: path.read_bytes() for path in keys_dir.glob("*.key*")}
    with monkeypatch.context() as full:
        _full_disk(full, takes)
        assert _run_cli(["key", "rotate", "--yes"], full) == 1
    assert {path.name: path.read_bytes() for path in keys_dir.glob("*.key*")} == before
    assert _run_cli(["key", "rotate", "--yes"], monkeypatch) == 0
    assert _run_cli(["log", "verify"], monkeypatch) == 0


@pytest.mark.parametrize("left", [b"", b"seven b"])
def test_a_key_file_a_kill_cut_short_is_no_other_key(
    store_file: Path, keys_dir: Path, left: bytes, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The name is made and then written: a kill between the two leaves an
    empty file, which kept the key that belongs there out for good."""
    made = Path(create_backup(store_file)["bundle"])
    store_id = _store_id(store_file)
    ring = KeyRing(keys_dir, store_id)
    first = ring.current_path().read_bytes()
    ring.retired_path(fingerprint(first)).write_bytes(left)
    assert _run_cli(["key", "rotate", "--yes"], monkeypatch) == 0
    assert ring.retired_path(fingerprint(first)).read_bytes() == first

    # The next key's own name cut short: a restore to the first key retires it.
    second = ring.current_path().read_bytes()
    ring.retired_path(fingerprint(second)).write_bytes(left)
    report = restore_bundle(made, store_file, apply=True)
    assert report["status"] == "restored", report["detail"]
    assert ring.retired_path(fingerprint(second)).read_bytes() == second


def test_an_import_files_a_key_over_a_file_cut_short(
    store_file: Path, keys_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ring = KeyRing(keys_dir, _store_id(store_file))
    key = ring.current_path().read_bytes()
    exported = str(tmp_path / "keys.json")
    assert _run_cli(["key", "export", "--out", exported], monkeypatch) == 0
    _lose_the_key(store_file, keys_dir)
    ring.retired_path(fingerprint(key)).write_bytes(b"")
    assert _run_cli(["key", "import", exported], monkeypatch) == 0
    assert _run_cli(["log", "verify"], monkeypatch) == 0


def test_a_restore_is_refused_before_the_swap_when_a_key_cannot_be_kept(
    store_file: Path, keys_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    made = Path(create_backup(store_file)["bundle"])
    assert _run_cli(["key", "rotate", "--yes"], monkeypatch) == 0
    ring = KeyRing(keys_dir, _store_id(store_file))
    current = ring.current_path().read_bytes()
    taken = ring.retired_path(fingerprint(current))
    taken.write_bytes(b"x" * 32)
    before = store_file.read_bytes()
    report = restore_bundle(made, store_file, apply=True)
    assert report["status"] == "refused" and str(taken) in report["detail"]
    assert report["moved_aside"] == [] and store_file.read_bytes() == before
    assert _run_cli(["backup", "unlock"], monkeypatch) == 0


# ---------------------------------------------------------------------------
# The restore's record while it is rewritten
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("call", ["ftruncate", "write"])
def test_a_restore_stopped_while_it_rewrites_its_record_is_unfinished(
    store_file: Path,
    call: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Stop at every step of the second and third record it writes: the
    store may be part restored, and the record must go on saying so."""
    from bettermemory import restore_lock

    made = Path(create_backup(store_file)["bundle"])
    record = restore_lock.lock_path(store_file)

    class Killed(BaseException):
        pass

    with monkeypatch.context() as patched:
        real_mark, marks = restore_lock.RestoreLock.mark, [0]

        def mark(self: restore_lock.RestoreLock, **fields: object) -> None:
            marks[0] += 1
            if marks[0] < 3:
                return real_mark(self, **fields)
            real = getattr(os, call)

            def kill(*args: object) -> object:
                # The call lands, and the process is gone before the next.
                real(*args)
                raise Killed

            with monkeypatch.context() as dying:
                dying.setattr(os, call, kill)
                real_mark(self, **fields)
                # A call this record never makes stops at its end.
                raise Killed

        patched.setattr(restore_lock.RestoreLock, "mark", mark)
        patched.setattr(restore_lock.RestoreLock, "release", _drop)
        with pytest.raises(Killed):
            restore_bundle(made, store_file, apply=True)

    assert record.read_bytes().strip()
    state, marker = restore_lock.restore_state(store_file)
    assert state == restore_lock.UNFINISHED
    assert marker is not None and marker["bundle"] == str(made)
    assert _run_cli(["doctor"], monkeypatch) == 1
    assert "a restore did not finish" in capsys.readouterr().out


def _drop(self: Any, *, clear: bool) -> None:
    """What a dead process leaves of a held lock: the file as it is, and
    nothing held."""
    from bettermemory import restore_lock

    restore_lock._HELD.pop(self._key, None)
    for fd in {self._fd, self._lock_fd}:
        os.close(fd)


def test_a_restore_that_cannot_write_its_record_changes_nothing(
    store_file: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory import restore_lock

    made = Path(create_backup(store_file)["bundle"])
    before = store_file.read_bytes()

    def full(fd: int, data: object) -> int:
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))

    with monkeypatch.context() as patched:
        patched.setattr(os, "write", full)
        report = restore_bundle(made, store_file, apply=True)
    assert report["status"] == "refused" and "cannot be written" in report["detail"]
    assert store_file.read_bytes() == before
    assert not restore_lock.lock_path(store_file).exists()


# ---------------------------------------------------------------------------
# A restore beside a store that is still in use
# ---------------------------------------------------------------------------


def test_a_restore_into_another_folder_does_not_take_the_keys_unasked(
    store_file: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    made = create_backup(store_file)["bundle"]
    _put(store_file, "gamma")
    peek = tmp_path / "peek"
    monkeypatch.setenv("BETTERMEMORY_DIR", str(peek))
    assert _run_cli(["backup", "restore", made], monkeypatch) == 3
    said = capsys.readouterr().out
    assert f"the store at {store_file} is still there" in said
    assert "--move-store" in said
    assert _run_cli(["backup", "restore", made, "--yes"], monkeypatch) == 1
    assert "stops saving" in capsys.readouterr().out
    assert not (peek / STORE_FILENAME).exists()
    _put(store_file, "delta")

    # What the refusal says to do instead: a copy opens and takes nothing.
    peek.mkdir(exist_ok=True)
    shutil.copy(Path(made) / STORE_FILENAME, peek)
    with Store.open_or_create(peek / STORE_FILENAME) as looked:
        assert not looked.has_key
        assert {m.body.strip() for m in looked.load_all()} == {"alpha", "beta"}
    _put(store_file, "epsilon")

    (peek / STORE_FILENAME).unlink()
    argv = ["backup", "restore", made, "--yes", "--move-store"]
    assert _run_cli(argv, monkeypatch) == 0
    assert f"{store_file} is still there: it opens for reading only now" in (
        capsys.readouterr().out
    )
    with Store.open_or_create(store_file) as old:
        assert not old.has_key


def test_a_move_waits_for_the_sessions_on_the_store_it_takes_the_keys_from(
    store_file: Path, tmp_path: Path
) -> None:
    from bettermemory import _daemon_client

    made = Path(create_backup(store_file)["bundle"])
    target = tmp_path / "elsewhere" / STORE_FILENAME
    state = tmp_path / "state"
    state.mkdir()
    daemon = _daemon_client.try_lock(_daemon_client.lock_file_for(state, store_file))
    assert daemon is not None
    try:
        report = restore_bundle(made, target, apply=True, state_dir=state)
    finally:
        _daemon_client.release_lock(daemon)
    assert report["status"] == "refused" and str(store_file) in report["detail"]
    with Store.open(store_file):
        report = restore_bundle(made, target, apply=True, state_dir=state)
    assert report["status"] == "refused" and str(store_file) in report["detail"]
    assert not target.exists()
    report = restore_bundle(made, target, apply=True, state_dir=state)
    assert report["status"] == "restored", report["detail"]


# ---------------------------------------------------------------------------
# A check that cannot run here
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("where", ["directory", "copy", "store", "deadline"])
def test_no_room_for_the_check_is_no_verdict_on_the_bundle(
    store_file: Path,
    where: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    from bettermemory.store_admission import StoreRefusedError

    made = create_backup(store_file)["bundle"]
    before = store_file.read_bytes()

    def full(*_: object, **__: object) -> None:
        if where == "store":
            error = sqlite3.OperationalError("database or disk is full")
            error.sqlite_errorcode = sqlite3.SQLITE_FULL
            raise error
        if where == "deadline":
            raise StoreRefusedError(store_file, "took too long", timed_out=True)
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))

    with monkeypatch.context() as patched:
        target = {
            "directory": "bettermemory.backup.tempfile.mkdtemp",
            "copy": "bettermemory.backup.shutil.copyfile",
        }.get(where, "bettermemory.store.Store.open")
        patched.setattr(target, full)
        assert _run_cli(["backup", "verify", made, "--json"], patched) == 2
        report = json.loads(capsys.readouterr().out)
        assert [p["problem"] for p in report["problems"]] == ["not_checked"]
        assert _run_cli(["backup", "restore", made, "--yes"], patched) == 1
        said = capsys.readouterr().out
        assert "cannot be checked here" in said and "nothing changed" in said
        assert ("TMPDIR" in said) == (where != "deadline")
    assert store_file.read_bytes() == before
    assert _run_cli(["backup", "restore", made, "--yes"], monkeypatch) == 0


# ---------------------------------------------------------------------------
# What a restore prints
# ---------------------------------------------------------------------------


def test_the_command_to_finish_a_restore_works_from_any_folder(
    store_file: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory import restore_lock

    made = Path(create_backup(store_file)["bundle"])
    monkeypatch.chdir(made.parent)
    _fail_after_the_swap(made.name, store_file, monkeypatch)
    marker = restore_lock.read_marker(store_file)
    assert marker is not None and marker["bundle"] == str(made)


def test_the_command_to_check_a_backup_is_quoted(
    store_file: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    argv = ["backup", "create", "--out", str(tmp_path / "my backups")]
    assert _run_cli(argv, monkeypatch) == 0
    [made] = (tmp_path / "my backups").iterdir()
    assert f"backup verify {shlex.quote(str(made))}" in capsys.readouterr().out


@pytest.mark.skipif(sys.platform == "win32", reason="needs symbolic links")
def test_a_restore_over_a_linked_store_says_where_the_store_is_now(
    store_file: Path,
    tmp_path: Path,
    keys_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    disk = tmp_path / "disk2"
    disk.mkdir()
    store_file.rename(disk / store_file.name)
    store_file.symlink_to(disk / store_file.name)
    made = create_backup(store_file)["bundle"]
    _put(store_file, "gamma")
    assert _run_cli(["backup", "restore", made, "--yes"], monkeypatch) == 0
    said = capsys.readouterr().out
    assert f"was a symbolic link to {disk / store_file.name}" in said
    bound = KeyRing(keys_dir, _store_id(store_file)).read_binding()
    assert bound == store_file and not store_file.is_symlink()
    assert f"-> {bound}" in said


# ---------------------------------------------------------------------------
# A backup after a rotation that was killed
# ---------------------------------------------------------------------------


def test_a_backup_after_a_killed_rotation_is_signed(
    store_file: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Killed between its commit and the rename of its new key, a rotation
    is finished by the store's next open; the nightly backup comes first."""
    from bettermemory import key_lifecycle

    with monkeypatch.context() as patched:
        patched.setattr(key_lifecycle, "finish_rotation", lambda *_: None)
        assert _run_cli(["key", "rotate", "--yes"], patched) == 0
    made = create_backup(store_file)
    assert made["warnings"] == [] and "mac" in made["manifest"]
    report = restore_bundle(Path(made["bundle"]), store_file, apply=True)
    assert report["status"] == "restored", report["detail"]
