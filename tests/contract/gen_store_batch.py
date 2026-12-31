"""Fixtures: the record writers inside a batch (``store_batch.jsonl``) and
the alias rule's reads over a real store (``membership_alias_store.jsonl``).

The native build gives every record writer of `store_records`, `put_standing`
and the episode writers of `store_journal` a form that joins a transaction
already open (`Store._transaction` at depth > 0, `_joined`), and binds them
to the membership model's held batch (``native/``,
`store::membership_binding`); this file holds both to the reference.

``store_batch.jsonl``: each case starts from the store `Store.create` makes
under ``store_create.json``'s fixed values, opened as the owner, and runs
its steps as ``gen_store_records_b.run_case`` runs them (every clock and
mint fixed and recorded in the order read; after each step the rows
appended, the state's digest with the head, the FTS5 index). A step is one
writer call at depth 0, a hand edit (``sql``, committed; ``raw``), or a
``batch``: ``with store.batch():`` around its sub-steps, each caught where
it raises so the batch goes on (its outcome the returned value or the refusal), a
sub-step ``batch`` joining under a savepoint, and ``raise`` ending the
block with an exception, so the batch (or, nested, only its own rows) is
rolled back. A batch's outcome is ``{"inner": [...], "aborted": bool}``,
with ``"ended"``, the refusal, where its block ran and its end refused
(SQLite had ended its transaction). ``raw`` runs statements on the
connection without a commit (inside a batch, in its transaction: a
temporary trigger that fails a writer after it wrote, a ``ROLLBACK``).
Returned values: a record's or tombstone's canonical payload text, an
episode's (``model_dump(mode="json")``), the standing row's, a membership
row's sequence number, or null.

A ``stamp`` step (the ``stamp_`` cases) is `handlers.verify._stamp` over
the snapshot `Store.load_one` answers for its ``id``, the steps of its
``between`` run after the load and before the stamp. Its ``caller`` is
null (no caller) or the reference's `Caller` made of a location holding
``head`` and ``session``, a resolution of ``outcome``, ``project`` and
``checkout`` (rule ``stamped``) and a model over the store itself
(`_StampModel`): ``home`` reads the ``homes`` table, ``unresolved_home``
answers the project ``U-<session>`` with rule ``provisional``, and
``add_witness`` puts the ``project_remote`` row
``<commit[:8]>:<source>:<history>`` or, with ``refuse``, raises
ValueError (OSError ``the disk is gone`` for ``"os"``). ``kw`` holds the
attestations given; the rest are None.

A ``stamp_or_stale`` step is the end of `handlers.verify.memory_verify`
(866-885) over the same snapshot and caller: `_stamp_or_stale` called
for the id ``named`` and read at ``at`` (``anchor``: whether it is given
an anchor; ``anchoring``: whether it is given one, whose `caller_root`
is ``caller_root``; ``live_root``), then for a stamped record
`_verify_response` with ``note`` and a symbol report of ``symbols``
(``[symbol, module, binding]`` rows under ``checked``, ``unresolved``
and ``unconfirmed``), with a recorder that keeps what it is told. The
two target maps of ``kw`` are lists of ``[path, target]``. It returns
``stamped`` (the record's payload text or null), ``stale`` (the stale
payload's text or null), ``response`` (the response's text, or null
without a stamp) and ``events`` (the text of the ``[kind, event]`` pairs
recorded).

Refusals as `gen_store_write._refusal` records them: sqlite3's errors by
class, a ValidationError by its first line, the rest by ``str()``; every
text compared is the product's own wording or a ``repr`` of a plain str.

``membership_alias_store.jsonl``: `membership_alias._first_remotes` and
`_declared`, with the memos they keep (`_FIRST`, `_SCANNED`, `_DECLARED`)
and `Store.committed_seq`, over a real store and a real `Membership`: rows
written at depth 0, inside a batch that commits and inside one rolled back
(the memos keep nothing read past the last row committed), and after a
reopen (a new store object starts with empty memos). A step is
``["mint", pid]`` (`record_membership("project_minted")`), ``["checkout",
id, pid, remotes]`` (`put_membership("checkout")`), ``["joined", id]`` (a
declared ``resolution_joined`` row), ``["first", pid]``, ``["declared",
pid, q, clones, full]``, ``["committed"]``, ``["batch", steps, end]``
(``end`` ``commit`` or ``rollback``), ``["peek", pid]`` (`_FIRST`'s entry,
read alone), ``["residue"]`` (a ``BEGIN`` no call owns, the state a failed
rollback leaves) and ``["reopen"]``; a case's ``input`` holds its steps, and
its ``steps`` what each answered: ``r`` and, for ``first``, ``peek`` and
``declared``, ``memo``; a batch its sub-steps' under ``inner``.

Gates. ``store_batch``: the same as ``store_records_b.jsonl``'s and for
the same reasons (Unicode: the index text and the digest's tokens;
pydantic-core: the models and a ValidationError's first line; POSIX only:
the state holds modes and the binding's resolved path).
``membership_alias_store``: POSIX only, as the native writing open its
test runs on is tested on POSIX only; its answers are sequence numbers,
remotes and booleans, which follow no release.
"""

