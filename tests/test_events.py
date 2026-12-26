"""Unit tests for events.py — the append-only JSONL event recorder."""

from __future__ import annotations

import gzip
import json
import os
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any
from unittest.mock import patch

import pytest

from bettermemory.events import (
    ARCHIVE_PREFIX,
    ARCHIVE_SUFFIX,
    EVENT_LOG_FILENAME,
    ROTATING_GZ_TMP_SUFFIX,
    ROTATING_SUFFIX,
    Recorder,
    _REDACTED_TEXT_FIELDS,
    _SECRET_PATTERNS,
    iter_all_events,
    iter_events,
    iter_events_backward,
    iter_events_window,
)


# ---------------------------------------------------------------------------
# Basic record / read round-trips
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("theirs", ["{}\n", None], ids=["file", "missing"])
def test_record_appends_through_no_link(
    tmp_path: Path, theirs: str | None, caplog: pytest.LogCaptureFixture
) -> None:
    store = tmp_path / "store"
    store.mkdir()
    other = tmp_path / "other.json"
    if theirs is not None:
        other.write_text(theirs)
    rec = Recorder(root=store, session_id="sess_x")
    rec.path.symlink_to(other)
    rec.record("search", query="q")
    assert (other.read_text() if other.exists() else None) == theirs
    assert "is a link to another file" in caplog.text


@pytest.mark.skipif(
    sys.platform == "win32" or (hasattr(os, "geteuid") and os.geteuid() == 0),
    reason="needs a folder this process may not write to",
)
def test_rotation_writes_through_no_leftover_it_cannot_remove(tmp_path: Path) -> None:
    store = tmp_path / "store"
    store.mkdir()
    other = tmp_path / "other.json"
    other.write_text("{}\n")
    rec = Recorder(root=store, session_id="sess_x")
    stem = "20260101T000000Z"
    rotating = store / f"{ARCHIVE_PREFIX}{stem}{ROTATING_SUFFIX}"
    rotating.write_text("{}\n")
    archive = store / f"{ARCHIVE_PREFIX}{stem}{ARCHIVE_SUFFIX}"
    leftover = f"{ARCHIVE_PREFIX}{stem}{ROTATING_GZ_TMP_SUFFIX}"
    (store / leftover).symlink_to(other)
    store.chmod(0o500)
    try:
        with pytest.raises(OSError):
            rec._compress_rotating(rotating, archive)
    finally:
        store.chmod(0o700)
    assert other.read_text() == "{}\n"
    rec._compress_rotating(rotating, archive)
    assert other.read_text() == "{}\n"
    assert archive.is_file() and not archive.is_symlink()


def test_record_appends_one_jsonl_line(tmp_path: Path) -> None:
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])

    # The active log is sharded; this session's events land in its own
    # shard file (`rec.path`), not the legacy `.events.jsonl`.
    log_path = rec.path
    assert log_path.exists()
    lines = log_path.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 1
    event = json.loads(lines[0])
    assert event["kind"] == "write"
    assert event["session"] == "sess_test"
    assert event["id"] == "01HXYZ"
    assert event["scopes"] == ["tools"]
    # Timestamp is ISO-8601 with `Z` for UTC.
    assert event["ts"].endswith("Z")


def test_record_multiple_events_one_line_each(tmp_path: Path) -> None:
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])
    rec.record("show", id="01HXYZ")
    rec.record("search", query="foo", returned=["01HXYZ"])

    events = list(iter_events(tmp_path))
    assert len(events) == 3
    assert [e["kind"] for e in events] == ["write", "show", "search"]


def _live_segment(rec: Recorder) -> Path:
    """The segment `rec` ACTUALLY appends to, asserted to be the sharded
    one rather than the legacy `.events.jsonl`.

    Corruption-injection tests must target this. Both tests below used to
    hand-inject into `tmp_path / EVENT_LOG_FILENAME` while the recorder
    wrote to its shard — the corrupt bytes landed in a file the run never
    touched, so they asserted nothing about the live write path (the
    legacy file is merged in read-only, so the assertions still passed).
    Same defect the ingest lane carried, repaired the same way: derive
    the target from the product's own accessor (`Recorder.path`, built
    from `_SEGMENT_TEMPLATE`), never from a hardcoded legacy name. The
    inner assert is what stops a future edit from silently reverting to
    the vacuous shape.
    """
    live = rec.path
    assert live != rec.root / EVENT_LOG_FILENAME, (
        "Recorder.path resolved to the legacy `.events.jsonl`; a corruption "
        "test targeting it would exercise a file the writer never touches"
    )
    return live


def test_iter_events_skips_malformed_lines(tmp_path: Path) -> None:
    """An external editor or a partial write shouldn't crash the reader."""
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])
    # Append a malformed line by hand — into the SHARD this run writes to.
    with _live_segment(rec).open("a", encoding="utf-8") as f:
        f.write("not json at all\n")
    rec.record("show", id="01HXYZ")

    events = list(iter_events(tmp_path))
    assert len(events) == 2
    assert [e["kind"] for e in events] == ["write", "show"]


def test_iter_events_skips_invalid_utf8_in_active_log(tmp_path: Path) -> None:
    """A stray non-UTF-8 byte (external edit, partial write) must not crash
    the reader. Regression: the previous text-mode `for line in f` raised
    UnicodeDecodeError from the line iterator — BEFORE json.loads — so the
    JSONDecodeError guard never fired, and the exception (a ValueError, not
    OSError) propagated up and took down memory_health / scope_overview /
    eval / doctor, which all read through here.

    The bad byte goes into the recorder's OWN shard segment; injecting it
    into the legacy `.events.jsonl` tested a file no sharded writer
    touches.
    """
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])
    with _live_segment(rec).open("ab") as f:
        f.write(b"\xff\xfe not valid utf-8 or json\n")
    rec.record("show", id="01HXYZ")

    events = list(iter_events(tmp_path))  # must not raise
    assert [e["kind"] for e in events] == ["write", "show"]


def test_attributed_recorder_stamps_every_event(tmp_path: Path) -> None:
    """The CLI recorder's attribution rides every event it records, and
    an explicit per-event attribution still wins: `eval` reads the field
    as the admin/CLI axis, so a CLI path must not be able to forget it."""
    from bettermemory.events import AttributedRecorder, iter_events

    recorder = AttributedRecorder(
        root=tmp_path, session_id="cli-run", attribution="cli_tombstones_restore"
    )
    recorder.record("restore", id="m1", scopes=["tools"])
    recorder.record("restore", id="m2", scopes=["tools"], attribution="cli_other")
    events = list(iter_events(tmp_path))
    assert [(e["kind"], e["id"], e["attribution"]) for e in events] == [
        ("restore", "m1", "cli_tombstones_restore"),
        ("restore", "m2", "cli_other"),
    ]
    assert all(e["session"] == "cli-run" for e in events)


def test_record_after_crash_torn_tail_keeps_the_new_event_readable(
    tmp_path: Path,
) -> None:
    """A crash mid-append leaves a partial line with no trailing newline
    at EOF. The next `record()` must not glue its bytes onto that torn
    fragment: welded together they form ONE unparseable line, and the
    fully-written, fsync'd post-crash event vanishes from every reader —
    the crash damage extends from the unacknowledged torn event
    (acceptable) to the next acknowledged one (not). `record()` repairs
    the tail with a leading separator, so only the torn fragment is
    dropped.
    """
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ")
    # Simulate power loss mid-append: a partial JSON prefix, no newline.
    with _live_segment(rec).open("ab") as f:
        f.write(b'{"ts":"2026-01-01T00:00:00Z","kind":"torn')
    rec.record("use", id="01HXYZ")

    assert [e["kind"] for e in iter_events(tmp_path)] == ["write", "use"]
    assert [e["kind"] for e in iter_events_backward(tmp_path)] == ["use", "write"]
    assert [e["kind"] for e in iter_all_events(tmp_path)] == ["write", "use"]


def test_record_healthy_tail_gets_no_separator(tmp_path: Path) -> None:
    """The torn-tail repair fires only on a missing terminator: normal
    back-to-back appends stay one line per event, no blank lines."""
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ")
    rec.record("show", id="01HXYZ")

    raw = _live_segment(rec).read_bytes()
    assert b"\n\n" not in raw
    assert len(raw.splitlines()) == 2


# ---------------------------------------------------------------------------
# Active-log sharding (swarm-convergence): the global append lock is
# gone — writers stripe across per-shard files — and readers merge them.
# ---------------------------------------------------------------------------


def test_same_session_maps_to_a_stable_shard(tmp_path: Path) -> None:
    """A session id resolves to one shard file deterministically, so
    its events stay in a single ts-ordered stream (what the merge
    relies on) and two recorders for the same session share a file."""
    r1 = Recorder(root=tmp_path, session_id="stable-session")
    r2 = Recorder(root=tmp_path, session_id="stable-session")
    assert r1.path == r2.path
    assert r1.path != (tmp_path / EVENT_LOG_FILENAME)  # not the legacy name


def test_sessions_stripe_across_multiple_shard_files(tmp_path: Path) -> None:
    """Many sessions distribute across shard files rather than
    serialising on one — the whole point of the shard — and every
    event is still readable through the merged reader."""
    for i in range(60):
        Recorder(root=tmp_path, session_id=f"session-{i}").record(
            "write", id=f"m{i:03d}"
        )

    shard_files = list(tmp_path.glob(".events.*.jsonl"))
    assert len(shard_files) > 1, "sessions must stripe across shards, not one file"
    # No global legacy file was created by the sharded writers.
    assert not (tmp_path / EVENT_LOG_FILENAME).exists()

    events = list(iter_events(tmp_path))
    assert len(events) == 60
    assert {e["id"] for e in events} == {f"m{i:03d}" for i in range(60)}


def test_iter_events_merges_shards_preserving_per_session_order(tmp_path: Path) -> None:
    """Interleaved writes from two sessions (likely different shards)
    come back with every event present and each session's own order
    intact — cross-session order under a ts tie is not asserted (it's
    genuinely ambiguous), per-session order is the contract."""
    a = Recorder(root=tmp_path, session_id="sess-a")
    b = Recorder(root=tmp_path, session_id="sess-b")
    for i in range(5):
        a.record("write", id=f"a{i}")
        b.record("write", id=f"b{i}")

    ids = [e["id"] for e in iter_events(tmp_path)]
    assert sorted(ids) == sorted(
        [f"a{i}" for i in range(5)] + [f"b{i}" for i in range(5)]
    )
    assert [x for x in ids if x[0] == "a"] == [f"a{i}" for i in range(5)]
    assert [x for x in ids if x[0] == "b"] == [f"b{i}" for i in range(5)]


def test_record_stamps_ts_under_the_shard_lock(tmp_path: Path) -> None:
    """The `ts` stamp must be taken while HOLDING the shard append lock.

    Stamped before acquiring it, two sessions striping onto the same
    shard (~1/16 per pair) can win the flock in the opposite order from
    their stamps — flock wakeup order is arbitrary, and the inversion
    window reaches the full lock-hold time of a rotation — so one
    segment ends up holding a newer `ts` before an older one. That
    breaks the per-segment ts-order `iter_events` /
    `iter_events_backward` document as holding by construction
    (`heapq.merge` trusts each segment as an already-sorted stream),
    and an inversion straddling the pending-token dedup boundary makes
    `handlers._shared._already_recorded_pending_ids`' newest-first
    early-exit skip a newer-stamped `use` event — double-emitting
    `applied` into the append-only log.

    Structural pin (the race itself is a scheduling accident no test
    can force reliably): wrap `_locked` to track hold depth and
    `_utcnow_iso` to observe the depth at stamp time, the same
    instrumentation style as the fsync_dir pins.
    """
    from contextlib import contextmanager
    from typing import Iterator as _Iterator

    from bettermemory import events as events_mod

    depth = 0
    stamped_at_depth: list[int] = []
    real_locked = events_mod._locked
    real_utcnow = events_mod._utcnow_iso

    @contextmanager
    def tracking_locked(path: Path) -> _Iterator[None]:
        nonlocal depth
        with real_locked(path):
            depth += 1
            try:
                yield
            finally:
                depth -= 1

    def tracking_utcnow() -> str:
        stamped_at_depth.append(depth)
        return real_utcnow()

    with (
        patch.object(events_mod, "_locked", tracking_locked),
        patch.object(events_mod, "_utcnow_iso", tracking_utcnow),
    ):
        rec = Recorder(root=tmp_path, session_id="sess_stamp_under_lock")
        rec.record("use", id="01HXYZ")

    # `record` swallows failures, so first pin that the event actually
    # landed — a wiring mistake above must not pass vacuously.
    assert [e["kind"] for e in iter_events(tmp_path)] == ["use"]
    assert stamped_at_depth == [1], (
        "the ts stamp must happen inside the shard append lock (depth 1); "
        "a stamp at depth 0 re-opens the cross-session same-shard "
        f"inversion window: {stamped_at_depth}"
    )


