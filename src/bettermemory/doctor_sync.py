"""`bettermemory doctor`'s ``sync`` check: how a store stands with the owner's
other devices.

A sync is a command, so one that somebody has a scheduler run can fail for
weeks and nobody sees it. The native program notes in ``meta`` when this
store last synced with each device, what waits for the owner's yes and why
the last try failed (native `store::met`). `read_sync` takes that from the
store check's own open, and `check_sync` says what is wrong. Nothing is asked
of another device."""

from __future__ import annotations

import json
import sqlite3
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from typing import TYPE_CHECKING, Any

from .doctor_model import OK, WARN, Check, Finding, _from_findings, _not_checked
from .models import utcnow

if TYPE_CHECKING:
    from .doctor_model import _Context
    from .store import Store

#: The rows of ``meta``: one for each other device by its key, and this
#: device's own key.
_WITH = "sync_with:"
_OWN = "sync_own"

#: How long no sync with any device is nothing to speak of.
QUIET = timedelta(days=14)

_LIST = "`bettermemory device list` shows every device"


@dataclass(frozen=True)
class Device:
    """Another device on the list, and the last sync with it."""

    name: str
    synced_at: str | None = None
    failed_at: str | None = None
    why: str | None = None
    held_back: int = 0
    held_back_there: int = 0


@dataclass
class Sync:
    """What the store says of its syncs. No devices for one not paired."""

    devices: list[Device] = field(default_factory=list)
    is_paired: bool = False
    #: False once the list has this device no more.
    is_listed: bool = True
    #: Why nothing was read, when nothing was.
    failed: str | None = None


def _met(value: str) -> dict[str, Any]:
    try:
        met = json.loads(value)
    except ValueError:
        return {}
    return met if isinstance(met, dict) else {}


def _text(value: object) -> str | None:
    return value if isinstance(value, str) else None


def _count(value: object) -> int:
    return value if isinstance(value, int) else 0


def read_sync(store: Store) -> Sync:
    """What `check_sync` tells, from the store check's own open."""
    from .store_forget import is_paired

    try:
        if not is_paired(store.conn):
            return Sync()
        sql = "SELECT key, value FROM meta WHERE key = ? OR substr(key, 1, ?) = ?"
        meta = {
            str(row[0]): str(row[1])
            for row in store.conn.execute(sql, (_OWN, len(_WITH), _WITH))
        }
        row = store.conn.execute(
            "SELECT list_json, removed_json FROM device_list"
        ).fetchone()
        listed = json.loads(row[0])["list"]
        # What an earlier list removed stays off, also when the device that
        # keeps the list was put back to a backup.
        removed = set(listed["removed"])
        for earlier in json.loads(row[1]):
            removed |= set(earlier["list"]["removed"])
        own = meta.get(_OWN)
        keys = {device["key"] for device in listed["devices"]}
        is_listed = own is None or own in keys - removed
        gone = removed | {own}
        devices = []
        for device in listed["devices"]:
            if device["key"] in gone:
                continue
            met = _met(meta.get(_WITH + device["key"], "{}"))
            devices.append(
                Device(
                    str(device["name"]),
                    _text(met.get("at")),
                    _text(met.get("failed_at")),
                    _text(met.get("why")),
                    _count(met.get("held_back")),
                    _count(met.get("held_back_there")),
                )
            )
        return Sync(devices, is_paired=True, is_listed=is_listed)
    except (KeyError, TypeError, ValueError, sqlite3.Error) as exc:
        return Sync(failed=f"{type(exc).__name__}: {exc}")


def _age(at: str) -> timedelta | None:
    try:
        return utcnow() - datetime.fromisoformat(at)
    except (TypeError, ValueError):
        return None


def _findings(sync: Sync) -> list[Finding]:
    from .native_program import path

    out: list[Finding] = []
    if path() is None:
        out.append(
            Finding(
                WARN,
                "this store syncs with your other devices, but this install has no "
                "sync: nothing goes to them, and nothing can be forgotten here",
                "install the release of bettermemory for your system again",
            )
        )
    if not sync.is_listed:
        out.append(
            Finding(
                WARN,
                "this device was taken off the list of your devices and syncs with "
                "none of them",
                "to pair it again, run `bettermemory device reset` and `bettermemory "
                "device join` here",
            )
        )
        return out
    if not sync.devices:
        return out
    for device in sync.devices:
        if device.failed_at is not None:
            out.append(
                Finding(
                    WARN,
                    f"the last sync with {device.name} ({device.failed_at[:10]}) "
                    f"failed: {device.why}",
                    "run `bettermemory sync now` with that device again once this is "
                    f"fixed; {_LIST}",
                )
            )
        held = device.held_back + device.held_back_there
        if held:
            out.append(
                Finding(
                    WARN,
                    f"{held} memor{'y' if held == 1 else 'ies'} forgotten on one "
                    f"device wait{'s' if held == 1 else ''} for your yes before the "
                    f"other forgets too ({device.name})",
                    "run `bettermemory sync now` with that device in a terminal",
                )
            )
    synced = [device.synced_at for device in sync.devices if device.synced_at]
    ages = [age for age in map(_age, synced) if age is not None]
    if not synced:
        out.append(
            Finding(
                WARN,
                "this store is paired and has not synced yet",
                "run `bettermemory sync now TARGET`, with what you would give ssh",
            )
        )
    elif ages and min(ages) > QUIET:
        out.append(
            Finding(
                WARN,
                f"this store last synced {min(ages).days} days ago",
                f"run `bettermemory sync now TARGET`; {_LIST}",
            )
        )
    return out


def check_sync(ctx: _Context) -> Check:
    """What is wrong with the syncs of a paired store."""
    from .store import STORE_FILENAME

    sync = ctx.sync
    if sync is None:
        if ctx.directory is not None and not (ctx.directory / STORE_FILENAME).exists():
            return Check("sync", OK, "no store yet")
        return _not_checked(
            "sync", "the store was not opened", "fix the store check first"
        )
    if sync.failed is not None:
        return _not_checked(
            "sync",
            f"the store's device list cannot be read: {sync.failed}",
            "run `bettermemory device list`",
        )
    if not sync.is_paired:
        return Check("sync", OK, "not paired with another device")
    synced = sorted(d.synced_at for d in sync.devices if d.synced_at)
    return _from_findings(
        "sync",
        _findings(sync),
        ok_summary=(
            f"last synced {synced[-1][:10]}"
            if synced
            else "no other device is on this store's list"
        ),
        details={
            "devices": [
                {
                    "name": d.name,
                    "synced_at": d.synced_at,
                    "failed_at": d.failed_at,
                    "why": d.why,
                    "held_back": d.held_back,
                    "held_back_there": d.held_back_there,
                }
                for d in sync.devices
            ]
        },
    )


__all__ = ["Device", "Sync", "check_sync", "read_sync"]
