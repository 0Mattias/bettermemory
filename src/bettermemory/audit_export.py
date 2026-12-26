"""The signed log as an audit trail: `bettermemory log export`.

The log is the store's own receipt of every change and every telemetry
event (``bettermemory.log``), but it could be read only as a verdict
(`log verify`), as the membership rows of one record (`project why`) or
through raw sqlite3. None of those is something a SIEM ingests. This
module turns the log into JSON Lines, one object per row, in seq order,
so an auditor can ship who changed what and when to the tools a team
already watches, incrementally and without shipping the memories
themselves.

The line schema (``bettermemory.audit/1``), one JSON object per row:

* ``schema``: ``"bettermemory.audit/1"``;
* ``store_id``: the store the row belongs to, so one index can hold the
  exports of many stores;
* ``seq``, ``ts`` (the row's stamp, UTC ISO 8601 with a ``Z``),
  ``session`` (the row's session column, or null) and ``kind``;
* ``class``: ``mutation`` (a row the fold applies to a table, membership
  tables included), ``control`` (`store_created`, `rekey`, `migrate_v8`,
  `store_restored` and the capture rows), ``membership`` (the membership observability
  rows) or ``telemetry`` (everything else);
* ``actor``: the actor block the row itself carries (a telemetry row's
  ``actor``), or null;
* ``record_actor``: the actor a put row's record names (``memory.actor``
  on a `memory_put`, ``tombstone.actor`` on a `tombstone_put`), or null.
  It says who wrote the record, which on a put written by a verify or a
  corroboration is not who caused this row; that row's telemetry twin
  carries the caller as ``actor``;
* ``record_ids``: the memory, tombstone and episode ids the row names
  (`record_ids` says how each kind is read), possibly empty;
* ``payload``: the row's payload, its free text redacted unless
  ``--include-bodies`` (below);
* ``mac`` and ``prev_mac``: the row's MAC and the MAC it is chained to,
  hex, exactly as the log holds them. A consumer that keeps the last
  MAC it saw can check the next export's first ``prev_mac`` against it;
* ``key_fingerprint``: the fingerprint of the key the row's segment is
  signed with, by the map `log verify` checks the log under
  (`log.RowCheck`); null in a segment whose rekey row names no key;
* ``verified``: the row's MAC recomputed under that key and compared,
  true or false; null when this host does not hold the key. A row whose
  payload `Store.forget` replaced (``{"erased": true}``, or an event less
  its free text) is true while it carries the MAC and the payload the
  signed ``erased`` row names for it (`log.row_stands`);
* ``mac_check``: the same with its reason, so that tampering and what
  cannot be told are never one value. ``ok`` (``verified`` true);
  ``mismatch`` (false): the row was changed. The other two are null in
  ``verified``. ``foreign_segment``: rows under a key this host never held
  that follow rows this host signed, which only somebody without the key
  appends, so they are tampering too. ``key_not_held``: rows from before
  this host's history of the store, or under a key whose file is gone,
  which nothing here can judge.

``verified`` is a per-row check and nothing more: it does not see a
deleted tail, a row missing from the middle (the ``prev_mac`` link
does), or a table that differs from the log. `log verify` is still the
verdict; the export is the trail.

Redaction. By default every string under a free-text field name
(`REDACTED_FIELDS`: bodies, takeaways, removal reasons, notes, the
user's quoted words, conflict summaries and claims, and the pieces of
bodies and replies the telemetry rows carry: a recall's or a miss's hit
snippets, a use's claim excerpts, a refused write's claim phrases), at
any depth of the payload, becomes
``{"sha256": <hex of its UTF-8>, "len": <characters>}``.
A list of strings under such a name becomes a list of those. The hash
lets a consumer see that two rows carry the same text, and a body it
already holds be matched, without the text leaving the host. The name of
an 8.x memory file, which a put of an imported record keeps, holds the
first words of its body: it is exported as its date and id
(`redact_filename`). Ids,
scopes, timestamps, provenance, paths, repository and branch names stay
as they are: they are what an audit is about. Queries are redacted in
the log itself (`events.redact_query`) and that stand-in passes through
as stored; a query that is still text (a row written some other way) is
redacted here like a body. A payload that is not a JSON object is
redacted whole. With
``include_bodies`` every payload is exported as the log holds it, every
version of every body included, which makes the output as sensitive as
the store file. Without it the login of a repository's address
(``https://user:token@host/...``), which an earlier build kept, is cut.

Streaming. The rows are read through one cursor inside one read
transaction, so the export is a consistent snapshot even while the
daemon writes, and is never held in memory: each line is written as its
row is read. The segment map is the only thing read up front, from the
rekey rows alone (an indexed lookup). The output is deterministic: the
same log gives the same bytes, with nothing time-dependent in a line, so
two exports of one range can be compared with ``cmp``.

Incremental. A cursor (`Cursor`) names the last row an export covered by
its seq and its MAC (``<seq>:<mac>``, `ExportSummary.cursor`, or the
``seq`` and ``mac`` of the last line shipped). The next export goes on
after that row, and only where the log still holds it: after a restore or a
cut tail the seq alone may name a newer row, and the rows between would be
skipped with nothing to say so. `StaleCursorError` ends such an export
before its first line. ``since_seq`` and ``until_seq`` are plain bounds, for
a range somebody picks by hand.
"""