def test_legacy_events_jsonl_merges_in_after_sharding(tmp_path: Path) -> None:
    """A pre-upgrade store's single `.events.jsonl` is read as one more
    source and merged chronologically with the new shard writes — no
    migration, no lost history."""
    legacy = tmp_path / EVENT_LOG_FILENAME
    legacy.write_text(
        json.dumps(
            {
                "ts": "2020-01-01T00:00:00Z",
                "session": "old",
                "kind": "write",
                "id": "old1",
            }
        )
        + "\n",
        encoding="utf-8",
    )
    Recorder(root=tmp_path, session_id="new-session").record("write", id="new1")

    ids = [e["id"] for e in iter_events(tmp_path)]
    assert "old1" in ids and "new1" in ids
    # The 2020 legacy event sorts before the just-now sharded write.
    assert ids.index("old1") < ids.index("new1")


def test_iter_events_skips_valid_json_non_object_lines(tmp_path: Path) -> None:
    """A line that parses as VALID JSON but isn't an object (`[1,2,3]`,
    `"a string"`, `42`, `null` — a hand-edit or partial overwrite of this
    plain-text, git-syncable log) must be skipped like any other corrupt
    line. Regression: json.loads succeeded, so the JSONDecodeError guard
    never fired and the non-dict leaked through the Iterator[dict]
    contract — the eval rollups' isinstance guards tolerated it, but
    compute_health's first `ev.get(...)` raised AttributeError, taking
    memory_health / scope_overview / report_for_directory down with it.
    """
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])
    log_path = tmp_path / EVENT_LOG_FILENAME
    with log_path.open("a", encoding="utf-8") as f:
        f.write("[1, 2, 3]\n")
        f.write('"a string"\n')
    rec.record("show", id="01HXYZ")
    with log_path.open("a", encoding="utf-8") as f:
        f.write("42\n")
        f.write("null\n")
        f.write("not json at all\n")
    rec.record("search", query="anything")

    events = list(iter_events(tmp_path))  # must not yield a non-dict
    assert all(isinstance(e, dict) for e in events)
    # ONLY the dict events survive, in write order.
    assert [e["kind"] for e in events] == ["write", "show", "search"]


