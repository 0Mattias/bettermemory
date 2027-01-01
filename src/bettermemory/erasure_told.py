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
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from .events import redact_query
from .log import ERASED, ERASED_PAYLOAD, LogRow, canonical_payload, stood_in
from .search_lexicon import _expand_kebab, _fts_phrase, _strip_stopwords, tokenize
from .store_schema import _NOT_TELEMETRY

if TYPE_CHECKING:
    from .store import Store

#: As long as a preview gets (`events.redact_query`): one of this length was
#: cut, and may end inside a word.
_CUT_AT = 32

#: The rows the prompt hook writes about a prompt, one of the two for each.
_PROMPT_KINDS = ("prompt_recall", "recall_held")

#: The rows of the hooks, whose one text that names no memory is the start of
#: the prompt. They are most of a log's bytes.
_HOOK_KINDS = frozenset({*_PROMPT_KINDS, "turn_audited", "session_brief"})

_LAST_WORD = re.compile(r"\w+\Z")

#: What a row that holds such a text has in its payload. The walk over the log
#: asks for these before any payload is parsed.
_QUERY, _PHRASES, _SCOPES, _SAID = 'query":', '"claim_phrases":', '"scopes":', '"said":'
_PREVIEW = '"preview":"'

#: What the tokenizer reads as another word (`search_lexicon._SYMBOL_ALIASES`).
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


@dataclass(frozen=True)
class Walked:
    """What one walk over the log's rows past `after`, up to `upto`, found:
    the seqs of those that name one of the ids, and of the others that can
    repeat a memory. Of most of those the start of a prompt is the only text:
    `previews` has their seqs under it, and `other` those that have to be
    parsed. A row that holds nothing but scopes is in neither
    (`Told._scoped`)."""

    after: int
    upto: int
    naming: tuple[int, ...]
    previews: dict[str, list[int]]
    other: tuple[int, ...]


def walk(conn: sqlite3.Connection, ids: Collection[str], after: int = 0) -> Walked:
    """Read every payload of the log past `after` once, for a forget of
    `ids`. Nothing is parsed: a log of years is read in a second or two."""
    upto = int(conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()[0])
    naming: list[int] = []
    previews: dict[str, list[int]] = {}
    other: list[int] = []
    one = next(iter(ids)) if len(ids) == 1 else None
    names = re.compile("|".join(map(re.escape, sorted(ids)))).search
    for seq, kind, payload in conn.execute(
        "SELECT seq, kind, payload FROM log WHERE seq > ? AND seq <= ?", (after, upto)
    ):
        payload = stood_in(payload)
        if one in payload if one is not None else names(payload):
            naming.append(seq)
        if kind in _NOT_TELEMETRY:
            continue
        asked = payload.count(_QUERY)
        if kind not in _HOOK_KINDS and (
            kind in _PARSED
            or _PHRASES in payload
            or (_SAID in payload and (asked or _SCOPES in payload))
        ):
            other.append(seq)
        elif asked:
            text = _only_preview(payload, asked)
            if text is None:
                other.append(seq)
            elif text:
                previews.setdefault(text, []).append(seq)
    return Walked(after, upto, tuple(naming), previews, tuple(other))


def _only_preview(payload: str, asked: int) -> str | None:
    """The preview of a row with one query, whose text needs no unescaping;
    "" where it has none, and None for a row that has to be parsed."""
    if asked != 1 or payload.count(_PREVIEW) > 1:
        return None
    if not payload.startswith("{", payload.index(_QUERY) + len(_QUERY)):
        return None
    start = payload.find(_PREVIEW)
    if start < 0:
        return None if '"preview"' in payload else ""
    start += len(_PREVIEW)
    end = payload.find('"', start)
    text = payload[start:end]
    return None if end < 0 or "\\" in text else text


def row_at(conn: sqlite3.Connection, seq: int) -> LogRow | None:
    """The log's row `seq`, None where there is none."""
    raw = conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log WHERE seq = ?",
        (seq,),
    ).fetchone()
    if raw is None:
        return None
    return LogRow(
        int(raw[0]),
        stood_in(raw[1]),
        None if raw[2] is None else stood_in(raw[2]),
        stood_in(raw[3]),
        stood_in(raw[4]),
        stood_in(raw[5]),
        stood_in(raw[6]),
    )


