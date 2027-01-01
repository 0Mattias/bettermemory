"""Migrate a v8 store directory into a bettermemory 9 store.

The v8 store was a directory: markdown files for the active records,
``.tombstones/`` for the removed ones, ``episodes/<session>/`` for the
journal, JSONL event segments and archives for telemetry, and a handful
of sidecars. The bettermemory 9 store is one SQLite file whose tables are
a fold of its hash-chained log (``bettermemory.store``). This
module reads the directory with the frozen v8 readers
(``bettermemory.v8``: the file formats, kept when the v8 runtime was
retired) and writes what it finds into the store, in one batch.

What lands where. Active memories become ``memories`` rows with
provenance ``imported`` and their v8 filename, inserted in
``v8.iter_active`` order, the order a v8 rebuild indexed them in, so
rowids and the candidate query's tie order agree with the index.
Tombstones become ``tombstones`` rows with the links and corroboration
rollup the file kept, and with the active filename their name was made
from. Episodes, conflicts and the ingest watermark take their tables.
Every event, from every shard, archive and the legacy file, becomes a
telemetry row under its original ``ts`` and ``session``, its payload the
event's fields plus ``imported_from: "v8"``, with any verbatim query text
redacted the way every v9 row is. The run opens with one ``migrate_v8``
control row naming the directory and the counts it is about to import.

What does not. Pending writes and write proposals are transient by design
and are dropped, counted. The quarantine sidecar, the episode-pattern
dismissals, the captures directory, the derived index and the lock files
have no place in the phase 1 store and are left where they are, counted.
Anything else in the directory is named as unknown and left alone.

The directory is never written: the readers are pure, and the store file
lands where the caller says, by default beside the v8 files as
``memory.sqlite``. A new store is built in a folder of its own and gets that
name only once its import has committed (`migrate_v8_staging`), so a run
stopped at any point is finished by running it again.

One bad file never stops the rest. A file the readers cannot parse and a
record the store cannot hold are left out and named with the reason
(``skipped``); a record 8.x holds in two files, half removed when a process
was stopped among them, comes from one of them and the report names the other
(``settled``). A dry run puts the same records through the same writers, in a
throwaway store, so it names what the run would.

A run is idempotent: records already in the store, by id, are skipped, and so
is an event whose exact row is already there; a re-run after the directory
grew imports only the new rows. A record a version 8 session changed after
its import is not present as it is there: the report names it
(``changed``, `migrate_v8_compare`), and neither copy is touched. A new one
it wrote to replace a memory this store has corrected since is brought in as
contradicting it (``beside``).
"""

from __future__ import annotations

import contextlib
import json
import os
import sqlite3
import tempfile
import time
from collections import Counter
from collections.abc import Callable, Collection, Iterable, Iterator, Sequence
from dataclasses import dataclass, field, replace
from datetime import datetime, timezone
from pathlib import Path, PurePosixPath
from typing import Any, TypeVar

from pydantic import ValidationError

from . import _frontmatter
from . import scratch as scratch_dirs
from ._git import run_git
from ._paths import norm
from ._printable import printable
from .claims import load_claims
from .config_upgrade import ConfigUpgrade
from .erasure import without_links
from .log import canonical_payload, forgotten_ids
from .migrate_v8_compare import (
    CHECKED,
    CONFLICT,
    GONE,
    MEMORY,
    Beside,
    Changed,
    Held,
    Settled,
    active_version,
    answered,
    beside_corrections,
    removed_version,
    settle,
)
from .migrate_v8_moved import (
    Unfollowed,
    Written,
    addresses,
    from_records,
    from_store,
    no_repository,
    seen_at,
    way_back,
)
from .migrate_v8_staging import Staging, clear_left
from .origin_model import Origin
from .mirror_format import (
    EPISODES_DIR,
    TOMBSTONE_DIR,
    active_filename_for_tombstone,
    is_legacy_tombstone_name,
    memory_filename,
    store_body,
)
from .models import (
    Episode,
    Memory,
    TombstonedMemory,
    build_filename,
    PATH_TARGET_FIELDS,
    validate_path_targets,
)
from .store import (
    IMPORTED,
    IMPORTED_FROM_V8,
    STORE_FILENAME,
    Store,
    event_import_payload,
    store_path as store_file_path,
)
from .store_forget import erased_places, leftover_ids
from .store_unfinished import half_made, imported_directories
from .time_utils import isoformat_utc
from .v8 import (
    ARCHIVE_PREFIX,
    CONFLICTS_FILENAME,
    EVENT_LOG_FILENAME,
    INDEX_FILENAME,
    INGEST_WATERMARK_FILENAME,
    PARSE_SKIP_EXCEPTIONS,
    PATTERNS_FILENAME,
    PENDING_WRITES_FILENAME,
    PROPOSALS_FILENAME,
    QUARANTINE_FILENAME,
    SEGMENT_TEMPLATE,
    SHARD_COUNT,
    iter_active_memory_paths,
    Unread,
    iter_all_events,
    iter_session_ids,
    iter_tombstone_paths,
    load_conflicts,
    load_quarantine,
    load_watermark_sources,
    parse_episode_file,
    parse_memory_file,
    parse_tombstone_file,
    session_dir,
)
from .verify import commit_drift_anchor_paths

CAPTURES_DIR = "captures"
#: The scope that says a memory is for every project. 8.x stored it and read
#: nothing by it, and neither does an import: a record homed in no project is
#: found by a search anywhere, but leaves its repository's session brief, and
#: no commit is counted against the files it cites.
EVERYWHERE = "global"
_REDACTED_FIELDS = ("query", "probe_query")
#: What a store writer raises over one record it cannot hold: a value of the
#: wrong shape, a number SQLite has no room for, text that is not Unicode, a
#: body past SQLite's length limit. A disk, a lock or a key that fails is none
#: of these and ends the run.
_REFUSALS = (
    ValueError,
    TypeError,
    KeyError,
    OverflowError,
    RecursionError,
    sqlite3.DataError,
    sqlite3.IntegrityError,
    sqlite3.InterfaceError,
    sqlite3.ProgrammingError,
)
#: How often a new store is built again when the 8.x records changed while
#: they were read, before the run goes on with what it has and says so.
_READS = 3
#: How many files the text report names under each heading.
_NAMED = 20


# ---------------------------------------------------------------------------
# Inventory: what the directory holds, read with the v8 readers
# ---------------------------------------------------------------------------


@dataclass
class TombstoneSource:
    """One tombstone file: the record, what the file kept beside the
    tombstone model's fields, and the active filename its name encodes."""

    path: Path
    dead: TombstonedMemory
    links: list[dict[str, Any]]
    corroborations: int
    last_corroborated: datetime | None
    filename: str
    legacy_name: bool


@dataclass(frozen=True)
class Skipped:
    """An 8.x record left out of the store: its kind, its file, its id where
    the file gave one, and why."""

    kind: str
    file: str
    id: str | None
    why: str

    def to_dict(self) -> dict[str, Any]:
        return {"kind": self.kind, "file": self.file, "id": self.id, "why": self.why}