from __future__ import annotations

import json
import shutil
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast

from bettermemory import membership_alias as ma
from bettermemory.handlers import verify as hv
from bettermemory.location import Caller
from bettermemory.log import canonical_payload
from bettermemory.membership_records import Resolution
from bettermemory.models import Memory, TombstonedMemory, record_payload
from bettermemory.store import Store
from bettermemory.store_schema import RecordHome, StandingAnswer
from bettermemory.symbols import SymbolCitation, SymbolDriftReport

from ._sandbox import world
from .gen_handlers_verify import _sym
from .gen_log import STORE_ID
from bettermemory import membership as mm

from .gen_membership_alias_rules import _clone
from .gen_membership_core import _now
from .gen_membership_rows import _CHECKOUT, enc
from .gen_store_open import ENGINE, PRAGMAS, _engine, _made
from .gen_store_records_b import ANSWER, HOME, VERIFIED, put, rec, run_case, write
from .gen_store_write import _refusal, decode, tombstone, ulid

HEAD = "b" * 40


class _Abort(Exception):
    """Ends a batch's block, which then rolls back."""


def batch(*steps: dict[str, Any], raise_: bool = False) -> dict[str, Any]:
    return {"call": "batch", "steps": list(steps), "raise": raise_, "session": None}


def call(what: str, **kw: Any) -> dict[str, Any]:
    return {"call": what, "session": kw.pop("session", "s3"), **kw}


def tomb(n: int) -> dict[str, Any]:
    return call("tombstone", id=ulid(n), session="s0")


def update(n: int, *, preserve: bool = False, force: bool = True, **f: Any):
    standing = f.pop("standing", None)
    return call(
        "update",
        memory=rec(n, **f),
        force=force,
        preserve_verification=preserve,
        standing=standing,
        session="s2",
    )


def verify(n: Any, **kw: Any) -> dict[str, Any]:
    ident = ulid(n) if isinstance(n, int) else n
    return call("verify", id=ident, kw=kw)


def episode(body: Any = "  an episode body \n", **kw: Any) -> dict[str, Any]:
    return call("episode", body=body, kw=kw, session=None)


def sql(*statements: str) -> dict[str, Any]:
    return {"call": "sql", "statements": list(statements), "session": None}


def raw(*statements: str) -> dict[str, Any]:
    """Statements run on the store's connection and not committed: inside
    a batch they run in its transaction."""
    return {"call": "raw", "statements": list(statements), "session": None}


def refuse_insert(table: str, n: int) -> dict[str, Any]:
    """A temporary trigger that fails the insert of id ``ulid(n)`` into
    ``table``: a writer that reaches it has already written."""
    return raw(
        f"CREATE TEMP TRIGGER refused BEFORE INSERT ON main.{table} "
        f"WHEN NEW.id = '{ulid(n)}' BEGIN SELECT RAISE(ABORT, 'refused'); END"
    )


DROP_REFUSAL = raw("DROP TRIGGER temp.refused")


#: A temporary trigger that fails the insert of a home row.
REFUSE_HOME = raw(
    "CREATE TEMP TRIGGER refused BEFORE INSERT ON main.homes "
    "BEGIN SELECT RAISE(ABORT, 'refused'); END"
)

REMOTE = {"project": "P001", "remote_key": "r1"}
CONFLICT = {
    "id": "C1",
    "a_id": ulid(1),
    "b_id": ulid(2),
    "summary_a": "",
    "summary_b": "",
    "similarity": 0.5,
    "method": "jaccard",
    "detector": "polarity",
    "created": "2001-02-03T04:05:06+00:00",
    "status": "pending",
}


