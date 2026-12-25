"""A forget and a prune in a store that syncs, handed to the native program.

The program itself is tested with this build's `memory_remove` in
`native/crates/bettermemory-core/tests/forget_commands.rs`. Here a stand-in
answers with the lines it writes there."""

from __future__ import annotations

import asyncio
import json
import subprocess
import threading
from collections.abc import Callable
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from bettermemory import native_program
from bettermemory.cli import tombstones
from bettermemory.config import Config
from bettermemory.store import NotFoundError, Store
from bettermemory.store_forget import HELD, forget_everywhere, is_paired
from bettermemory.store_schema import PairedStoreError

LISTED = {
    "admin": "1" * 64,
    "list_json": {
        "list": {"admin": "1" * 64, "revision": 1},
        "signature": "5" * 128,
    },
    "removed_json": [],
}
NEVER_HELD = "01J00000000000000000000000"

Answer = Callable[[list[str]], tuple[int, bytes]]


@pytest.fixture
def store(memory_dir: Path) -> Store:
    return Store(memory_dir)


@pytest.fixture
def program(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> SimpleNamespace:
    """An installed program whose answer a test sets, and what it was asked."""
    file = tmp_path / "bettermemory-native"
    file.write_bytes(b"")
    monkeypatch.setattr(native_program, "PROGRAM", file)
    of = SimpleNamespace(asked=[], answer=None)

    def run(args: list[str], **how: Any) -> subprocess.CompletedProcess[bytes]:
        assert args[0] == str(file)
        assert how["stdin"] == subprocess.DEVNULL and how["timeout"] > 0
        of.asked.append(args[1:])
        code, said = of.answer
        return subprocess.CompletedProcess(args, code, said, b"one line\nthe last\n")

    monkeypatch.setattr(subprocess, "run", run)
    return of


def _paired(store: Store) -> str:
    kept = store.write(content="kept", scopes=["x"])
    store.put_membership("device_list", LISTED)
    return kept.id


def _forgot(ids: list[str]) -> tuple[int, bytes]:
    said = {"cleared": True, "forgotten": ids, "rows": 3, "unlinked": [NEVER_HELD]}
    return 0, json.dumps(said).encode()


def _refused(name: str, why: str) -> tuple[int, bytes]:
    return 1, json.dumps({"refused": name, "why": why}).encode()


def test_the_program_forgets_in_the_store_that_is_open(
    store: Store, program: SimpleNamespace
) -> None:
    kept = _paired(store)
    program.answer = _forgot([kept])
    done = store.forget([kept, kept], session="s1")
    assert (done.ids, done.rows, done.unlinked) == ((kept,), 3, (NEVER_HELD,))
    assert done.cleared
    place = ["--store", str(store.path), "--keys", str(store.keys_dir)]
    assert program.asked == [
        ["sync", "forget", "--json", *place, "--session", "s1", kept]
    ]
    store.forget([NEVER_HELD], missing_ok=True)
    assert program.asked[1][-2:] == ["--missing-ok", NEVER_HELD]
    # Nothing is done here as well: this build could not tell the others.
    assert store.has_memory(kept)


def test_a_store_that_did_sync_needs_the_program_too(
    store: Store,
    program: SimpleNamespace,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    kept = _paired(store)
    store.delete_membership("device_list", {"admin": LISTED["admin"]})
    assert not is_paired(store.conn)
    program.answer = _forgot([kept])
    assert store.forget([kept]).cleared
    assert len(program.asked) == 1
    left: dict[str, list[str]] = dict.fromkeys(
        ["beside", "unheard", "waits_for", "apart"], []
    )
    said = {**left, "forgotten": [kept], "stopped": None, "cleared": False}
    program.answer = (0, json.dumps({**said, "failed": "disk full"}).encode())
    _prunes(store, monkeypatch, dry_run=False, json_out=False)
    out = capsys.readouterr().out
    assert "Deleted 1 tombstone(s) older than 7 days:\n" in out
    assert "could not be cleared of what was deleted (disk full)" in out


def test_why_the_files_were_not_cleared_is_passed_on(
    store: Store, program: SimpleNamespace
) -> None:
    kept = _paired(store)
    said = {"cleared": False, "forgotten": [kept], "rows": 3, "unlinked": []}
    for failed, residue in ((None, HELD), ("disk full", "disk full")):
        program.answer = (0, json.dumps({**said, "failed": failed}).encode())
        assert store.forget([kept]).residue == residue


def test_a_store_that_does_not_sync_needs_no_program(
    store: Store, program: SimpleNamespace
) -> None:
    gone = store.write(content="gone", scopes=["x"])
    assert store.forget([gone.id]).ids == (gone.id,)
    assert program.asked == []


@pytest.mark.parametrize(
    ("answer", "raises", "why"),
    [
        (_refused("NotFoundError", f"there is no memory {NEVER_HELD}"), KeyError, None),
        (_refused("CopiesHeldError", "forget that one first"), ValueError, "that one"),
        (_refused("NotOpened", "there is no store at /a"), OSError, "no store at /a"),
        ((3, b""), OSError, "status 3 and no answer: the last$"),
        ((0, b"[]"), OSError, "no answer"),
    ],
)
def test_what_the_program_refuses_is_raised_as_the_store_does(
    store: Store,
    program: SimpleNamespace,
    answer: tuple[int, bytes],
    raises: type[Exception],
    why: str | None,
) -> None:
    kept = _paired(store)
    program.answer = answer
    with pytest.raises(raises, match=why) as refused:
        store.forget([kept, NEVER_HELD])
    if raises is KeyError:
        assert isinstance(refused.value, NotFoundError)
        assert refused.value.args == (NEVER_HELD,)


def test_a_program_that_hangs_is_given_up_on(
    store: Store,
    program: SimpleNamespace,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    kept = _paired(store)

    def hangs(args: list[str], **how: Any) -> None:
        raise subprocess.TimeoutExpired(args, how["timeout"])

    monkeypatch.setattr(subprocess, "run", hangs)
    with pytest.raises(native_program.GaveUpError, match="did not come to an end"):
        store.forget([kept])
    monkeypatch.setattr(
        tombstones, "cli_context", lambda: SimpleNamespace(store=store, config=Config())
    )
    with pytest.raises(SystemExit):
        tombstones._cli_tombstones_prune(
            older_than_days=7, dry_run=False, json_out=False, parser=None
        )
    assert "What it pruned before stays pruned" in capsys.readouterr().err
    # One that was stopped once its forget was written did forget it.
    signed = {"memory_id": kept, "at": "2026-12-22T01:02:03Z"}
    signed |= {"device": "1" * 64, "signature": "5" * 128}
    store.put_membership("forget", signed)
    done = store.forget([kept])
    assert done.ids == (kept,) and not done.cleared


@pytest.mark.parametrize("text", ["-x", "--missing-ok", "", "nope"])
def test_a_text_that_is_no_id_does_not_reach_the_program(
    store: Store, program: SimpleNamespace, text: str
) -> None:
    _paired(store)
    with pytest.raises(NotFoundError):
        store.forget([text])
    assert program.asked == []


async def test_a_server_answers_others_while_the_program_works(
    store: Store, program: SimpleNamespace, monkeypatch: pytest.MonkeyPatch
) -> None:
    kept = _paired(store)
    others = threading.Event()

    def works(args: list[str], **how: Any) -> subprocess.CompletedProcess[bytes]:
        # It is done only once somebody else was answered.
        assert others.wait(20)
        return subprocess.CompletedProcess(args, *_forgot([kept]), b"")

    monkeypatch.setattr(subprocess, "run", works)
    asked = asyncio.create_task(forget_everywhere(store, kept, session=None))
    await asyncio.sleep(0)
    others.set()
    assert (await asked).ids == (kept,)


def test_a_batch_forgets_nothing_in_a_store_that_syncs(
    store: Store, program: SimpleNamespace
) -> None:
    kept = _paired(store)
    with store._transaction(), pytest.raises(PairedStoreError, match="inside a batch"):
        store.forget([kept])
    assert program.asked == []


def _prunes(
    store: Store, monkeypatch: pytest.MonkeyPatch, *, dry_run: bool, json_out: bool
) -> None:
    monkeypatch.setattr(
        tombstones, "cli_context", lambda: SimpleNamespace(store=store, config=Config())
    )
    tombstones._cli_tombstones_prune(
        older_than_days=7, dry_run=dry_run, json_out=json_out, parser=None
    )


def test_a_prune_says_what_it_leaves(
    store: Store,
    program: SimpleNamespace,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    kept = _paired(store)
    said: dict[str, Any] = {
        "beside": ["B"],
        "cleared": False,
        "failed": None,
        "forgotten": [kept],
        "stopped": None,
        "unheard": ["U", "V"],
        "waits_for": ["hub", "laptop"],
        "apart": ["laptop"],
    }
    program.answer = (0, json.dumps(said).encode())
    _prunes(store, monkeypatch, dry_run=False, json_out=False)
    out = capsys.readouterr().out
    assert "last sync with laptop left the two apart" in out
    assert "last sync with hub" not in out
    assert "Deleted 1 tombstone(s) older than 7 days, on your other devices too" in out
    assert f"  {kept}\n" in out
    assert "Kept 2 until every device has heard" in out and "hub, laptop." in out
    assert "Kept 1, since" in out and "still in its files" in out
    assert program.asked[0][:2] == ["sync", "prune"]
    assert program.asked[0][-2:] == ["--older-than", "7"]
    _prunes(store, monkeypatch, dry_run=True, json_out=True)
    report = json.loads(capsys.readouterr().out)
    assert report["would_delete"] == [kept] and report["kept_unheard"] == ["U", "V"]
    assert report["freed_space_cleared"] is False
    assert program.asked[1][-1] == "--dry-run"
    program.answer = (1, json.dumps({**said, "stopped": "it is locked"}).encode())
    with pytest.raises(SystemExit):
        _prunes(store, monkeypatch, dry_run=False, json_out=False)
    told = capsys.readouterr()
    assert "Deleted 1 tombstone" in told.out
    assert "stopped part way (it is locked)" in told.err
    none: dict[str, Any] = {
        **dict.fromkeys(["beside", "forgotten", "unheard", "waits_for", "apart"], []),
        "cleared": True,
        "stopped": None,
    }
    program.answer = (0, json.dumps(none).encode())
    _prunes(store, monkeypatch, dry_run=False, json_out=False)
    assert capsys.readouterr().out == "No tombstones older than 7 days.\n"


def test_a_store_paired_during_a_prune_is_told_plainly(
    store: Store,
    program: SimpleNamespace,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    def paired_since(*_args: object) -> None:
        raise PairedStoreError("this store syncs")

    monkeypatch.setattr(store, "prune_tombstones", paired_since)
    with pytest.raises(SystemExit):
        _prunes(store, monkeypatch, dry_run=False, json_out=False)
    assert "prune: this store syncs. Run it again" in capsys.readouterr().err


def test_what_an_earlier_prune_left_stays_in_a_store_that_syncs(
    store: Store,
    program: SimpleNamespace,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    gone = store.write(content="gone", scopes=["x"])
    store.tombstone(gone.id, reason="x")
    store.delete_tombstone(gone.id)
    _paired(store)
    assert store.forget_pruned() == []
    assert program.asked == []
    said = {"beside": [], "cleared": True, "forgotten": [], "stopped": None}
    said |= {"unheard": [], "waits_for": []}
    program.answer = (0, json.dumps(said).encode())
    _prunes(store, monkeypatch, dry_run=False, json_out=False)
    out = capsys.readouterr().out
    assert (
        "text of 1 memories" in out and f"bettermemory sync forget {gone.id}\n" in out
    )