def test_iter_all_events_survives_corrupt_archives_and_bytes(tmp_path: Path) -> None:
    """A truncated/CRC-corrupt gzip archive or an invalid-UTF-8 byte must not
    crash iter_all_events. It is the sole reader for memory_health,
    scope_overview, eval, and doctor, so one bad file used to blank the whole
    telemetry surface. Regression: EOFError (truncated gz), zlib.error
    (CRC-corrupt gz), and UnicodeDecodeError (bad byte) are NONE of them
    OSError, so the old `except OSError` / `except JSONDecodeError` guards
    missed all three. A valid sibling archive + the active log must still read.
    """
    # A valid archive that MUST survive its corrupt siblings.
    (tmp_path / ".events-20260102.jsonl.gz").write_bytes(
        gzip.compress(b'{"kind": "search", "session": "s", "ts": "t"}\n')
    )
    # Truncated gzip -> EOFError on read.
    full = gzip.compress(b'{"kind": "x"}\n{"kind": "y"}\n')
    (tmp_path / ".events-20260101.jsonl.gz").write_bytes(full[: len(full) // 2])
    # CRC-corrupt gzip -> zlib.error: flip a byte well past the 10-byte header.
    corrupt = bytearray(gzip.compress(b'{"kind": "z"}\n' * 6))
    corrupt[len(corrupt) // 2] ^= 0xFF
    (tmp_path / ".events-20260103.jsonl.gz").write_bytes(bytes(corrupt))
    # Invalid-UTF-8 byte in the active log, between two valid events.
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])
    with (tmp_path / EVENT_LOG_FILENAME).open("ab") as f:
        f.write(b"\xff\xfe not valid json\n")
    rec.record("show", id="01HXYZ")

    events = list(iter_all_events(tmp_path))  # must not raise
    kinds = [e.get("kind") for e in events]
    # Valid archive + both active-log events come through despite the corrupt
    # siblings; the reader degrades per-source instead of aborting.
    assert "search" in kinds
    assert "write" in kinds and "show" in kinds


def test_iter_events_empty_when_no_log(tmp_path: Path) -> None:
    assert list(iter_events(tmp_path)) == []


# ---------------------------------------------------------------------------
# iter_events_backward — the newest-first, lazily-parsing mirror of
# iter_events, built for early-exiting consumers (the pending-token
# dedup scan). Same active-segment coverage, same per-line tolerance.
# ---------------------------------------------------------------------------


def test_iter_events_backward_yields_newest_first_across_segments(
    tmp_path: Path,
) -> None:
    """Events from every ACTIVE segment (shard files plus the legacy
    `.events.jsonl`) come back in one globally ts-descending stream —
    the forward merge mirrored. Segments are hand-built with
    interleaved DISTINCT timestamps so the expected global order is
    unambiguous (the forward-merge test above pins only per-session
    order because same-second ties are genuinely ambiguous)."""

    def _line(ts: str, eid: str) -> str:
        return json.dumps({"ts": ts, "session": "s", "kind": "write", "id": eid})

    (tmp_path / EVENT_LOG_FILENAME).write_text(
        _line("2026-01-01T00:00:01Z", "e1")
        + "\n"
        + _line("2026-01-01T00:00:04Z", "e4")
        + "\n",
        encoding="utf-8",
    )
    (tmp_path / ".events.03.jsonl").write_text(
        _line("2026-01-01T00:00:02Z", "e2")
        + "\n"
        + _line("2026-01-01T00:00:05Z", "e5")
        + "\n",
        encoding="utf-8",
    )
    (tmp_path / ".events.09.jsonl").write_text(
        _line("2026-01-01T00:00:03Z", "e3") + "\n",
        encoding="utf-8",
    )

    ids = [e["id"] for e in iter_events_backward(tmp_path)]
    assert ids == ["e5", "e4", "e3", "e2", "e1"]
    # Exact mirror of the forward merge over the same store.
    assert ids == [e["id"] for e in iter_events(tmp_path)][::-1]


def test_iter_events_backward_skips_malformed_lines(tmp_path: Path) -> None:
    """Same tolerance as the forward reader — shared via
    `_parse_event_line`: raw garbage, an invalid-UTF-8 byte, and
    valid-JSON-non-object lines are skipped, not crashed on, wherever
    they sit relative to the tail a consumer examines."""
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("write", id="01HXYZ", scopes=["tools"])
    with _live_segment(rec).open("ab") as f:
        f.write(b"not json at all\n")
        f.write(b"\xff\xfe not valid utf-8 or json\n")
        f.write(b"[1, 2, 3]\n")
        f.write(b"null\n")
    rec.record("show", id="01HXYZ")

    events = list(iter_events_backward(tmp_path))  # must not raise
    assert [e["kind"] for e in events] == ["show", "write"]


def test_iter_events_backward_empty_when_no_log(tmp_path: Path) -> None:
    assert list(iter_events_backward(tmp_path)) == []
    # Existing-but-empty segments (zero bytes, or blank lines only)
    # contribute nothing rather than crashing the merge.
    (tmp_path / EVENT_LOG_FILENAME).write_bytes(b"")
    (tmp_path / ".events.00.jsonl").write_bytes(b"\n\n")
    assert list(iter_events_backward(tmp_path)) == []


def test_iter_events_backward_parses_lazily(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The reader's whole reason to exist: a consumer that stops after
    the newest K events pays K json-parses (plus at most one merge-seed
    lookahead per active segment) — NOT one parse per line in the
    active log. Counting `_parse_event_line` calls pins this
    structurally; the seam is module-level precisely so tests can wrap
    it. Mutation property: make the parse eager (e.g. build the stream
    from a reversed `list(iter_events(root))`) and the count for K=5
    jumps to N=2000."""
    from itertools import islice

    from bettermemory import events as events_mod

    lines = [
        json.dumps(
            {
                "ts": f"2026-01-01T00:{i // 60:02d}:{i % 60:02d}Z",
                "session": "s",
                "kind": "write",
                "id": f"e{i}",
            }
        )
        for i in range(2000)
    ]
    (tmp_path / EVENT_LOG_FILENAME).write_text(
        "\n".join(lines) + "\n", encoding="utf-8"
    )

    parses = 0
    real_parse = events_mod._parse_event_line

    def _counting_parse(raw: bytes) -> dict[str, Any] | None:
        nonlocal parses
        parses += 1
        return real_parse(raw)

    monkeypatch.setattr(events_mod, "_parse_event_line", _counting_parse)

    tail = list(islice(iter_events_backward(tmp_path), 5))
    assert [e["id"] for e in tail] == ["e1999", "e1998", "e1997", "e1996", "e1995"]
    assert parses <= 5 + 2, (
        f"backward reader parsed {parses} of 2000 lines for a 5-event tail; "
        "the lazy per-line parse regressed to an eager pre-parse"
    )


# ---------------------------------------------------------------------------
# Disabled mode
# ---------------------------------------------------------------------------


def test_disabled_recorder_writes_nothing(tmp_path: Path) -> None:
    rec = Recorder(root=tmp_path, session_id="sess_test", enabled=False)
    rec.record("write", id="01HXYZ", scopes=["tools"])
    rec.record("search", query="anything")

    log_path = tmp_path / EVENT_LOG_FILENAME
    assert not log_path.exists()
    assert list(iter_events(tmp_path)) == []


def test_disabled_recorder_does_not_create_directory(tmp_path: Path) -> None:
    """If telemetry is off, we shouldn't even materialize the dir."""
    target = tmp_path / "nonexistent"
    Recorder(root=target, session_id="sess_test", enabled=False)
    assert not target.exists()


# ---------------------------------------------------------------------------
# Robustness — telemetry failures must not propagate
# ---------------------------------------------------------------------------


def test_record_swallows_filesystem_errors(tmp_path: Path) -> None:
    """If the disk write itself fails, record() must not raise — telemetry is
    a side channel, never a tool blocker."""
    rec = Recorder(root=tmp_path, session_id="sess_test")

    # Force an OSError on open() inside record().
    real_open = Path.open

    def boom(self, *args, **kwargs):
        if self.name == EVENT_LOG_FILENAME:
            raise OSError("simulated disk failure")
        return real_open(self, *args, **kwargs)

    with patch.object(Path, "open", boom):
        # Should not raise.
        rec.record("write", id="01HXYZ", scopes=["tools"])


def test_record_handles_unserializable_field_via_default(tmp_path: Path) -> None:
    """`json.dumps(..., default=str)` means odd objects don't crash record()."""
    rec = Recorder(root=tmp_path, session_id="sess_test")

    class Weird:
        def __str__(self) -> str:
            return "<weird>"

    rec.record("write", odd=Weird())
    events = list(iter_events(tmp_path))
    assert events[0]["odd"] == "<weird>"


# ---------------------------------------------------------------------------
# Rotation
# ---------------------------------------------------------------------------


def test_rotation_archives_when_max_bytes_exceeded(tmp_path: Path) -> None:
    # Tiny max_bytes so a single write trips it after one prior write.
    rec = Recorder(root=tmp_path, session_id="sess_test", max_bytes=200)
    # First write fills well under 200 bytes. Active log present, no archive.
    rec.record("write", id="01HXYZ", scopes=["tools"])
    assert rec.path.stat().st_size > 0  # this session's active shard
    archives_before = list(tmp_path.glob(".events-*.jsonl.gz"))
    assert archives_before == []

    # Pad a few writes so the file crosses 200 bytes — the *next* record()
    # should rotate it.
    for i in range(20):
        rec.record(
            "write",
            id=f"01HXYZ{i:03d}",
            scopes=["tools"],
            note="filler text to push the log past the threshold",
        )

    archives_after = list(tmp_path.glob(".events-*.jsonl.gz"))
    assert len(archives_after) >= 1, "rotation should have produced an archive"

    # The archive contents are valid JSONL, gzipped.
    with gzip.open(archives_after[0], "rt", encoding="utf-8") as f:
        archived_lines = [json.loads(line) for line in f if line.strip()]
    assert all(e["kind"] == "write" for e in archived_lines)


def test_non_positive_max_bytes_never_rotates(tmp_path: Path) -> None:
    # A non-positive max_bytes must mean "never rotate". Without the guard in
    # _rotate_if_needed, `size < max_bytes` is always false for max_bytes <= 0,
    # so every append would gzip-rotate the active log (a rotation storm). The
    # loader clamps a *configured* value, but an explicitly-constructed Recorder
    # can still pass <= 0 (e.g. a programmatic embedder), so the guard lives in
    # _rotate_if_needed as well. Import the archive-name constants locally —
    # they are not part of this file's module-level import block.
    from bettermemory.events import (
        ARCHIVE_PREFIX,
        ARCHIVE_SUFFIX,
        ROTATING_SUFFIX,
    )

    for bad_cap in (0, -1, -10_000):
        root = tmp_path / f"cap_{bad_cap}"
        rec = Recorder(root=root, session_id="sess_test", max_bytes=bad_cap)
        for i in range(30):
            rec.record("write", n=i, note="filler text " * 20)
        # No gzip archives and no in-flight `.rotating` holding files.
        assert list(root.glob(f"{ARCHIVE_PREFIX}*{ARCHIVE_SUFFIX}")) == []
        assert list(root.glob(f"*{ROTATING_SUFFIX}")) == []
        # Every event stayed in the single active log — none lost to rotation.
        events = list(iter_events(root))
        assert len(events) == 30
        assert sorted(e["n"] for e in events) == list(range(30))


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="fcntl.F_GETFL / O_ACCMODE are POSIX-only; the fsync-ordering "
    "invariant is structurally moot on Windows because the underlying "
    "fcntl-based fd-mode introspection isn't available",
)
def test_rotation_fsyncs_archive_after_gzip_trailer_is_flushed(
    tmp_path: Path,
) -> None:
    """Pin the fsync ordering: the archive fsync must run AFTER the
    `gzip.open(...) as dst` block exits, because the gzip trailer
    (CRC32 + ISIZE) is written by `GzipFile.close()` at `with` exit. If
    the fsync runs from inside the `with` block, only the body bytes
    get pushed to disk; a crash after the unlink could leave a
    body-only archive that `gzip.open` rejects on read with a CRC
    error.

    The structural assertion: at fsync time, the fd's open mode is
    `O_RDONLY` (the file was re-opened to fsync the trailer-inclusive
    bytes), not the write fd of an active GzipFile. Before the fix,
    the fsync ran on the write fd from inside the `with` block; after,
    it runs on a fresh read fd opened against the closed-and-flushed
    archive."""
    # POSIX-only imports. The `sys.platform` narrowing is what tells
    # mypy not to type-check this branch on Windows — without it,
    # strict mode flags `fcntl.fcntl`, `fcntl.F_GETFL`, and
    # `os.O_ACCMODE` as missing attributes on the win32 stubs. The
    # outer `skipif` already guarantees the test is skipped on
    # Windows; the narrowing is purely for the type checker.
    if sys.platform == "win32":  # pragma: no cover - skipped on Windows
        return
    import fcntl
    import os

    from bettermemory import events as events_mod

    fsync_modes: list[int] = []
    # events_mod re-exports fsync_file from _fsutil but doesn't list it
    # in `__all__` (it's an implementation detail). getattr keeps mypy
    # off the attr-defined complaint without polluting the public surface.
    real_fsync_file = getattr(events_mod, "fsync_file")

    def hooked_fsync_file(fd: int) -> None:
        # F_GETFL returns the access-mode flags. O_RDONLY = 0,
        # O_WRONLY = 1, O_RDWR = 2 — a write fd from gzip.open(...,
        # "wb") would be O_WRONLY or O_RDWR; a read fd from
        # archive.open("rb") is O_RDONLY. The masking against O_ACCMODE
        # isolates the access-mode bits from the rest of the flag set.
        flags = fcntl.fcntl(fd, fcntl.F_GETFL)
        fsync_modes.append(flags & os.O_ACCMODE)
        real_fsync_file(fd)

    with patch.object(events_mod, "fsync_file", hooked_fsync_file):
        rec = Recorder(root=tmp_path, session_id="sess_trailer", max_bytes=200)
        rec.record("write", id="01HXYZ", scopes=["tools"])
        # Pad past the 200-byte threshold to trigger rotation. Mirror
        # the existing rotation-archives test's loop so the trigger
        # shape is identical.
        for i in range(20):
            rec.record(
                "write",
                id=f"01HXYZ{i:03d}",
                scopes=["tools"],
                note="filler text to push the log past the threshold",
            )

    archives = sorted(tmp_path.glob(".events-*.jsonl.gz"))
    assert archives, "rotation should have produced at least one archive"

    # `fsync_modes` should contain at least one O_RDONLY entry — that's
    # the rotation's archive fsync, structurally proving it happened
    # against a fresh read fd opened after gzip.close() wrote the
    # trailer. The per-append fsyncs (line 135) are also captured here;
    # those go through the same hook on an O_RDWR fd. The presence of
    # the O_RDONLY entry is the load-bearing signal.
    assert os.O_RDONLY in fsync_modes, (
        "rotation fsync should run on a read-only fd opened against the "
        "fully-closed archive — fsync_modes only contains write modes, "
        "which means the fsync still races the gzip trailer write: "
        f"{fsync_modes}"
    )

    # And the archive round-trips as a valid gzip stream — proves the
    # trailer was written and decodable. (Doesn't prove the fix on its
    # own; gzip in-memory close always writes a trailer. This is the
    # belt to the structural suspenders above.)
    with gzip.open(archives[0], "rt", encoding="utf-8") as f:
        decoded = [json.loads(line) for line in f if line.strip()]
    assert decoded, "archive should decode to at least one event"


def test_record_fsyncs_dir_on_first_write(tmp_path: Path) -> None:
    """First write of a fresh event log must fsync the parent directory
    so the new dirent survives power loss.

    POSIX does not guarantee a freshly-created dirent is durable without
    an explicit `fsync` on the parent directory fd — the file's own
    bytes can land while the directory entry listing the file stays in
    page-cache. The audit-loop tick-10 fix adds a `fsync_dir(self.root)`
    call right after the chmod inside the `first_write` branch; this
    pin proves the call lands on first write and only on first write.

    Mirrors the rotation-fsync test's mock pattern: patch `fsync_dir`
    in the `events` module namespace and observe call counts.
    """
    from bettermemory import events as events_mod

    dir_fsync_calls: list[Path] = []
    real_fsync_dir = getattr(events_mod, "fsync_dir")

    def hooked_fsync_dir(path: Path) -> None:
        dir_fsync_calls.append(Path(path))
        real_fsync_dir(path)

    with patch.object(events_mod, "fsync_dir", hooked_fsync_dir):
        rec = Recorder(root=tmp_path, session_id="sess_first_write")
        rec.record("write", id="01HXYZ", scopes=["tools"])

    # First-write fsync_dir must have run, with self.root as the target.
    # Other call sites (rotation paths) don't fire on a single write that
    # doesn't trip max_bytes, so this whole list belongs to the first-
    # write branch under test.
    assert dir_fsync_calls == [tmp_path], (
        f"expected exactly one fsync_dir(self.root) on first write, "
        f"got: {dir_fsync_calls}"
    )


def test_record_does_not_fsync_dir_on_subsequent_writes(tmp_path: Path) -> None:
    """Regression pin: subsequent writes append to an existing dirent
    and don't need re-syncing. fsync_dir is a measurable cost (one
    extra syscall per event); doing it on every append would double
    the fsync overhead for no durability gain past the first write.

    Pre-pin, a tempting "always fsync dir, just to be safe" refactor
    would silently re-introduce that overhead.
    """
    from bettermemory import events as events_mod

    dir_fsync_calls: list[Path] = []
    real_fsync_dir = getattr(events_mod, "fsync_dir")

    def hooked_fsync_dir(path: Path) -> None:
        dir_fsync_calls.append(Path(path))
        real_fsync_dir(path)

    with patch.object(events_mod, "fsync_dir", hooked_fsync_dir):
        rec = Recorder(root=tmp_path, session_id="sess_followup")
        rec.record("write", id="01HXYZ0", scopes=["tools"])
        first_count = len(dir_fsync_calls)
        # Several follow-up writes within the same log, well under
        # max_bytes so no rotation fires.
        for i in range(1, 5):
            rec.record("write", id=f"01HXYZ{i}", scopes=["tools"])

    # Only the first write fsync'd the dir; the four follow-ups did not.
    assert first_count == 1, f"expected 1 first-write fsync, got {first_count}"
    assert len(dir_fsync_calls) == first_count, (
        f"subsequent writes must not fsync the dir; "
        f"first_count={first_count}, total={len(dir_fsync_calls)}, "
        f"calls={dir_fsync_calls}"
    )


def test_rotation_collision_uses_session_suffix(tmp_path: Path) -> None:
    """Many rotations in the same UTC second mustn't clobber each other —
    the collision counter should ensure every archive name is unique."""
    rec = Recorder(root=tmp_path, session_id="sess_collision", max_bytes=80)
    # Tiny max_bytes means almost every write triggers a rotation.
    for i in range(40):
        rec.record("write", id=f"01HXYZ{i:03d}", scopes=["tools"])

    # iter_all_events covers archives + active in chronological order.
    # Every event must be present somewhere — no overwrites allowed.
    all_events = list(iter_all_events(tmp_path))
    assert len(all_events) == 40
    ids = [e["id"] for e in all_events]
    assert ids == [f"01HXYZ{i:03d}" for i in range(40)]

    # And every archive is itself non-empty.
    archives = sorted(tmp_path.glob(".events-*.jsonl.gz"))
    assert archives, "expected at least one rotation"
    for archive in archives:
        with gzip.open(archive, "rt", encoding="utf-8") as f:
            lines = [line for line in f if line.strip()]
        assert lines


# ---------------------------------------------------------------------------
# iter_all_events: archives + active in chronological order
# ---------------------------------------------------------------------------


def test_iter_all_events_reads_archives_then_active(tmp_path: Path) -> None:
    # First batch: small max_bytes triggers rotation.
    rec = Recorder(root=tmp_path, session_id="sess_test", max_bytes=120)
    for i in range(15):
        rec.record("write", id=f"01HXYZ{i:03d}", scopes=["tools"])

    # The active log holds the tail; the archive(s) hold older events.
    all_events = list(iter_all_events(tmp_path))
    assert len(all_events) == 15
    # Order: archived events come first (older), active events last.
    ids = [e["id"] for e in all_events]
    assert ids == [f"01HXYZ{i:03d}" for i in range(15)]


def test_iter_all_events_handles_no_logs(tmp_path: Path) -> None:
    assert list(iter_all_events(tmp_path)) == []


def test_iter_all_events_handles_missing_root(tmp_path: Path) -> None:
    """Root dir doesn't exist — defensive return."""
    target = tmp_path / "ghost"
    assert list(iter_all_events(target)) == []


# ---------------------------------------------------------------------------
# Concurrency-ish: two recorders pointed at the same dir don't interleave
# corrupt lines (file locking does its job).
# ---------------------------------------------------------------------------


# ---------------------------------------------------------------------------
# Privacy: query / probe_query redaction. Default since 2.6.8 is to
# replace the verbatim text with `{"hash", "preview", "len"}` so a secret
# pasted into a search doesn't land on disk. Verbatim mode opts back in
# via `Recorder(log_queries_verbatim=True)`.
# ---------------------------------------------------------------------------


# Closed-protocol pin for the field-name whitelist consumed by
# `_redact_event_fields` at `events.py:145`. `_REDACTED_TEXT_FIELDS`
# (`events.py:51`, frozenset of `{"query", "probe_query"}`) names every
# event-field whose value is treated as model/user-typed free text and
# replaced with a `{"hash", "preview", "len"}` redaction before the
# event hits the JSONL log. A silent addition of a new recorder field
# name (e.g. a hypothetical `prompt` field on some new event kind)
# without a matching entry in this frozenset would silently leak
# verbatim values to disk — the very thing the 2.6.8 default-redact
# switch exists to prevent. A silent deletion would un-redact the
# affected field, also silently. The existing
# `test_record_redacts_query_by_default` / `test_record_redacts_
# probe_query_field` tests cover the two current members per-name
# (they'd fail if either name dropped out) but neither imports the
# frozenset, so an addition couldn't be caught.
#
# The hardcoded tuple is alphabetised and NOT derived from the source
# set — derivation would silently shrink the expected list when the
# source shrinks, defeating the deletion guard. Mirrors the
# `_EXPECTED_USE_OUTCOMES` shape (db81630) on the privacy surface.
#
# Negative-control: adding `"bogus"` to `_REDACTED_TEXT_FIELDS` fails
# `test_redacted_text_fields_match_frozenset` (set inequality). Revert
# restores green.
_EXPECTED_REDACTED_TEXT_FIELDS: tuple[str, ...] = ("probe_query", "query")


def test_redacted_text_fields_match_frozenset() -> None:
    """Guard so additions to ``_REDACTED_TEXT_FIELDS`` (the closed-protocol
    field-name whitelist consumed by ``_redact_event_fields``) are
    mirrored in the hardcoded ``_EXPECTED_REDACTED_TEXT_FIELDS`` tuple
    — otherwise a new free-text recorder field could ship without
    redaction coverage, silently leaking verbatim values (possibly
    carrying secrets) into the JSONL event log. Mirrors
    ``test_use_outcomes_match_frozenset`` in
    ``tests/test_server_record_use_provenance.py`` — same closed-protocol
    addition-guard pattern on the privacy surface."""
    assert set(_EXPECTED_REDACTED_TEXT_FIELDS) == set(_REDACTED_TEXT_FIELDS)


# Ordered-tuple pin for the secret-shape patterns consumed by
# `_strip_known_secrets` at `events.py:87`. `_SECRET_PATTERNS`
# (`events.py:69`, `tuple[tuple[re.Pattern[str], str], ...]`) carries
# ordered `(regex, marker)` pairs that the stripper applies in tuple
# order via `pattern.sub(replacement, text)`. ORDER IS LOAD-BEARING:
# the comment at `events.py:66-68` documents that the more-specific
# Anthropic pattern `\bsk-ant-…\b` MUST run before the generic
# OpenAI `\bsk-…\b` pattern, otherwise the latter swallows `sk-ant-…`
# tokens and labels them as `[REDACTED:openai-key]` (a downstream
# log-correlation bug — the marker label is the contract with any
# triage tooling that bucketises redactions by provider). A silent
# insertion of an over-broad pattern between two specific siblings
# would also let entropy leak into the 32-char preview window.
#
# Contrast with the basic-shape membership guards landed in bde7602
# (`_REDACTED_TEXT_FIELDS`, `_PLACEHOLDER_PREFIXES`, `_INDEX_FILENAMES`):
# those use `set(...) == set(...)` because order isn't load-bearing
# for `in`-membership. This guard uses *tuple* equality because the
# precedence between members IS load-bearing — a silent reorder would
# pass a set-equality assertion while corrupting the precedence the
# `events.py:66-68` comment documents. Tuple equality catches
# additions, deletions, AND reorders in one assertion. The pattern
# regexes themselves intentionally aren't pinned — they're easier to
# read and review in the source than reflected in a test mirror, and
# the existing `test_strip_known_secrets_*` cases below exercise
# each pattern's substitution surface. The labels are what downstream
# log-correlation tooling keys on, so they're the load-bearing
# half of each tuple.
#
# A future contributor reordering for performance must update both
# the source tuple AND this expected tuple. Treat any drift between
# them as a deliberate decision requiring a CHANGELOG note plus a
# scan of any log-aggregation pipeline that buckets by marker label.
#
# Negative-control: swapping the anthropic-key and openai-key labels
# in `_SECRET_PATTERNS` (mimicking a "performance" reorder that puts
# the more common provider first) fails
# `test_secret_pattern_labels_match_expected_in_order` (tuple
# inequality). Revert restores green.
_EXPECTED_SECRET_PATTERN_LABELS: tuple[str, ...] = (
    "[REDACTED:anthropic-key]",
    "[REDACTED:openai-key]",
    "[REDACTED:github-token]",
    "[REDACTED:github-pat]",
    "[REDACTED:aws-access-key]",
)


def test_secret_pattern_labels_match_expected_in_order() -> None:
    """Guard so additions, deletions, AND reorders of ``_SECRET_PATTERNS``
    (the ordered-tuple secret-shape strip-list consumed by
    ``_strip_known_secrets``) are caught — uses *tuple* equality
    rather than set equality because order is load-bearing.

    The comment at ``events.py:66-68`` documents that the more
    specific Anthropic ``sk-ant-…`` pattern MUST run before the
    generic OpenAI ``sk-…`` pattern; a silent reorder would label
    Anthropic keys as ``[REDACTED:openai-key]`` in the JSONL event
    log, corrupting any downstream log-aggregation tooling that
    buckets redactions by provider. The labels (the second tuple
    member of each pair) are the load-bearing identifiers; the
    regexes are reviewed at the source. A future contributor
    reordering this tuple for performance must update both the
    source AND this expected tuple in the same commit."""
    actual = tuple(label for _, label in _SECRET_PATTERNS)
    assert actual == _EXPECTED_SECRET_PATTERN_LABELS


def test_record_redacts_query_by_default(tmp_path: Path) -> None:
    rec = Recorder(root=tmp_path, session_id="sess_test")  # default: redact
    # Query longer than the 32-char preview so the secret tail lands
    # entirely outside the preserved prefix.
    query = "look up how I configure key=sk-very-secret-tail-bytes-here"
    rec.record("search", query=query)

    events = list(iter_events(tmp_path))
    assert len(events) == 1
    q = events[0]["query"]
    assert isinstance(q, dict)
    # First 32 chars survive for triage; the rest does not.
    assert q["preview"] == query[:32]
    assert q["len"] == len(query)
    assert len(q["hash"]) == 16
    # The full query is not recoverable from the on-disk event log —
    # the bytes that lived past the preview are gone. Read the session's
    # active shard file (`rec.path`), where the event actually landed.
    line = rec.path.read_text(encoding="utf-8")
    assert "sk-very-secret-tail-bytes-here" not in line


def test_record_keeps_query_verbatim_when_opted_in(tmp_path: Path) -> None:
    rec = Recorder(root=tmp_path, session_id="sess_test", log_queries_verbatim=True)
    rec.record("search", query="kubernetes networking")
    events = list(iter_events(tmp_path))
    assert events[0]["query"] == "kubernetes networking"


def test_record_redacts_probe_query_field(tmp_path: Path) -> None:
    """`probe_query` lives on `search_miss` events. Same redaction
    treatment as `query` — the field name is in `_REDACTED_TEXT_FIELDS`."""
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("search_miss", probe_query="how do I X")
    events = list(iter_events(tmp_path))
    assert isinstance(events[0]["probe_query"], dict)
    assert events[0]["probe_query"]["preview"] == "how do I X"


def test_record_redaction_correlates_repeated_queries(tmp_path: Path) -> None:
    """A repeated query lands with the same hash even though the text
    is gone — gives downstream analytics a correlation handle."""
    rec = Recorder(root=tmp_path, session_id="sess_test")
    rec.record("search", query="X")
    rec.record("search", query="Y")
    rec.record("search", query="X")
    events = list(iter_events(tmp_path))
    assert events[0]["query"]["hash"] == events[2]["query"]["hash"]
    assert events[0]["query"]["hash"] != events[1]["query"]["hash"]


def test_redact_query_strips_known_token_shapes(tmp_path: Path) -> None:
    """The 32-char preview can capture entire short secrets (a GitHub
    PAT, AWS access key, OpenAI / Anthropic key prefix). `redact_query`
    pattern-strips known secret shapes BEFORE truncating so the
    preview never carries a partial high-entropy token.

    Defense-in-depth: the event log is local `0o600`, but logs
    occasionally leave that perimeter (an attached `bettermemory eval`
    export, a shared transcript, a bug report).
    """
    from bettermemory.events import redact_query

    # Realistic-shape secret samples (NOT real credentials). Each
    # entry: (raw query, regex marker that must appear, original
    # secret substring that must NOT appear in the preview).
    cases = [
        # Anthropic — `sk-ant-` prefix, must be caught BEFORE the
        # generic `sk-` pattern so the marker is the specific one.
        (
            "key sk-ant-abc1234567890defghijklmnopqrstuv tail",
            "[REDACTED:anthropic-key]",
            "sk-ant-abc1234567890defghijklmnopqrstuv",
        ),
        # OpenAI — generic `sk-…` (no `ant-` segment). 48-char body.
        (
            "key sk-abc123def456ghi789jkl012mno345pqr678stu901vwx234 tail",
            "[REDACTED:openai-key]",
            "sk-abc123def456ghi789jkl012mno345pqr678stu901vwx234",
        ),
        # GitHub classic PAT.
        (
            "header ghp_abcdefghijklmnopqrstuvwxyz0123456789 done",
            "[REDACTED:github-token]",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        ),
        # GitHub fine-grained PAT.
        (
            "header github_pat_abcdefghijklmnopqrstuv done",
            "[REDACTED:github-pat]",
            "github_pat_abcdefghijklmnopqrstuv",
        ),
        # AWS access key — exactly 20 chars total (`AKIA` + 16).
        (
            "creds AKIAIOSFODNN7EXAMPLE tail",
            "[REDACTED:aws-access-key]",
            "AKIAIOSFODNN7EXAMPLE",
        ),
    ]

    for raw, marker, secret in cases:
        out = redact_query(raw)
        # The marker must appear in the preview AND the secret must
        # be gone — pattern-strip runs before the 32-char truncation
        # so both invariants hold on the same value.
        assert marker in out["preview"], (
            f"missing marker {marker!r} in preview {out['preview']!r}"
        )
        assert secret not in out["preview"], (
            f"secret {secret!r} leaked into preview {out['preview']!r}"
        )
        # The pre-strip length is retained — downstream triage can
        # still see "this query was 87 chars" without seeing what
        # those chars were.
        assert out["len"] == len(raw)

    # The change is additive, not breaking: a non-secret query still
    # produces the original 32-char preview behavior.
    benign = "look up how I configure kubernetes networking on raspberry pi"
    out = redact_query(benign)
    assert out["preview"] == benign[:32]
    assert out["len"] == len(benign)
    assert len(out["hash"]) == 16


# ---------------------------------------------------------------------------
# Rotation crash recovery: the .rotating/.gz.tmp two-phase rename should
# leave the reader with each event counted exactly once regardless of
# where a crash lands. The fix replaces the pre-2.6.8 "compress in place
# then unlink source" sequence, which could leave both files present
# after a crash between the gzip-close and the unlink — readers would
# see the events twice in `iter_all_events`.
# ---------------------------------------------------------------------------


def _seed_with_pending_rotation(tmp_path: Path) -> Path:
    """Build a `.rotating` orphan with no matching archive.

    Simulates a crash mid-rotation: the active log was renamed to its
    `.rotating` holding name (step 1 of the new rotation sequence) but
    the gzip step (step 3) never finished, so no `.gz` exists.
    """
    rotating = tmp_path / ".events-20300101T000000Z.jsonl.rotating"
    rotating.write_text(
        '{"ts":"2030-01-01T00:00:00Z","session":"sess_x","kind":"write","id":"RECOVER1"}\n'
        '{"ts":"2030-01-01T00:00:01Z","session":"sess_x","kind":"write","id":"RECOVER2"}\n',
        encoding="utf-8",
    )
    return rotating


def test_iter_all_events_yields_orphan_rotating_when_no_archive(
    tmp_path: Path,
) -> None:
    """A `.rotating` file with no matching archive carries the only
    copy of those events — the reader must include it."""
    _seed_with_pending_rotation(tmp_path)
    events = list(iter_all_events(tmp_path))
    ids = [e["id"] for e in events]
    assert ids == ["RECOVER1", "RECOVER2"]


def test_iter_all_events_skips_orphan_rotating_when_archive_exists(
    tmp_path: Path,
) -> None:
    """If a `.rotating` file and its matching archive both exist, the
    archive is canonical — yielding both would double-count events.
    Pre-2.6.8 the rotate path could leave both present after a crash;
    the reader must defend against double-counting at read time."""
    rotating = _seed_with_pending_rotation(tmp_path)
    archive = rotating.with_name(rotating.name.replace(".rotating", ".gz"))
    # Build a gzipped archive with the same contents.
    with gzip.open(archive, "wb") as gz:
        gz.write(rotating.read_bytes())

    events = list(iter_all_events(tmp_path))
    ids = [e["id"] for e in events]
    assert ids == ["RECOVER1", "RECOVER2"]  # once, not twice


def test_rotation_recovers_orphan_rotating_into_archive(tmp_path: Path) -> None:
    """The next rotation cycle picks up an orphan `.rotating` and finishes
    compressing it. After recovery the orphan is gone and the archive
    contains its events."""
    _seed_with_pending_rotation(tmp_path)
    rec = Recorder(root=tmp_path, session_id="sess_recover", max_bytes=80)
    # A single small write would normally not trigger rotation; pad past
    # the threshold so `_rotate_if_needed` runs. The recovery sweep
    # happens unconditionally at the top of that call.
    for i in range(8):
        rec.record("write", id=f"NEW{i}", note="filler to push past threshold")

    orphans = list(tmp_path.glob(".events-*.jsonl.rotating"))
    assert orphans == [], "orphan .rotating should be recovered"

    # The originally-orphaned events plus the new events all appear once
    # via iter_all_events.
    events = list(iter_all_events(tmp_path))
    ids = [e["id"] for e in events]
    assert ids.count("RECOVER1") == 1
    assert ids.count("RECOVER2") == 1
    assert "NEW0" in ids


# ---------------------------------------------------------------------------
# iter_events_window: window-aware read that survives one mid-window rotation.
# Rotation archives the ENTIRE active log at a size boundary independent of
# turn boundaries; a windowed consumer (the silent-miss probe's retrieval
# shield) reading the active log alone silently loses every event that
# rotated out mid-window. The window reader prepends the newest rotated
# segment when the active log doesn't cover the window — and ONLY then.
# ---------------------------------------------------------------------------


def _window_ts(now: datetime, *, seconds_ago: int) -> str:
    return (now - timedelta(seconds=seconds_ago)).isoformat().replace("+00:00", "Z")


def _window_now() -> datetime:
    return datetime(2026, 6, 1, 12, 0, 0, tzinfo=timezone.utc)


def _write_window_active(tmp_path: Path, rows: list[dict[str, object]]) -> None:
    (tmp_path / EVENT_LOG_FILENAME).write_text(
        "".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8"
    )


def _write_window_archive(
    tmp_path: Path, name: str, rows: list[dict[str, object]]
) -> Path:
    archive = tmp_path / name
    archive.write_bytes(
        gzip.compress("".join(json.dumps(r) + "\n" for r in rows).encode("utf-8"))
    )
    return archive


def test_iter_events_window_includes_archive_when_active_is_young(
    tmp_path: Path,
) -> None:
    """Mid-window rotation: the active log's oldest event is younger than
    the window start, so events from just before the rotation live only
    in the archive — the window reader must surface them, archive first
    (chronological, matching iter_all_events)."""
    now = _window_now()
    _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "ARCH"}],
    )
    _write_window_active(
        tmp_path,
        [{"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "ACT"}],
    )
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["ARCH", "ACT"]


def test_iter_events_window_skips_archive_when_active_covers_window(
    tmp_path: Path,
) -> None:
    """No double-read: when the active log's oldest event predates the
    window start, the active log alone covers the window — the archive
    must NOT be opened (its events would be stale duplicates from the
    consumer's perspective, and the read would pay gzip cost on every
    call forever after the first rotation)."""
    now = _window_now()
    _write_window_archive(
        tmp_path,
        ".events-20260601T110000Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=3000), "kind": "search", "id": "ARCH"}],
    )
    _write_window_active(
        tmp_path,
        [
            {"ts": _window_ts(now, seconds_ago=700), "kind": "write", "id": "OLD"},
            {"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "NEW"},
        ],
    )
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["OLD", "NEW"]


def test_iter_events_window_missing_or_empty_active_includes_archive(
    tmp_path: Path,
) -> None:
    """A just-rotated (missing or empty) active log can't cover any
    window — the newest archive is the only source for the window's
    events."""
    now = _window_now()
    _write_window_archive(
        tmp_path,
        ".events-20260601T115900Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=30), "kind": "search", "id": "ARCH"}],
    )
    # Missing active log.
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["ARCH"]
    # Empty active log (rotation renamed it away; no append yet).
    (tmp_path / EVENT_LOG_FILENAME).write_text("", encoding="utf-8")
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["ARCH"]


def test_iter_events_window_reads_only_the_newest_archive(tmp_path: Path) -> None:
    """One segment is the documented bound: only the NEWEST archive is
    prepended. Older archives are beyond a single rotation's reach and
    reading them would turn the windowed read back into the full-history
    `iter_all_events` cost."""
    import os

    now = _window_now()
    older = _write_window_archive(
        tmp_path,
        ".events-20260601T110000Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=3000), "kind": "search", "id": "OLDARCH"}],
    )
    newer = _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "NEWARCH"}],
    )
    # Pin mtimes so `_archive_sort_key`'s primary key is deterministic
    # regardless of how fast the two writes landed.
    os.utime(older, (1_000_000, 1_000_000))
    os.utime(newer, (2_000_000, 2_000_000))
    _write_window_active(
        tmp_path,
        [{"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "ACT"}],
    )
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["NEWARCH", "ACT"]


def test_iter_events_window_reads_orphan_rotating_segment(tmp_path: Path) -> None:
    """A rotation that crashed before compression leaves the events' only
    copy in the `.rotating` holding file — the window reader must treat
    it as the newest segment. When a matching archive DOES exist the
    archive is canonical and the holding file is skipped (no
    double-count), mirroring iter_all_events."""
    now = _window_now()
    rotating = tmp_path / ".events-20260601T115500Z.jsonl.rotating"
    rotating.write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "ROT"}
        )
        + "\n",
        encoding="utf-8",
    )
    _write_window_active(
        tmp_path,
        [{"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "ACT"}],
    )
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["ROT", "ACT"]

    # Matching archive lands (recovery completed): the archive is
    # canonical; the same events must not be yielded twice.
    _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "ROT"}],
    )
    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["ROT", "ACT"]


