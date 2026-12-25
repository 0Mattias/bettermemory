"""Export and import of `membership.py` (design 8.7, E27).

`portable_identity` and `export_document` describe this store's projects
as another store can recognise them; `import_identity` maps an imported
identity to a local project, the one place an import decides membership,
opening an ``import`` question (L10) where the evidence falls short, and
`import_home` homes an imported record by that mapping.

Each function takes the model as `self: Membership` and reaches its state
(`_store`, `_projects`, `machine`) and core methods through it; the class
binds every one by name. This module lives apart from `membership.py` to
keep each module under the package's 2,000-line bound (ENG-96). It
imports the standard library and the records, rows and lines modules, and
`membership` only under TYPE_CHECKING.
"""

from __future__ import annotations

import hashlib
import json
from collections import defaultdict
from collections.abc import Callable, Collection, Sequence
from typing import TYPE_CHECKING, Any

from .membership_lines import line_import
from .membership_records import (
    EXPORT_WITNESSES,
    GLOBAL,
    IMPORT,
    IMPORT_CONTRADICTION,
    IMPORT_ONE_WITNESS,
    IMPORT_SEVERAL,
    SYNC_ONLY_NAMES,
    UNRESOLVED_STATES,
    Checkout,
    F,
    H,
    ImportedProject,
    PortableIdentity,
    Project,
    R,
)

from .membership_rows import _proposal_from

if TYPE_CHECKING:
    from .membership import Membership


# -- export and import (design 8.7, E27) --------------------------------------------------


def portable_identity(
    self: Membership, project_id: str, *, parent: int | None = None
) -> PortableIdentity:
    """The project's portable identity (design 8.7): its bound file ids,
    the oldest and newest halves of its witness commits by arrival (at
    most `EXPORT_WITNESSES`), its remote keys other than ``local:``
    ones, with the projects merged into it; `parent` is the position of
    its parent in the document it goes into."""
    pid = self._canon(project_id)
    p = self.project(pid)
    members = self._members(pid)
    files = sorted(
        {
            str(r["file_id"])
            for r in self._store.membership_rows(
                "project_files", column_in=("project", members)
            )
            if not str(r["file_id"]).startswith(SYNC_ONLY_NAMES)
        }
    )
    order = list(dict.fromkeys(self.witness_commits(pid)))
    half = EXPORT_WITNESSES // 2
    kept = order[:half] + [c for c in order[-half:] if c not in order[:half]]
    remotes = sorted(k for k in self._remotes_of(pid) if not k.startswith("local:"))
    return PortableIdentity(
        name=p.name,
        file_ids=tuple(files),
        witnesses=tuple(kept),
        remotes=tuple(remotes),
        folder=p.folder,
        boundary=p.boundary,
        parent=parent,
    )


def _is_shown_twice(self: Membership, pid: str, remotes: Collection[str]) -> bool:
    """Whether another project here has one of the remotes, on the same side
    of every boundary: a fork that shows what it was forked from, or two
    that `project new` or an answer told apart. What shows both elsewhere
    can be either."""
    own = self.project(pid)
    outside = _outside(self, own)
    rows = self._store.membership_rows(
        "project_remotes", column_in=("remote_key", sorted(remotes))
    )
    others = {self._canon(str(row["project"])) for row in rows} - {pid}
    return any(
        not other.boundary and other.tenant == outside
        for other in map(self.project, sorted(others))
    )


def _outside(self: Membership, p: Project) -> str | None:
    """The tenant around the project: for a boundary, its parent's, and none
    where the store has no row for that one."""
    if not p.boundary:
        return p.tenant
    parent = self._all_projects().get(self.canonical(p.parent) or "")
    return parent.tenant if parent is not None else None


def _tag(self: Membership, project_id: str) -> str:
    """What tells a project of this store from any other it had or will
    have, in every export: a hash of its id and of when it was made, as a
    store put back from a backup gives an id again. The native build's
    sync names a project by the same (`membership::portable::tag`)."""
    p = self.project(project_id)
    parts = (part.encode("utf-32-be") + b"\xff" * 4 for part in (p.id, p.minted))
    return hashlib.sha256(b"bettermemory project\0" + b"".join(parts)).hexdigest()[:32]


