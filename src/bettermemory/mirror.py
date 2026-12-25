"""The export mirror: the v8 file format, written from the bettermemory 9
store.

The store (``bettermemory.store``) is canonical; markdown is the
export and import format. ``write_mirror`` lays a store out as a v8
directory, the greppable and git-able mirror the plan promised: each
active memory at its v8 filename, each tombstone under ``.tombstones/``,
each episode under ``episodes/<session_id>/``. The renderers produce the
bytes the v8 writers produced (``Store._write_path``, ``Store.tombstone``,
``EpisodeStore._write_path``), from the names and frontmatter shapes
frozen in ``bettermemory.mirror_format``, which is what makes a migrated
store's mirror byte-identical to the directory it came from; the tests
pin each renderer against the golden fixture those writers produced at
8.0.0 (``tests/fixtures/v8``). The mirror is a 9.x export and imports
nothing from ``v8`` or ``migrate_v8``, the 8.x import that a later
release deletes (``tests/test_v8_import_graph.py``).

A mirror is derived, so the target has rules. It must be absent, empty,
or a directory this module made before, which it marks with
``.mirror.json``; anything else is refused, and so a v8 store directory
can never be written over. The marker lists the ``.md`` files a run left
with their hashes, so a mirror something else has written in since (a
version 8 store kept there, a hand edit) is refused as well, with nothing
changed. Inside a mirror, a file whose bytes already match is left alone,
a changed or new one is written atomically at owner-only mode, and a
``.md`` in the three places above that the run did not write is removed,
so the tree always says what the store says.
"""

from __future__ import annotations

import hashlib
import json
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timezone
from functools import partial
from pathlib import Path
from typing import Any

from . import _frontmatter as frontmatter
from ._fsutil import atomic_write_bytes, ensure_owner_only_dir
from .mirror_format import (
    EPISODES_DIR,
    TOMBSTONE_DIR,
    episode_metadata,
    memory_filename,
    memory_metadata,
    mirror_body,
    tombstone_filename,
)
from .models import Episode, Memory, MemoryLink, TombstonedMemory
from .store import STORE_FILENAME, Store
from .time_utils import isoformat_utc

MIRROR_MARKER = ".mirror.json"
_MARKER_VERSION = 1

# What bettermemory 8 leaves in a directory it uses as its store: the index
# its `reindex` and first search build, and its event log.
_V8_STORE_FILES = (".index.sqlite", ".events.jsonl")
# How many files or records a line names before it only counts them.
_NAMED_FILES = 5
# How much a free text keeps when a record's frontmatter passes the format's
# cap: version 8 cut the reason for a removal too.
_CUT_TEXT = 800


class MirrorRefused(ValueError):
    """The target is not a directory this module may write into."""


# ---------------------------------------------------------------------------
# Renderers: the bytes the v8 writers wrote
# ---------------------------------------------------------------------------


def _dump(body: str, metadata: dict[str, object]) -> bytes:
    post = frontmatter.Post(body.strip() + "\n")
    post.metadata = metadata
    # The read cap, not the write cap: a record already admitted by v8 is
    # re-rendered as it is, headroom or none.
    return frontmatter.dumps(post, max_file_bytes=frontmatter._MAX_FILE_BYTES).encode(
        "utf-8"
    )


def _cut(text: str) -> str:
    return text if len(text) <= _CUT_TEXT else text[: _CUT_TEXT - 1] + "…"


def _cut_note(link: MemoryLink) -> MemoryLink:
    if link.note is None:
        return link
    return link.model_copy(update={"note": _cut(link.note)})


def render_memory(memory: Memory, *, cut: bool = False) -> bytes:
    """The active record's file, as ``Store._write_path`` wrote it; with
    `cut`, its links' notes no longer than `_CUT_TEXT`."""
    if cut:
        links = [_cut_note(link) for link in memory.links]
        memory = memory.model_copy(update={"links": links})
    return _dump(mirror_body(memory.category, memory.body), memory_metadata(memory))