def reason(exc: BaseException) -> str:
    """`exc` as one short line. Pydantic's text quotes the value it refused,
    which can be a whole memory, so only its field and its words are kept."""
    if isinstance(exc, ValidationError):
        first = exc.errors(include_url=False, include_input=False)[0]
        where = ".".join(str(part) for part in first["loc"])
        text = f"{where}: {first['msg']}" if where else str(first["msg"])
    elif isinstance(exc, UnicodeEncodeError):
        text = "it holds a character that is not valid Unicode text"
    elif isinstance(exc, OverflowError):
        text = "it holds a number too large to store"
    else:
        lines = str(exc).splitlines()
        text = lines[0] if lines else type(exc).__name__
    return text if len(text) <= 200 else text[:197] + "..."


@dataclass
class Inventory:
    root: Path
    memories: list[tuple[Path, Memory]]
    unparseable_memories: int
    tombstones: list[TombstoneSource]
    unparseable_tombstones: int
    #: Every episode with its file, by session and then by age.
    episode_files: list[tuple[Path, Episode]]
    episode_sessions: int
    conflicts: list[dict[str, Any]]
    imports: list[dict[str, Any]]
    dropped: dict[str, int]
    left: dict[str, int]
    unknown: list[str]
    #: The files no reader could parse.
    skipped: list[Skipped] = field(default_factory=list)

    @property
    def episodes(self) -> list[Episode]:
        return [episode for _path, episode in self.episode_files]

    def spelled(self, path: Path) -> str:
        """`path` as the report spells it: from the directory down."""
        try:
            return path.relative_to(self.root).as_posix()
        except ValueError:
            return str(path)


def _count_json_lines(path: Path, *, but: Collection[str] = ()) -> int:
    """The JSON objects of a file of one a line, less the ones that have a
    value under a name in `but`."""
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return 0
    count = 0
    for line in text.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            parsed = json.loads(line)
        except (ValueError, RecursionError):
            continue
        if isinstance(parsed, dict) and all(parsed.get(n) is None for n in but):
            count += 1
    return count


def _sidecar_damage(root: Path) -> Iterator[tuple[str, Path, Exception]]:
    """What the readers of the conflict queue and the ingest watermark pass
    over without a word: a line, or a whole file, that is not JSON."""
    for kind, name, by_line in (
        ("conflict", CONFLICTS_FILENAME, True),
        ("import", INGEST_WATERMARK_FILENAME, False),
    ):
        path = root / name
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except FileNotFoundError:
            continue
        except OSError as exc:
            yield kind, path, exc
            continue
        for number, part in enumerate(text.splitlines() if by_line else [text], 1):
            if not part.strip():
                continue
            try:
                json.loads(part)
            except RecursionError:
                yield kind, path, ValueError("it is nested too deep to read")
            except ValueError as exc:
                where = f"line {number}: " if by_line else ""
                yield kind, path, ValueError(f"{where}{exc}")


def _is_event_file(name: str) -> bool:
    """The event log's own files, named from the recorder's fragments: the
    legacy file, the per-shard segments, and every rotated archive or
    holding file under the archive prefix."""
    if name == EVENT_LOG_FILENAME or name.startswith(ARCHIVE_PREFIX):
        return True
    return any(name == SEGMENT_TEMPLATE.format(shard) for shard in range(SHARD_COUNT))


def _count_entries(path: Path) -> int:
    try:
        return sum(1 for _ in path.iterdir()) if path.is_dir() else 0
    except OSError:
        return 0


_Record = TypeVar("_Record", Memory, TombstonedMemory, Episode)


def _mirror_targets(path: Path, record: _Record) -> _Record:
    """Read v9 mirror extensions without changing the frozen v8 parser.

    Only v9 mirrors take this extra read. Malformed target metadata makes
    that file unparseable instead of silently discarding its stamp.
    """
    metadata = _frontmatter.load(path).metadata
    added = {
        field: metadata[field] for field in PATH_TARGET_FIELDS if field in metadata
    }
    native = metadata.get("native_origin")
    if native is not None:
        if not isinstance(native, str):
            raise ValueError("native_origin must hold an encoded JSON object")
        added["origin"] = Origin.read(json.loads(native))
    if not isinstance(record, Episode):
        body = store_body(record.category, record.body)
        if body != record.body:
            added["body"] = body
    if not added:
        return record
    restored = type(record).model_validate({**record.model_dump(), **added})
    if not isinstance(restored, Episode):
        validate_path_targets(restored)
    return restored


def _read_memories(
    root: Path, mirror: bool, skip: Callable[[str, Path, Exception], None]
) -> list[tuple[Path, Memory]]:
    """Every active memory with its file, in the order a v8 rebuild indexed
    them in (`v8.iter_active`); `skip` hears of a file that does not parse."""
    out: list[tuple[Path, Memory]] = []
    for path in iter_active_memory_paths(root):
        try:
            memory = parse_memory_file(path)
            out.append((path, _mirror_targets(path, memory) if mirror else memory))
        except PARSE_SKIP_EXCEPTIONS as exc:
            skip("memory", path, exc)
    return out


def _read_tombstones(
    root: Path, mirror: bool, skip: Callable[[str, Path, Exception], None]
) -> list[TombstoneSource]:
    """Every tombstone with what its file keeps beside it, by file name;
    `skip` hears of a file that does not parse."""
    out: list[TombstoneSource] = []
    for path in sorted(iter_tombstone_paths(root)):
        try:
            dead = parse_tombstone_file(path)
            if mirror:
                dead = _mirror_targets(path, dead)
            # The tombstone model drops the links and the corroboration
            # rollup; the memory reader keeps them and ignores the
            # removal keys, so the same file read twice gives both.
            kept = parse_memory_file(path)
        except PARSE_SKIP_EXCEPTIONS as exc:
            skip("tombstone", path, exc)
            continue
        out.append(
            TombstoneSource(
                path=path,
                dead=dead,
                links=[
                    link.model_dump(mode="json", exclude_none=True)
                    for link in kept.links
                ],
                corroborations=kept.corroborations,
                last_corroborated=kept.last_corroborated,
                filename=active_filename_for_tombstone(path.name),
                legacy_name=is_legacy_tombstone_name(path.name),
            )
        )
    return out


def _read_episodes(
    root: Path,
    sessions: Sequence[str],
    mirror: bool,
    skip: Callable[[str, Path, Exception], None],
) -> list[tuple[Path, Episode]]:
    """Every episode with its file, session by session and oldest first
    (`v8.list_by_session`'s order). An id is one episode: a second file with
    it is skipped, as is a file that does not parse and a folder whose name
    is no session id."""
    out: list[tuple[Path, Episode]] = []
    seen: dict[str, Path] = {}
    for session_id in sessions:
        found: list[tuple[Path, Episode]] = []
        folder = root / EPISODES_DIR / session_id
        try:
            entries = list(session_dir(root, session_id).iterdir())
        except (OSError, ValueError) as exc:
            skip("episode", folder, exc)
            continue
        for path in entries:
            try:
                if path.is_symlink() or not path.is_file() or path.suffix != ".md":
                    continue
                episode = parse_episode_file(path)
                if mirror:
                    episode = _mirror_targets(path, episode)
            except PARSE_SKIP_EXCEPTIONS as exc:
                skip("episode", path, exc)
                continue
            found.append((path, episode))
        found.sort(key=lambda item: item[1].created)
        for path, episode in found:
            if episode.id in seen:
                other = seen[episode.id].relative_to(root).as_posix()
                skip("episode", path, ValueError(f"{other} has the same id"))
                continue
            seen[episode.id] = path
            out.append((path, episode))
    return out