def cases() -> list[dict[str, Any]]:
    return [
        {
            "name": "batch_writers_commit",
            "steps": [
                put(1),
                put(2),
                batch(
                    write("a body written in a batch", home=HOME, standing=ANSWER),
                    call("membership", kind="project_remote", row=REMOTE),
                    call("standing", id=ulid(2), answer=ANSWER),
                    verify(2, verified_paths=["src/a.py"], verified_head=HEAD),
                    call("corroborate", id=ulid(2)),
                    call("corroborate", id=ulid(2)),
                    update(2, body="updated in a batch", standing=ANSWER),
                    call("put", memory=rec(4), standing=ANSWER),
                    call("put_conflict", record=CONFLICT),
                    tomb(1),
                    call("delete_conflict", id="C1"),
                    episode(scopes=["global"], takeaway=" a takeaway ", home=HOME),
                    call("floor", session_id="s5"),
                ),
                write("after the batch"),
            ],
        },
        {
            "name": "batch_restores",
            "steps": [
                put(1),
                put(3, [1]),
                tomb(1),
                put(5),
                tomb(5),
                batch(
                    put(7, [1]),
                    call("restore", id=ulid(1)),
                    call(
                        "put_tombstone",
                        dead=tombstone(6),
                        kw={"provenance": "imported", "corroborations": 2},
                    ),
                    call(
                        "restore_trimmed",
                        id=ulid(5),
                        kw={"clear_verification": True, "drop_verified_head": True},
                    ),
                    call("delete_tombstone", id=ulid(6)),
                    update(3, preserve=True, body="kept in a batch"),
                ),
            ],
        },
        {
            "name": "batch_refusals",
            "steps": [
                put(1, **VERIFIED),
                batch(
                    write("kept before the refusals"),
                    update(
                        1,
                        force=False,
                        body="a stale snapshot",
                        updated="2001-02-03T04:05:07.000000Z",
                    ),
                    call("put", memory=rec(2), provenance="bogus"),
                    verify(1, verified_head="not a head"),
                    call("restore_trimmed", id="bad id", kw={}),
                    call("restore_trimmed", id=ulid(1), kw={}),
                    tomb(9),
                    call("delete_tombstone", id=ulid(9)),
                    call("restore", id=ulid(9)),
                    call("standing", id=ulid(9), answer=ANSWER),
                    update(1, standing=[-1, "s", "a"], body="a bad answer"),
                    episode(""),
                    call("delete_conflict", id="C9"),
                    batch(
                        write("taken back with its nested batch"),
                        tomb(1),
                        episode(),
                        raise_=True,
                    ),
                    batch(write("kept with its nested batch")),
                    update(1, preserve=True, body="kept after the refusals"),
                ),
            ],
        },
        {
            "name": "batch_aborted",
            "steps": [
                put(1),
                batch(
                    write("not kept", home=HOME, standing=ANSWER),
                    tomb(1),
                    call("membership", kind="project_remote", row=REMOTE),
                    episode(),
                    raise_=True,
                ),
                write("kept after the aborted batch"),
            ],
        },
        {
            "name": "refusal_order_at_depth_0",
            "steps": [
                put(1),
                sql("UPDATE meta SET value = '99' WHERE key = 'min_writer_revision'"),
                call("put", memory=rec(2), provenance="bogus"),
                write(standing=[2, "s", "a"]),
                verify(1, verified_head="not a head"),
                call("restore_trimmed", id="bad id", kw={}),
                call("put", memory=rec(2)),
                # The writer check holds the connection to reading; a
                # batch begun after it is lifted is refused by that check.
                sql("PRAGMA query_only = OFF"),
                batch(write("never written")),
            ],
        },
        {
            # The writer check leaves the connection held to reading, so
            # every later writer and batch is refused at its BEGIN.
            "name": "read_only_left_on",
            "steps": [
                put(1),
                sql("UPDATE meta SET value = '99' WHERE key = 'min_writer_revision'"),
                call("put", memory=rec(3)),
                call("put", memory=rec(3)),
                batch(write("never written")),
                write("never written either"),
                episode(),
                call("standing", id=ulid(1), answer=ANSWER),
                call("membership", kind="project_remote", row=REMOTE),
                tomb(1),
            ],
        },
        {
            # A writer that fails after it wrote takes back only its own
            # rows: the tombstone a failed restore deleted, the record a
            # failed tombstone deleted.
            "name": "batch_writer_fails_after_writing",
            "steps": [
                put(1),
                put(2),
                tomb(1),
                batch(
                    refuse_insert("memories", 1),
                    call("restore", id=ulid(1)),
                    DROP_REFUSAL,
                    refuse_insert("tombstones", 2),
                    tomb(2),
                    DROP_REFUSAL,
                    write("kept after the failed writers"),
                ),
            ],
        },
        {
            # SQLite ended the batch's transaction: each writer's checks
            # before its savepoint answer first, the rest and the batch's
            # end answer OperationalError.
            "name": "batch_after_sqlite_ended",
            "steps": [
                put(1),
                batch(
                    raw("ROLLBACK"),
                    verify(1, verified_head="not a head"),
                    call("restore_trimmed", id="bad id", kw={}),
                    call("put", memory=rec(2), provenance="bogus"),
                    call(
                        "put_tombstone",
                        dead=tombstone(6),
                        kw={"provenance": "bogus"},
                    ),
                    verify(1),
                    write("never written"),
                    tomb(1),
                ),
                write("written after the batch"),
            ],
        },
    ]