class Told:
    """What the forgotten memories `ids` said, read from the rows that name
    them and from `bodies`, what each said last (`bodies_held`): the row that
    put it can be damaged. And whether another text says it again."""

    def __init__(
        self,
        conn: sqlite3.Connection,
        named: Sequence[LogRow],
        ids: Collection[str],
        bodies: Iterable[tuple[str, str]],
    ) -> None:
        self._conn = conn
        self._ids = tuple(sorted(ids))
        self._about: dict[str, set[str]] = {}
        self._used: dict[str, bool] = {}
        self._said: dict[str, bool] = {}
        self._sessions: set[str] = set()
        for memory_id, body in bodies:
            self._learn(memory_id, body)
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
                self._learn(record["id"], text)
            scopes.update(_strings(record.get("scopes")))
        self.scopes = (
            frozenset(scopes - _scopes_held(conn, self._ids)) if scopes else frozenset()
        )

    def _learn(self, memory_id: str, text: str) -> None:
        for word in content_words(text):
            self._about.setdefault(word, set()).add(memory_id)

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
        three-letter one in the third ("fly", of "flies"). A word can also
        begin inside a run of digits and letters ("kb", of "2.4KB")."""
        roots = {w[:3] if len(w) > 3 else w[:2] for w in self._about}
        if not roots:
            return re.compile(r"(?!x)x")
        return re.compile(
            "(?:(?<![a-z0-9])|(?<=[0-9])(?=[a-z]))"
            f"(?:{'|'.join(sorted(map(re.escape, roots)))})"
        )

    def rows(self, walked: Walked) -> Iterator[tuple[LogRow, str]]:
        """Each of the rows `walked` that repeats one of them, with the
        payload it keeps. Most are a prompt or a search about something else.
        Those are passed over by the first letters of their words, unread."""
        if not self._about and not self.scopes:
            return
        seqs = list(walked.other)
        may_say = self._roots()
        for text, held in walked.previews.items():
            plain = text.lower().replace("_", "-")
            if (
                not plain.isascii()
                or may_say.search(plain) is not None
                or _ALIASED.search(plain) is not None
            ):
                seqs.extend(held)
        if self.scopes:
            seqs.extend(self._scoped(walked))
        for seq in sorted(set(seqs)):
            row = row_at(self._conn, seq)
            if row is None:
                continue
            left = self.payload(row)
            if left is not None:
                yield row, left

    def _scoped(self, walked: Walked) -> list[int]:
        """The rows that hold a scope only the forgotten memories had."""
        spelled = [json.dumps(scope, ensure_ascii=False) for scope in self.scopes]
        found = " OR ".join(["instr(payload, ?) > 0"] * len(spelled))
        return [
            int(seq)
            for seq, kind in self._conn.execute(
                "SELECT seq, kind FROM log WHERE seq > ? AND seq <= ? "
                f"AND ({found}) AND (instr(payload, ?) > 0 OR instr(payload, ?) > 0)",
                (walked.after, walked.upto, *spelled, _SCOPES, _QUERY),
            )
            if kind not in _NOT_TELEMETRY
        ]

    def payload(self, row: LogRow) -> str | None:
        """What `row` keeps, or None when it repeats nothing."""
        try:
            fields = json.loads(row.payload)
        except (ValueError, RecursionError):
            fields = None
        if not isinstance(fields, dict):
            # No store writes one, and nothing says which of its words is whose.
            return ERASED_PAYLOAD if self.says(row.payload) else None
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


def bodies_held(conn: sqlite3.Connection, ids: Sequence[str]) -> list[tuple[str, str]]:
    """The body of each of `ids` that a table holds and that can be read."""
    marks = _marks(ids)
    return [
        (str(row[0]), row[1])
        for row in conn.execute(
            f"SELECT id, body FROM memories WHERE id IN ({marks}) "
            f"UNION ALL SELECT id, body FROM tombstones WHERE id IN ({marks})",
            (*ids, *ids),
        )
        if isinstance(row[1], str)
    ]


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
    "Walked",
    "bodies_held",
    "content_words",
    "last_prompt_was_told",
    "row_at",
    "walk",
    "without_preview",
]