def inventory(root: Path | str) -> Inventory:
    """Read a v8 directory. Raises FileNotFoundError when it is not a
    directory; reads nothing else and writes nothing."""
    root = Path(root).expanduser().resolve()
    if not root.is_dir():
        raise FileNotFoundError(f"no v8 store directory at {root}")

    from .mirror import MIRROR_MARKER

    mirror = os.path.isfile(root / MIRROR_MARKER)
    skipped: list[Skipped] = []

    def skip(kind: str, path: Path, exc: Exception) -> None:
        file = path.relative_to(root).as_posix()
        # The readers' own messages open with the file's path, named already.
        why = reason(exc).removeprefix(f"{path}: ")
        skipped.append(Skipped(kind, file, None, why))

    memories = _read_memories(root, mirror, skip)
    unparseable_memories = len(skipped)
    tombstones = _read_tombstones(root, mirror, skip)
    unparseable_tombstones = len(skipped) - unparseable_memories
    sessions = sorted(iter_session_ids(root))
    episode_files = _read_episodes(root, sessions, mirror, skip)
    if (root / EPISODES_DIR).is_file():
        skip("episode", root / EPISODES_DIR, ValueError("it is not a folder"))
    for kind, path, damage in _sidecar_damage(root):
        skip(kind, path, damage)

    conflicts = [candidate.to_dict() for candidate in load_conflicts(root)]

    imports: list[dict[str, Any]] = []
    for source, entry in sorted(load_watermark_sources(root).items()):
        content_hash = entry.get("content_hash")
        if not isinstance(content_hash, str) or not content_hash:
            continue
        memory_id = entry.get("memory_id")
        imports.append(
            {
                "source": source,
                "content_hash": content_hash,
                "memory_id": memory_id if isinstance(memory_id, str) else None,
            }
        )

    dropped = {
        # 8.x keeps a row for each write it saved or let expire.
        "pending_writes": _count_json_lines(
            root / PENDING_WRITES_FILENAME, but=("consumed_at", "expired_at")
        ),
        "proposals": _count_json_lines(root / PROPOSALS_FILENAME),
    }
    lock_files = 0
    unknown: list[str] = []
    known_sidecars = {
        PENDING_WRITES_FILENAME,
        PROPOSALS_FILENAME,
        PATTERNS_FILENAME,
        QUARANTINE_FILENAME,
        INGEST_WATERMARK_FILENAME,
        CONFLICTS_FILENAME,
    }
    for child in sorted(root.iterdir()):
        name = child.name
        if name.endswith(".lock"):
            lock_files += 1
        elif name in known_sidecars or _is_event_file(name):
            continue
        elif name.startswith(INDEX_FILENAME) or name.startswith(STORE_FILENAME):
            continue
        elif name in (TOMBSTONE_DIR, EPISODES_DIR, CAPTURES_DIR):
            continue
        elif child.is_file() and not child.is_symlink() and name.endswith(".md"):
            continue
        else:
            unknown.append(name)
    tombstone_dir = root / TOMBSTONE_DIR
    if tombstone_dir.is_dir():
        for child in sorted(tombstone_dir.iterdir()):
            if child.name.endswith(".lock"):
                lock_files += 1
            elif not (child.is_file() and child.suffix == ".md"):
                unknown.append(f"{TOMBSTONE_DIR}/{child.name}")
    left = {
        "quarantine": len(load_quarantine(root)),
        "episode_patterns": _count_json_lines(root / PATTERNS_FILENAME),
        "captures": _count_entries(root / CAPTURES_DIR),
        "index": 1 if (root / INDEX_FILENAME).is_file() else 0,
        "lock_files": lock_files,
    }
    return Inventory(
        root=root,
        memories=memories,
        unparseable_memories=unparseable_memories,
        tombstones=tombstones,
        unparseable_tombstones=unparseable_tombstones,
        episode_files=episode_files,
        episode_sessions=len(sessions),
        conflicts=conflicts,
        imports=imports,
        dropped=dropped,
        left=left,
        unknown=unknown,
        skipped=skipped,
    )


# ---------------------------------------------------------------------------
# The report
# ---------------------------------------------------------------------------