def _wall_of(self: Membership, project_id: str) -> str | None:
    """The boundary the project is in, merges followed; None where it is
    in none, or is one itself."""
    p = self.project(project_id)
    wall = None if p.boundary else self.canonical(p.tenant)
    if wall is None or wall not in self._all_projects():
        return None
    return wall if self.project(wall).boundary else None


def _walls_around(self: Membership, project_id: str) -> list[str]:
    """The boundaries around the project and around those it is in, the
    outermost first."""
    chain = [project_id]
    for one in chain:
        parent = self.canonical(self.project(one).parent)
        for q in (_wall_of(self, one), parent):
            if q is not None and q in self._all_projects() and q not in chain:
                chain.append(q)
    return [q for q in reversed(chain[1:]) if self.project(q).boundary]


def export_document(
    self: Membership, record_ids: Collection[str] | None = None
) -> dict[str, Any]:
    """What an export carries (design 8.7): this store's id
    (``store_id``), the portable identity of every project, or with
    `record_ids` of those records' projects and the parents on their
    chains (``projects``, parents first), and each record's home keyed
    by record id (``homes``: its kind and its project's position in
    ``projects``, null for global). A home naming a project this store
    has no row for is left out. Beside its identity each project says
    ``wall``, the position of the boundary it is in, which comes before
    it (null where it is in none or is one itself: a repository in a
    walled workspace has no parent to say so); ``split``, whether another
    project here shows one of its remotes (`_is_shown_twice`); and ``tags``, what this store's every export knows
    it by (`_tag`), then those of the projects merged into it."""
    self._projects = None
    projects = self._all_projects()
    if record_ids is None:
        rows = self._store.membership_rows("homes")
        wanted = [p.id for p in self.projects()]
    else:
        rows = self._store.membership_rows(
            "homes", column_in=("record_id", sorted(set(record_ids)))
        )
        wanted = sorted(
            {
                self._canon(str(r["project"]))
                for r in rows
                if str(r["project"]) != GLOBAL and str(r["project"]) in projects
            }
        )
    position: dict[str, int] = {}
    placed: list[tuple[str, PortableIdentity]] = []

    def place(pid: str, seen: frozenset[str]) -> int:
        if pid in position:
            return position[pid]
        parent = self.canonical(projects[pid].parent)
        at: int | None = None
        if parent is not None and parent in projects and parent not in seen:
            at = place(parent, seen | {pid})
        position[pid] = len(placed)
        placed.append((pid, self.portable_identity(pid, parent=at)))
        return position[pid]

    for pid in wanted:
        pid = self._canon(pid)
        for outer in _walls_around(self, pid):
            place(outer, frozenset())
        place(pid, frozenset())
    homes: dict[str, dict[str, Any]] = {}
    for r in sorted(rows, key=lambda r: str(r["record_id"])):
        recorded = str(r["project"])
        if recorded == GLOBAL:
            homes[str(r["record_id"])] = {"kind": str(r["kind"]), "project": None}
        elif recorded in projects:
            homes[str(r["record_id"])] = {
                "kind": str(r["kind"]),
                "project": place(self._canon(recorded), frozenset()),
            }
    described: list[dict[str, Any]] = []
    before: dict[str | None, int] = {}
    for at, (pid, identity) in enumerate(placed):
        wall = before.get(_wall_of(self, pid))
        others = [q for q in self._members(pid) if q != pid]
        described.append(
            identity.to_json()
            | {
                "wall": wall,
                "split": _is_shown_twice(self, pid, identity.remotes),
                "tags": [_tag(self, q) for q in (pid, *others)],
            }
        )
        before.setdefault(pid, at)
    return {
        "store_id": self._store.membership_store_id,
        "projects": described,
        "homes": homes,
    }


