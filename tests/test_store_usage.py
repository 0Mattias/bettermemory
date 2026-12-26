"""Old usage rows and repeated texts taken out of the log (`store_usage`)."""

from __future__ import annotations

import json
import sqlite3
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any

import pytest

from bettermemory import anchor, store_usage
from bettermemory.audit_export import export_lines
from bettermemory.cli import main as cli_main
from bettermemory.history import record_history
from bettermemory.log import EMPTIED, ERASED, ERASED_PAYLOAD
from bettermemory.models import utcnow
from bettermemory.store import Store
from bettermemory.store_usage import USAGE_DAYS, empty_old, shrink
from bettermemory.store_versions import MIN_READER_KEY, MIN_WRITER_KEY

LATE = timedelta(days=USAGE_DAYS + 1)


def _late() -> datetime:
    return utcnow() + LATE


def _used(store: Store, *ids: str, n: int = 3) -> None:
    """What `n` prompts of a session leave behind."""
    for i in range(n):
        store.record_event("prompt_recall", session="s", shown_ids=list(ids), n=i)
        store.record_event("search", session=None, query="where is the kettle")
        store.record_event("use", session="s", ids=list(ids), outcome="applied")


def _payloads(store: Store, kind: str) -> list[str]:
    sql = "SELECT payload FROM log WHERE kind = ? ORDER BY seq"
    return [str(row[0]) for row in store.conn.execute(sql, (kind,))]


def _problems(store: Store) -> list[tuple[int, str]]:
    report = store.log_verify()
    return [(p["seq"], p["problem"]) for p in report["problems"]]


def test_old_usage_says_nothing_any_more_and_the_log_still_verifies(
    store: Store,
) -> None:
    id = store.write(content="The kettle is in the hall.", scopes=["home"]).id
    _used(store, id)
    store.record_event("write", id=id, status="committed")
    store.record_event("standing_guard", door="x")
    taken = anchor.take(store)
    record = store.load_one(id)

    assert empty_old(store) == store_usage.Emptied()
    assert "emptied" not in store.log_verify()

    done = empty_old(store, now=_late())
    assert (done.usage, done.repeats, done.done) == (9, 0, True)
    for kind in ("prompt_recall", "search", "use"):
        assert _payloads(store, kind) == [ERASED_PAYLOAD] * 3
    assert "committed" in _payloads(store, "write")[0]
    assert "door" in _payloads(store, "standing_guard")[0]
    assert [e["kind"] for e in store.iter_events()] == ["write", "standing_guard"]
    assert store.load_one(id) == record

    report = store.log_verify()
    assert (report["status"], report["emptied"]) == ("ok", 9)
    assert "erased" not in report
    checked = anchor.check_anchors(store.conn, store.store_id, [("a", taken)])
    assert [entry["status"] for entry in checked] == ["ok"]
    lines = list(export_lines(store))
    assert all(line["verified"] is True for line in lines)
    # What came after it is younger, and nothing is done twice.
    _used(store, id, n=1)
    rows = store.log_rows()
    assert empty_old(store, now=utcnow() + timedelta(days=1)).usage == 0
    assert store.log_rows() == rows


@pytest.mark.parametrize(
    ("column", "value"),
    [
        ("payload", '{"n":1}'),
        ("ts", "2020-01-01T00:00:00.000000Z"),
        ("session", "another"),
        ("mac", "ab" * 32),
        ("kind", "recall_grade"),
    ],
)
def test_an_emptied_row_changed_since_reads_as_changed(
    store: Store, column: str, value: str
) -> None:
    _used(store)
    seq = int(store.log_rows()[4].seq)
    empty_old(store, now=_late())
    assert store.log_verify()["status"] == "ok"
    store.conn.execute(f"UPDATE log SET {column} = ? WHERE seq = ?", (value, seq))
    assert store.log_verify()["status"] == "tampered"
    assert (seq, "mac_mismatch") in _problems(store)


def test_only_a_signed_row_can_say_that_rows_were_emptied(store: Store) -> None:
    _used(store)
    store.conn.execute(
        "UPDATE log SET payload = ? WHERE kind = 'search'", (ERASED_PAYLOAD,)
    )
    assert len(_problems(store)) == 3
    empty_old(store, now=_late())
    said = store.log_rows()[-1]
    assert said.kind == EMPTIED and _problems(store) == []
    store.conn.execute(
        'UPDATE log SET payload = replace(payload, \'"use"\', \'"use","write"\') '
        "WHERE seq = ?",
        (said.seq,),
    )
    assert (said.seq, "mac_mismatch") in _problems(store)
    assert len(_problems(store)) == 10


def test_a_check_and_a_repetition_do_not_keep_the_text_once_more(store: Store) -> None:
    id = store.write(content="The kettle is in the hall.", scopes=["home"]).id
    for _ in range(3):
        store.mark_verified(id)
    store.record_corroboration(id, session="s1")
    store.record_corroboration(id, session="s2")
    moved = store.load_one(id).model_copy(update={"body": "It is in the kitchen."})
    store.update(moved)
    store.mark_verified(id)
    store.mark_verified(id)
    record = store.load_one(id)
    state = record_history(store, id).state

    assert empty_old(store, now=_late()).repeats == 6
    puts = _payloads(store, "memory_put")
    assert [ERASED_PAYLOAD == p for p in puts] == [
        False,
        *[True] * 5,
        False,
        True,
        False,
    ]
    assert store.load_one(id) == record
    assert store.log_verify()["status"] == "ok"
    kept = [row for row in record_history(store, id).rows if row.kind == "memory_put"]
    assert len(kept) == 3 and all(row.verified for row in kept)
    assert record_history(store, id).state == state

    # The row it stood on is emptied once another check has followed it.
    store.mark_verified(id)
    assert empty_old(store, now=_late() + LATE).repeats == 1
    assert store.log_verify()["status"] == "ok"