def render_tombstone(
    dead: TombstonedMemory,
    *,
    links: Sequence[MemoryLink | Mapping[str, Any]] = (),
    corroborations: int = 0,
    last_corroborated: datetime | None = None,
    cut: bool = False,
) -> bytes:
    """The tombstone's file, as ``Store.tombstone`` wrote it: the active
    record's frontmatter with the removal keys appended; with `cut`, the
    reason and the links' notes no longer than `_CUT_TEXT`."""
    kept = [MemoryLink.model_validate(link) for link in links]
    as_memory = Memory(
        **{
            name: getattr(dead, name)
            for name in Memory.model_fields
            if name not in ("links", "corroborations", "last_corroborated")
        },
        links=[_cut_note(link) for link in kept] if cut else kept,
        corroborations=corroborations,
        last_corroborated=last_corroborated,
    )
    metadata = memory_metadata(as_memory)
    metadata["removed"] = dead.removed
    reason = dead.removed_reason
    metadata["removed_reason"] = _cut(reason) if cut else reason
    if dead.removed_session is not None:
        metadata["removed_session"] = dead.removed_session
    return _dump(mirror_body(dead.category, dead.body), metadata)


def render_episode(episode: Episode) -> bytes:
    """The episode's file, as ``EpisodeStore._write_path`` wrote it: the
    optional keys only when set, so a plain episode keeps the shape it
    had before those keys existed."""
    return _dump(episode.body, episode_metadata(episode))


# ---------------------------------------------------------------------------
# The mirror
# ---------------------------------------------------------------------------


@dataclass
class MirrorReport:
    target: str
    active: int = 0
    tombstones: int = 0
    episodes: int = 0
    written: int = 0
    unchanged: int = 0
    removed: int = 0
    #: The records whose removal reason or link notes were cut to fit, and the
    #: ones that did not fit even so and are not in the mirror.
    cut: list[str] = field(default_factory=list)
    left_out: list[str] = field(default_factory=list)
    seconds: float = 0.0
    files: list[str] = field(default_factory=list, repr=False)

    def to_dict(self) -> dict[str, Any]:
        return {
            "target": self.target,
            "active": self.active,
            "tombstones": self.tombstones,
            "episodes": self.episodes,
            "written": self.written,
            "unchanged": self.unchanged,
            "removed": self.removed,
            "cut": list(self.cut),
            "left_out": list(self.left_out),
            "seconds": round(self.seconds, 3),
        }

    def render_text(self) -> str:
        text = (
            f"Mirrored {self.active} active memories, {self.tombstones} tombstones "
            f"and {self.episodes} episodes to {self.target}: {self.written} written, "
            f"{self.unchanged} unchanged, {self.removed} removed "
            f"({self.seconds:.2f} s).\n"
        )
        if self.cut:
            text += (
                f"{len(self.cut)} with the reason for the removal or a link's note cut "
                f"to {_CUT_TEXT} characters, too long for the format whole: "
                f"{_named(self.cut)}.\n"
            )
        if self.left_out:
            text += (
                f"{len(self.left_out)} not in the mirror, too large for the format: "
                f"{_named(self.left_out)}. The store holds them whole.\n"
            )
        return text


def _named(names: Sequence[str]) -> str:
    more = len(names) - _NAMED_FILES
    return ", ".join(names[:_NAMED_FILES]) + (f" and {more} more" * (more > 0))