def _imported_before(
    self: Membership, markers: Sequence[str], *, boundary: bool, tenant: str | None
) -> str | None:
    """The project an earlier import minted under the first of `markers`
    that has one (its ``project_minted`` reason), the last one, merges
    followed. An identity in a `tenant` only gets one that is in it, and one
    that is a `boundary` itself only one that is."""
    minted: dict[str, list[str]] = {marker: [] for marker in markers}
    for row in self._store.membership_log(["project_minted"]):
        try:
            payload = json.loads(row.payload)
        except ValueError:
            continue
        if isinstance(payload, dict) and str(payload.get("reason")) in minted:
            minted[str(payload.get("reason"))].append(str(payload.get("project")))
    for found in (pid for marker in markers for pid in reversed(minted[marker])):
        if found not in self._all_projects():
            continue
        pid = self._canon(found)
        p = self.project(pid)
        if p.boundary if boundary else tenant is None or p.tenant == tenant:
            return pid
    return None


def _evidence_checkout(self: Membership, project_id: str) -> Checkout | None:
    """The checkout an ``import`` question about the project is asked
    in: one of its checkouts, this machine's live ones first, then this
    machine's, then the others, retired ones last."""
    here = self.machine
    ranked = sorted(
        self._checkouts_of(project_id),
        key=lambda k: (
            k.retired,
            k.machine != here,
            k.machine != here or self.live_view(k) is None,
            k.id,
        ),
    )
    return ranked[0] if ranked else None


def import_identity(
    self: Membership,
    identity: PortableIdentity,
    *,
    source: str,
    source_store: str | None = None,
    parent: str | None = None,
    wall: str | None = None,
    split: bool = False,
    tags: Sequence[str] = (),
) -> ImportedProject:
    """Map an imported project to this store (design 8.7, E27, T16), the
    one place an import decides membership. A file id bound here to
    one project maps there (F), unless the identity's commits are
    another project's and none of that one's; else history and a
    remote together map to the one project showing both (H+R). Both
    are silent. One witness, several projects or that contradiction
    mints a project of the identity's own, kept apart and provisional,
    with an ``import`` question (line L10) in a checkout of each
    candidate project. No witness mints a project with no live
    checkout that a later checkout joins by the same evidence. A
    candidate across a boundary is dropped. `parent` is the local
    project the identity's parent was mapped to, and `wall` the one the
    boundary around it was mapped to, whose tenant the project is in;
    with no `wall` it is in its parent's. `split` says that another
    project there shows one of its remotes, so history and a remote ask
    instead of mapping. They ask as well where the folder that was mapped
    for `wall` is no boundary here, since then nothing says which side of
    it a project here is on, and where one of the two is a boundary
    itself, which its file id tells from any other. A boundary there whose
    file names one here that is none (its file here is an older one) is
    asked about too, and waits behind its own wall: what is in it would be
    found from every project here.
    `source` names the import in the line, `source_store` the store it
    came from and `tags` what that store's exports know the project by.
    One an earlier import from that store minted a project for maps to
    that project again, whatever it shows by now, and to one it made for
    a project merged into it where nothing else here shows any of it;
    without `tags` (an export of an earlier build) only while it shows
    the same. One that is a boundary by now only maps so to one that is."""
    with self._call():
        return self._import_identity(
            identity, source, source_store, parent, wall, split, tags
        )


