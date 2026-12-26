"""The ladder of `membership.py` (design 3.2): how a location resolves.

`resolve` runs the rungs for one `Location` in one store transaction:
`_tally` collects each project's witnesses and `_strength` counts them,
`_first_sight` takes a new checkout to `_join`, `_ask` or `_new`,
`_observe` adds what a sighting shows, and `_subproject` and
`_resolve_folder` read nested project files and plain folders;
`_by_object` reads rung 2; `_asked_folder` finds the folder a question
is open about after it. The rules for a git directory several machines
see under other numbers live in `membership_shared` (ENG-215).

Each function takes the model as `self: Membership` and reaches its state
(`_store`, `_rows`, `_remint`) and core methods through it; the class
binds every one by name. This module lives apart from `membership.py` to
keep each module under the package's 2,000-line bound (ENG-96). It
imports the standard library, the records, lines and rows modules,
`history` (for `quoted`, which writes a value the evidence of a question
names as the lines write theirs, ENG-193), `location` (for `view_path`,
and `_evicted` for the token read again, `_token_now`), `checkout_token`
(that read), `location_git` (for the bounded read of a declared folder,
`prefetch_declared`, and of the token), `location_witness` (for the
exchange's one question of the planned views, `prefetch_liveness`),
`membership_alias` (an alias clone's join, `_observe`, ENG-207),
`membership_shared`, and `membership` only under TYPE_CHECKING.
"""

from __future__ import annotations

import dataclasses
import json
import os
from collections import defaultdict
from collections.abc import Callable, Collection, Mapping, MutableMapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import TYPE_CHECKING, Any

from . import checkout_token, location, project_file
from .history import quoted
from .location import view_path
from .location_git import PROBE_BUDGET, UNANSWERED, bounded_read, bounded_reads
from .location_witness import NeedWitnesses
from .membership_alias import planned, rejoin
from .membership_lines import (
    line_legacy,
    line_across_boundary,
    line_asked_there,
    line_came_inside,
    line_content_crowded,
    line_deferred,
    line_file_contradiction,
    line_first_sight,
    line_folder_project,
    line_joined,
    line_new,
    line_new_folder,
    line_outside_wall,
    line_remote_diverged,
    line_subproject,
    line_unreadable,
)
from .membership_queries import _restatement
from .membership_records import (
    A,
    ANSWERED,
    ASK,
    CONNECTED_LATER,
    CONTENT_MATCH,
    CONTENT_MAX,
    COPIED_PART,
    DEFERRED,
    DIFFERENT,
    FILE_CONTRADICTION,
    FIRST_SIGHT,
    FOLDER,
    GLOBAL,
    GLOBAL_OUTCOME,
    HB,
    HF,
    INDETERMINATE,
    LINKED,
    LIVE,
    NEW,
    OPEN,
    OUTSIDE,
    PRIMARY,
    REMOTE_DIVERGED,
    SAME,
    SILENT,
    SUBPROJECT_CONTRADICTION,
    SUPERSEDED,
    UNPROVEN,
    UNREADABLE,
    UNRESOLVED,
    WALK_LIMIT,
    WITHDRAWN,
    WORDS,
    B,
    C,
    Checkout,
    D,
    F,
    H,
    IndependentReader,
    Location,
    NeedIndependent,
    O,
    ObjectKey,
    PLACEHOLDER,
    ProjectFileRef,
    Project,
    Proposal,
    R,
    Resolution,
    S,
    Specific,
    T,
    View,
    manifest_match,
    _HISTORY,
    _basename,
    _dir_key,
    _found_token,
    _inside,
    _live_key,
    _norm,
    _same_number,
    _same_path,
    LEGACY,
    LEGACY_NO_LIVE_CHECKOUT,
)
from .membership_rows import _Tally, _proposal_from, _signature, _unwritten
from .membership_shared import (
    ASK_WHICH,
    HEAL,
    _ask_which,
    _asked_here,
    _asked_plan,
    _healed,
    _restamped,
    _retire_into,
    _view_made,
    retired_into,
)

if TYPE_CHECKING:
    from .membership import Membership


# -- the tally --------------------------------------------------------------------------


def _tally(
    self: Membership, loc: Location, tenant: str | None, exclude: Collection[str] = ()
) -> _Tally:
    """Every witness the location shows for each project, with the
    contradictions of design 3.3, the boundary and the token's own
    rules applied."""
    t = _Tally()
    cands: dict[str, set[str]] = defaultdict(set)
    t.held = self._held(loc, exclude)
    for pid in t.held:
        cands[pid].add(H)
    if not t.held and loc.born:
        for pid in self._rewritten(loc, exclude):
            cands[pid].add(HF)
    # R: every remote, and a path remote naming where a checkout was seen.
    if loc.remote_keys:
        for row in self._store.membership_rows(
            "project_remotes", column_in=("remote_key", sorted(loc.remote_keys))
        ):
            pid = self._canon(str(row["project"]))
            if pid not in exclude:
                cands[pid].add(R)
        local = [k[len("local:") :] for k in loc.remote_keys if k.startswith("local:")]
        for path in local:
            for v in self._store.membership_rows(
                "checkout_views", where={"path": _norm(path)}
            ):
                seen = self.checkout(str(v["checkout"]))
                if seen.kind == UNRESOLVED:
                    continue
                pid = self._canon(seen.project)
                if pid not in exclude:
                    cands[pid].add(R)
    # A: a project 8.x left at its main address, with no checkout but gone
    # ones. 8.x showed its records to whatever repository was there.
    for pid in self.left_at(loc.main_keys):
        if pid not in exclude:
            cands[pid].add(A)
    # D: a declared remote stands in for history in a shallow clone only.
    if loc.shallow:
        for row in self._store.membership_rows(
            "declared_remotes", column_in=("remote_key", sorted(loc.remote_keys))
        ):
            pid = self._canon(str(row["project"]))
            if pid not in exclude and R in cands.get(pid, ()):
                cands[pid].add(D)
    rf = loc.root_file
    bound_file = self._file_binding(rf.id) if rf is not None else None
    if bound_file is not None and bound_file not in exclude:
        cands[bound_file].add(F)
    carriers: list[Checkout] = []
    if loc.token:
        carriers = self._checkouts(where={"token": loc.token})
        for k in carriers:
            pid = self._canon(k.project)
            if pid not in exclude:
                cands[pid].add(T)
    # B: this machine only; a checkout of the machine this one was copied
    # from may still be live there, so it joins as a new checkout instead.
    if loc.kind == PRIMARY and loc.born:
        _at_the_path(self, loc, t, cands, exclude)
    # Hb: the file contents of the witness commits, for a project the
    # file or the remote names where the history did not speak.
    named = [p for p, c in cands.items() if ({F, R} & c) and not ({H, HF, A} & c)]
    if named and loc.born and loc.history is not None:
        index: dict[str, set[str]] = defaultdict(set)
        per_witness: dict[str, dict[str, set[str]]] = {}
        for pid in named:
            per: dict[str, set[str]] = defaultdict(set)
            for row in self._store.membership_rows(
                "project_blobs", column_in=("project", self._members(pid))
            ):
                index[str(row["blob"])].add(pid)
                per[str(row["witness"])].add(str(row["blob"]))
            per_witness[pid] = per
        got = set(loc.history.holds_objects(sorted(index))) if index else set()
        for pid in named:
            for blobs in per_witness[pid].values():
                held_here = len(blobs & got)
                if held_here >= 2 and 2 * held_here >= len(blobs):
                    cands[pid].add(HB)
                    break
    # The boundary: nothing joins across it. One the repository's own file
    # is the first to declare has no known project inside but those with a
    # checkout in its folder, a deleted clone of this one's say.
    walls = self._new_walls(loc)
    for pid in list(cands):
        apart = bool(walls) and not self._seen_in(pid, walls)
        if apart or self.project(pid).tenant != tenant:
            t.dropped.append(pid)
            del cands[pid]
    # The token's own rules.
    for pid in list(cands):
        if T not in cands[pid]:
            continue
        mine = [k for k in carriers if self._canon(k.project) == pid]
        live = [
            k for k in mine if k.machine == loc.machine and self.view_state(k) == LIVE
        ]
        shares = pid in t.held
        others_hold = any(q != pid and (_HISTORY & cands[q]) for q in cands)
        if (
            loc.born
            and not shares
            and not ({HF, HB} & cands[pid])
            and (self._has_witnesses(pid) or others_hold)
        ):
            # History outranks the token: this line has another history.
            cands[pid].discard(T)
            t.superseded.append(pid)
            if not cands[pid]:
                del cands[pid]
            continue
        if live and not shares:
            where = live[0].newest_view
            t.contradictions.append(
                (
                    "token_shared_no_commit",
                    pid,
                    "carries the checkout token of "
                    f"{quoted(where.path) if where else live[0].id}, a live "
                    "checkout with no commit in common",
                )
            )
    _without_placeholders(self, loc, cands)
    _without_late(self, cands)
    # The project file's claim against the history.
    if bound_file is not None and bound_file in cands:
        if not (_HISTORY & cands[bound_file]):
            others = [q for q in cands if q != bound_file and ({H, HF} & cands[q])]
            if others:
                t.contradictions.append(
                    (
                        "file_names_other_history",
                        bound_file,
                        f"its project file names {self._name(bound_file)} "
                        "but it holds the commits of "
                        + ", ".join(self._name(q) for q in others),
                    )
                )
    t.cands = {p: set(c) for p, c in cands.items()}
    return t


def _without_placeholders(
    self: Membership, loc: Location, cands: MutableMapping[str, set[str]]
) -> None:
    """Beside a settled project, a placeholder (`PLACEHOLDER`) is no
    candidate: it is a clone nobody has placed yet, and what it holds was
    read off that clone alone. Counted, it hid the project itself: it holds
    the newest commit, or is the only one with a changed address, so every
    later clone went into it with no word, and stayed there when the answer
    was ``separate``. Kept is the one whose own checkout stood at this path
    (B), which goes on as that checkout and has its question weighed again,
    and, where no settled project has two witnesses, the one whose token
    this is a copy of (T), so what was written before the copy is here, or
    that has two itself: another clone of the asked repository, whose notes
    are its own and whose one question is asked here too (`_asked_there`).
    Given a placeholder of its own, it was a second project for good once
    both were answered ``separate``."""
    asked = [p for p in cands if self.project(p).provisional in PLACEHOLDER]
    settled = [p for p in cands if p not in asked]
    if not asked or not settled:
        return
    strong = any(self._strength(loc, p, cands[p]) >= 2 for p in settled)
    for pid in asked:
        same = T in cands[pid] or self._strength(loc, pid, cands[pid]) >= 2
        if B not in cands[pid] and (strong or not same):
            del cands[pid]


def _without_late(self: Membership, cands: MutableMapping[str, set[str]]) -> None:
    """A project still asked whether it is another one (`_asked_late`) is no
    candidate beside others either, or each clone of the repository would be
    asked which of the two it is. Kept is one whose own checkout stood at this
    path (B) or is copied here (T): what was written there is here. Unlike a
    placeholder's, two witnesses of its own keep it in no place: every address
    it names is the other project's too, so a clone it alone knows the commit
    of is asked about that one, and the answer given at either settles it."""
    if len(cands) < 2:
        return
    late = {
        self._canon(self.checkout(str(row["checkout"])).project)
        for row in self._store.membership_rows(
            "proposals", where={"state": OPEN, "kind": FIRST_SIGHT}
        )
        if row["reason"] == CONNECTED_LATER
    }
    if late.issuperset(cands):
        return
    for pid in late.intersection(cands):
        if not {B, T} & cands[pid]:
            del cands[pid]


def _at_the_path(
    self: Membership,
    loc: Location,
    t: _Tally,
    cands: MutableMapping[str, set[str]],
    exclude: Collection[str],
) -> None:
    """B (`_tally`): a checkout of this machine recorded at the caller's
    path, at another object, of a project that holds the caller's
    commits, whose view holds it nowhere now. Another object includes the
    same device and inode number without birth time to prove it the
    recorded one, which rung 2 did not continue (an inode number can be
    reused, E15; B20 joins it as the same object where it stands alone).
    A token of another lineage refutes it (a re-clone), unless a view of
    its files on another machine made or recorded that token (ENG-215).
    A checkout retired into another record of its git directory is none
    (`membership_shared.retired_into`, as rung 2 reads it): its records
    are homed at that one, so re-keying it at a path of its own that the
    other never had would bring it back holding none."""
    for v in self._store.membership_rows(
        "checkout_views",
        where={"machine": loc.machine, "path": _norm(loc.root or loc.cwd)},
    ):
        k = self.checkout(str(v["checkout"]))
        if k.kind != PRIMARY or k.machine != loc.machine:
            continue
        if retired_into(self, k):
            continue
        key = k.object_key
        if key == loc.object_key and (
            key is None or key.compare(loc.object_key) != UNPROVEN
        ):
            continue
        pid = self._canon(k.project)
        if pid in exclude or pid not in t.held:
            continue
        if k.token_refutes(loc.token) and not _view_made(self, k, loc.token):
            continue
        if self.live_view(k) is None:
            cands[pid].add(B)
            t.rekey[pid] = k.id