def test_iter_events_window_sees_events_across_a_real_rotation(
    tmp_path: Path,
) -> None:
    """End-to-end through the real rotation machinery: record a search,
    trip a rotation (max_bytes=1 rotates the non-empty active log before
    the next append), and confirm the windowed read still returns both
    events exactly once — the active-log-only read loses the first."""
    Recorder(root=tmp_path, session_id="sess_rot").record("search", id="BEFORE")
    Recorder(root=tmp_path, session_id="sess_rot", max_bytes=1).record(
        "write", id="AFTER"
    )
    assert list(tmp_path.glob(".events-*.jsonl.gz")), "rotation did not fire"
    # The plain active-log read demonstrates the gap the window read closes.
    assert [e["id"] for e in iter_events(tmp_path)] == ["AFTER"]
    ids = [e["id"] for e in iter_events_window(tmp_path, 600)]
    assert ids == ["BEFORE", "AFTER"]


def test_iter_events_window_survives_rotation_between_directory_scans(
    tmp_path: Path,
) -> None:
    """A rotation landing BETWEEN the reader's two directory scans must
    not hide the events that just rotated out.

    Regression: `iter_events_window` listed the rotated candidates
    FIRST and the active segments second. A concurrent rotation's
    step-1 rename (active shard file -> `.rotating`) landing between
    those scans made the just-rotated segment invisible to that read —
    absent from the candidates (listed pre-rename) while the shard's
    fresh active segment no longer covered the window — so nothing was
    prepended and the rotated-out events vanished. Transient (the next
    call self-heals), but the concrete victim is the retrieval shield
    (`hook.run_audit` / `memory_audit_turn` run this windowed read up
    to twice per turn, and uniform crc32 striping makes shards rotate
    in phase with appends): the turn's own `search` event disappears
    and the turn re-fires as a false `search_miss`, inflating the
    published silent_miss_rate — the precise miss this reader exists to
    prevent. Active-first listing closes the interleave: step 1 renames
    (never deletes), so a rotation that removes a shard file from the
    active listing has necessarily landed its `.rotating`/archive
    before a later candidates scan.

    The race is made deterministic by tripping a REAL rotation from a
    hook on whichever of the two listing helpers runs first; asserting
    the trip fired keeps the test from passing vacuously if a refactor
    stops calling either helper.
    """
    from bettermemory import events as events_mod

    Recorder(root=tmp_path, session_id="sess_scan_race").record("search", id="BEFORE")

    real_active = events_mod._active_segments
    real_rotated = events_mod._rotated_segments
    tripped: list[bool] = []

    def _trip_rotation_once() -> None:
        if tripped:
            return
        tripped.append(True)
        # max_bytes=1: the next append rotates the existing segment
        # (rename -> gzip -> archive) and then writes to a fresh one.
        Recorder(root=tmp_path, session_id="sess_scan_race", max_bytes=1).record(
            "write", id="AFTER"
        )
        assert list(tmp_path.glob(".events-*.jsonl.gz")), "rotation did not fire"

    def hooked_active(root: Path) -> list[tuple[Path, int | None]]:
        result = real_active(root)
        _trip_rotation_once()
        return result

    def hooked_rotated(root: Path) -> list[Path]:
        result = real_rotated(root)
        _trip_rotation_once()
        return result

    with (
        patch.object(events_mod, "_active_segments", hooked_active),
        patch.object(events_mod, "_rotated_segments", hooked_rotated),
    ):
        ids = [e["id"] for e in iter_events_window(tmp_path, 600)]

    assert tripped, "the rotation trip never ran; the interleave was not exercised"
    assert ids == ["BEFORE", "AFTER"], (
        "a rotation landing between the two directory scans hid the "
        f"just-rotated events from the windowed read: {ids}"
    )