def caller(
    project: str | None = "P001",
    checkout: str | None = "C1",
    *,
    outcome: str = "resolved",
    head: str | None = HEAD,
    session: str | None = "s9",
    refuse: bool | str = False,
) -> dict[str, Any]:
    """A caller of `_stamp`: its resolution's outcome, project and
    checkout, its location's head and session, and whether its model's
    `add_witness` raises: a ValueError, or for ``"os"`` an OSError."""
    return {
        "outcome": outcome,
        "project": project,
        "checkout": checkout,
        "head": head,
        "session": session,
        "refuse": refuse,
    }


def stamp(
    n: int,
    who: dict[str, Any] | None,
    *between: dict[str, Any],
    home_it: bool = True,
    **kw: Any,
) -> dict[str, Any]:
    """`handlers.verify._stamp` over the snapshot `load_one` answers, with
    the steps `between` run after the load and before the stamp."""
    return call(
        "stamp",
        id=ulid(n),
        caller=who,
        between=list(between),
        home_it=home_it,
        kw=kw,
        session=None,
    )


#: A tree no machine has, so `realpath` answers it as it is spelled.
TREE = "/bm-no-such-root/tree"


def read_at(
    live_root: str | None = TREE,
    caller_root: str | None = TREE,
    *,
    anchor: bool = False,
    anchoring: bool = True,
) -> dict[str, Any]:
    """Where `_stamp_or_stale` is told the record was read: whether it
    has an anchor, whether the caller was resolved (`anchoring`) and that
    anchoring's `caller_root`, and the live root."""
    return {
        "anchor": anchor,
        "anchoring": anchoring,
        "caller_root": caller_root,
        "live_root": live_root,
    }


def stamp_or_stale(
    n: int,
    who: dict[str, Any] | None,
    *between: dict[str, Any],
    at: dict[str, Any] | None = None,
    named: int | None = None,
    note: str | None = None,
    symbols: dict[str, Any] | None = None,
    **kw: Any,
) -> dict[str, Any]:
    """The end of `memory_verify` (866-885) over the same snapshot:
    `_stamp_or_stale` called for the id `named` (the snapshot's own unless
    given) and read at `at`, then for a stamped record `_verify_response`
    with `note` and a symbol report of `symbols`, with a recorder that
    keeps what it is told."""
    step = stamp(n, who, *between, **kw)
    del step["home_it"]
    step["call"] = "stamp_or_stale"
    step["named"] = ulid(n if named is None else named)
    step["at"] = read_at() if at is None else at
    step["note"] = note
    step["symbols"] = _sym() if symbols is None else symbols
    return step


def home_row(n: int) -> dict[str, Any]:
    row = {
        "record_id": ulid(n),
        "kind": "memory",
        "project": "P009",
        "checkout": None,
        "rule": "given",
        "decided": "2001-02-03T04:05:06.000000Z",
    }
    return call("membership", kind="home", row=row)


