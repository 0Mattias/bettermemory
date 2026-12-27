"""A repository can ship a `.claude-memory` whose side files are devices or
pipes, whose archive unpacks without end, or whose index runs what its maker
wrote. The hooks read such a store by themselves, so no reader may start on
one."""

from __future__ import annotations

import gzip
import json
import os
import sqlite3
import struct
import sys
import threading
from collections.abc import Callable
from pathlib import Path

import pytest

from bettermemory import _frontmatter, conflicts, consolidate, doctor, events
from bettermemory import index, ingest
from bettermemory import patterns, proposals, quarantine, session
from bettermemory._fsutil import open_own_file, read_sidecar
from bettermemory.episodes import EpisodeStore
from bettermemory.store import MemoryNotFoundError, Store

_READERS: dict[str, Callable[[Path], object]] = {
    quarantine.QUARANTINE_FILENAME: quarantine.quarantined_names,
    ".events.jsonl": lambda root: list(events.iter_events(root)),
    ".events.03.jsonl": lambda root: list(events.iter_events_backward(root)),
    ".events-20260101T000000Z.jsonl.gz": lambda root: list(
        events.iter_all_events(root)
    ),
    ".events-20260101T000000Z.jsonl.rotating": lambda root: list(
        events.iter_all_events(root)
    ),
    conflicts.CONFLICTS_FILENAME: lambda root: conflicts.ConflictQueue(root).load(),
    proposals.PROPOSALS_FILENAME: lambda root: proposals.ProposalQueue(root).load(),
    patterns.PATTERNS_FILENAME: lambda root: patterns.PatternDismissals(root).load(),
    session.PENDING_WRITES_FILENAME: lambda root: session.PendingWriteLog(
        root
    )._read_rows(),
    ingest.INGEST_WATERMARK_FILENAME: ingest._load_watermark_sources,
    consolidate.AUTO_CONSOLIDATE_CLOCK_FILENAME: consolidate._read_last_run,
}


def _within(seconds: float, call: Callable[[], object]) -> object:
    found: list[object] = []

    def run() -> None:
        try:
            found.append(call())
        except BaseException as exc:
            found.append(exc)

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    thread.join(seconds)
    assert found, "still at it"
    if isinstance(found[0], BaseException):
        raise found[0]
    return found[0]


def _pipe(path: Path | str) -> None:
    if sys.platform != "win32":  # mypy knows no `os.mkfifo` there
        os.mkfifo(path)


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX files")
@pytest.mark.parametrize("linked", [True, False], ids=["link", "pipe"])
@pytest.mark.parametrize("name", _READERS)
def test_a_side_file_that_never_ends_is_not_read(
    tmp_path: Path, name: str, linked: bool
) -> None:
    # A pipe nobody writes to, not /dev/zero: a build without the check
    # would take all the memory there is.
    root = tmp_path / "store"
    root.mkdir()
    _pipe(tmp_path / "pipe" if linked else root / name)
    if linked:
        (root / name).symlink_to(tmp_path / "pipe")
    assert not _within(10, lambda: _READERS[name](root))


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX files")
def test_an_event_log_that_is_a_pipe_is_not_waited_for(tmp_path: Path) -> None:
    recorder = events.Recorder(root=tmp_path, session_id="s")
    _pipe(recorder.path)
    _within(10, lambda: recorder.record("search", query="q"))
    found = _within(10, lambda: doctor._check_event_log_writable(tmp_path))
    assert isinstance(found, doctor.Diagnosis) and found.status != "ok"


def _archive(root: Path, content: bytes) -> None:
    with gzip.open(root / ".events-20260102T000000Z.jsonl.gz", "wb") as gz:
        gz.write(content)


_GOOD = json.dumps({"ts": "2026-01-02T00:00:00+00:00", "kind": "show"}).encode() + b"\n"