def _strength(
    self: Membership, loc: Location, project_id: str, codes: Collection[str]
) -> int:
    """How many independent witnesses the codes count as (design 2.2):
    H, Hf and Hb are one history witness, Hb counts only beside H, Hf
    or R, F with R counts as two only where history cannot speak, and
    T alone counts as two only for a commit-less caller and project. A counts
    as two: what 8.x left at the address goes to the repository there, and to
    no other, so beside another witness R says nothing of a project that holds
    what 8.x left at another address (`_left_elsewhere`): a fork that names it
    as its ``upstream`` holds its commits too."""
    c = set(codes) - {C}
    if HB in c and not ({H, HF, R} & c):
        c.discard(HB)
    if c & {HF, HB}:
        c = (c - {HF, HB}) | {H}
    n = len(c)
    if {F, R} <= c and H not in c and loc.born and not loc.shallow:
        n -= 1
    if c == {T}:
        n = 2 if (not loc.born and not self._has_witnesses(project_id)) else 1
    if A in c:
        return max(n, 2)
    if n > 1 and R in c and D not in c and self._left_elsewhere(project_id, loc):
        n -= 1
    return n


# -- the ladder --------------------------------------------------------------------------


def resolve(
    self: Membership,
    loc: Location,
    *,
    strict: bool = False,
    declared: MutableMapping[str, str | None] | None = None,
) -> Resolution:
    """The ladder of design 3.2 for one location, in one store
    transaction. `strict` is the A3 switch (decision D8,
    ``membership.strict``): a join resting on history without F or B
    asks. The liveness of the recorded views the ladder may read is read
    first, outside the transaction and bounded (`prefetch_liveness`,
    ENG-156), and enters it as values: a view on a hung mount reads
    unreachable without holding the store's write lock. A declared
    folder's stored spelling is read the same way, side by side with the
    views (`prefetch_declared`), so a share hung under a view and a
    declared folder costs one budget, not one each (ENG-213). `declared`
    holds the folders an earlier round of the witness exchange read, taken
    as read, and takes this round's reads, so an exchange reads each
    folder once (`location_witness.ExchangeReads`).
    Inside a transaction its caller holds, the lock is held already and
    nothing is read first: the migration, which resolves inside its own,
    reads both for every location it resolves before it opens it
    (`membership_migrate._Run.prefetch`, ENG-204). A view not read before
    is read in the transaction, bounded; a declared folder not read
    before is compared as stored. Where the most-specific rule wants
    git's reading of tied witnesses (ENG-203), the transaction rolls back
    before any token is written (`NeedIndependent`, raised ahead of a join
    or a question), git reads them with no lock held, and the ladder runs
    once more with the answer; in the witness exchange the client's git
    reads them, asked in a round of its own (`AnsweredHistory.independent`,
    ENG-216); inside a caller's transaction git is not asked. A capture
    that may predate another resolution's re-mint is read again in each
    attempt's transaction (`_token_now`), since another process can
    re-mint while git is asked."""
    outside = not self._store.in_batch
    with self.liveness_held():
        if outside:
            self.prefetch_declared(
                [loc],
                beside=lambda: self.prefetch_liveness(self._liveness_plan(loc)),
                kept=declared,
            )
        asked: dict[tuple[str, ...], frozenset[str] | None] | None = (
            {} if outside else None
        )
        self._ancestry = asked
        try:
            while True:
                try:
                    with self._call():
                        loc = _token_now(self, loc)
                        res = self._settle_unresolved(loc, self._resolve(loc, strict))
                        rows = tuple(self._rows)
                        remint = self._remint is not None
                    break
                except NeedIndependent as need:
                    history = loc.history
                    if asked is None or not isinstance(history, IndependentReader):
                        raise
                    asked[need.commits] = history.independent(need.commits)
        finally:
            self._ancestry = None
    return dataclasses.replace(res, rows=rows, remint_token=remint)


def _token_now(self: Membership, loc: Location) -> Location:
    """`loc` holding the checkout token its git directory holds now, where
    its capture may predate another resolution's re-mint (ENG-214): a
    checkout of its machine is recorded at its object and none records its
    token. A resolution that re-minted the token, in this process or
    another, wrote the file in its transaction and committed before this
    one began, so a read here sees the file as the store records it. Read
    only where the model reads this process's namespace
    (`Membership.reads_here`; a hook client's own re-mint is the claim's
    and `AnsweredToken.located`'s, ENG-205), bounded and never fetching an
    evicted file (`_token_read`). Otherwise, and where the file holds the
    same token, none, or does not answer, `loc` as given; a sighting whose
    token is recorded reads nothing."""
    token = loc.token or loc.token_written
    key = loc.object_key
    if not (token and loc.git_dir and key is not None) or not (
        loc.machine == self.machine and self.reads_here
    ):
        return loc
    at = self._checkouts(
        where={
            "machine": loc.machine,
            "object_device": key.device,
            "object_inode": key.inode,
        }
    )
    if not at or any(k.token == token for k in at):
        return loc
    found = _token_read(loc.git_dir)
    if found is None or found == token:
        return loc
    return dataclasses.replace(
        loc, token=found, token_written=None, token_status="present"
    )


def _token_read(git_dir: str) -> str | None:
    """The checkout token `git_dir` holds now, read within `PROBE_BUDGET`
    (`bounded_read`, ENG-156), or None: none there, a file a provider holds
    elsewhere, never fetched here (design 3.1, D19), or a read that did not
    answer in time. Its stat is inside the bound too: the read is made in
    the store transaction, and a hung mount holds no write lock past it."""
    path = str(checkout_token.token_path(git_dir))

    def read() -> str | None:
        if location._evicted(os.stat(path)):
            return None
        return checkout_token.read(git_dir).token

    try:
        got = bounded_read(path, "token", read, PROBE_BUDGET)
    except OSError:
        return None
    return None if got is UNANSWERED else got


def _by_object(self: Membership, loc: Location) -> tuple[Checkout | None, str]:
    """Rung 2, O: the checkout whose git directory (or folder) object
    this is, on this machine, and how it is continued (`_rung_two`)."""
    k, how, _first, _settled = _rung_two(self, loc)
    return k, how


def _rung_two(
    self: Membership, loc: Location
) -> tuple[Checkout | None, str, Checkout | None, Checkout | None]:
    """Rung 2: the first checkout in order at this object on this machine
    that birth time or `_continuity` continues. One the token found
    continues only as a re-mint (``remint``, ENG-205 and ENG-215) yields
    to a later one that birth time continues or that records the token
    found, and to no other: two records of one git directory, as a reader
    before 9.0.0rc18 leaves them after a re-mint it missed, resolve to the
    one that records the token. Unless that later one is the second
    checkout a resolution that could not read another machine's re-mint
    of the git directory registered, which no one chose: it yields to the
    earlier one in turn where that hides none of its records (returned
    fourth, to be retired into it), and else it stays, the earlier one
    returned third for the question naming both
    (`membership_shared._healed`, ENG-215). A record retired into another
    (`membership_shared.retired_into`) is not read: the one it was
    retired into holds its records and takes the git directory's next
    re-mint, where the retired one, first in order, would be continued by
    it and brought back holding none. One read of its ``checkout_retired``
    rows for each retired checkout here, as a checkout retired as quiet
    only is read as before (a sighting brings it back). Reads only."""
    key = loc.object_key
    if key is None:
        return None, "", None, None
    reminted: Checkout | None = None
    for k in self._checkouts(
        where={
            "machine": loc.machine,
            "object_device": key.device,
            "object_inode": key.inode,
        }
    ):
        if k.object_key is None or retired_into(self, k):
            continue
        verdict = k.object_key.compare(key)
        if verdict == SAME:
            return k, "birth", None, None
        if verdict != UNPROVEN or (
            reminted is not None and k.token != _found_token(k, loc)
        ):
            continue
        ok, how = self._continuity(k, loc)
        if ok and reminted is not None:
            read = _healed(self, reminted, k, loc)
            if read == HEAL:
                return reminted, "remint", None, k
            if read == ASK_WHICH:
                return k, how, reminted, None
        if ok and (how != "remint" or reminted is not None):
            return k, how, None, None
        if ok:
            reminted = k
    if reminted is None:
        return None, "", None, None
    return reminted, "remint", None, None


def _liveness_plan(self: Membership, loc: Location) -> list[tuple[Checkout, View]]:
    """The recorded views on this machine whose liveness the ladder may
    read for `loc`, read from the tables before its transaction (ENG-156):
    a known checkout's views when `loc` is a new path of it (a view added
    or moved); else the checkouts of its object store (S: git's pointers
    read a live view), those at its path (B), those carrying its token
    (T), those of the project its file names (the folder rungs) and, for a
    commit-less caller, every checkout of a project with no witness (C).
    Either way, the views the sighting reads to place a question (ENG-215)
    for the known checkout's project, or the projects of those checkouts:
    those of this machine's checkouts holding a question about another
    project open on one of them (`membership_shared._asked_plan`, which
    reads a heal's too), and at an alias clone's sighting, those of the
    ones of the projects the rule reads holding any question
    (`membership_alias.planned`). A view the ladder reads that is not
    here is read in the transaction, bounded the same way; a question the
    client must answer first (the witness exchange) ends the plan where
    it stands."""
    if loc.state == UNREADABLE:
        return []
    pairs: dict[tuple[str, str], tuple[Checkout, View]] = {}

    def add(ks: Collection[Checkout]) -> None:
        for k in ks:
            if k.kind == UNRESOLVED:
                continue
            for v in k.views_on(self.machine):
                pairs.setdefault((k.id, v.path), (k, v))

    path = loc.root or loc.cwd
    try:
        self._projects = None
        k, _how, _first, settled = _rung_two(self, loc)
        if k is not None:
            if not any(_same_path(v.path, path) for v in k.views_on(loc.machine)):
                add([k])
            also, held = planned(self, [k.project], loc, k)
            add(held)
            add(_asked_plan(self, [k.project, *also], k, settled))
            return list(pairs.values())
        common = loc.common_object_key
        if common is not None:
            for column in ("common", "object"):
                add(
                    self._checkouts(
                        where={
                            "machine": loc.machine,
                            f"{column}_device": common.device,
                            f"{column}_inode": common.inode,
                        }
                    )
                )
        rows = self._store.membership_rows(
            "checkout_views", where={"machine": loc.machine, "path": _norm(path)}
        )
        if rows:
            add(self._checkouts(column_in=("id", [r["checkout"] for r in rows])))
        if loc.token:
            add(self._checkouts(where={"token": loc.token}))
        rf = loc.root_file
        bound = self._file_binding(rf.id) if rf is not None else None
        if bound is not None:
            add(self._checkouts_of(bound))
        if not loc.born and not loc.token and loc.manifest is not None:
            witnessed = self._witnessed()
            bare = [p.id for p in self.projects() if p.id not in witnessed]
            for ks in self._checkouts_by_project(bare, machine=loc.machine).values():
                add(ks)
        projects = {k.project for k, _v in pairs.values()}
        if bound is not None:
            projects.add(bound)
        also, held = planned(self, projects, loc)
        add(held)
        add(_asked_plan(self, [*projects, *also]))
    except Exception:  # noqa: BLE001 - the ladder reads what the plan missed
        pass
    return list(pairs.values())