def stamp_cases() -> list[dict[str, Any]]:
    """`_stamp`: the stamp, the home and the witness in one batch."""
    return [
        {
            # The stamp, the caller's home and its witness; the second
            # stamp finds the home and writes the stamp and a witness.
            "name": "stamp_homes_and_witnesses",
            "steps": [
                put(1),
                stamp(1, caller(), verified_paths=["src/a.py"], verified_head=HEAD),
                stamp(1, caller(checkout=None), claims=["claim one"]),
                stamp(1, caller(checkout=""), verified_commits=["c1"]),
            ],
        },
        {
            # A home another writer gave stands; `home_it` False reads no
            # home and writes none; no caller writes the stamp alone.
            "name": "stamp_keeps_a_home",
            "steps": [
                put(1),
                put(2),
                put(3),
                home_row(1),
                stamp(1, caller()),
                stamp(2, caller(), home_it=False),
                stamp(3, None, verified_versions=["v1"]),
                stamp(3, None, home_it=False),
            ],
        },
        {
            # No witness without a project, in global or without a head;
            # a resolution that read nothing homes the record at the
            # location's provisional project.
            "name": "stamp_callers",
            "steps": [
                put(1),
                put(2),
                put(3),
                put(4),
                put(5),
                stamp(1, caller(project=None)),
                stamp(2, caller(project="global", checkout=None)),
                stamp(3, caller(head=None)),
                stamp(4, caller(head="")),
                stamp(5, caller(outcome="indeterminate")),
                put(6),
                stamp(6, caller(outcome="deferred", session=None)),
            ],
        },
        {
            # The compare of both snapshot fields: an update or a stamp
            # that landed after the load refuses this one, and nothing of
            # it is written.
            "name": "stamp_stale_snapshot",
            "steps": [
                put(1),
                put(2),
                stamp(1, caller(), update(1, body="edited after the load")),
                stamp(2, caller(), verify(2)),
                stamp(2, caller()),
            ],
        },
        {
            # A refusal after the stamp takes the stamp and the home back:
            # the witness's, the home row's, the stamp's own (a head that is
            # none, a record removed after the load).
            "name": "stamp_rolls_back",
            "steps": [
                put(1),
                put(2),
                stamp(1, caller(refuse=True)),
                batch(REFUSE_HOME, stamp(1, caller()), DROP_REFUSAL),
                stamp(1, caller(), verified_head="not a head"),
                stamp(2, caller(), tomb(2)),
                stamp(1, caller()),
            ],
        },
        {
            # Inside a batch already held the stamp joins it: a refused
            # stamp is taken back alone and the batch goes on; an aborted
            # batch takes a landed stamp back with it.
            "name": "stamp_in_a_batch",
            "steps": [
                put(1),
                put(2),
                batch(
                    stamp(1, caller(refuse=True)),
                    write("written beside a refused stamp"),
                    stamp(2, caller()),
                ),
                batch(stamp(1, caller()), raise_=True),
                stamp(1, caller()),
            ],
        },
        {
            # `_stamp_or_stale`: the stamp as it is; a stale snapshot
            # recorded and answered, whichever writer moved the record,
            # and nothing written; the record gone raises as the store
            # words it.
            "name": "stamp_or_stale_answers_a_stale_snapshot",
            "steps": [
                put(1),
                put(2),
                put(3),
                stamp_or_stale(
                    1, caller(), verified_paths=["src/a.py"], note="read it"
                ),
                stamp_or_stale(1, caller(), update(1, body="edited after the load")),
                stamp_or_stale(2, None, verify(2), at=read_at(None), named=3),
                stamp_or_stale(3, caller(), tomb(3)),
                stamp_or_stale(2, caller()),
            ],
        },
        {
            # An OSError under the stamp is a ValueError naming the id
            # the tool was called with and takes the stamp back; any
            # other error is raised as it is.
            "name": "stamp_or_stale_words_an_os_error",
            "steps": [
                put(1),
                put(2),
                stamp_or_stale(1, caller(refuse="os")),
                stamp_or_stale(1, caller(refuse="os"), named=2),
                stamp_or_stale(1, caller(refuse=True)),
                batch(REFUSE_HOME, stamp_or_stale(2, caller()), DROP_REFUSAL),
                batch(
                    stamp_or_stale(2, caller(refuse="os")),
                    stamp_or_stale(1, caller(), verify(1)),
                    stamp_or_stale(1, caller()),
                ),
            ],
        },
        {
            # The home follows where the record was read: the caller's
            # own tree with no anchor homes it; an anchor, another tree,
            # no live root, a caller with no live view or no resolved
            # caller leave it without one.
            "name": "stamp_or_stale_homes_the_callers_tree",
            "steps": [
                *(put(n) for n in range(1, 7)),
                stamp_or_stale(1, caller()),
                stamp_or_stale(2, caller(), at=read_at(anchor=True)),
                stamp_or_stale(3, caller(), at=read_at(TREE + "/sub")),
                stamp_or_stale(4, caller(), at=read_at(None)),
                stamp_or_stale(5, caller(), at=read_at(caller_root=None)),
                stamp_or_stale(6, caller(), at=read_at(anchoring=False)),
            ],
        },
        {
            # Everything the body attests reaches the stamp as given, an
            # empty list and an empty map clearing what was stored and
            # None keeping it; the response carries the stamped record,
            # the note and the symbol report, and its event is recorded.
            "name": "stamp_or_stale_attests_and_responds",
            "steps": [
                put(1),
                stamp_or_stale(
                    1,
                    caller(),
                    note="checked \u00e9 by hand",
                    symbols=_sym(
                        checked=[
                            ("resolve", "src/a.py", "top_level"),
                            ("gone", "src/a.py", "absent"),
                        ],
                        unresolved=[("other", "src/b.py", "unresolved")],
                    ),
                    verified_paths=["src/a.py", "docs/b.md"],
                    verified_commits=["c1", "c2"],
                    verified_versions=["v1"],
                    verified_absent_paths=["old.py"],
                    verified_path_targets=[
                        ["src/a.py", "src/a.py"],
                        ["docs/b.md", None],
                    ],
                    verified_absent_path_targets=[["old.py", "old.py"]],
                    claims=["src/a.py :: resolve"],
                    verified_head=HEAD,
                ),
                stamp_or_stale(1, None),
                stamp_or_stale(
                    1,
                    None,
                    verified_paths=[],
                    verified_commits=[],
                    verified_versions=[],
                    verified_absent_paths=[],
                    verified_path_targets=[],
                    verified_absent_path_targets=[],
                    claims=[],
                    symbols=_sym(unconfirmed=[("x", "src/a.py", "unconfirmed")]),
                ),
            ],
        },
    ]


