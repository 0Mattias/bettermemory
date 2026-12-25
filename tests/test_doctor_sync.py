"""doctor's `sync` check, on what the native program notes of each sync."""

from __future__ import annotations

import json
from datetime import timedelta
from pathlib import Path
from typing import Any

import pytest

from bettermemory import native_program
from bettermemory.doctor_model import OK, WARN, Check, _Context
from bettermemory.doctor_sync import check_sync, read_sync
from bettermemory.models import utcnow
from bettermemory.store import Store

OWN, HUB, OLD = "1" * 64, "2" * 64, "3" * 64
LISTED = {
    "admin": OWN,
    "list_json": {
        "list": {
            "admin": OWN,
            "devices": [
                {"key": OWN, "name": "mac"},
                {"key": HUB, "name": "hub"},
                {"key": OLD, "name": "old"},
            ],
            "removed": [OLD],
            "revision": 3,
        },
        "signature": "5" * 128,
    },
    "removed_json": [],
}


@pytest.fixture
def store(memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Store:
    program = tmp_path / "bettermemory-native"
    program.write_bytes(b"")
    monkeypatch.setattr(native_program, "PROGRAM", program)
    store = Store(memory_dir)
    store.put_membership("device_list", LISTED)
    return store


def _notes(store: Store, **met: Any) -> None:
    for key, value in (
        ("sync_own", OWN),
        (f"sync_with:{HUB}", json.dumps(met)),
        (f"sync_with:{OLD}", json.dumps({"failed_at": "x", "why": "removed"})),
    ):
        store.conn.execute("INSERT OR REPLACE INTO meta VALUES (?, ?)", (key, value))
    store.conn.commit()


def _checked(store: Store) -> Check:
    return check_sync(_Context(cwd=None, sync=read_sync(store)))


def _ago(days: int) -> str:
    return (utcnow() - timedelta(days=days)).isoformat()


def test_a_store_that_is_not_paired_has_nothing_to_say(memory_dir: Path) -> None:
    check = _checked(Store(memory_dir))
    assert (check.status, check.summary) == (OK, "not paired with another device")


def test_a_sync_that_worked_is_ok(store: Store) -> None:
    _notes(store, at=_ago(1), same=True)
    check = _checked(store)
    assert check.status == OK, check
    assert check.summary == f"last synced {_ago(1)[:10]}"
    assert [device["name"] for device in check.details["devices"]] == ["hub"]


def test_a_device_that_an_earlier_list_removed_is_off(store: Store) -> None:
    """The device that keeps the list was put back to a backup, and its newer
    list has both again."""
    again = json.loads(json.dumps(LISTED))
    again["list_json"]["list"]["removed"] = []
    again["removed_json"] = [json.loads(json.dumps(LISTED["list_json"]))]
    store.put_membership("device_list", again)
    _notes(store, at=_ago(1), same=True)
    assert [device["name"] for device in _checked(store).details["devices"]] == ["hub"]
    again["removed_json"][0]["list"]["removed"] = [OWN]
    store.put_membership("device_list", again)
    assert "was taken off the list" in _checked(store).summary


@pytest.mark.parametrize(
    ("met", "said"),
    [
        ({}, "is paired and has not synced yet"),
        ({"at": 0, "held_back": "x"}, "is paired and has not synced yet"),
        ({"days": 20}, "last synced 20 days ago"),
        (
            {"days": 1, "failed_at": "2026-12-24T19:40:12+00:00", "why": "no route"},
            "the last sync with hub (2026-12-24) failed: no route",
        ),
        (
            {"days": 1, "held_back": 3, "held_back_there": 2},
            "5 memories forgotten on one device wait for your yes",
        ),
        ({"days": 1, "held_back": 1}, "1 memory forgotten on one device waits"),
    ],
)
def test_what_is_wrong_is_a_warning(
    store: Store, met: dict[str, Any], said: str
) -> None:
    days = met.pop("days", None)
    _notes(store, **({"at": _ago(days)} if days else {}), **met)
    check = _checked(store)
    assert check.status == WARN
    assert said in check.summary and check.remedy


def test_a_paired_store_without_the_program_is_told_of(
    store: Store, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _notes(store, at=_ago(1))
    monkeypatch.setattr(native_program, "PROGRAM", tmp_path / "none")
    check = _checked(store)
    assert check.status == WARN and "this install has no sync" in check.summary


def test_a_list_that_cannot_be_read_is_said(store: Store) -> None:
    store.conn.execute("UPDATE device_list SET list_json = '[]'")
    store.conn.commit()
    check = _checked(store)
    assert check.status == WARN and "cannot be read" in check.summary


def test_a_device_that_is_alone_on_the_list_is_told_nothing(store: Store) -> None:
    listed = json.loads(json.dumps(LISTED))
    listed["list_json"]["list"]["removed"] = [OLD, HUB]
    store.put_membership("device_list", listed)
    _notes(store, at=_ago(90))
    check = _checked(store)
    assert (check.status, check.details["devices"]) == (OK, []), check


def test_a_device_that_was_taken_off_the_list_is_told(store: Store) -> None:
    listed = json.loads(json.dumps(LISTED))
    listed["list_json"]["list"]["removed"] = [OLD, OWN]
    store.put_membership("device_list", listed)
    _notes(store, at=_ago(1))
    check = _checked(store)
    assert check.status == WARN and "taken off the list" in check.summary