@dataclass
class MigrationReport:
    source: str
    store: str | None
    dry_run: bool
    memories: dict[str, int] = field(default_factory=dict)
    tombstones: dict[str, int] = field(default_factory=dict)
    episodes: dict[str, int] = field(default_factory=dict)
    events: dict[str, int] = field(default_factory=dict)
    event_kinds: dict[str, int] = field(default_factory=dict)
    conflicts: dict[str, int] = field(default_factory=dict)
    imports: dict[str, int] = field(default_factory=dict)
    dropped: dict[str, int] = field(default_factory=dict)
    left: dict[str, int] = field(default_factory=dict)
    unknown: list[str] = field(default_factory=list)
    seconds: float = 0.0
    log_rows: int | None = None
    size_bytes: int | None = None
    #: config.toml's lines the caller retired beside the import
    #: (`config_upgrade`); None when it had none to retire.
    config: ConfigUpgrade | None = None
    #: The 8.x records left out, the ones 8.x held in two files, and the ones
    #: 8.x changed after an earlier run imported them.
    skipped: list[Skipped] = field(default_factory=list)
    settled: list[Settled] = field(default_factory=list)
    changed: list[Changed] = field(default_factory=list)
    #: The new ones 8.x wrote to replace a memory corrected here since.
    beside: list[Beside] = field(default_factory=list)
    #: The folders no longer there whose memories nothing leads to a
    #: repository somewhere else (`migrate_v8_moved`).
    unfollowed: list[Unfollowed] = field(default_factory=list)
    #: How many of the memories brought in are scoped `EVERYWHERE` and belong
    #: to the repository they were written in, as in 8.x.
    scoped_global: int = 0
    #: The settings of config.toml, as ``[section] key``, that somebody chose
    #: a value for which 9.0 no longer uses (`config_upgrade.unused`).
    unused: list[str] = field(default_factory=list)
    #: Whether the store lies in a git repository that would take it up.
    in_git: bool = False
    #: How many of the memories brought in 8.x verified against files without
    #: the commit they were checked at. A search asks for one more check of
    #: each: what came into the repository since cannot be counted
    #: (`verify_basis.date_count_uncertainty`).
    recheck: int = 0
    #: How many of those were written in a folder that is no repository now.
    #: Version 9 checks a memory in the checkout it was written in, and a check
    #: made in another one records no commit, so none settles these.
    recheck_moved: int = 0
    #: Whether the 8.x files changed while the run read them: a version 8
    #: session is open.
    in_use: bool = False

    def to_dict(self) -> dict[str, Any]:
        return {
            "source": self.source,
            "store": self.store,
            "dry_run": self.dry_run,
            "memories": dict(self.memories),
            "tombstones": dict(self.tombstones),
            "episodes": dict(self.episodes),
            "events": dict(self.events),
            "event_kinds": dict(self.event_kinds),
            "conflicts": dict(self.conflicts),
            "imports": dict(self.imports),
            "dropped": dict(self.dropped),
            "left": dict(self.left),
            "unknown": list(self.unknown),
            "seconds": round(self.seconds, 3),
            "log_rows": self.log_rows,
            "size_bytes": self.size_bytes,
            "config": None if self.config is None else self.config.to_dict(),
            "skipped": [item.to_dict() for item in self.skipped],
            "settled": [item.to_dict() for item in self.settled],
            "changed": [item.to_dict() for item in self.changed],
            "beside": [item.to_dict() for item in self.beside],
            "unfollowed": [item.to_dict() for item in self.unfollowed],
            "scoped_global": self.scoped_global,
            "unused_settings": list(self.unused),
            "in_git": self.in_git,
            "recheck": self.recheck,
            "recheck_moved": self.recheck_moved,
            "in_use": self.in_use,
        }

    def tallies(self) -> list[dict[str, int]]:
        """The counts of each kind of row a run brings in."""
        return [
            self.memories,
            self.tombstones,
            self.episodes,
            self.events,
            self.conflicts,
            self.imports,
        ]

    def _notes(self) -> list[str]:
        """The records the report names one by one, under what happened to
        them, and what the reader can do about it."""
        lines: list[str] = []

        def listed(head: str, items: Sequence[str]) -> None:
            if not items:
                return
            lines.append(head)
            lines.extend(f"    {printable(item)}" for item in items[:_NAMED])
            if len(items) > _NAMED:
                lines.append(
                    f"    and {len(items) - _NAMED} more (--json lists every one)"
                )

        left_out = "would not be imported" if self.dry_run else "not imported"
        listed(
            f"  skipped     {len(self.skipped)} {left_out}; the files stay where "
            "they are:",
            [f"{item.kind} {item.file}: {item.why}" for item in self.skipped],
        )
        listed(
            f"  settled     {len(self.settled)} held in two files by 8.x:",
            [
                f"{item.id}: {item.why} ({item.kept}, not {item.file})"
                for item in self.settled
            ],
        )
        told = [item for item in self.changed if item.change != CHECKED]
        # What a filled-in origin says of a memory is the least of these, and
        # `migrate origin` fills in many at once.
        told.sort(key=Changed.only_origin)
        listed(
            f"  changed     {len(told)} changed in 8.x after they were imported; "
            "this store keeps its own copy and was not changed:",
            [
                ("" if item.kind == MEMORY else f"{item.kind} ")
                + f"{item.id} {item.change}"
                + (f" ({', '.join(item.fields)})" if item.change == "edited" else "")
                + (", and changed here too" if item.changed_here else "")
                + (f": {item.file}" if item.change != GONE else f": was {item.file}")
                for item in told
            ],
        )
        listed(
            f"  both kept   {len(self.beside)} written in 8.x to replace a memory that "
            "was corrected here since; each is marked as contradicting the one here, "
            "so say which holds and remove the other:",
            [f"{item.id} and {item.other}: {item.file}" for item in self.beside],
        )
        if len(self.changed) > len(told):
            lines.append(
                f"  checked     {len(self.changed) - len(told)} only verified or "
                "confirmed again in 8.x after they were imported"
            )
        listed(
            f"  no folder   {len(self.unfollowed)} where 8.x wrote memories, with no "
            "repository known to be theirs now, so a session can miss them:",
            [item.line() for item in self.unfollowed],
        )
        if self.unfollowed:
            lines.append(f"    {way_back(self.unfollowed)}")
        if notes := self.episodes.get("imported", 0):
            lines.append(
                f"  journal     {notes} episode{'' if notes == 1 else 's'} kept, but no "
                "session is shown one and no search finds one now: `bettermemory "
                "episodes list` prints them, so have what is still open saved as a "
                "memory"
            )
        if self.scoped_global:
            lines.append(
                f"  global      {self.scoped_global} scoped `{EVERYWHERE}`: a search in "
                "another repository does not show them, as in 8.x; `bettermemory "
                "memory move ID --project global` makes one found from everywhere"
            )
        if self.recheck:
            lines.append(
                f"  recheck     {self.recheck} verified against files by 8.x, which "
                "did not keep the commit; each reads as needing a check until it is "
                "verified once more, unless git never kept the file"
            )
        if self.recheck_moved:
            lines.append(
                f"    {self.recheck_moved} of them from a folder that is no repository "
                "now: a check made in another folder does not settle it, so these go "
                "on asking"
            )
        return lines

    def render_text(self) -> str:
        verb = "would import" if self.dry_run else "imported"
        lines = [
            f"{'Dry run of the' if self.dry_run else 'The'} migration of {self.source}"
            + ("" if self.store is None else f" into {self.store}")
        ]

        def row(label: str, counts: dict[str, int], *extra: str) -> str:
            parts = [
                f"{counts.get('found', 0)} found",
                f"{counts.get('imported', 0)} {verb}",
                f"{counts.get('present', 0)} already present",
                *extra,
            ]
            return f"  {label:<11} {', '.join(parts)}"

        lines.append(
            row(
                "memories",
                self.memories,
                f"{self.memories.get('unparseable', 0)} unparseable",
            )
        )
        lines.append(
            row(
                "tombstones",
                self.tombstones,
                f"{self.tombstones.get('unparseable', 0)} unparseable",
                f"{self.tombstones.get('legacy_names', 0)} with the pre-2.6.4 name",
            )
        )
        lines.append(
            row(
                "episodes",
                self.episodes,
                f"{self.episodes.get('sessions', 0)} sessions",
            )
        )
        lines.append(
            row(
                "events",
                self.events,
                f"{self.events.get('redacted', 0)} with query text redacted",
                f"{self.events.get('unstamped', 0)} without a timestamp",
                f"{self.events.get('malformed', 0)} malformed",
            )
        )
        lines.append(row("conflicts", self.conflicts))
        lines.append(row("imports", self.imports))
        lines.append(
            "  dropped     "
            + ", ".join(f"{n} {k.replace('_', ' ')}" for k, n in self.dropped.items())
        )
        lines.append(
            "  left        "
            + ", ".join(f"{n} {k.replace('_', ' ')}" for k, n in self.left.items())
        )
        if self.unknown:
            lines.append("  unknown     " + printable(", ".join(self.unknown)))
        if self.config is not None:
            lines.append("  config      " + self.config.render_text())
        if self.unused:
            n = len(self.unused)
            lines.append(
                f"  settings    {n} you set to a value of your own {'is' if n == 1 else 'are'} "
                "no longer used, and `bettermemory config check` says why: "
                + printable(", ".join(self.unused))
            )
        lines.extend(self._notes())
        if self.in_git:
            lines.append(
                "The store is in a git repository. Version 9 shares nothing through git, and "
                f"{STORE_FILENAME} holds every memory whole, removed ones too: put "
                f"`{STORE_FILENAME}*` in `.gitignore` before you push it again."
            )
        if self.in_use:
            lines.append(
                "The 8.x files changed while this ran: a version 8 session is open. "
                "Close it, then run this again."
            )
        if self.dry_run:
            lines.append("Nothing was written (dry run).")
        else:
            lines.append(
                f"{self.log_rows} log rows appended; the store is "
                f"{self.size_bytes} bytes; {self.seconds:.2f} s."
            )
            if not self.in_use:
                lines.append(
                    "Restart every session that still runs version 8: what it writes "
                    "from now on stays in the 8.x files. If one was open, run this "
                    "again to see what it changed."
                )
        return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------