def prefetch_liveness(self: Membership, pairs: Sequence[tuple[Checkout, View]]) -> None:
    """Read the liveness of `pairs` now, outside any transaction, and keep
    each value for the span `liveness_held` opened (ENG-156): the
    resolution or the migration reads them as values inside its
    transaction. The default liveness reads them on one thread, more as
    reads turn out slow, each bounded by `location_git.PROBE_BUDGET` and a
    slow one read past (`location.path_liveness_many`: a thread per read
    cost more than the read); one given to the model is read in a pool.
    The views a client must answer (the witness exchange's
    `AnsweredLiveness`) raise one `NeedWitnesses` naming them all, so the
    client answers them in one round, not one view a round (review M G4);
    another read that raises is left to the transaction, where it raises
    as before."""
    live = self._live
    if live is None:
        return
    todo = list(
        {
            _live_key(k, v): (k, v) for k, v in pairs if _live_key(k, v) not in live
        }.values()
    )
    if not todo:
        return
    got: list[tuple[tuple[object, ...], str | None]]
    needs: list[NeedWitnesses] = []
    if self._liveness_many is not None:
        states = self._liveness_many(todo)
        got = [(_live_key(k, v), s) for (k, v), s in zip(todo, states, strict=True)]
    else:

        def read(pair: tuple[Checkout, View]) -> str | NeedWitnesses | None:
            try:
                return self._liveness(*pair)
            except NeedWitnesses as need:
                return need
            except Exception:  # noqa: BLE001 - read again in the transaction
                return None

        with ThreadPoolExecutor(
            max_workers=min(_PREFETCH_WORKERS, len(todo)),
            thread_name_prefix="bettermemory-liveness",
        ) as pool:
            read_all = list(pool.map(read, todo))
        needs = [r for r in read_all if isinstance(r, NeedWitnesses)]
        got = [
            (_live_key(k, v), r if isinstance(r, str) else None)
            for (k, v), r in zip(todo, read_all, strict=True)
        ]
    for key, state in got:
        if state is not None:
            live[key] = state
    if needs:
        raise NeedWitnesses.joined(needs)


#: Reads of a given liveness `prefetch_liveness` runs at once.
_PREFETCH_WORKERS = 8


def _resolve(self: Membership, loc: Location, strict: bool) -> Resolution:
    if loc.state == UNREADABLE:
        self._event(
            "resolution_indeterminate",
            cwd=loc.cwd,
            machine=loc.machine,
            detail=loc.detail,
        )
        return Resolution(
            outcome=INDETERMINATE,
            project=None,
            checkout=None,
            rule="indeterminate",
            lines=(line_unreadable(loc.cwd, loc.detail),),
        )
    enclosing, tenant, enclosing_lines = self._enclosing(loc)
    tenant = self._filed_tenant(loc, tenant)
    if loc.evicted:
        # A known checkout needs neither HEAD nor config: its object
        # decides, as on every prompt. First sight waits for the file.
        k, how = self._by_object(loc)
        if k is not None:
            k = self._touch_view(k, loc)
            return self._caller(
                k,
                loc,
                f"object:{how}:file_evicted",
                SILENT,
                enclosing,
                tenant,
                enclosing_lines,
            )
        self._event(
            "resolution_deferred",
            cwd=loc.cwd,
            machine=loc.machine,
            detail=loc.detail,
        )
        return Resolution(
            outcome=DEFERRED,
            project=None,
            checkout=None,
            rule="deferred:file_evicted",
            lines=(
                *enclosing_lines,
                line_deferred(loc.root or loc.cwd, loc.detail or "HEAD"),
            ),
        )
    if loc.state == OUTSIDE and loc.kind != FOLDER:
        return Resolution(
            outcome=GLOBAL_OUTCOME,
            project=GLOBAL,
            checkout=None,
            rule="outside_repository",
            chain=tuple(enclosing),
            tenant=tenant,
            lines=tuple(enclosing_lines),
        )
    if loc.kind == FOLDER:
        res = self._resolve_folder(loc, enclosing, tenant)
    else:
        res = self._resolve_repository(loc, enclosing, tenant, strict)
    return dataclasses.replace(res, lines=(*enclosing_lines, *res.lines))


def _enclosing(
    self: Membership, loc: Location
) -> tuple[list[str], str | None, list[str]]:
    """The folder projects above the repository (workspaces), each
    bound from its file at first sight, nearest first; the nearest
    boundary among them is the tenant.

    A linked worktree inside its repository's main working tree has that
    tree's own files above it, and they are no workspaces (ENG-441). The
    one at the main root names the repository: a workspace minted from it
    became the main checkout's project and never the worktree's. One below
    it names a sub-project of the main checkout's (`_subproject`), which
    the worktree does not stand in. All are passed over, bound or not, and
    a boundary they declare with them: a worktree in the file's project has
    that project on its own chain (`_caller`), and one that is not, split
    off with `project new` or in a repository whose file is a copy of
    another's, reads nothing through it."""
    chain: list[str] = []
    tenant: str | None = None
    lines: list[str] = []
    main = loc.main_root
    outer = list(reversed(loc.enclosing_files))  # outermost first
    for depth, f in enumerate(outer):
        if main is not None and _inside(f.dir, main):
            continue
        pid, imported = self._bound_by(f.id)
        if pid is None:
            p = self._mint_project(
                f.name or _basename(f.dir),
                reason="folder_file_first_sight",
                folder=True,
                tenant=tenant,
                parent=chain[-1] if chain else None,
            )
            self._bind_file(
                f.id,
                p.id,
                evidence=f"first sight of {f.path}",
                boundary=f.boundary,
                directory=f.dir,
            )
            pid = p.id
            _keep_folder(self, loc, outer[: depth + 1], pid)
            lines.append(line_folder_project(f.dir, p.name, boundary=f.boundary))
        else:
            if imported and f.boundary and self.project(pid).boundary:
                # An import made the boundary before its file was here: what
                # is in the folder goes inside now, as at a file's first
                # sight, and the binding says so from here on.
                self._take_inside(pid, around=f.dir, outer=tenant)
                self._bind_file(
                    f.id, pid, evidence=f"first sight of {f.path}", directory=f.dir
                )
                if not self._checkouts_of(pid):
                    _keep_folder(self, loc, outer[: depth + 1], pid)
            lines.extend(self._file_flag(f, pid))
        pid = self._canon(pid)
        chain.append(pid)
        if self.project(pid).boundary:
            tenant = pid
    return list(reversed(chain)), tenant, lines


def _keep_folder(
    self: Membership, loc: Location, files: Sequence[ProjectFileRef], project_id: str
) -> None:
    """The folder of the last of `files`, an enclosing one of `loc` with
    those further out before it, is the project's checkout from here on, so
    a session in the folder resolves by its object."""
    f = files[-1]
    if f.object_key is None:
        return
    folder = Location(
        machine=loc.machine,
        cwd=f.dir,
        state=OUTSIDE,
        root=f.dir,
        kind=FOLDER,
        object_key=f.object_key,
        files=tuple(reversed(files)),
    )
    self._register(folder, project_id, "folder_file_first_sight")


def _filed_tenant(self: Membership, loc: Location, tenant: str | None) -> str | None:
    """A repository whose root file is bound to a tenant sits inside
    it (B9): its clones are tallied there, so they join it, and nothing
    outside it is a candidate."""
    rf = loc.root_file if loc.kind != FOLDER else None
    if rf is None:
        return tenant
    bound = self._file_binding(rf.id)
    if bound is None or not self.project(bound).boundary:
        return tenant
    return bound


def _main_tenant(self: Membership, loc: Location, tenant: str | None) -> str | None:
    """`_filed_tenant` at the first sight of a linked worktree inside its
    main working tree: with no file of its own bound, the file at the main
    root is its repository's, and bound to a tenant puts it inside that one
    as it puts the main checkout there (ENG-441)."""
    mf, rf = loc.main_file, loc.root_file
    if mf is None or (rf is not None and self._file_binding(rf.id) is not None):
        return tenant
    bound = self._file_binding(mf.id)
    if bound is None or not self.project(bound).boundary:
        return tenant
    return bound


def _declares_boundary(self: Membership, loc: Location) -> bool:
    """Whether the repository's own project file is the first to declare a
    boundary (`_new_walls`)."""
    return bool(self._new_walls(loc))


def _new_walls(self: Membership, loc: Location) -> list[str]:
    """The folders of the repository's own project files, at its root and at
    the main working tree's around a linked worktree, that say
    ``boundary = true`` and are bound to no project yet, and with one the
    main working tree's own. The project such a file will name is a tenant,
    and at first sight only a project seen in one of these folders
    (`_seen_in`) is a candidate for it: the file was read only after the
    match, and the tenant it then made held whatever other clone the
    evidence had named (ENG-441)."""
    if loc.kind == FOLDER:
        return []
    walls = [
        f.dir
        for f in (loc.root_file, loc.main_file)
        if f is not None and f.boundary and self._file_binding(f.id) is None
    ]
    return [*walls, loc.main_root] if walls and loc.main_root else walls


def _seen_in(self: Membership, project_id: str, folders: Sequence[str]) -> bool:
    """Whether a checkout of the project was last seen here in one of
    `folders`, live or not, which a boundary there takes inside
    (`Membership._make_boundary`). Its `git_dir` does not count: that is
    where it was first seen, and a clone moved since is another's there."""
    for k in self._checkouts_of(project_id):
        views = k.views_on(self.machine)
        if views and any(_inside(views[-1].path, d) for d in folders):
            return True
    return False


def _of_store(self: Membership, loc: Location) -> list[Checkout]:
    """The checkouts of this machine recorded in `loc`'s object store (its
    common directory is theirs, or their git directory), none retired and
    each proven to be of this store, by birth time or, with none on one
    side, by git's own pointers (`_by_pointer`): a store given a deleted
    one's inode number is another repository's."""
    key = loc.common_object_key
    if key is None:
        return []
    found = {
        c.id: c
        for column in ("common", "object")
        for c in self._checkouts(
            where={
                "machine": loc.machine,
                f"{column}_device": key.device,
                f"{column}_inode": key.inode,
            }
        )
        if c.kind not in (FOLDER, UNRESOLVED) and not c.retired
    }
    return [
        k
        for _, k in sorted(found.items())
        if _of_key(k, key) or (_of_key(k, key, UNPROVEN) and self._by_pointer(k, loc))
    ]


def _of_key(k: Checkout, key: ObjectKey, verdict: str = SAME) -> bool:
    """Whether an object store recorded for `k` compares so to `key`."""
    return any(
        o is not None and o.compare(key) == verdict
        for o in (k.common_object_key, k.object_key)
    )


def _main_checkout(self: Membership, loc: Location) -> Checkout | None:
    """The main checkout of the linked worktree at `loc`, where the store
    holds it: the primary checkout whose git directory is the common one."""
    key = loc.common_object_key
    for c in self._of_store(loc):
        if (
            c.kind == PRIMARY
            and c.object_key is not None
            and key is not None
            and c.object_key.compare(key) != DIFFERENT
        ):
            return c
    return None


def _bind_main_file(
    self: Membership, k: Checkout, loc: Location, pid: str, first: bool
) -> None:
    """The project file at the main working tree's root, met from the
    linked worktree `k` inside that tree (`Location.main_file`, ENG-441)
    before the main checkout showed it, is bound as that checkout's own
    sighting would bind it: to its project where it is known
    (`_main_checkout`), else to `k`'s project `pid`, which the main
    checkout joins by its object store (S), one still in question at first
    sight only. Where the main checkout is not known and `project new`
    split `k` or another of the store's checkouts off, its project is not
    settled, and the file is left to its first sight."""
    mf = loc.main_file
    if mf is None or self._file_binding(mf.id) is not None:
        return
    main = self._main_checkout(loc)
    if main is not None and not self.project(self._canon(main.project)).provisional:
        to = self._canon(main.project)
        evidence = f"checkout {main.id} at {mf.dir}, seen from a linked worktree"
    else:
        if self.project(pid).provisional and not first:
            return
        if any(self._canon(c.project) != pid for c in self._of_store(loc)):
            return
        if self._split_off(pid):
            return
        to, evidence = pid, f"linked worktree {k.id} inside {mf.dir}"
    self._bind_file(
        mf.id, to, evidence=evidence, boundary=mf.boundary, directory=mf.dir
    )


def _repositorys(self: Membership, project_id: str, store: Sequence[Checkout]) -> bool:
    """Whether the project is one repository's alone: no checkout in it but
    those of its object store, `store`, one of which began it (the first
    checkout logged in it). One that another repository's checkout began, is
    in, or was joined to, is not, whatever file or path this one shares with
    it."""
    ids = {c.id for c in store}
    if any(k.id not in ids for k in self._checkouts_of(project_id)):
        return False
    quoted = json.dumps(project_id)
    for row in self._store.membership_log(["checkout_put"]):
        if quoted not in row.payload:
            continue
        payload = json.loads(row.payload)
        put = payload.get("checkout") if isinstance(payload, dict) else None
        if isinstance(put, dict) and put.get("project") == project_id:
            return put.get("id") in ids
    return False


