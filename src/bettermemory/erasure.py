"""What a forgotten memory leaves in the signed log, and what replaces it.

`Store.forget` (`store_forget`) asks one question of every log row whose
payload names a memory being forgotten: what of this row may stay?
`erased_payload` answers it, from the row's kind and payload alone:

* a row about the memory itself (each version of it, its tombstone, its
  verifications, home and standing answer, the versions sync signed of it,
  a conflict it is half of, and
  every event under its own id) keeps nothing: its payload becomes
  `log.ERASED_PAYLOAD`;
* a version of another memory keeps everything but its links to the
  forgotten one, whose notes can quote it;
* an event that names the memory among others (a search that returned it, a
  recall that showed it, a use that credited it) keeps its ids, scores and
  codes and loses its free text, the other memories' snippets included:
  the row does not say which sentence came from which memory;
* a row that carries only the id (a delete, a returned mark's ``via``, the
  signed forget other devices are sent) stays as it is, and so does a row the chain itself is read from.

The ids stay. They say when a memory was made and nothing about what it
said, and without them an import could not tell that a record was forgotten
and would bring it back (`log.forgotten_ids`).

`REDACTED_FIELDS`, the names free text goes by, and `record_ids`, the
records a row is about, are shared with the log export (`audit_export`).
"""

from __future__ import annotations

import json
import sqlite3
from collections.abc import Collection, Iterator, Mapping
from typing import Any

from .log import (
    EMPTIED,
    ERASED,
    ERASED_PAYLOAD,
    HISTORY_REPLACED,
    INDEX_REBUILT,
    KEY_ADOPTED,
    KEY_IMPORTED,
    MIGRATE_V8,
    REKEY,
    STORE_CREATED,
    canonical_payload,
    erased_ids,
    is_told_forgotten,
)
from .models import is_valid_ulid
from .store_schema import MUTATION_KINDS

# The payload fields that hold free text: what a memory, a tombstone or
# an episode says (`body`, `takeaway`, `claims`, the links' `note`), why
# a record was removed (`removed_reason`, the `remove` and `miss_ack`
# rows' `reason`), what a verifier or a conflict verdict noted (`note`),
# the first lines of two conflicting bodies (`summary_a`, `summary_b`)
# and the user's words a change rests on (`said`; a boolean `said`, as
# the capture rows carry it, is not text and passes through). The
# telemetry rows carry pieces of the same text: the body window each
# hit of a `prompt_recall`, `recall_held` or `search_miss` row shows
# (`top_hits[].snippet`), the reply sentence a `use` row says a memory
# shaped (`claim_excerpts`) and the body phrases a refused `write` or
# `update` quotes (`claim_phrases`). `query` and `probe_query` are
# listed for a query that is still text: the store redacts both before
# a row is signed, and that stand-in (a dict of hash, preview and
# length) holds no listed name, so it passes through as stored. Matched
# by name at any depth, so a field nested in a review's answers is
# caught where it sits. A `reason` that is a code (`cap`) is hashed
# too: a name-based rule cannot tell a code from a sentence, and a
# hash of a code still groups. A free-text field a later row kind
# adds must be named here, or it is exported as it stands.
REDACTED_FIELDS = frozenset(
    {
        "body",
        "claim_excerpts",
        "claim_phrases",
        "claims",
        "note",
        "probe_query",
        "query",
        "reason",
        "removed_reason",
        "said",
        "snippet",
        "summary_a",
        "summary_b",
        "takeaway",
    }
)

# Where a put row keeps the record it puts, by kind.
_PUT_RECORDS = {
    "memory_put": "memory",
    "tombstone_put": "tombstone",
    "episode_put": "episode",
}
_RECORD_DELETES = frozenset({"memory_delete", "tombstone_delete", "episode_delete"})
# The membership rows keyed by the record they describe.
_RECORD_KEYED = {
    "home_put": "home",
    "standing_put": "standing",
    "returned_put": "returned",
}
# The rows of sync, keyed by the memory they are about.
_MEMORY_KEYED = {"version_put": "version", "forget_put": "forget"}
_MEMORY_KEYED_DELETES = frozenset({"version_delete", "forget_delete"})
_RECORD_KEYED_DELETES = frozenset({"home_delete", "standing_delete", "returned_delete"})
# The fields a telemetry or control row names a record under.
_ID_FIELDS = ("id", "memory_id", "record_id")