def test_iter_all_events_survives_rotation_between_directory_scans(
    tmp_path: Path,
) -> None:
    """The full-history reader has the same two-scan interleave the
    windowed reader closed: it listed the rotated segments FIRST and
    picked up the active set lazily at merge time via `iter_events`. A
    rotation's step-1 rename landing between those scans left the
    just-rotated events in neither listing — dropped from a read every
    whole-log consumer treats as complete. Active-first snapshotting,
    threaded into the merge, is the fix; the trip fires from whichever
    listing helper runs first so the test cannot pass vacuously."""
    from bettermemory import events as events_mod

    Recorder(root=tmp_path, session_id="sess_all_race").record("search", id="BEFORE")

    real_active = events_mod._active_segments
    real_rotated = events_mod._rotated_segments
    tripped: list[bool] = []

    def _trip_rotation_once() -> None:
        if tripped:
            return
        tripped.append(True)
        Recorder(root=tmp_path, session_id="sess_all_race", max_bytes=1).record(
            "write", id="AFTER"
        )
        assert list(tmp_path.glob(".events-*.jsonl.gz")), "rotation did not fire"

    def hooked_active(root: Path) -> list[tuple[Path, int | None]]:
        result = real_active(root)
        _trip_rotation_once()
        return result

    def hooked_rotated(root: Path) -> list[Path]:
        result = real_rotated(root)
        _trip_rotation_once()
        return result

    with (
        patch.object(events_mod, "_active_segments", hooked_active),
        patch.object(events_mod, "_rotated_segments", hooked_rotated),
    ):
        ids = [e["id"] for e in iter_all_events(tmp_path)]

    assert tripped, "the rotation trip never ran; the interleave was not exercised"
    assert ids == ["BEFORE", "AFTER"], (
        "a rotation landing between the two directory scans hid the "
        f"just-rotated events from the full-history read: {ids}"
    )