def _store_project(self: Membership, loc: Location, pid: str) -> str:
    """The project a new checkout of a known object store joins (S), where
    `pid` is the one `_by_common`'s checkout is in. A worktree goes with its
    main checkout, wherever `project new` or `project join` put that. With
    the main checkout not known, the repository's own project
    (`_repositorys`): the one its file names, or one a checkout is in that
    `project new` did not make for that checkout, and for the main checkout
    itself also one that every checkout known has left, or else a split of
    theirs before a project shared with another repository (ENG-441). With
    none, it stays with those known."""
    main = self._main_checkout(loc)
    if main is not None:
        return self._canon(main.project)
    store = self._of_store(loc)
    f = loc.root_file or loc.main_file
    bound = self._file_binding(f.id) if f is not None else None
    if f is not None and bound is not None and bound != pid:
        if self._repositorys(bound, store):
            return bound
        # A folder project is the workspace a nested repository made of the
        # file: the main checkout's own first sight turns the one at its
        # root into its project, so a worktree inside it goes there too.
        # Beside one that an older client put in a project of its own, it
        # stays with that one (`_split_before`).
        if (
            f == loc.main_file
            and self.project(bound).folder
            and self._main_folder(loc)[0] is not None
            and (
                self._split_off(pid)
                or not any(_inside(v.path, f.dir) for c in store for v in c.views)
            )
        ):
            return bound
    if not self._split_off(pid) and self._repositorys(pid, store):
        return pid
    known = sorted({self._canon(c.project) for c in store})
    for q in known:
        if not self._split_off(q) and self._repositorys(q, store):
            return q
    if loc.kind == PRIMARY:
        for q in [*self._began_in(store), pid, *known]:
            if self._repositorys(q, store):
                return q
    return pid


def _began_in(self: Membership, store: Sequence[Checkout]) -> list[str]:
    """The projects the checkouts of `store` were first in, merges followed,
    but for one the store holds no row of."""
    ids = {c.id for c in store}
    first: dict[str, str] = {}
    for row in self._store.membership_log(["checkout_put"]):
        payload = json.loads(row.payload)
        put = payload.get("checkout") if isinstance(payload, dict) else None
        if isinstance(put, dict) and put.get("id") in ids:
            first.setdefault(str(put["id"]), str(put.get("project")))
    found = {self._canon(q) for q in first.values()}
    return sorted(found & self._all_projects().keys())


def _split_off(self: Membership, project_id: str) -> bool:
    """Whether `project new` made the project (``project_minted`` says why
    each was made)."""
    for row in self._store.membership_log(["project_minted"]):
        payload = json.loads(row.payload)
        if (
            isinstance(payload, dict)
            and payload.get("reason") == "declared_split"
            and payload.get("project") == project_id
        ):
            return True
    return False


def _apart_from(self: Membership, project_id: str) -> set[str]:
    """The projects this one matched at its first sight, and only the
    boundary its own file declares kept it apart from (`_new`), merges
    followed. Its first line offers the join with each."""
    for row in self._store.membership_log(["project_minted"]):
        payload = json.loads(row.payload)
        if isinstance(payload, dict) and payload.get("project") == project_id:
            return {self._canon(str(p)) for p in payload.get("apart") or ()}
    return set()


def _split_before(self: Membership, loc: Location, pid: str) -> str | None:
    """The main checkout's project, where a client from before ENG-441 took
    the file at the main root for a workspace's and so split it from the
    linked worktree's, `pid`. The worktree goes on reading that project's
    memories as it did. None where the split was asked for (`project new`)
    and where the two are in different tenants."""
    mf = loc.main_file
    bound = self._file_binding(mf.id) if mf is not None else None
    if bound is None or bound == pid:
        return None
    theirs = self.project(bound)
    if not theirs.folder or theirs.tenant != self.project(pid).tenant:
        return None
    held = any(
        c.kind == PRIMARY and self._canon(c.project) == bound
        for c in self._of_store(loc)
    )
    if not held and self._main_folder(loc)[0] is None:
        return None
    return None if self._split_off(pid) else bound


def _passed_wall(self: Membership, loc: Location, project_id: str) -> str | None:
    """The tenant the project sits in, where a file inside the main working
    tree around a linked worktree declares it. `_enclosing` passes that file
    over, and the next boundary out is not the one the project's memories
    are filed in: a worktree split off in a repository behind a boundary, or
    known to an older client below a sub-project's, keeps its own (ENG-441)."""
    main, tenant = loc.main_root, self.project(project_id).tenant
    if main is None or tenant is None:
        return None
    passed = (f for f in loc.enclosing_files if _inside(f.dir, main))
    return tenant if any(self._file_binding(f.id) == tenant for f in passed) else None


def _across_the_wall(
    self: Membership, loc: Location, k: Checkout, caller: str, wall: str
) -> str:
    """A checkout in the folder of a boundary its project is not in: moved
    there, made there as a linked worktree, or joined to a project outside.
    Its session is in the boundary (D17), so it was shown nothing the
    project holds, what it had just saved included. Where every other
    checkout seen here is in that folder too, or is a worktree of this one,
    the project goes inside, as it does where the boundary's file comes
    after it (`_make_boundary`). Returns the line that says so, or that what
    is saved here is not found here."""
    root = loc.root or loc.cwd
    pid = self._canon(k.project)
    at = next(
        (f.dir for f in loc.enclosing_files if self._file_binding(f.id) == wall), None
    )
    others = [
        views[-1].path
        for x in self._checkouts_of(pid)
        if x.id != k.id and not x.retired and (views := x.views_on(self.machine))
        if k.kind == LINKED
        or x.kind != LINKED
        or x.common_object_key != k.common_object_key
    ]
    if at is not None and all(_inside(path, at) for path in others):
        self._to_tenant(pid, wall)
    p, w = self.project(caller), self.project(wall)
    if p.tenant == wall:
        return line_came_inside(root, p.name, caller, w.name, wall)
    return line_outside_wall(root, p.name, caller, w.name, wall)


def _caller(
    self: Membership,
    k: Checkout,
    loc: Location,
    rule: str,
    outcome: str,
    enclosing: Sequence[str],
    tenant: str | None,
    lines: Sequence[str] = (),
    *,
    proposal: str | None = None,
    candidates: Sequence[str] = (),
    witnesses: Mapping[str, Collection[str]] | None = None,
) -> Resolution:
    """The caller's resolution at checkout `k`: its sub-project where a
    nested file names one, its chain and tenant, and every open
    proposal of the checkout named (which turns SILENT into ASK), the
    questions about another project that offer to join it to `k`'s and
    that no sighting showed where they were moved to `k` first
    (`membership_shared._asked_here`, ENG-215). In a placeholder, the
    question open at another of its checkouts is named too
    (`_asked_there`)."""
    _asked_here(self, k)
    self._settle_part_questions(k)
    pid = self._canon(k.project)
    own_file: list[str] = []
    rf = loc.root_file
    if rf is not None and self._file_binding(rf.id) == pid:
        own_file = self._file_flag(rf, pid)
    mf = loc.main_file
    if (
        mf is not None
        and (rf is None or rf.id != mf.id or mf.boundary)
        and self._file_binding(mf.id) == pid
    ):
        own_file = [*own_file, *self._file_flag(mf, pid)]
    sub, sub_lines = self._subproject(loc, k, pid)
    sub_lines = [*own_file, *sub_lines]
    caller = sub or pid
    own = self.chain_of(caller)
    split = self._split_before(loc, pid)
    chain = [*own, split] if split is not None and split not in own else list(own)
    chain += [e for e in enclosing if e not in chain]
    # The tenant is where the caller's project is, or the nearest around the
    # folder. The one the repository's own file names (`_filed_tenant`) is
    # not that where the checkout was moved out of it (`project join`): it
    # hid from the checkout all it had saved (ENG-441).
    tenant = next((c for c in chain if self.project(c).boundary), None)
    if tenant is not None and tenant not in own:
        tenant = self._passed_wall(loc, caller) or tenant
        if caller != GLOBAL and self.project(caller).tenant != tenant:
            sub_lines.append(_across_the_wall(self, loc, k, caller, tenant))
    if tenant is None and caller != GLOBAL:
        # A known checkout may lie outside the workspace that assigned
        # its project a tenant. Keep that affiliation unless a boundary
        # here explicitly supplies one; an unknown clone still passes
        # the tenant-filtered evidence ladder before reaching this call.
        tenant = self.project(caller).tenant
    out = [*lines, *sub_lines]
    for pr in self._open_proposals(k.id):
        if _copy_is_gone(self, pr):
            self._close(pr, WITHDRAWN, "evidence:project_file")
            continue
        if pr.reason == COPIED_PART:
            of, copy, original = (
                str(pr.evidence.get(x)) for x in ("copied_file", "dir", "original")
            )
            if _said_one_part(self, of, copy, original):
                self._close(pr, "join:" + pr.candidates[0], "rule:subproject_joined")
                continue
        shown = self.restated(pr).line
        if shown not in out:
            out.append(shown)
        if outcome == SILENT:
            outcome = ASK
        proposal = proposal or pr.id
    for pr, line in _asked_there(self, k, loc, pid):
        out.append(line)
        if outcome == SILENT:
            outcome = ASK
        proposal = proposal or pr.id
    return Resolution(
        outcome=outcome,
        project=caller,
        checkout=k.id,
        rule=rule,
        proposal=proposal,
        candidates=tuple(candidates),
        witnesses={p: tuple(sorted(c)) for p, c in (witnesses or {}).items()},
        chain=tuple(chain),
        tenant=tenant,
        lines=tuple(out),
    )


def _asked_there(
    self: Membership, k: Checkout, loc: Location, pid: str
) -> list[tuple[Proposal, str]]:
    """The first-sight questions open on the other checkouts of `k`'s
    placeholder `pid`, with the line that names each here. A linked worktree
    of an asked clone joins its object store's project, the placeholder, and
    so does a copy: what is hidden there is hidden here, and one answer
    settles both, so both say so. Nothing is read where the project is
    settled or `k` is its only checkout."""
    p = self.project(pid)
    if p.provisional not in PLACEHOLDER:
        return []
    others = {c.id: c for c in self._checkouts_of(pid) if c.id != k.id}
    if not others:
        return []
    out: list[tuple[Proposal, str]] = []
    for pr in self._open_proposals():
        c = others.get(pr.checkout or "")
        if c is None or pr.kind != FIRST_SIGHT:
            continue
        path = c.newest_view.path if c.newest_view is not None else c.id
        line = line_asked_there(
            loc.root or loc.cwd,
            p.name,
            pid,
            pr.id,
            path,
            _restatement(self, pr, at=path),
        )
        out.append((pr, line))
    return out


def _resolve_repository(
    self: Membership,
    loc: Location,
    enclosing: list[str],
    tenant: str | None,
    strict: bool,
) -> Resolution:
    k, how, first, settled = _rung_two(self, loc)
    if k is not None:
        k = self._touch_view(k, loc)
        k = _restamped(self, k, loc, how)
        if first is not None:
            _ask_which(self, k, first)
        if settled is not None:
            _retire_into(self, settled, k, "heal")
        k, lines = self._observe(k, loc, tenant, strict=strict)
        rule = "object" if how == "birth" else f"object+{how}"
        return self._caller(k, loc, rule, SILENT, enclosing, tenant, lines)
    k = self._folder_became_repository(loc)
    if k is not None:
        k, lines = self._observe(k, loc, tenant, strict=strict)
        return self._caller(k, loc, "rekeyed:F+O", SILENT, enclosing, tenant, lines)
    base, rule = self._by_common(loc)
    codes = {S}
    if base is None:
        base, rule = self._main_folder(loc)
        codes = {F, O}
    pid = self._canon(base.project) if base is not None else None
    if pid is not None and S in codes:
        pid = self._store_project(loc, pid)
    if pid is not None:
        k = self._register(loc, pid, rule)
        k, lines = self._observe(k, loc, tenant, strict=strict)
        self._event(
            "resolution_joined",
            checkout=k.id,
            project=pid,
            witnesses=sorted(codes),
        )
        return self._caller(
            k,
            loc,
            rule,
            SILENT,
            enclosing,
            tenant,
            lines,
            witnesses={pid: codes},
        )
    res, superseded = self._first_sight(
        loc, enclosing, self._main_tenant(loc, tenant), strict
    )
    if superseded and res.checkout is not None:
        # The token belongs to another line: this checkout gets its own,
        # so its copies are not taken for that line's (E21 g).
        self._give_token(self.checkout(res.checkout))
    return res


