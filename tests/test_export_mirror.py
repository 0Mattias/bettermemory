"""The export mirror (unit U3): the v8 file format written from the
bettermemory 9 store.

The renderers are pinned against the golden v8 fixture under
`tests/fixtures/v8/store`, written once at 8.0.0 by the v8 writers
themselves (`Store` and `EpisodeStore`; see `tests/fixtures/v8/generate.py`):
every memory, tombstone and episode file there must come out of
`render_memory`, `render_tombstone` and `render_episode` byte for byte
when rendered from what the frozen readers (`bettermemory.v8`) parse.
`write_mirror` is pinned on naming, on leaving unchanged files alone, on
removing what the store no longer holds, and on refusing a directory it
did not make.
"""

from __future__ import annotations

import json
import subprocess
from collections.abc import Iterator
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _frontmatter as frontmatter
from bettermemory._fsutil import atomic_write_bytes
from bettermemory.migrate_v8 import migrate
from bettermemory.mirror import (
    MIRROR_MARKER,
    MirrorRefused,
    render_episode,
    render_memory,
    render_tombstone,
    write_mirror,
)
from bettermemory.mirror_format import (
    EPISODE_METADATA_KEYS,
    EPISODES_DIR,
    HUNCH_MARK,
    MEMORY_METADATA_KEYS,
    TOMBSTONE_DIR,
    TOMBSTONE_METADATA_KEYS,
    active_filename_for_tombstone,
    is_legacy_tombstone_name,
    memory_filename,
    tombstone_filename,
)
from bettermemory.models import (
    Category,
    Confidence,
    Episode,
    LinkType,
    Memory,
    MemoryLink,
    Source,
    generate_ulid,
)
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.v8 import (
    iter_active_memory_paths,
    iter_session_ids,
    iter_tombstone_paths,
    list_by_session,
    parse_episode_file,
    parse_memory_file,
    parse_tombstone_file,
)

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "v8" / "store"
_NOW = datetime(2026, 9, 26, 1, 2, 3, 456000, tzinfo=timezone.utc)