class _StampModel:
    """The caller's model as `_stamp` uses it, over the store itself."""

    def __init__(self, store: Store, refuse: bool | str) -> None:
        self.store = store
        self.refuse = refuse

    def home(self, record_id: str) -> Any:
        rows = self.store.membership_rows("homes", where={"record_id": record_id})
        return rows[0] if rows else None

    def unresolved_home(self, loc: Any, *, session: str | None) -> RecordHome:
        return RecordHome(f"U-{session}", None, "provisional")

    def add_witness(
        self, project_id: str, commit: str, *, source: str, history: Any = None
    ) -> None:
        if self.refuse == "os":
            raise OSError("the disk is gone")
        if self.refuse:
            raise ValueError("a witness refused")
        key = f"{commit[:8]}:{source}:{history}"
        self.store.put_membership(
            "project_remote", {"project": project_id, "remote_key": key}
        )


_ATTESTED = (
    "verified_paths",
    "verified_commits",
    "verified_versions",
    "verified_absent_paths",
    "verified_path_targets",
    "verified_absent_path_targets",
    "verified_blobs",
    "claims",
    "verified_head",
)


def _stamp(store: Store, step: dict[str, Any]) -> Any:
    snapshot = store.load_one(step["id"])
    for sub in step["between"]:
        _one(store, sub)
    who = step["caller"]
    made: Any = None
    if who is not None:
        made = Caller(
            location=cast(
                "Any",
                SimpleNamespace(session=who["session"], head=who["head"], history=None),
            ),
            resolution=Resolution(
                who["outcome"], who["project"], who["checkout"], "stamped"
            ),
            model=cast("Any", _StampModel(store, who["refuse"])),
        )
    kw = {name: step["kw"].get(name) for name in _ATTESTED}
    if step["call"] == "stamp_or_stale":
        return _or_stale(store, step, made, snapshot, kw)
    got = hv._stamp(
        cast("Any", SimpleNamespace(store=store)),
        made,
        snapshot,
        home_it=step["home_it"],
        **kw,
    )
    return _payload(record_payload(got))


class _Recorder:
    """A recorder that keeps what it is told."""

    def __init__(self) -> None:
        self.events: list[list[Any]] = []

    def record(self, kind: str, **event: Any) -> None:
        self.events.append([kind, event])


def _or_stale(
    store: Store, step: dict[str, Any], made: Any, snapshot: Memory, kw: dict[str, Any]
) -> Any:
    """`_stamp_or_stale` read where the step says, then
    `_verify_response` of what it stamped."""
    recorder = _Recorder()
    deps = cast("Any", SimpleNamespace(store=store, recorder=recorder))
    at = step["at"]
    anchoring = (
        SimpleNamespace(caller_root=at["caller_root"]) if at["anchoring"] else None
    )
    for name in ("verified_path_targets", "verified_absent_path_targets"):
        if kw[name] is not None:
            kw[name] = dict(kw[name])
    stamped, stale = hv._stamp_or_stale(
        deps,
        step["named"],
        made,
        snapshot,
        anchoring=cast("Any", anchoring),
        anchor=cast("Any", object() if at["anchor"] else None),
        live_root=at["live_root"],
        **kw,
    )
    response = None
    if stamped is not None:
        rows = step["symbols"]
        report = SymbolDriftReport(
            *(
                tuple(SymbolCitation(*row) for row in rows[name])
                for name in ("checked", "unresolved", "unconfirmed")
            )
        )
        response = _payload(hv._verify_response(deps, stamped, step["note"], report))
    return {
        "stamped": None if stamped is None else _payload(record_payload(stamped)),
        "stale": None if stale is None else _payload(stale),
        "response": response,
        "events": _payload(recorder.events),
    }


def _payload(value: Any) -> str:
    return canonical_payload(value)