def test_every_change_of_a_memory_stays(store: Store) -> None:
    record = store.write(content="The kettle is in the hall.", scopes=["home"])
    for change in ({"scopes": ["house"]}, {"claims": ["a.py"]}, {"scopes": ["home"]}):
        record = store.update(record.model_copy(update=change))
    assert empty_old(store, now=_late()).repeats == 0
    assert ERASED_PAYLOAD not in _payloads(store, "memory_put")


def test_a_use_that_says_a_memory_was_wrong_stays(store: Store) -> None:
    id = store.write(content="The kettle is in the hall.", scopes=["home"]).id
    _used(store, id)
    store.record_event("use", session="s", ids=[id], outcome="contradicted")
    _used(store, id)
    before = store.contradicted_at([id])
    assert before
    assert empty_old(store, now=_late()).usage == 18
    assert store.contradicted_at([id]) == before
    assert store.log_verify()["status"] == "ok"


def test_a_forget_before_and_after_leaves_nothing(store: Store) -> None:
    gone, kept, last = (
        store.write(content=f"The {word} is in the hall.", scopes=["home"]).id
        for word in ("zebra", "kettle", "walrus")
    )
    for id in (gone, last):
        store.mark_verified(id)
        store.mark_verified(id)
    _used(store, gone, kept, last)
    store.forget([gone])
    empty_old(store, now=_late())
    assert store.log_verify()["status"] == "ok"
    _used(store, kept, last)
    store.forget([last])
    said = [row.payload for row in store.log_rows()]
    assert not any("zebra" in p or "walrus" in p for p in said)
    report = store.log_verify()
    assert report["status"] == "ok" and report["emptied"] and report["erased"]
    assert empty_old(store, now=_late() + LATE).usage == 9
    assert store.log_verify()["status"] == "ok"


def test_an_earlier_build_is_kept_out_from_the_first_emptied_row(store: Store) -> None:
    store.write(content="The kettle is in the hall.", scopes=["home"])
    empty_old(store, now=_late())
    assert store.meta()[MIN_READER_KEY] == "1"
    _used(store)
    empty_old(store, now=_late() + LATE)
    assert store.meta()[MIN_READER_KEY] == store.meta()[MIN_WRITER_KEY] == "9"


def test_a_long_log_is_emptied_in_pieces(
    store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(store_usage, "TURN_ROWS", 20)
    monkeypatch.setattr(store_usage, "BLOCK_ROWS", 7)
    _used(store, n=15)
    some = empty_old(store, now=_late(), turns=1)
    assert some.usage < 20 and not some.done
    assert store.log_verify()["status"] == "ok"
    assert empty_old(store, now=_late()).usage == 45 - some.usage
    report = store.log_verify()
    assert (report["status"], report["emptied"]) == ("ok", 45)
    # The word in meta is only where to go on from.
    store.conn.execute(
        "UPDATE meta SET value = 'x' WHERE key = ?", (store_usage.EMPTIED_TO_KEY,)
    )
    empty_old(store, now=_late())
    report = store.log_verify()
    assert (report["status"], report["emptied"]) == ("ok", 45)


def test_a_start_empties_a_piece_and_waits_for_nobody(
    store: Store, memory_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _used(store)
    monkeypatch.setattr(store_usage, "utcnow", _late)
    other = sqlite3.connect(store.path, isolation_level=None)
    other.execute("BEGIN IMMEDIATE")
    try:
        store_usage.empty_some(store)
    finally:
        other.execute("ROLLBACK")
        other.close()
    assert ERASED_PAYLOAD not in _payloads(store, "use")
    store.close()
    with Store.open_or_create(Path(memory_dir) / "memory.sqlite") as opened:
        assert _payloads(opened, "use") == [ERASED_PAYLOAD] * 3


def test_the_command_makes_the_file_smaller(
    store: Store,
    memory_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    id = store.write(content="The kettle is in the hall.", scopes=["home"]).id
    for i in range(300):
        store.record_event("recall_held", ids=[id], note=f"{i} " + "words " * 1000)
    path = store.path
    store.close()
    monkeypatch.setenv("BETTERMEMORY_DIR", str(memory_dir))
    monkeypatch.setattr(store_usage, "utcnow", _late)

    def run(*args: str) -> tuple[int, dict[str, Any]]:
        monkeypatch.setattr("sys.argv", ["bettermemory", "log", *args, "--json"])
        code = 0
        try:
            cli_main()
        except SystemExit as ended:
            code = int(ended.code or 0)
        return code, json.loads(capsys.readouterr().out)

    before = path.stat().st_size
    code, report = run("shrink")
    assert code == 0 and report["status"] == "done"
    assert report["usage_rows"] == 300 and report["bytes_before"] >= before
    assert path.stat().st_size == report["bytes_after"] < before / 2
    code, report = run("verify")
    assert code == 0 and report["emptied"] == 300


def test_the_room_is_given_back_once_nobody_reads_the_file(store: Store) -> None:
    _used(store, n=50)
    store.set_busy_timeout(0.0)
    reader = sqlite3.connect(store.path, isolation_level=None)
    reader.execute("BEGIN")
    reader.execute("SELECT count(*) FROM log").fetchone()
    try:
        emptied, done = shrink(store, now=_late())
        assert emptied.usage == 150 and not done
    finally:
        reader.close()
    assert shrink(store, now=_late()) == (store_usage.Emptied(), True)
    assert ERASED not in {row.kind for row in store.log_rows()}
    assert store.log_verify()["status"] == "ok"