# The migration
# ---------------------------------------------------------------------------


def _deleted(conn: sqlite3.Connection, kind: str) -> set[str]:
    """The ids the log's rows of `kind` took out of the store."""
    out: set[str] = set()
    for (text,) in conn.execute("SELECT payload FROM log WHERE kind = ?", (kind,)):
        with contextlib.suppress(ValueError, KeyError, TypeError):
            out.add(str(json.loads(text)["id"]))
    return out


def _linked(memory: Memory, forgotten: Collection[str]) -> Memory:
    """`memory` less its links to records this store was told to forget: the
    note of one can hold the forgotten words, and a forget takes such links
    out of the store."""
    if not any(link.target_id in forgotten for link in memory.links):
        return memory
    links = [link for link in memory.links if link.target_id not in forgotten]
    return memory.model_copy(update={"links": links})


def _storable(name: str, otherwise: str) -> str:
    """The name to keep a file's record under: its own, unless it is not
    Unicode text, which no store can hold and which says nothing of the
    record."""
    try:
        name.encode()
    except UnicodeEncodeError:
        return otherwise
    return name


@dataclass
class _Present:
    """What the target store already holds, by key."""

    records: set[str] = field(default_factory=set)
    #: The 8.x directories whose import has committed into the store.
    migrated: frozenset[str] = frozenset()
    # The journal entries and conflicts, with the ones this store let go of:
    # what grew old or was settled here does not come back from 8.x's copy.
    episodes: set[str] = field(default_factory=set)
    conflicts: set[str] = field(default_factory=set)
    imports: set[str] = field(default_factory=set)
    events: set[tuple[str, str | None, str, str]] = field(default_factory=set)
    # The records the store was told to forget (`Store.forget`), and the ones
    # an earlier candidate pruned, which erased nothing (`leftover_ids`). The
    # 8.x directory still holds them, so they count as present: running the
    # migration again must not bring one back.
    forgotten: frozenset[str] = frozenset()
    #: The ones among them whose words the log no longer holds.
    erased: frozenset[str] = frozenset()
    #: Where the rows stand that a forget took words out of, by ts, session
    #: and kind (`store_forget.erased_places`). Some name no memory: the start
    #: of the prompt that stated one.
    replaced: frozenset[tuple[str, str | None, str]] = frozenset()

    @classmethod
    def read(cls, store: Store | None) -> _Present:
        if store is None:
            return cls()
        conn = store.conn
        records = {str(r["id"]) for r in conn.execute("SELECT id FROM memories")}
        records |= {str(r["id"]) for r in conn.execute("SELECT id FROM tombstones")}
        erased = frozenset(forgotten_ids(conn))
        forgotten = erased | set(leftover_ids(conn))
        episodes = {str(r["id"]) for r in conn.execute("SELECT id FROM episodes")}
        conflicts = {str(c["id"]) for c in store.list_conflicts()}
        return cls(
            records=records | forgotten,
            migrated=imported_directories(conn),
            episodes=episodes | _deleted(conn, "episode_delete"),
            conflicts=conflicts | _deleted(conn, "conflict_delete"),
            imports={i["source"] for i in store.list_imports()},
            events=store.imported_event_keys(IMPORTED_FROM_V8),
            forgotten=forgotten,
            erased=erased,
            replaced=frozenset(erased_places(conn)),
        )

    def names_erased(self, payload: str) -> bool:
        """Does an event's payload name an erased record? Its row here
        no longer holds what the 8.x log does, so its key does not match."""
        return any(memory_id in payload for memory_id in self.erased)


def _has_query_text(event: dict[str, Any]) -> bool:
    return any(isinstance(event.get(name), str) for name in _REDACTED_FIELDS)


def _scan_new_events(
    inv: Inventory, stamp: str, present: _Present, unread: Unread
) -> tuple[list[dict[str, Any]], Counter[str], dict[str, int]]:
    """Read every v8 event and keep those the store lacks; returns them, the
    count of each kind read, and the events tally. `unread` is told what of
    the files could not be read.

    A line without its time is given the time of the run that read it, so it
    is known by what else it says: as one of the store's that no line with a
    time accounts for."""
    kinds: Counter[str] = Counter()
    new_events: list[dict[str, Any]] = []
    untimed: list[tuple[tuple[str | None, str, str], dict[str, Any]]] = []
    timed: set[tuple[str, str | None, str, str]] = set()
    cleared: set[tuple[str, str | None, str]] = set()
    found = present_events = malformed = 0
    for event in iter_all_events(inv.root, unread):
        found += 1
        kinds[str(event.get("kind"))] += 1
        try:
            ts, session_id, kind, payload = event_import_payload(
                event, imported_from=IMPORTED_FROM_V8
            )
        except ValueError:
            malformed += 1
            continue
        said = (session_id, kind, canonical_payload(payload))
        if ts is None:
            untimed.append((said, {**event, "ts": stamp}))
            continue
        key = (ts, *said)
        if key in present.events:
            timed.add(key)
            present_events += 1
        elif key[:3] in present.replaced:
            cleared.add(key[:3])
            present_events += 1
        elif present.names_erased(said[2]):
            present_events += 1
        else:
            new_events.append(event)
    if untimed:
        held = {key[1:] for key in present.events - timed}
        # What a forget cleared cannot be told from another line of its
        # session and kind: neither comes in, so no forgotten word does.
        gone = {place[1:] for place in present.replaced - cleared}
        new = [
            e
            for said, e in untimed
            if not (said in held or said[:2] in gone or present.names_erased(said[2]))
        ]
        present_events += len(untimed) - len(new)
        new_events = [*new, *new_events]
    events = {
        "found": found,
        "imported": len(new_events),
        "present": present_events,
        "redacted": sum(map(_has_query_text, new_events)),
        "unstamped": len(untimed),
        "malformed": malformed,
    }
    return new_events, kinds, events


def _imported_at(
    stores: Sequence[Store], memory_id: str | None, present: _Present, otherwise: str
) -> str:
    """When an ingested source came in: its memory's creation where the
    store holds the memory, active or removed (`stores` in turn)."""
    if memory_id is None:
        return otherwise
    for store in stores:
        if store.has_memory(memory_id):
            return store.get_memory(memory_id).created.isoformat()
        if memory_id in present.records:
            with contextlib.suppress(KeyError):
                return store.get_tombstone(memory_id).created.isoformat()
    return otherwise


# ---------------------------------------------------------------------------
# One run: what is new, and writing it
# ---------------------------------------------------------------------------


