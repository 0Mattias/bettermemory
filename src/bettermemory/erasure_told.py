"""The log's rows that repeat a forgotten memory and don't name it.

`erasure.erased_payload` clears every row that names a memory by its id. The
memory's words also stand in rows written before it had one, or for a call
that never found it:

* the first 32 characters of the prompt that stated it, and of a search for
  it that found nothing (`events.redact_query`'s ``preview``), all of a
  short sentence;
* the phrases a refused `write` quoted (``claim_phrases``) and the user's
  words for a rule sent with it (``said``), the scopes it asked for, and a
  scope's old name in the row of its rename;
* the user's words in a ``standing_guard`` row an earlier build wrote, which
  names only the rule that was replaced.

`Told` holds what the forgotten memories said and finds these rows again by
their words. A text is about one of them when it shares

* two content words with it, or
* one that no memory left in the store uses, or
* every content word the text has.

One common word the rest of the store uses too ("deploy") doesn't do it, so
a forget doesn't take the previews of every prompt. A text found this way
goes, and its row keeps everything else, the stand-in's hash and length
included: a later Stop tells a turn it has audited by them.
"""

from __future__ import annotations

import json
import re
import sqlite3
from collections.abc import Iterable, Collection, Iterator, Sequence
from typing import TYPE_CHECKING, Any

from .events import redact_query
from .log import ERASED, LogRow, canonical_payload
from .search_lexicon import _expand_kebab, _fts_phrase, _strip_stopwords, tokenize
from .store_schema import _NOT_TELEMETRY

if TYPE_CHECKING:
    from .store import Store

#: As long as a preview gets (`events.redact_query`): one of this length was
#: cut, and may end inside a word.
_CUT_AT = 32

#: The rows the prompt hook writes about a prompt, one of the two for each.
_PROMPT_KINDS = ("prompt_recall", "recall_held")

_LAST_WORD = re.compile(r"\w+\Z")

#: What a row that holds such a text has in its payload. One walk over the
#: log asks for these before any payload is parsed.
_MARKS = ('query":', '"claim_phrases":', '"scopes":')

#: The preview of a row whose text needs no unescaping, and what the
#: tokenizer reads as another word (`search_lexicon._SYMBOL_ALIASES`).
_PLAIN_PREVIEW = re.compile(r'"preview":"([^"\\]*)"')
_ALIASED = re.compile(r"[+#]|\.net", re.IGNORECASE)

#: The fields that stand for a prompt or a search. A row an earlier build
#: imported can hold the text itself.
_STAND_INS = ("probe_query", "query")

#: The kinds asked for whatever they hold.
_GUARD = "standing_guard"
_RENAME = "rename_scope"
_PARSED = frozenset({_GUARD, _RENAME})

#: The doors whose guard row names what was replaced and, from an earlier
#: build, not the memory that replaced it (``by``).
_REPLACING_DOORS = frozenset({"memory_write", "memory_update", "restore"})


def content_words(text: str) -> list[str]:
    """The words of `text` as the search index spells them, less the
    stopwords, a compound's parts beside it."""
    return _strip_stopwords(_expand_kebab(tokenize(text)))


def _begins(piece: str, stem: str) -> bool:
    """Whether a word of the stem `stem` can begin with `piece`."""
    return stem.startswith(piece) or (
        len(stem) > 3 and piece.startswith(stem) and len(piece) - len(stem) < 4
    )


def _strings(value: Any) -> Iterator[str]:
    """Every text in `value`, in no order. A damaged record can be nested
    deeper than calls can go."""
    left = [value]
    while left:
        value = left.pop()
        if isinstance(value, str):
            yield value
        elif isinstance(value, dict):
            left.extend(value.values())
        elif isinstance(value, list):
            left.extend(value)