from __future__ import annotations

import hashlib
import json
import re
import sqlite3
from collections.abc import Callable, Collection, Iterator, Mapping
from dataclasses import dataclass
from datetime import timezone
from pathlib import Path
from typing import Any, NamedTuple

from .erasure import REDACTED_FIELDS, record_ids
from .log import (
    CONTROL_KINDS,
    MAX_SEQ,
    LogRow,
    RowCheck,
    history_replaced_kind,
    history_replaced_row,
    read_snapshot,
    same_mac,
)
from .origin_remote import without_login
from .store import MEMBERSHIP_EVENT_KINDS, MUTATION_KINDS, Store
from .time_utils import isoformat_utc, parse_event_ts

AUDIT_SCHEMA = "bettermemory.audit/1"

# The deepest nesting a payload is exported as parsed JSON: a dict or a
# list inside 127 others (the outermost is level 1, as `nests_deeper_than`
# counts). The store writes a few levels; deeper text only
# a hand edit writes, and it is exported as its text. The bound is the
# export's own, not the parser's: Python 3.14's parser limits recursion by
# stack use rather than by a count, so it parses a payload 100,000 levels
# deep that 3.11 to 3.13 refuse, and encoding that payload, or an `actor`
# block taken from it, then overflows the stack. Every Python exports the
# same line for the same row.
MAX_PAYLOAD_DEPTH = 128

# What the check of a row's MAC found, the line's ``mac_check`` (the module
# docstring). The middle two are tampering; the last says nothing either way.
MAC_OK = "ok"
MAC_MISMATCH = "mismatch"
MAC_FOREIGN = "foreign_segment"
MAC_NOT_CHECKED = "key_not_held"

CLASS_MUTATION = "mutation"
CLASS_CONTROL = "control"
CLASS_MEMBERSHIP = "membership"
CLASS_TELEMETRY = "telemetry"

_ACTOR_RECORDS = {"memory_put": "memory", "tombstone_put": "tombstone"}


def row_class(kind: str) -> str:
    """The class a row of ``kind`` belongs to (see the module docstring)."""
    if kind in MUTATION_KINDS:
        return CLASS_MUTATION
    if kind in CONTROL_KINDS:
        return CLASS_CONTROL
    if kind in MEMBERSHIP_EVENT_KINDS:
        return CLASS_MEMBERSHIP
    return CLASS_TELEMETRY


def redact_text(text: str) -> dict[str, Any]:
    """The stand-in a redacted string is exported as: the SHA-256 of its
    UTF-8 bytes and its length in characters, as `events.redact_query`
    counts a query's."""
    digest = hashlib.sha256(text.encode("utf-8", errors="surrogatepass")).hexdigest()
    return {"sha256": digest, "len": len(text)}


#: The fields that hold the name of an 8.x memory file, which starts with
#: the first words of its body: a put's ``filename``, an import's
#: ``source``, a quarantine entry's ``name``.
_FILE_FIELDS = frozenset({"filename", "name", "source"})