@dataclass
class _Plan:
    """What a run brings in, read against what the store holds, and the
    report of it so far."""

    inv: Inventory
    present: _Present
    memories: list[tuple[Path, Memory]]
    tombstones: list[TombstoneSource]
    episodes: list[tuple[Path, Episode]]
    conflicts: list[dict[str, Any]]
    imports: list[dict[str, Any]]
    events: list[dict[str, Any]]
    imported_now: str
    #: Every record of the files, each id once, whether or not it is new.
    found_memories: list[tuple[Path, Memory]]
    found_tombstones: list[TombstoneSource]

    def counts(self) -> dict[str, int]:
        return {
            "memories": len(self.memories),
            "tombstones": len(self.tombstones),
            "episodes": len(self.episodes),
            "conflicts": len(self.conflicts),
            "imports": len(self.imports),
            "events": len(self.events),
        }


def _missing(inv: Inventory, store: Store, present: _Present) -> dict[str, str]:
    """The memories active in `store` that `inv` holds in no file, each with
    the file it came from: 8.x removed them and pruned what was left. Asked
    only of a store with no other 8.x directory in it, which could hold them,
    and never of one a file no reader could parse may stand for."""
    if present.migrated != {str(inv.root)} or not (inv.memories or inv.tombstones):
        return {}
    files = {memory.id for _path, memory in inv.memories}
    files |= {source.dead.id for source in inv.tombstones}
    damaged = " ".join(item.file for item in inv.skipped).upper()
    # A name from before 2.6.4 ends in six letters of the id, not in all.
    names = {PurePosixPath(item.file).name for item in inv.skipped}
    return {
        str(r["id"]): str(r["filename"])
        for r in store.conn.execute(
            "SELECT id, filename FROM memories WHERE provenance = ? ORDER BY rowid",
            (IMPORTED,),
        )
        if r["id"] not in files
        and str(r["id"]).upper() not in damaged
        and str(r["filename"]) not in names
    }


def _changed(
    inv: Inventory,
    store: Store | None,
    present: _Present,
    memories: Sequence[tuple[Path, Memory]],
    tombstones: Sequence[TombstoneSource],
) -> list[Changed]:
    """The records in both the store and the 8.x files that 8.x changed after
    their import (`migrate_v8_compare`), the ones it no longer holds, and the
    conflicts it answered."""
    if store is None:
        return []
    theirs = {
        memory.id: (path, active_version(memory))
        for path, memory in memories
        if memory.id in present.records and memory.id not in present.forgotten
    }
    theirs.update(
        {
            source.dead.id: (
                source.path,
                removed_version(
                    source.dead,
                    source.links,
                    source.corroborations,
                    source.last_corroborated,
                ),
            )
            for source in tombstones
            if source.dead.id in present.records
            and source.dead.id not in present.forgotten
        }
    )
    missing = _missing(inv, store, present)
    held = Held.read(store, [*theirs, *missing], present.forgotten)
    found = (
        held.difference(record, inv.spelled(path), version)
        for record, (path, version) in theirs.items()
    )
    return [
        *(item for item in found if item is not None),
        *(held.gone(record, file) for record, file in missing.items()),
        *answered(store, inv.conflicts, CONFLICTS_FILENAME),
    ]


def _unfollowed(
    plan: _Plan, store: Store | None, left_out: Collection[str]
) -> list[Unfollowed]:
    """The folders whose memories nothing leads to where their repository is
    now (`migrate_v8_moved`): what the store says of the records it has given
    a project, and what the files say of the ones it has not. Of those, a
    memory `left_out` of the store, removed here or forgotten counts for
    nothing, and one from a folder the store knows goes where that one's do."""
    present = plan.present
    found: list[Unfollowed] = []
    placed: set[str] = set()
    active: set[str] = set()
    known: frozenset[str] = frozenset()
    open_at: frozenset[str] = frozenset()
    if store is not None:
        rows = store.conn.execute
        placed = {str(r[0]) for r in rows("SELECT record_id FROM homes")}
        active = {str(r[0]) for r in rows("SELECT id FROM memories")}
        known = seen_at(store)
        open_at = addresses(store)
        found = from_store(store, empty=True)
    gone = placed | present.forgotten | set(left_out)
    records = [
        *(
            Written(
                m.id,
                m.origin,
                m.verified_head,
                counts=m.id in active or m.id not in present.records,
            )
            for _path, m in plan.found_memories
        ),
        *(
            Written(t.dead.id, t.dead.origin, t.dead.verified_head)
            for t in plan.found_tombstones
        ),
        *(Written(e.id, e.origin) for e in plan.inv.episodes),
    ]
    fresh = {
        item.folder: item.memories
        for item in from_records((r for r in records if r.id not in gone), open_at)
    }
    counted = [
        replace(item, memories=item.memories + fresh.pop(norm(item.folder), 0))
        for item in found
    ]
    return [
        *(item for item in counted if item.memories),
        *(Unfollowed(at, n) for at, n in fresh.items() if at not in known),
    ]


def _doubted(memory: Memory, root: str, gone: bool) -> bool:
    """Whether a search doubts 8.x's check of `memory`, written in the
    repository at `root`: it kept no commit, and the memory says something of
    a file there, one it attests, declares a claim about or cites. A cited
    one counts where it is there to be read. Of a folder that is `gone` any
    file does, for no check of it is read there."""
    if memory.last_verified_at is None or memory.verified_head is not None:
        return False
    if load_claims(memory.claims):
        return True
    attested = commit_drift_anchor_paths("", memory.verified_paths)
    cited = set(commit_drift_anchor_paths(memory.body)) - set(attested)
    if gone:
        return bool(attested or cited)

    def within(path: str) -> str | None:
        # A path spelled through a link names what the link leads to.
        at = os.path.realpath(os.path.join(root, os.path.expanduser(path)))
        return at if at.startswith(top.rstrip(os.sep) + os.sep) else None

    top = os.path.realpath(root)
    return any(within(path) for path in attested) or any(
        (at := within(path)) is not None and os.path.lexists(at) for path in cited
    )


def _rechecked(memories: Iterable[Memory]) -> tuple[int, int]:
    """How many of `memories` 8.x checked against a repository's files without
    keeping the commit, and how many of those were written in a folder that is
    no repository now."""
    gone: dict[str, bool] = {}
    found = moved = 0
    for memory in memories:
        root = None if memory.origin is None else memory.origin.worktree_root
        if not root:
            continue
        root = norm(root)
        if root not in gone:
            gone[root] = no_repository(root)
        if _doubted(memory, root, gone[root]):
            found += 1
            moved += gone[root]
    return found, moved


def _held_by_one(memory: Memory) -> bool:
    """Whether a memory scoped `EVERYWHERE` goes to the repository it was
    written in all the same: anything 8.x wrote in one."""
    at = memory.origin
    return (
        EVERYWHERE in memory.scopes
        and at is not None
        and (at.worktree_root is not None or at.repo is not None)
    )


def _tell(plan: _Plan, store: Store | None, report: MigrationReport) -> None:
    """Fill in what the report says of the records a run brings in, once it
    is known which of them the store could not hold."""
    left_out = {item.id for item in report.skipped if item.id is not None}
    report.unfollowed = _unfollowed(plan, store, left_out)
    brought = [m for _path, m in plan.memories if m.id not in left_out]
    report.scoped_global = sum(_held_by_one(m) for m in brought)
    report.recheck, report.recheck_moved = _rechecked(brought)