def _import_identity(
    self: Membership,
    identity: PortableIdentity,
    source: str,
    source_store: str | None,
    parent: str | None,
    wall: str | None,
    split: bool,
    tags: Sequence[str],
) -> ImportedProject:
    parent_id = self.canonical(parent) if parent is not None else None
    wall_id = self.canonical(wall) if wall is not None else None
    inside = wall_id if wall_id is not None else parent_id
    tenant = self.project(inside).tenant if inside is not None else None
    apart = split or (wall_id is not None and not self.project(wall_id).boundary)
    marked = [f"import:{source_store or 'unknown'}:{tag}" for tag in tags]
    markers, merged = marked[:1], marked[1:]
    if not markers or (not split and wall is None):
        # As a build that knew no tags marked it. Of a split-off or a walled
        # project it did not tell which of two that show the same it was.
        markers.append(f"import:{source_store or 'unknown'}:{identity.digest()}")
    # A repository with no commit yet shows nothing, and then its first one.
    shows = bool(identity.file_ids or identity.witnesses or identity.remotes)
    earlier = self._imported_before(markers, boundary=identity.boundary, tenant=tenant)
    if earlier is not None and not (
        shows and _has_waited(self, earlier, identity.file_ids)
    ):
        return _known_again(self, earlier)
    cands: dict[str, set[str]] = defaultdict(set)
    for fid in identity.file_ids:
        bound = self._file_binding(fid)
        if bound is not None:
            cands[bound].add(F)
    if identity.witnesses:
        # The witness rows as the model reads them (`_witness_query`, an
        # abbreviated one absent), looked up by the index on the commit in
        # the two spellings a row carries: lowercase, as every writer since
        # 9.0.0rc14 writes it, and upper case, as an import before it could
        # (ENG-193); a document's witnesses are lowercase
        # (`PortableIdentity.from_json`).
        wanted = {c.lower() for c in identity.witnesses}
        spellings = sorted(wanted | {c.upper() for c in wanted})
        for row in self._witness_query(column_in=("commit_id", spellings)):
            if str(row["commit_id"]).lower() in wanted:
                cands[self._canon(str(row["project"]))].add(H)
    if identity.remotes:
        for row in self._store.membership_rows(
            "project_remotes", column_in=("remote_key", identity.remotes)
        ):
            cands[self._canon(str(row["project"]))].add(R)
    for pid in list(cands):
        known = self.project(pid)
        outside = _outside(self, known)
        if known.provisional in UNRESOLVED_STATES or outside != tenant:
            # Writes made where nothing could be read witness nothing,
            # and nothing joins across a boundary (D17).
            del cands[pid]
    codes = {q: tuple(sorted(c)) for q, c in sorted(cands.items())}
    filed = sorted(q for q, c in cands.items() if F in c)
    strong = sorted(q for q, c in cands.items() if {H, R} <= c)
    if not identity.boundary:
        # A boundary that shows the same is another, where one here is none.
        strong = [q for q in strong if not self.project(q).boundary] or strong
    contradiction = (
        len(filed) == 1
        and bool(identity.witnesses)
        and H not in cands[filed[0]]
        and any(H in c for q, c in cands.items() if q != filed[0])
    )
    target: str | None = None
    if len(filed) == 1 and not contradiction:
        # Where nobody was in it here there is nobody to ask.
        is_open = identity.boundary and not self.project(filed[0]).boundary
        if not is_open or not self._checkouts_of(filed[0]):
            target = filed[0]
    elif not filed and len(strong) == 1 and not (apart or identity.boundary):
        if not self.project(strong[0]).boundary:
            target = strong[0]
    if target is not None:
        return ImportedProject(target, "import:" + "+".join(codes[target]), codes)
    if earlier is None and merged:
        one = self._imported_before(merged, boundary=identity.boundary, tenant=tenant)
        if one is not None and cands.keys() <= {one}:
            return _known_again(self, one)
    if contradiction:
        reason = IMPORT_CONTRADICTION
    elif len(filed) > 1 or len(strong) > 1:
        reason = IMPORT_SEVERAL
    else:
        reason = IMPORT_ONE_WITNESS
    holders = [
        (q, k) for q in sorted(cands) if (k := self._evidence_checkout(q)) is not None
    ]
    if earlier is not None:
        p = self.project(earlier)
    else:
        p = self._mint_project(
            identity.name,
            reason=markers[0],
            provisional=IMPORT if holders else None,
            parent=parent_id,
            tenant=tenant,
            folder=identity.folder,
            boundary=identity.boundary,
        )
    for commit in identity.witnesses:
        self._add_witness(p.id, commit, source=f"import:{source}", history=None)
    # With the remote, the next that shows it would be taken for this one.
    self._add_remotes(p.id, () if apart else identity.remotes)
    # The id in the file of a boundary that is asked about is the clone's
    # here, which the file makes a boundary when it comes, or the answer.
    awaited = list(identity.file_ids) if identity.boundary and holders else []
    for fid in identity.file_ids:
        if not awaited and self._file_binding(fid) is None:
            self._bind_file(fid, p.id, evidence=f"import from {source}")
    opened: list[str] = []
    for q, k in holders:
        pr = self._open_proposal(
            checkout=k.id,
            kind=IMPORT,
            candidates=[q],
            evidence={
                "imported_project": p.id,
                "source": source,
                "source_store": source_store,
                "codes": {q: list(codes[q])},
            }
            | ({"file_ids": awaited} if awaited else {}),
            reason=reason,
            line=self._import_line(identity.name, source, q, codes[q]),
            signature=None,
            distinct="imported_project",
        )
        opened.append(pr.id)
    rule = f"import:ask:{reason}" if holders else "import:new:no_live_checkout"
    return ImportedProject(p.id, rule, codes, tuple(opened))