class Told:
    """What the forgotten memories `ids` said, read from the rows that name
    them, and whether another text says it again."""

    def __init__(
        self, conn: sqlite3.Connection, named: Sequence[LogRow], ids: Collection[str]
    ) -> None:
        self._conn = conn
        self._ids = tuple(sorted(ids))
        self._about: dict[str, set[str]] = {}
        self._used: dict[str, bool] = {}
        self._said: dict[str, bool] = {}
        self._sessions: set[str] = set()
        scopes: set[str] = set()
        for row in named:
            if row.kind not in ("memory_put", "tombstone_put"):
                continue
            try:
                record = json.loads(row.payload)[row.kind.split("_", 1)[0]]
                if record["id"] not in ids:
                    continue
            except (ValueError, KeyError, TypeError, RecursionError):
                continue
            if row.session is not None:
                self._sessions.add(row.session)
            for text in _strings([record.get("body"), record.get("claims")]):
                for word in content_words(text):
                    self._about.setdefault(word, set()).add(record["id"])
            scopes.update(_strings(record.get("scopes")))
        self.scopes = (
            frozenset(scopes - _scopes_held(conn, self._ids)) if scopes else frozenset()
        )

    def _is_used(self, word: str) -> bool:
        """Does another memory of the store use `word`?"""
        if word not in self._used:
            self._used[word] = (
                self._conn.execute(
                    "SELECT 1 FROM memories_fts "
                    "JOIN memories ON memories.rowid = memories_fts.rowid "
                    "WHERE memories_fts MATCH ? "
                    f"AND memories.id NOT IN ({_marks(self._ids)}) LIMIT 1",
                    (f"body_fts : {_fts_phrase(word)}", *self._ids),
                ).fetchone()
                is not None
            )
        return self._used[word]

    def says(self, text: str, *, cut: bool = False) -> bool:
        """Is `text` about one of the forgotten memories (the module
        docstring)? `cut` says that it can end inside a word."""
        found = self._said.get(text)
        if found is None:
            found = self._said[text] = self._reads(text, cut)
        return found

    def _reads(self, text: str, cut: bool) -> bool:
        rest, piece = text, ""
        if cut and (last := _LAST_WORD.search(text)):
            rest, piece = text[: last.start()], last.group().lower()
        words = [{word} for word in set(content_words(rest))]
        whole = len(words)
        if len(piece) >= 3:
            # One word, which any word that begins so can be. They are kept as
            # stems, and the text can be cut behind one: "invoic|es".
            words.append({w for w in self._about if _begins(piece, w)})
        shared: dict[str, int] = {}
        own: set[str] = set()
        for spellings in words:
            about: set[str] = set()
            for word in spellings:
                holders = self._about.get(word, set())
                about |= holders
                if holders and not self._is_used(word):
                    own |= holders
            for memory_id in about:
                shared[memory_id] = shared.get(memory_id, 0) + 1
        return any(
            count >= 2 or count >= whole or memory_id in own
            for memory_id, count in shared.items()
        )

    def _roots(self) -> re.Pattern[str]:
        """How a word of the forgotten memories can begin in a plain text:
        no stem differs from its word in the first two letters, and only a
        three-letter one in the third ("fly", of "flies")."""
        roots = {w[:3] if len(w) > 3 else w[:2] for w in self._about}
        if not roots:
            return re.compile(r"(?!x)x")
        return re.compile(f"(?<![a-z0-9])(?:{'|'.join(sorted(map(re.escape, roots)))})")

    def rows(self, after: int = 0) -> Iterator[tuple[LogRow, str]]:
        """Each row past `after` that repeats one of them, with the payload
        it keeps. Most rows are a prompt or a search about something else.
        Those are passed over by the first letters of their words, unparsed."""
        if not self._about and not self.scopes:
            return
        may_say = self._roots()
        for raw in self._conn.execute(
            "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
            "WHERE seq > ? AND ("
            + " OR ".join(["instr(payload, ?) > 0"] * len(_MARKS))
            + " OR kind IN (?, ?)) ORDER BY seq",
            (after, *_MARKS, _GUARD, _RENAME),
        ).fetchall():
            if raw[3] in _NOT_TELEMETRY:
                continue
            if raw[3] not in _PARSED and self._is_elsewhere(may_say, raw[4]):
                continue
            row = LogRow(*raw)
            left = self.payload(row)
            if left is not None:
                yield row, left

    @staticmethod
    def _is_elsewhere(may_say: re.Pattern[str], payload: str) -> bool:
        """Is this row's text a plain preview without a word that begins like
        one of theirs, and its only text?"""
        plain = _PLAIN_PREVIEW.findall(payload)
        if len(plain) != payload.count('query":') or any(
            mark in payload for mark in _MARKS[1:]
        ):
            return False
        text = "\n".join(plain).lower().replace("_", "-")
        return (
            text.isascii()
            and _ALIASED.search(text) is None
            and may_say.search(text) is None
        )

    def payload(self, row: LogRow) -> str | None:
        """What `row` keeps, or None when it repeats nothing."""
        try:
            fields = json.loads(row.payload)
        except (ValueError, RecursionError):
            return None
        if not isinstance(fields, dict):
            return None
        kept = {
            name: value
            for name, value in fields.items()
            if not self._goes(name, value, row, fields)
        }
        for name in _STAND_INS:
            stand_in = kept.get(name)
            if isinstance(stand_in, dict) and self._previewed(stand_in):
                kept[name] = {k: v for k, v in stand_in.items() if k != "preview"}
        answers = kept.get("review_answers")
        if isinstance(answers, dict) and self._any(answers.get("said")):
            kept["review_answers"] = {k: v for k, v in answers.items() if k != "said"}
        if isinstance(kept.get("scopes"), list) and not self.scopes.isdisjoint(
            _strings(kept["scopes"])
        ):
            kept["scopes"] = [s for s in kept["scopes"] if s not in self.scopes]
        return None if kept == fields else canonical_payload(kept)

    def _previewed(self, stand_in: dict[str, Any]) -> bool:
        preview = stand_in.get("preview")
        return isinstance(preview, str) and self.says(
            preview, cut=len(preview) >= _CUT_AT
        )

    def _any(self, value: Any) -> bool:
        return any(self.says(text) for text in _strings(value))

    def _goes(self, name: str, value: Any, row: LogRow, fields: dict[str, Any]) -> bool:
        """Does the field `name` of `row` go whole?"""
        if name in ("claim_phrases", *_STAND_INS):
            return not isinstance(value, dict) and self._any(value)
        if name == "key":
            return isinstance(value, str) and value in self.scopes
        if name == "said" and row.kind == _GUARD:
            return (
                "by" not in fields
                and fields.get("door") in _REPLACING_DOORS
                and row.session in self._sessions
                and self._any(value)
            )
        if name in ("old", "new") and row.kind == _RENAME:
            return value in self.scopes
        return False