def _plan(
    inv: Inventory, store: Store | None, instant: datetime, report: MigrationReport
) -> _Plan:
    """Read what `store` holds (None for no store yet) and fill `report` with
    what a run would do; returns what is new."""
    present = _Present.read(store)
    memories, tombstones, report.settled = settle(
        inv.memories, inv.tombstones, inv.spelled
    )
    report.skipped = list(inv.skipped)
    report.changed = _changed(inv, store, present, memories, tombstones)
    # Two spellings, each the one its table already uses: the log's `ts`
    # column ends in Z like every other row's, the imports table holds
    # what `datetime.isoformat` gives, like the created it usually copies.
    unread = Unread()
    new_events, kinds, report.events = _scan_new_events(
        inv, isoformat_utc(instant), present, unread
    )
    report.skipped += [
        Skipped("events", inv.spelled(path), None, why) for path, why in unread.said()
    ]
    new = [
        (path, _linked(memory, present.forgotten))
        for path, memory in memories
        if memory.id not in present.records
    ]
    if store is not None:
        new, report.beside = beside_corrections(
            store, new, (m for _path, m in memories), inv.spelled
        )
    plan = _Plan(
        inv=inv,
        present=present,
        memories=new,
        tombstones=[
            replace(t, links=without_links(t.links, present.forgotten))
            for t in tombstones
            if t.dead.id not in present.records
        ],
        episodes=[e for e in inv.episode_files if e[1].id not in present.episodes],
        conflicts=[
            c
            for c in inv.conflicts
            if c["id"] not in present.conflicts
            and not {c["a_id"], c["b_id"]} & present.forgotten
        ],
        imports=[
            i
            for i in inv.imports
            if i["source"] not in present.imports
            and i["memory_id"] not in present.forgotten
        ],
        events=new_events,
        imported_now=instant.isoformat(),
        found_memories=memories,
        found_tombstones=tombstones,
    )
    changed = {
        item.id
        for item in report.changed
        if item.kind == MEMORY and item.change != GONE
    }
    live = sum(1 for _path, m in memories if m.id in changed)
    report.memories = {
        "found": len(inv.memories) + inv.unparseable_memories,
        "imported": len(plan.memories),
        "present": len(memories) - len(plan.memories) - live,
        "unparseable": inv.unparseable_memories,
    }
    report.tombstones = {
        "found": len(inv.tombstones) + inv.unparseable_tombstones,
        "imported": len(plan.tombstones),
        "present": len(tombstones) - len(plan.tombstones) - (len(changed) - live),
        "unparseable": inv.unparseable_tombstones,
        "legacy_names": sum(1 for t in inv.tombstones if t.legacy_name),
    }
    report.episodes = {
        "sessions": inv.episode_sessions,
        "found": len(inv.episode_files),
        "imported": len(plan.episodes),
        "present": len(inv.episode_files) - len(plan.episodes),
    }
    report.event_kinds = dict(sorted(kinds.items()))
    report.conflicts = {
        "found": len(inv.conflicts),
        "imported": len(plan.conflicts),
        "present": len(inv.conflicts)
        - len(plan.conflicts)
        - sum(item.kind == CONFLICT for item in report.changed),
    }
    report.imports = {
        "found": len(inv.imports),
        "imported": len(plan.imports),
        "present": len(inv.imports) - len(plan.imports),
    }
    return plan


def _write(
    store: Store,
    plan: _Plan,
    report: MigrationReport,
    session: str | None,
    beside: Store | None = None,
) -> None:
    """Write `plan` into `store`, inside the caller's transaction, each record
    under a savepoint of its own (`Store._transaction`): one the store cannot
    hold is taken back alone, named in `report` and counted out of what it
    imported. `beside` is the store a dry run's plan was made against, which
    holds the records its throwaway one does not."""
    inv, present = plan.inv, plan.present
    stores = [store] if beside is None else [store, beside]

    def put(
        tally: dict[str, int],
        kind: str,
        file: str,
        record: str,
        write: Callable[..., object],
        *args: Any,
        **kwargs: Any,
    ) -> None:
        try:
            write(*args, session=session, **kwargs)
        except _REFUSALS as exc:
            tally["imported"] -= 1
            report.skipped.append(Skipped(kind, file, record, reason(exc)))

    def put_import(entry: dict[str, Any], *, session: str | None) -> None:
        store.put_import(
            entry["source"],
            content_hash=entry["content_hash"],
            imported_at=_imported_at(
                stores, entry["memory_id"], present, plan.imported_now
            ),
            memory_id=entry["memory_id"],
            session=session,
        )

    store.record_migration(source=str(inv.root), counts=plan.counts(), session=session)
    for path, memory in plan.memories:
        put(
            report.memories,
            "memory",
            inv.spelled(path),
            memory.id,
            store.put_memory,
            memory,
            provenance=IMPORTED,
            filename=_storable(path.name, memory_filename(memory)),
        )
    for source in plan.tombstones:
        put(
            report.tombstones,
            "tombstone",
            inv.spelled(source.path),
            source.dead.id,
            store.put_tombstone,
            source.dead,
            provenance=IMPORTED,
            filename=_storable(
                source.filename,
                build_filename(source.dead.created, source.dead.id.lower()),
            ),
            links=source.links,
            corroborations=source.corroborations,
            last_corroborated=source.last_corroborated,
        )
    for path, episode in plan.episodes:
        file = inv.spelled(path)
        put(report.episodes, "episode", file, episode.id, store.put_episode, episode)
    for conflict in plan.conflicts:
        file, record = CONFLICTS_FILENAME, str(conflict["id"])
        put(report.conflicts, "conflict", file, record, store.put_conflict, conflict)
    for entry in plan.imports:
        file, record = INGEST_WATERMARK_FILENAME, entry["source"]
        put(report.imports, "import", file, record, put_import, entry)
    for event in plan.events:
        try:
            store.import_event(event, imported_from=IMPORTED_FROM_V8)
        except _REFUSALS:
            report.events["imported"] -= 1
            report.events["malformed"] += 1


def _log_length(store: Store) -> int:
    return int(store.conn.execute("SELECT COUNT(*) FROM log").fetchone()[0])


class _NothingNew(Exception):
    """Raised inside a run's transaction that brought nothing in, to leave no
    row of it."""


def _run(
    inv: Inventory,
    store: Store,
    instant: datetime,
    report: MigrationReport,
    session: str | None,
) -> None:
    """Import what is new in `inv` into `store`, in one transaction that
    begins before the store is read, so nothing another run or a session
    writes meanwhile is imported twice or written over. The first run from a
    directory writes its ``migrate_v8`` row even when there is nothing to
    bring in: the row says those files have been read
    (`store_unfinished.never_imported`).

    What a later run finds is told outside the transaction first: with nothing
    new it ends there, for the reading and comparing of a large directory
    would keep every session's writes waiting."""
    before = _log_length(store)
    if str(inv.root) in imported_directories(store.conn):
        plan = _plan(inv, store, instant, report)
        if not any(plan.counts().values()):
            report.log_rows = 0
            _tell(plan, store, report)
            return
    with contextlib.suppress(_NothingNew), store.batch():
        before = _log_length(store)
        plan = _plan(inv, store, instant, report)
        first = store.has_key and str(inv.root) not in plan.present.migrated
        if first or any(plan.counts().values()):
            _write(store, plan, report, session)
        _tell(plan, store, report)
        if not first and not any(tally["imported"] for tally in report.tallies()):
            raise _NothingNew
    report.log_rows = _log_length(store) - before
    store.conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")