def _known_again(self: Membership, project_id: str) -> ImportedProject:
    """An imported project that an earlier import made `project_id` for,
    with the questions still open about it."""
    asked = tuple(
        pr.id
        for pr in self._open_proposals()
        if pr.kind == IMPORT
        and self.canonical(str(pr.evidence.get("imported_project"))) == project_id
    )
    return ImportedProject(project_id, "import:earlier", {}, asked)


def _has_waited(self: Membership, project_id: str, file_ids: Sequence[str]) -> bool:
    """Whether what an earlier import made the project for can be found by
    what it shows now: the project showed nothing then, or it is a boundary
    whose file came to another one here since. Not where somebody was in the
    project here, or the owner said that it is none of those here, and not
    while they are asked and others wait inside it: those would be made a
    second time."""
    if self._checkouts_of(project_id):
        return False
    shown = self.portable_identity(project_id)
    named = map(self._file_binding, file_ids) if shown.boundary else ()
    has_come = any(
        bound is not None and bound != project_id and self.project(bound).boundary
        for bound in named
    )
    if not has_come and (shown.file_ids or shown.witnesses or shown.remotes):
        return False
    is_asked = False
    for row in self._store.membership_rows("proposals", where={"kind": IMPORT}):
        pr = _proposal_from(row)
        if pr.evidence.get("imported_project") == project_id:
            if pr.answer == "new":
                return False
            is_asked = is_asked or pr.answer is None
    return not is_asked or not any(
        q.merged_into is None and q.id != project_id and q.tenant == project_id
        for q in self._all_projects().values()
    )


def _import_line(
    self: Membership, name: str, source: str, candidate: str, codes: Sequence[str]
) -> Callable[[str], str]:
    """An import question's line (L10), built from the question's id."""

    def line(q: str) -> str:
        return line_import(
            name,
            source,
            [(self.project(candidate).name, candidate, codes)],
            question=q,
        )

    return line


def import_home(
    self: Membership,
    record_id: str,
    kind: str,
    imported: ImportedProject | None,
    *,
    source: str,
    source_store: str | None = None,
) -> bool:
    """Home a record present in this store and homed nowhere by its
    imported identity's mapping (`import_identity`; None for a global
    record): its home row, with no checkout, and an ``import_homed``
    row naming the rule and the source. A record that already has a
    home keeps it (a home is written once, design 1); returns whether
    one was written."""
    if kind not in ("memory", "episode"):
        raise ValueError(f"a home is a memory's or an episode's, not {kind!r}")
    with self._call():
        if self._store.membership_rows("homes", where={"record_id": record_id}):
            return False
        if imported is None:
            project, rule = GLOBAL, "import:global"
        else:
            project, rule = self._canon(imported.project), imported.rule
        self._put(
            "home",
            {
                "record_id": record_id,
                "kind": kind,
                "project": project,
                "checkout": None,
                "rule": rule,
                "decided": self._stamp(),
            },
        )
        self._event(
            "import_homed",
            record=record_id,
            kind=kind,
            project=project,
            rule=rule,
            source=source,
            source_store=source_store,
        )
    return True