def _memory(body: str, *scopes: str, **overrides: Any) -> Memory:
    fields: dict[str, Any] = dict(
        id=generate_ulid(),
        created=_NOW,
        updated=_NOW,
        scopes=list(scopes) or ["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body.strip() + "\n",
    )
    fields.update(overrides)
    return Memory(**fields)


@pytest.fixture
def keys_dir(tmp_path: Path) -> Path:
    return tmp_path / "keys"


@pytest.fixture
def store(tmp_path: Path, keys_dir: Path) -> Iterator[Store]:
    s = Store.create(tmp_path / "v9" / STORE_FILENAME, keys_dir=keys_dir)
    try:
        yield s
    finally:
        s.close()


def _md_files(directory: Path) -> set[str]:
    if not directory.is_dir():
        return set()
    return {p.name for p in directory.iterdir() if p.is_file() and p.suffix == ".md"}


# ---------------------------------------------------------------------------
# Names
# ---------------------------------------------------------------------------


def test_the_names_follow_the_v8_rules() -> None:
    memory = _memory(
        "Kubernetes networking, the short version", id="01KR24QXN9A66G8DB2637E92G7"
    )
    assert memory_filename(memory) == (
        "2026-09-26-kubernetes-networking-the-short-version-01kr24qxn9a66g8db2637e92g7.md"
    )
    modern = "2026-05-07-homelab-backup-design.01KR289R24FAKSF731MMSVF3C0.tombstone.md"
    legacy = "2026-05-10-audit-sandbox-marker.tombstone.md"
    assert (
        active_filename_for_tombstone(modern) == "2026-05-07-homelab-backup-design.md"
    )
    assert active_filename_for_tombstone(legacy) == "2026-05-10-audit-sandbox-marker.md"
    assert active_filename_for_tombstone("2026-05-10-plain.md") == "2026-05-10-plain.md"
    assert is_legacy_tombstone_name(legacy) is True
    assert is_legacy_tombstone_name(modern) is False
    assert is_legacy_tombstone_name("2026-05-10-plain.md") is False
    assert (
        tombstone_filename(
            "2026-05-07-homelab-backup-design.md", "01KR289R24FAKSF731MMSVF3C0"
        )
        == modern
    )


def test_the_fixture_names_are_the_ones_the_writers_gave() -> None:
    for path in iter_active_memory_paths(FIXTURE):
        assert memory_filename(parse_memory_file(path)) == path.name
    for path in iter_tombstone_paths(FIXTURE):
        dead = parse_tombstone_file(path)
        active = active_filename_for_tombstone(path.name)
        assert active == memory_filename(parse_memory_file(path))
        if not is_legacy_tombstone_name(path.name):
            assert tombstone_filename(active, dead.id) == path.name


# ---------------------------------------------------------------------------
# The renderers against the files the v8 writers wrote
# ---------------------------------------------------------------------------


def test_the_fixture_is_checked_out_byte_for_byte() -> None:
    """The renderer tests below and the mirror tests in `test_migrate_v8.py`
    compare bytes with the fixture, so git must check every file under it
    out as committed. With `core.autocrlf` on, the windows-latest leg got
    the text files with CRLF endings, which no v8 writer produced, and
    every byte comparison failed; `.gitattributes` unsets `text` for the
    tree, which turns end-of-line conversion off on every platform."""
    repo = FIXTURE.parents[3]
    listed = subprocess.run(
        ["git", "-C", str(repo), "ls-files", "-z", "--", "tests/fixtures/v8/store"],
        capture_output=True,
        check=True,
    ).stdout.decode("utf-8")
    paths = [path for path in listed.split("\0") if path]
    assert paths
    checked = subprocess.run(
        ["git", "-C", str(repo), "check-attr", "-z", "text", "--", *paths],
        capture_output=True,
        check=True,
    ).stdout.decode("utf-8")
    # `-z` prints <path> NUL <attribute> NUL <value> NUL per path.
    fields = checked.split("\0")
    assert dict(zip(fields[0::3], fields[2::3])) == dict.fromkeys(paths, "unset")


def test_render_memory_reproduces_the_v8_files() -> None:
    paths = sorted(iter_active_memory_paths(FIXTURE))
    assert len(paths) == 3
    keys: set[str] = set()
    for path in paths:
        assert render_memory(parse_memory_file(path)) == path.read_bytes(), path.name
        keys |= set(frontmatter.load(path).metadata)
    # Between them the three files carry every key the writer could emit,
    # so a renderer that dropped or renamed one would be caught here.
    assert keys == set(MEMORY_METADATA_KEYS)


def test_render_tombstone_reproduces_the_v8_files() -> None:
    paths = sorted(iter_tombstone_paths(FIXTURE))
    assert len(paths) == 2
    sessions: set[str | None] = set()
    with_links = 0
    for path in paths:
        dead = parse_tombstone_file(path)
        kept = parse_memory_file(path)
        rendered = render_tombstone(
            dead,
            links=[
                link.model_dump(mode="json", exclude_none=True) for link in kept.links
            ],
            corroborations=kept.corroborations,
            last_corroborated=kept.last_corroborated,
        )
        assert rendered == path.read_bytes(), path.name
        sessions.add(dead.removed_session)
        with_links += bool(kept.links and kept.corroborations)
        removal_keys = set(frontmatter.load(path).metadata) & set(
            TOMBSTONE_METADATA_KEYS
        )
        assert {"removed", "removed_reason"} <= removal_keys
    assert sessions == {"sess_x", None}
    assert with_links == 1


def test_render_episode_reproduces_the_v8_files() -> None:
    keys: set[str] = set()
    floors = 0
    count = 0
    for session_id in iter_session_ids(FIXTURE):
        for episode in list_by_session(FIXTURE, session_id):
            path = FIXTURE / EPISODES_DIR / session_id / f"{episode.id}.md"
            assert render_episode(episode) == path.read_bytes(), path.name
            assert render_episode(parse_episode_file(path)) == path.read_bytes()
            keys |= set(frontmatter.load(path).metadata)
            floors += episode.is_floor
            count += 1
    assert count == 3 and floors == 1
    assert keys == set(EPISODE_METADATA_KEYS)


# ---------------------------------------------------------------------------
# write_mirror
# ---------------------------------------------------------------------------


def test_the_mirror_lays_out_the_v8_tree(store: Store, tmp_path: Path) -> None:
    named = _memory("a named record")
    unnamed = _memory("an unnamed record about kubernetes")
    store.put_memory(named, filename="2026-09-26-a-named-record.md")
    store.put_memory(unnamed)
    store.tombstone(named.id, "gone", session="sess_x")
    episode = Episode(
        id=generate_ulid(),
        session_id="sess_a",
        created=_NOW,
        body="tried the thing\n",
        takeaway="it worked",
    )
    store.put_episode(episode)

    target = tmp_path / "mirror"
    report = write_mirror(store, target)
    assert report.active == 1 and report.tombstones == 1 and report.episodes == 1
    assert report.written == 3 and report.unchanged == 0 and report.removed == 0
    assert report.target == str(target.resolve())
    assert _md_files(target) == {memory_filename(unnamed)}
    assert _md_files(target / TOMBSTONE_DIR) == {
        tombstone_filename("2026-09-26-a-named-record.md", named.id)
    }
    assert _md_files(target / EPISODES_DIR / "sess_a") == {f"{episode.id}.md"}
    assert (target / memory_filename(unnamed)).read_bytes() == render_memory(unnamed)
    assert (target / EPISODES_DIR / "sess_a" / f"{episode.id}.md").read_bytes() == (
        render_episode(episode)
    )
    marker = json.loads((target / MIRROR_MARKER).read_text(encoding="utf-8"))
    assert marker["store_id"] == store.store_id
    assert marker["counts"] == {"active": 1, "tombstones": 1, "episodes": 1}
    text = report.render_text()
    assert "1 active" in text and str(target.resolve()) in text


def test_a_second_run_leaves_unchanged_files_alone(
    store: Store, tmp_path: Path
) -> None:
    memory = _memory("a record")
    store.put_memory(memory)
    store.put_episode(
        Episode(id=generate_ulid(), session_id="sess_a", created=_NOW, body="x\n")
    )
    target = tmp_path / "mirror"
    write_mirror(store, target)
    path = target / memory_filename(memory)
    before = path.stat().st_mtime_ns
    report = write_mirror(store, target)
    assert report.written == 0 and report.unchanged == 2 and report.removed == 0
    assert path.stat().st_mtime_ns == before


def test_a_changed_record_is_rewritten(store: Store, tmp_path: Path) -> None:
    memory = _memory("a record")
    store.put_memory(memory, filename="2026-09-26-a-record.md")
    target = tmp_path / "mirror"
    write_mirror(store, target)
    edited = memory.model_copy(update={"body": "a record, edited\n"})
    store.put_memory(edited)
    report = write_mirror(store, target)
    assert report.written == 1 and report.unchanged == 0
    assert (target / "2026-09-26-a-record.md").read_bytes() == render_memory(edited)


def test_what_the_store_no_longer_holds_is_removed(
    store: Store, tmp_path: Path
) -> None:
    first = _memory("the first record")
    second = _memory("the second record")
    store.put_memory(first, filename="2026-09-26-first.md")
    store.put_memory(second, filename="2026-09-26-second.md")
    episode = Episode(id=generate_ulid(), session_id="sess_a", created=_NOW, body="x\n")
    store.put_episode(episode)
    target = tmp_path / "mirror"
    write_mirror(store, target)

    store.tombstone(first.id, "gone")
    report = write_mirror(store, target)
    assert report.removed == 1 and report.written == 1
    assert _md_files(target) == {"2026-09-26-second.md"}
    assert _md_files(target / TOMBSTONE_DIR) == {
        tombstone_filename("2026-09-26-first.md", first.id)
    }

    store.delete_tombstone(first.id)
    store.delete_episode(episode.id)
    report = write_mirror(store, target)
    assert report.removed == 2 and report.written == 0
    assert _md_files(target / TOMBSTONE_DIR) == set()
    assert not (target / EPISODES_DIR / "sess_a").exists()
    assert _md_files(target) == {"2026-09-26-second.md"}

    store.put_memory(first, filename="2026-09-26-first.md")
    report = write_mirror(store, target)
    assert report.written == 1 and report.removed == 0
    assert _md_files(target) == {"2026-09-26-first.md", "2026-09-26-second.md"}


def test_the_mirror_refuses_a_directory_it_did_not_make(
    store: Store, tmp_path: Path
) -> None:
    foreign = tmp_path / "foreign"
    foreign.mkdir()
    (foreign / "notes.md").write_text("mine\n", encoding="utf-8")
    with pytest.raises(MirrorRefused):
        write_mirror(store, foreign)
    assert (foreign / "notes.md").read_text(encoding="utf-8") == "mine\n"
    with pytest.raises(MirrorRefused):
        write_mirror(store, store.path.parent)
    as_file = tmp_path / "a-file"
    as_file.write_text("", encoding="utf-8")
    with pytest.raises(MirrorRefused):
        write_mirror(store, as_file)


def test_the_mirror_refuses_another_stores_mirror(
    store: Store, tmp_path: Path, keys_dir: Path
) -> None:
    other = Store.create(tmp_path / "other" / STORE_FILENAME, keys_dir=keys_dir)
    try:
        target = tmp_path / "mirror"
        write_mirror(other, target)
    finally:
        other.close()
    with pytest.raises(MirrorRefused):
        write_mirror(store, target)


def test_an_empty_or_absent_target_is_accepted(store: Store, tmp_path: Path) -> None:
    store.put_memory(_memory("a record"))
    empty = tmp_path / "empty"
    empty.mkdir()
    assert write_mirror(store, empty).written == 1
    absent = tmp_path / "deeper" / "absent"
    assert write_mirror(store, absent).written == 1
    assert absent.is_dir()


def test_a_mirror_version_8_uses_as_its_store_is_refused(
    store: Store, tmp_path: Path
) -> None:
    """`docs/upgrading.md`, "Going back to version 8": the mirror becomes
    version 8's store. Step 1 run a second time leaves it alone."""
    kept = _memory("The quartz build needs jdk 21.")
    store.put_memory(kept, filename="2026-09-26-quartz.md")
    target = tmp_path / "memory-for-8"
    write_mirror(store, target)
    # What 8.x wrote there since: its index, a memory of its own, an edit.
    (target / ".index.sqlite").write_bytes(b"")
    saved = render_memory(_memory("The marble deploy key lives in ops/marble."))
    (target / "2026-09-27-marble.md").write_bytes(saved)
    edited = render_memory(kept.model_copy(update={"body": "It needs jdk 25.\n"}))
    (target / "2026-09-26-quartz.md").write_bytes(edited)

    with pytest.raises(MirrorRefused, match="version 8 store"):
        write_mirror(store, target)
    (target / ".index.sqlite").unlink()
    with pytest.raises(MirrorRefused, match="2026-09-26-quartz.md, 2026-09-27-marble"):
        write_mirror(store, target)
    assert (target / "2026-09-27-marble.md").read_bytes() == saved
    assert (target / "2026-09-26-quartz.md").read_bytes() == edited


@pytest.mark.parametrize("place", [TOMBSTONE_DIR, f"{EPISODES_DIR}/sess_a"])
def test_a_file_another_program_left_in_a_mirror_refuses_the_run(
    store: Store, tmp_path: Path, place: str
) -> None:
    store.put_memory(_memory("a record"))
    target = tmp_path / "mirror"
    write_mirror(store, target)
    foreign = target / place / "foreign.md"
    foreign.parent.mkdir(parents=True, exist_ok=True)
    foreign.write_text("mine\n", encoding="utf-8")
    with pytest.raises(MirrorRefused, match=f"{place}/foreign.md"):
        write_mirror(store, target)
    assert foreign.read_text(encoding="utf-8") == "mine\n"


def test_a_run_stopped_half_way_is_finished_by_the_next(
    store: Store, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    records = [_memory(f"record {n}") for n in range(4)]
    for n, record in enumerate(records):
        store.put_memory(record, filename=f"2026-09-26-r{n}.md")
    target = tmp_path / "mirror"
    write_mirror(store, target)
    for record in records[:3]:
        store.put_memory(record.model_copy(update={"body": record.body + "more\n"}))
    store.tombstone(records[3].id, "gone")

    writes = 0

    def stopping(path: Path, data: bytes, **kwargs: Any) -> None:
        nonlocal writes
        writes += 1
        if writes == 4:
            raise KeyboardInterrupt
        atomic_write_bytes(path, data, **kwargs)

    monkeypatch.setattr("bettermemory.mirror.atomic_write_bytes", stopping)
    with pytest.raises(KeyboardInterrupt):
        write_mirror(store, target)
    monkeypatch.undo()
    report = write_mirror(store, target)
    assert (report.unchanged, report.written, report.removed) == (2, 2, 1)
    assert write_mirror(store, target).unchanged == 4


def test_a_mirror_from_before_the_file_list_is_taken_over(
    store: Store, tmp_path: Path
) -> None:
    record = _memory("a record")
    store.put_memory(record)
    target = tmp_path / "mirror"
    write_mirror(store, target)
    marker = json.loads((target / MIRROR_MARKER).read_text(encoding="utf-8"))
    del marker["files"]
    (target / MIRROR_MARKER).write_text(json.dumps(marker), encoding="utf-8")
    store.put_memory(record.model_copy(update={"body": "a record, edited\n"}))
    assert write_mirror(store, target).written == 1


def test_a_mirror_with_other_line_endings_is_still_a_mirror(
    store: Store, tmp_path: Path
) -> None:
    """A git checkout on Windows gives the files CRLF."""
    store.put_memory(_memory("a record"), filename="2026-09-26-a-record.md")
    target = tmp_path / "mirror"
    write_mirror(store, target)
    path = target / "2026-09-26-a-record.md"
    path.write_bytes(path.read_bytes().replace(b"\n", b"\r\n"))
    assert write_mirror(store, target).written == 1


def test_a_text_too_long_for_the_format_stops_no_mirror(
    store: Store, tmp_path: Path
) -> None:
    """`memory_remove(restorable=true)` takes a reason of any length, and the
    file format holds 64 KB of frontmatter. The mirror cuts it, as version 8
    did, and what the store has forgotten since leaves the mirror."""
    plain, linked, gone, big = (_memory(f"record {n}") for n in range(4))
    for record in (plain, linked, gone, big):
        store.put_memory(record)
    target = tmp_path / "mirror"
    write_mirror(store, target)
    store.tombstone(gone.id, "it failed with this log: " + "error line 12; " * 5000)
    note = MemoryLink(type=LinkType.EXTENDS, target_id=big.id, note="n" * 70_000)
    store.put_memory(linked.model_copy(update={"links": [note]}))
    claims = ["c" * 1500 + str(n) for n in range(60)]
    store.put_memory(big.model_copy(update={"claims": claims}))
    store.forget([plain.id])

    report = write_mirror(store, target)
    assert (report.active, report.tombstones) == (1, 1)
    assert report.cut == [linked.id, gone.id] and report.left_out == [big.id]
    assert _md_files(target) == {memory_filename(linked)}
    (path,) = iter_tombstone_paths(target)
    reason = parse_tombstone_file(path).removed_reason
    assert reason.startswith("it failed with this log") and len(reason) == 800
    text = report.render_text()
    assert f"cut to 800 characters, too long for the format whole: {linked.id}" in text
    assert f"1 not in the mirror, too large for the format: {big.id}." in text
    assert write_mirror(store, target).unchanged == 2


@pytest.mark.parametrize("other", ["2024-11-02-use-pnpm.md", "2024-11-02-Use-PNPM.md"])
def test_two_memories_with_one_old_file_name_are_both_mirrored(
    store: Store, tmp_path: Path, other: str
) -> None:
    """Two 8.x directories imported into one store, each with a file from
    before its name held the id."""
    shop, blog = _memory("Use pnpm in the shop."), _memory("Use pnpm 9 in the blog.")
    store.put_memory(shop, filename="2024-11-02-use-pnpm.md")
    store.put_memory(blog, filename=other)
    target = tmp_path / "mirror"
    assert write_mirror(store, target).active == 2
    assert _md_files(target) == {"2024-11-02-use-pnpm.md", memory_filename(blog)}
    assert write_mirror(store, target).unchanged == 2


def test_a_hunch_says_so_in_words_version_8_reads(store: Store, tmp_path: Path) -> None:
    """Version 8 takes a category it does not know for none, a fact, and
    writes the file again without it. The way back into a store of version 9
    takes the words off again."""
    guess = _memory("Maybe the login bug is the cache?", category=Category.HUNCH)
    dropped = _memory("Maybe the port is 1?", category=Category.HUNCH)
    fact = _memory("The port is 2.")
    for record in (guess, dropped, fact):
        store.put_memory(record)
    store.tombstone(dropped.id, "it was not")
    target = tmp_path / "mirror"
    write_mirror(store, target)

    path = target / memory_filename(guess)
    assert parse_memory_file(path).body == f"{HUNCH_MARK}{guess.body}"
    assert parse_memory_file(target / memory_filename(fact)).body == fact.body
    (dead,) = iter_tombstone_paths(target)
    assert parse_tombstone_file(dead).body == f"{HUNCH_MARK}{dropped.body}"

    other = tmp_path / "other" / STORE_FILENAME
    migrate(target, other, keys_dir=tmp_path / "keys2")
    with Store.open(other, keys_dir=tmp_path / "keys2") as again:
        back = again.get_memory(guess.id)
        assert (back.category, back.body) == (Category.HUNCH, guess.body)
        assert again.get_tombstone(dropped.id).body == dropped.body
    assert migrate(target, store.path, keys_dir=store.keys_dir).changed == []