def _one(store: Store, step: dict[str, Any]) -> Any:
    what = step["call"]
    session = step["session"]
    if what == "batch":
        return _batch(store, step)
    if what in ("stamp", "stamp_or_stale"):
        return _stamp(store, step)
    if what in ("sql", "raw"):
        for statement in step["statements"]:
            store._conn.execute(statement)
        if what == "sql":
            store._conn.commit()
        return None
    if what == "put":
        provenance = step.get("provenance")
        standing = step.get("standing")
        got = store.put_memory(
            Memory.model_validate(step["memory"]),
            provenance=provenance,
            session=session,
            standing=None if standing is None else StandingAnswer(*standing),
        )
        return _payload(record_payload(got))
    if what == "write":
        args = {k: decode(v) for k, v in step["args"].items()}
        home, standing = step["home"], step["standing"]
        got = store.write(
            **args,
            session=session,
            home=None if home is None else RecordHome(*home),
            standing=None if standing is None else StandingAnswer(*standing),
        )
        return _payload(record_payload(got))
    if what == "update":
        standing = step["standing"]
        got = store.update(
            Memory.model_validate(step["memory"]),
            force=step["force"],
            preserve_verification=step["preserve_verification"],
            session=session,
            standing=None if standing is None else StandingAnswer(*standing),
        )
        return _payload(record_payload(got))
    if what == "tombstone":
        dead = store.tombstone(step["id"], "removed", session=session)
        return _payload(record_payload(dead))
    if what == "delete_tombstone":
        store.delete_tombstone(step["id"], session=session)
        return None
    if what == "verify":
        got = store.mark_verified(step["id"], session=session, **step["kw"])
        return _payload(record_payload(got))
    if what == "corroborate":
        found = store.record_corroboration(step["id"], session=session)
        return None if found is None else _payload(record_payload(found))
    if what == "put_tombstone":
        dead = TombstonedMemory.model_validate(step["dead"]["tombstone"])
        got_dead = store.put_tombstone(dead, session=session, **step["kw"])
        return _payload(record_payload(got_dead))
    if what == "restore":
        return _payload(record_payload(store.restore(step["id"], session=session)))
    if what == "restore_trimmed":
        got = store.restore_trimmed(step["id"], session=session, **step["kw"])
        return _payload(record_payload(got))
    if what == "standing":
        row = store.put_standing(
            step["id"], StandingAnswer(*step["answer"]), session=session
        )
        return _payload(row)
    if what == "episode":
        home = step["kw"].get("home")
        kw = {k: v for k, v in step["kw"].items() if k != "home"}
        ep = store.write_episode(
            session_id="s4",
            body=step["body"],
            home=None if home is None else RecordHome(*home),
            **kw,
        )
        return _payload(ep.model_dump(mode="json"))
    if what == "floor":
        ep = store.write_floor(session_id=step["session_id"])
        return _payload(ep.model_dump(mode="json"))
    if what == "membership":
        written = store.put_membership(step["kind"], step["row"], session=session)
        return written.seq
    if what == "put_conflict":
        store.put_conflict(step["record"], session=session)
        return None
    if what == "delete_conflict":
        store.delete_conflict(step["id"], session=session)
        return None
    raise AssertionError(what)


def _batch(store: Store, step: dict[str, Any]) -> dict[str, Any]:
    inner: list[dict[str, Any]] = []
    entered = False
    try:
        with store.batch():
            entered = True
            for sub in step["steps"]:
                try:
                    inner.append({"returned": _one(store, sub)})
                except _Abort:
                    raise
                except Exception as exc:  # noqa: BLE001 - the refusal is the record
                    inner.append({"refusal": _refusal(exc)})
            if step["raise"]:
                raise _Abort
    except _Abort:
        return {"inner": inner, "aborted": True}
    except Exception as exc:
        if not entered:
            raise
        # The block ran and the batch's end refused.
        return {"inner": inner, "aborted": False, "ended": _refusal(exc)}
    return {"inner": inner, "aborted": False}


def generate() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": "store_batch",
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
        }
    ]
    with world():
        runs = [run_case(c, _one) for c in cases() + stamp_cases()]
    opened = runs[0]["opened"]
    for run in runs:
        if run.pop("opened") != opened:
            raise AssertionError(f"{run['case']} opened another state")
    lines[0]["opened"] = opened
    lines += runs
    return {"store_batch.jsonl": _lines(lines)}


def _lines(lines: list[Any]) -> bytes:
    text = "".join(
        json.dumps(line, sort_keys=True, ensure_ascii=True, separators=(",", ":"))
        + "\n"
        for line in lines
    )
    return text.encode("ascii")


# -- membership_alias_store.jsonl ---------------------------------------------


def alias_cases() -> list[dict[str, Any]]:
    k1, k3, k5 = ["K1", "P1"], ["K3", "P1"], ["K5", "P1"]
    return [
        {
            "case": "first_remotes",
            "steps": [
                ["first", "P1"],
                ["mint", "P1"],
                ["first", "P1"],
                ["checkout", "K1", "P1", ["origin", "fork"]],
                ["first", "P1"],
                ["first", "P1"],
                ["committed"],
            ],
        },
        {
            "case": "first_remotes_in_a_batch",
            "steps": [
                ["mint", "P1"],
                [
                    "batch",
                    [
                        ["committed"],
                        ["first", "P1"],
                        ["checkout", "K1", "P1", ["origin"]],
                        ["committed"],
                        ["first", "P1"],
                    ],
                    "rollback",
                ],
                ["committed"],
                ["first", "P1"],
                [
                    "batch",
                    [
                        ["checkout", "K2", "P1", ["upstream"]],
                        ["first", "P1"],
                        ["batch", [["mint", "P2"], ["committed"]], "rollback"],
                        ["committed"],
                    ],
                    "commit",
                ],
                ["first", "P1"],
                ["peek", "P1"],
                ["reopen"],
                ["peek", "P1"],
                ["first", "P1"],
            ],
        },
        {
            "case": "declared",
            "steps": [
                ["declared", "P1", "P2", [k3], []],
                [
                    "batch",
                    [
                        ["joined", "K1"],
                        ["declared", "P1", "P2", [k3], []],
                        ["committed"],
                    ],
                    "rollback",
                ],
                ["joined", "K3"],
                ["declared", "P1", "P2", [k3], []],
                ["declared", "P1", "P4", [k5], []],
                [
                    "batch",
                    [["joined", "K1"], ["declared", "P1", "P4", [k5], []]],
                    "commit",
                ],
                ["declared", "P1", "P4", [k5], []],
                ["reopen"],
                ["declared", "P1", "P4", [k5], []],
                ["declared", "P1", "P2", [k1], []],
            ],
        },
        {
            # A transaction no call owns (as a failed rollback leaves one):
            # committed_seq answers 0 and the rule keeps nothing it read;
            # the next write rolls it back first.
            "case": "residue",
            "steps": [
                ["mint", "P1"],
                ["checkout", "K1", "P1", ["origin"]],
                ["residue"],
                ["committed"],
                ["first", "P1"],
                ["peek", "P1"],
                ["mint", "P2"],
                ["committed"],
                ["first", "P1"],
            ],
        },
    ]