def _read_marker(target: Path) -> dict[str, Any] | None:
    try:
        raw = json.loads((target / MIRROR_MARKER).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return raw if isinstance(raw, dict) else None


def mirrored_store(directory: Path) -> str | None:
    """The id of the store `directory` is a mirror of, or None."""
    marker = _read_marker(directory)
    return None if marker is None else str(marker.get("store_id"))


def _check_target(store: Store, target: Path) -> dict[str, Any]:
    """Refuse a target the module docstring rules out; returns the marker of
    a mirror made before, or an empty one."""
    store_dir = store.path.resolve().parent
    if target == store_dir or (target / STORE_FILENAME).exists():
        raise MirrorRefused(
            f"{target} holds the store itself; a mirror lives elsewhere"
        )
    if not target.exists():
        return {}
    if not target.is_dir():
        raise MirrorRefused(f"{target} is not a directory")
    if not any(target.iterdir()):
        return {}
    marker = _read_marker(target)
    if marker is None:
        raise MirrorRefused(
            f"{target} is not empty and was not written by `bettermemory export "
            f"--mirror` (no {MIRROR_MARKER}); pick an empty directory"
        )
    if marker.get("store_id") != store.store_id:
        raise MirrorRefused(
            f"{target} is the mirror of another store ({marker.get('store_id')!r})"
        )
    return marker


def _digest(data: bytes) -> str:
    """A file's hash in the marker. Line endings don't count: a mirror kept
    in git comes back with others on a Windows checkout."""
    return hashlib.sha256(data.replace(b"\r\n", b"\n")).hexdigest()


def _mirrored_files(target: Path) -> Iterator[Path]:
    """The ``.md`` files in the three places a mirror writes."""
    episodes = target / EPISODES_DIR
    sessions = (
        [d for d in sorted(episodes.iterdir()) if d.is_dir() and not d.is_symlink()]
        if episodes.is_dir()
        else []
    )
    for directory in (target, target / TOMBSTONE_DIR, *sessions):
        if directory.is_dir():
            for entry in sorted(directory.iterdir()):
                if entry.suffix == ".md" and entry.is_file() and not entry.is_symlink():
                    yield entry


def _known_hashes(marker: Mapping[str, Any]) -> dict[str, list[str]] | None:
    """The marker's files, each with the hashes a run may have left it
    with, or None for a marker written before it listed them."""
    files = marker.get("files")
    if not isinstance(files, dict):
        return None
    return {str(k): [str(h) for h in v] for k, v in files.items() if type(v) is list}


def _check_untouched(
    target: Path, marker: Mapping[str, Any], planned: Mapping[Path, bytes]
) -> dict[str, list[str]]:
    """Refuse a mirror that holds what this module did not write; returns
    the hashes its files may have. A marker from before the list says
    nothing about them, so there they are taken as they are.

    ``docs/upgrading.md`` has a person going back to version 8 make a mirror
    that version's store. A run into it would undo version 8's edits and
    remove the memories it saved, and no copy of either is kept.
    """
    used = [name for name in _V8_STORE_FILES if (target / name).exists()]
    if used:
        raise MirrorRefused(
            f"{target} is in use as a version 8 store ({used[0]}); writing the "
            "mirror there would remove what version 8 saved in it. Pick a new "
            "directory"
        )
    listed = _known_hashes(marker)
    known = listed or {}
    changed = []
    for path in _mirrored_files(target):
        name = path.relative_to(target).as_posix()
        try:
            data = path.read_bytes()
        except OSError as exc:
            raise MirrorRefused(
                f"{path} cannot be read ({exc.strerror}), so whether something "
                "else wrote in it cannot be told; nothing changed"
            ) from None
        if listed is None:
            known[name] = [_digest(data)]
        elif _digest(data) not in known.get(name, ()) and planned.get(path) != data:
            changed.append(name)
    if changed:
        raise MirrorRefused(
            f"{target} holds files that were added or changed since this command "
            f"wrote it: {_named(changed)}. The mirror would remove or overwrite "
            "them. Move them away, or pick a new directory"
        )
    return known


def _write_marker(
    target: Path,
    store: Store,
    counts: Mapping[str, int],
    files: Mapping[str, Sequence[str]],
) -> None:
    payload = {
        "bettermemory_mirror": _MARKER_VERSION,
        "store_id": store.store_id,
        "store": str(store.path),
        "written_at": isoformat_utc(datetime.now(timezone.utc)),
        "counts": dict(counts),
        "files": {name: list(hashes) for name, hashes in files.items()},
    }
    atomic_write_bytes(
        target / MIRROR_MARKER,
        (json.dumps(payload, indent=2, sort_keys=True) + "\n").encode("utf-8"),
        mode_before_rename=0o600,
    )


def _sweep(directory: Path, keep: set[Path]) -> int:
    """Remove the ``.md`` files in ``directory`` the run did not write."""
    if not directory.is_dir():
        return 0
    removed = 0
    for entry in directory.iterdir():
        if entry.is_symlink() or not entry.is_file() or entry.suffix != ".md":
            continue
        if entry in keep:
            continue
        entry.unlink()
        removed += 1
    return removed


def write_mirror(store: Store, target: Path | str) -> MirrorReport:
    """Write the store as a v8 directory under ``target``; see the module
    docstring for the target's rules and what a run leaves behind."""
    started = time.perf_counter()
    target = Path(target).expanduser().resolve()
    marker = _check_target(store, target)
    report = MirrorReport(target=str(target))
    # The whole tree is rendered before the first write, so a refusal below
    # has changed nothing.
    planned: dict[Path, bytes] = {}

    def plan(path: Path, record: str, render: Callable[..., bytes]) -> int:
        """Render a record, its longest texts cut where the format's cap asks
        for it. One that can't be rendered is named and left out: it must not
        keep the mirror as it was, with what the store forgot since in it."""
        try:
            planned[path] = render()
        except ValueError:
            try:
                planned[path] = render(cut=True)
            except ValueError:
                report.left_out.append(record)
                return 0
            report.cut.append(record)
        return 1

    names: set[str] = set()
    for row in store.iter_memory_rows():
        name = row.filename or memory_filename(row.memory)
        if name.casefold() in names:
            # Two 8.x directories can hold one name for two memories, from
            # before the name held the id. Case tells no files apart on macOS
            # and Windows.
            name = memory_filename(row.memory)
        names.add(name.casefold())
        render = partial(render_memory, row.memory)
        report.active += plan(target / name, row.memory.id, render)
    for dead in store.iter_tombstone_rows():
        active_name = dead.filename or memory_filename(
            Memory(
                **{
                    name: getattr(dead.tombstone, name)
                    for name in Memory.model_fields
                    if name not in ("links", "corroborations", "last_corroborated")
                }
            )
        )
        name = tombstone_filename(active_name, dead.tombstone.id)
        render = partial(
            render_tombstone,
            dead.tombstone,
            links=dead.links,
            corroborations=dead.corroborations,
            last_corroborated=dead.last_corroborated,
        )
        path = target / TOMBSTONE_DIR / name
        report.tombstones += plan(path, dead.tombstone.id, render)
    for episode in store.iter_episodes():
        path = target / EPISODES_DIR / episode.session_id / f"{episode.id}.md"
        try:
            planned[path] = render_episode(episode)
        except ValueError:
            report.left_out.append(episode.id)
            continue
        report.episodes += 1

    known = _check_untouched(target, marker, planned)

    ensure_owner_only_dir(target, parents=True)
    hashes = {
        path.relative_to(target).as_posix(): [_digest(data)]
        for path, data in planned.items()
    }
    # A run that is stopped half way leaves files of the last one and of this
    # one, and the next has to know both.
    both = {
        name: sorted({*known.get(name, ()), *hashes.get(name, ())})
        for name in {*known, *hashes}
    }
    counts = {"active": 0, "tombstones": 0, "episodes": 0}
    _write_marker(target, store, counts, both)

    for path, data in planned.items():
        report.files.append(str(path.relative_to(target)))
        try:
            if path.read_bytes() == data:
                report.unchanged += 1
                continue
        except OSError:
            pass
        ensure_owner_only_dir(path.parent, parents=True)
        atomic_write_bytes(path, data, mode_before_rename=0o600)
        report.written += 1

    written = set(planned)
    report.removed += _sweep(target, written)
    report.removed += _sweep(target / TOMBSTONE_DIR, written)
    episodes_dir = target / EPISODES_DIR
    if episodes_dir.is_dir():
        for session_dir in episodes_dir.iterdir():
            if session_dir.is_symlink() or not session_dir.is_dir():
                continue
            report.removed += _sweep(session_dir, written)
            if not any(session_dir.iterdir()):
                session_dir.rmdir()

    counts = {
        "active": report.active,
        "tombstones": report.tombstones,
        "episodes": report.episodes,
    }
    _write_marker(target, store, counts, hashes)
    report.seconds = time.perf_counter() - started
    return report


__all__ = [
    "MIRROR_MARKER",
    "MirrorRefused",
    "MirrorReport",
    "render_episode",
    "render_memory",
    "render_tombstone",
    "write_mirror",
]