def test_iter_events_window_per_segment_coverage_across_shards(
    tmp_path: Path,
) -> None:
    """A busy shard's rotated-out event must still reach the window read
    even when a COLD shard holds an older event in its active segment.

    Regression (3.24.0 sharding): the rotation shield derived ONE
    `oldest_ts` from the first event of the merged active read — post-
    sharding that is the globally-oldest event across all 16 shards, not
    the oldest event of the shard that rotated. A single cold shard
    holding one stale event pins it below `cutoff`, so `oldest_ts >
    cutoff` is False and the rotated-segment prepend never fires. Shard
    files are never deleted, so after a handful of sessions nearly every
    store has such a shard and the branch is effectively DEAD. The
    victim is the retrieval shield in `handlers/audit_turn` / `hook`:
    the session's own `search` event goes invisible, the turn re-fires
    as a false `search_miss`, and the published silent_miss_rate
    inflates.

    The fix decides coverage PER SEGMENT and pairs a segment with
    rotations from its OWN shard — which is what the shard-tagged
    archive stem exists to make possible.
    """
    now = _window_now()
    # Cold shard 01: one ancient event, never rotated. Its ts is what the
    # old global `oldest_ts` latched onto.
    (tmp_path / ".events.01.jsonl").write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=100_000), "kind": "write", "id": "COLD"}
        )
        + "\n",
        encoding="utf-8",
    )
    # Busy shard 07: just rotated, so the window's `search` lives only in
    # shard 07's archive.
    _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z-s07.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "ROTATED"}],
    )
    (tmp_path / ".events.07.jsonl").write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "FRESH"}
        )
        + "\n",
        encoding="utf-8",
    )

    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert "ROTATED" in ids, (
        "the rotated segment of the shard that actually rotated must be "
        "prepended; a cold shard's stale event must not suppress it"
    )
    # And the yield is chronological across all sources.
    assert ids == ["COLD", "ROTATED", "FRESH"]


def test_iter_events_window_upgrade_path_sharded_active_untagged_archives(
    tmp_path: Path,
) -> None:
    """UPGRADE PATH: sharded active segments + UNTAGGED archives.

    Regression (introduced by the 3.26 shard-partitioned rotation
    namespace, eace517). `_newest_rotated_segment_for_shard` matched
    only candidates whose parsed shard EQUALLED the segment's, and
    deliberately refused an untagged fallback on the grounds that an
    untagged archive's shard is unknown. But that is exactly the shape
    of every store upgrading from 3.24.0/3.25.x: the active log was
    already sharded (`.events.NN.jsonl`) while rotation had not yet
    learned the `-s{NN}` tag, so every archive in the store is
    untagged. A sharded active segment could therefore never find its
    own pre-upgrade archive, and the windowed reader silently stopped
    seeing rotated history — the precise miss `iter_events_window`
    exists to prevent (the retrieval shield re-fires a turn as a false
    `search_miss`). It persisted until every pre-upgrade archive aged
    out of the store.

    Verified against the pre-eace517 module on identical on-disk state:
    it returned both ids, so this is a regression, not a pre-existing
    gap.
    """
    now = _window_now()
    # Untagged archive — the pre-upgrade rotation shape.
    _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "LEGACY"}],
    )
    # Sharded active segment — the post-upgrade write shape. No legacy
    # `.events.jsonl` exists: 3.24.0 already wrote to shards.
    (tmp_path / ".events.07.jsonl").write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "FRESH"}
        )
        + "\n",
        encoding="utf-8",
    )

    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["LEGACY", "FRESH"], (
        "a sharded active segment must fall back to UNTAGGED archives when no "
        "shard-tagged archive exists for it — otherwise a store upgrading "
        f"from 3.24.0/3.25.x loses all rotated history from the window: {ids}"
    )


def test_iter_events_window_prefers_tagged_archive_over_untagged(
    tmp_path: Path,
) -> None:
    """The untagged fallback must stay a FALLBACK. When a shard-tagged
    archive exists for the segment's own shard it is unambiguously that
    shard's history and must win, even when an untagged archive is
    newer by rotation timestamp — otherwise the fix for the upgrade
    path would splice another shard's events in ahead of the shard's
    own, re-introducing the ambiguity the tag was added to remove."""
    now = _window_now()
    _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z-s07.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "TAGGED"}],
    )
    # Untagged AND newer by filename ts — must still lose to the tagged one.
    _write_window_archive(
        tmp_path,
        ".events-20260601T115800Z.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=120), "kind": "search", "id": "UNTAGGED"}],
    )
    (tmp_path / ".events.07.jsonl").write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "FRESH"}
        )
        + "\n",
        encoding="utf-8",
    )

    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert "TAGGED" in ids, "shard 07's own tagged archive must be prepended"
    assert "UNTAGGED" not in ids, (
        "an untagged archive must not displace the shard's OWN tagged "
        f"archive — the fallback is for when no tagged one exists: {ids}"
    )


def test_iter_events_window_covers_shard_with_no_active_segment(
    tmp_path: Path,
) -> None:
    """A shard with rotated history but NO active segment on disk must
    still be attributed.

    Coverage used to be derived purely from `_active_segments(root)`, so
    a shard absent from disk was never considered and its rotated
    segment never prepended. The store-wide `if not segments:` fallback
    did NOT save it: that branch requires EVERY shard to be absent, and
    a single surviving cold shard defeats it.

    Reachable transiently — `record()` recreates a shard file only AFTER
    the rotation's gzip completes (~20ms at the 10MB default) — and
    durably after a crash mid-rotation. Pre-existing rather than
    introduced by eace517 (the pre-fix module returns the same result on
    identical state) and lossless (`iter_all_events` still reads it, and
    the gap self-heals on the shard's next write), which is why it is
    🟡 — but the windowed reader is wrong for as long as it lasts.

    The empty-file case was already covered by
    `test_iter_events_window_missing_or_empty_active_includes_archive`;
    absent-with-a-present-sibling was the untested asymmetry.
    """
    now = _window_now()
    # Cold shard 05 SURVIVES on disk with one ancient event. Its presence
    # is what makes `if not segments:` unreachable.
    (tmp_path / ".events.05.jsonl").write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=100_000), "kind": "write", "id": "COLD"}
        )
        + "\n",
        encoding="utf-8",
    )
    # Shard 03 just rotated and its active file does not exist yet, so
    # the window's `search` lives ONLY in its archive.
    _write_window_archive(
        tmp_path,
        ".events-20260601T115930Z-s03.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=30), "kind": "search", "id": "ROTATED"}],
    )
    assert not (tmp_path / ".events.03.jsonl").exists()

    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert "ROTATED" in ids, (
        "a shard with a rotated segment but no active segment has NO window "
        "coverage by definition and must prepend; deriving the shard set from "
        f"active segments alone drops it entirely: {ids}"
    )
    assert ids == ["COLD", "ROTATED"]