# The control rows that are about the store and not about a record: the
# chain is read from some of them, and none carries what a memory says.
_KEPT_KINDS = frozenset(
    {
        EMPTIED,
        ERASED,
        INDEX_REBUILT,
        KEY_ADOPTED,
        KEY_IMPORTED,
        MIGRATE_V8,
        REKEY,
        STORE_CREATED,
        *HISTORY_REPLACED,
    }
)

# The mutation rows that go whole when the record they are about does.
_OWN_PUTS = frozenset(
    {
        "memory_put",
        "tombstone_put",
        "verification_put",
        "conflict_put",
        "import_put",
        "home_put",
        "standing_put",
        "version_put",
    }
)


def _text(value: Any) -> str | None:
    return value if isinstance(value, str) and value else None


def record_ids(kind: str, payload: Any) -> list[str]:
    """The memory, tombstone and episode ids a row names, in order and
    without repeats.

    A put row names the record it puts (``memory.id``, ``tombstone.id``,
    ``episode.id``) and a delete row the ``id`` it deletes; a
    verification row its ``memory_id``; a conflict row the two records
    it pairs (``a_id``, ``b_id``; the conflict's own id is not a record);
    an import row the ``memory_id`` it brought in; a ``homes`` or
    ``standing`` row the ``record_id`` it describes; a ``versions`` or
    ``forgets`` row its ``memory_id``; an ``import_homed``
    row the ``record`` it homed (as `membership` reads it). Any other row
    names what its top-level ``id``, ``memory_id`` and ``record_id``
    hold, when they are text: a `show`, an `update` or a `capture_member`
    row, for example. A list of results (a search's ``returned``) is not
    read: it is in the payload for a consumer that wants it.
    """
    if not isinstance(payload, dict):
        return []
    found: list[str | None] = []
    if kind in _PUT_RECORDS:
        record = payload.get(_PUT_RECORDS[kind])
        if isinstance(record, dict):
            found.append(_text(record.get("id")))
    elif kind in _RECORD_DELETES:
        found.append(_text(payload.get("id")))
    elif kind in ("verification_put", "verification_delete", "import_put"):
        found.append(_text(payload.get("memory_id")))
    elif kind == "conflict_put":
        record = payload.get("conflict")
        if isinstance(record, dict):
            found.extend((_text(record.get("a_id")), _text(record.get("b_id"))))
    elif kind in _RECORD_KEYED:
        record = payload.get(_RECORD_KEYED[kind])
        if isinstance(record, dict):
            found.append(_text(record.get("record_id")))
    elif kind in _RECORD_KEYED_DELETES:
        found.append(_text(payload.get("record_id")))
    elif kind in _MEMORY_KEYED:
        record = payload.get(_MEMORY_KEYED[kind])
        if isinstance(record, dict):
            found.append(_text(record.get("memory_id")))
    elif kind in _MEMORY_KEYED_DELETES:
        found.append(_text(payload.get("memory_id")))
    elif kind == "import_homed":
        found.append(_text(payload.get("record")))
    elif kind not in MUTATION_KINDS:
        found.extend(_text(payload.get(name)) for name in _ID_FIELDS)
    out: list[str] = []
    for item in found:
        if item is not None and item not in out:
            out.append(item)
    return out


def without_links(links: Any, ids: Collection[str]) -> Any:
    """A record's link list less the links to `ids`; anything that is not
    a list as it is."""
    if not isinstance(links, list):
        return links
    return [
        link
        for link in links
        if not (isinstance(link, Mapping) and link.get("target_id") in ids)
    ]


def _without_text(value: Any, digests: Collection[str]) -> Any:
    """`value` less every field `REDACTED_FIELDS` names, at any depth, and
    less every string in `digests` a list holds (the body hashes a capture
    undo keeps, `capture.body_hash`)."""
    if isinstance(value, dict):
        return {
            key: _without_text(item, digests)
            for key, item in value.items()
            if key not in REDACTED_FIELDS
        }
    if isinstance(value, list):
        return [
            _without_text(item, digests)
            for item in value
            if not (isinstance(item, str) and item in digests)
        ]
    return value


def _names(value: Any, ids: Collection[str]) -> bool:
    """Does `value` hold one of `ids` as a whole string, at any depth, as
    a value or as a key?"""
    if isinstance(value, str):
        return value in ids
    if isinstance(value, dict):
        return any(key in ids or _names(item, ids) for key, item in value.items())
    if isinstance(value, list):
        return any(_names(item, ids) for item in value)
    return False