def last_prompt_was_told(store: Store, session_id: str) -> bool:
    """Did a forget take the start of the last prompt of this session? The
    prompt that asks for a forget often says the memory ("forget that Dana
    has the key"), and the Stop writes one more row about it when the
    memory is gone already. The prompt hook's row of the same prompt has
    lost its text to the forget by then, which is what tells."""
    if (
        store.conn.execute(
            "SELECT 1 FROM log WHERE kind = ? LIMIT 1", (ERASED,)
        ).fetchone()
        is None
    ):
        return False
    last = None
    for last in store.session_events_of_kinds(session_id, _PROMPT_KINDS):
        pass
    if last is None:
        return False
    if "probe_query" not in last:
        return True
    probe = last["probe_query"]
    return isinstance(probe, dict) and "preview" not in probe


def without_preview(fields: dict[str, Any]) -> dict[str, Any]:
    """An audit's `fields` whose prompt leaves its hash and its length."""
    probe = fields.get("probe_query")
    if not isinstance(probe, str):
        return fields
    stand_in = {k: v for k, v in redact_query(probe).items() if k != "preview"}
    return {**fields, "probe_query": stand_in}


def without_gone_names(
    tx: sqlite3.Connection, payload: dict[str, Any]
) -> dict[str, Any]:
    """The event of a rename less both names, where it renamed a scope and no
    memory or tombstone carries the new one any more: what it renamed was
    forgotten before the event was written."""
    did = payload.get("active_count") or payload.get("tombstoned_count")
    if not did or payload.get("new") in _scopes_held(tx, ()):
        return payload
    return {k: v for k, v in payload.items() if k not in ("old", "new")}


def _marks(ids: Sequence[str]) -> str:
    return ",".join("?" * len(ids))


def _scopes_held(conn: sqlite3.Connection, ids: Sequence[str]) -> set[str]:
    """Every scope a memory or a tombstone of the store carries, less `ids`.
    A row whose scopes do not read holds none: damage to one memory must not
    keep another from being forgotten."""
    others = f"WHERE id NOT IN ({_marks(ids)})"
    held: Iterable[tuple[str]] = conn.execute(
        f"SELECT scopes_json FROM memories {others} "
        f"UNION SELECT scopes_json FROM tombstones {others}",
        (*ids, *ids),
    )
    scopes: set[str] = set()
    for (raw,) in held:
        try:
            scopes.update(_strings(json.loads(raw)))
        except (ValueError, RecursionError):
            continue
    return scopes


__all__ = [
    "Told",
    "content_words",
    "last_prompt_was_told",
    "without_gone_names",
    "without_preview",
]