def refused(memories: Iterable[Memory]) -> set[str]:
    """The ids of the ones among `memories` no store can hold, by writing
    each into a throwaway one, as a dry run does."""
    out: set[str] = set()
    with _throwaway() as trial, trial.batch():
        for memory in memories:
            try:
                trial.put_memory(memory, provenance=IMPORTED)
            except _REFUSALS:
                out.add(memory.id)
    return out


@contextlib.contextmanager
def _throwaway() -> Iterator[Store]:
    with tempfile.TemporaryDirectory(prefix=scratch_dirs.prefix("dry-run")) as scratch:
        with Store.create(
            Path(scratch) / STORE_FILENAME, keys_dir=Path(scratch) / "keys"
        ) as trial:
            yield trial


def _rehearse(
    inv: Inventory, store: Store | None, instant: datetime, report: MigrationReport
) -> None:
    """A dry run: plan against `store`, then write what is new into a
    throwaway store with keys of its own, so that a record the store cannot
    hold is named now and by the same code."""
    plan = _plan(inv, store, instant, report)
    if not any(plan.counts().values()):
        _tell(plan, store, report)
        return
    with _throwaway() as trial, trial.batch():
        _write(trial, plan, report, None, beside=store)
    _tell(plan, store, report)


_Stamp = dict[str, tuple[int, int]]


def _stamp(root: Path) -> tuple[_Stamp, _Stamp]:
    """The size and write time of every 8.x record file and, apart, of every
    event file, which a version 8 session writes on each call."""
    records: _Stamp = {}
    events: _Stamp = {}

    def add(into: _Stamp, path: Path) -> None:
        try:
            seen = path.lstat()
        except OSError:
            return
        into[str(path)] = (seen.st_size, seen.st_mtime_ns)

    def children(path: Path) -> list[Path]:
        try:
            return list(path.iterdir())
        except OSError:
            return []

    for path in children(root):
        if path.suffix == ".md" or path.name in (
            CONFLICTS_FILENAME,
            INGEST_WATERMARK_FILENAME,
        ):
            add(records, path)
        elif _is_event_file(path.name):
            add(events, path)
    for path in children(root / TOMBSTONE_DIR):
        if path.suffix == ".md":
            add(records, path)
    for folder in children(root / EPISODES_DIR):
        for path in children(folder):
            if path.suffix == ".md":
                add(records, path)
    return records, events


def _import_new_store(
    root: Path,
    store_path: Path,
    keys_dir: Path | str | None,
    instant: datetime,
    session: str | None,
) -> MigrationReport:
    """The import into a store that is not there yet: built in its folder,
    from records that held still while they were read where `_READS` tries
    give that, and named once it is whole."""
    with Staging(store_path, keys_dir) as staging:
        left = _READS
        while True:
            left -= 1
            before = _stamp(root)
            inv = inventory(root)
            report = _new_report(inv, str(store_path), dry_run=False)
            with staging.fresh() as store:
                store_id = store.store_id
                _run(inv, store, instant, report, session)
            after = _stamp(root)
            report.in_use = after != before
            if after[0] == before[0] or not left:
                break
        staging.promote(store_id)
    return report


def _in_git(store_path: Path) -> bool:
    """Whether a git repository around the store would take its files up: 8.x's
    `sync` made the store's folder one."""
    folder = store_path.parent
    if not folder.is_dir():
        return False
    if not any(os.path.lexists(at / ".git") for at in (folder, *folder.parents)):
        return False
    # The write-ahead log holds what was written last.
    names = [STORE_FILENAME, f"{STORE_FILENAME}-wal"]
    done = run_git(["check-ignore", "--", *names], cwd=folder)
    return (
        done is not None
        and done.returncode in (0, 1)
        and len(done.stdout.splitlines()) < len(names)
    )


def _new_report(inv: Inventory, store: str | None, *, dry_run: bool) -> MigrationReport:
    return MigrationReport(
        source=str(inv.root),
        store=store,
        dry_run=dry_run,
        dropped=dict(inv.dropped),
        left=dict(inv.left),
        unknown=list(inv.unknown),
    )


def migrate(
    root: Path | str,
    store_path: Path | str,
    *,
    keys_dir: Path | str | None = None,
    dry_run: bool = False,
    session: str | None = None,
    now: datetime | None = None,
) -> MigrationReport:
    """Migrate the v8 directory at ``root`` into the store at
    ``store_path`` (created when absent, opened when present). With
    ``dry_run`` nothing is created or written there and the report says what
    a run would import. ``now`` stamps rows that carry no time of their
    own (an import whose memory is not in the store, an event without a
    ``ts``).

    A new store has the name only once the import has committed
    (`migrate_v8_staging`); a half-made one an earlier build left there
    counts as none. An existing store takes the import in one transaction."""
    started = time.perf_counter()
    root = Path(root).expanduser().resolve()
    if not root.is_dir():
        raise FileNotFoundError(f"no v8 store directory at {root}")
    store_path = store_file_path(store_path)
    instant = now or datetime.now(timezone.utc)
    folder = store_path.parent
    while not os.path.lexists(folder) and folder != folder.parent:
        folder = folder.parent
    if not folder.is_dir():
        raise NotADirectoryError(
            f"{folder} is no folder, and a store goes in one: {store_path}"
        )
    there = store_path.is_file() and not half_made(store_path)
    if not there and not dry_run:
        report = _import_new_store(root, store_path, keys_dir, instant, session)
    else:
        # The migration writes from the owner's process, so a store whose key
        # moved is rekeyed here as `open_or_create` would; a dry run is not.
        store = (
            Store.open(store_path, keys_dir=keys_dir, allow_rekey=not dry_run)
            if there
            else None
        )
        try:
            before = _stamp(root)
            inv = inventory(root)
            report = _new_report(
                inv, None if store is None else str(store_path), dry_run=dry_run
            )
            if dry_run or store is None:
                _rehearse(inv, store, instant, report)
            else:
                _run(inv, store, instant, report, session)
                clear_left(store_path, keys_dir)
            report.in_use = _stamp(root) != before
        finally:
            if store is not None:
                store.close()
    report.in_git = _in_git(store_path)
    if not dry_run:
        report.size_bytes = int(store_path.stat().st_size)
    report.seconds = time.perf_counter() - started
    return report


def placed(store: Store, report: MigrationReport) -> None:
    """Say of the folders in `report` what the store knows, once its records
    have their projects."""
    report.unfollowed = from_store(store)


__all__ = [
    "CAPTURES_DIR",
    "Inventory",
    "MigrationReport",
    "Skipped",
    "TombstoneSource",
    "inventory",
    "migrate",
    "placed",
]