def _main_folder(self: Membership, loc: Location) -> tuple[Checkout | None, str]:
    """The main working tree around a linked worktree, known as a folder
    project only: a repository nested in it was seen first and took the
    file at its root for a workspace's (`_enclosing`). The main checkout's
    first sight re-keys that folder checkout to its git directory
    (`_folder_became_repository`); the worktree's joins the same project,
    on the same two facts, the folder's own object and its project file
    (ENG-441)."""
    mf = loc.main_file
    if mf is None or mf.object_key is None:
        return None, ""
    bound = self._file_binding(mf.id)
    if bound is None:
        return None, ""
    for k in self._checkouts(
        where={
            "machine": loc.machine,
            "object_device": mf.object_key.device,
            "object_inode": mf.object_key.inode,
        }
    ):
        if (
            k.kind == FOLDER
            and k.object_key is not None
            and k.object_key.compare(mf.object_key) != DIFFERENT
            and self._canon(k.project) == bound
        ):
            return k, "main_folder:F+O"
    return None, ""


def _folder_became_repository(self: Membership, loc: Location) -> Checkout | None:
    """``git init`` in a folder project (E23 j): the working tree's root
    is the folder checkout's own object (O of the folder) and its file
    names that checkout's project (F); the folder checkout becomes the
    repository's checkout, re-keyed to the git directory."""
    rf = loc.root_file
    key = loc.root_object_key
    if rf is None or key is None or loc.kind != PRIMARY:
        return None
    bound = self._file_binding(rf.id)
    if bound is None:
        return None
    for k in self._checkouts(
        where={
            "machine": loc.machine,
            "object_device": key.device,
            "object_inode": key.inode,
        }
    ):
        if (
            k.kind != FOLDER
            or k.object_key is None
            or k.object_key.compare(key) == DIFFERENT
            or self._canon(k.project) != bound
        ):
            continue
        old = k.object_key
        k = self._put_checkout(
            dataclasses.replace(
                k,
                kind=PRIMARY,
                object_key=loc.object_key,
                common_object_key=loc.common_object_key,
                git_dir=loc.git_dir,
                stamps=loc.stamps,
                ticks=loc.ticks,
                remotes=tuple(sorted(loc.remote_keys)),
            )
        )
        if not _same_number(old, loc.object_key):
            # B20: a re-key row only where the device or the inode changed.
            self._event(
                "checkout_rekeyed",
                checkout=k.id,
                path=loc.root,
                old_object=dataclasses.asdict(old),
                new_object=(
                    None
                    if loc.object_key is None
                    else dataclasses.asdict(loc.object_key)
                ),
                evidence="git init in a folder project: the folder's own object "
                "and its project file",
            )
        return k
    return None


def _first_sight(
    self: Membership,
    loc: Location,
    enclosing: list[str],
    tenant: str | None,
    strict: bool,
) -> tuple[Resolution, bool]:
    """Rungs 4 to 6 for a checkout seen for the first time. Returns the
    resolution and whether the token it carries was superseded."""
    t = self._tally(loc, tenant)
    cands = t.cands
    lines: list[str] = []
    for pid in t.superseded:
        self._event(
            "token_superseded",
            project=pid,
            path=loc.root,
            evidence="history disagrees",
        )
    superseded = bool(t.superseded) and loc.token is not None
    # Kept out by the boundary the repository's own file declares alone: a
    # join opens no other wall.
    apart: list[str] = []
    if t.dropped and self._declares_boundary(loc):
        apart = [p for p in t.dropped if self.project(p).tenant == tenant]
    for pids, joins in ([p for p in t.dropped if p not in apart], []), (apart, apart):
        if pids:
            names = [self._name(p) for p in pids]
            lines.append(line_across_boundary(loc.root or loc.cwd, names, joins))
    witnesses = {p: sorted(c) for p, c in cands.items()}
    if t.contradictions:
        reason = t.contradictions[0][0]
        pids = sorted(
            {c[1] for c in t.contradictions} | {p for p in cands if _HISTORY & cands[p]}
        )
        evidence = "; ".join(c[2] for c in t.contradictions)
        res = self._ask(
            loc, pids, witnesses, reason, evidence, enclosing, tenant, lines
        )
        return res, superseded
    strength = {p: self._strength(loc, p, c) for p, c in cands.items()}
    strong = [p for p, n in strength.items() if n >= 2]
    if strict:
        strong = [
            p for p in strong if not (_HISTORY & cands[p]) or {F, B, A} & cands[p]
        ]
    # What 8.x left at the caller's own address against a project seen here
    # since. One at that address too goes first: it is the repository's. One
    # that is known to have another address, a fork, shares its history and
    # names its remote, and does not count. Of one that may be either nothing
    # says which of the two the caller is.
    at = [p for p in strong if A in cands[p]]
    others = [p for p in cands if p not in at]
    unsure = False
    if at and any(self.at_address(p, loc.main_keys) for p in others):
        strong = [p for p in strong if p not in at]
    elif at:
        strong = [
            p
            for p in strong
            if p in at
            or not cands[p] <= {*_HISTORY, R, C}
            or not (
                self._away_from(p, loc.main_keys)
                or all(self._told_apart_from(p, left) for left in at)
            )
        ]
        unsure = len(strong) > 1
    unordered: Specific | None = None
    if len(strong) > 1 and not unsure:
        top = max(strength[p] for p in strong)
        best = [p for p in strong if strength[p] == top]
        if len(best) > 1:
            held = {p: t.held[p] for p in best if p in t.held}
            if len(held) == len(best):
                spec = self._specific(loc, held)
                best = spec.best
                if len(best) > 1 and loc.history is not None:
                    unordered = spec
        if len(best) == 1:
            strong = best
    if len(strong) == 1:
        return self._join(
            loc, strong[0], t, witnesses, enclosing, tenant, lines
        ), superseded
    if len(strong) > 1:
        evidence = "; ".join(
            f"{self._name(p)}: "
            + ", ".join(WORDS[c] for c in sorted(cands[p]) if c in WORDS)
            for p in sorted(strong)
        )
        if unordered is not None:
            evidence += "; " + _unordered(
                unordered, [self._name(p) for p in unordered.best]
            )
        res = self._ask(
            loc,
            sorted(strong),
            witnesses,
            "several_projects",
            evidence,
            enclosing,
            tenant,
            lines,
        )
        return res, superseded
    weak = sorted(p for p, n in strength.items() if n >= 1 or (strict and cands[p]))
    content = [] if weak else self._content_candidates(loc, tenant)
    if len(content) > CONTENT_MAX:
        lines.append(
            line_content_crowded(loc.root or loc.cwd, len(content), CONTENT_MAX)
        )
        content = []
    if weak or content:
        pids = weak or content
        for p in content:
            witnesses.setdefault(p, []).append(C)
        evidence = "; ".join(
            f"{self._name(p)}: "
            + ", ".join(WORDS[c] for c in witnesses.get(p, []) if c in WORDS)
            for p in pids
        )
        if len(pids) == 1:
            evidence = ", ".join(
                WORDS[c] for c in witnesses.get(pids[0], []) if c in WORDS
            )
        reason = "one_witness" if weak else "content_only"
        if strict and any(strength.get(p, 0) >= 2 for p in pids):
            reason = "a3_history_join"
        res = self._ask(
            loc, pids, witnesses, reason, evidence, enclosing, tenant, lines
        )
        return res, superseded
    return self._new(loc, enclosing, tenant, lines, apart), superseded


def _join(
    self: Membership,
    loc: Location,
    pid: str,
    t: _Tally,
    witnesses: Mapping[str, Collection[str]],
    enclosing: list[str],
    tenant: str | None,
    lines: list[str],
) -> Resolution:
    """Rung 4: joined silently; with B the recorded checkout is
    re-keyed to this object instead of a new one registered."""
    codes = sorted(set(t.cands[pid]) - {C})
    rule = "join:" + "+".join(codes)
    if B in codes and pid in t.rekey:
        k = self.checkout(t.rekey[pid])
        old = k.object_key
        if _same_number(old, loc.object_key):
            # B20: the same device and inode, confirmed by the others
            # (H): the same object, no re-key row. The key takes the
            # birth time read now, so the view is live by it from here
            # on (`view_state` reads another birth time as replaced).
            k = self._refresh_object(k, loc)
            k, more = self._observe(k, loc, tenant)
            _tell_left(self, k, loc)
            return self._caller(
                k,
                loc,
                "same_object:" + "+".join(codes),
                SILENT,
                enclosing,
                tenant,
                [*lines, *more],
                witnesses=witnesses,
            )
        self._event(
            "checkout_rekeyed",
            checkout=k.id,
            path=loc.root,
            old_object=None if old is None else dataclasses.asdict(old),
            new_object=(
                None if loc.object_key is None else dataclasses.asdict(loc.object_key)
            ),
            evidence="same path, its commits, its own object live nowhere",
        )
        k = self._put_checkout(
            dataclasses.replace(
                k,
                object_key=loc.object_key,
                common_object_key=loc.common_object_key,
                kind=loc.kind or k.kind,
                git_dir=loc.git_dir,
            )
        )
        k, more = self._observe(k, loc, tenant)
        _tell_left(self, k, loc)
        return self._caller(
            k,
            loc,
            "rekeyed:" + "+".join(codes),
            SILENT,
            enclosing,
            tenant,
            [*lines, *more],
            witnesses=witnesses,
        )
    k = self._register(loc, pid, rule)
    k, more = self._observe(k, loc, tenant)
    self._event("resolution_joined", checkout=k.id, project=pid, witnesses=codes)
    self._close_found(pid)
    _tell_left(self, k, loc)
    return self._caller(
        k,
        loc,
        rule,
        SILENT,
        enclosing,
        tenant,
        [*lines, *more],
        witnesses=witnesses,
        candidates=sorted(t.cands),
    )


def _tell_left(self: Membership, k: Checkout, loc: Location) -> None:
    """Ask the ``legacy`` question of the migration (L6) in a checkout about
    each project 8.x left whose address is one of its remotes, where it is in
    another and nothing has been asked between the two: a repository first
    seen after the migration, or one that names the address since, is told of
    what is kept apart as the ones it read were."""
    pid = self._canon(k.project)
    for left in self.left_at(loc.remote_keys):
        if (
            left == pid
            or self.project(left).tenant != self.project(pid).tenant
            or self._asked_between(pid, left)
        ):
            continue
        memories, episodes = self._record_counts(left)
        if not memories + episodes:
            continue
        gone = next(
            (
                o
                for o in self._checkouts_of(left)
                if not loc.remote_keys.isdisjoint(o.remotes)
            ),
            None,
        )
        view = None if gone is None else gone.newest_view
        path = "" if view is None else view.path
        keys = self._remotes_of(left) if gone is None else gone.remotes
        near = sorted(loc.remote_keys.intersection(keys))[0]
        self._open_proposal(
            checkout=k.id,
            kind=LEGACY,
            candidates=[pid],
            evidence={
                "unresolved_project": left,
                "unresolved_checkout": None if gone is None else gone.id,
                "path": path,
                "memories": memories,
                "episodes": episodes,
                "held": 0,
                "recorded": 0,
                "rule": "none",
                "near": near,
                "apart": True,
                "beside": near not in loc.main_keys,
            },
            reason=LEGACY_NO_LIVE_CHECKOUT,
            line=lambda q: line_legacy(
                _basename(path) or self.project(left).name,
                memories,
                episodes,
                path,
                0,
                self.project(pid).name,
                pid,
                recorded=0,
                near=near,
                question=q,
            ),
            signature=None,
            distinct="unresolved_project",
        )


def _content_candidates(
    self: Membership, loc: Location, tenant: str | None
) -> list[str]:
    """C, for a commit-less checkout with no token: commit-less projects
    of this tenant with no live checkout here, whose recorded content
    has this folder name and these files (or both are empty). A
    checkout at its own path with other init stamps is another
    repository (A2), never a candidate."""
    mine = loc.manifest
    if loc.born or loc.token or mine is None or self._declares_boundary(loc):
        return []
    out: list[str] = []
    # One read of the witnesses and one of the checkouts for every project
    # (ENG-159), where each project read its own, and its members, again.
    witnessed = self._witnessed()
    bare = [p for p in self.projects() if p.tenant == tenant and p.id not in witnessed]
    held = self._checkouts_by_project([p.id for p in bare], machine=loc.machine)
    for p in bare:
        ks = held.get(p.id, [])
        if not ks or any(self.view_state(k) == LIVE for k in ks):
            continue
        for k in ks:
            if k.manifest is None:
                continue
            at_own_path = any(_same_path(v.path, loc.root or loc.cwd) for v in k.views)
            if (
                at_own_path
                and k.stamps
                and loc.stamps
                and not set(k.stamps) & set(loc.stamps)
            ):
                continue
            score = manifest_match(mine, k.manifest)
            both_empty = (
                not mine.entries
                and not k.manifest.entries
                and mine.name == k.manifest.name
            )
            if score >= CONTENT_MATCH or both_empty:
                out.append(p.id)
                break
    return sorted(out)