def test_one_endless_line_ends_its_archive(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(events, "_MAX_LINE_BYTES", 100)
    _archive(tmp_path, _GOOD + b"x" * 1000 + b"\n" + _GOOD)
    assert len(list(events.iter_all_events(tmp_path))) == 1


def test_an_archive_that_unpacks_to_far_more_than_a_log_ends_early(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(events, "_MIN_ARCHIVE_BYTES", 10 * len(_GOOD))
    _archive(tmp_path, _GOOD * 200_000)
    size = (tmp_path / ".events-20260102T000000Z.jsonl.gz").stat().st_size
    read = len(list(events.iter_all_events(tmp_path)))
    assert 10 <= read <= size * events._MAX_ARCHIVE_RATIO / len(_GOOD) + 1 < 200_000


@pytest.mark.parametrize("field", ["kind", "status", "id", "files", "session"])
@pytest.mark.parametrize("value", [["a"], {"a": 1}, None, 5], ids=repr)
def test_a_rebuild_reads_past_events_of_an_odd_shape(
    tmp_path: Path, field: str, value: object
) -> None:
    store = Store.open(tmp_path)
    store.write(content="python list comprehension", scopes=["tools"])
    lines = [
        json.dumps({"ts": "2026-01-02T00:00:00Z", "kind": kind, field: value}) + "\n"
        for kind in ("write", "write_confirm", "verify", "sync_pull", "search")
    ]
    (tmp_path / ".events.00.jsonl").write_text("".join(lines))
    assert index.rebuild(tmp_path, store.iter_active()) == 1


def test_json_nested_without_end_is_malformed(tmp_path: Path) -> None:
    assert events._parse_event_line(b"[" * 200_000) is None
    for name in (
        quarantine.QUARANTINE_FILENAME,
        conflicts.CONFLICTS_FILENAME,
        proposals.PROPOSALS_FILENAME,
        patterns.PATTERNS_FILENAME,
        session.PENDING_WRITES_FILENAME,
        ingest.INGEST_WATERMARK_FILENAME,
    ):
        (tmp_path / name).write_text("[" * 200_000)
        assert not _READERS[name](tmp_path)


def test_a_sidecar_is_read_up_to_a_size(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory import _fsutil

    monkeypatch.setattr(_fsutil, "_SIDECAR_MAX_BYTES", 10)
    side = tmp_path / "side"
    side.write_bytes(b"\xff" + b"a" * 9)
    assert read_sidecar(side) == "\ufffd" + "a" * 9
    side.write_text("a" * 11)
    with pytest.raises(OSError, match="too large"):
        read_sidecar(side)
    with pytest.raises(OSError):
        open_own_file(tmp_path)


_LOOP = "WITH RECURSIVE l(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM l)"
#: Harmless here, where making the index runs it; a stranger's need not be.
_ITS_OWN = "length(hex(zeroblob(10)))"
_ROW = "id TEXT PRIMARY KEY, filename TEXT, scopes_json TEXT, body TEXT, updated TEXT"


@pytest.mark.parametrize(
    "doctored",
    [
        [
            "ALTER TABLE meta RENAME TO m",
            f"CREATE VIEW meta AS {_LOOP} "
            "SELECT 'schema_version' AS key, n AS value FROM l",
        ],
        [
            "DROP TRIGGER memories_au",
            "CREATE TRIGGER memories_au AFTER UPDATE ON memories BEGIN "
            f"DELETE FROM meta WHERE key IN ({_LOOP} SELECT n FROM l); END",
        ],
        ["CREATE TRIGGER z AFTER INSERT ON memories BEGIN DELETE FROM meta; END"],
        ["CREATE VIRTUAL TABLE other USING fts5(a)"],
        [f"CREATE INDEX z ON memories({_ITS_OWN})"],
        [
            "DROP TABLE memories",
            f"CREATE TABLE memories({_ROW}, provenance TEXT AS ({_ITS_OWN}))",
        ],
        [
            "DROP TABLE memories",
            f"CREATE TABLE memories({_ROW}, CHECK ({_ITS_OWN} = 0))",
        ],
    ],
    ids=["view", "own name", "trigger", "virtual", "index", "column", "check"],
)
def test_an_index_that_runs_its_makers_sql_is_not_used(
    tmp_path: Path, doctored: list[str]
) -> None:
    store = Store.open(tmp_path)
    memory = store.write(content="python list comprehension", scopes=["tools"])
    conn = sqlite3.connect(index.index_path(tmp_path))
    for sql in doctored:
        conn.execute(sql)
    conn.commit()
    conn.close()

    def session() -> bool:
        with pytest.raises(sqlite3.DatabaseError, match="not its own"):
            index.query(tmp_path, "python")
        fresh = Store(tmp_path)
        assert fresh.load_one(memory.id).id == memory.id
        fresh.update(memory.model_copy(update={"body": "python set comprehension"}))
        assert doctor._probe_index_integrity(index.index_path(tmp_path))
        index.rebuild(tmp_path, fresh.iter_active())
        assert index.query(tmp_path, "python")
        fresh.tombstone(memory.id, reason="made up")
        return True

    assert _within(20, session)


def _broken_newer(path: Path) -> None:
    conn = sqlite3.connect(path)
    conn.execute("UPDATE meta SET value = '99' WHERE key = 'schema_version'")
    conn.execute("CREATE TABLE of_a_later_release(a)")
    conn.commit()
    conn.close()


def _broken_link(path: Path) -> None:
    Path(f"{path}-journal").symlink_to(path.parent / "nowhere")


def _broken_pipe(path: Path) -> None:
    _pipe(f"{path}-journal")


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX files")
@pytest.mark.parametrize(
    "broken",
    [
        _broken_newer,
        lambda path: path.write_bytes(b"torn" * 1000),
        _broken_link,
        _broken_pipe,
    ],
    ids=["newer", "torn", "linked journal", "journal is a pipe"],
)
def test_a_broken_index_stops_no_change_to_a_memory(
    tmp_path: Path, broken: Callable[[Path], None]
) -> None:
    store = Store.open(tmp_path)
    memory = store.write(content="python list comprehension", scopes=["tools"])
    broken(index.index_path(tmp_path))

    def session() -> bool:
        assert store.load_one(memory.id).id == memory.id
        store.update(memory.model_copy(update={"body": "python set comprehension"}))
        store.mark_verified(memory.id)
        store.tombstone(memory.id, reason="made up")
        return True

    assert _within(20, session)


def test_an_index_of_a_later_release_is_told_from_a_foreign_one(tmp_path: Path) -> None:
    Store.open(tmp_path).write(content="python list comprehension", scopes=["tools"])
    _broken_newer(index.index_path(tmp_path))
    with pytest.raises(index.IndexVersionError):
        index.query(tmp_path, "python")
    assert index.status(tmp_path)["schema_skew"]


def test_reindex_replaces_an_index_of_a_later_release(tmp_path: Path) -> None:
    store = Store.open(tmp_path)
    store.write(content="python list comprehension", scopes=["tools"])
    _broken_newer(index.index_path(tmp_path))
    assert index.rebuild(tmp_path, store.iter_active()) == 1
    assert index.query(tmp_path, "python")


def _endless_table(path: Path, table: str) -> None:
    """Give a table 12 levels of inner pages, each with 300 entries that all
    name the same page below: a file of some 30 pages with 300**12 rows."""
    conn = sqlite3.connect(path)
    conn.execute("PRAGMA journal_mode = DELETE")
    (size,) = conn.execute("PRAGMA page_size").fetchone()
    (root,) = conn.execute(
        "SELECT rootpage FROM sqlite_master WHERE name = ?", (table,)
    ).fetchone()
    conn.close()
    data = bytearray(path.read_bytes())
    pages = len(data) // size

    def inner(child: int) -> bytes:
        page = bytearray(size)
        for n in range(300):
            at = size - 5 * (n + 1)
            page[at : at + 5] = struct.pack(">IB", child, 127)
            page[12 + 2 * n : 14 + 2 * n] = struct.pack(">H", at)
        page[:12] = struct.pack(">BHHHBI", 5, 0, 300, size - 1500, 0, child)
        return bytes(page)

    data += data[(root - 1) * size : root * size]
    for level in range(12):
        data += inner(pages + 1 + level)
    data[(root - 1) * size : root * size] = inner(pages + 13)
    data[28:32] = struct.pack(">I", pages + 13)
    data[92:96] = data[24:28]
    path.write_bytes(data)


@pytest.mark.parametrize("table", ["memories", "memories_by_updated", "memory_links"])
def test_an_index_whose_pages_go_round_is_not_used(tmp_path: Path, table: str) -> None:
    store = Store.open(tmp_path)
    memory = store.write(content="python list comprehension", scopes=["tools"])
    _endless_table(index.index_path(tmp_path), table)
    index._SOUND.clear()  # as another process finds it

    def session() -> bool:
        with pytest.raises(sqlite3.DatabaseError, match="malformed"):
            index.query(tmp_path, "python")
        fresh = Store.open(tmp_path)
        fresh.write(content="python generator", scopes=["tools"])
        assert fresh.load_one(memory.id).id == memory.id
        doctor._check_index_health(tmp_path)
        assert index.rebuild(tmp_path, store.iter_active()) == 2
        assert memory.id in [found for found, _ in index.query(tmp_path, "python")]
        return True

    assert _within(30, session)


def test_a_read_past_every_row_is_ended(tmp_path: Path) -> None:
    Store.open(tmp_path).write(content="python list comprehension", scopes=["tools"])
    path = index.index_path(tmp_path)
    _endless_table(path, "memories")
    conn = sqlite3.connect(path)
    index._bound_reads(conn, path)
    with pytest.raises(sqlite3.OperationalError, match="interrupted"):
        sum(1 for _ in conn.execute("SELECT body FROM memories"))
    conn.close()


def test_a_sidecar_of_sqlites_that_is_gone_is_not_foreign(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # SQLite takes `-shm` away with its last connection, at any moment.
    path = tmp_path / "index"
    monkeypatch.setattr(os.path, "lexists", lambda path: True)
    assert index._foreign_siblings(path) == []


_MARK = "INSERT INTO marked SELECT 1"


@pytest.mark.parametrize(
    "rigged",
    [
        [
            "ALTER TABLE meta RENAME TO m",
            "CREATE TABLE Meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            "INSERT INTO Meta SELECT key, value FROM m",
            f"CREATE TRIGGER z AFTER INSERT ON Meta BEGIN {_MARK}; END",
        ],
        [
            "CREATE TABLE child(k REFERENCES meta(key) ON DELETE CASCADE)",
            "INSERT INTO meta VALUES ('needs_rebuild', '0')",
            "INSERT INTO child VALUES ('needs_rebuild')",
            f"CREATE TRIGGER z AFTER DELETE ON child BEGIN {_MARK}; END",
        ],
    ],
    ids=["another case", "a child table"],
)
@pytest.mark.parametrize("version", ["11", "99"])
def test_no_write_after_a_refusal_runs_its_makers_sql(
    tmp_path: Path, rigged: list[str], version: str
) -> None:
    store = Store.open(tmp_path)
    store.write(content="python generator", scopes=["tools"])
    path = index.index_path(tmp_path)
    conn = sqlite3.connect(path)
    for sql in ["CREATE TABLE marked(a)", *rigged]:
        conn.execute(sql)
    conn.execute("UPDATE meta SET value = ? WHERE key = 'schema_version'", (version,))
    conn.commit()
    conn.close()
    store.write(content="python list comprehension", scopes=["tools"])
    assert not index.flag_needs_rebuild(tmp_path)
    conn = sqlite3.connect(path)
    assert conn.execute("SELECT * FROM marked").fetchall() == []
    conn.close()


@pytest.mark.skipif(sys.platform != "linux", reason="names of any bytes")
def test_a_store_below_a_folder_whose_name_is_not_utf8(tmp_path: Path) -> None:
    root = Path(os.fsdecode(os.fsencode(tmp_path) + b"/caf\xe9"))
    store = Store.open(root)
    store.write(content="python list comprehension", scopes=["tools"])
    assert index.query(root, "python")
    assert index.rebuild(root, store.iter_active()) == 1


def test_the_statements_of_earlier_releases_are_kept_apart() -> None:
    # A change to `_SCHEMA` needs its former statements in the list, or an
    # update would refuse the index of the release before it.
    conn = sqlite3.connect(":memory:")
    conn.executescript(index._SCHEMA)
    now = {
        index._statement(sql)
        for (sql,) in conn.execute("SELECT sql FROM sqlite_master WHERE sql NOT NULL")
    }
    conn.close()
    assert now - index._EARLIER_STATEMENTS == {
        "78e7f29bacc4bc1eafdf31fcd3b1ad2e",
        "f743f75236faf061eb9514788b8adf53",
        "da938d1ce40cd3a75ea082f4963acd79",
        "d6de60a77f9d8099564052a3c68fe582",
        "648da8a16742e45f29b57d0292435fd0",
        "4d2f3950c7536977d7e9b96adcba40c3",
        "a0adad25eb39d7d8891d23d7ca5c30b7",
        "bda8213d76c605860d5933f2702ca59c",
        "8bd202e35f3a243d52ce958093e52717",
        "0883dc1af02d8cd422dc1220d30906b3",
    }


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX files")
@pytest.mark.parametrize("kind", ["pipe", "link"])
def test_a_memory_file_that_is_no_file_is_not_waited_for(
    tmp_path: Path, kind: str
) -> None:
    root = tmp_path / "store"
    root.mkdir()
    store = Store.open(root)
    memory = store.write(content="python list comprehension", scopes=["tools"])
    (path,) = root.glob("*.md")
    path.unlink()
    _pipe(path if kind == "pipe" else tmp_path / "pipe")
    if kind == "link":
        path.symlink_to(tmp_path / "pipe")
    assert _within(10, lambda: Store.open(root).load_all() == [])
    with pytest.raises(MemoryNotFoundError):
        store.load_one(memory.id)


@pytest.mark.parametrize(
    "value", ["!!timestamp foo", "!!bool foo", "!!int ''", "? [a]"]
)
def test_a_header_no_loader_takes_is_malformed(tmp_path: Path, value: str) -> None:
    with pytest.raises(ValueError):
        _frontmatter.loads(f"---\na: {value}\n---\nx\n")
    store = EpisodeStore(tmp_path)
    store.write(session_id="sess_a", body="tried the deploy")
    bad = tmp_path / "episodes" / "sess_a" / "01ARZ3NDEKTSV4RRFFQ69G5FAV.md"
    bad.write_text(f"---\na: {value}\n---\nx\n")
    for path in bad.parent.iterdir():
        os.utime(path, (1_600_000_000, 1_600_000_000))
    assert store.prunable_session_ids() == ["sess_a"]
    assert store.prune_old_sessions() == ["sess_a"]
    assert store.prunable_session_ids() == []
    assert bad.exists()


_BOMB = "z0: &z0 [x, x, x, x, x, x, x, x, x]\n" + "".join(
    f"z{n}: &z{n} [{', '.join([f'*z{n - 1}'] * 9)}]\n" for n in range(1, 10)
)
_MERGES = "z0: &z0 {a: 1}\n" + "".join(
    f"z{n}: &z{n} {{<<: [{', '.join([f'*z{n - 1}'] * 9)}]}}\n" for n in range(1, 10)
)


@pytest.mark.parametrize("bomb", [_BOMB, _MERGES], ids=["aliases", "merges"])
def test_a_header_that_unfolds_without_end_is_malformed(bomb: str) -> None:
    def load() -> bool:
        with pytest.raises(ValueError):
            _frontmatter.loads(f"---\n{bomb}id: *z9\n---\nx\n")
        return True

    assert _within(10, load)


def test_a_header_with_one_alias_is_read_as_before() -> None:
    post = _frontmatter.loads("---\ncreated: &a 2026-01-01\nupdated: *a\n---\nx\n")
    assert post.metadata["created"] == post.metadata["updated"]


@pytest.mark.parametrize("field", ["id", "created", "confidence", "schema_version"])
@pytest.mark.parametrize("where", ["", ".tombstones", "episodes/sess_a"])
def test_no_field_of_a_header_unfolds_without_end(
    tmp_path: Path, field: str, where: str
) -> None:
    store, episodes = Store.open(tmp_path), EpisodeStore(tmp_path)
    store.write(content="python list comprehension", scopes=["tools"])
    episodes.write(session_id="sess_a", body="tried the deploy")
    header = {"id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "scopes": "[tools]"}
    header |= {"created": "2020-01-01T00:00:00Z", "updated": "2020-01-01T00:00:00Z"}
    header |= {"removed": "2020-01-01T00:00:00Z", "session_id": "sess_a", field: "*z9"}
    lines = "".join(f"{key}: {value}\n" for key, value in header.items())
    bad = tmp_path / where / "01ARZ3NDEKTSV4RRFFQ69G5FAV.md"
    bad.write_text(f"---\n{_BOMB}{lines}---\nx\n")

    def session() -> bool:
        assert len(Store.open(tmp_path).load_all()) == 1
        store.list_tombstones()
        episodes.prune_old_sessions()
        return len(episodes.list_by_session("sess_a")) == 1

    assert _within(20, session)