_FILE_NAME = re.compile(
    r"(?P<date>\d{4}-\d{2}-\d{2}-).+?(?P<id>-[0-7][0-9a-hjkmnp-tv-z]{25})?"
    r"(?P<end>(?:\.[0-9A-HJKMNP-TV-Z]{26})?(?:\.tombstone)?\.md)",
    re.DOTALL,
)


def redact_filename(name: str) -> str:
    """An 8.x memory file's name or path less the words of the body in it:
    the date and the id stay. Any other string as it is."""
    head, slash, last = name.rpartition("/")
    found = _FILE_NAME.fullmatch(last)
    if found is None:
        return name
    kept = f"{found['date']}[redacted]{found['id'] or ''}{found['end']}"
    return f"{head}{slash}{kept}"


def _redact_field(value: Any) -> Any:
    if isinstance(value, str):
        return redact_text(value)
    if isinstance(value, list):
        return [_redact_field(item) for item in value]
    if isinstance(value, dict):
        return redact_payload(value)
    return value


def _redact_named(key: str, value: Any) -> Any:
    if key in REDACTED_FIELDS:
        return _redact_field(value)
    if key in _FILE_FIELDS and isinstance(value, str):
        return redact_filename(value)
    return redact_payload(value)


def redact_payload(value: Any) -> Any:
    """``value`` with every string under a `REDACTED_FIELDS` name, at any
    depth, replaced by `redact_text`, and the words of a body taken out of an
    8.x file's name (`redact_filename`); everything else as it is."""
    if isinstance(value, dict):
        return {key: _redact_named(key, item) for key, item in value.items()}
    if isinstance(value, list):
        return [redact_payload(item) for item in value]
    return value