def test_iter_events_window_ranks_archives_by_rotation_ts_not_mtime(
    tmp_path: Path,
) -> None:
    """`_archive_sort_key` must rank by the `{ts}` in the FILENAME, not
    by mtime.

    A `.gz` archive's mtime is when COMPRESSION finished, which is not
    when rotation happened. A rotation that crashed before compression
    leaves a `.rotating` holding file; when a later rotation reclaims it
    (`_recover_orphan_rotations`) days afterwards, the resulting archive
    gets a recovery-time mtime and ranks as the NEWEST segment in the
    store. The window reader then prepends ancient history in place of
    the events that actually rotated out of the window. The filename
    `{ts}` is stamped at rotation step 1, before any crash window opens,
    and `_parse_rotated_name` already returns it — the old key parsed it
    and threw it away.
    """
    import os

    now = _window_now()
    ancient = _write_window_archive(
        tmp_path,
        ".events-20200101T000000Z-s03.jsonl.gz",
        [{"ts": "2020-01-01T00:00:00Z", "kind": "search", "id": "ANCIENT"}],
    )
    recent = _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z-s03.jsonl.gz",
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "RECENT"}],
    )
    # The 2020 rotation crashed pre-compression and was recovered only
    # now, so its mtime is the NEWEST in the store while its true
    # rotation time is the oldest.
    os.utime(recent, (1_000_000_000, 1_000_000_000))
    os.utime(ancient, (2_000_000_000, 2_000_000_000))
    (tmp_path / ".events.03.jsonl").write_text(
        json.dumps(
            {"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "FRESH"}
        )
        + "\n",
        encoding="utf-8",
    )

    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["RECENT", "FRESH"], (
        "the newest rotated segment must be chosen by the rotation timestamp "
        "in the filename; ranking by mtime lets a late-recovered ancient "
        f"archive masquerade as the newest and displace real history: {ids}"
    )


# ---------------------------------------------------------------------------
# Same-UTC-second segment ordering
#
# Below the `{ts}` the archive naming carries no cross-session ordering
# information, so segments that rotated in one second must be separated
# on evidence rather than alphabetically. The two archives
# `_write_same_second_pair` builds — `-s03-zzz` written FIRST,
# `-s03-aaa` written SECOND — are the shape that
# `test_two_sessions_on_one_shard_collide_on_the_parsed_write_order`
# proves real rotation produces, with the names chosen so that an
# alphabetical tiebreak is not merely arbitrary but backwards.
# ---------------------------------------------------------------------------


_SAME_SECOND_STEM = ".events-20260601T115500Z-s03"


def _write_same_second_pair(
    tmp_path: Path,
    earlier_rows: list[dict[str, object]],
    later_rows: list[dict[str, object]],
) -> tuple[Path, Path]:
    """Two shard-03 archives stamped with the SAME rotation second whose
    names sort opposite to the order they were written in."""
    import os

    earlier = _write_window_archive(
        tmp_path, f"{_SAME_SECOND_STEM}-zzz.jsonl.gz", earlier_rows
    )
    later = _write_window_archive(
        tmp_path, f"{_SAME_SECOND_STEM}-aaa.jsonl.gz", later_rows
    )
    os.utime(earlier, ns=(1_000_000_000_000_000_000, 1_000_000_000_000_000_000))
    os.utime(later, ns=(2_000_000_000_000_000_000, 2_000_000_000_000_000_000))
    return earlier, later


def test_same_second_archives_collide_on_the_parsed_write_order(
    tmp_path: Path,
) -> None:
    """The premise of the two tests below: these names are genuinely
    indistinguishable to the name-only key, so the tiebreak decides."""
    from bettermemory.events import _archive_sort_key, _parse_rotated_name

    earlier, later = _write_same_second_pair(tmp_path, [], [])
    assert _parse_rotated_name(earlier.name) == _parse_rotated_name(later.name), (
        "the pair must agree on (ts, shard, write order) or the tiebreak is "
        "never reached and these tests prove nothing"
    )
    # ...and the name tiebreak ranks them backwards relative to the order
    # they were written in.
    assert _archive_sort_key(later) < _archive_sort_key(earlier)


def test_iter_events_window_prepends_the_later_of_two_same_second_segments(
    tmp_path: Path,
) -> None:
    """Same `{ts}`, same parsed write order: the segment written LAST
    must be the one prepended.

    Two sessions striping onto one shard produce this pair — once
    `{ts}-s{NN}` is taken, the next rotation from each session claims
    `{ts}-s{NN}-{its own id}`, and all of those parse to the same
    in-second index. `_archive_sort_key`
    then fell through to comparing the session ids ALPHABETICALLY,
    which is fixed per pair of sessions and unrelated to which rotated
    first. `iter_events_window` prepends exactly one segment per shard,
    so naming the wrong one newest drops the events it exists to
    recover — silently, and for that pair of sessions every time.
    """
    now = _window_now()
    _write_same_second_pair(
        tmp_path,
        [{"ts": _window_ts(now, seconds_ago=400), "kind": "search", "id": "EARLIER"}],
        [{"ts": _window_ts(now, seconds_ago=300), "kind": "search", "id": "LATER"}],
    )
    (tmp_path / ".events.03.jsonl").write_text(
        json.dumps({"ts": _window_ts(now, seconds_ago=5), "kind": "write", "id": "ACT"})
        + "\n",
        encoding="utf-8",
    )

    ids = [e["id"] for e in iter_events_window(tmp_path, 600, now=now)]
    assert ids == ["LATER", "ACT"], (
        "the segment written last must be prepended; breaking a same-second "
        f"tie on the session id's spelling prepends stale history: {ids}"
    )


def test_iter_all_events_orders_a_same_second_chain_chronologically(
    tmp_path: Path,
) -> None:
    """A shard's chain is handed to `heapq.merge` as an ALREADY-SORTED
    stream, and the merge does not re-check that.

    So two segments of one shard placed in the wrong order propagate
    straight into the output, and `iter_all_events`' documented
    chronological guarantee — which `compute_health`'s `last_*`
    timestamps, consolidate's fact demotion, eval and doctor all read as
    meaning — silently stops holding.
    """
    from bettermemory.events import _event_ts_key

    _write_same_second_pair(
        tmp_path,
        [{"ts": "2026-06-01T11:50:00Z", "kind": "write", "id": "EARLIER"}],
        [{"ts": "2026-06-01T11:55:00Z", "kind": "write", "id": "LATER"}],
    )

    events = list(iter_all_events(tmp_path))
    assert [e["id"] for e in events] == ["EARLIER", "LATER"]
    keys = [_event_ts_key(e) for e in events]
    assert keys == sorted(keys), (
        "the per-shard chain was fed to heapq.merge out of order, so the "
        f"merged output is not chronological: {[e['id'] for e in events]}"
    )


def test_parse_rotated_name_keeps_a_zero_padded_session_tail_whole(
    tmp_path: Path,
) -> None:
    """A session id ending in zero-padded digits is not a counter.

    `_next_rotation_paths` formats its collision counter from an int
    starting at 1, so a generated counter never carries a leading zero.
    Reading `sess-00028`'s own tail as one inflated that archive's
    parsed in-second write order to 29, which outranks every real
    rotation in the same second and hands
    `_newest_rotated_segment_for_shard` the wrong segment. Genuine
    counters must keep parsing.
    """
    from bettermemory.events import _parse_rotated_name

    padded = ".events-20260601T115500Z-s03-sess-00028.jsonl.gz"
    assert _parse_rotated_name(padded) == ("20260601T115500Z", 3, 1)

    genuine = ".events-20260601T115500Z-s03-sess-00028-2.jsonl.gz"
    assert _parse_rotated_name(genuine) == ("20260601T115500Z", 3, 3)


def test_two_sessions_on_one_shard_collide_on_the_parsed_write_order(
    tmp_path: Path,
) -> None:
    """Non-vacuity anchor: real rotation really does produce archives
    that share a `{ts}` AND a parsed in-second write order.

    The tests above hand-build that pair; this one drives two real
    `Recorder`s whose session ids crc32-stripe onto the SAME shard, with
    the clock frozen so every rotation lands in one UTC second. If this
    stops holding — a naming change that made the in-second index
    globally sequential, say — the tiebreak above is no longer reachable
    from real rotation and those tests should be revisited rather than
    trusted.
    """
    import zlib

    from bettermemory import events as events_mod
    from bettermemory.events import (
        SHARD_COUNT,
        _parse_rotated_name,
        _rotated_segments,
    )

    target = 3
    ids: list[str] = []
    n = 0
    while len(ids) < 2:
        candidate = f"sess-{n:05d}"
        if zlib.crc32(candidate.encode()) % SHARD_COUNT == target:
            ids.append(candidate)
        n += 1
    first, second = ids

    frozen = datetime(2030, 1, 1, 0, 0, 0, tzinfo=timezone.utc)

    class _OneSecondClock(datetime):
        @classmethod
        def now(cls, tz: timezone | None = None) -> datetime:  # type: ignore[override]
            return frozen

    with patch.object(events_mod, "datetime", _OneSecondClock):
        rec_a = Recorder(root=tmp_path, session_id=first, max_bytes=80)
        rec_b = Recorder(root=tmp_path, session_id=second, max_bytes=80)
        for i in range(6):
            rec_a.record("write", id=f"A{i}", scopes=["tools"])
            rec_b.record("write", id=f"B{i}", scopes=["tools"])

    segments = _rotated_segments(tmp_path)
    buckets: dict[tuple[str, int], list[str]] = {}
    for path in segments:
        ts, shard, order = _parse_rotated_name(path.name)
        assert shard == target, f"expected both sessions on shard {target}: {path.name}"
        buckets.setdefault((ts, order), []).append(path.name)
    collisions = {key: names for key, names in buckets.items() if len(names) > 1}
    assert collisions, (
        "two sessions rotating on one shard in one second no longer produce "
        f"segments that share a (ts, write order): {sorted(p.name for p in segments)}"
    )

    # Whatever the ordering resolves to, no event may be lost.
    assert sorted(e["id"] for e in iter_all_events(tmp_path)) == sorted(
        [f"A{i}" for i in range(6)] + [f"B{i}" for i in range(6)]
    )


def test_iter_all_events_is_chronological_across_shards(tmp_path: Path) -> None:
    """`iter_all_events` must be sorted by event `ts`, not "all archives
    then all active segments".

    Regression (3.24.0 sharding): the old implementation replayed every
    archive (mtime-sorted) and only then the active segments. That was
    sound while ONE active file rotated wholesale into strictly-older
    archives; once shards rotate independently a quiet shard's active
    segment can hold events far older than a busy shard's archive. The
    function's own docstring, `compute_health` ("relies on that" for
    `last_*` timestamps), consolidate's fact demotion, doctor and eval
    all read the order as meaning.
    """
    from bettermemory.events import _event_ts_key

    # Quiet shard 02: its ACTIVE segment holds the oldest event in the store.
    (tmp_path / ".events.02.jsonl").write_text(
        json.dumps({"ts": "2020-01-01T00:00:00Z", "kind": "write", "id": "OLD_ACTIVE"})
        + "\n",
        encoding="utf-8",
    )
    # Busy shard 09: an archive strictly NEWER than shard 02's active segment.
    _write_window_archive(
        tmp_path,
        ".events-20260601T115500Z-s09.jsonl.gz",
        [{"ts": "2026-06-01T11:55:00Z", "kind": "write", "id": "NEW_ARCHIVE"}],
    )
    (tmp_path / ".events.09.jsonl").write_text(
        json.dumps(
            {"ts": "2026-06-01T12:00:00Z", "kind": "write", "id": "NEWEST_ACTIVE"}
        )
        + "\n",
        encoding="utf-8",
    )

    events = list(iter_all_events(tmp_path))
    assert [e["id"] for e in events] == [
        "OLD_ACTIVE",
        "NEW_ARCHIVE",
        "NEWEST_ACTIVE",
    ], "iter_all_events must merge on ts, not concatenate archives before active"
    keys = [_event_ts_key(e) for e in events]
    assert keys == sorted(keys)


# ---------------------------------------------------------------------------
# Cross-shard rotation collision — SEPARATE OS PROCESSES.
#
# Threads under-exercise this: the damage is a cross-PROCESS
# check-then-act on a filesystem name, and the pre-3.25 code was safe
# only while a single global append lock made rotations mutually
# exclusive. Sharding removed that lock but left the rotation namespace
# global, so two shards crossing `max_bytes` in the same UTC second both
# derived `.events-{ts}.jsonl.rotating` and the second
# `replace_atomic` — a bare `os.replace` on POSIX — unlinked the first
# shard's entire renamed segment. `record()` swallows the follow-on
# error, so the only trace was a WARNING.
# ---------------------------------------------------------------------------


_CROSS_SHARD_ROTATION_CHILD = """
import json
import sys
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

sys.path.insert(0, sys.argv[1])

root = Path(sys.argv[2])
session = sys.argv[3]
ready = Path(sys.argv[4])
count = int(sys.argv[5])
max_bytes = int(sys.argv[6])
peers = [Path(p) for p in sys.argv[7:]]

from bettermemory import events as ev

# Freeze the wall clock to ONE UTC second. The rotation stem is
# formatted at second resolution, so every process derives the same
# `{ts}` -- the same-second cross-shard rotation that uniform crc32
# striping makes the CORRELATED case, made deterministic. Microseconds
# still advance so each segment stays ts-ordered internally.
_FROZEN = datetime(2030, 1, 1, 0, 0, 0, tzinfo=timezone.utc)
_tick = [0]


class _FrozenClock(datetime):
    @classmethod
    def now(cls, tz=None):
        _tick[0] += 1
        return _FROZEN + timedelta(microseconds=_tick[0])


ev.datetime = _FrozenClock

# Rendezvous INSIDE the rotation, between name selection and step-1's
# rename: every process has finished its orphan sweep and chosen its
# archive/.rotating pair, and none has renamed yet. That is precisely
# the window the pre-3.25 check-then-act name selection left open
# across processes. This only widens a real window -- it changes no
# naming, locking or ordering decision.
_real_replace = ev.replace_atomic
_state = {"rotated": False, "met": False}


def _barrier_replace(src, dst):
    if not _state["rotated"]:
        _state["rotated"] = True
        ready.write_text("1", encoding="utf-8")
        deadline = time.time() + 120
        while time.time() < deadline:
            if all(p.exists() for p in peers):
                _state["met"] = True
                break
            time.sleep(0.005)
    _real_replace(src, dst)


ev.replace_atomic = _barrier_replace

rec = ev.Recorder(root=root, session_id=session, enabled=True, max_bytes=max_bytes)
for i in range(count):
    rec.record("write", id=session + "-" + str(i).zfill(3))

sys.stdout.write(
    json.dumps(
        {"shard": rec._shard, "rotated": _state["rotated"], "met": _state["met"]}
    )
)
"""


def _sessions_on_distinct_shards(count: int) -> list[str]:
    """`count` session ids that crc32-stripe onto `count` DIFFERENT shards."""
    import zlib

    from bettermemory.events import SHARD_COUNT

    picked: dict[int, str] = {}
    i = 0
    while len(picked) < count:
        sid = f"cross-shard-{i}"
        shard = zlib.crc32(sid.encode("utf-8")) % SHARD_COUNT
        picked.setdefault(shard, sid)
        i += 1
    return [picked[shard] for shard in sorted(picked)]


def test_concurrent_cross_shard_rotation_loses_no_events(tmp_path: Path) -> None:
    """Four SEPARATE OS PROCESSES on four different shards, all rotating
    inside the same frozen UTC second, must lose nothing.

    Pre-3.25 the archive/`.rotating` stem was `.events-{ts}` with NO
    shard component; the collision probe checked only whether the `.gz`
    archive existed (check-then-act, safe only while the removed global
    append lock made rotations mutually exclusive) and the derived
    `.rotating` path was never existence-checked at all. All four
    processes therefore renamed their active segment onto the SAME
    holding path and three whole segments — up to `max_bytes` of events
    each, 10 MB at the default — were silently unlinked.

    The barrier in the child script makes that race deterministic rather
    than probabilistic: it parks every process between name selection
    and the step-1 rename.
    """
    import subprocess

    import bettermemory

    src_root = str(Path(bettermemory.__file__).resolve().parent.parent)
    script = tmp_path / "cross_shard_rotation_child.py"
    script.write_text(_CROSS_SHARD_ROTATION_CHILD, encoding="utf-8")
    store = tmp_path / "store"
    store.mkdir()

    count, max_bytes = 24, 400
    sessions = _sessions_on_distinct_shards(4)
    flags = {sid: tmp_path / f"ready-{n}" for n, sid in enumerate(sessions)}

    procs = []
    for sid in sessions:
        peers = [str(p) for other, p in flags.items() if other != sid]
        procs.append(
            subprocess.Popen(
                [
                    sys.executable,
                    str(script),
                    src_root,
                    str(store),
                    sid,
                    str(flags[sid]),
                    str(count),
                    str(max_bytes),
                    *peers,
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
        )

    reports = []
    for proc in procs:
        out, err = proc.communicate(timeout=300)
        assert proc.returncode == 0, f"child failed: {err}"
        reports.append(json.loads(out))

    # The test is only meaningful if every process actually rotated AND
    # met the others at the barrier — otherwise a green result would be
    # a scheduling accident, not evidence.
    assert all(r["rotated"] for r in reports), f"a child never rotated: {reports}"
    assert all(r["met"] for r in reports), f"barrier rendezvous missed: {reports}"
    assert len({r["shard"] for r in reports}) == len(sessions), (
        f"children must occupy distinct shards: {reports}"
    )

    survived = {e["id"] for e in iter_all_events(store)}
    expected = {f"{sid}-{i:03d}" for sid in sessions for i in range(count)}
    missing = expected - survived
    assert not missing, (
        f"{len(missing)} of {len(expected)} events were destroyed by a "
        f"cross-shard rotation collision (sample: {sorted(missing)[:5]})"
    )


def test_orphan_sweep_is_scoped_to_its_own_shard(tmp_path: Path) -> None:
    """The orphan sweep must skip `.rotating` files tagged with ANOTHER
    shard, and still reclaim its own and untagged ones.

    Pre-3.25 `_recover_orphan_rotations` swept EVERY `.rotating` file in
    the store root. Once the active log was sharded that became unsafe:
    the sweep can no longer tell a crash orphan from another shard's
    LIVE in-flight rotation, so it could compress a segment out from
    under a concurrently-rotating writer. A shard's own live rotation is
    never visible to its own sweep because the caller holds that shard's
    append lock for the whole rotation — the cross-shard case has no
    such interlock.

    The shard scoping shipped with only a simulation behind it, so a
    refactor could silently restore store-wide sweeping. This is the
    executable pin: the sweep runs for real, through `record()`.
    """
    from bettermemory.events import ROTATING_SUFFIX, SHARD_COUNT

    rec = Recorder(root=tmp_path, session_id="sess_sweep", max_bytes=200)
    own = rec._shard
    other = (own + 1) % SHARD_COUNT

    def _orphan(stem: str, event_id: str) -> Path:
        path = tmp_path / f"{stem}{ROTATING_SUFFIX}"
        path.write_text(
            json.dumps({"ts": "2020-01-01T00:00:00Z", "kind": "write", "id": event_id})
            + "\n",
            encoding="utf-8",
        )
        return path

    foreign = _orphan(f".events-20200101T000000Z-s{other:02d}", "FOREIGN")
    mine = _orphan(f".events-20200101T000001Z-s{own:02d}", "MINE")
    untagged = _orphan(".events-20200101T000002Z", "UNTAGGED")

    # Drive a real rotation, which runs the sweep at its top.
    for i in range(20):
        rec.record("write", id=f"NEW{i:03d}", note="filler to cross the threshold")

    assert foreign.exists(), (
        "the sweep reclaimed ANOTHER shard's `.rotating` file — that file may "
        "be a live in-flight rotation, not a crash orphan, and compressing it "
        "races the writer that owns it"
    )
    assert not mine.exists(), "own-shard orphan must still be reclaimed"
    assert not untagged.exists(), (
        "an untagged (pre-3.25) orphan belongs to no shard and must still be "
        "reclaimed — refusing it would strand pre-upgrade crash remnants"
    )
    # Reclaiming is not deleting: the reclaimed events survive as archives,
    # and the untouched foreign orphan is still readable.
    ids = {e["id"] for e in iter_all_events(tmp_path)}
    assert {"MINE", "UNTAGGED", "FOREIGN"} <= ids


def test_safe_stem_component_neutralises_path_traversal() -> None:
    """The session id is interpolated into a FILENAME by the rotation
    collision fallback, so separators and `..` must not survive into the
    stem. `.` is stripped too — that alone kills `..` and stops an id
    from forging an archive/holding suffix the segment scanners key on.
    """
    from bettermemory.events import _safe_stem_component

    for hostile in (
        "../../outside/pwned",
        "..\\..\\outside\\pwned",
        "/etc/passwd",
        "a/../../b",
        "..",
    ):
        out = _safe_stem_component(hostile)
        assert "/" not in out and "\\" not in out and "." not in out, (
            f"{hostile!r} -> {out!r} still carries a path-traversal character"
        )

    # Well-formed ids (Claude Code stamps UUIDs) pass through untouched.
    assert _safe_stem_component("sess_collision") == "sess_collision"
    assert (
        _safe_stem_component("0b3f6d2a-1c4e-4f8b-9a77-2d5e6f7a8b90")
        == "0b3f6d2a-1c4e-4f8b-9a77-2d5e6f7a8b90"
    )
    # Never empty — an all-hostile id must still yield a usable component.
    assert _safe_stem_component("../..") != ""
    assert _safe_stem_component("") != ""
    # Bounded, so a pathological id can't blow the 255-byte name limit.
    assert len(_safe_stem_component("x" * 5000)) <= 64


def test_rotation_collision_fallback_cannot_escape_store_root(
    tmp_path: Path,
) -> None:
    """End-to-end: a session id carrying path separators must not steer
    rotation outside the store root, and must not break rotation.

    The collision fallback builds its stem as
    `f"{base}-{self.session_id}"`. Unsanitised, an id like
    `../../outside/pwned` turns the derived archive/holding pair into a
    multi-component relative path — `replace_atomic` then targets a
    directory that does not exist, `_rotate_if_needed` swallows the
    OSError as a WARNING, and rotation silently stops working for that
    session: the active log grows without bound past `max_bytes`. Where
    a same-named directory DOES exist in the store, the `..` components
    resolve upward and the rotation lands outside the root entirely.

    Not attacker-controlled today (the id is process-supplied), which is
    why this is hardening — but the failure mode is real and silent.
    """
    from bettermemory import events as events_mod

    store = tmp_path / "store"
    store.mkdir()
    outside = tmp_path / "outside"
    outside.mkdir()

    frozen = datetime(2030, 1, 1, 0, 0, 0, tzinfo=timezone.utc)

    class _FrozenClock(datetime):
        @classmethod
        def now(cls, tz: timezone | None = None) -> datetime:  # type: ignore[override]
            return frozen

    # Freezing the clock pins every rotation to ONE UTC second, so the
    # base stem is taken from the second rotation onward and the
    # SESSION-TAGGED collision fallback — the only path that
    # interpolates the id — is forced deterministically.
    with patch.object(events_mod, "datetime", _FrozenClock):
        rec = Recorder(root=store, session_id="../../outside/pwned", max_bytes=120)
        for i in range(24):
            rec.record("write", id=f"E{i:03d}", note="filler to force rotations")

    assert list(outside.iterdir()) == [], (
        "rotation wrote outside the store root — the session id escaped via "
        "the collision-fallback stem"
    )
    assert [p.name for p in tmp_path.iterdir() if p.is_file()] == [], (
        "rotation leaked a file into the store root's PARENT"
    )
    names = [p.name for p in store.iterdir()]
    assert any("pwned" in n for n in names), (
        f"the session-tagged collision fallback never fired, so this test "
        f"would not exercise the interpolation it pins: {names}"
    )
    for name in names:
        assert ".." not in name, f"traversal survived into a filename: {name}"

    # Rotation kept working: every event is still readable exactly once.
    ids = sorted(e["id"] for e in iter_all_events(store))
    assert ids == [f"E{i:03d}" for i in range(24)], (
        "events were lost — an unsanitised stem makes replace_atomic target a "
        "nonexistent directory and `record()` swallows the failure"
    )


def test_two_recorders_one_dir_no_corruption(tmp_path: Path) -> None:
    """A second Recorder pointed at the same dir appends cleanly."""
    a = Recorder(root=tmp_path, session_id="sess_a")
    b = Recorder(root=tmp_path, session_id="sess_b")

    a.record("write", id="A1", scopes=["tools"])
    b.record("write", id="B1", scopes=["tools"])
    a.record("write", id="A2", scopes=["tools"])

    events = list(iter_events(tmp_path))
    assert len(events) == 3
    sessions = {e["session"] for e in events}
    assert sessions == {"sess_a", "sess_b"}
    ids = {e["id"] for e in events}
    assert ids == {"A1", "B1", "A2"}


# ---------------------------------------------------------------------------
# Construction-site class check — the telemetry opt-out must thread
# through EVERY Recorder built in production code
# ---------------------------------------------------------------------------


# Deliberate exceptions to the enabled=-from-config rule, as paths
# relative to src/ (e.g. "bettermemory/foo.py"). EMPTY BY DESIGN: the
# Stop hook (2.6.x) and `bettermemory ingest` (3.22.x) both shipped
# this exact omission — a new construction site defaulted
# `enabled=True` and kept writing events for users who had set
# `[telemetry] enabled = false`. An entry here is a REVIEWED decision
# that a site may ignore the user's telemetry opt-out; today there is
# no such site.
_ENABLED_KWARG_ALLOWLIST: frozenset[str] = frozenset()


def test_every_recorder_site_threads_config_enabled() -> None:
    """Every ``Recorder(...)`` construction under src/ must pass an
    ``enabled=`` keyword sourced from telemetry config — a
    ``<...>.telemetry.enabled`` attribute chain — so `[telemetry]
    enabled = false` turns the event log off EVERYWHERE (the doctor
    module docstring's contract), not just in the MCP server.

    Implementation: AST-walk the source tree and inspect every call
    whose callee is named ``Recorder`` (bare name or attribute access
    like ``events.Recorder``). For each non-allowlisted site, require
    the ``enabled=`` keyword and require its value to be a dotted
    chain ending ``.telemetry.enabled`` (matching every live site:
    ``config.telemetry.enabled``, ``cfg.telemetry.enabled``,
    ``ctx.config.telemetry.enabled``, and doctor's ``telemetry.enabled``
    where ``telemetry`` is the resolved TelemetryConfig).

    Deliberately conservative: a site passing ``enabled`` positionally,
    via ``**kwargs``, or computed through a helper fails this check —
    convert it to the explicit keyword chain (or, after review, add
    the file to the allowlist) rather than broadening the extractor. A
    site constructed through an ALIAS of the class (``R = Recorder``)
    is the one shape the sweep cannot see; none exists today."""
    import ast

    src_root = Path(__file__).resolve().parents[1] / "src" / "bettermemory"

    def _dotted_segments(expr: ast.expr) -> list[str]:
        """Leaf-first attribute chain: `ctx.config.telemetry.enabled`
        -> ["enabled", "telemetry", "config", "ctx"]. Empty when the
        expression is not a plain Name/Attribute chain."""
        segs: list[str] = []
        while isinstance(expr, ast.Attribute):
            segs.append(expr.attr)
            expr = expr.value
        if isinstance(expr, ast.Name):
            segs.append(expr.id)
            return segs
        return []

    sites: list[tuple[str, int, ast.Call]] = []
    for py_file in sorted(src_root.rglob("*.py")):
        rel = py_file.relative_to(src_root.parent).as_posix()
        tree = ast.parse(py_file.read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            if not isinstance(node, ast.Call):
                continue
            func = node.func
            callee = (
                func.id
                if isinstance(func, ast.Name)
                else func.attr
                if isinstance(func, ast.Attribute)
                else None
            )
            if callee == "Recorder":
                sites.append((rel, node.lineno, node))

    # The sweep finding nothing means the extractor broke (module move,
    # class rename), not that the invariant holds — fail loudly.
    assert sites, "AST sweep found no Recorder(...) construction site under src/"

    violations: list[str] = []
    for rel, lineno, call in sites:
        if rel in _ENABLED_KWARG_ALLOWLIST:
            continue
        enabled_kw = next((kw for kw in call.keywords if kw.arg == "enabled"), None)
        if enabled_kw is None:
            violations.append(
                f"{rel}:{lineno} — Recorder(...) without an enabled= keyword: "
                f"the site defaults enabled=True and ignores "
                f"[telemetry] enabled = false"
            )
            continue
        segs = _dotted_segments(enabled_kw.value)
        if len(segs) < 2 or segs[0] != "enabled" or segs[1] != "telemetry":
            violations.append(
                f"{rel}:{lineno} — enabled= is not sourced from telemetry "
                f"config (need a `<...>.telemetry.enabled` chain, got "
                f"{ast.unparse(enabled_kw.value)!r})"
            )
    assert not violations, (
        "Recorder construction site(s) that do not thread the user's "
        "telemetry opt-out:\n  "
        + "\n  ".join(violations)
        + "\nWire enabled=<config>.telemetry.enabled (see builder.py), or — "
        "only as a reviewed decision — add the file to "
        "_ENABLED_KWARG_ALLOWLIST in this test."
    )

    stale = set(_ENABLED_KWARG_ALLOWLIST) - {rel for rel, _, _ in sites}
    assert not stale, (
        f"_ENABLED_KWARG_ALLOWLIST entries {sorted(stale)} match no "
        f"Recorder construction site under src/ — remove the stale entries."
    )