def _ask(
    self: Membership,
    loc: Location,
    pids: Sequence[str],
    witnesses: Mapping[str, Collection[str]],
    reason: str,
    evidence: str,
    enclosing: list[str],
    tenant: str | None,
    lines: list[str],
) -> Resolution:
    """Rung 5: a provisional project of its own for the checkout and
    one durable proposal; nothing of another project is delivered here
    and what is written here stays with it until answered."""
    p = self._mint_project(
        self._display_name(loc), reason="pending", provisional=reason, tenant=tenant
    )
    k = self._register(loc, p.id, f"ask:{reason}")
    k, more = self._observe(k, loc, tenant, first=True)
    rf = loc.root_file
    filed = rf is not None and self._file_binding(rf.id) not in (None, p.id)
    candidates = [self._canon(x) for x in pids]
    named = [(self.project(x).name, x) for x in candidates]
    unwritten = _unwritten(loc)
    pr = self._open_proposal(
        checkout=k.id,
        kind=FIRST_SIGHT,
        candidates=candidates,
        evidence={x: sorted(c) for x, c in witnesses.items()},
        reason=reason,
        line=lambda q: line_first_sight(
            loc.root or loc.cwd,
            named,
            evidence,
            unwritten=unwritten,
            filed=filed,
            question=q,
        ),
        signature=_signature(loc),
    )
    _tell_left(self, k, loc)
    return self._caller(
        k,
        loc,
        f"ask:{reason}",
        ASK,
        enclosing,
        tenant,
        [*lines, *more],
        proposal=pr.id,
        candidates=candidates,
        witnesses=witnesses,
    )


def _new(
    self: Membership,
    loc: Location,
    enclosing: list[str],
    tenant: str | None,
    lines: list[str],
    apart: Collection[str] = (),
) -> Resolution:
    """Rung 6: a new project, said so, naming any checkout seen at this
    path before and the command that joins it, but for one in a project of
    `apart`, which matched and which a line of `lines` names already. The
    log keeps `apart` (`_apart_from`)."""
    path = loc.root or loc.cwd
    previous = [
        x
        for x in (
            self.checkout(str(v["checkout"]))
            for v in self._store.membership_rows(
                "checkout_views",
                where={"machine": loc.machine, "path": _norm(path)},
            )
        )
        if x.kind != UNRESOLVED
    ]
    previous.sort(key=lambda x: x.registered)  # the latest last (`line_new`)
    p = self._mint_project(
        self._display_name(loc), reason="new", tenant=tenant, apart=apart
    )
    k = self._register(loc, p.id, "new")
    k, more = self._observe(k, loc, tenant, first=True)
    line = line_new(
        path,
        p.name,
        p.id,
        previous=[
            (
                x.id,
                self.project(self._canon(x.project)).name,
                self._canon(x.project),
            )
            for x in previous
            if self._canon(x.project) not in apart
        ],
        unwritten=None if _unwritten(loc) is None else loc.token_status,
    )
    self._event(
        "resolution_new", checkout=k.id, project=p.id, reused_path=bool(previous)
    )
    return self._caller(
        k,
        loc,
        "new:reused_path" if previous else "new",
        NEW,
        enclosing,
        tenant,
        [*lines, *more, line],
    )


def _display_name(self: Membership, loc: Location) -> str:
    rf = loc.root_file or loc.main_file
    if rf is not None and rf.name:
        return rf.name
    return _basename(loc.root or loc.cwd)


# -- what a sighting adds -----------------------------------------------------------------


def _observe(
    self: Membership,
    k: Checkout,
    loc: Location,
    tenant: str | None,
    *,
    first: bool = False,
    strict: bool = False,
) -> tuple[Checkout, list[str]]:
    """Every sighting adds its HEAD as a witness, its remotes and its
    root file (design 3.2); a remote replaced on a known checkout while
    the project's other repositories name others asks (L5); a
    root file naming another project asks (L3); an open first-sight
    proposal re-tallies when the evidence signature changed, a merge
    made two of its candidates one, or one of them learned of this checkout
    (`_learned`), and is answered by evidence when two
    witnesses now agree (L4); a known alias clone's project joins the one
    its remotes, as git fetches them, name (`rejoin`, ENG-207)."""
    lines: list[str] = []
    pid = self._canon(k.project)
    p = self.project(pid)
    updated = k
    token = loc.token or loc.token_written
    # A superseded token still in place asks for a token of its own
    # again (decision B15); a new token seen here settles it.
    remint = k.token_status == SUPERSEDED and token in (None, k.token)
    if token and token != k.token:
        updated = dataclasses.replace(updated, token=token)
    if not remint and loc.token_status != k.token_status and loc.token_status != "n/a":
        updated = dataclasses.replace(updated, token_status=loc.token_status)
    if loc.head and not self._has_witness(pid, loc.head):
        self._add_witness(pid, loc.head, source=f"head@{k.id}", history=loc.history)
    remotes = set(loc.remote_keys)
    last = set(k.remotes)
    if (
        not first
        and remotes
        and last
        and not (remotes & last)
        and not (remotes & self._remotes_of(pid))
    ):
        # Any other repository of the project that has an address: none names
        # this one, or the project would hold it. Asked only where one kept
        # the old address, two apps begun from one starter kit were one
        # project, as the first had left the starter's address long before.
        others = {
            key
            for o in self._checkouts_of(pid)
            if o.id != k.id and o.common_object_key != k.common_object_key
            for key in o.remotes
        }
        rf = loc.root_file
        filed = rf is not None and self._file_binding(rf.id) == pid
        if others and not filed and not self._open_proposals(k.id):
            old, new = sorted(others & last or others)[0], sorted(remotes)[0]
            self._open_proposal(
                checkout=k.id,
                kind=REMOTE_DIVERGED,
                candidates=[pid],
                evidence={"old": sorted(last), "new": sorted(remotes)},
                reason=REMOTE_DIVERGED,
                line=lambda q: line_remote_diverged(
                    loc.root or loc.cwd, new, p.name, pid, old, question=q
                ),
                signature=_signature(loc),
            )
    asked = self._open_proposals(k.id)
    diverged = [x for x in asked if x.kind == REMOTE_DIVERGED]
    if diverged and not first and remotes and remotes & self._remotes_of(pid):
        # Its address is the project's again: it was changed back, or another
        # clone's answer or a merge brought the new one.
        for x in diverged:
            self._close(x, "join", "evidence:R")
        diverged = []
    if remotes and not diverged:
        self._add_remotes(pid, remotes)
        if tuple(sorted(remotes)) != updated.remotes:
            updated = dataclasses.replace(updated, remotes=tuple(sorted(remotes)))
    if (loc.head, loc.branch) != (updated.last_head, updated.branch):
        updated = dataclasses.replace(updated, last_head=loc.head, branch=loc.branch)
    rf = loc.root_file
    if not first:
        _withdraw_file_question(self, asked, pid, rf)
    if rf is not None:
        bound = self._file_binding(rf.id)
        if bound is None:
            if not p.provisional or first:
                self._bind_file(
                    rf.id,
                    pid,
                    evidence=f"checkout {k.id} at {loc.root}"
                    + (" (tracked at HEAD)" if loc.file_tracked else ""),
                    boundary=rf.boundary,
                    directory=rf.dir,
                )
        elif bound != pid and not p.provisional:
            if _held_by_placeholder(self, bound, pid):
                # A clone still asked about this project showed the file
                # first. Its claim lasts no longer than its question.
                self._bind_file(
                    rf.id,
                    pid,
                    evidence=f"checkout {k.id} at {loc.root}, first seen at a "
                    "clone still asked about",
                    boundary=rf.boundary,
                    directory=rf.dir,
                )
            elif not any(
                x.kind == FILE_CONTRADICTION for x in self._open_proposals(k.id)
            ):
                self._open_proposal(
                    checkout=k.id,
                    kind=FILE_CONTRADICTION,
                    candidates=[bound],
                    evidence={"file": rf.id},
                    reason=FILE_CONTRADICTION,
                    line=lambda q: line_file_contradiction(
                        loc.root or loc.cwd,
                        p.name,
                        pid,
                        self.project(bound).name,
                        bound,
                        question=q,
                    ),
                    signature=_signature(loc),
                )
    self._bind_main_file(k, loc, pid, first)
    if not first:
        for pr in self._open_proposals(k.id):
            if pr.kind == REMOTE_DIVERGED and rf is not None:
                if self._file_binding(rf.id) == pid:
                    self._close(pr, "join", "project_file")
                    continue
            sig = _signature(loc)
            # A merge since the question was asked made two of its
            # candidates one (`rejoin`, ENG-207): it is asked again of the
            # evidence, once, its candidates the projects they stand for.
            named = tuple(dict.fromkeys(self._canon(c) for c in pr.candidates))
            collapsed = len(named) < len(pr.candidates)
            if pr.kind != FIRST_SIGHT:
                continue
            if pid in named:
                # Merged with a project it was asked about since.
                self._close(pr, "join:" + pid, "rule:merged")
                continue
            if not p.provisional:
                continue  # `_asked_late`: its own project, which only an answer moves
            # The projects it names learned something of this checkout since:
            # the new address of a moved repository, which another clone's
            # answer declared, or the commit it stands on.
            evidence = _learned(self, pr, named, loc)
            if pr.signature == sig and not collapsed and evidence == pr.evidence:
                continue
            self._put_proposal(
                dataclasses.replace(
                    pr, signature=sig, candidates=named, evidence=evidence
                )
            )
            t = self._tally(loc, tenant, exclude={pid})
            strong = [q for q, c in t.cands.items() if self._strength(loc, q, c) >= 2]
            if len(strong) == 1 and not t.contradictions and not strict:
                codes = t.cands[strong[0]]
                by = (
                    "project_file"
                    if F in codes
                    else "evidence:" + "+".join(sorted(codes))
                )
                self._merge(pid, strong[0], evidence=f"{by} for proposal {pr.id}")
                self._close(pr, "join:" + strong[0], by)
                lines.append(
                    line_joined(
                        loc.root or loc.cwd,
                        self.project(strong[0]).name,
                        strong[0],
                        codes,
                    )
                )
    if not first:
        _asked_late(self, k, loc, tenant, p)
    if not first and not strict:
        lines.extend(rejoin(self, k, loc, tenant))  # an alias clone (ENG-207)
    if (not loc.born and not updated.token) or loc.kind == FOLDER:
        if loc.manifest is not None and loc.manifest != updated.manifest:
            updated = dataclasses.replace(updated, manifest=loc.manifest)
    if updated != k:
        self._put_checkout(updated)
    if not first and updated.remotes != k.remotes:
        _tell_left(self, updated, loc)
    if remint:
        self._give_token(updated)
        updated = self.checkout(k.id)
    return updated, lines