def _without_logins(value: Any) -> Any:
    """``value`` less the login of an address in it: a repository's, in a
    row from before the capture cut it (`origin_remote.without_login`)."""
    if isinstance(value, dict):
        return {key: _without_logins(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_without_logins(item) for item in value]
    return without_login(value) if isinstance(value, str) else value


def nests_deeper_than(value: Any, limit: int) -> bool:
    """Whether ``value`` holds a dict or a list inside more than ``limit``
    levels of them (the outermost is level 1). Walked with a stack of its
    own, so a value nested past what recursion reaches is measured too."""
    stack: list[tuple[Any, int]] = [(value, 1)]
    while stack:
        item, depth = stack.pop()
        if isinstance(item, dict):
            children: Collection[Any] = item.values()
        elif isinstance(item, list):
            children = item
        else:
            continue
        if depth > limit:
            return True
        stack.extend((child, depth + 1) for child in children)
    return False


def row_actor(payload: Any) -> dict[str, Any] | None:
    """The actor block a row carries itself (a telemetry row's
    ``actor``), or None."""
    if isinstance(payload, dict):
        actor = payload.get("actor")
        if isinstance(actor, dict):
            return actor
    return None


def record_actor(kind: str, payload: Any) -> dict[str, Any] | None:
    """The actor the record of a `memory_put` or `tombstone_put` names,
    or None."""
    name = _ACTOR_RECORDS.get(kind)
    if name is None or not isinstance(payload, dict):
        return None
    record = payload.get(name)
    if not isinstance(record, dict):
        return None
    actor = record.get("actor")
    return actor if isinstance(actor, dict) else None


def utc_ts(value: str) -> str:
    """A row's stamp as UTC ISO 8601 with a ``Z``. The store writes that
    shape already, and such a stamp is kept byte for byte; an imported
    v8 event may carry an offset or none (read as UTC), and is rendered
    in UTC. A stamp that does not parse is kept as stored."""
    parsed = parse_event_ts(value)
    if parsed is None or value.endswith("Z"):
        return value
    return isoformat_utc(parsed.astimezone(timezone.utc))


def dumps_line(line: Mapping[str, Any]) -> str:
    """One export line's text, newline included: sorted keys, no
    whitespace, ASCII only (a terminal or pipe in any locale can carry
    it, and every JSON reader decodes the escapes)."""
    return json.dumps(line, sort_keys=True, separators=(",", ":")) + "\n"


@dataclass(frozen=True)
class ExportSummary:
    """What one export wrote. ``cursor`` is the next run's ``--since``: the
    last row the export covered, whether or not a kind filter let it
    through. ``through_seq`` is its seq, never behind the ``since_seq`` the
    export was given. ``log_last_seq`` is the log's last row when the
    export read it (None for an empty log)."""

    store_id: str
    rows: int
    first_seq: int | None
    last_seq: int | None
    through_seq: int
    cursor: str
    log_last_seq: int | None
    include_bodies: bool

    def to_dict(self) -> dict[str, Any]:
        return {
            "store_id": self.store_id,
            "rows": self.rows,
            "first_seq": self.first_seq,
            "last_seq": self.last_seq,
            "through_seq": self.through_seq,
            "cursor": self.cursor,
            "log_last_seq": self.log_last_seq,
            "include_bodies": self.include_bodies,
        }


#: The cursor before a log's first row.
CURSOR_START = "0"

_CURSOR = re.compile(r"(?P<seq>[1-9][0-9]{0,18}):(?P<mac>[0-9a-f]{64})")


class Cursor(NamedTuple):
    """The last row an export covered; seq 0 and no MAC before the first."""

    seq: int
    mac: str

    def __str__(self) -> str:
        return f"{self.seq}:{self.mac}" if self.seq else CURSOR_START


def parse_cursor(text: str) -> Cursor:
    """``<seq>:<mac>`` or ``0``; ValueError for anything else."""
    if text == CURSOR_START:
        return Cursor(0, "")
    found = _CURSOR.fullmatch(text)
    if found is None or int(found["seq"]) > MAX_SEQ:
        raise ValueError(
            f"a cursor is {CURSOR_START}, or a row's seq and its 64-digit mac "
            "joined by a colon, as the last export gave it"
        )
    return Cursor(int(found["seq"]), found["mac"])


class StaleCursorError(ValueError):
    """The log does not hold the row the cursor names. ``log_last_seq`` is
    where the log ends."""

    def __init__(self, cursor: Cursor, log_last_seq: int) -> None:
        self.cursor = cursor
        self.log_last_seq = log_last_seq
        super().__init__(
            f"the log ends at seq {log_last_seq}, before the row at seq "
            f"{cursor.seq} that the cursor names"
            if log_last_seq < cursor.seq
            else f"the log holds another row at seq {cursor.seq} than the one the "
            "cursor names"
        )


def _row_through(conn: sqlite3.Connection, seq: int) -> Cursor:
    """The log's last row up to ``seq``."""
    row = conn.execute(
        "SELECT seq, mac FROM log WHERE seq > 0 AND seq <= ? ORDER BY seq DESC LIMIT 1",
        (seq,),
    ).fetchone()
    return Cursor(0, "") if row is None else Cursor(int(row[0]), str(row[1]))


def _select(
    since_seq: int, until_seq: int | None, kinds: Collection[str] | None
) -> tuple[str, list[Any]]:
    sql = "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log WHERE seq > ?"
    params: list[Any] = [int(since_seq)]
    if until_seq is not None:
        sql += " AND seq <= ?"
        params.append(int(until_seq))
    if kinds is not None:
        names = sorted(set(kinds))
        sql += f" AND kind IN ({', '.join('?' for _ in names)})"
        params.extend(names)
    return sql + " ORDER BY seq", params


def _audit_lines(
    store: Store,
    *,
    since_seq: int,
    until_seq: int | None,
    kinds: Collection[str] | None,
    include_bodies: bool,
) -> Iterator[dict[str, Any]]:
    """The export's lines, one per row, read through one cursor. The
    caller holds the read snapshot."""
    conn = store.conn
    check = RowCheck(
        conn, keyring=store.keyring, current_fingerprint=store.key_fingerprint
    )
    store_id = store.store_id
    sql, params = _select(since_seq, until_seq, kinds)
    for seq, ts, session, kind, text, prev_mac, mac in conn.execute(sql, params):
        seq = int(seq)
        ts = str(ts)
        session = None if session is None else str(session)
        kind = str(kind)
        text = str(text)
        prev_mac = str(prev_mac)
        mac = str(mac)
        row = LogRow(seq, ts, session, kind, text, prev_mac, mac)
        segment = check.segment(seq)
        verified = check.stands(row)
        if verified is not None:
            mac_check = MAC_OK if verified else MAC_MISMATCH
        elif segment is not None and segment.foreign:
            mac_check = MAC_FOREIGN
        else:
            mac_check = MAC_NOT_CHECKED
        # A payload the store wrote is canonical JSON a few levels deep.
        # Text that is not JSON, or JSON nested past `MAX_PAYLOAD_DEPTH`
        # (or past what the parser or the redaction walk recurses
        # through), only a hand edit writes: it is exported as its text
        # (redacted whole by default), so one edited row reads as one
        # unverified line and never ends the export there, which would
        # blind every run after it as well.
        try:
            payload: Any = json.loads(text)
        except (ValueError, RecursionError):
            payload = None
            parsed = False
        else:
            parsed = not nests_deeper_than(payload, MAX_PAYLOAD_DEPTH)
            if not parsed:
                payload = None
        if include_bodies:
            exported: Any = payload if parsed else text
        elif isinstance(payload, dict):
            try:
                exported = _without_logins(redact_payload(payload))
            except RecursionError:
                exported = redact_text(text)
        else:
            exported = redact_text(text)
        yield {
            "schema": AUDIT_SCHEMA,
            "store_id": store_id,
            "seq": seq,
            "ts": utc_ts(ts),
            "session": session,
            "kind": kind,
            "class": row_class(kind),
            "actor": row_actor(payload),
            "record_actor": record_actor(kind, payload),
            "record_ids": record_ids(kind, payload),
            "payload": exported,
            "mac": mac,
            "prev_mac": prev_mac,
            "key_fingerprint": (segment.key_fingerprint or None) if segment else None,
            "verified": verified,
            "mac_check": mac_check,
        }


def export(
    store: Store,
    write: Callable[[str], object],
    *,
    since_seq: int = 0,
    until_seq: int | None = None,
    kinds: Collection[str] | None = None,
    include_bodies: bool = False,
    after: Cursor | None = None,
) -> ExportSummary:
    """Write the export's lines to ``write``, one call per line, in seq
    order: the rows after ``since_seq`` up to and including
    ``until_seq`` (the log's end when None), of ``kinds`` when given.
    ``after`` takes the place of ``since_seq``, and raises
    `StaleCursorError`, nothing written, where the log does not hold its
    row. Read-only: one read transaction, rolled back."""
    if after is not None:
        since_seq = after.seq
    if since_seq < 0:
        raise ValueError("since_seq must be 0 or more")
    if until_seq is not None and until_seq < since_seq:
        raise ValueError("until_seq must be at least since_seq")
    if max(since_seq, until_seq or 0) > MAX_SEQ:
        raise ValueError(f"a seq is at most {MAX_SEQ}")
    rows = 0
    first_seq: int | None = None
    last_seq: int | None = None
    with read_snapshot(store.conn):
        raw = store.conn.execute("SELECT MAX(seq) FROM log").fetchone()[0]
        log_last_seq = None if raw is None else int(raw)
        if after is not None and after.seq:
            held = _row_through(store.conn, after.seq)
            if held.seq != after.seq or not same_mac(held.mac, after.mac):
                raise StaleCursorError(after, log_last_seq or 0)
        for line in _audit_lines(
            store,
            since_seq=since_seq,
            until_seq=until_seq,
            kinds=kinds,
            include_bodies=include_bodies,
        ):
            write(dumps_line(line))
            rows += 1
            if first_seq is None:
                first_seq = int(line["seq"])
            last_seq = int(line["seq"])
        through = since_seq
        if log_last_seq is not None:
            end = log_last_seq if until_seq is None else min(until_seq, log_last_seq)
            through = max(since_seq, end)
        cursor = str(_row_through(store.conn, through))
    return ExportSummary(
        store_id=store.store_id,
        rows=rows,
        first_seq=first_seq,
        last_seq=last_seq,
        through_seq=through,
        cursor=cursor,
        log_last_seq=log_last_seq,
        include_bodies=include_bodies,
    )


def rewinds_across(
    keys_dir: Path, store_id: str, since_seq: int
) -> list[dict[str, Any]]:
    """The restores recorded for `store_id` (`backup.restore_record_path`)
    that rewound the log across `since_seq`: from a head at or past it to
    one below it, ``{kind, restored_at, from_seq, to_seq, seq}`` each,
    `kind` the row that says so (`log.HISTORY_REPLACED`: a restore, or a
    history `log accept-history` accepted, whose entry rewinds the same
    way from the head it replaced to the log's end) and `seq` that row's
    seq when the entry names it (`log.history_replaced_row`).

    A restore to an older bundle hands the seqs after the bundle's head to
    new rows. An export cursor taken before it, past that head, names a
    row the log no longer holds; once the log grows past the cursor again,
    `export` reads on from it and the new rows between the restored head
    and the cursor are never exported, with nothing to say so (the cursor
    is a seq, not a row). The record beside the head is what knows: a
    cursor inside a rewound range may predate the restore. It may also
    have been taken after it, in which case the rows were exported, and
    the caller's warning says so; only a cursor that carried the row's
    MAC could tell the two apart. The log ended at the later of the head
    the restore replaced (``head_before``) and the replaced store's last
    log seq (``log_end_before``, read from the store the restore replaced
    or from the store file the key ring was bound to), so a head
    checkpoint that was missing or behind the log does not hide the range.

    An entry with neither end is a restore onto a host that held no copy
    of the store: no head checkpoint, and no store file with its id where
    it was restored or where its key ring was bound. Where the replaced
    log ended is not known here, so every cursor past the restored head
    may predate it: such an entry rewinds from an unknown seq, and
    ``from_seq`` is None. A record that is missing or does not read, or
    an entry whose end is there and is not a seq, is no rewind."""
    from .backup import restore_record_path

    path = restore_record_path(keys_dir, store_id)
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return []
    restores = document.get("restores") if isinstance(document, dict) else None
    found: list[dict[str, Any]] = []
    for entry in restores if isinstance(restores, list) else []:
        if not isinstance(entry, dict):
            continue
        after = entry.get("head_after")
        to_seq = after.get("seq") if isinstance(after, dict) else None
        befores = (entry.get("head_before"), entry.get("log_end_before"))
        ends = [end.get("seq") for end in befores if isinstance(end, dict)]
        known = [seq for seq in ends if type(seq) is int]
        if type(to_seq) is not int:
            continue
        if known:
            from_seq: int | None = max(known)
        elif all(end is None for end in befores):
            from_seq = None
        else:
            # An end that is there and does not read as a seq.
            continue
        if to_seq < since_seq and (from_seq is None or since_seq <= from_seq):
            row = history_replaced_row(entry)
            found.append(
                {
                    "kind": history_replaced_kind(entry),
                    "restored_at": str(entry.get("restored_at")),
                    "from_seq": from_seq,
                    "to_seq": to_seq,
                    "seq": None if row is None else row["seq"],
                }
            )
    return found


def export_lines(
    store: Store,
    *,
    since_seq: int = 0,
    until_seq: int | None = None,
    kinds: Collection[str] | None = None,
    include_bodies: bool = False,
) -> list[dict[str, Any]]:
    """The export as parsed lines, for a caller that wants them in hand
    (a test, a small range); the CLI streams through `export`."""
    out: list[dict[str, Any]] = []
    export(
        store,
        lambda text: out.append(json.loads(text)),
        since_seq=since_seq,
        until_seq=until_seq,
        kinds=kinds,
        include_bodies=include_bodies,
    )
    return out


__all__ = [
    "AUDIT_SCHEMA",
    "CLASS_CONTROL",
    "CLASS_MEMBERSHIP",
    "CLASS_MUTATION",
    "CLASS_TELEMETRY",
    "MAX_PAYLOAD_DEPTH",
    "MAX_SEQ",
    "REDACTED_FIELDS",
    "CURSOR_START",
    "Cursor",
    "ExportSummary",
    "MAC_FOREIGN",
    "MAC_MISMATCH",
    "MAC_NOT_CHECKED",
    "MAC_OK",
    "StaleCursorError",
    "dumps_line",
    "export",
    "export_lines",
    "nests_deeper_than",
    "parse_cursor",
    "rewinds_across",
    "record_actor",
    "record_ids",
    "redact_filename",
    "redact_payload",
    "redact_text",
    "row_actor",
    "row_class",
    "utc_ts",
]