def _model(store: Store) -> Any:
    """`gen_membership_alias_rules._model` over a real store."""
    return mm.Membership(store, "M1", now=lambda: _now(["2026-03-04T05:06:07", 0]))


class _Rollback(Exception):
    """Ends a batch's block in the alias cases, which then rolls back."""


def _sorted(v: Any) -> Any:
    return None if v is None else sorted(v)


def _alias_step(m: Any, store: Store, s: list[Any], out: list[Any]) -> None:
    f = s[0]
    row: dict[str, Any] = {"s": s}
    if f == "mint":
        store.record_membership("project_minted", {"project": s[1]}, session="s1")
    elif f == "checkout":
        put = dict(_CHECKOUT, id=s[1], project=s[2], remotes_json=s[3])
        store.put_membership("checkout", put, session="s1")
    elif f == "joined":
        payload = {"checkout": s[1], "principal": "declaration:me", "project": "P1"}
        store.record_membership("resolution_joined", payload, session="s1")
    elif f == "residue":
        store._conn.execute("BEGIN")
    elif f == "committed":
        row["r"] = store.committed_seq()
    elif f == "peek":
        first_kept: Any = ma._FIRST.get(store) or {}
        kept_now = first_kept.get((store.store_id, s[1]))
        row["memo"] = (
            None
            if kept_now is None
            else [kept_now[0], kept_now[1], _sorted(kept_now[2])]
        )
    elif f == "first":
        row["r"] = _sorted(ma._first_remotes(m, s[1]))
        first: Any = ma._FIRST.get(store) or {}
        found = first.get((store.store_id, s[1]))
        row["memo"] = None if found is None else [found[0], found[1], _sorted(found[2])]
    elif f == "declared":
        clones = [_clone(c) for c in s[3]]
        full = [_clone(c) for c in s[4]]
        row["r"] = ma._declared(m, s[1], s[2], clones, full)
        key = (s[1], s[2], frozenset(c.id for c in (*clones, *full)))
        kept = (store.store_id, s[1], s[2]) in ma._DECLARED
        scanned: Any = ma._SCANNED.get(store) or {}
        row["memo"] = [kept, scanned.get(key)]
    elif f == "batch":
        inner: list[Any] = []
        try:
            with store.batch():
                for sub in s[1]:
                    _alias_step(m, store, sub, inner)
                if s[2] == "rollback":
                    raise _Rollback
        except _Rollback:
            pass
        row["inner"] = inner
        del row["s"]
        row["s"] = ["batch", s[2]]
    else:
        raise AssertionError(f)
    out.append(row)


def _alias_run(case: dict[str, Any]) -> dict[str, Any]:
    ma._clear()
    steps: list[Any] = []
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw) / "c"
        _made("created", {}, root)
        file = root / "memory.sqlite"
        with _engine():
            store = Store.open(
                file, keys_dir=root / "keys", allow_rekey=True, strict_provenance=False
            )
        try:
            m = _model(store)
            for s in case["steps"]:
                if s[0] == "reopen":
                    store.close()
                    with _engine():
                        store = Store.open(
                            file,
                            keys_dir=root / "keys",
                            allow_rekey=True,
                            strict_provenance=False,
                        )
                    m = _model(store)
                    steps.append({"s": s})
                    continue
                _alias_step(m, store, s, steps)
        finally:
            store.close()
        shutil.rmtree(root, ignore_errors=True)
    ma._clear()
    return {"case": case["case"], "input": case["steps"], "steps": steps}


def generate_alias() -> dict[str, bytes]:
    lines: list[Any] = [
        {
            "fixture": "membership_alias_store",
            "store_id": STORE_ID,
            "engine_version": ENGINE,
            "checkout": enc(_CHECKOUT),
        }
    ]
    with world():
        lines += [_alias_run(c) for c in alias_cases()]
    return {"membership_alias_store.jsonl": _lines(lines)}