def _asked_late(
    self: Membership, k: Checkout, loc: Location, tenant: str | None, p: Project
) -> None:
    """The first-sight question of a repository opened before it was connected
    (``git init``, a session, then the remote and a pull): new when first
    seen, for good, though from this sighting on it holds the commits and
    names the remote of another project, which at first sight joins it. It
    has records of its own by now, so it is asked and never joined unasked.

    Asked once, and only of a project that is this repository's alone, was
    minted as new, was never split off or taken out of another by hand, has
    no project file, and names no address the other lacks: one with a remote
    of its own that fetched a library's too is not that library. Read only at
    a sighting whose HEAD or remotes changed, and past the one read of its
    remotes only where another project has one of them."""
    remotes = set(loc.remote_keys)
    if not (loc.born and remotes) or loc.history is None:
        return
    if loc.head == k.last_head and remotes == set(k.remotes):
        return
    if p.provisional or p.tenant != tenant or p.parent or p.folder or p.boundary:
        return
    others = {
        self._canon(str(row["project"]))
        for row in self._store.membership_rows(
            "project_remotes", column_in=("remote_key", sorted(remotes))
        )
    } - {p.id}
    if not others:
        return
    named = self._remotes_of(p.id) | remotes
    if not any(named <= self._remotes_of(q) for q in sorted(others)):
        return
    store = self._of_store(loc)
    if self._open_proposals(k.id) or not self._repositorys(p.id, store):
        return
    if _settled_by_hand(self, p.id, [c.id for c in store]):
        return
    t = self._tally(loc, tenant, exclude={p.id})
    found = [
        q
        for q, c in t.cands.items()
        if R in c
        and _HISTORY & c
        and not self.project(q).provisional
        and named <= self._remotes_of(q)
    ]
    if len(found) != 1 or t.contradictions:
        return
    q, codes = found[0], sorted(t.cands[found[0]])
    name = self.project(q).name
    self._open_proposal(
        checkout=k.id,
        kind=FIRST_SIGHT,
        candidates=[q],
        evidence={q: codes},
        reason=CONNECTED_LATER,
        line=lambda x: line_first_sight(
            loc.root or loc.cwd,
            [(name, q)],
            ", ".join(WORDS[c] for c in codes if c in WORDS)
            + ", both only since it was first seen",
            question=x,
        ),
        signature=_signature(loc),
    )


def _settled_by_hand(
    self: Membership, project_id: str, checkouts: Collection[str]
) -> bool:
    """Whether anything but this repository's first sight says what the
    project is: another reason it was minted for (`project new`, an import,
    the migration), a merge undone, a project file, or a first-sight question
    asked at one of its `checkouts` before, whatever became of it."""
    if self._store.membership_rows("project_files", where={"project": project_id}):
        return True
    if self._store.membership_rows(
        "proposals",
        where={"kind": FIRST_SIGHT},
        column_in=("checkout", sorted(checkouts)),
    ):
        return True
    minted = False
    for row in self._store.membership_log(["project_minted", "project_unmerged"]):
        payload = json.loads(row.payload)
        if not isinstance(payload, dict) or payload.get("project") != project_id:
            continue
        if row.kind == "project_unmerged" or payload.get("reason") != "new":
            return True
        minted = True
    return not minted


def _held_by_placeholder(self: Membership, bound: str, pid: str) -> bool:
    """Whether `bound`, the project a file is bound to, is a placeholder with
    a first-sight question open that offers to join it to `pid`."""
    if self.project(bound).provisional not in PLACEHOLDER:
        return False
    ids = {c.id for c in self._checkouts_of(bound)}
    return any(
        pr.kind == FIRST_SIGHT
        and pr.checkout in ids
        and pid in {self._canon(c) for c in pr.candidates}
        for pr in self._open_proposals()
    )


def _learned(
    self: Membership, pr: Proposal, named: Sequence[str], loc: Location
) -> Mapping[str, Any]:
    """The evidence of an open first-sight question with what the projects it
    names (`named`, merges followed) hold of the checkout at `loc` by now: its
    HEAD (H), a remote of its (R), its project file (F). The question's own
    evidence, the same object, where that adds nothing. Codes are only added,
    so a question is weighed once for each. A read of each project's remotes
    at a sighting of an asked checkout, and of its witnesses where the question
    holds no history of it."""
    had: dict[str, set[str]] = {q: set() for q in named}
    for c, codes in pr.evidence.items():
        had.setdefault(self._canon(c), set()).update(codes)
    remotes, rf = set(loc.remote_keys), loc.root_file
    bound = self._file_binding(rf.id) if rf is not None else None
    learned = False
    for q in named:
        codes = had[q]
        now = {R} if R not in codes and remotes & self._remotes_of(q) else set()
        if loc.head and not _HISTORY & codes and self._has_witness(q, loc.head):
            now.add(H)
        if bound == q and F not in codes:
            now.add(F)
        learned = learned or bool(now)
        codes |= now
    if not learned:
        return pr.evidence
    return {q: sorted(codes) for q, codes in had.items()}


def _withdraw_file_question(
    self: Membership, asked: Sequence[Proposal], pid: str, rf: ProjectFileRef | None
) -> None:
    """Close the question, among those open at a checkout of `pid`, about its
    project file (L3) once the file is gone, names the checkout's own project,
    or names another than the one asked about, which the sighting then asks
    about. It outlived a file that a
    template's branch or a copied folder had left there for a moment, and with
    no file to rebind the one answer that still worked was the wrong one, a
    move into the other project."""
    for pr in asked:
        if pr.kind != FILE_CONTRADICTION:
            continue
        bound = self._file_binding(rf.id) if rf is not None else None
        named = {self._canon(c) for c in pr.candidates}
        if bound is None or bound == pid or bound not in named:
            self._close(pr, WITHDRAWN, "evidence:project_file")


# -- nested project files -------------------------------------------------------------------


def _subproject_line(
    self: Membership, f: ProjectFileRef, bound: str, base: str, parent: str
) -> Callable[[str], str]:
    """A part's question's line (L7), built from the question's id."""

    def line(q: str) -> str:
        return line_subproject(
            f.path,
            self.project(bound).name,
            bound,
            self.project(base).name,
            self.project(parent).name,
            folder=f.dir,
            question=q,
        )

    return line


def _nested_answer(self: Membership, checkout_id: str, directory: str) -> str | None:
    latest: tuple[tuple[int, str], str] | None = None
    for row in self._store.membership_rows(
        "proposals",
        where={"checkout": checkout_id, "kind": SUBPROJECT_CONTRADICTION},
    ):
        pr = _proposal_from(row)
        if (
            pr.state == ANSWERED
            and pr.answer is not None
            and pr.answer.startswith("join:")
            and _same_path(str(pr.evidence.get("dir", "")), directory)
        ):
            # Question IDs are monotone, with at least three digits. Their
            # length breaks the lexical Q999/Q1000 tie without relying on
            # clocks or on the order SQLite returns the older answers.
            order = (len(pr.id), pr.id)
            if latest is None or order > latest[0]:
                latest = (order, pr.answer[len("join:") :])
    return None if latest is None else latest[1]


def _subproject(
    self: Membership, loc: Location, k: Checkout, pid: str
) -> tuple[str | None, list[str]]:
    """A project file inside the repository, between the cwd and the
    root, names a sub-project of the repository's project (D13):
    bound at first sight with the repository's project (or the next
    file up) as its parent. A file bound outside that chain asks (L7),
    and so does a copy of a part's file (`_copied_from`)."""
    nested = list(reversed(loc.nested_files))  # outermost first
    if not nested or loc.kind == FOLDER:
        return None, []
    parent = base = pid
    lines: list[str] = []
    for f in nested:
        accepted = self._nested_answer(k.id, f.dir)
        bound = self._file_binding(f.id)
        if (
            accepted is not None
            and bound is not None
            and bound == self._canon(accepted)
        ):
            lines.extend(self._file_flag(f, bound))
            parent = base = bound
            continue
        if bound is None:
            sp = self._mint_project(
                f.name or _basename(f.dir),
                reason="nested_file",
                parent=parent,
                tenant=self.project(parent).tenant,
            )
            self._bind_file(
                f.id,
                sp.id,
                evidence=f"nested file {f.path} in checkout {k.id}",
                boundary=f.boundary,
                checkout=k.id,
                directory=f.dir,
            )
            parent = sp.id
            continue
        original = None
        if base in self.chain_of(bound):
            original = _copied_from(self, f, loc)
            if original is None or _said_one_part(self, f.id, f.dir, original):
                lines.extend(self._file_flag(f, bound))
                parent = bound
                continue
        if not any(
            x.kind == SUBPROJECT_CONTRADICTION for x in self._open_proposals(k.id)
        ):
            self._open_proposal(
                checkout=k.id,
                kind=SUBPROJECT_CONTRADICTION,
                candidates=[bound],
                # A copy's file is not under "file", which names one bound
                # outside the chain (`_settle_part_questions`).
                evidence={
                    "file" if original is None else "copied_file": f.id,
                    "dir": f.dir,
                    "path": f.path,
                    "parent": parent,
                    "name": f.name,
                    **({} if original is None else {"original": original}),
                },
                reason=SUBPROJECT_CONTRADICTION if original is None else COPIED_PART,
                line=self._subproject_line(f, bound, base, parent),
                signature=None,
            )
        break
    return (parent if parent != pid else None), lines


def _copied_from(self: Membership, f: ProjectFileRef, loc: Location) -> str | None:
    """The folder of this checkout that a part was bound in, where the
    project file `f` in another folder is a copy of that one's: a package made
    by ``cp -r packages/api packages/billing`` carries api's id, and each read
    the other's memories as its own. The place is the one the binding's log
    row names, below the root of the checkout it was bound in, read below this
    root. None where `f` is at that place, and where no file of this id is
    there now: a renamed package stays the part it was. Read only where this
    process sees the caller's files."""
    if not (loc.machine == self.machine and self.reads_here) or not loc.root:
        return None
    rows = self._store.membership_rows("project_files", where={"file_id": f.id})
    said = str(rows[0]["evidence"]) if rows else ""
    if said.startswith(f"nested file {f.path} in ") or said.endswith(f" in {f.dir}"):
        return None
    place: tuple[str, str] | None = None
    for row in self._store.membership_log(["project_file_bound"]):
        if f.id not in row.payload:
            continue
        payload = json.loads(row.payload)
        if isinstance(payload, dict) and payload.get("file_id") == f.id:
            at, folder = payload.get("checkout"), payload.get("dir")
            if isinstance(at, str) and isinstance(folder, str):
                place = (at, folder)
    if place is None:
        return None
    try:
        views = self.checkout(place[0]).views
    except KeyError:
        return None
    root = next((v.path for v in views if _inside(place[1], v.path)), None)
    if root is None:
        return None
    original = _norm(loc.root) + _norm(place[1])[len(_norm(root)) :]
    if _same_path(original, f.dir) or _file_id_in(original) != f.id:
        return None
    return original


def _said_one_part(self: Membership, file_id: str, copy: str, original: str) -> bool:
    """Whether the user said in some checkout that the part in `original` and
    the copy of its project file in `copy` are one: what a join answered there.
    It holds in every clone and worktree, or each new one would ask again and
    hide the part's memories meanwhile. The two folders are compared from where
    their paths part, which is the same in each."""

    def names(path: str) -> list[str]:
        spelled = _norm(path)
        if not spelled.startswith("/"):
            spelled = spelled.replace("\\", "/")
        return spelled.split("/")

    def apart(a: str, b: str) -> tuple[list[str], list[str]]:
        one, two = names(a), names(b)
        same = len(os.path.commonprefix([one, two]))
        return one[same:], two[same:]

    here, bound = apart(copy, original), self._file_binding(file_id)
    for row in self._store.membership_rows(
        "proposals", where={"kind": SUBPROJECT_CONTRADICTION, "state": ANSWERED}
    ):
        pr = _proposal_from(row)
        if (
            pr.reason == COPIED_PART
            and pr.evidence.get("copied_file") == file_id
            and pr.answer is not None
            and pr.answer.startswith("join:")
            and self._canon(pr.answer[len("join:") :]) == bound
            and apart(str(pr.evidence.get("dir")), str(pr.evidence.get("original")))
            == here
        ):
            return True
    return False


def _file_id_in(folder: str) -> str | None:
    """The id of the project file in `folder`, read within `PROBE_BUDGET`
    (`bounded_read`); None for no file, one that names no project, one a
    provider holds elsewhere, or no answer in time."""
    path = Path(folder) / project_file.PROJECT_FILE_NAME

    def read() -> str | None:
        if location._evicted(os.stat(path)):
            return None
        found = project_file.parse(path)
        return found.id if isinstance(found, project_file.ProjectFile) else None

    try:
        got = bounded_read(str(path), "project_file", read, PROBE_BUDGET)
    except (OSError, ValueError):
        return None
    return None if got is UNANSWERED else got


def _copy_is_gone(self: Membership, pr: Proposal) -> bool:
    """Whether the question `pr` is about a copied part's file that no longer
    is one: removed, given an id of its own, or the only one left."""
    if pr.reason != COPIED_PART or not self.reads_here:
        return False
    wanted = pr.evidence.get("copied_file")
    return any(
        _file_id_in(str(pr.evidence.get(where))) != wanted
        for where in ("dir", "original")
    )


# -- plain folders ---------------------------------------------------------------------------