class ForgottenIds:
    """What `log.is_forgotten` answers, for one connection that asks at every
    event. An ``erased`` row holds an entry for each row it cleared, megabytes
    of them after a prune, and most events carry an id of their own that no
    memory has: looked for in those rows each time, it cost every prompt and
    search tens of milliseconds under the write lock. So the ids are read once
    and again when there is a newer ``erased`` row."""

    def __init__(self) -> None:
        self._newest: tuple[int, str] | None = None
        self._ids: frozenset[str] = frozenset()

    def any(self, conn: sqlite3.Connection) -> bool:
        """Read what is new; whether the store has ever forgotten a memory."""
        row = conn.execute(
            "SELECT seq, mac FROM log WHERE kind = ? AND seq > 0 "
            "ORDER BY seq DESC LIMIT 1",
            (ERASED,),
        ).fetchone()
        newest = None if row is None else (int(row[0]), str(row[1]))
        if newest != self._newest:
            self._ids = frozenset() if newest is None else erased_ids(conn)
            self._newest = newest
        return newest is not None

    def holds(self, conn: sqlite3.Connection, record_id: str) -> bool:
        """Whether `record_id` was forgotten, as of the last `any`."""
        return record_id in self._ids or is_told_forgotten(conn, record_id)


def without_forgotten(
    conn: sqlite3.Connection,
    kind: str,
    fields: dict[str, Any],
    forgotten: ForgottenIds,
) -> dict[str, Any]:
    """What a new event of `kind` and `fields` may hold: `fields`, less its
    free text where it names a memory the store has forgotten, and nothing
    where it is about that memory (`erased_payload`: a `verify` row's paths
    and a `write` row's scopes say what it held), but for a ``remove`` row,
    the word that it went. A session that was shown the memory before can
    still quote it (a use, a Stop's settlement), and a forget clears only the
    rows there are. Asked inside the event's own transaction, so no forget
    comes between."""
    if not forgotten.any(conn):
        return fields

    def gone(named: str) -> bool:
        held = conn.execute(
            "SELECT 1 FROM memories WHERE id = ? UNION ALL "
            "SELECT 1 FROM tombstones WHERE id = ?",
            (named, named),
        ).fetchone()
        return held is None and forgotten.holds(conn, named)

    own = [i for i in record_ids(kind, fields) if is_valid_ulid(i)]
    if kind != "remove" and any(gone(i) for i in own):
        return dict(json.loads(ERASED_PAYLOAD))
    kept = _without_text(fields, ())
    if kept != fields and any(gone(i) for i in set(_ids(fields))):
        return dict(kept)
    return fields


def _ids(value: Any) -> Iterator[str]:
    """Every whole string in `value` that has an id's shape, keys too."""
    if isinstance(value, str):
        if is_valid_ulid(value):
            yield value
    elif isinstance(value, dict):
        for key, item in value.items():
            yield from _ids(key)
            yield from _ids(item)
    elif isinstance(value, list):
        for item in value:
            yield from _ids(item)


def erased_payload(
    kind: str,
    payload: str,
    ids: Collection[str],
    digests: Collection[str] = (),
) -> str | None:
    """What the row of `kind` holding `payload` holds once the memories
    `ids` are forgotten, or None when it stays as it is (the module
    docstring). `digests` are hashes of the forgotten bodies. The caller
    asks only about rows whose payload contains one of `ids`."""
    if kind in _KEPT_KINDS or payload == ERASED_PAYLOAD:
        return None
    try:
        fields = json.loads(payload)
    except (ValueError, RecursionError):
        fields = None
    if not isinstance(fields, dict):
        # No store writes one. It contains the id, so it goes.
        return ERASED_PAYLOAD
    own = any(i in ids for i in record_ids(kind, fields))
    if kind in MUTATION_KINDS:
        if own and kind in _OWN_PUTS:
            return ERASED_PAYLOAD
        kept: dict[str, Any] = dict(fields)
        if kind == "memory_put" and isinstance(fields.get("memory"), dict):
            record = dict(fields["memory"])
            record["links"] = without_links(record.get("links"), ids)
            if record["links"] != fields["memory"].get("links"):
                kept["memory"] = record
        elif kind == "tombstone_put":
            if "links" in fields:
                kept["links"] = without_links(fields["links"], ids)
        else:
            return None
    elif own:
        return ERASED_PAYLOAD
    elif not _names(fields, ids):
        return None
    else:
        kept = _without_text(fields, digests)
    return None if kept == fields else canonical_payload(kept)


__all__ = [
    "ForgottenIds",
    "REDACTED_FIELDS",
    "erased_payload",
    "record_ids",
    "without_forgotten",
    "without_links",
]