def _resolve_folder(
    self: Membership, loc: Location, enclosing: list[str], tenant: str | None
) -> Resolution:
    """A folder project (a plain folder with a project file): O of the
    folder; at first sight F with C counts as two (E23 d, e), F alone
    asks, an unbound file is a new folder project."""
    f = loc.root_file
    if f is None:
        return Resolution(
            outcome=GLOBAL_OUTCOME,
            project=GLOBAL,
            checkout=None,
            rule="outside_repository",
            chain=tuple(enclosing),
            tenant=tenant,
        )
    k, _how = self._by_object(loc)
    if k is None:
        k = _asked_folder(self, loc)
    if k is not None and k.kind == FOLDER:
        k = self._touch_view(k, loc)
        if loc.manifest is not None and loc.manifest != k.manifest:
            k = self._put_checkout(dataclasses.replace(k, manifest=loc.manifest))
        return self._caller(k, loc, "folder_object", SILENT, enclosing, tenant)
    bound = self._file_binding(f.id)
    if bound is None:
        p = self._mint_project(
            f.name or _basename(loc.root or loc.cwd),
            reason="folder_file_first_sight",
            folder=True,
            tenant=tenant,
            parent=enclosing[0] if enclosing else None,
        )
        self._bind_file(
            f.id,
            p.id,
            evidence=f"first sight of {f.path}",
            boundary=f.boundary,
            directory=f.dir,
        )
        k = self._register(loc, p.id, "new_folder")
        self._event("resolution_new", checkout=k.id, project=p.id, reused_path=False)
        return self._caller(
            k,
            loc,
            "new_folder",
            NEW,
            enclosing,
            tenant,
            [line_new_folder(loc.root or loc.cwd, p.name, p.id)],
        )
    if self._declared_folder(f.id, bound, loc):
        # Rung 1: `project init` below a folder project's root made this
        # folder a part (B17, I31); its first sight is its checkout.
        k = self._register(loc, bound, "declared_folder")
        self._event(
            "resolution_joined",
            checkout=k.id,
            project=bound,
            witnesses=[F, "declaration"],
        )
        return self._caller(k, loc, "declared_folder", SILENT, enclosing, tenant)
    codes = {F}
    rekey: Checkout | None = None
    for kk in self._checkouts_of(bound):
        if kk.kind != FOLDER or kk.machine != loc.machine:
            continue
        if manifest_match(loc.manifest, kk.manifest) >= CONTENT_MATCH:
            codes.add(C)
        at_path = any(_same_path(v.path, loc.root or loc.cwd) for v in kk.views)
        if at_path and self.live_view(kk) is None:
            codes.add(B)
            rekey = kk
    bp = self.project(bound)
    if bp.boundary:
        expected = self.project(self._canon(bp.parent)).tenant if bp.parent else None
    else:
        expected = bp.tenant
    if expected != tenant:
        return self._ask(
            loc,
            [bound],
            {bound: codes},
            "boundary",
            "a project of another boundary",
            enclosing,
            tenant,
            [],
        )
    if rekey is not None and _same_number(rekey.object_key, loc.object_key):
        # B20: the folder's own object, its file confirming it: no
        # re-key row and no key change.
        k = self._touch_view(rekey, loc)
        return self._caller(k, loc, "folder_object", SILENT, enclosing, tenant)
    if rekey is not None:
        old = rekey.object_key
        rekey = self._put_checkout(
            dataclasses.replace(rekey, object_key=loc.object_key)
        )
        self._event(
            "checkout_rekeyed",
            checkout=rekey.id,
            path=loc.root,
            old_object=None if old is None else dataclasses.asdict(old),
            new_object=(
                None if loc.object_key is None else dataclasses.asdict(loc.object_key)
            ),
            evidence="file and same path",
        )
        return self._caller(
            rekey,
            loc,
            "rekeyed:" + "+".join(sorted(codes)),
            SILENT,
            enclosing,
            tenant,
        )
    if len(codes) >= 2:
        rule = "join:" + "+".join(sorted(codes))
        k = self._register(loc, bound, rule)
        self._event(
            "resolution_joined",
            checkout=k.id,
            project=bound,
            witnesses=sorted(codes),
        )
        return self._caller(
            k, loc, rule, SILENT, enclosing, tenant, witnesses={bound: codes}
        )
    return self._ask(
        loc,
        [bound],
        {bound: codes},
        "one_witness",
        WORDS[F] + " and none of its files",
        enclosing,
        tenant,
        [],
    )


def _asked_folder(self: Membership, loc: Location) -> Checkout | None:
    """The folder checkout this folder was asked about (rung 5, `_ask`),
    where rung 2 continued none (`Membership._by_object`): one with its
    device and inode number that birth time cannot tell apart from it
    (``unproven``), seen at this path on this machine, whose first-sight
    question is still open on the evidence the folder shows now (its
    signature: the project file's id); the first in order. An asked
    checkout's file names the project asked about, never its provisional
    one, so without birth time B20's witness (the file bound to the
    checkout's project, `Membership._confirms`) never continued it, and
    each session there opened a project and a question of its own
    (ENG-219). It is read only after rung 2, so a checkout birth time
    proves, or one a user's answer settled (its file bound to its
    project), always comes first: an open question left beside an answered
    one (duplicates a build before this left, a folder moved, asked and
    answered at its new path, then moved back) is not asked again. Another
    copy of the file is another object; the folder at another path, or
    with another file, is asked about again."""
    key, rf = loc.object_key, loc.root_file
    if key is None or rf is None:
        return None
    here = loc.root or loc.cwd
    asked = _signature(loc)
    for k in self._checkouts(
        where={
            "machine": loc.machine,
            "object_device": key.device,
            "object_inode": key.inode,
        }
    ):
        if (
            k.kind != FOLDER
            or k.object_key is None
            or k.object_key.compare(key) != UNPROVEN
            or not any(_same_path(v.path, here) for v in k.views_on(loc.machine))
        ):
            continue
        if any(
            pr.kind == FIRST_SIGHT and pr.signature == asked
            for pr in self._open_proposals(k.id)
        ):
            return k
    return None


def _declared_folder(
    self: Membership, file_id: str, project_id: str, loc: Location
) -> bool:
    """Whether the folder at `loc` is one a declaration made a part of
    a folder project (`project init` below its root, B17): the file
    there was bound by a declaration made in this folder, and the
    project it names has no checkout yet. The declaration's folder is
    compared as stored (from 9.0.0rc14 on, `declare` stores it as a view
    records it: `_location_probe.view_path`, ENG-152), else in the spelling
    `prefetch_declared` read for it before the transaction: one a release
    before 9.0.0rc14 kept as its cwd was spelled, maybe through a symlink
    or a junction. Nothing here reads the filesystem, so a stored folder
    on a hung mount holds no writer (review M D2); one whose read did not
    answer in time matches nothing."""
    if self._checkouts_of(project_id):
        return False
    here = _dir_key(loc.root or loc.cwd)
    live = self._live
    for folder in _declared_dirs(self, file_id):
        if _dir_key(folder) == here:
            return True
        read = live.get((_DECLARED, folder)) if live is not None else None
        if read is not None and _dir_key(read) == here:
            return True
    return False


#: The key under which `prefetch_declared` keeps a declared folder's
#: spelling for the span `liveness_held` opened, beside the views'
#: liveness.
_DECLARED = "declared_dir"


def _declared_dirs(self: Membership, file_id: str) -> list[str]:
    """The folders, as stored, of the declarations that bound the project
    file `file_id` (its ``project_file_bound`` rows whose evidence is a
    declaration)."""
    out: list[str] = []
    for row in self._store.membership_log(["project_file_bound"]):
        if file_id not in row.payload:
            continue
        payload = json.loads(row.payload)
        if (
            isinstance(payload, dict)
            and payload.get("file_id") == file_id
            and str(payload.get("evidence") or "").startswith("declaration:")
            and isinstance(payload.get("dir"), str)
        ):
            out.append(payload["dir"])
    return out


def prefetch_declared(
    self: Membership,
    locs: Sequence[Location],
    beside: Callable[[], object] | None = None,
    kept: MutableMapping[str, str | None] | None = None,
) -> None:
    """Read, before the transaction of a resolution or of the migration,
    each folder a declaration bound one of `locs`' project files in whose
    stored spelling is not that location's (`_declared_todo`), as a view
    records it (`_location_probe.view_path`): on one thread, more as reads
    turn out slow, each bounded by `PROBE_BUDGET` (`bounded_reads`,
    ENG-156), and kept for the span `liveness_held` opened, where
    `_declared_folder` reads it as a value (review M D2). A resolution
    reads its location's folders with its views' liveness as `beside`
    (ENG-213), and the migration the folders of every location it
    resolves in one batch with its views' (ENG-204): `beside` runs on the
    calling thread while the folders are read on a thread of their own,
    so a share hung under a view and a declared folder costs one budget,
    not one each; where no thread can start, `beside` runs first and the
    folders are read after it. What `beside` raises is raised once the
    folders read are kept. A batch of reads that fails keeps none, so each
    folder is compared as stored, and raises nothing in place of `beside`.
    Inside the store's write transaction nothing is read (`beside` still
    runs), so no folder is read with the write lock held. A folder that
    does not answer in time is not kept, so it matches nothing. `kept`
    holds the reads of a witness exchange's earlier rounds by folder (None
    where the read gave no spelling): those are not read again, and every
    folder read here is added to it (ENG-213)."""
    live = self._live
    todo: list[str] = []
    if live is not None and not self._store.in_batch:
        if kept:
            live.update({(_DECLARED, d): s for d, s in kept.items() if s is not None})
        found = {d for loc in locs for d in _declared_todo(self, loc, live)}
        todo = sorted(found - set(kept or ()))
    if live is None or not todo:
        if beside is not None:
            beside()
        return

    def job(folder: str) -> tuple[str, str, Callable[[], str]]:
        return folder, _DECLARED, lambda: view_path(folder)

    def keep(read: Callable[[], Sequence[object]]) -> None:
        try:
            got = read()
        except Exception:  # noqa: BLE001 - none kept: each compared as stored
            return
        for folder, value in zip(todo, got, strict=True):
            if isinstance(value, str):
                live[(_DECLARED, folder)] = value
            if kept is not None:
                kept[folder] = value if isinstance(value, str) else None

    jobs = [job(d) for d in todo]
    if beside is not None:
        with ThreadPoolExecutor(
            max_workers=1, thread_name_prefix="bettermemory-declared"
        ) as pool:
            try:
                reading = pool.submit(bounded_reads, jobs, PROBE_BUDGET)
            except RuntimeError:  # no thread could start: in turn, below
                reading = None
            if reading is not None:
                try:
                    beside()
                finally:
                    keep(reading.result)
                return
        beside()
    keep(lambda: bounded_reads(jobs, PROBE_BUDGET))


def _declared_todo(
    self: Membership, loc: Location, live: Mapping[tuple[object, ...], str]
) -> set[str]:
    """The folders `prefetch_declared` reads for `loc`: those of the
    declarations that bound its project file, while the project they bound
    it to has no checkout, whose stored spelling is not `loc`'s and that
    `live` does not hold yet; none where the tables cannot be read, and
    the transaction compares them as stored."""
    f = loc.root_file
    if f is None or loc.state == UNREADABLE:
        return set()
    here = _dir_key(loc.root or loc.cwd)
    try:
        bound = self._file_binding(f.id)
        if bound is None or self._checkouts_of(bound):
            return set()
        return {
            d
            for d in _declared_dirs(self, f.id)
            if _dir_key(d) != here and (_DECLARED, d) not in live
        }
    except Exception:  # noqa: BLE001 - the transaction compares as stored
        return set()


def _unordered(spec: Specific, names: Sequence[str]) -> str:
    """The words a several-projects question adds where the most specific
    line did not decide (ENG-151, review M G2), said per witness, which
    holds however the witnesses were read: each project it kept (`names`,
    `Specific.best`) holds a witness commit no other of the tied projects'
    witness commits was found to descend from. Only where a bound cut the
    traversal short (`Specific.bounded`, ENG-203) does it add the bound,
    since a relation past it is not known; a hook client before 9.0.0rc18
    answering for a container does not say, and is read as cut short.
    Where git read the witnesses, or the traversal read every commit they
    reach on a history whose committer times never fall from parent to
    child, the lines it names are apart."""
    kept = " and ".join(names) if len(names) < 3 else ", ".join(names)
    found = (
        f"{kept} each hold a witness commit that no other of the tied projects' "
        f"{spec.held} witness commits was found to descend from"
    )
    if spec.bounded:
        found += f" within the walk's bound (at most {WALK_LIMIT} commits read)"
    return found
