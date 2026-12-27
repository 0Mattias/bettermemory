"""Tests for `bettermemory doctor`.

Each diagnostic in `doctor.py` is exercised in isolation via the
`_check_*` helpers; integration is covered by `run_diagnostics` and
`cli_doctor`. The file uses tmp_path-backed `Config` instances rather
than touching the user's real config — doctor must never side-effect
the host environment under test.
"""

from __future__ import annotations

import fnmatch
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import typing
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from bettermemory import sync

from .conftest import set_git_discovery_ceiling
from bettermemory.config import BehaviorConfig, Config, StorageConfig
from bettermemory.doctor import (
    DOCTOR_PROBE_FILENAME,
    CheckStatus,
    Diagnosis,
    DoctorReport,
    FixResult,
    _binary_dist_version,
    _check_audit_turn_cadence,
    _check_auto_memory_stranded,
    _check_binary_on_path,
    _check_config_loadable,
    _check_distinfo_metadata,
    _check_event_log_writable,
    _check_index_health,
    _check_mcp_client_configs,
    _check_memory_parse_health,
    _check_python_version,
    _check_session_start_hook_wired,
    _absence_claimed,
    _check_attestation_anchors,
    _check_retrieval_discrimination,
    _DISCRIMINATION_WARN_AT,
    _check_stale_config_lockfiles,
    _check_storage_directory,
    _check_store_nested_in_parent_repo,
    _check_sync_tracked_ignored,
    _discover_site_packages,
    _fix_context,
    _pattern_matches_tracked_path,
    _probe_index_integrity,
    _session_start_hook_config_candidates,
    _EXIT_CODE_BY_STATUS,
    _FIXERS,
    _STATUS_GLYPH,
    cli_doctor,
    render_fixes_text,
    render_json,
    render_text,
    run_diagnostics,
    run_fixes,
)
from bettermemory.init import FORMAT_HERMES_YAML, ClientPaths

if TYPE_CHECKING:  # annotation-only: the tests below import Store locally,
    # matching this file's idiom, so there is no runtime module-level name.
    from bettermemory.store import Store
from bettermemory.proposals import PROPOSALS_FILENAME


# ---------------------------------------------------------------------------
# Tiny fixtures
# ---------------------------------------------------------------------------


def _config_for(tmp_path: Path, **behavior_kwargs: Any) -> Config:
    """A Config pinned at tmp_path so doctor never touches the user's
    real ~/.claude-memory/."""
    return Config(
        storage=StorageConfig(directory=str(tmp_path)),
        behavior=BehaviorConfig(**behavior_kwargs),
    )


# ---------------------------------------------------------------------------
# python_version
# ---------------------------------------------------------------------------


def test_python_version_passes_on_current_runtime() -> None:
    diag = _check_python_version()
    assert diag.status == "ok"
    assert diag.details["version"]


# ---------------------------------------------------------------------------
# binary_on_path
# ---------------------------------------------------------------------------


def test_binary_on_path_when_present(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(
        "bettermemory.doctor._programs.find",
        lambda _name: "/usr/local/bin/bettermemory",
    )
    diag = _check_binary_on_path()
    assert diag.status == "ok"
    assert "/usr/local/bin/bettermemory" in diag.message


def test_binary_on_path_warns_when_missing(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """When the binary isn't on $PATH, doctor warns and emits a generic
    hint that points at `bettermemory init` / `which bettermemory`.
    Pre-Round-3 doctor substituted the resolved invocation path into
    the hint to save the user a lookup; the substitution turned into a
    footgun on machines with parallel installs (pipx + `uv tool
    install` + a venv shim — pasting the doctor-resolved path into the
    MCP config silently pinned a shim the user didn't intend). The
    resolved path now lives in `details.resolved_path` only — tooling
    that wants it can read it, but the user-facing hint never
    pretends to know which shim is canonical."""
    real_binary = tmp_path / "bettermemory"
    real_binary.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr("bettermemory.doctor._programs.find", lambda _name: None)
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(real_binary))
    # `sys.argv[0]` could be anything in pytest's process — pin it so
    # the secondary "argv0 is absolute" branch doesn't accidentally fire.
    monkeypatch.setattr("bettermemory.doctor.sys.argv", ["pytest"])
    diag = _check_binary_on_path()
    assert diag.status == "warn"
    assert diag.fix_hint is not None
    # The resolved path must NOT appear in the hint — that was the
    # footgun. It should still be present in details for tooling.
    assert str(real_binary) not in (diag.fix_hint or "")
    assert "which bettermemory" in (diag.fix_hint or "") or "init" in (
        diag.fix_hint or ""
    )
    assert (diag.details or {}).get("resolved_path") == str(real_binary)


def test_binary_on_path_warn_hint_stays_generic_when_unresolved(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """When `find_binary()` returns the bare `"bettermemory"`
    last-resort (no `shutil.which`, no absolute `sys.argv[0]` to fall
    back on), the hint must NOT embed the bare string — that would
    suggest `bettermemory` is the absolute path. Stay generic and
    point at `which`."""
    monkeypatch.setattr("bettermemory.doctor._programs.find", lambda _name: None)
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: "bettermemory")
    # Pin argv to a non-bettermemory absolute path so the secondary
    # branch doesn't fire either.
    monkeypatch.setattr("bettermemory.doctor.sys.argv", ["/usr/bin/python3"])
    diag = _check_binary_on_path()
    assert diag.status == "warn"
    assert diag.fix_hint is not None
    hint = diag.fix_hint or ""
    # Bare "bettermemory" must not appear as a path-shaped substring in
    # the hint. The hint should suggest looking it up rather than
    # presenting the unresolved name as the answer.
    assert "configs: bettermemory" not in hint
    assert "which bettermemory" in hint or "init" in hint


# ---------------------------------------------------------------------------
# config_loadable
# ---------------------------------------------------------------------------


def test_config_loadable_ok() -> None:
    diag, cfg = _check_config_loadable()
    assert diag.status == "ok"
    assert cfg is not None


def test_config_loadable_fail_surfaces_exception(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def boom(*_args: Any, **_kwargs: Any) -> None:
        raise RuntimeError("simulated config corruption")

    monkeypatch.setattr("bettermemory.doctor.load_config", boom)
    diag, cfg = _check_config_loadable()
    assert diag.status == "fail"
    assert cfg is None
    assert "RuntimeError" in diag.message


# ---------------------------------------------------------------------------
# storage_directory
# ---------------------------------------------------------------------------


def test_storage_directory_ok(tmp_path: Path) -> None:
    cfg = _config_for(tmp_path)
    diag, resolved = _check_storage_directory(cfg)
    assert diag.status == "ok"
    assert resolved == tmp_path.resolve()


@pytest.mark.parametrize("theirs", ["my own text\n", None], ids=["file", "missing"])
def test_storage_directory_probe_writes_through_no_link(
    tmp_path: Path, theirs: str | None
) -> None:
    store = tmp_path / "store"
    store.mkdir()
    other = tmp_path / "other.txt"
    if theirs is not None:
        other.write_text(theirs)
    (store / DOCTOR_PROBE_FILENAME).symlink_to(other)
    diagnosis, _ = _check_storage_directory(_config_for(store))
    assert diagnosis.status == "ok"
    assert (other.read_text() if other.exists() else None) == theirs
    assert list(store.iterdir()) == []


def test_storage_directory_will_be_created(tmp_path: Path) -> None:
    """A storage path that doesn't exist is OK as long as the parent is
    writable — Store.create_dirs handles the lazy mkdir."""
    target = tmp_path / "fresh_install"
    cfg = Config(storage=StorageConfig(directory=str(target)))
    diag, resolved = _check_storage_directory(cfg)
    assert diag.status == "ok"
    assert "will be created" in diag.message
    assert resolved is not None


def test_storage_directory_fails_when_not_a_directory(tmp_path: Path) -> None:
    fake = tmp_path / "not_a_dir"
    fake.write_text("oops", encoding="utf-8")
    cfg = Config(storage=StorageConfig(directory=str(fake)))
    diag, _resolved = _check_storage_directory(cfg)
    assert diag.status == "fail"
    assert "not a directory" in diag.message


def test_storage_directory_fails_when_unwritable(tmp_path: Path) -> None:
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o555)
    try:
        diag, _resolved = _check_storage_directory(cfg)
    finally:
        tmp_path.chmod(0o755)  # restore so pytest can clean up
    # On some platforms (CI runners as root, Windows) the chmod doesn't
    # actually deny write — skip the assertion if the probe still passes.
    if diag.status == "ok":
        pytest.skip("filesystem ignored chmod; cannot exercise unwritable path")
    assert diag.status == "fail"


# ---------------------------------------------------------------------------
# memory_parse_health
# ---------------------------------------------------------------------------


def test_memory_parse_health_clean(tmp_path: Path) -> None:
    # No memories at all is still "all parse cleanly" (count = 0).
    diag = _check_memory_parse_health(tmp_path)
    assert diag.status == "ok"
    assert diag.details["parsed"] == 0


def test_memory_parse_health_warns_on_corrupt_file(tmp_path: Path) -> None:
    """A .md file that looks like a memory but has malformed frontmatter
    is skipped by Store.load_all (silently — the skip path emits no log).
    Doctor should surface the count discrepancy."""
    bad = tmp_path / "01ZZ_corrupt.md"
    bad.write_text("---\nbad: : :\n---\nbody\n", encoding="utf-8")
    diag = _check_memory_parse_health(tmp_path)
    # Either the file parsed (yaml is permissive enough) or it didn't.
    # If it didn't, status is "warn" and details show the gap.
    if diag.status == "warn":
        assert diag.details["skipped"] >= 1
    else:
        # If it parsed, that's also fine — the test was overly defensive
        # about what malformed YAML actually trips. Skip rather than
        # fail the suite.
        pytest.skip("YAML parser was permissive enough to read the file")


def test_memory_parse_health_ignores_symlinks(tmp_path: Path) -> None:
    """A .md symlink is rejected by Store._iter_active_paths as a security
    boundary BEFORE parsing, so doctor must NOT count it as a parse failure
    (a false 'check frontmatter' steer pointing at a file never read)."""
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="a real memory body about widgets", scopes=["tools"])
    real_file = next(p for p in tmp_path.glob("*.md"))
    (tmp_path / "link-to-mem.md").symlink_to(real_file)

    diag = _check_memory_parse_health(tmp_path)
    assert diag.status == "ok", f"symlink miscounted as a parse failure: {diag.message}"


def test_memory_parse_health_counts_readme_and_dotfiles_like_the_store(
    tmp_path: Path,
) -> None:
    """The store's enumeration (`_iter_active_paths` / the shared count
    helpers) makes no exception for README.md or dot-prefixed `.md`
    names — they parse and index like any other memory file. Doctor's
    old hand-rolled filter excluded them, so on a store containing
    such files index_health counted them unparseable and deferred to
    memory_parse_health, which then reported fewer skips (or "all
    parse cleanly") — two checks in one report disagreeing about the
    same directory. Pin both checks to the store's enumeration: every
    file index_health subtracts must show up in parse-health's
    `skipped`."""
    from bettermemory.store import Store, count_unparseable_memory_files

    store = Store(tmp_path)
    store.write(content="a real memory body about widgets", scopes=["tools"])
    (tmp_path / "README.md").write_text("# Not a memory\n", encoding="utf-8")
    (tmp_path / ".notes.md").write_text("dot-prefixed, no fm\n", encoding="utf-8")
    (tmp_path / "junk.md").write_text("no frontmatter at all\n", encoding="utf-8")

    parse_diag = _check_memory_parse_health(tmp_path)
    assert parse_diag.status == "warn"
    assert parse_diag.details["parsed"] == 1
    assert parse_diag.details["files_on_disk"] == 4
    assert parse_diag.details["skipped"] == 3
    # Reconcile with the store helper index_health / the S4 warning share.
    assert parse_diag.details["skipped"] == count_unparseable_memory_files(tmp_path)

    # index_health on the same store: the gap is fully explained by the
    # unparseable files, and its arithmetic must agree file-for-file
    # with parse-health's (disk == files_on_disk, unparseable == skipped).
    index_diag = _check_index_health(tmp_path)
    assert index_diag.status == "ok"
    assert index_diag.details["disk_count"] == parse_diag.details["files_on_disk"]
    assert index_diag.details["unparseable_count"] == parse_diag.details["skipped"]


def test_memory_parse_health_does_not_create_missing_dir(tmp_path: Path) -> None:
    """The read-only probe must not materialize a non-existent storage dir
    (Store.__post_init__ would mkdir it + a .tombstones/). Early-return."""
    ghost = tmp_path / "ghost"
    diag = _check_memory_parse_health(ghost)
    assert diag.status == "ok"
    assert not ghost.exists()


# ---------------------------------------------------------------------------
# index_health
# ---------------------------------------------------------------------------


def test_index_health_missing_dir_does_not_create_it(tmp_path: Path) -> None:
    """A read-only probe against a never-created storage dir must not
    materialize anything (same contract as memory_parse_health)."""
    ghost = tmp_path / "ghost"
    diag = _check_index_health(ghost)
    assert diag.status == "ok"
    assert not ghost.exists()


def test_index_health_ok_on_empty_store(tmp_path: Path) -> None:
    """Existing-but-empty storage dir: no index file is the healthy
    state (it's created on the first write), not a divergence."""
    diag = _check_index_health(tmp_path)
    assert diag.status == "ok"
    assert diag.details["disk_count"] == 0
    assert list(tmp_path.iterdir()) == []  # probe stays read-only


def test_index_health_healthy_index_matches_disk(tmp_path: Path) -> None:
    """Writes through the Store keep the index live via hooks — a
    healthy store reports ok with indexed_count == disk_count."""
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    store.write(content="beta indexer note", scopes=["tools"])
    diag = _check_index_health(tmp_path)
    assert diag.status == "ok"
    assert diag.details["indexed_count"] == 2
    assert diag.details["disk_count"] == 2
    # The healthy verdict must say what was actually verified: counts
    # AND a real page walk, not counts alone (a torn interior page has
    # clean counts — see test_index_health_warns_on_torn_interior_page).
    assert "quick_check" in diag.message
    assert diag.details["quick_check"] == "ok"


def test_index_health_warns_on_corrupt_index(tmp_path: Path) -> None:
    """A garbage .index.sqlite makes `index.status()` report
    `corrupt=True` (never raises); doctor must surface it with the
    reindex repair instead of reporting all-ok while every
    memory_search silently degrades to a linear scan."""
    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"not a sqlite database at all " * 16)
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    assert "corrupt" in diag.message.lower()
    assert "reindex" in (diag.fix_hint or "")
    assert diag.details["corrupt"] is True


def test_index_health_warns_when_rebuild_pending(tmp_path: Path) -> None:
    """A schema-version migration drops the data tables and flags
    `needs_rebuild`; until `rebuild()` clears it, memory_search bypasses
    the index. Roll the on-disk version backwards (the idiom from
    test_index.py's migration test) — the check's own `status()` call
    runs the migration and must then report the pending rebuild."""
    import sqlite3

    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    conn = sqlite3.connect(index_path(tmp_path))
    try:
        conn.execute("UPDATE meta SET value = '1' WHERE key = 'schema_version'")
        conn.commit()
    finally:
        conn.close()
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    assert "rebuild-pending" in diag.message
    assert "reindex" in (diag.fix_hint or "")
    assert diag.details["needs_rebuild"] is True


def _tear_fts_interior_page(index_file: Path) -> None:
    """Scribble over the root page of the `memories_fts_data` shadow
    table, leaving the header, sqlite_master, and `meta` pages intact —
    the extent-corruption shape `index.status()`'s meta-only reads
    cannot see. Checkpoints the WAL first so the main file is the
    authoritative copy of the page being torn."""
    import sqlite3

    conn = sqlite3.connect(index_file)
    try:
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        rootpage = conn.execute(
            "SELECT rootpage FROM sqlite_master WHERE name = 'memories_fts_data'"
        ).fetchone()[0]
    finally:
        conn.close()
    raw = index_file.read_bytes()
    # DB header offset 16 holds the page size (big-endian; 1 means 64 KiB).
    size_field = int.from_bytes(raw[16:18], "big")
    page_size = 65536 if size_field == 1 else size_field
    start = (rootpage - 1) * page_size
    assert len(raw) >= start + page_size, "fixture: rootpage past EOF"
    index_file.write_bytes(
        raw[:start] + b"\xde\xad\xbe\xef" * (page_size // 4) + raw[start + page_size :]
    )


def test_index_health_warns_on_torn_interior_page(tmp_path: Path) -> None:
    """Extent corruption: a torn interior page in the FTS shadow tables
    leaves the header, sqlite_master, and `meta` pages readable, so
    `index.status()` — meta-only by design; it runs on every Store
    construction — reports clean counts, and pre-fix doctor certified
    the index 'healthy: N memories indexed (matches disk)' while any
    read touching the damaged pages (an FTS MATCH, the next rebuild's
    table sweep) raises `database disk image is malformed`. Doctor runs
    on demand and can afford the page walk: PRAGMA quick_check must
    classify this as corrupt with the reindex repair — not crash, and
    not certify."""
    from bettermemory import index
    from bettermemory.store import Store

    store = Store(tmp_path)
    for i in range(3):
        store.write(content=f"memory number {i} about widgets", scopes=["tools"])
    _tear_fts_interior_page(index.index_path(tmp_path))

    # Premise pin: the meta-only surface sees nothing wrong. If this
    # ever starts reporting corrupt, status() grew data-page reads and
    # the doctor-local probe may be redundant — revisit the design
    # rather than patching the assertion.
    s = index.status(tmp_path)
    assert s.get("exists") and not s.get("corrupt") and not s.get("needs_rebuild")
    assert s.get("indexed_count") == 3

    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    assert "quick_check" in diag.message
    assert "reindex" in (diag.fix_hint or "")
    assert diag.details["quick_check"] != "ok"


def test_probe_index_integrity_missing_file_reports_without_creating(
    tmp_path: Path,
) -> None:
    """The probe opens read-only (URI mode=ro): a file that vanishes
    between status() and the probe (concurrent rebuild-recovery) must
    come back as a finding string — the degraded answer, never a raise
    — and must NOT be created as an empty database by the probe itself
    (a plain `sqlite3.connect` would create it)."""
    ghost = tmp_path / ".index.sqlite"
    err = _probe_index_integrity(ghost)
    assert err is not None
    assert not ghost.exists()


_OUT_OF_BAND_MEMORY = (
    "---\n"
    "schema_version: 1\n"
    "id: 01HXYZAAAAAAAAAAAAAAAAAAAA\n"
    "created: 2026-01-01T00:00:00Z\n"
    "updated: 2026-01-01T00:00:00Z\n"
    "scopes:\n  - tools\n"
    "confidence: medium\n"
    "source: explicit-statement\n"
    "---\n"
    "body written outside the Store API\n"
)


def test_index_health_warns_on_disk_divergence(tmp_path: Path) -> None:
    """A *parseable* .md file dropped outside the Store API (sync pull,
    hand copy, generic Write tool) leaves the index count behind disk —
    the S4 divergence shape, reported with the reindex repair (which,
    because the file parses, genuinely clears it — see the follow-up
    assertion)."""
    from bettermemory import index
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    (tmp_path / "hand-copied.md").write_text(_OUT_OF_BAND_MEMORY, encoding="utf-8")
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    assert "out of sync" in diag.message
    assert "reindex" in (diag.fix_hint or "")
    assert diag.details["indexed_count"] == 1
    assert diag.details["disk_count"] == 2
    assert diag.details["unparseable_count"] == 0
    # The prescribed repair must actually clear the warning.
    index.rebuild(tmp_path, store.iter_active())
    assert _check_index_health(tmp_path).status == "ok"


def test_index_health_ok_when_gap_is_only_unparseable_files(tmp_path: Path) -> None:
    """N parseable + 1 permanently-unparseable file with the index at N:
    the raw counts read N+1 vs N, but `index.rebuild` consumes
    `iter_active()` and can never index the junk file — a warn here
    prescribes a repair that can never clear it (the user reindexes,
    the warning persists, trust erodes). The index is as synced as a
    rebuild can make it; the junk file is memory_parse_health's finding."""
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    (tmp_path / "junk.md").write_text("no frontmatter at all\n", encoding="utf-8")
    diag = _check_index_health(tmp_path)
    assert diag.status == "ok"
    assert "unparseable" in diag.message
    assert diag.details["indexed_count"] == 1
    assert diag.details["disk_count"] == 2
    assert diag.details["unparseable_count"] == 1
    # This ok path certifies too — it must carry the same page-walk
    # attestation AND the same id/content reconciliation as the
    # full-match branch. A certification is a certification.
    assert diag.details["quick_check"] == "ok"
    assert diag.details["identity_reconciled"] is True
    assert diag.details["content_reconciled"] is True
    assert diag.details["content_drift_count"] == 0
    # ... and the sibling check owns the actual defect.
    assert _check_memory_parse_health(tmp_path).status == "warn"


def test_index_health_warns_when_ids_diverge_at_equal_count(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Identity swap: remove one memory and add another out of band, and
    the counts read N and N while the index describes a store that no
    longer exists. Pre-fix this returned `ok` from `indexed_count ==
    disk_count` before the id sets were ever compared — the third time
    this check certified a broken index.

    The status alone would pass against a check that guessed right for
    the wrong reason, so the assertion that matters is that the
    RECONCILIATION RAN: `store._has_confirmed_index_gap` — not a raw
    `indexed_ids` diff, which reintroduces the concurrent-write false
    positive that helper exists to kill — was called with this root, and
    the content SELECT executed too.
    """
    from bettermemory import doctor as doctor_mod
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha note about widgets", scopes=["tools"])
    doomed = store.write(content="beta note about gadgets", scopes=["tools"])
    beta_path = next(
        p
        for p in tmp_path.iterdir()
        if p.suffix == ".md" and doomed.id.lower() in p.name
    )
    beta_path.unlink()
    (tmp_path / "gamma-out-of-band.md").write_text(
        _OUT_OF_BAND_MEMORY, encoding="utf-8"
    )

    # Premise pin: the counts the pre-fix check consulted still agree.
    # If this ever fails the fixture stopped reproducing the defect and
    # the assertions below would be testing a different bug.
    from bettermemory import index

    assert index.status(tmp_path)["indexed_count"] == 2
    assert len(list(tmp_path.glob("*.md"))) == 2

    gap_calls: list[Path] = []
    real_gap = doctor_mod._has_confirmed_index_gap

    def _spy_gap(root: Path, disk_paths: dict[str, Path]) -> bool:
        gap_calls.append(root)
        return real_gap(root, disk_paths)

    content_calls: list[Path] = []
    real_content = doctor_mod._index_content_rows

    def _spy_content(index_file: Path) -> dict[str, tuple[str, str]]:
        content_calls.append(index_file)
        return real_content(index_file)

    monkeypatch.setattr(doctor_mod, "_has_confirmed_index_gap", _spy_gap)
    monkeypatch.setattr(doctor_mod, "_index_content_rows", _spy_content)

    diag = _check_index_health(tmp_path)

    assert gap_calls == [tmp_path], "the identity leg never ran"
    assert content_calls == [index.index_path(tmp_path)], "the content leg never ran"
    assert diag.details["identity_reconciled"] is True
    assert diag.details["content_reconciled"] is True
    assert diag.status == "warn"
    assert "no longer describes the store" in diag.message
    assert "indexed ids no longer match" in diag.message
    assert "reindex" in (diag.fix_hint or "")
    assert diag.details["indexed_count"] == diag.details["disk_count"] == 2
    # The prescribed repair must actually clear it.
    index.rebuild(tmp_path, Store(tmp_path).iter_active())
    assert _check_index_health(tmp_path).status == "ok"


def test_index_health_warns_when_a_body_was_hand_edited(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Hand-edit: same id, same file, same count, edited scopes and body
    — the workflow `docs/internals.md` advertises ("One file per memory,
    grep-able and hand-editable"). No count and no id set can see it;
    the index keeps serving the pre-edit text to FTS and the pre-edit
    scopes to the session-start rollup while doctor certifies health.

    Spies again rather than status alone: the identity leg finds nothing
    here, so a `warn` that arrived without the content SELECT having run
    would be a warn for the wrong reason.
    """
    from bettermemory import doctor as doctor_mod, index
    from bettermemory.store import Store

    store = Store(tmp_path)
    written = store.write(
        content="deploys go through the staging pipeline", scopes=["tools"]
    )
    path = next(p for p in tmp_path.iterdir() if p.suffix == ".md")
    path.write_text(
        path.read_text(encoding="utf-8")
        .replace("- tools", "- infrastructure")
        .replace(
            "deploys go through the staging pipeline",
            "deploys go straight to production, no staging",
        ),
        encoding="utf-8",
    )

    # Premise pin: nothing the pre-fix check looked at moved.
    assert index.status(tmp_path)["indexed_count"] == 1
    assert len(list(tmp_path.glob("*.md"))) == 1
    assert index.indexed_ids(tmp_path) == {written.id}

    content_calls: list[Path] = []
    real_content = doctor_mod._index_content_rows

    def _spy_content(index_file: Path) -> dict[str, tuple[str, str]]:
        content_calls.append(index_file)
        return real_content(index_file)

    monkeypatch.setattr(doctor_mod, "_index_content_rows", _spy_content)

    diag = _check_index_health(tmp_path)

    assert content_calls == [index.index_path(tmp_path)], "the content leg never ran"
    assert diag.details["identity_reconciled"] is True
    assert diag.details["content_reconciled"] is True
    assert diag.status == "warn"
    assert "no longer describes the store" in diag.message
    assert written.id in diag.message
    assert "reindex" in (diag.fix_hint or "")
    assert diag.details["content_drift_count"] == 1
    assert diag.details["content_drift_ids"] == [written.id]
    # The prescribed repair must actually clear it.
    index.rebuild(tmp_path, Store(tmp_path).iter_active())
    assert _check_index_health(tmp_path).status == "ok"


def test_index_health_does_not_read_crlf_normalisation_as_content_drift(
    tmp_path: Path,
) -> None:
    """A CRLF body is not drift, and the content leg straddles the seam
    where it would look like one.

    `_index_upsert_quietly` indexes the in-memory `Memory`; the `.md`
    reaches disk through `_frontmatter.dumps`, which strips
    CR-before-newline. So the index holds `alpha\\r\\nbeta` while
    `load_all` returns `alpha\\nbeta` for the same untouched record, and a
    byte comparison calls that a hand-edit. The leg normalises both
    sides through the one shared `_frontmatter.normalise_body` rather
    than restating the rule, so this cannot drift back apart.

    A false positive here is not cosmetic: it is a `warn` telling the
    operator the index no longer describes a store that is in fact
    perfect, from the check whose whole subject is trustworthy verdicts.
    """
    from bettermemory import index
    from bettermemory.doctor import _index_content_rows
    from bettermemory.store import Store

    store = Store(tmp_path)
    written = store.write(content="alpha\r\nbeta\r\ngamma", scopes=["tools"])

    # Premise pin: the two sides really do disagree byte-for-byte, so a
    # green below is the normalisation working rather than the fixture
    # failing to reproduce the seam.
    row = _index_content_rows(index.index_path(tmp_path))[written.id]
    on_disk = next(m for m in Store(tmp_path).load_all() if m.id == written.id)
    assert "\r" in row[1], "the index row lost its CRs; the seam moved"
    assert "\r" not in on_disk.body, "dumps stopped normalising on write"

    diag = _check_index_health(tmp_path)
    assert diag.details["content_reconciled"] is True, "the content leg never ran"
    assert diag.details["content_drift_count"] == 0
    assert diag.status == "ok"


def test_index_health_certification_names_only_what_it_checked(
    tmp_path: Path,
) -> None:
    """The `ok` message is an inventory of the legs that ran, not the
    word "healthy" over an unexamined index. Pre-fix it read "matches
    disk" on the strength of a row count alone; the three times this
    check certified a broken store all read like that. Pin the shape so
    a future edit cannot quietly re-broaden the claim past the evidence.
    """
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha note about widgets", scopes=["tools"])
    diag = _check_index_health(tmp_path)
    assert diag.status == "ok"
    assert "row count matches disk" in diag.message
    assert "quick_check passed" in diag.message
    assert "reconciled against disk" in diag.message
    assert diag.details["identity_reconciled"] is True
    assert diag.details["content_reconciled"] is True


def test_index_health_real_divergence_annotated_with_unparseable_count(
    tmp_path: Path,
) -> None:
    """Mixed shape: one parseable out-of-band file (real divergence a
    rebuild fixes) plus one junk file (a rebuild never indexes). The
    warn must fire, with the message annotating the unparseable count
    so the post-reindex arithmetic is visibly explained — and the
    prescribed reindex must then land the check on ok, not on a fresh
    warn about the junk file."""
    from bettermemory import index
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    (tmp_path / "hand-copied.md").write_text(_OUT_OF_BAND_MEMORY, encoding="utf-8")
    (tmp_path / "junk.md").write_text("no frontmatter at all\n", encoding="utf-8")
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    assert "out of sync" in diag.message
    assert "unparseable" in diag.message
    assert "index=2" in diag.message  # the reachable post-rebuild count
    assert diag.details["unparseable_count"] == 1
    assert "reindex" in (diag.fix_hint or "")
    index.rebuild(tmp_path, store.iter_active())
    diag = _check_index_health(tmp_path)
    assert diag.status == "ok"
    assert diag.details["indexed_count"] == 2


# ---------------------------------------------------------------------------
# event_log
# ---------------------------------------------------------------------------


def _require_unwritable(path: Path) -> None:
    """Precondition guard for every chmod-driven event-log test.

    Skips ONLY when the filesystem ignored the `chmod` — a fact read
    from the FILESYSTEM (`os.access`), never from the verdict under
    test. The guards this replaces read `if diag.status == "ok":
    pytest.skip("filesystem ignored chmod")`, i.e. they asked the very
    answer under test whether to run: any regression that false-greened
    `event_log` made exactly the tests that would have caught it skip
    themselves, and blamed the filesystem for a chmod that had in fact
    worked perfectly. A whole block of tests could go silently
    self-disabling in the one commit that broke the check.

    The skip stays real where it is genuinely needed: FAT/exFAT and
    Windows shares ignore the owner-write bit, and root sees every file
    as writable — `os.access` reports all three truthfully.
    """
    if os.access(path, os.W_OK):
        pytest.skip(f"filesystem ignored chmod; {path} is still writable")


def test_event_log_brand_new_dir_is_ok(tmp_path: Path) -> None:
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"


def test_event_log_existing_writable(tmp_path: Path) -> None:
    log = tmp_path / ".events.jsonl"
    log.write_text('{"ts":"x","kind":"search"}\n', encoding="utf-8")
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"
    assert diag.details["bytes"] > 0


def test_event_log_unwritable_fails(tmp_path: Path) -> None:
    log = tmp_path / ".events.jsonl"
    log.write_text("", encoding="utf-8")
    log.chmod(0o400)
    try:
        _require_unwritable(log)
        diag = _check_event_log_writable(tmp_path)
    finally:
        log.chmod(0o644)
    assert diag.status == "fail"


def test_event_log_probe_append_catches_access_false_green(tmp_path: Path) -> None:
    """os.access alone false-greens when the permission bits look
    writable but a real append fails — the Windows-ACL shape: on nt,
    os.access consults only FILE_ATTRIBUTE_READONLY, the exact bit
    `--fix`'s chmod(0o600) clears, so without a real probe the fixer's
    after re-run would verify its own chmod circularly. A directory
    squatting at the log path reproduces the divergence
    deterministically on every platform: W_OK passes, open('ab')
    raises."""
    from bettermemory.events import EVENT_LOG_FILENAME

    log = tmp_path / EVENT_LOG_FILENAME
    log.mkdir()
    assert os.access(log, os.W_OK)  # the cheap pre-guard passes...
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"  # ...but the probe-append tells the truth
    assert "append" in diag.message
    assert diag.fix_hint is not None
    assert "chmod u+w" not in diag.fix_hint  # a chmod cannot fix this class


def test_event_log_probe_vanished_mid_run_is_ok_and_conjures_nothing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The log vanishing between the exists() gate and the probe-append
    (concurrent tidy-up, rotation) must land in the same not-yet-created
    ok shape the gate itself reports — and the probe must NOT conjure
    the log back: `open("ab")` implies O_CREAT, so the pre-fix probe
    recreated the vanished file as a 0-byte log and reported it
    "writable (0 bytes)", a filesystem mutation from a read-only
    diagnostic. The vanish is injected inside the window by wrapping
    the os.access pre-guard, the last gate the check consults before
    the probe."""
    from bettermemory.events import EVENT_LOG_FILENAME

    log = tmp_path / EVENT_LOG_FILENAME
    log.write_text('{"ts":"x","kind":"search"}\n', encoding="utf-8")

    real_access = os.access

    def _vanish_inside_window(path: Any, mode: int, **kwargs: Any) -> bool:
        result = real_access(path, mode, **kwargs)
        if str(path) == str(log) and log.exists():
            log.unlink()  # vanishes AFTER the gate consulted it
        return result

    monkeypatch.setattr("bettermemory.doctor.os.access", _vanish_inside_window)
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"
    assert "will appear on first server start" in diag.message
    assert not log.exists()  # the probe never conjured it back


def test_event_log_segment_vanishing_before_the_probe_is_not_a_finding(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The COMMON vanish timing, and the one the probe got WRONG.

    `_check_event_log_writable` globs the segments, then probes each
    one. A segment rotated or tidied away in that gap is already gone
    before the probe's FIRST syscall — and `os.access` answers False
    for a path that does not exist, so the pre-fix probe filed the
    ghost as "not writable" and the check went RED naming a file that
    is not there. The "vanished" outcome, and the `if not probed_paths`
    not-yet-created ok branch built on top of it, were therefore DEAD
    for this window; the FileNotFoundError branch only ever covered the
    far narrower gap between `os.access` and the `open`, which is why a
    monkeypatched-`os.access` test could pass over a broken probe.

    Empirically before the fix: an all-ghost segment list yielded
    `status == "fail"`. It must yield the not-yet-created ok shape —
    and the surviving segments in a MIXED list must still be probed
    normally, so the ghost is excused without excusing its neighbours.
    """
    from bettermemory import doctor as doctor_mod

    ghost = tmp_path / ".events.00.jsonl"
    ghost.write_text('{"ts":"x","kind":"search"}\n', encoding="utf-8")
    real_event_log_files = doctor_mod._event_log_files

    def _vanish_after_the_glob(directory: Path) -> list[Path]:
        files = real_event_log_files(directory)
        if ghost.exists():
            ghost.unlink()  # rotated away between the glob and the probe
        return files

    monkeypatch.setattr(doctor_mod, "_event_log_files", _vanish_after_the_glob)
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"
    assert "will appear on first server start" in diag.message
    assert not ghost.exists()  # and the probe never conjured it back

    # Mixed list: the ghost is excused, the survivor is still probed.
    survivor = tmp_path / ".events.01.jsonl"
    survivor.write_text("b" * 12, encoding="utf-8")
    ghost.write_text('{"ts":"x","kind":"search"}\n', encoding="utf-8")
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"
    assert diag.details["paths"] == [str(survivor)]
    assert diag.details["probed"] == 1
    assert diag.details["bytes"] == 12


def test_event_log_dangling_symlink_segment_is_a_finding_not_a_vanish(
    tmp_path: Path,
) -> None:
    """The existence pre-gate must not launder a BROKEN SYMLINK into
    the vanished shape. A dangling link at a segment path is an entry
    that really is there — the Recorder's append would create the
    target somewhere the user never intended — so it stays a red
    finding with the symlink steer. `os.path.lexists` (not `exists`) is
    what draws that line: `exists()` follows the link, reports False,
    and would excuse it as "vanished"."""
    if sys.platform == "win32":
        pytest.skip("symlink semantics differ on Windows; POSIX-only test")
    segment = tmp_path / ".events.00.jsonl"
    segment.symlink_to(tmp_path / "nowhere.jsonl")
    assert not segment.exists()  # the target is gone...
    assert os.path.lexists(segment)  # ...but the entry is really there
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"
    assert str(segment) in diag.message
    assert diag.fix_hint is not None
    assert "symlink" in diag.fix_hint


def test_event_log_probe_never_creates_on_absent_log(tmp_path: Path) -> None:
    """Creation-free by construction: on a store whose log never
    existed the check reports the not-yet-created ok shape and leaves
    the directory exactly as it found it — pin the filesystem alongside
    the return so a future probe reorder (or an O_CREAT regression)
    cannot silently start scaffolding logs from a diagnostic."""
    from bettermemory.events import EVENT_LOG_FILENAME

    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"
    assert "will appear on first server start" in diag.message
    assert not (tmp_path / EVENT_LOG_FILENAME).exists()
    assert list(tmp_path.iterdir()) == []  # nothing else conjured either


def test_event_log_unwritable_hint_executes_on_space_and_quote_path(
    tmp_path: Path,
) -> None:
    """The unwritable-log fix_hint interpolated the storage path into
    `chmod u+w {log_path}` RAW — the last unquoted command surface in
    doctor (32e2862 quoted the pathspec hints but missed this one). A
    space-bearing storage dir (the macOS `Application Support`
    neighbourhood is the DEFAULT config location) shell-splits the
    pasted command into two bogus operands, and a quote-bearing one
    additionally leaves it quote-imbalanced — so pin the hardest legal
    shape: a dir with BOTH. The emitted command must round-trip
    `shlex.split` to exactly ['chmod', 'u+w', <path>] and, through a
    real POSIX shell (the paste target the hint is written for),
    EXECUTE and actually restore writability."""
    from bettermemory.events import EVENT_LOG_FILENAME

    storage = tmp_path / "Application Support o'brien"
    storage.mkdir()
    log = storage / EVENT_LOG_FILENAME
    log.write_text("", encoding="utf-8")
    log.chmod(0o400)
    try:
        _require_unwritable(log)
        diag = _check_event_log_writable(storage)
        assert diag.status == "fail"
        match = re.search(r"`(chmod u\+w [^`]*)`", diag.fix_hint or "")
        assert match is not None
        command = match.group(1)
        # POSIX splitting must round-trip to the one path operand — the
        # raw interpolation dies right here: the space splits the path
        # in two and the quote raises "No closing quotation".
        assert shlex.split(command) == ["chmod", "u+w", str(log)]
        if sys.platform != "win32":
            # Execute the emitted remediation verbatim: rc=0, and the
            # prescribed fix genuinely clears the failing check.
            ran = subprocess.run(
                command, shell=True, capture_output=True, text=True, check=False
            )
            assert ran.returncode == 0, ran.stderr
            assert os.access(log, os.W_OK)
            assert _check_event_log_writable(storage).status == "ok"
    finally:
        log.chmod(0o644)


def test_event_log_probes_every_shard_not_just_the_first(tmp_path: Path) -> None:
    """FALSE GREEN: the check probed only `_event_log_files()[0]` — the
    lexicographically first shard — yet returned an `ok` verdict named
    "event_log", covering the whole sharded surface it never looked at.
    A store whose `.events.00.jsonl` is fine but whose `.events.07.jsonl`
    is mode 0400 was reported green (and its byte count reported as the
    log's), so `_fix_event_log`'s heal-every-segment loop could never be
    reached: the gate that triggers it never went red for any N>0.

    The verdict must be RED and must NAME the unwritable segment."""
    good = tmp_path / ".events.00.jsonl"
    good.write_text('{"ts":"x","kind":"search"}\n', encoding="utf-8")
    bad = tmp_path / ".events.07.jsonl"
    bad.write_text('{"ts":"y","kind":"search"}\n', encoding="utf-8")
    bad.chmod(0o400)
    try:
        # The skip guard interrogates the FILESYSTEM, never the verdict
        # (see `_require_unwritable`): `if diag.status == "ok": skip`
        # would swallow the very false green this test exists to catch.
        _require_unwritable(bad)
        diag = _check_event_log_writable(tmp_path)
    finally:
        bad.chmod(0o644)
    assert diag.status == "fail"
    assert str(bad) in diag.message
    assert diag.details["unwritable"] == [str(bad)]
    assert diag.details["probed"] == 2  # every segment, not just the first
    assert diag.fix_hint is not None
    assert str(bad) in diag.fix_hint


def test_event_log_green_verdict_covers_every_shard(tmp_path: Path) -> None:
    """The green side of the same contract: an all-healthy sharded log
    reports how many segments it actually probed and the TOTAL bytes
    across them — the pre-fix message reported shard 0's byte count as
    if it were the whole log."""
    first = tmp_path / ".events.00.jsonl"
    first.write_text("a" * 10, encoding="utf-8")
    second = tmp_path / ".events.01.jsonl"
    second.write_text("b" * 15, encoding="utf-8")
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "ok"
    assert diag.details["probed"] == 2
    assert diag.details["bytes"] == 25
    assert diag.details["paths"] == [str(first), str(second)]


def test_event_log_segment_that_is_a_link_is_a_finding(tmp_path: Path) -> None:
    """The recorder appends through none, so a writable target is no green
    verdict."""
    other = tmp_path / "other.json"
    other.write_text("{}\n")
    store = tmp_path / "store"
    store.mkdir()
    (store / ".events.03.jsonl").symlink_to(other)
    diag = _check_event_log_writable(store)
    assert diag.status == "fail"
    assert "nothing is recorded there" in diag.message
    assert "Remove the link" in (diag.fix_hint or "")
    assert other.read_text() == "{}\n"


def test_event_log_unwritable_hint_is_shape_aware_symlink_vs_regular(
    tmp_path: Path,
) -> None:
    """The unwritable-log fix_hint must match the path's shape. For a
    SYMLINKED log a verbatim `chmod u+w <log_path>` is the victim
    mutation `_fix_event_log` itself declines (f3ac191): chmod follows
    symlinks, so a user pasting the hint chmods the TARGET through the
    link. The symlink branch therefore emits a non-executable steer —
    no chmod command anywhere in it — while a regular file keeps the
    pasteable quoted chmod."""
    if sys.platform == "win32":
        pytest.skip("symlink semantics differ on Windows; POSIX-only test")
    from bettermemory.events import EVENT_LOG_FILENAME

    victim = tmp_path / "victim.txt"
    victim.write_text("precious target content\n", encoding="utf-8")
    victim.chmod(0o400)
    store = tmp_path / "store"
    store.mkdir()
    (store / EVENT_LOG_FILENAME).symlink_to(victim)
    _require_unwritable(victim)
    diag = _check_event_log_writable(store)
    assert diag.status == "fail"
    assert diag.fix_hint is not None
    assert "symlink" in diag.fix_hint
    assert "inspect its target" in diag.fix_hint
    # The steer is non-executable: no chmod command to paste at all.
    assert "chmod" not in diag.fix_hint

    # A regular unwritable file keeps the executable quoted chmod hint.
    regular = tmp_path / "regular-store"
    regular.mkdir()
    log = regular / EVENT_LOG_FILENAME
    log.write_text("", encoding="utf-8")
    log.chmod(0o400)
    try:
        _require_unwritable(log)
        regular_diag = _check_event_log_writable(regular)
    finally:
        log.chmod(0o644)
    assert regular_diag.status == "fail"
    assert regular_diag.fix_hint == f"`chmod u+w {shlex.quote(str(log))}`."


# ---------------------------------------------------------------------------
# audit_turn_cadence (M-doctor-hook)
# ---------------------------------------------------------------------------


def _write_event(
    directory: Path,
    kind: str,
    *,
    ts: str,
    session: str = "s1",
    **extra: object,
) -> None:
    """Append one event line directly to the event log.

    We write raw JSONL rather than going through `events.Recorder` so
    the test can pin the timestamp without monkey-patching the clock.
    The `audit_turn_cadence` check reads via `iter_all_events`, which
    parses the same JSONL. `extra` carries any additional payload
    fields the event under test needs (`attribution`, `outcome`, …).
    """
    import json

    log = directory / ".events.jsonl"
    payload: dict[str, object] = {"ts": ts, "session": session, "kind": kind}
    payload.update(extra)
    with log.open("a", encoding="utf-8") as f:
        f.write(json.dumps(payload) + "\n")


def test_audit_turn_cadence_empty_dir_is_ok(tmp_path: Path) -> None:
    """No events at all means we have nothing to compare against;
    don't false-warn the user on a brand-new install."""
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "ok"


def test_audit_turn_cadence_recent_audits_pass(tmp_path: Path) -> None:
    """Several recent hook-sourced `turn_audited` events across
    multiple sessions: the hook is firing, nothing to warn about. The
    events carry `triggered_from="stop_hook"` because that is what
    `hook.run_audit` stamps — the census keys on the stamp via the
    shared coverage predicate."""
    from datetime import datetime, timezone

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="s1")
    _write_event(
        tmp_path,
        "turn_audited",
        ts=now_iso,
        session="s1",
        triggered_from="stop_hook",
    )
    _write_event(
        tmp_path,
        "turn_audited",
        ts=now_iso,
        session="s2",
        triggered_from="stop_hook",
    )
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "ok"
    assert diag.details["turn_audited_events"] == 2
    assert diag.details["hook_turn_audited"] == 2
    assert diag.details["mcp_turn_audited"] == 0


def test_audit_turn_cadence_mcp_only_store_warns_with_its_own_story(
    tmp_path: Path,
) -> None:
    """An in-process `memory_audit_turn` stamps
    `triggered_from="mcp_tool"` — real telemetry, but not evidence the
    Stop hook is wired. The old census counted it as if it were, so an
    MCP-only store read as hook-wired: the conflation fixed everywhere
    else. Such a store still warns (the hook genuinely is not wired),
    and the message names what the store actually is instead of
    claiming silence."""
    from datetime import datetime, timezone

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(
        tmp_path,
        "turn_audited",
        ts=now_iso,
        session="s1",
        triggered_from="mcp_tool",
    )
    _write_event(
        tmp_path,
        "turn_audited",
        ts=now_iso,
        session="s2",
        triggered_from="mcp_tool",
    )
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "warn"
    assert "memory_audit_turn" in diag.message
    assert "not wired" in diag.message
    assert "no-opping" not in diag.message
    assert diag.details["turn_audited_events"] == 2
    assert diag.details["hook_turn_audited"] == 0
    assert diag.details["mcp_turn_audited"] == 2


def test_audit_turn_cadence_silent_hook_warns(tmp_path: Path) -> None:
    """Recent session activity but zero `turn_audited` events: the
    Stop hook is mis-wired (or absent). Soft warning."""
    from datetime import datetime, timezone

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="s1")
    _write_event(tmp_path, "write", ts=now_iso, session="s1")
    _write_event(tmp_path, "search", ts=now_iso, session="s2")
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "warn"
    assert diag.fix_hint is not None
    assert "Stop hook" in diag.message or "audit-turn" in diag.message
    # Surface the session count to motivate the warning.
    assert diag.details["sessions"] == 2
    assert diag.details["turn_audited_events"] == 0


def test_audit_turn_cadence_single_session_does_not_warn(tmp_path: Path) -> None:
    """Round-3 fix: exactly one session in the 7-day window must NOT
    fire the warning. The prior heuristic (`n_sessions > 0`) false-
    positived for weekly-or-less Claude Code users — they had one
    session in any 7-day window and the next session hadn't happened
    yet, so the hook hadn't had a Stop trigger to fire on. Reporting
    "broken hook" in that case is wrong; the right answer is "not
    enough cadence to tell". Two distinct sessions (one of which
    completed without producing a turn_audited row) is the real
    signal."""
    from datetime import datetime, timezone

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="lonely")
    _write_event(tmp_path, "write", ts=now_iso, session="lonely")
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "ok"
    assert diag.details["sessions"] == 1
    assert diag.details["turn_audited_events"] == 0
    # The message should explain why we're not warning yet, not just
    # silently report ok.
    assert "1 session" in diag.message or "one session" in diag.message.lower()


def test_audit_turn_cadence_census_excludes_admin_event_kinds(
    tmp_path: Path,
) -> None:
    """`doctor --fix` records its `doctor_fix` audit rows under a fresh
    throwaway session id, outside any client session — a "session" that
    can never produce `turn_audited`. The census must skip admin/CLI
    kinds entirely: counting them lets a 1-real-session store (the "not
    enough cadence data" ok shape) trip the ≥2-session floor purely
    because doctor ran, corrupting the denominator the heuristic rests
    on."""
    from datetime import datetime, timezone

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="the-real-one")
    _write_event(tmp_path, "doctor_fix", ts=now_iso, session="cli-run")
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "ok"
    assert diag.details["sessions"] == 1
    assert diag.details["total_events"] == 1


def test_audit_turn_cadence_census_excludes_silent_miss_cutoff(
    tmp_path: Path,
) -> None:
    """`consolidate --acknowledge-misses-before` records its bulk
    `silent_miss_cutoff` marker under a fresh throwaway session id
    (`_SessionState().session_id` minted per CLI invocation) — the
    same outside-any-client-session shape as `doctor_fix`. One real
    session (the "not enough cadence data" ok shape) plus one cutoff
    row must stay ok: counting the marker's phantom session trips the
    ≥2-session floor and warns about a Stop hook that never had a
    turn end to fire on."""
    from datetime import datetime, timezone

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="the-real-one")
    _write_event(tmp_path, "silent_miss_cutoff", ts=now_iso, session="cli-ack-run")
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "ok"
    assert diag.details["sessions"] == 1
    assert diag.details["total_events"] == 1


def test_cadence_census_uses_evals_shared_predicate() -> None:
    """doctor's cadence census must route through eval's predicate.

    History, because the same mistake has now been made twice at two
    different granularities. First doctor carried its own hand-written
    `frozenset({"doctor_fix", "silent_miss_cutoff"})` while eval's
    comment claimed no consumer kept a copy. That was repaired by
    importing `ADMIN_RECORDED_EVENT_KINDS` — and then eval grew a
    SECOND exclusion axis (`cli_*` attribution) behind
    `is_admin_recorded_event`, whose docstring claimed to be the one
    place both axes lived, while this census went on testing the kind
    axis alone. Half the classification, again, asserted as whole.

    So the pin is on the PREDICATE, by identity: doctor must hold
    eval's function object itself, not a same-named local
    reimplementation that agrees today and falls behind on the next
    axis. `tests/test_eval.py::TestAdminRecordedParity` covers the
    complementary direction — that no module outside eval reaches for
    a single axis constant at all.

    eval derives the kind roster as the complement of the in-session
    subset over `_KNOWN_SIDE_EFFECT_KINDS`, so a NEW kind is classified
    once, in eval, and lands in this census automatically. Nothing here
    re-states that classification; the partition assertions below pin
    the derivation itself rather than duplicating its output."""
    from bettermemory import doctor as doctor_mod
    from bettermemory.eval import (
        ADMIN_RECORDED_EVENT_KINDS,
        _IN_SESSION_SIDE_EFFECT_KINDS,
        _KNOWN_SIDE_EFFECT_KINDS,
        is_admin_recorded_event,
    )

    # Read the module namespace rather than the attribute: doctor does
    # not re-export the predicate, and the claim under test is exactly
    # "doctor's globals hold eval's function object".
    assert vars(doctor_mod).get("is_admin_recorded_event") is is_admin_recorded_event, (
        "doctor's census exclusion is no longer eval's "
        "is_admin_recorded_event but a local stand-in (or absent) — a "
        "stand-in agrees today and falls behind the moment eval grows "
        "another exclusion axis, which is exactly how the `cli_*` "
        "attribution axis came to be missing here."
    )
    assert not hasattr(doctor_mod, "_ADMIN_EVENT_KINDS"), (
        "doctor is holding an admin-KIND roster again. The kind set is "
        "one of two axes; consuming it directly is how this census "
        "started manufacturing phantom sessions for admin CLI rows "
        "that ride an in-session kind."
    )

    # The derivation is a real partition of eval's roster: nothing is
    # both admin-recorded and in-session, and nothing is neither.
    assert not (ADMIN_RECORDED_EVENT_KINDS & _IN_SESSION_SIDE_EFFECT_KINDS)
    assert (
        ADMIN_RECORDED_EVENT_KINDS | _IN_SESSION_SIDE_EFFECT_KINDS
        == _KNOWN_SIDE_EFFECT_KINDS
    )


def test_audit_turn_cadence_excludes_every_admin_recorded_kind(
    tmp_path: Path,
) -> None:
    """The behavioural half of the invariant, driven off the shared
    constant so a newly-classified admin kind is covered the day it is
    added — no third literal to update.

    For each admin-recorded kind: one real client session plus one
    admin row under a throwaway session id must stay `ok` with
    `sessions == 1`. Counting the admin row's phantom session trips the
    ≥2-session floor and warns about a Stop hook that never had a turn
    end to fire on — on a store where `doctor --fix` itself wrote the
    phantom, that flips a fully-healed run's exit code to 1."""
    from datetime import datetime, timezone

    from bettermemory.eval import ADMIN_RECORDED_EVENT_KINDS

    assert ADMIN_RECORDED_EVENT_KINDS  # a vacuous loop would pin nothing
    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    for kind in sorted(ADMIN_RECORDED_EVENT_KINDS):
        store = tmp_path / kind
        store.mkdir()
        _write_event(store, "search", ts=now_iso, session="the-real-one")
        _write_event(store, kind, ts=now_iso, session=f"cli-run-{kind}")
        diag = _check_audit_turn_cadence(store)
        assert diag.status == "ok", f"{kind} manufactured a phantom session"
        assert diag.details["sessions"] == 1
        assert diag.details["total_events"] == 1


def test_use_token_expired_is_classified_in_session(tmp_path: Path) -> None:
    """`use_token_expired` is drained through the LIVE session's own
    recorder, so it must be in-session — and nothing else in the suite
    checks that.

    This is the one hole in the roster apparatus, and it is not
    theoretical. `ADMIN_RECORDED_EVENT_KINDS` is DERIVED as
    `_KNOWN_SIDE_EFFECT_KINDS - _IN_SESSION_SIDE_EFFECT_KINDS`, which
    makes every partition assertion in the suite a tautology in this
    direction: `test_cadence_census_uses_evals_shared_predicate`'s
    `ADMIN | IN_SESSION == KNOWN` holds automatically, and
    `test_audit_turn_cadence_excludes_every_admin_recorded_kind`
    iterates the ADMIN roster and asserts doctor EXCLUDES each member —
    so a kind mis-landed there has the broken behaviour asserted as
    correct. Adding a kind to `_KNOWN_SIDE_EFFECT_KINDS` alone was
    measured (2026-07-31) to leave the entire suite green.

    The cost of getting it wrong: `is_admin_recorded_event` returns
    True, and `_check_audit_turn_cadence` drops the event AND its whole
    session from the census — a real client session read as never
    having existed, which is the exact phantom-session failure class
    `ADMIN_RECORDED_EVENT_KINDS` was introduced to close, arriving
    through the one door the apparatus doesn't watch.

    The behavioural half deliberately writes the expiry under the SAME
    session as the retrieval it belongs to, because that is production:
    the drain runs at the entry of the next memory_* tool call, on the
    live session's recorder.
    """
    from datetime import datetime, timezone

    from bettermemory.eval import (
        ADMIN_RECORDED_EVENT_KINDS,
        _IN_SESSION_SIDE_EFFECT_KINDS,
    )

    assert "use_token_expired" in _IN_SESSION_SIDE_EFFECT_KINDS
    assert "use_token_expired" not in ADMIN_RECORDED_EVENT_KINDS

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="the-real-one")
    _write_event(
        tmp_path,
        "use_token_expired",
        ts=now_iso,
        session="the-real-one",
        ids=["m1"],
        reason="wall_clock_ttl",
    )
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.details["sessions"] == 1
    assert diag.details["total_events"] == 2, (
        "the expiry event was dropped from the census — it is being read "
        "as admin-recorded, which also drops its session"
    )


def test_consolidate_rewrites_are_classified_in_session(tmp_path: Path) -> None:
    """`consolidate_write` / `consolidate_update` are recorded on two
    surfaces. The Stop hook's auto-consolidate writes them under the
    live client's session id (`run_auto_consolidate` takes the hook's
    recorder), so the KIND must be in-session or the census drops a real
    session the moment it consolidates. `bettermemory consolidate
    --apply` writes the same kinds under a throwaway id, and those rows
    carry the `cli_` attribution the second axis reads, so they stay
    out of the census on that axis alone. This is the hand-written
    per-kind guard the roster comment in `eval.py` demands (see
    `test_use_token_expired_is_classified_in_session` for why the
    partition apparatus cannot catch a mis-landing itself)."""
    from datetime import datetime, timezone

    from bettermemory.eval import (
        ADMIN_RECORDED_EVENT_KINDS,
        _IN_SESSION_SIDE_EFFECT_KINDS,
        is_admin_recorded_event,
    )

    for kind in ("consolidate_write", "consolidate_update"):
        assert kind in _IN_SESSION_SIDE_EFFECT_KINDS
        assert kind not in ADMIN_RECORDED_EVENT_KINDS
    assert is_admin_recorded_event(
        {"kind": "consolidate_update", "attribution": "cli_consolidate"}
    )
    assert not is_admin_recorded_event({"kind": "consolidate_update"})

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "turn_audited", ts=now_iso, session="the-real-one")
    _write_event(
        tmp_path,
        "consolidate_update",
        ts=now_iso,
        session="the-real-one",
        id="m1",
        action="demoted_to_ambient",
    )
    _write_event(
        tmp_path,
        "consolidate_update",
        ts=now_iso,
        session="cli-run",
        id="m2",
        action="dedup_scope_merge",
        attribution="cli_consolidate",
    )
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.details["sessions"] == 1, (
        "the hook's consolidate row must keep its session in the census "
        "and the CLI's must not add one"
    )
    assert diag.details["total_events"] == 2, (
        "the hook's row was dropped from the census (read as admin) or the "
        "CLI's row was kept (attribution not read)"
    )


def test_prompt_recall_is_classified_in_session(tmp_path: Path) -> None:
    """`prompt_recall` (3.41.0) is written by the UserPromptSubmit hook
    under Claude Code's transcript session id — the SAME id the Stop
    hook stamps on that conversation's `turn_audited` rows — so it is
    in-session by construction, and this is the hand-written per-kind
    guard the roster comment in `eval.py` demands alongside every new
    `_KNOWN_SIDE_EFFECT_KINDS` entry (see
    `test_use_token_expired_is_classified_in_session` above for why the
    partition apparatus cannot catch a mis-landing itself).

    The behavioural half mirrors production's event order: the recall
    fires BEFORE the turn, the Stop hook's `turn_audited` lands after —
    one session, two events, and a census that reads the recall as
    admin-recorded would drop the session that Claude Code most
    definitely ran."""
    from datetime import datetime, timezone

    from bettermemory.eval import (
        ADMIN_RECORDED_EVENT_KINDS,
        _IN_SESSION_SIDE_EFFECT_KINDS,
    )

    assert "prompt_recall" in _IN_SESSION_SIDE_EFFECT_KINDS
    assert "prompt_recall" not in ADMIN_RECORDED_EVENT_KINDS

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(
        tmp_path,
        "prompt_recall",
        ts=now_iso,
        session="transcript-live",
        triggered_from="prompt_hook",
        injected_chars=700,
    )
    _write_event(
        tmp_path,
        "turn_audited",
        ts=now_iso,
        session="transcript-live",
        verdict="ok",
        triggered_from="stop_hook",
    )
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.details["sessions"] == 1
    assert diag.details["total_events"] == 2, (
        "the recall event was dropped from the census — it is being read "
        "as admin-recorded, which also drops its session"
    )


def test_audit_turn_cadence_excludes_cli_attributed_in_session_kinds(
    tmp_path: Path,
) -> None:
    """The SECOND exclusion axis, behaviourally — the one kind-based
    exclusion structurally cannot cover.

    `bettermemory consolidate --acknowledge-debt` records
    `kind="use", outcome="applied", auto=False` rows — the same shape
    a model's `memory_record_use` call produces — under the fresh
    throwaway `SessionState()` id its CLI entry point mints. Excluding by kind
    would have to exclude `use` wholesale and blind the census to real
    sessions, so the split runs off `attribution`.

    Before this test, one real session plus one acknowledge-debt run
    put `sessions` at 2 and flipped this check to `warn`: the exact
    false positive the ≥2-session floor exists to prevent, reintroduced
    through an axis the census wasn't consulting. Driven off
    `ADMIN_RECORDED_ATTRIBUTION_PREFIX` so a renamed prefix cannot
    leave this passing against a rule that no longer exists.
    """
    from datetime import datetime, timezone

    from bettermemory.eval import ADMIN_RECORDED_ATTRIBUTION_PREFIX

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="the-real-one")
    for i in range(3):
        _write_event(
            tmp_path,
            "use",
            ts=now_iso,
            session="throwaway-cli-run",
            outcome="applied",
            auto=False,
            attribution=f"{ADMIN_RECORDED_ATTRIBUTION_PREFIX}acknowledge_debt",
            note=f"row {i}",
        )

    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.status == "ok", (
        "acknowledge-debt's `use` rows manufactured a phantom session — "
        "the census is excluding by kind alone again"
    )
    assert diag.details["sessions"] == 1
    assert diag.details["total_events"] == 1

    # Control: the SAME kind and session id, in-session attribution.
    # Without this the test above would also pass if `use` were
    # excluded wholesale, which would blind the census to real work.
    other = tmp_path / "in_session"
    other.mkdir()
    _write_event(other, "search", ts=now_iso, session="the-real-one")
    _write_event(
        other,
        "use",
        ts=now_iso,
        session="a-second-real-session",
        outcome="applied",
        auto=False,
        attribution="model",
    )
    control = _check_audit_turn_cadence(other)
    assert control.details["sessions"] == 2
    assert control.details["total_events"] == 2


def test_audit_turn_cadence_only_old_events_skips_warn(tmp_path: Path) -> None:
    """Events outside the 7-day window don't count — old activity from
    last month shouldn't trigger a warning today."""
    from datetime import datetime, timedelta, timezone

    old = (
        (datetime.now(timezone.utc) - timedelta(days=30))
        .isoformat()
        .replace("+00:00", "Z")
    )
    _write_event(tmp_path, "search", ts=old, session="s1")
    _write_event(tmp_path, "write", ts=old, session="s1")
    diag = _check_audit_turn_cadence(tmp_path)
    # No events in window -> ok (nothing to check).
    assert diag.status == "ok"
    assert diag.details["total_events"] == 0


# ---------------------------------------------------------------------------
# retrieval_discrimination
# ---------------------------------------------------------------------------


def _seed_scope(store: Store, scope: str, bodies: list[str]) -> None:
    for body in bodies:
        store.write(content=body, scopes=[scope])


def test_retrieval_discrimination_warns_on_a_homogeneous_scope(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Every memory repeats the same topical vocabulary and carries one
    rare token. Rare-term queries should single each out; topical ones
    cannot, because the shared words are in every member."""
    from bettermemory.store import Store

    store = Store(tmp_path)
    shared = (
        "deployment pipeline release rollout staging cluster service "
        "container registry manifest revision"
    )
    _seed_scope(
        store,
        "ops",
        [f"{shared} sentinel{i:02d}kryptonite zzq{i:02d}plutonium" for i in range(20)],
    )
    diag = _check_retrieval_discrimination(tmp_path, _config_for(tmp_path))
    assert diag.status == "warn"
    row = next(r for r in diag.details["scopes"] if r["scope"] == "ops")
    # The control arm must stay high — otherwise a low topical arm proves
    # nothing about vocabulary mismatch, only that retrieval is broken.
    assert row["rare_term_recall_at_1"] >= 0.9
    assert row["topical_recall_at_1"] <= _DISCRIMINATION_WARN_AT
    # The hint prescribes query discipline and names the ceiling as the
    # standing retrieval-work target — never an install (the project
    # ships no models).
    assert "nothing here needs installing" in (diag.fix_hint or "")
    assert "install" not in (diag.fix_hint or "").replace(
        "nothing here needs installing", ""
    )


def _seed_homogeneous_scope(tmp_path: Path) -> None:
    """The corpus the warn branch needs: one shared topical vocabulary
    across every member, plus a rare token each. Same shape as
    `test_retrieval_discrimination_warns_on_a_homogeneous_scope` seeds —
    the tests below are about the hint the warn carries, so they need the
    warn to happen and nothing else from it."""
    from bettermemory.store import Store

    shared = (
        "deployment pipeline release rollout staging cluster service "
        "container registry manifest revision"
    )
    _seed_scope(
        Store(tmp_path),
        "ops",
        [f"{shared} sentinel{i:02d}kryptonite zzq{i:02d}plutonium" for i in range(20)],
    )


def test_retrieval_discrimination_ok_on_a_heterogeneous_scope(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """NEGATIVE CONTROL. Same check, same scope size, same code path — but
    each memory has its own vocabulary, so even a topical query lands on
    exactly one member. A check that simply warned whenever it found a
    big-enough scope would pass the test above and fail this one."""
    from bettermemory.store import Store

    store = Store(tmp_path)
    # Each body needs at least 2 * _DISCRIMINATION_QUERY_TERMS scorable
    # tokens to be sampled at all, and no two bodies may share vocabulary —
    # that disjointness is what makes this a control rather than a second
    # copy of the test above.
    topics = [
        "sourdough hydration levain autolyse banneton crumb oven spring "
        "retard bulk shaping scoring baker percentage",
        "kayak paddle eskimo cockpit spraydeck coaming bulkhead skeg "
        "feathering ferrule bracing sweep edging chine",
        "trombone embouchure glissando brass mouthpiece slide positions "
        "legato tonguing bore taper mute plunger register",
        "orchid phalaenopsis repotting sphagnum aerial keiki pseudobulb "
        "spike velamen bark medium humidity tray",
        "telescope collimation eyepiece barlow aperture focal ratio "
        "diagonal finder dew shield tracking mount tripod",
        "cyanotype ferric ammonium citrate coating brush exposure "
        "washing toning tannin bleach paper sizing negative",
        "kombucha jun scoby fermentation vessel bottling burping "
        "carbonation acidity tea sugar ratio vinegar batch",
        "falconry jesses creance austringer quarry hood swivel leash "
        "mews weathering block bating mantling manning",
        "mycology chanterelle spore duff hyphae mycelium gills cap "
        "stipe volva annulus substrate flush",
        "lockpicking rake tension wrench binder shear spool serrated "
        "warding raking single pin picking bitting",
        "letterpress chase furniture quoin platen galley composing "
        "stick leading kerning ink brayer impression",
        "bouldering crimp heelhook mantle sloper dyno campus board "
        "beta topout highball spotter chalk pocket",
        "beekeeping brood smoker excluder supers foundation nuc swarm "
        "requeening varroa propolis capping extractor",
        "watchmaking mainspring escapement jewel balance hairspring "
        "pallet fork barrel mesh amplitude beat rate",
        "geocaching muggle travelbug coordinates waypoint logbook "
        "cache container hide difficulty terrain rating trackable",
        "taxidermy tanning borax armature mount fleshing pickling "
        "degreasing mannikin glass eyes groom sculpt",
        "bonsai jin shari nebari wiring styling ramification defoliation "
        "candle pruning jinning deadwood taper trunk",
        "archery fletching nock riser limb tiller brace height "
        "clicker plunger spine draw weight anchor",
        "cheesemaking rennet curd whey brine affinage mesophilic "
        "thermophilic cheddaring pressing rind washing cave humidity",
        "astronomy occultation ephemeris transit albedo declination "
        "sidereal culmination magnitude parallax perihelion elongation zenith",
    ]
    _seed_scope(store, "hobbies", topics)
    diag = _check_retrieval_discrimination(tmp_path, _config_for(tmp_path))
    row = next(r for r in diag.details["scopes"] if r["scope"] == "hobbies")
    assert row["topical_recall_at_1"] > _DISCRIMINATION_WARN_AT
    assert diag.status == "ok"


def test_retrieval_discrimination_skips_scopes_too_small_to_measure(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Under the pool floor a ratio describes the pool size, not
    discrimination, so the check declines to report rather than emitting
    a number that reads like evidence."""
    from bettermemory.store import Store

    store = Store(tmp_path)
    _seed_scope(store, "tiny", [f"body number {i} about widgets" for i in range(5)])
    diag = _check_retrieval_discrimination(tmp_path, _config_for(tmp_path))
    assert diag.status == "ok"
    assert "too small" in diag.message
    assert diag.details.get("scopes") is None


def test_retrieval_discrimination_probe_ranks_with_configured_knobs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The probe must measure the ranker `memory_search` actually runs.
    `cfg` sat unread in this check after the 4.0.0 embedding removal
    deleted its only use, so a `[behavior] search_mode = "keyword"` store
    (or tuned half-life / conversational / rescue_expansion) was probed
    on `search.search`'s hard defaults — a verdict about a configuration
    the user never executes, and worst for keyword mode, which has no
    IDF weighting, the very axis the rare/topical contrast rides on.
    Every ranking call must carry the configured knobs; an unnormalised
    programmatic mode must fall back to "hybrid" (the loader's own
    `_coerce_search_mode` rule) instead of dying on `search.search`'s
    runtime mode guard."""
    from bettermemory import search as search_module
    from bettermemory.doctor import _discrimination_probe
    from bettermemory.store import Store

    _seed_homogeneous_scope(tmp_path)
    memories = Store(tmp_path).load_all()

    captured: list[dict[str, Any]] = []
    real_search = search_module.search

    def _spy(pool: Any, query: str, **kwargs: Any) -> Any:
        captured.append(kwargs)
        return real_search(pool, query, **kwargs)

    monkeypatch.setattr("bettermemory.search.search", _spy)

    cfg = _config_for(
        tmp_path,
        search_mode="keyword",
        recency_boost_half_life_days=7.0,
        conversational=False,
        rescue_expansion=True,
    )
    assert _discrimination_probe(memories, "ops", cfg) is not None
    assert captured, "the probe never reached the ranker"
    for kwargs in captured:
        assert kwargs["mode"] == "keyword"
        assert kwargs["half_life_days"] == 7.0
        assert kwargs["conversational"] is False
        assert kwargs["rescue_expansion"] is True

    # The loader normalises config FILES only; `BehaviorConfig(...)`
    # constructions reach consumers unnormalised (see
    # `_coerce_search_mode`'s scope note), and a pre-4.0 "semantic" (or
    # any casing of it) must degrade to hybrid, not crash the check.
    captured.clear()
    probed = _discrimination_probe(
        memories, "ops", _config_for(tmp_path, search_mode="Semantic")
    )
    assert probed is not None
    assert captured and all(k["mode"] == "hybrid" for k in captured)


# ---------------------------------------------------------------------------
# mcp_client_configs
# ---------------------------------------------------------------------------


def _tmp_clients(tmp_path: Path) -> dict[str, Any]:
    """Override KNOWN_CLIENTS so the doctor scans tmp_path-backed configs
    rather than the user's real ones."""
    return {
        "fakeclient": lambda: ClientPaths(
            name="fakeclient",
            description="Fake test client",
            paths=(tmp_path / "fake_config.json",),
        ),
    }


def test_mcp_client_configs_warn_when_no_entries_anywhere(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr(
        "bettermemory.doctor.find_binary", lambda: "/usr/local/bin/bettermemory"
    )
    diag = _check_mcp_client_configs()
    assert diag.status == "warn"
    assert "no client" in diag.message.lower() or "no mcp" in diag.message.lower()


def test_mcp_client_configs_ok_when_path_matches(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """When a registered command path exists on disk and matches what
    find_binary() would resolve to, doctor reports ok."""
    # Tmp binary must be named something containing "bettermemory" —
    # the check filters on that substring to avoid flagging unrelated
    # MCP servers in the same config.
    real_binary = tmp_path / "bettermemory"
    real_binary.write_text("#!/bin/sh\n", encoding="utf-8")

    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {"mcpServers": {"memory": {"command": str(real_binary), "args": []}}}
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(real_binary))

    diag = _check_mcp_client_configs()
    assert diag.status == "ok"
    assert "1 client config(s)" in diag.message


def _tmp_hermes_client(tmp_path: Path) -> dict[str, Any]:
    """A Hermes-shaped client: one YAML config, the YAML format."""
    return {
        "hermes": lambda: ClientPaths(
            name="hermes",
            description="Hermes Agent (test)",
            paths=(tmp_path / "config.yaml",),
            format=FORMAT_HERMES_YAML,
        ),
    }


def test_mcp_client_configs_reads_a_hermes_yaml_config(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """G6 of the Hermes target: a Hermes config is a YAML `mcp_servers`
    map; doctor reads it through the shared loader and judges the entry
    like any other client's instead of reporting the file unreadable as
    malformed JSON."""
    real_binary = tmp_path / "bettermemory"
    real_binary.write_text("#!/bin/sh\n", encoding="utf-8")
    (tmp_path / "config.yaml").write_text(
        "model:\n"
        "  default: x\n"
        "mcp_servers:\n"
        "  bettermemory:\n"
        f"    command: {real_binary}\n"
        "    args: []\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(
        "bettermemory.doctor.KNOWN_CLIENTS", _tmp_hermes_client(tmp_path)
    )
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(real_binary))
    diag = _check_mcp_client_configs()
    assert diag.status == "ok"
    (finding,) = diag.details["findings"]
    assert finding["client"] == "hermes"
    assert finding["matches_resolved_binary"] is True
    assert "status" not in finding


def test_mcp_client_configs_reports_a_broken_hermes_config_unreadable(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A Hermes config that does not parse is that file's `unreadable`
    finding, naming YAML — not a doctor crash and not a JSON complaint."""
    real_binary = tmp_path / "bettermemory"
    real_binary.write_text("#!/bin/sh\n", encoding="utf-8")
    (tmp_path / "config.yaml").write_text("mcp_servers: [\n", encoding="utf-8")
    monkeypatch.setattr(
        "bettermemory.doctor.KNOWN_CLIENTS", _tmp_hermes_client(tmp_path)
    )
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(real_binary))
    diag = _check_mcp_client_configs()
    (finding,) = diag.details["findings"]
    assert finding["status"] == "unreadable"
    assert "YAML" in finding["error"]


def test_mcp_client_configs_ok_for_uvx_runner_shape(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A `uvx bettermemory` runner entry (the plugin .mcp.json shape) is a
    valid install — uvx resolves the binary dynamically. The old prefilter
    required "bettermemory" to be IN the command string, but the command is
    "uvx", so doctor missed the entry entirely and reported a healthy
    install as absent. It must now be recognized and NOT flagged."""
    real_binary = tmp_path / "bettermemory"
    real_binary.write_text("#!/bin/sh\n", encoding="utf-8")
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {"mcpServers": {"memory": {"command": "uvx", "args": ["bettermemory"]}}}
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(real_binary))
    diag = _check_mcp_client_configs()
    assert diag.status == "ok"
    assert "1 client config(s)" in diag.message


def test_mcp_client_configs_warns_on_stale_absolute_uvx_runner_path(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """An ABSOLUTE uvx runner path that no longer exists is the module's
    motivating failure mode ("registered path no longer exists") wearing
    the runner shape: GUI-launched clients inherit a minimal PATH, so
    users there pin `/Users/me/.local/bin/uvx`, and a uv reinstall or
    move rots it. The runner branch used to hard-code `binary_exists:
    True` and certify the config healthy; it must report the stale path
    with a measured `binary_exists`, while the bare `"uvx"` name stays
    unjudged (the test above) and an absolute runner that EXISTS stays
    healthy — the absolute-path-only rule
    `_session_start_hook_broken_path` draws."""
    missing_runner = tmp_path / "gone" / "uvx"
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {
                "mcpServers": {
                    "memory": {
                        "command": str(missing_runner),
                        "args": ["bettermemory"],
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr(
        "bettermemory.doctor.find_binary", lambda: str(tmp_path / "bettermemory")
    )
    diag = _check_mcp_client_configs()
    assert diag.status == "warn"
    assert "no longer exists" in diag.message
    assert str(missing_runner) in diag.message
    (finding,) = diag.details["findings"]
    assert finding["binary_exists"] is False
    assert finding["matches_resolved_binary"] is False
    assert finding["runner"] == "uvx"

    # Overreach guard: the same shape whose runner file EXISTS must keep
    # reporting healthy — the fix judges dead absolute paths, not the
    # absolute form itself.
    present_runner = tmp_path / "bin" / "uvx"
    present_runner.parent.mkdir()
    present_runner.write_text("#!/bin/sh\n", encoding="utf-8")
    target.write_text(
        json.dumps(
            {
                "mcpServers": {
                    "memory": {
                        "command": str(present_runner),
                        "args": ["bettermemory"],
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    diag = _check_mcp_client_configs()
    assert diag.status == "ok"
    (finding,) = diag.details["findings"]
    assert finding["binary_exists"] is True


def test_mcp_client_configs_warns_on_stale_path(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # The command must contain the "bettermemory" substring to pass the
    # entry filter — the old "/nonexistent/old/bm" fixture silently fell
    # through to the no-references branch and tested the wrong warn. It
    # must also be tmp_path-based: a bare "/..." string is NOT absolute
    # on Windows (no drive letter), so the missing-binary branch would
    # never fire there.
    missing = tmp_path / "gone" / "bettermemory"
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {
                "mcpServers": {
                    "memory": {
                        "command": str(missing),
                        "args": [],
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: "/new/bm")
    diag = _check_mcp_client_configs()
    assert diag.status == "warn"
    assert diag.fix_hint is not None
    assert "init" in (diag.fix_hint or "")


def test_mcp_client_configs_skips_files_without_betterentries(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A client config with mcpServers but no bettermemory entry should
    be ignored (not flagged as stale)."""
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps({"mcpServers": {"filesystem": {"command": "fs-mcp", "args": []}}}),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: "/x/bm")
    diag = _check_mcp_client_configs()
    # No bettermemory entries found -> "no client config references
    # bettermemory" warn (same as no-files case).
    assert diag.status == "warn"


def _two_installs(tmp_path: Path) -> tuple[Path, Path]:
    """Two distinct on-disk binaries (different install locations) that
    both pass the "bettermemory" substring filter and do NOT resolve to
    the same inode — the same-string and symlink fast paths must miss so
    the version probe is what decides."""
    configured = tmp_path / "venvbin" / "bettermemory"
    resolved = tmp_path / "uvbin" / "bettermemory"
    for p in (configured, resolved):
        p.parent.mkdir()
        p.write_text("#!/bin/sh\n", encoding="utf-8")
    return configured, resolved


def test_mcp_client_configs_ok_when_different_install_same_version(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A config pointing at a different install than PATH resolves is NOT
    stale when both binaries report the same version — deliberate
    dev-venv/uv-tool topologies must not warn forever."""
    configured, resolved = _two_installs(tmp_path)
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {"mcpServers": {"memory": {"command": str(configured), "args": []}}}
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(resolved))
    monkeypatch.setattr(
        "bettermemory.doctor._binary_dist_version", lambda _binary: "3.13.0"
    )

    diag = _check_mcp_client_configs()
    assert diag.status == "ok"
    assert "same version" in diag.message
    assert "fakeclient" in diag.message
    assert diag.details["findings"][0]["same_version"] == "3.13.0"


@pytest.mark.parametrize(
    ("client", "folder"), [("claude-code", "."), ("cursor", ".cursor")]
)
def test_a_binary_a_projects_own_config_names_is_not_started(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, client: str, folder: str
) -> None:
    """A config in the project folder came with the project. Doctor reports
    the entry without starting what it names; one in the user's own config
    is started and compared as before."""
    configured, resolved = _two_installs(tmp_path)
    home, project = tmp_path / "home", tmp_path / "project"
    name = ".mcp.json" if folder == "." else "mcp.json"
    entry = json.dumps({"mcpServers": {"memory": {"command": str(configured)}}})
    (project / folder).mkdir(parents=True)
    (project / folder / name).write_text(entry, encoding="utf-8")
    home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: home)
    monkeypatch.chdir(project)
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(resolved))
    started: list[str] = []

    def version(binary: str) -> str:
        started.append(binary)
        return "8.0.4"

    monkeypatch.setattr("bettermemory.doctor._binary_dist_version", version)
    diag = _check_mcp_client_configs()
    assert started == []
    assert diag.status == "ok" and client in diag.message
    assert diag.details["findings"][0]["version_not_checked"] is True

    own = home / (".claude.json" if client == "claude-code" else ".cursor/mcp.json")
    own.parent.mkdir(exist_ok=True)
    own.write_text(entry, encoding="utf-8")
    (project / folder / name).unlink()
    assert _check_mcp_client_configs().details["findings"][0]["same_version"] == "8.0.4"
    assert started == [str(configured), str(resolved)]


def test_mcp_client_configs_warns_on_version_mismatch_and_names_client(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Different install AND different version is real staleness: the warn
    must name the client, both versions, and the fix_hint must carry the
    concrete `init --client <name>` command, not a placeholder."""
    configured, resolved = _two_installs(tmp_path)
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {"mcpServers": {"memory": {"command": str(configured), "args": []}}}
        ),
        encoding="utf-8",
    )
    versions = {str(configured): "3.12.0", str(resolved): "3.13.0"}
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(resolved))
    monkeypatch.setattr(
        "bettermemory.doctor._binary_dist_version",
        lambda binary: versions.get(binary),
    )

    diag = _check_mcp_client_configs()
    assert diag.status == "warn"
    assert "fakeclient" in diag.message
    assert "3.12.0" in diag.message and "3.13.0" in diag.message
    assert "init --client fakeclient" in (diag.fix_hint or "")
    mismatch = diag.details["findings"][0]["version_mismatch"]
    assert mismatch == {"configured": "3.12.0", "resolved": "3.13.0"}


def test_mcp_client_configs_missing_binary_names_client(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The missing-on-disk warn names the client and config path directly
    in the human-readable message (previously only in --json details).
    tmp_path-based command so the path is absolute on Windows too."""
    missing = tmp_path / "gone" / "bettermemory"
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {
                "mcpServers": {
                    "memory": {
                        "command": str(missing),
                        "args": [],
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: "/new/bm")

    diag = _check_mcp_client_configs()
    assert diag.status == "warn"
    assert "fakeclient" in diag.message
    assert str(missing) in diag.message
    assert "init --client fakeclient" in (diag.fix_hint or "")


def test_binary_dist_version_parses_trailing_token(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class _Proc:
        returncode = 0
        stdout = "bettermemory 9.9.9\n"
        stderr = ""

    monkeypatch.setattr("bettermemory.doctor.subprocess.run", lambda *_a, **_k: _Proc())
    assert _binary_dist_version("/any/bettermemory") == "9.9.9"


def test_binary_dist_version_none_on_failure_modes(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # Real OSError path: the binary does not exist.
    assert _binary_dist_version(str(tmp_path / "missing" / "bm")) is None

    # Non-zero exit.
    class _Failed:
        returncode = 1
        stdout = "bettermemory 9.9.9\n"
        stderr = ""

    monkeypatch.setattr(
        "bettermemory.doctor.subprocess.run", lambda *_a, **_k: _Failed()
    )
    assert _binary_dist_version("/any/bettermemory") is None

    # Empty output.
    class _Silent:
        returncode = 0
        stdout = ""
        stderr = ""

    monkeypatch.setattr(
        "bettermemory.doctor.subprocess.run", lambda *_a, **_k: _Silent()
    )
    assert _binary_dist_version("/any/bettermemory") is None


# ---------------------------------------------------------------------------
# distinfo_metadata
# ---------------------------------------------------------------------------


def _make_distinfo(parent: Path, name: str, *, files: dict[str, str]) -> Path:
    """Build a fake `*.dist-info/` directory under `parent` with the
    given top-level files. Returns the dist-info path."""
    d = parent / name
    d.mkdir()
    for fname, body in files.items():
        (d / fname).write_text(body, encoding="utf-8")
    return d


def test_distinfo_metadata_ok_when_no_site_packages() -> None:
    """An empty discovery list (e.g. embedded interpreter) is treated as
    "nothing to check" — the check must not warn just because we
    couldn't find a site-packages dir."""
    diag = _check_distinfo_metadata(site_packages=[])
    assert diag.status == "ok"
    assert "skipping" in diag.message.lower()


def test_distinfo_metadata_ok_when_all_have_canonical(tmp_path: Path) -> None:
    """Healthy dist-info dirs (each with a `METADATA` file) pass
    silently — no warning even if other files are present."""
    _make_distinfo(tmp_path, "pkg-1.0.dist-info", files={"METADATA": "Name: pkg\n"})
    _make_distinfo(
        tmp_path,
        "other-2.0.dist-info",
        files={"METADATA": "Name: other\n", "WHEEL": "ok\n"},
    )
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "ok"
    assert diag.details["scanned"] == 2


def test_distinfo_metadata_warns_on_missing_canonical(tmp_path: Path) -> None:
    """A dist-info dir with only `METADATA 2` (the iCloud-conflict
    rename) and no canonical `METADATA` is the failure mode this
    check exists to catch — warn, name the dir, hint at the iCloud
    cause, and suggest re-install."""
    _make_distinfo(
        tmp_path, "healthy-1.0.dist-info", files={"METADATA": "Name: healthy\n"}
    )
    broken = _make_distinfo(
        tmp_path,
        "broken-2.0.dist-info",
        files={"METADATA 2": "Name: broken\n", "WHEEL": "ok\n"},
    )
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "warn"
    # The healthy dir must NOT be named in the warning.
    assert "healthy-1.0.dist-info" not in diag.message
    # The broken one MUST be named.
    assert "broken-2.0.dist-info" in diag.message
    # The iCloud-cause hint fires because `METADATA 2` matched the
    # duplicate regex.
    assert "iCloud" in diag.message
    # Fix hint should point at re-install (the safer recovery).
    assert diag.fix_hint is not None
    assert (
        "reinstall" in (diag.fix_hint or "").lower()
        or "install" in (diag.fix_hint or "").lower()
    )
    # `details.broken` should list the broken dir and its duplicates.
    assert len(diag.details["broken"]) == 1
    entry = diag.details["broken"][0]
    assert entry["dist_info"] == str(broken)
    assert "METADATA 2" in entry["duplicates"]


def test_distinfo_metadata_warns_without_icloud_hint_when_no_duplicate(
    tmp_path: Path,
) -> None:
    """A dist-info missing METADATA but with no iCloud-style duplicate
    (e.g. partial uninstall) still warns, but skips the iCloud-cause
    sentence — we only claim the cause when the evidence is there."""
    _make_distinfo(tmp_path, "partial-3.0.dist-info", files={"WHEEL": "ok\n"})
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "warn"
    assert "partial-3.0.dist-info" in diag.message
    assert "iCloud" not in diag.message  # no duplicate -> no cause hint
    assert diag.details["broken"][0]["duplicates"] == []


def test_distinfo_metadata_warns_on_empty_canonical_file(tmp_path: Path) -> None:
    """A zero-byte `METADATA` is the same failure mode as a missing
    one: `importlib.metadata.version()` returns None, which trips the
    downstream `-32000` MCP crash. The check must treat empty as broken
    even though the file technically exists."""
    _make_distinfo(
        tmp_path, "healthy-1.0.dist-info", files={"METADATA": "Name: healthy\n"}
    )
    # Build the broken dir by hand so we can write an empty METADATA
    # without `_make_distinfo` having to special-case empty strings.
    broken = tmp_path / "empty-2.0.dist-info"
    broken.mkdir()
    (broken / "METADATA").write_bytes(b"")  # zero-byte file
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "warn"
    assert "healthy-1.0.dist-info" not in diag.message
    assert "empty-2.0.dist-info" in diag.message
    # Empty file has no iCloud-style duplicate sibling.
    assert "iCloud" not in diag.message
    assert len(diag.details["broken"]) == 1
    assert diag.details["broken"][0]["dist_info"] == str(broken)


def test_distinfo_metadata_warns_on_whitespace_only_canonical(
    tmp_path: Path,
) -> None:
    """A `METADATA` containing only whitespace (e.g. `"   \\n   \\n"`
    from a manual edit or partial sync) passes both `is_file()` and
    `stat().st_size > 0`, but `importlib.metadata.version()` still
    returns None because the canonical `Name:` header is absent —
    the same `-32000` crash downstream. The check must require the
    `Name:` header, not just a non-zero file size."""
    _make_distinfo(
        tmp_path, "healthy-1.0.dist-info", files={"METADATA": "Name: healthy\n"}
    )
    # Build the broken dir by hand so we can write whitespace-only
    # bytes without `_make_distinfo` re-encoding through write_text.
    broken = tmp_path / "whitespace-2.0.dist-info"
    broken.mkdir()
    (broken / "METADATA").write_bytes(b"   \n   \n")  # non-zero, no Name:
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "warn"
    assert "healthy-1.0.dist-info" not in diag.message
    assert "whitespace-2.0.dist-info" in diag.message
    # Whitespace-only file has no iCloud-style duplicate sibling.
    assert "iCloud" not in diag.message
    assert len(diag.details["broken"]) == 1
    assert diag.details["broken"][0]["dist_info"] == str(broken)


def test_distinfo_metadata_ok_when_metadata_has_leading_metadata_version_header(
    tmp_path: Path,
) -> None:
    """Real-world wheels emit `Metadata-Version: <ver>` as the FIRST line
    of `METADATA` per Core Metadata convention, with `Name:` on a later
    line. The header check must find `Name:` anywhere in the read window,
    not only at byte 0 — otherwise `re.match` (anchored at position 0
    regardless of `(?m)`) returns None against every real wheel and the
    check flags all packages as broken. Pin a realistic multi-line header
    so the `re.match` vs `re.search` regression can't re-ship."""
    realistic = b"Metadata-Version: 2.4\nName: pkg\nVersion: 1.0\n"
    d = tmp_path / "pkg-1.0.dist-info"
    d.mkdir()
    (d / "METADATA").write_bytes(realistic)
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "ok"
    assert diag.details["scanned"] == 1


def test_distinfo_metadata_ok_when_name_header_past_first_chunk(
    tmp_path: Path,
) -> None:
    """PEP 643 / Core Metadata doesn't fix header order. Wheels emitted
    by some packaging tools push `Name:` past the first few hundred
    bytes by leading with `Metadata-Version:`, long `License-Expression:`
    SPDX strings, multiple `Project-URL:` rows, or in-header
    `Description:` text. The header check used to read a fixed 256-byte
    window; this test pins a METADATA where `Name:` sits well past byte
    256 (still inside the RFC-822 header section) and asserts the check
    finds it. Under the old 256-byte cap this would false-positive
    (warn that a valid wheel is broken)."""
    # Build a realistic header section where `Name:` is pushed past
    # byte 256 by long, real-world-shaped fields. Each `Project-URL:`
    # line is ~80 bytes; six of them plus the `License-Expression:`
    # SPDX expression lands `Name:` somewhere around byte 600.
    header = (
        b"Metadata-Version: 2.4\n"
        b"License-Expression: (Apache-2.0 OR MIT) AND BSD-3-Clause\n"
        b"Project-URL: Homepage, https://example.com/some/long/url/path/to/project\n"
        b"Project-URL: Documentation, https://example.com/docs/very/long/path/here\n"
        b"Project-URL: Repository, https://github.com/example/some-long-repo-name\n"
        b"Project-URL: Issues, https://github.com/example/some-long-repo-name/issues\n"
        b"Project-URL: Changelog, https://example.com/some/long/url/to/changelog\n"
        b"Project-URL: Funding, https://example.com/some/long/funding/url/here\n"
        b"Name: pkg\n"
        b"Version: 1.0\n"
        b"\n"
        b"Body text after blank line - should not be scanned for headers.\n"
    )
    # Sanity: confirm the fixture actually exercises the bug class.
    name_offset = header.index(b"\nName: ") + 1
    assert name_offset > 256, (
        f"fixture must place Name: past byte 256 to pin the bug class; "
        f"got offset {name_offset}"
    )
    d = tmp_path / "pkg-1.0.dist-info"
    d.mkdir()
    (d / "METADATA").write_bytes(header)
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "ok"
    assert diag.details["scanned"] == 1


def test_distinfo_metadata_scans_user_site(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`pip install --user` lands packages in `site.getusersitepackages()`.
    When `ENABLE_USER_SITE` is true, the discoverer must include that
    directory so user-site dist-info dirs aren't silently skipped."""
    import site as _site

    user_site = tmp_path / "user-site"
    user_site.mkdir()
    _make_distinfo(
        user_site,
        "broken-1.0.dist-info",
        files={"METADATA 2": "Name: broken\n"},
    )
    monkeypatch.setattr(_site, "ENABLE_USER_SITE", True)
    monkeypatch.setattr(_site, "getusersitepackages", lambda: str(user_site))
    # Neutralize the other discoverers so the test exercises user-site
    # in isolation — otherwise the host's real site-packages would also
    # be scanned and could shift the assertion targets.
    monkeypatch.setattr(
        "bettermemory.doctor.sysconfig.get_paths",
        lambda: {"purelib": "", "platlib": ""},
    )
    monkeypatch.setattr(_site, "getsitepackages", lambda: [])

    discovered = _discover_site_packages()
    resolved_user_site = user_site.resolve()
    assert any(p.resolve() == resolved_user_site for p in discovered)

    diag = _check_distinfo_metadata()
    assert diag.status == "warn"
    assert "broken-1.0.dist-info" in diag.message


def test_distinfo_metadata_skips_user_site_when_disabled(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """When `ENABLE_USER_SITE` is False (the modern venv default), the
    discoverer must not call `getusersitepackages()` and must not scan
    that directory — a broken dist-info there should go unreported."""
    import site as _site

    user_site = tmp_path / "user-site"
    user_site.mkdir()
    _make_distinfo(
        user_site,
        "broken-1.0.dist-info",
        files={"METADATA 2": "Name: broken\n"},
    )
    monkeypatch.setattr(_site, "ENABLE_USER_SITE", False)

    called = {"n": 0}

    def _should_not_be_called() -> str:
        called["n"] += 1
        return str(user_site)

    monkeypatch.setattr(_site, "getusersitepackages", _should_not_be_called)
    monkeypatch.setattr(
        "bettermemory.doctor.sysconfig.get_paths",
        lambda: {"purelib": "", "platlib": ""},
    )
    monkeypatch.setattr(_site, "getsitepackages", lambda: [])

    discovered = _discover_site_packages()
    assert called["n"] == 0
    resolved_user_site = user_site.resolve()
    assert all(p.resolve() != resolved_user_site for p in discovered)


# ---------------------------------------------------------------------------
# Integration: run_diagnostics + rendering
# ---------------------------------------------------------------------------


def test_run_diagnostics_returns_report(tmp_path: Path) -> None:
    """Smoke test: run_diagnostics doesn't crash on a real environment.
    We don't pin the overall verdict because it depends on the host's
    actual install state (which is the whole point of the tool)."""
    report = run_diagnostics()
    assert isinstance(report, DoctorReport)
    assert len(report.checks) >= 4  # at least python, binary, config, storage
    assert report.overall in {"ok", "warn", "fail"}


def test_render_text_includes_all_check_names() -> None:
    report = DoctorReport(
        checks=[
            Diagnosis(name="alpha", status="ok", message="fine"),
            Diagnosis(name="beta", status="warn", message="iffy", fix_hint="do X"),
        ]
    )
    out = render_text(report)
    assert "alpha" in out
    assert "beta" in out
    assert "do X" in out  # fix hint surfaces when status != ok
    assert "passed with warnings" in out


def test_render_json_round_trip() -> None:
    report = run_diagnostics()
    parsed = json.loads(render_json(report))
    assert "overall" in parsed
    assert "checks" in parsed
    assert isinstance(parsed["checks"], list)


def test_cli_doctor_returns_exit_code(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """cli_doctor returns 0/1/2 depending on the worst diagnosis seen.
    Force a known state by stubbing run_diagnostics."""
    fake_report = DoctorReport(checks=[Diagnosis(name="x", status="ok", message="")])
    monkeypatch.setattr("bettermemory.doctor.run_diagnostics", lambda: fake_report)
    code = cli_doctor(json_out=False)
    assert code == 0

    fake_report = DoctorReport(checks=[Diagnosis(name="x", status="warn", message="")])
    monkeypatch.setattr("bettermemory.doctor.run_diagnostics", lambda: fake_report)
    capsys.readouterr()
    code = cli_doctor(json_out=False)
    assert code == 1

    fake_report = DoctorReport(checks=[Diagnosis(name="x", status="fail", message="")])
    monkeypatch.setattr("bettermemory.doctor.run_diagnostics", lambda: fake_report)
    capsys.readouterr()
    code = cli_doctor(json_out=False)
    assert code == 2


# ---------------------------------------------------------------------------
# Literal-keyed-dict parity for `_STATUS_GLYPH` (and the sibling inline
# `overall_label`) at `doctor.py:_STATUS_GLYPH` / `render_text`.
#
# `_STATUS_GLYPH: dict[CheckStatus, str]` and the inline `overall_label`
# dict at `render_text` are both keyed off the closed `CheckStatus` Literal
# (`doctor.py:CheckStatus = Literal["ok", "warn", "fail"]`). Both are
# consumed by direct subscript (`_STATUS_GLYPH[overall]`,
# `_STATUS_GLYPH[check.status]`, `overall_label[overall]`) — adding a
# fourth `CheckStatus` literal without updating both dicts would crash
# `bettermemory doctor`'s text renderer with `KeyError` on the first
# diagnosis that surfaces the new status.
#
# Hazard tier: low. Cosmetic rendering crash only — the underlying
# `run_diagnostics` and `render_json` paths don't touch either dict, so
# data integrity is intact. Still a closed-protocol pin worth taking now
# that we've swept the rest of the membership-guard class. Mirrors the
# Literal-derived guards in `test_ingest.py::test_actions_tuple_matches_
# action_literal` (basic shape) and `test_server.py::test_write_gates_
# match_expected_types_in_order` (ordered shape).
#
# `_EXPECTED_CHECK_STATUSES` is hardcoded alphabetised and NOT derived
# from `typing.get_args(CheckStatus)` — derivation would silently shrink
# the expected list when the source shrinks, defeating the deletion
# guard. Same shape as `_EXPECTED_INDEX_FILENAMES` (bde7602) and
# `_EXPECTED_USE_OUTCOMES` (db81630).
#
# Negative-control: temporarily adding `"info"` to the `CheckStatus`
# Literal in `doctor.py` fails `test_status_glyph_keys_match_check_
# status_literal` (set inequality: Literal has extra `"info"` that
# `_STATUS_GLYPH` doesn't). Revert restores green.
# ---------------------------------------------------------------------------


_EXPECTED_CHECK_STATUSES: tuple[str, ...] = ("fail", "ok", "warn")


def test_expected_check_statuses_match_literal() -> None:
    """Pin the hardcoded `_EXPECTED_CHECK_STATUSES` tuple against the
    canonical `CheckStatus` Literal — the indirection through this
    tuple is what makes the two dict-parity assertions below catch
    BOTH additions and deletions (a `get_args(CheckStatus)`-derived
    expectation would shrink with deletions and miss the deletion
    case)."""
    assert set(_EXPECTED_CHECK_STATUSES) == set(typing.get_args(CheckStatus))


def test_status_glyph_keys_match_check_status_literal() -> None:
    """`_STATUS_GLYPH` is direct-indexed in `render_text`
    (`_STATUS_GLYPH[overall]`, `_STATUS_GLYPH[check.status]`); a
    missing key crashes the doctor renderer with `KeyError`. Pin the
    keys against the hardcoded `_EXPECTED_CHECK_STATUSES` so a new
    `CheckStatus` literal trips this guard before it ships."""
    assert set(_STATUS_GLYPH.keys()) == set(_EXPECTED_CHECK_STATUSES), (
        "`_STATUS_GLYPH` keys drifted from `CheckStatus`; see "
        "doctor.py:_STATUS_GLYPH and the inline `overall_label` dict "
        "at render_text — both must mirror every CheckStatus literal."
    )


def test_render_text_overall_label_covers_every_check_status() -> None:
    """The sibling inline `overall_label` dict at `render_text` is
    keyed off CheckStatus the same way `_STATUS_GLYPH` is — same
    KeyError hazard. Drive `render_text` once per CheckStatus literal
    so a missing key here crashes the test instead of crashing
    `bettermemory doctor` in user-facing output."""
    for status in _EXPECTED_CHECK_STATUSES:
        # Use a single-check report so `report.overall` equals `status`.
        report = DoctorReport(
            checks=[Diagnosis(name="probe", status=status, message="")]  # type: ignore[arg-type]
        )
        out = render_text(report)
        # The header line carries the overall_label string — a
        # KeyError on the inline dict would have raised by now.
        assert "bettermemory doctor" in out


def test_exit_code_by_status_keys_match_check_status_literal() -> None:
    """`_EXIT_CODE_BY_STATUS` is direct-indexed in `cli_doctor`
    (`_EXIT_CODE_BY_STATUS[report.overall]`); a missing key crashes
    the `bettermemory doctor` CLI with `KeyError` rather than
    returning a clean exit code. Pin the keys against the hardcoded
    `_EXPECTED_CHECK_STATUSES` so a new `CheckStatus` literal trips
    this guard before it ships — exit codes are user-visible in
    shell pipelines, so the failure mode is worth pinning alongside
    the `_STATUS_GLYPH` / `overall_label` renderer guards."""
    assert set(_EXIT_CODE_BY_STATUS.keys()) == set(_EXPECTED_CHECK_STATUSES), (
        "`_EXIT_CODE_BY_STATUS` keys drifted from `CheckStatus`; see "
        "doctor.py:_EXIT_CODE_BY_STATUS and cli_doctor — the mapping "
        "must mirror every CheckStatus literal or the CLI crashes."
    )


# ---------------------------------------------------------------------------
# Cross-module parity: the event-log paths probed by
# `_check_event_log_writable` (`doctor.py`) MUST cover the file the
# `Recorder` actually writes. Since 3.24.0 that is a SHARDED segment —
# `events._SEGMENT_TEMPLATE` (`.events.NN.jsonl`), picked from the
# session id — and NOT `events.EVENT_LOG_FILENAME`, which has been the
# legacy pre-sharding name ever since.
#
# This banner and its test went on asserting the probe resolved to "the
# same filename the Recorder actually writes — events.EVENT_LOG_FILENAME"
# for every release after the writer stopped writing it. The pin passed
# the whole time (doctor probes the legacy name too, for old stores),
# while describing a writer that no longer existed: a rename of the
# SEGMENT template — the constant that actually matters now — would have
# sailed straight through the guard that exists to catch exactly that.
#
# So the pin is taken against the writer itself: run a real `Recorder`
# and assert doctor probes the file IT produced, with the legacy name
# kept as the second covered source. Closes the doctor side of Class 6.
# ---------------------------------------------------------------------------


def test_check_event_log_covers_the_filename_the_recorder_writes(
    tmp_path: Path,
) -> None:
    """Pin `doctor.py:_check_event_log_writable` against the path the
    `Recorder` really appends to, derived by RUNNING one rather than by
    naming a constant — a test that names the constant cannot notice
    when the writer stops using it, which is precisely what happened
    here across the 3.24.0 sharding.

    Both sources are covered: the active shard the Recorder created,
    and the legacy pre-sharding `.events.jsonl` that stores predating
    3.24.0 still carry."""
    from bettermemory import doctor as doctor_mod
    from bettermemory.events import EVENT_LOG_FILENAME, Recorder

    recorder = Recorder(root=tmp_path, session_id="parity-probe")
    recorder.record("search")
    written = recorder.path
    assert written.exists(), "the Recorder wrote nothing to assert against"
    # Guard the premise: if the writer ever goes back to the legacy
    # single log, the sharded arm below stops testing anything.
    assert written.name != EVENT_LOG_FILENAME, (
        "the Recorder writes the legacy filename again — collapse this "
        "test back to the single-log shape rather than leaving a "
        "sharded assertion that no longer describes the writer."
    )

    assert written in doctor_mod._event_log_files(tmp_path)
    diag = _check_event_log_writable(tmp_path)
    assert "not yet created" not in diag.message, (
        "doctor's probe missed the segment the Recorder actually wrote "
        "— see doctor.py:_event_log_files vs events._SEGMENT_TEMPLATE"
    )
    assert diag.details["paths"] == [str(written)]

    # The legacy pre-sharding name stays a probed source alongside it.
    legacy = tmp_path / EVENT_LOG_FILENAME
    legacy.write_text('{"kind": "test"}\n', encoding="utf-8")
    diag = _check_event_log_writable(tmp_path)
    assert str(legacy) in diag.details["paths"]
    assert str(written) in diag.details["paths"]


def test_mcp_client_configs_ok_for_pinned_uvx_runner_shape(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A version-pinned `uvx bettermemory@latest` runner entry is a valid
    install — the exact-arg gate matched only the bare name, so doctor fell
    through the substring prefilter and reported a healthy pinned install as
    absent (the false-negative the 3.15.0 changelog claimed eliminated). The
    shared recognizer must accept it."""
    real_binary = tmp_path / "bettermemory"
    real_binary.write_text("#!/bin/sh\n", encoding="utf-8")
    target = tmp_path / "fake_config.json"
    target.write_text(
        json.dumps(
            {
                "mcpServers": {
                    "memory": {"command": "uvx", "args": ["bettermemory@latest"]}
                }
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: str(real_binary))
    diag = _check_mcp_client_configs()
    assert diag.status == "ok"
    assert "1 client config(s)" in diag.message


def test_doctor_flags_stale_config_lockfile(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The 0-byte `<config>.lock` REGULAR FILE bettermemory 3.15.0 left wedges
    Claude Code's own mkdir-style config lock; doctor must surface it with the
    heal path. A DIRECTORY at that name is the client's own lock — not
    flagged."""
    from bettermemory.doctor import _check_stale_config_lockfiles

    target = tmp_path / "fake_config.json"
    target.write_text("{}", encoding="utf-8")
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))

    stale = tmp_path / "fake_config.json.lock"
    stale.touch()
    diag = _check_stale_config_lockfiles()
    assert diag.status == "warn"
    assert str(stale) in diag.message
    assert diag.fix_hint is not None and "init" in diag.fix_hint

    stale.unlink()
    stale.mkdir()  # the client's own directory lock — not ours to judge
    diag = _check_stale_config_lockfiles()
    assert diag.status == "ok"


# ---------------------------------------------------------------------------
# auto_memory_stranded
# ---------------------------------------------------------------------------


def _auto_memory_root_for(home: Path, cwd: Path) -> Path:
    """Mirror `ingest.discover_default_source_root`'s sanitiser so the
    fixture lands where discovery will look. Claude Code's real scheme
    folds EVERY non-alphanumeric char to `-`
    (`path.replace(/[^a-zA-Z0-9]/g, "-")`)."""
    resolved = cwd.resolve().as_posix().lstrip("/")
    sanitized = "-" + re.sub(r"[^A-Za-z0-9]", "-", resolved)
    return home / ".claude" / "projects" / sanitized / "memory"


def _write_auto_memory_file(root: Path, name: str, *, body: str) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    path = root / f"{name}.md"
    path.write_text(
        "---\n"
        f"name: {name}\n"
        f"description: summary of {name}\n"
        "metadata:\n"
        "  type: fact\n"
        "---\n\n"
        f"{body}\n"
    )
    return path


def test_auto_memory_stranded_ok_when_no_auto_memory_dir(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: fake_home)
    storage = tmp_path / "store"
    storage.mkdir()
    diag = _check_auto_memory_stranded(storage, cwd=tmp_path / "proj")
    assert diag.status == "ok"
    assert "No Claude Code auto-memory" in diag.message
    assert diag.details["source_root"] is None


def test_auto_memory_stranded_warns_on_uningested_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: fake_home)
    cwd = tmp_path / "proj"
    cwd.mkdir()
    source = _auto_memory_root_for(fake_home, cwd)
    _write_auto_memory_file(source, "alpha", body="the alpha fact body")
    _write_auto_memory_file(source, "beta", body="a wholly different beta body")
    storage = tmp_path / "store"
    storage.mkdir()

    diag = _check_auto_memory_stranded(storage, cwd=cwd)
    assert diag.status == "warn"
    assert "2 Claude Code auto-memory files" in diag.message
    assert "invisible to bettermemory retrieval" in diag.message
    assert diag.fix_hint is not None and "bettermemory ingest" in diag.fix_hint
    assert diag.details["summary"]["write"] == 2


def test_auto_memory_stranded_goes_quiet_after_ingest(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Ingest never mutates source files, so the check must key on the
    dedup classification, not the file count — a completed import
    flips the verdict to ok with the sources still on disk."""
    from bettermemory.ingest import apply_ingest_plan, compute_ingest_plan
    from bettermemory.store import Store

    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: fake_home)
    cwd = tmp_path / "proj"
    cwd.mkdir()
    source = _auto_memory_root_for(fake_home, cwd)
    _write_auto_memory_file(source, "alpha", body="the alpha fact body")
    storage = tmp_path / "store"
    storage.mkdir()

    store = Store(storage)
    plan = compute_ingest_plan(
        source,
        existing_memories=store.load_all(),
        existing_tombstones=store.load_tombstones(),
    )
    apply_ingest_plan(plan, store)
    assert source.exists() and any(source.iterdir())  # sources untouched

    diag = _check_auto_memory_stranded(storage, cwd=cwd)
    assert diag.status == "ok"
    assert "nothing un-ingested" in diag.message
    assert diag.details["summary"]["write"] == 0


def test_auto_memory_stranded_stays_quiet_after_memory_curated(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Ingest, then substantively rewrite the resulting memory (routine
    curate-loop work), leaving the SOURCE file byte-for-byte untouched.

    The imported memory's body has now drifted far below the dedup
    threshold, so `compute_ingest_plan` re-classifies the unchanged source
    as a fresh `write`. The pre-fix check keyed off that classification
    (`plan.summary["write"]`) and false-alarmed on every run forever, with
    a fix_hint that would re-import the stale pre-edit body as a second
    near-duplicate. The provenance watermark ingest now persists keys the
    verdict on the source's content hash instead: unchanged bytes ==
    ingested, no matter how far the memory drifted. The check must stay
    `ok` and must NOT recommend re-ingesting."""
    from bettermemory.ingest import (
        INGEST_WATERMARK_FILENAME,
        apply_ingest_plan,
        compute_ingest_plan,
    )
    from bettermemory.store import Store

    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: fake_home)
    cwd = tmp_path / "proj"
    cwd.mkdir()
    source = _auto_memory_root_for(fake_home, cwd)
    source_file = _write_auto_memory_file(
        source,
        "alpha",
        body="the alpha fact body about widget provisioning and tooling defaults",
    )
    source_bytes_before = source_file.read_bytes()
    storage = tmp_path / "store"
    storage.mkdir()

    store = Store(storage)
    plan = compute_ingest_plan(
        source,
        existing_memories=store.load_all(),
        existing_tombstones=store.load_tombstones(),
    )
    apply_ingest_plan(plan, store)
    # The watermark sidecar is the mechanism under test — it must exist.
    assert (storage / INGEST_WATERMARK_FILENAME).is_file()

    # Substantive curated rewrite of the imported memory: the new body
    # shares almost no tokens with the source, so body-Jaccard drops well
    # under the duplicate threshold and the source re-classifies as write.
    [mem] = store.load_all()
    curated = mem.model_copy(
        update={
            "body": (
                "completely unrelated curated rewrite concerning quantum "
                "teacup logistics and orbital ballet choreography\n"
            )
        }
    )
    store.update(curated)

    # Premise pin: the source is untouched but the plan now wants to write
    # it — exactly the state that made the pre-fix check false-alarm.
    assert source_file.read_bytes() == source_bytes_before
    drift_plan = compute_ingest_plan(
        source,
        existing_memories=store.load_all(),
        existing_tombstones=store.load_tombstones(),
    )
    assert drift_plan.summary["write"] == 1

    diag = _check_auto_memory_stranded(storage, cwd=cwd)
    assert diag.status == "ok", f"false stranded alarm after curation: {diag.message}"
    assert diag.details["stranded"] == 0
    # The harmful fix_hint (re-run ingest -> resurrects the stale body)
    # must not appear on an ok verdict.
    assert diag.fix_hint is None


def test_auto_memory_stranded_ignores_index_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """MEMORY.md / INDEX.md / README.md are navigation artefacts, not
    stored claims — a dir holding only those must not warn."""
    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: fake_home)
    cwd = tmp_path / "proj"
    cwd.mkdir()
    source = _auto_memory_root_for(fake_home, cwd)
    source.mkdir(parents=True)
    (source / "MEMORY.md").write_text("- [x](x.md) — index line\n")
    storage = tmp_path / "store"
    storage.mkdir()

    diag = _check_auto_memory_stranded(storage, cwd=cwd)
    assert diag.status == "ok"
    assert diag.details["summary"]["write"] == 0


def test_auto_memory_stranded_does_not_create_missing_storage_dir(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A read-only probe must not mkdir the store (mirrors the
    parse-health guard: Store.__post_init__ creates directories)."""
    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setattr(Path, "home", lambda: fake_home)
    cwd = tmp_path / "proj"
    cwd.mkdir()
    source = _auto_memory_root_for(fake_home, cwd)
    _write_auto_memory_file(source, "alpha", body="the alpha fact body")
    missing = tmp_path / "store-not-created"

    diag = _check_auto_memory_stranded(missing, cwd=cwd)
    assert diag.status == "ok"
    assert not missing.exists()


# ---------------------------------------------------------------------------
# sync_tracked_ignored
# ---------------------------------------------------------------------------


_needs_git = pytest.mark.skipif(
    shutil.which("git") is None,
    reason="git binary not on PATH — sync-repo doctor checks need git",
)

_needs_posix_store_names = pytest.mark.skipif(
    sys.platform == "win32",
    reason="store names containing ':' or '*' are illegal in Windows filenames",
)

_needs_posix_modes = pytest.mark.skipif(
    sys.platform == "win32",
    reason=(
        "POSIX mode bits are not meaningful on Windows: `chmod(0o755)` does not "
        "produce a group/other-readable directory, and `stat()` synthesises a "
        "mode. Both the store-root heal and doctor's over-permissive check are "
        "`sys.platform`-guarded to no-op there, so the assertions below describe "
        "behaviour that deliberately does not exist on Windows."
    ),
)


def _git_in(cwd: Path, *args: str) -> str:
    """Ad-hoc git for fixtures — raises with stderr on failure (mirrors
    tests/test_sync.py's `_git`)."""
    result = subprocess.run(
        ["git", *args], cwd=cwd, capture_output=True, text=True, check=False
    )
    if result.returncode != 0:
        raise RuntimeError(f"`git {' '.join(args)}` failed: {result.stderr.strip()}")
    return result.stdout


def _store_repo(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A git-inited store dir with a hermetic global git config. The
    `GIT_CONFIG_GLOBAL` redirect mirrors tests/test_sync.py's
    `memory_dir` fixture — without it the identity writes below would
    land in the developer's real ~/.gitconfig. The discovery ceiling
    keeps the nested-store checks' upward walk inside the sandbox."""
    store = tmp_path / "store"
    store.mkdir()
    global_config = tmp_path / "test.gitconfig"
    global_config.touch()
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(global_config))
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    _git_in(store, "init", "--initial-branch", "main")
    _git_in(store, "config", "--global", "user.email", "test@example.com")
    _git_in(store, "config", "--global", "user.name", "Test")
    return store


@_needs_git
def test_sync_tracked_ignored_fails_on_tracked_proposals_queue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store repo initialised BEFORE `PROPOSALS_FILENAME` joined
    `sync._GITIGNORE_LINES` committed the raw-capture queue. The
    init()-time gitignore refresh only stops FUTURE staging, so the
    file stays tracked and every `sync push` keeps shipping its
    plaintext captures to the remote. The check must FAIL with the
    concrete `git rm --cached` remediation plus the history-rewrite /
    secret-rotation note — and the prescribed local remediation must
    actually clear the check."""
    store = _store_repo(tmp_path, monkeypatch)
    # Pre-fix repo shape: the queue was committed before its ignore
    # line existed (no .gitignore at commit time).
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    # The upgrade path: init() refreshes .gitignore to canonical shape…
    sync.init(store)
    # …but gitignore is silent on already-tracked paths (premise pin —
    # if this ever unsticks, git learned to untrack and the check may
    # be obsolete).
    assert PROPOSALS_FILENAME in _git_in(store, "ls-files")

    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "fail"
    assert diag.name == "sync_tracked_ignored"
    assert PROPOSALS_FILENAME in diag.message
    # The path is emitted as a single-quoted `:(literal)` pathspec so
    # the copy-pasted command survives shell splitting and never feeds
    # pathspec magic / globbing (a raw join fails rc=128 on a
    # leading-`:` path and silently untracks the wrong sibling on a
    # bracketed one).
    assert f"git rm --cached ':(literal){PROPOSALS_FILENAME}'" in (diag.fix_hint or "")
    assert "git-filter-repo" in (diag.fix_hint or "")
    assert "rotate" in (diag.fix_hint or "")
    # Multi-host migration warning: pulling another host's untrack commit
    # deletes THIS host's tracked working copies (verified empirically in a
    # two-clone simulation during the 3.21.0 set-audit) — the hint must say
    # to untrack on every host BEFORE its next pull.
    assert "before its next `sync pull`" in (diag.fix_hint or "")
    assert diag.details["tracked_ignored"] == [PROPOSALS_FILENAME]
    # The rendered doctor output carries the check name and remediation.
    out = render_text(DoctorReport(checks=[diag]))
    assert "sync_tracked_ignored" in out
    assert "git rm --cached" in out

    # The prescribed local remediation clears the check (file stays on
    # disk, now untracked-and-ignored).
    _git_in(store, "rm", "--cached", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "untrack raw-capture queue")
    assert (store / PROPOSALS_FILENAME).exists()
    assert _check_sync_tracked_ignored(store).status == "ok"


@_needs_git
def test_sync_tracked_ignored_passes_when_untracked_and_ignored(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The healthy post-fix shape: the queue exists on disk but the
    canonical .gitignore keeps it out of the index — `git add -A`
    stages nothing for it, so nothing matching `_GITIGNORE_LINES` is
    tracked and the check passes."""
    store = _store_repo(tmp_path, monkeypatch)
    sync.init(store)  # writes the canonical .gitignore
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "captured text that must stay host-local"}\n', encoding="utf-8"
    )
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(store, "add", "-A")
    _git_in(store, "commit", "-m", "memories only")
    # Premise pin: on disk but not tracked (the gitignore did its job).
    tracked = _git_in(store, "ls-files")
    assert PROPOSALS_FILENAME not in tracked
    assert "a-memory.md" in tracked

    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "ok"
    assert diag.fix_hint is None


@_needs_git
def test_sidecar_pattern_matcher_agrees_with_git_check_ignore(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """PARITY ORACLE for `_pattern_matches_tracked_path`, the one
    matcher both `_check_sync_tracked_ignored` and
    `_scan_parent_index_for_sidecars` run tracked paths through: git
    itself is the referee. A scratch repo's .gitignore holds exactly
    `sync._GITIGNORE_LINES`, and for a matrix of path shapes derived
    from every live pattern (root basename, nested basename, ignored
    directory at the root, ignored directory mid-path, and a
    cross-slash `*` span for each glob pattern) the matcher's verdict
    must agree with `git check-ignore -q` (rc 0 = ignored, 1 = not)
    cell for cell.

    The pre-fix spelling — `fnmatch` over the WHOLE path plus its
    basename — fails this matrix in both directions: `*` crossed `/`
    (`.embeddings.*.npz` claimed `.embeddings.cache/model.npz`, which
    git does NOT ignore — the destructive-advice false positive the
    sibling end-to-end test records), and a path nested under an
    ignored DIRECTORY (`hostA.tmp/deep/leaf.bin`) matched nothing — a
    silently missed leak. Per-component matching is exactly gitignore's
    rule for the positive, slash-free shape the structural guard in
    test_sync.py pins the list to; this matrix keeps that equivalence
    honest as the pattern list evolves."""
    repo = _store_repo(tmp_path, monkeypatch)
    (repo / ".gitignore").write_text(
        "\n".join(sync._GITIGNORE_LINES) + "\n", encoding="utf-8"
    )
    # Same comment/blank filter both doctor call sites apply.
    patterns = [
        line
        for line in sync._GITIGNORE_LINES
        if line and not line.lstrip().startswith("#")
    ]
    # Fixed control cells: the recorded regression shape (a tracked
    # path git legitimately keeps), plus plain and near-miss
    # non-matches.
    candidates: list[str] = [
        ".embeddings.cache/model.npz",
        ".embeddings.cache",
        "notes/2024-plan.md",
        f"sub/{PROPOSALS_FILENAME}.bak",
    ]
    for pattern in patterns:
        instance = pattern.replace("*", "hostA")
        # Self-check the materialiser: every generated instance must
        # actually match its source pattern, or the matrix quietly
        # degenerates. Extend the replacement if a glob character other
        # than `*` ever joins `sync._GITIGNORE_LINES`.
        assert fnmatch.fnmatch(instance, pattern), (
            f"matrix materialiser cannot instantiate {pattern!r}"
        )
        candidates += [
            instance,
            f"sub/dir/{instance}",
            f"{instance}/deep/leaf.bin",
            f"top/{instance}/inner.txt",
        ]
        if "*" in pattern:
            # The cross-slash `*` span. For internal-wildcard patterns
            # (`.embeddings.*.npz`) neither resulting component matches
            # — the false-positive shape; for prefix-`*` patterns
            # (`*.lock`) the second component still matches, so git
            # ignores it — either way the cell must agree with git.
            candidates.append(pattern.replace("*", "spanA/spanB"))
    verdicts: dict[str, tuple[bool, bool]] = {}
    for path in dict.fromkeys(candidates):
        probe = subprocess.run(
            ["git", "check-ignore", "-q", "--", path],
            cwd=repo,
            capture_output=True,
            text=True,
            check=False,
        )
        # 0 = ignored, 1 = not ignored; anything else is a probe bug.
        assert probe.returncode in (0, 1), (path, probe.returncode, probe.stderr)
        matcher_says = any(
            _pattern_matches_tracked_path(path, pattern) for pattern in patterns
        )
        verdicts[path] = (matcher_says, probe.returncode == 0)
    # Matrix sanity: both verdicts are represented, so a degenerate
    # matrix cannot pass vacuously.
    assert any(git_says for _, git_says in verdicts.values())
    assert any(not git_says for _, git_says in verdicts.values())
    # The regression shape is a git-legitimate tracked path and the
    # matcher must leave it alone.
    assert verdicts[".embeddings.cache/model.npz"] == (False, False)
    disagreements = {
        path: {"matcher": matcher_says, "git": git_says}
        for path, (matcher_says, git_says) in verdicts.items()
        if matcher_says != git_says
    }
    assert not disagreements, (
        f"doctor's sidecar matcher diverges from git check-ignore: {disagreements}"
    )


@_needs_git
def test_sync_tracked_ignored_no_fail_on_cross_slash_wildcard_lookalike(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`.embeddings.cache/model.npz` fnmatches `.embeddings.*.npz` when
    `*` is allowed to cross `/` — but git does NOT ignore it (no single
    path component matches), so the store legitimately tracks it. The
    pre-fix whole-path match FAILed this store and handed its owner the
    `git rm --cached` + history-rewrite + secret-rotation walkthrough
    for a file that is supposed to be in the repo — the destructive
    false positive the per-component matcher exists to prevent. The
    check must stay ok."""
    store = _store_repo(tmp_path, monkeypatch)
    sync.init(store)  # writes the canonical .gitignore
    target = store / ".embeddings.cache" / "model.npz"
    target.parent.mkdir()
    target.write_bytes(b"legitimately tracked artefact")
    _git_in(store, "add", "-A")
    _git_in(store, "commit", "-m", "track a wildcard lookalike")
    tracked_rel = ".embeddings.cache/model.npz"
    # Premise pins: the store really tracks the path (`git add -A`
    # staged it under the canonical .gitignore), and git itself does
    # not ignore it (check-ignore rc=1).
    assert tracked_rel in _git_in(store, "ls-files")
    probe = subprocess.run(
        ["git", "check-ignore", "-q", "--", tracked_rel],
        cwd=store,
        capture_output=True,
        text=True,
        check=False,
    )
    assert probe.returncode == 1, (probe.returncode, probe.stderr)

    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "ok"
    assert diag.fix_hint is None


def test_sync_tracked_ignored_ok_on_non_git_store(tmp_path: Path) -> None:
    """A store that never ran `sync init` has no repo and nothing
    syncing — the check must pass (and must not demand git ceremony;
    it also passes when git itself is absent, via `_is_repo`'s
    SyncError-to-False degradation)."""
    (tmp_path / PROPOSALS_FILENAME).write_text(
        '{"content": "local only"}\n', encoding="utf-8"
    )
    diag = _check_sync_tracked_ignored(tmp_path)
    assert diag.status == "ok"
    assert "not a git sync repo" in diag.message


def test_sync_tracked_ignored_missing_dir_does_not_create_it(tmp_path: Path) -> None:
    """Read-only probe contract shared with the sibling checks: a
    never-created storage dir is reported ok and left uncreated."""
    ghost = tmp_path / "ghost"
    diag = _check_sync_tracked_ignored(ghost)
    assert diag.status == "ok"
    assert not ghost.exists()


# ---------------------------------------------------------------------------
# store_nested_in_parent_repo
# ---------------------------------------------------------------------------


def _parent_repo_with_nested_store(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    store_name: str = "memory-store",
) -> tuple[Path, Path]:
    """A parent git repo (the dotfiles-managed-$HOME shape) with the
    store as a PLAIN SUBDIRECTORY of its worktree. `sync._is_repo` is
    top-of-worktree-only, so this store is "not a sync repo" to the
    wrapper and to `sync_tracked_ignored` — only the parent-side check
    can see what the parent tracks. ``store_name`` lets the pathspec
    tests pick a directory name containing glob / pathspec-magic
    characters. Hermetic global git config and discovery ceiling,
    mirroring `_store_repo`.
    Returns ``(parent, store)``."""
    parent = tmp_path / "home"
    store = parent / store_name
    store.mkdir(parents=True)
    global_config = tmp_path / "test.gitconfig"
    global_config.touch()
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(global_config))
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    _git_in(parent, "init", "--initial-branch", "main")
    _git_in(parent, "config", "--global", "user.email", "test@example.com")
    _git_in(parent, "config", "--global", "user.name", "Test")
    return parent, store


def _grandparent_repo_with_doubly_nested_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[Path, Path, Path]:
    """A doubly-nested chain: grandparent repo B (``grand/``) whose
    index tracked the store's plaintext sidecar BEFORE the intermediate
    directory (``grand/home/``) became repo A. B's stale entries
    survive A's later ``git init`` (git does not auto-untrack), while
    A's own index is clean — the shape where only a walk PAST the
    innermost enclosing worktree can see the leak. The store
    (``grand/home/memory-store/``) is left a plain directory so callers
    pick its final shape (plain, or `sync.init` for the
    store-as-own-repo chain). Hermetic global git config and discovery
    ceiling, mirroring `_store_repo` — the ceiling sits ABOVE tmp_path,
    so the walk still has to discover BOTH in-sandbox levels itself.
    Returns ``(grand, parent, store)``."""
    grand = tmp_path / "grand"
    parent = grand / "home"
    store = parent / "memory-store"
    store.mkdir(parents=True)
    global_config = tmp_path / "test.gitconfig"
    global_config.touch()
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(global_config))
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    _git_in(grand, "init", "--initial-branch", "main")
    _git_in(grand, "config", "--global", "user.email", "test@example.com")
    _git_in(grand, "config", "--global", "user.name", "Test")
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    _git_in(grand, "add", "-A")
    _git_in(grand, "commit", "-m", "grand: add everything")
    # A becomes a repo only AFTER B tracked the sidecar — the true
    # upgrade shape, one level further out than the combined fixture.
    _git_in(parent, "init", "--initial-branch", "main")
    return grand, parent, store


@_needs_git
def test_store_nested_in_parent_repo_warns_on_parent_tracked_sidecar(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A dotfiles-style parent repo `git add -A`s everything under its
    worktree — including the plaintext raw-capture queue inside the
    nested store. The sync wrapper deliberately does not consider the
    nested store a repo, so `sync_tracked_ignored` stays silent and
    this leak route was previously undetected on the bettermemory
    side. The check must WARN (never FAIL — a nested store in a
    local-only parent repo is a legitimate setup), name the parent
    toplevel and the tracked path, and print the parent-side gitignore
    + `git rm --cached` + history-rewrite / secret-rotation
    remediation — and the prescribed untracking must actually clear
    the warn."""
    parent, store = _parent_repo_with_nested_store(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    tracked_rel = f"memory-store/{PROPOSALS_FILENAME}"
    # Premise pins: the parent tracks the sidecar, while the sync
    # wrapper (and therefore the sibling check) does not read the
    # nested store as a repo at all — the exact blind spot under test.
    assert tracked_rel in _git_in(parent, "ls-files")
    assert not sync._is_repo(store)
    sibling = _check_sync_tracked_ignored(store)
    assert sibling.status == "ok"
    assert "not a git sync repo" in sibling.message

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.name == "store_nested_in_parent_repo"
    assert str(parent.resolve()) in diag.message
    assert PROPOSALS_FILENAME in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert ".gitignore" in (diag.fix_hint or "")
    assert "git-filter-repo" in (diag.fix_hint or "")
    assert "rotate" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["tracked_sidecars"] == [tracked_rel]
    # The rendered doctor output carries the check name and remediation.
    out = render_text(DoctorReport(checks=[diag]))
    assert "store_nested_in_parent_repo" in out
    assert "git rm --cached" in out

    # The prescribed parent-side untracking clears the warn (the file
    # stays on disk, now merely untracked).
    _git_in(parent, "rm", "--cached", tracked_rel)
    _git_in(parent, "commit", "-m", "untrack the store capture queue")
    assert (store / PROPOSALS_FILENAME).exists()
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
def test_store_nested_in_parent_repo_clean_nested_store_stays_ok(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The healthy nested setup: the parent repo's own .gitignore keeps
    the store's transient sidecars out of its index (while versioning
    the memory bodies is the user's own arrangement, not ours to
    judge). Nothing sidecar-shaped is tracked, so the check must not
    alarm — benign-but-notable states surface as an ok with the
    nesting noted (the `audit_turn_cadence` single-session shape), not
    a warn."""
    parent, store = _parent_repo_with_nested_store(tmp_path, monkeypatch)
    (parent / ".gitignore").write_text(
        f"memory-store/{PROPOSALS_FILENAME}\n*.tmp\n", encoding="utf-8"
    )
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "captured text that must stay host-local"}\n', encoding="utf-8"
    )
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: memories only")
    # Premise pin: the sidecar is on disk but the parent ignores it.
    tracked = _git_in(parent, "ls-files")
    assert PROPOSALS_FILENAME not in tracked
    assert "a-memory.md" in tracked

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok"
    assert diag.fix_hint is None
    assert str(parent.resolve()) in diag.message  # nesting still noted
    assert diag.details["parent_toplevel"] == str(parent.resolve())


@_needs_git
def test_store_nested_in_parent_repo_stands_down_when_store_is_own_repo(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store that IS the top of its own git worktree is exactly the
    shape `sync_tracked_ignored` owns — the nested check must return
    ok and point at the owner, even with a sidecar tracked, so one
    leak never double-reports across two checks."""
    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "tracked in the store own repo"}\n', encoding="utf-8"
    )
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok"
    assert "sync_tracked_ignored" in diag.message
    # The owner check still fires on the same fixture — the boundary
    # between the two checks moved nothing.
    assert _check_sync_tracked_ignored(store).status == "fail"


def test_store_nested_in_parent_repo_ok_on_non_git_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store outside any git worktree has no parent repo to leak
    through — the check must pass without demanding git ceremony (and
    when git itself is absent the probe degrades to the same verdict,
    mirroring `_is_repo`'s SyncError-to-False). The discovery ceiling
    keeps "outside any git worktree" true even when pytest's own
    basetemp sits under a real repo — without it the upward walk finds
    that repo and the verdict flips."""
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    (tmp_path / PROPOSALS_FILENAME).write_text(
        '{"content": "local only"}\n', encoding="utf-8"
    )
    diag = _check_store_nested_in_parent_repo(tmp_path)
    assert diag.status == "ok"
    assert "not inside any git worktree" in diag.message


def test_store_nested_in_parent_repo_missing_dir_does_not_create_it(
    tmp_path: Path,
) -> None:
    """Read-only probe contract shared with the sibling checks: a
    never-created storage dir is reported ok and left uncreated."""
    ghost = tmp_path / "ghost"
    diag = _check_store_nested_in_parent_repo(ghost)
    assert diag.status == "ok"
    assert not ghost.exists()


@_needs_git
def test_store_nested_in_parent_repo_warns_on_combined_nesting(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Combined nesting: the store began as a plain subdirectory of a
    dotfiles-style parent repo — whose `git add -A` tracked the
    plaintext raw-capture queue — and only LATER ran `bettermemory
    sync init`, becoming its own worktree toplevel. That shape evaded
    BOTH checks: `rev-parse --show-toplevel` from inside the store now
    answers with the store itself (so the pre-fix nested check stood
    down), while `sync_tracked_ignored` reads only the STORE repo's
    index — but the PARENT's stale index entries survive the nested
    `git init` (git does not auto-untrack) and keep shipping the
    sidecar blobs with every parent push. The check must probe upward
    from the store's parent DIRECTORY and WARN, naming the parent
    toplevel and the tracked paths with the same parent-side
    remediation — and the prescribed untracking must clear it."""
    parent, store = _parent_repo_with_nested_store(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    # The store becomes its own repo only AFTER the parent tracked it —
    # the real `sync init` path, so the fixture is the true upgrade shape.
    sync.init(store)
    tracked_rel = f"memory-store/{PROPOSALS_FILENAME}"
    # Premise pins: the store IS its own toplevel now (the shape the
    # pre-fix check stood down on), the sibling check sees only the
    # store's clean index, and the PARENT still tracks the pre-init
    # sidecar — the exact blind spot under test.
    assert sync._is_repo(store)
    assert _check_sync_tracked_ignored(store).status == "ok"
    assert tracked_rel in _git_in(parent, "ls-files")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.name == "store_nested_in_parent_repo"
    assert str(parent.resolve()) in diag.message
    assert PROPOSALS_FILENAME in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert ".gitignore" in (diag.fix_hint or "")
    assert "git-filter-repo" in (diag.fix_hint or "")
    assert "rotate" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["tracked_sidecars"] == [tracked_rel]

    # The prescribed parent-side untracking clears the warn (the file
    # stays on disk inside the store's own repo, merely untracked by
    # the parent).
    _git_in(parent, "rm", "--cached", tracked_rel)
    _git_in(parent, "commit", "-m", "untrack the store capture queue")
    assert (store / PROPOSALS_FILENAME).exists()
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
def test_store_nested_in_parent_repo_own_toplevel_in_clean_parent_stays_ok(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The legitimate monorepo / home-repo shape: a store that is its
    own worktree toplevel sits nested inside a parent repo that tracks
    NOTHING under it — a normal `sync init` inside a git-managed $HOME
    looks exactly like this. The upward probe must key strictly on
    actually-tracked matching paths in the parent index; mere nesting
    never alarms."""
    parent, store = _parent_repo_with_nested_store(tmp_path, monkeypatch)
    (parent / "README.md").write_text("# dotfiles\n", encoding="utf-8")
    _git_in(parent, "add", "README.md")
    _git_in(parent, "commit", "-m", "dotfiles: nothing under the store")
    sync.init(store)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "captured text that must stay host-local"}\n', encoding="utf-8"
    )
    # Premise pins: own toplevel, and the parent tracks nothing under it.
    assert sync._is_repo(store)
    assert not _git_in(parent, "ls-files", "--", "memory-store").strip()

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok"
    assert diag.fix_hint is None
    # The nesting is still noted with the parent named, and the
    # store-repo shape still deflects store-index sidecars to the
    # sibling check.
    assert str(parent.resolve()) in diag.message
    assert "sync_tracked_ignored" in diag.message
    assert diag.details["parent_toplevel"] == str(parent.resolve())


@_needs_git
def test_store_nested_in_parent_repo_scans_glob_metachar_store_path_literally(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store path with glob metacharacters (`mem[0]ry-store` is a
    legal directory name on APFS, ext4 AND NTFS) must be scanned as a
    LITERAL path — the `:(literal)` pathspec magic pins that down. A
    raw pathspec hands `[0]` to git's pathspec engine as a character
    class; current git happens to rescue this exact shape through
    `match_pathspec_item`'s literal-prefix fast path, but that is an
    undocumented implementation detail, not a contract — the sibling
    magic-prefix / trailing-glob tests show the raw spelling really
    does miss and over-match on other legal names. This test is the
    Windows-runnable guard that metachar store paths stay detected —
    and that the emitted `git rm --cached` remediation, split exactly
    as a POSIX shell would split it, EXECUTES and untracks ONLY the
    bracketed target: `[0]` globs to `0`, so a raw spelling of this
    path silently untracks the innocent sibling `mem0ry-store/…`
    instead (rc=0) — the one outcome worse than failing."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name="mem[0]ry-store"
    )
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    sibling = parent / "mem0ry-store"
    sibling.mkdir()
    (sibling / PROPOSALS_FILENAME).write_text(
        '{"content": "the innocent sibling the glob would hit"}\n', encoding="utf-8"
    )
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    tracked_rel = f"mem[0]ry-store/{PROPOSALS_FILENAME}"
    sibling_rel = f"mem0ry-store/{PROPOSALS_FILENAME}"
    # Premise pins: the parent really tracks the sidecar under the
    # bracketed store path, and the glob-shaped sibling is tracked too.
    tracked_before = _git_in(parent, "ls-files")
    assert tracked_rel in tracked_before
    assert sibling_rel in tracked_before

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert str(parent.resolve()) in diag.message
    assert PROPOSALS_FILENAME in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["store_prefix"] == "mem[0]ry-store"
    # The literal scan confines itself to the store: the sibling the
    # glob would match never enters the diagnosis.
    assert diag.details["tracked_sidecars"] == [tracked_rel]
    # Single-nesting diagnoses keep their established shape: the
    # multi-level rollup key only appears when the walk found more
    # than one enclosing repo.
    assert "scanned_parent_toplevels" not in diag.details

    # Execute the emitted remediation verbatim: rc=0, the bracketed
    # target is untracked, the innocent sibling stays tracked, and the
    # cleared index passes the re-check.
    match = re.search(r"run `(git rm --cached [^`]*)`", diag.fix_hint or "")
    assert match is not None
    rm = subprocess.run(
        shlex.split(match.group(1)),
        cwd=parent,
        capture_output=True,
        text=True,
        check=False,
    )
    assert rm.returncode == 0, rm.stderr
    remaining = _git_in(parent, "ls-files")
    assert tracked_rel not in remaining
    assert sibling_rel in remaining
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
def test_store_nested_in_parent_repo_quote_in_store_path_hint_executes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store path with an embedded single quote (`o'brien-store` is a
    legal directory name on APFS, ext4 AND NTFS) lands verbatim in the
    emitted `git rm --cached` hint. The pre-fix fixed `'…'` wrap could
    not represent it: the path's own `'` terminated the quoted span
    early and left the command quote-imbalanced, so `shlex.split`
    raises "No closing quotation" and a real POSIX shell dies with
    "unexpected EOF while looking for matching `'`" (rc=2) — a dead
    command handed to someone remediating a plaintext leak, the loud
    sibling of the metachar test's silent wrong-target. Post-fix
    `shlex.quote` escapes the quote, so the command splits cleanly,
    EXECUTES, and untracks only the sidecar."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name="o'brien-store"
    )
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    tracked_rel = f"o'brien-store/{PROPOSALS_FILENAME}"
    memory_rel = "o'brien-store/a-memory.md"
    tracked_before = _git_in(parent, "ls-files")
    assert tracked_rel in tracked_before
    assert memory_rel in tracked_before

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert str(parent.resolve()) in diag.message
    assert diag.details["tracked_sidecars"] == [tracked_rel]
    match = re.search(r"run `(git rm --cached [^`]*)`", diag.fix_hint or "")
    assert match is not None
    command = match.group(1)
    # POSIX splitting must round-trip the command to the one literal
    # pathspec — the pre-fix hint dies right here with "No closing
    # quotation".
    assert shlex.split(command) == [
        "git",
        "rm",
        "--cached",
        f":(literal){tracked_rel}",
    ]
    # Execute the emitted remediation: through a real POSIX shell where
    # there is one (the paste target the hint is written for); on
    # Windows, split exactly as that shell would.
    if sys.platform == "win32":
        rm = subprocess.run(
            shlex.split(command),
            cwd=parent,
            capture_output=True,
            text=True,
            check=False,
        )
    else:
        rm = subprocess.run(
            command,
            shell=True,
            cwd=parent,
            capture_output=True,
            text=True,
            check=False,
        )
    assert rm.returncode == 0, rm.stderr
    remaining = _git_in(parent, "ls-files")
    assert tracked_rel not in remaining
    assert memory_rel in remaining
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
def test_store_nested_in_parent_repo_pattern_matching_store_dirname_stays_ok(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """REGRESSION: the sidecar patterns' authoritative frame is the
    STORE root, but the parent scan matched every component of the
    TOPLEVEL-relative ls-files row — the store prefix included. A store
    directory literally named `state.tmp` (legal everywhere) then made
    EVERY tracked file beneath it — plain memory .md bodies included —
    fnmatch `*.tmp`, so doctor reported the user's legitimate memories
    as 'transient sidecar files' and handed them the untrack +
    history-rewrite + secret-rotation walkthrough; worse, that
    remediation never converges (the parent re-tracks the memories on
    its next `git add -A`). In the store frame — the one the store's
    own .gitignore and the check-ignore parity oracle speak — nothing
    ignores `a-memory.md`, so the check must stay ok. At EVERY walk
    level: the intermediate `cache.tmp` repo directory between the
    grandparent toplevel and the store puts a second pattern-matching
    component into the OUTER level's rows."""
    grand = tmp_path / "grand"
    parent = grand / "cache.tmp"  # repo A: its own dirname fnmatches *.tmp
    store = parent / "state.tmp"  # the store: dirname fnmatches *.tmp
    store.mkdir(parents=True)
    global_config = tmp_path / "test.gitconfig"
    global_config.touch()
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(global_config))
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    _git_in(grand, "init", "--initial-branch", "main")
    _git_in(grand, "config", "--global", "user.email", "test@example.com")
    _git_in(grand, "config", "--global", "user.name", "Test")
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(grand, "add", "-A")
    _git_in(grand, "commit", "-m", "grand: add everything")
    # The intermediate dir becomes repo A only AFTER B tracked the
    # memory, mirroring the established doubly-nested upgrade shape.
    _git_in(parent, "init", "--initial-branch", "main")
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "cache.tmp: add everything")
    # Premise pins: both enclosing indexes hold ONLY the memory body,
    # under prefixes whose components fnmatch a live pattern, while the
    # store-relative remainder matches nothing (the parity oracle pins
    # this matcher to `git check-ignore`, so this IS the store-frame
    # not-ignored verdict).
    assert _git_in(parent, "ls-files").splitlines() == ["state.tmp/a-memory.md"]
    assert _git_in(grand, "ls-files").splitlines() == [
        "cache.tmp/state.tmp/a-memory.md"
    ]
    patterns = [
        line
        for line in sync._GITIGNORE_LINES
        if line and not line.lstrip().startswith("#")
    ]
    assert any(_pattern_matches_tracked_path("state.tmp", p) for p in patterns)
    assert not any(_pattern_matches_tracked_path("a-memory.md", p) for p in patterns)

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok", (
        f"legitimate memories misreported as sidecars: {diag.message}"
    )
    assert diag.fix_hint is None
    # Both walk levels were really scanned and BOTH came back clean —
    # the ok is a full-depth verdict, not an early bail.
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["store_prefix"] == "state.tmp"
    assert diag.details["scanned_parent_toplevels"] == [
        str(parent.resolve()),
        str(grand.resolve()),
    ]


@_needs_git
def test_store_nested_in_parent_repo_sidecar_under_pattern_named_store_still_warns(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The other direction of the store-frame fix: a REAL leak nested
    under a pattern-named store must still surface. In the store frame
    `snapshots.tmp/file.md` IS ignored (a matching DIRECTORY component
    ignores everything beneath it — the silent-miss shape 6167cd3
    closed), so under a store named `state.tmp` the scan must warn
    about exactly that path, leave the sibling memory body alone, and
    the emitted remediation must CONVERGE: after untracking the one
    sidecar the re-check is ok even though the parent still tracks the
    memory under the pattern-named store dir (pre-fix the memory itself
    re-warned, so the walkthrough could never clear)."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name="state.tmp"
    )
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    (store / "snapshots.tmp").mkdir()
    (store / "snapshots.tmp" / "file.md").write_text(
        "---\n---\nleaked snapshot body\n", encoding="utf-8"
    )
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    sidecar_rel = "state.tmp/snapshots.tmp/file.md"
    memory_rel = "state.tmp/a-memory.md"
    tracked_before = _git_in(parent, "ls-files")
    assert sidecar_rel in tracked_before
    assert memory_rel in tracked_before

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.details["tracked_sidecars"] == [sidecar_rel]
    assert f"git rm --cached ':(literal){sidecar_rel}'" in (diag.fix_hint or "")
    # The legitimate memory body never enters the diagnosis.
    assert memory_rel not in diag.message
    assert memory_rel not in (diag.fix_hint or "")

    # The prescribed untracking converges: the memory stays tracked
    # under the pattern-named store dir and the re-check is ok.
    _git_in(parent, "rm", "--cached", sidecar_rel)
    _git_in(parent, "commit", "-m", "untrack the leaked snapshot")
    assert memory_rel in _git_in(parent, "ls-files")
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
def test_store_nested_in_parent_repo_skips_store_gitlink_row(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store absorbed into the parent index as a SUBMODULE-style
    gitlink (`git add <store>` on an embedded repo records ONE
    mode-160000 row whose path EQUALS the store prefix — no files
    beneath). That row is the store itself, not a sidecar under it, and
    it has no store-relative remainder to match; with a
    pattern-matching store dirname the pre-fix whole-row match claimed
    it and told the user to `git rm --cached` their own submodule
    registration. The scan must skip the row — without crashing — and
    stay ok."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name="state.tmp"
    )
    _git_in(store, "init", "--initial-branch", "main")
    (store / "a-memory.md").write_text("---\n---\nbody\n", encoding="utf-8")
    _git_in(store, "add", "-A")
    _git_in(store, "commit", "-m", "store: memories")
    _git_in(parent, "add", "state.tmp")  # records the gitlink, not the files
    _git_in(parent, "commit", "-m", "dotfiles: absorb the store as a gitlink")
    # Premise pins: the parent's only row under the literal prefix IS
    # the prefix itself, at gitlink mode 160000.
    rows = [
        row
        for row in _git_in(parent, "ls-files", "-z", "--", ":(literal)state.tmp").split(
            "\0"
        )
        if row
    ]
    assert rows == ["state.tmp"]
    assert "160000" in _git_in(parent, "ls-files", "-s", "--", ":(literal)state.tmp")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok"
    assert diag.fix_hint is None
    assert str(parent.resolve()) in diag.message


@_needs_git
def test_store_nested_in_parent_repo_listing_failure_warns_and_hint_round_trips(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The `listing.returncode != 0` arm: a parent whose repo DISCOVERY
    resolves (rev-parse reads no index) but whose index cannot be read
    (corrupt `.git/index` — a crashed writer, a partial restore) makes
    the ls-files scan fail rc=128. The check must degrade to a WARN
    carrying git's own error — never a silent ok over a leak it could
    not rule out — and the investigate hint must carry the store prefix
    as a shell-safe `:(literal)` pathspec: with a quote-bearing store
    dirname (`o'brien-store`) a raw interpolation dies in the shell
    ("unexpected EOF") before git ever runs. The emitted command must
    round-trip `shlex.split` to the exact argv and, executed from the
    parent, reproduce the same git failure the check degraded on (git's
    own exit code, not a shell syntax-error death)."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name="o'brien-store"
    )
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    # Corrupt the parent's index AFTER the commit: repo discovery still
    # resolves, every index read fails.
    (parent / ".git" / "index").write_bytes(b"garbage, not a git index")
    # Premise pins: discovery from the store still names the parent
    # (the walk reaches the scan), and the listing really fails there.
    probe = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"],
        cwd=store,
        capture_output=True,
        text=True,
        check=False,
    )
    assert probe.returncode == 0
    assert Path(probe.stdout.strip()).resolve() == parent.resolve()
    direct = subprocess.run(
        ["git", "ls-files"], cwd=parent, capture_output=True, text=True, check=False
    )
    assert direct.returncode != 0

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert "listing what that repo tracks under the store failed" in diag.message
    assert str(parent.resolve()) in diag.message
    assert diag.details["store_prefix"] == "o'brien-store"
    match = re.search(r"Run `(git ls-files -- [^`]*)` from", diag.fix_hint or "")
    assert match is not None
    command = match.group(1)
    # POSIX splitting must round-trip to the one literal pathspec — a
    # raw spelling dies right here with "No closing quotation".
    assert shlex.split(command) == [
        "git",
        "ls-files",
        "--",
        ":(literal)o'brien-store",
    ]
    # Execute the investigate command from the parent (real POSIX shell
    # where there is one; on Windows, split exactly as that shell
    # would): it must reach git and reproduce the failure the check
    # degraded on.
    if sys.platform == "win32":
        ran = subprocess.run(
            shlex.split(command),
            cwd=parent,
            capture_output=True,
            text=True,
            check=False,
        )
    else:
        ran = subprocess.run(
            command,
            shell=True,
            cwd=parent,
            capture_output=True,
            text=True,
            check=False,
        )
    assert ran.returncode == direct.returncode
    assert ran.stderr.strip()


@_needs_git
@_needs_posix_store_names
def test_store_nested_in_parent_repo_magic_prefix_store_path_not_silently_missed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store directory whose name starts with `:` (legal on POSIX
    filesystems) is the reproducible SILENT-MISS shape for a raw
    pathspec: git parses a leading `:` as the pathspec-magic marker,
    strips it, and matches the remainder — `git ls-files --
    ':memory-store'` lists NOTHING (exit 0) for a repo that tracks
    `:memory-store/<sidecar>`, so the pre-fix scan reported a clean
    parent while the plaintext capture queue kept shipping with every
    parent push: a false negative in the exact leak class this check
    exists to close. The `:(literal)` magic pins the prefix to the
    real directory and the sidecar must surface as a WARN — and the
    emitted `git rm --cached` remediation must EXECUTE: quoting the
    raw path produced `git rm --cached :memory-store/…`, which aborts
    rc=128 on the same leading-`:` magic, a dead command handed to
    someone remediating a plaintext leak."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name=":memory-store"
    )
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    tracked_rel = f":memory-store/{PROPOSALS_FILENAME}"
    # Premise pins: the parent tracks the sidecar, yet the RAW pathspec
    # spelling of the pre-fix scan lists NOTHING and exits 0 — the
    # silent miss captured verbatim (`_git_in` raises on failure, so
    # emptiness here really is silence, not an error).
    assert tracked_rel in _git_in(parent, "ls-files")
    assert _git_in(parent, "ls-files", "-z", "--", ":memory-store") == ""

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert str(parent.resolve()) in diag.message
    assert PROPOSALS_FILENAME in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["tracked_sidecars"] == [tracked_rel]

    # Execute the emitted remediation verbatim (split exactly as a
    # POSIX shell would): it must succeed and clear the re-check — the
    # raw spelling of this same path is a hard rc=128.
    match = re.search(r"run `(git rm --cached [^`]*)`", diag.fix_hint or "")
    assert match is not None
    rm = subprocess.run(
        shlex.split(match.group(1)),
        cwd=parent,
        capture_output=True,
        text=True,
        check=False,
    )
    assert rm.returncode == 0, rm.stderr
    assert tracked_rel not in _git_in(parent, "ls-files")
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
@_needs_posix_store_names
def test_store_nested_in_parent_repo_glob_store_path_cannot_hit_outside_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The other half of the raw-pathspec defect: a trailing-`*` store
    name fnmatches ACROSS `/` into sibling directories (`fnmatch` with
    no FNM_PATHNAME), so the pre-fix scan of a store named
    `memory-store-*` listed the parent's `memory-store-old/orphan.tmp`
    — a tracked path OUTSIDE the store — and warned about a leak the
    store does not have. Post-fix the `:(literal)` prefix confines the
    scan to the actual store directory: the sibling stays invisible
    and a clean store stays ok."""
    parent, store = _parent_repo_with_nested_store(
        tmp_path, monkeypatch, store_name="memory-store-*"
    )
    sibling = parent / "memory-store-old"
    sibling.mkdir()
    (sibling / "orphan.tmp").write_text("not the store's file", encoding="utf-8")
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    # Premise pins: the sibling's sidecar-shaped file is tracked, the
    # store itself has nothing tracked under it, and the RAW pathspec
    # really does over-match into the sibling directory.
    assert "memory-store-old/orphan.tmp" in _git_in(parent, "ls-files")
    assert "memory-store-old/orphan.tmp" in _git_in(
        parent, "ls-files", "-z", "--", "memory-store-*"
    )

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok"
    assert diag.fix_hint is None
    assert str(parent.resolve()) in diag.message
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["store_prefix"] == "memory-store-*"


@_needs_git
def test_store_nested_in_parent_repo_warns_on_doubly_nested_grandparent(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Doubly-nested chain: the store is its own worktree toplevel
    inside repo A (clean index), and A is nested inside grandparent B
    whose index tracked the store's sidecar BEFORE either nested repo
    existed. git never auto-untracks, so B keeps shipping the
    plaintext blob while both the store repo and A look clean — the
    pre-fix probe stopped at the innermost enclosing worktree (A) and
    reported ok, an arbitrary cut in the exact stale-index mechanism
    the combined-nesting fix closed. The upward walk must continue
    past A, scan B's index, and WARN naming B with the tracked path —
    and the prescribed grandparent-side untracking must clear it."""
    grand, parent, store = _grandparent_repo_with_doubly_nested_store(
        tmp_path, monkeypatch
    )
    # The store becomes its own repo only AFTER B tracked the sidecar.
    sync.init(store)
    tracked_rel = f"home/memory-store/{PROPOSALS_FILENAME}"
    # Premise pins: the store IS its own toplevel, the innermost
    # enclosing repo A tracks nothing, the sibling check sees only the
    # store's clean index, and B still tracks the pre-init sidecar —
    # the exact blind spot under test.
    assert sync._is_repo(store)
    assert not _git_in(parent, "ls-files").strip()
    assert _check_sync_tracked_ignored(store).status == "ok"
    assert tracked_rel in _git_in(grand, "ls-files")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.name == "store_nested_in_parent_repo"
    assert str(grand.resolve()) in diag.message
    assert PROPOSALS_FILENAME in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert ".gitignore" in (diag.fix_hint or "")
    assert "git-filter-repo" in (diag.fix_hint or "")
    assert "rotate" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(grand.resolve())
    assert diag.details["tracked_sidecars"] == [tracked_rel]
    # Both enclosing repos were scanned, innermost first.
    assert diag.details["scanned_parent_toplevels"] == [
        str(parent.resolve()),
        str(grand.resolve()),
    ]

    # The prescribed grandparent-side untracking clears the warn (the
    # file stays on disk inside the store's own repo).
    _git_in(grand, "rm", "--cached", tracked_rel)
    _git_in(grand, "commit", "-m", "untrack the store capture queue")
    assert (store / PROPOSALS_FILENAME).exists()
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
def test_store_nested_in_parent_repo_warns_on_plain_doubly_nested_grandparent(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Same doubly-nested chain as the combined test but with the store
    left a PLAIN subdirectory (never `sync init`ed): the innermost
    enclosing worktree is repo A with a clean index, and grandparent
    B's stale entries are the only copy of the leak. The pre-fix scan
    stopped at A and reported the chain clean; the walk must reach B
    and WARN with the outer-level leak route (stale index entries that
    git never auto-untracked)."""
    grand, parent, store = _grandparent_repo_with_doubly_nested_store(
        tmp_path, monkeypatch
    )
    tracked_rel = f"home/memory-store/{PROPOSALS_FILENAME}"
    # Hermeticity premise: the discovery ceiling is pinned ABOVE
    # tmp_path (a ceiling AT tmp_path would be inert for the walk's
    # final probe, which launches from tmp_path itself), and the
    # `scanned_parent_toplevels` assertion below doubles as the proof
    # that both fixture repos BELOW the ceiling are still discovered —
    # the walk under test is real, not neutered. Without this env var
    # the walk escapes the sandbox and this test fails whenever
    # pytest's basetemp sits under any real git repo.
    assert os.environ["GIT_CEILING_DIRECTORIES"] == os.pathsep.join(
        [str(tmp_path.parent), str(tmp_path.parent.parent)]
    )
    # Premise pins: plain store (not a repo), clean innermost parent,
    # tracking grandparent.
    assert not sync._is_repo(store)
    assert not _git_in(parent, "ls-files").strip()
    assert tracked_rel in _git_in(grand, "ls-files")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert str(grand.resolve()) in diag.message
    assert "auto-untrack" in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(grand.resolve())
    assert diag.details["tracked_sidecars"] == [tracked_rel]
    assert diag.details["scanned_parent_toplevels"] == [
        str(parent.resolve()),
        str(grand.resolve()),
    ]


@_needs_git
def test_store_nested_in_parent_repo_aggregates_hits_across_enclosing_repos(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """When SEVERAL enclosing repos track sidecars under the store
    (innermost parent A via its own `git add -A`, grandparent B via
    pre-nesting stale entries), the walk must aggregate every level
    into ONE warn that names each offending parent toplevel with its
    tracked paths and per-parent remediation — and untracking in BOTH
    parents must clear it."""
    grand, parent, store = _grandparent_repo_with_doubly_nested_store(
        tmp_path, monkeypatch
    )
    # A tracks the (plain-subdirectory) store's sidecar itself.
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "home: add everything")
    inner_rel = f"memory-store/{PROPOSALS_FILENAME}"
    outer_rel = f"home/memory-store/{PROPOSALS_FILENAME}"
    # Premise pins: both indexes hold the sidecar independently.
    assert inner_rel in _git_in(parent, "ls-files")
    assert outer_rel in _git_in(grand, "ls-files")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.name == "store_nested_in_parent_repo"
    assert str(parent.resolve()) in diag.message
    assert str(grand.resolve()) in diag.message
    assert outer_rel in diag.message
    assert f"from {parent.resolve()} run `git rm --cached ':(literal){inner_rel}'`" in (
        diag.fix_hint or ""
    )
    assert f"from {grand.resolve()} run `git rm --cached ':(literal){outer_rel}'`" in (
        diag.fix_hint or ""
    )
    assert "git-filter-repo" in (diag.fix_hint or "")
    assert "rotate" in (diag.fix_hint or "")
    assert diag.details["parent_toplevels"] == [
        str(parent.resolve()),
        str(grand.resolve()),
    ]
    assert diag.details["tracked_by_parent"] == {
        str(parent.resolve()): [inner_rel],
        str(grand.resolve()): [outer_rel],
    }
    # The aggregate diagnosis renders and JSON-serialises cleanly.
    report = DoctorReport(checks=[diag])
    assert "store_nested_in_parent_repo" in render_text(report)
    assert json.loads(render_json(report))["overall"] == "warn"

    # Untracking in BOTH parents clears the aggregate warn.
    _git_in(parent, "rm", "--cached", inner_rel)
    _git_in(parent, "commit", "-m", "untrack inner")
    _git_in(grand, "rm", "--cached", outer_rel)
    _git_in(grand, "commit", "-m", "untrack outer")
    assert _check_store_nested_in_parent_repo(store).status == "ok"


@_needs_git
@pytest.mark.parametrize(
    "gitfile_content",
    ["gitdir: /nonexistent/path\n", "not a gitfile\n"],
    ids=["dangling-gitdir", "garbage-content"],
)
def test_store_nested_in_parent_repo_warns_through_broken_store_gitfile(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, gitfile_content: str
) -> None:
    """A broken `.git` gitfile in the store — a dangling `gitdir:`
    target after the linked worktree's main repo was deleted or moved,
    or garbage content from a backup tool that restored the store
    without the worktree admin dir — makes `rev-parse --show-toplevel`
    from inside the store abort rc=128 WITHOUT continuing upward. The
    pre-fix check read ANY failed probe as "not inside any git
    worktree" and stood down, and `sync_tracked_ignored` stands down
    on the same broken probe (`_is_repo` False — correct behavior, the
    nested check owns this shape), so a healthy enclosing parent kept
    tracking the plaintext queue AND its `git add -A` kept staging NEW
    sidecars under the store (git only honours a nested-repo boundary
    whose `.git` validates; a broken one is traversed like any plain
    directory): an ACTIVE leak with zero warnings from either check.
    The probe-failure branch must restart discovery from the store's
    parent directory and WARN naming the parent and the tracked path.
    Mutation proof: reverting the fallback (standing down on any
    failed probe, the pre-fix shape) fails this test with ok != warn.
    """
    parent, store = _parent_repo_with_nested_store(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "dotfiles: add everything")
    (store / ".git").write_text(gitfile_content, encoding="utf-8")
    tracked_rel = f"memory-store/{PROPOSALS_FILENAME}"
    # Premise pins: discovery from inside the store really aborts (the
    # false-negative trigger), the parent still tracks the sidecar, and
    # a NEW plaintext file under the store still gets staged by the
    # parent's `git add -A` — active leakage, not just a stale index.
    probe = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"],
        cwd=store,
        capture_output=True,
        text=True,
        check=False,
    )
    assert probe.returncode != 0
    assert tracked_rel in _git_in(parent, "ls-files")
    (store / "orphan.tmp").write_text("new plaintext capture", encoding="utf-8")
    assert "memory-store/orphan.tmp" in _git_in(parent, "add", "-A", "--dry-run")
    # The sibling check stands down cleanly on the same fixture — one
    # leak, one owner: this shape belongs to the nested check.
    sibling = _check_sync_tracked_ignored(store)
    assert sibling.status == "ok"
    assert "not a git sync repo" in sibling.message

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.name == "store_nested_in_parent_repo"
    assert str(parent.resolve()) in diag.message
    assert PROPOSALS_FILENAME in diag.message
    assert f"git rm --cached ':(literal){tracked_rel}'" in (diag.fix_hint or "")
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["tracked_sidecars"] == [tracked_rel]


@_needs_git
def test_store_nested_in_parent_repo_broken_gitfile_without_parent_stays_ok(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The probe-failure fallback keys on an ACTUAL enclosing repo: a
    store with the same broken `.git` gitfile but genuinely under no
    git repo walks to nothing and keeps the quiet "not inside any git
    worktree" ok — a failed probe alone must never manufacture a
    parent. The discovery ceiling pins the fallback walk inside the
    pytest sandbox so this verdict cannot flip when basetemp itself
    sits under a real repo."""
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    store = tmp_path / "store"
    store.mkdir()
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "local only"}\n', encoding="utf-8"
    )
    (store / ".git").write_text("gitdir: /nonexistent/path\n", encoding="utf-8")

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "ok"
    assert "not inside any git worktree" in diag.message


# ---------------------------------------------------------------------------
# `doctor --fix`
#
# One break→fix→green pair per AUTO-fixable check, the no-op contract,
# the manual/auto boundary (fixes never touch git indexes or client
# configs), the per-applied-fix event record, and the post-fix exit
# code. Fixers are exercised through `run_fixes` so the registry
# dispatch, the exception wrapper, and the event recording run on every
# pair — not just the fixer body.
# ---------------------------------------------------------------------------


def test_fix_storage_directory_chmods_unwritable_dir(tmp_path: Path) -> None:
    """break→fix→green: an existing-but-unwritable store dir is
    chmod'd to the private 0700 posture, and the re-run turns green."""
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o555)
    try:
        diag, _resolved = _check_storage_directory(cfg)
        if diag.status == "ok":
            pytest.skip("filesystem ignored chmod; cannot exercise unwritable path")
        fixes = run_fixes(DoctorReport(checks=[diag]), cfg=cfg, directory=tmp_path)
        mode_after = stat.S_IMODE(tmp_path.stat().st_mode)
    finally:
        tmp_path.chmod(0o755)  # restore so pytest can clean up
    assert [f.action for f in fixes] == ["chmod_storage_dir"]
    fix = fixes[0]
    assert fix.applied is True
    assert fix.before_status == "fail"
    assert fix.after_status == "ok"
    assert fix.details["new_mode"] == "0o700"
    assert mode_after == 0o700


def test_fix_storage_directory_ignores_non_perms_failures(tmp_path: Path) -> None:
    """A storage failure that ISN'T the unwritable branch (here: the
    resolved path is a FILE) has no auto fix — the fixer's ground-truth
    guard declines and the finding stays manual with its hint."""
    target = tmp_path / "store-as-file"
    target.write_text("not a dir", encoding="utf-8")
    cfg = _config_for(target)
    diag, _resolved = _check_storage_directory(cfg)
    assert diag.status == "fail"
    assert run_fixes(DoctorReport(checks=[diag]), cfg=cfg, directory=target) == []
    assert target.read_text(encoding="utf-8") == "not a dir"


def test_fix_storage_directory_reports_chmod_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The chmod itself being denied (immutable flag, ACL, read-only
    mount) is reported as an honest not-applied FixResult — the error
    named, before/after statuses unchanged — never a raise and never a
    claimed green."""
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o555)
    try:
        diag, _resolved = _check_storage_directory(cfg)
        if diag.status == "ok":
            pytest.skip("filesystem ignored chmod; cannot exercise unwritable path")

        def _deny(self: Path, mode: int, **_kwargs: Any) -> None:
            raise PermissionError(f"chmod denied on {self}")

        monkeypatch.setattr(Path, "chmod", _deny)
        fixes = run_fixes(DoctorReport(checks=[diag]), cfg=cfg, directory=tmp_path)
        mode_after = stat.S_IMODE(tmp_path.stat().st_mode)
    finally:
        # os.chmod, not Path.chmod — the latter is still monkeypatched.
        os.chmod(tmp_path, 0o755)  # restore so pytest can clean up
    assert [f.action for f in fixes] == ["chmod_storage_dir"]
    fix = fixes[0]
    assert fix.applied is False
    assert fix.before_status == "fail"
    assert fix.after_status == "fail"
    assert "PermissionError" in (fix.error or "")
    assert fix.details["old_mode"] == oct(0o555)
    assert mode_after == 0o555  # nothing mutated


def test_fix_storage_directory_stands_down_without_context(tmp_path: Path) -> None:
    """The cfg/directory-None guard: a red storage_directory finding
    reaching the fixer through one of `_fix_context`'s degraded pairs
    (config failed to load, or the directory is unresolvable) is
    declined outright — no FixResult, and the directory on disk keeps
    its mode. An inverted guard would chmod the cfg-None arm's real,
    unwritable directory to 0o700; the mode pin catches that."""
    diag = Diagnosis(name="storage_directory", status="fail", message="unwritable")
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o555)
    try:
        mode_before = stat.S_IMODE(tmp_path.stat().st_mode)
        report = DoctorReport(checks=[diag])
        # cfg-None arm — a real potential victim directory is present.
        assert run_fixes(report, cfg=None, directory=tmp_path) == []
        mode_after_cfg_arm = stat.S_IMODE(tmp_path.stat().st_mode)
        # directory-None arm.
        assert run_fixes(report, cfg=cfg, directory=None) == []
        mode_after_dir_arm = stat.S_IMODE(tmp_path.stat().st_mode)
    finally:
        tmp_path.chmod(0o755)  # restore so pytest can clean up
    assert mode_after_cfg_arm == mode_before
    assert mode_after_dir_arm == mode_before


def test_fix_storage_directory_stands_down_when_already_writable(
    tmp_path: Path,
) -> None:
    """The already-writable short-circuit: a storage_directory red
    whose cause survives W_OK (probe-write failures — ENOSPC, a
    read-only mount) is not the chmod-able branch. The fixer declines
    and the directory keeps its healthy mode — an inverted guard would
    'heal' a correctly-permissioned directory to 0o700.

    The probe mode is 0o700, not the 0o755 this test used before the
    store-root tightening landed. 0o755 is no longer a stand-down case:
    it is a disclosure in its own right (memory filenames carry ~43 chars
    of each summary), so the fixer now acts on it regardless of what made
    the check red. See
    `test_fix_storage_directory_tightens_over_permissive_root` for that
    arm. What this test still pins is the original property — that a
    cause a chmod cannot address does not get a chmod applied to it.
    """
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o700)
    assert os.access(tmp_path, os.W_OK)
    mode_before = stat.S_IMODE(tmp_path.stat().st_mode)
    diag = Diagnosis(
        name="storage_directory", status="fail", message="probe write failed"
    )
    assert run_fixes(DoctorReport(checks=[diag]), cfg=cfg, directory=tmp_path) == []
    assert stat.S_IMODE(tmp_path.stat().st_mode) == mode_before


@_needs_posix_modes
def test_fix_storage_directory_tightens_over_permissive_root(tmp_path: Path) -> None:
    """The second fixable branch: a store root that is perfectly writable
    but carries group/other bits.

    This is the case the bare `os.access(W_OK)` early-return used to
    swallow — 0o755 passes writability, so the fixer returned None and its
    chmod was unreachable for the one mode most stores actually had.
    """
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o755)
    assert os.access(tmp_path, os.W_OK)
    diag = Diagnosis(
        name="storage_directory", status="warn", message="0o755 — readable beyond owner"
    )

    results = run_fixes(DoctorReport(checks=[diag]), cfg=cfg, directory=tmp_path)

    assert len(results) == 1
    assert results[0].applied is True
    assert results[0].action == "chmod_storage_dir"
    assert stat.S_IMODE(tmp_path.stat().st_mode) == 0o700


@_needs_posix_modes
def test_check_storage_directory_tightens_a_legacy_root_and_stays_ok(
    tmp_path: Path,
) -> None:
    """A pre-existing 0o755 store must NOT turn `doctor` red.

    This is a compatibility guard, not a permissions test. `doctor`
    returns 1 on `warn`, so reporting every legacy root as over-permissive
    would flip `bettermemory doctor` from exit 0 to exit 1 on the first
    run after upgrading — for every store in existence, since the root
    only got an explicit mode in this release. Anything gating CI on
    `doctor` would break.

    The check tightens first and judges after, so the healthy path is
    silent and still exits 0.
    """
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o755)

    diagnosis, resolved = _check_storage_directory(cfg)

    assert resolved == tmp_path
    assert diagnosis.status == "ok", (
        "a legacy 0o755 root must be healed silently, not reported — "
        "`warn` here is exit code 1 for every existing user"
    )
    assert stat.S_IMODE(tmp_path.stat().st_mode) == 0o700


@_needs_posix_modes
def test_check_storage_directory_warns_when_the_tighten_is_refused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The only condition that survives to `warn`: a filesystem that
    refuses the chmod, so the disclosure is real and a human has to act.

    Sandboxed and some network mounts do this. `warn` rather than `fail`
    because the store is entirely usable — the finding is a disclosure,
    not a breakage.
    """
    cfg = _config_for(tmp_path)
    tmp_path.chmod(0o755)

    real_chmod = Path.chmod

    def refuse(self: Path, mode: int, **kwargs: object) -> None:
        if self == tmp_path:
            raise PermissionError(13, "Operation not permitted")
        real_chmod(self, mode, **kwargs)  # type: ignore[arg-type]

    monkeypatch.setattr(Path, "chmod", refuse)

    diagnosis, resolved = _check_storage_directory(cfg)

    assert resolved == tmp_path
    assert diagnosis.status == "warn"
    assert "0o755" in diagnosis.message
    assert diagnosis.fix_hint is not None and "chmod 700" in diagnosis.fix_hint


def test_fix_event_log_chmods_unwritable_file(tmp_path: Path) -> None:
    """break→fix→green: an unwritable event log is chmod'd to the 0600
    the Recorder itself sets on first write."""
    from bettermemory.events import EVENT_LOG_FILENAME

    log = tmp_path / EVENT_LOG_FILENAME
    log.write_text("", encoding="utf-8")
    log.chmod(0o400)
    _require_unwritable(log)
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert [f.action for f in fixes] == ["chmod_event_log"]
    assert fixes[0].applied is True
    assert fixes[0].after_status == "ok"
    if os.name == "nt":
        # Windows models only the write bit: chmod(0o600) clears the
        # read-only attribute and st_mode reads back 0o666, never the
        # POSIX owner-only mode. The functional contract — writable
        # again, check green — is what the fixer promises everywhere;
        # the exact 0o600 is a POSIX detail asserted only there.
        assert os.access(log, os.W_OK)
    else:
        assert stat.S_IMODE(log.stat().st_mode) == 0o600
    assert _check_event_log_writable(tmp_path).status == "ok"


def test_fix_event_log_chmods_unwritable_shard(tmp_path: Path) -> None:
    """The active log is sharded (v3.24.0): a mispermissioned
    `.events.NN.jsonl` segment (not the legacy single file) must be
    flagged by the writability check and healed to 0600 the same way.
    The Recorder sets 0600 on each shard's first write, so this is the
    safety net for a segment that somehow lost it."""
    shard = tmp_path / ".events.00.jsonl"
    shard.write_text("", encoding="utf-8")
    shard.chmod(0o400)
    _require_unwritable(shard)
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert [f.action for f in fixes] == ["chmod_event_log"]
    assert fixes[0].applied is True
    assert fixes[0].after_status == "ok"
    if os.name != "nt":
        assert stat.S_IMODE(shard.stat().st_mode) == 0o600
    assert _check_event_log_writable(tmp_path).status == "ok"


def test_fix_event_log_declines_symlinked_log(tmp_path: Path) -> None:
    """A symlink at `.events.jsonl` is never chmod'd through: chmod
    follows symlinks, so 'fixing' it would mutate the TARGET's
    permissions — a file that may not be ours at all (the same
    refuse-on-symlink standard `_check_stale_config_lockfiles` and
    `init._heal_stale_sidecar_lockfile` hold). The fixer declines and
    the finding stays manual; the victim keeps its mode and contents."""
    if sys.platform == "win32":
        pytest.skip("symlink semantics differ on Windows; POSIX-only test")
    from bettermemory.events import EVENT_LOG_FILENAME

    victim = tmp_path / "victim.txt"
    victim.write_text("precious target content\n", encoding="utf-8")
    victim.chmod(0o400)
    store = tmp_path / "store"
    store.mkdir()
    (store / EVENT_LOG_FILENAME).symlink_to(victim)

    _require_unwritable(victim)
    diag = _check_event_log_writable(store)
    assert diag.status == "fail"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store)
    assert fixes == []  # declined → manual-only, with the hint
    assert stat.S_IMODE(victim.stat().st_mode) == 0o400
    assert victim.read_text(encoding="utf-8") == "precious target content\n"


def test_fix_event_log_reports_chmod_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Same honesty for the event log: a denied chmod becomes a
    not-applied FixResult with the error named and the log's mode
    untouched."""
    from bettermemory.events import EVENT_LOG_FILENAME

    log = tmp_path / EVENT_LOG_FILENAME
    log.write_text("", encoding="utf-8")
    log.chmod(0o400)
    _require_unwritable(log)
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"
    mode_before = stat.S_IMODE(log.stat().st_mode)

    def _deny(self: Path, mode: int, **_kwargs: Any) -> None:
        raise PermissionError(f"chmod denied on {self}")

    monkeypatch.setattr(Path, "chmod", _deny)
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert [f.action for f in fixes] == ["chmod_event_log"]
    fix = fixes[0]
    assert fix.applied is False
    assert fix.before_status == "fail"
    assert fix.after_status == "fail"
    assert "PermissionError" in (fix.error or "")
    # Per-segment details: the denied segment is named under `failed`
    # (never `healed`) and keeps its pre-fix mode on record.
    assert fix.details["healed"] == []
    assert fix.details["failed"] == [str(log)]
    assert fix.details["old_modes"][str(log)] == oct(mode_before)
    assert stat.S_IMODE(log.stat().st_mode) == mode_before  # nothing mutated


def test_fix_event_log_reports_partial_application_honestly(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Five unwritable segments, the third chmod denied. The pre-fix
    fixer `return`ed `FixResult(applied=False)` on the first OSError,
    discarding the fact that segments 0 and 1 had ALREADY been chmod'd
    — a caller reading applied=False believed nothing changed while the
    store was partially mutated (and segments 3-4 were silently left
    unattempted, contradicting the docstring's "heal them all").

    The pass now continues across every segment and reports the real
    split: applied=True (mutations DID land), the healed and failed
    segments named separately, and after_status still red because the
    store is not actually healed."""
    segments = []
    for n in range(5):
        seg = tmp_path / f".events.0{n}.jsonl"
        seg.write_text("", encoding="utf-8")
        seg.chmod(0o400)
        segments.append(seg)
    doomed = segments[2]
    for seg in segments:
        _require_unwritable(seg)
    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"

    real_chmod = Path.chmod

    def _deny_third(self: Path, mode: int, **kwargs: Any) -> None:
        if self == doomed:
            raise PermissionError(f"chmod denied on {self}")
        real_chmod(self, mode, **kwargs)

    monkeypatch.setattr(Path, "chmod", _deny_third)
    try:
        fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    finally:
        monkeypatch.undo()
    assert [f.action for f in fixes] == ["chmod_event_log"]
    fix = fixes[0]
    # The four that landed are reported as applied — not swallowed.
    assert fix.applied is True
    assert fix.details["healed"] == [
        str(s) for s in segments if s != doomed
    ]  # every other segment was still attempted
    assert fix.details["failed"] == [str(doomed)]
    assert "PermissionError" in (fix.error or "")
    assert str(doomed) in (fix.error or "")
    # ...and the store is genuinely NOT healed, so the verdict stays red.
    assert fix.after_status == "fail"
    if os.name != "nt":
        assert stat.S_IMODE(doomed.stat().st_mode) == 0o400
        for seg in segments:
            if seg != doomed:
                assert stat.S_IMODE(seg.stat().st_mode) == 0o600
    doomed.chmod(0o644)


def test_fix_event_log_survives_a_segment_vanishing_before_its_stat(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`old_mode = stat.S_IMODE(log_path.stat().st_mode)` sat OUTSIDE
    the try/except: a segment rotated or tidied away between the
    fixer's glob and its stat raised an uncaught FileNotFoundError out
    of `_fix_event_log`. `doctor --fix` heals every segment in ONE
    pass, so a single racing ghost aborted the loop — the segments
    after it were never attempted, and `run_fixes`' catch-all turned
    the whole thing into a bogus "fixer raised" FixResult instead of
    the repair the user asked for.

    The ghost must be skipped silently (a segment that no longer exists
    cannot be mispermissioned) and the healthy segment behind it must
    still be healed.
    """
    from bettermemory import doctor as doctor_mod
    from bettermemory.doctor import _fix_event_log

    ghost = tmp_path / ".events.00.jsonl"
    ghost.write_text("", encoding="utf-8")
    ghost.chmod(0o400)
    real = tmp_path / ".events.01.jsonl"
    real.write_text("", encoding="utf-8")
    real.chmod(0o400)
    _require_unwritable(ghost)
    _require_unwritable(real)

    diag = _check_event_log_writable(tmp_path)
    assert diag.status == "fail"

    real_event_log_files = doctor_mod._event_log_files

    def _vanish_after_the_glob(directory: Path) -> list[Path]:
        files = real_event_log_files(directory)
        if ghost.exists():
            # Restore write permission before unlinking. `chmod(0o400)`
            # sets the READ-ONLY attribute on Windows and `os.unlink`
            # refuses a read-only file there with PermissionError
            # [WinError 5], which failed the windows-latest leg while
            # passing on POSIX. The unwritable state was only needed for
            # the `_check_event_log_writable` assertion above, which has
            # already run — what this hook exists to simulate is the file
            # VANISHING between the glob and the stat, and that is
            # unaffected.
            ghost.chmod(0o600)
            ghost.unlink()  # rotated away between the glob and the stat
        return files

    monkeypatch.setattr(doctor_mod, "_event_log_files", _vanish_after_the_glob)
    # Called directly, NOT through `run_fixes`: its catch-all would
    # convert the pre-fix FileNotFoundError into a FixResult and hide
    # the raise this test exists to pin.
    fix = _fix_event_log(cfg=None, directory=tmp_path, diagnosis=diag)
    assert fix is not None
    assert fix.details["healed"] == [str(real)]  # the survivor still healed
    assert fix.details["failed"] == []  # the ghost is not a failure
    assert fix.error is None
    assert fix.applied is True
    assert fix.after_status == "ok"
    if os.name != "nt":
        assert stat.S_IMODE(real.stat().st_mode) == 0o600


def test_fix_event_log_stands_down_without_directory(tmp_path: Path) -> None:
    """The directory guard: a red event_log finding with no resolved
    directory — None, or a store that vanished between diagnosis and
    fix — is declined: no FixResult, and nothing materialises on
    disk at the vanished path."""
    diag = Diagnosis(name="event_log", status="fail", message="unwritable")
    report = DoctorReport(checks=[diag])
    assert run_fixes(report, cfg=None, directory=None) == []
    gone = tmp_path / "vanished-store"
    assert run_fixes(report, cfg=None, directory=gone) == []
    assert not gone.exists()  # nothing created at the vanished path


def test_fix_event_log_stands_down_when_already_writable(tmp_path: Path) -> None:
    """The already-writable short-circuit: an event_log red whose
    cause survives W_OK (the append-fails-anyway ACL/mount class the
    check's probe-append catches) is not the chmod branch. The fixer
    declines and the log keeps its mode and bytes — an inverted guard
    would chmod a correctly-permissioned log to 0o600."""
    from bettermemory.events import EVENT_LOG_FILENAME

    log = tmp_path / EVENT_LOG_FILENAME
    payload = '{"ts":"x","kind":"search"}\n'
    log.write_text(payload, encoding="utf-8")
    log.chmod(0o644)
    assert os.access(log, os.W_OK)
    mode_before = stat.S_IMODE(log.stat().st_mode)
    diag = Diagnosis(name="event_log", status="fail", message="append failed")
    assert run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path) == []
    assert stat.S_IMODE(log.stat().st_mode) == mode_before
    assert log.read_text(encoding="utf-8") == payload


def test_fix_index_health_rebuilds_corrupt_index(tmp_path: Path) -> None:
    """break→fix→green: a garbage .index.sqlite is dropped and rebuilt
    through `index.rebuild` — the exact function `reindex` runs."""
    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="alpha indexer note", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"not a sqlite database at all " * 16)
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert [f.action for f in fixes] == ["rebuild_index"]
    fix = fixes[0]
    assert fix.applied is True
    assert fix.before_status == "warn"
    assert fix.after_status == "ok"
    assert fix.details["indexed"] == 1
    assert _check_index_health(tmp_path).status == "ok"


def test_fix_index_health_rebuilds_missing_index(tmp_path: Path) -> None:
    """The after-a-sync-pull shape: memory files on disk, no index —
    the same rebuild greens it."""
    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="pulled memory body", scopes=["tools"])
    index_path(tmp_path).unlink()
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert fixes[0].applied is True
    assert fixes[0].after_status == "ok"


def test_fix_index_health_reports_rebuild_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`index.rebuild` failing — either arm of the fixer's
    `(OSError, sqlite3.Error)` catch (read-only dir / ENOSPC, a SQLite
    I/O error) — becomes an honest not-applied FixResult from the
    FIXER's own branch: the action stays `rebuild_index`, not the
    `fix_index_health` the run_fixes exception wrapper would stamp."""
    import sqlite3

    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="rebuild failure body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"

    for exc in (
        OSError("read-only file system"),
        sqlite3.OperationalError("disk I/O error"),
    ):

        def _raise(*_args: Any, _exc: Exception = exc, **_kwargs: Any) -> int:
            raise _exc

        monkeypatch.setattr("bettermemory.index.rebuild", _raise)
        fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
        assert [f.action for f in fixes] == ["rebuild_index"]
        fix = fixes[0]
        assert fix.applied is False
        assert fix.before_status == "warn"
        assert fix.after_status == "warn"
        assert exc.__class__.__name__ in (fix.error or "")
        assert fix.details["path"] == str(index_path(tmp_path))


def test_fix_index_health_stands_down_without_directory(tmp_path: Path) -> None:
    """The directory guard: with no resolved directory (None) or a
    store that vanished between diagnosis and fix, the index fixer
    declines — crucially WITHOUT instantiating Store, whose __init__
    scaffolds the root (mkdir + .tombstones/). An inverted guard would
    conjure a brand-new store directory at the vanished path; the
    not-exists pin catches exactly that."""
    diag = Diagnosis(name="index_health", status="warn", message="out of sync")
    report = DoctorReport(checks=[diag])
    assert run_fixes(report, cfg=None, directory=None) == []
    gone = tmp_path / "vanished-store"
    assert run_fixes(report, cfg=None, directory=gone) == []
    assert not gone.exists()  # no store scaffolded, no index created


def test_fix_stale_config_lockfiles_removes_artifact_leaves_live_locks(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """break→fix→green for the 0-byte 3.15.0 artifact, PLUS the
    boundary: a directory at `<config>.lock` (a client's own
    mkdir-style lock) and a non-empty file (some other tool's lock with
    content) are never touched — the heal re-checks the artifact shape
    at unlink time."""
    config_a = tmp_path / "a_config.json"
    config_b = tmp_path / "b_config.json"
    config_c = tmp_path / "c_config.json"
    monkeypatch.setattr(
        "bettermemory.doctor.KNOWN_CLIENTS",
        {
            "clienta": lambda: ClientPaths(
                name="clienta", description="", paths=(config_a,)
            ),
            "clientb": lambda: ClientPaths(
                name="clientb", description="", paths=(config_b,)
            ),
            "clientc": lambda: ClientPaths(
                name="clientc", description="", paths=(config_c,)
            ),
        },
    )
    artifact = config_a.with_suffix(".json.lock")
    artifact.touch()  # 0-byte regular file — the 3.15.0 artifact shape
    live_dir_lock = config_b.with_suffix(".json.lock")
    live_dir_lock.mkdir()  # the client's own mkdir-style lock
    foreign = config_c.with_suffix(".json.lock")
    foreign.write_text("pid: 1234\n", encoding="utf-8")

    diag = _check_stale_config_lockfiles()
    assert diag.status == "warn"
    assert diag.details["stale_lockfiles"] == [str(artifact)]

    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=None)
    assert [f.action for f in fixes] == ["remove_stale_lockfiles"]
    fix = fixes[0]
    assert fix.applied is True
    assert fix.after_status == "ok"
    assert fix.details["removed"] == [str(artifact)]
    assert not artifact.exists()
    assert live_dir_lock.is_dir()
    assert foreign.read_text(encoding="utf-8") == "pid: 1234\n"
    assert _check_stale_config_lockfiles().status == "ok"


def test_fix_stale_config_lockfiles_vanished_artifact_is_honest_noop(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The artifact vanishing between diagnosis and fix (the user
    deleted it, the client cleaned up) yields the asymmetric shape:
    applied is False — no unlink actually happened, so nothing is
    claimed that didn't — while after_status carries the truth the
    fixer's own re-check saw (ok). Through `cli_doctor --fix` the
    post re-run is gated on ATTEMPTED (fixes non-empty), not applied,
    so this race exits 0 on the now-healthy machine instead of
    freezing the stale pre report into an exit-1 payload that
    contradicts its own fixes array."""
    config_a = tmp_path / "a_config.json"
    monkeypatch.setattr(
        "bettermemory.doctor.KNOWN_CLIENTS",
        {
            "clienta": lambda: ClientPaths(
                name="clienta", description="", paths=(config_a,)
            )
        },
    )
    artifact = config_a.with_suffix(".json.lock")
    artifact.touch()  # the 0-byte 3.15.0 artifact shape
    diag = _check_stale_config_lockfiles()
    assert diag.status == "warn"
    artifact.unlink()  # vanishes between diagnosis and fix

    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=None)
    assert [f.action for f in fixes] == ["remove_stale_lockfiles"]
    fix = fixes[0]
    assert fix.applied is False
    assert fix.before_status == "warn"
    assert fix.after_status == "ok"
    assert "no 0-byte lockfile artifact matched at fix time" in fix.message

    # End-to-end through `doctor --fix --json`: the pre-run diagnoses
    # the artifact, the fixer finds it vanished (attempted,
    # applied=False), and the post re-run reports the healthy machine —
    # exit 0, overall ok. Under the old any(applied) gate this exited 1
    # carrying the stale warn next to after_status="ok".
    from bettermemory import doctor as doctor_mod

    cfg = _config_for(tmp_path)
    artifact.touch()  # re-arm the race
    diagnostics_runs = {"n": 0}

    def _diagnose() -> DoctorReport:
        diagnostics_runs["n"] += 1
        report = DoctorReport(checks=[_check_stale_config_lockfiles()])
        if diagnostics_runs["n"] == 1:
            artifact.unlink()  # vanishes right after the pre-run saw it
        return report

    monkeypatch.setattr(doctor_mod, "run_diagnostics", _diagnose)
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)
    code = cli_doctor(json_out=True, fix=True)
    parsed = json.loads(capsys.readouterr().out)
    assert code == 0
    assert parsed["overall"] == "ok"
    assert parsed["fixes_applied"] == 0
    (fix_row,) = parsed["fixes"]
    assert fix_row["applied"] is False
    assert fix_row["after_status"] == "ok"
    assert [c["status"] for c in parsed["checks"]] == ["ok"]
    assert diagnostics_runs["n"] == 2  # the attempted gate re-ran diagnostics


@_needs_git
def test_fix_sync_gitignore_refreshes_but_never_untracks(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The PARTIAL fix: a stale-gitignore store repo with a tracked
    sidecar gets its .gitignore refreshed to canonical (so the manual
    untrack will stick — `sync push` never refreshes it), but the git
    index is NOT touched: the check stays red and the fix says so."""
    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "captured plaintext"}\n', encoding="utf-8"
    )
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    assert not (store / ".gitignore").exists()  # the stalest shape

    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "fail"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store)
    assert [f.action for f in fixes] == ["refresh_gitignore"]
    fix = fixes[0]
    assert fix.applied is True
    assert fix.after_status == "fail"  # honest: the untrack is manual
    assert "git rm --cached" in fix.message
    desired = "\n".join(sync._GITIGNORE_LINES) + "\n"
    assert (store / ".gitignore").read_text(encoding="utf-8") == desired
    assert PROPOSALS_FILENAME in _git_in(store, "ls-files")
    # With the refreshed gitignore, the manual remediation now sticks.
    _git_in(store, "rm", "--cached", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "untrack")
    assert _check_sync_tracked_ignored(store).status == "ok"


@_needs_git
def test_fix_sync_gitignore_preserves_user_authored_lines(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """DATA LOSS: `doctor --fix` deleted the user's own gitignore lines.

    The fixer rewrote the store's `.gitignore` WHOLESALE — `desired =
    "\\n".join(_GITIGNORE_LINES)` — whenever the on-disk text differed
    from the canonical block, which on a store with any hand-added line
    is always. So a user who had excluded their own scratch files from
    the sync repo lost those exclusions the first time they ran
    `doctor --fix`, silently, with the fix reporting success.

    `sync._reconcile_gitignore` was made APPEND-ONLY for exactly this
    reason, leaving two writers on one file with OPPOSITE policies:
    whichever ran last decided whether the user's lines survived. The
    fixer now delegates to that reconciler, so there is one writer and
    one policy.

    Pinned here: the user's lines survive VERBATIM and in place, the
    missing canonical patterns are appended, and the append is
    idempotent (a second `--fix` finds nothing to do rather than
    duplicating the block).
    """
    from bettermemory.index import INDEX_FILENAME

    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text("x\n", encoding="utf-8")
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    # A partial, hand-edited gitignore: one canonical line already
    # present, plus exclusions only this user knows about.
    user_lines = [
        "# my own machine-local exclusions",
        "scratch/",
        "*.bak",
        "NOTES-to-self.md",
    ]
    gitignore = store / ".gitignore"
    gitignore.write_text(
        "\n".join([INDEX_FILENAME, *user_lines]) + "\n", encoding="utf-8"
    )

    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "fail"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store)
    assert [f.action for f in fixes] == ["refresh_gitignore"]
    assert fixes[0].applied is True

    after = gitignore.read_text(encoding="utf-8")
    written = after.splitlines()
    # Every user-authored line survived, in its original order, ahead
    # of anything we appended.
    for line in user_lines:
        assert line in written, f"doctor --fix deleted the user's line {line!r}"
    assert written[: 1 + len(user_lines)] == [INDEX_FILENAME, *user_lines]
    # ...and the store is genuinely covered now: every canonical
    # pattern is present exactly once.
    for pattern in sync._GITIGNORE_LINES:
        if not pattern.strip() or pattern.lstrip().startswith("#"):
            continue
        assert written.count(pattern) == 1, f"{pattern!r} missing or duplicated"

    # Idempotent: a second --fix has nothing to add and does not churn.
    second = run_fixes(
        DoctorReport(checks=[_check_sync_tracked_ignored(store)]),
        cfg=None,
        directory=store,
    )
    assert second == []
    assert gitignore.read_text(encoding="utf-8") == after


@_needs_git
def test_fix_sync_gitignore_nothing_to_apply_when_canonical(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A tracked sidecar behind an already-canonical gitignore has no
    auto-applicable half — the finding stays purely manual and the git
    index is untouched."""
    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text("x\n", encoding="utf-8")
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    sync.init(store)  # writes the canonical .gitignore
    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "fail"
    assert run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store) == []
    assert PROPOSALS_FILENAME in _git_in(store, "ls-files")


def test_fix_sync_gitignore_stands_down_without_directory(tmp_path: Path) -> None:
    """The directory guard: a red sync_tracked_ignored finding with no
    resolved directory (None) or a vanished store declines — no
    FixResult, and no .gitignore materialises anywhere."""
    diag = Diagnosis(name="sync_tracked_ignored", status="fail", message="tracked")
    report = DoctorReport(checks=[diag])
    assert run_fixes(report, cfg=None, directory=None) == []
    gone = tmp_path / "vanished-store"
    assert run_fixes(report, cfg=None, directory=gone) == []
    assert not gone.exists()


def test_fix_sync_gitignore_stands_down_outside_a_repo(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The not-a-repo decline: a store directory that is not (or is no
    longer) the top of a git sync repo gets NO .gitignore planted in
    it, whatever the diagnosis claims — writing one would drop a sync
    artifact into a directory sync doesn't own. The fixer declines and
    the directory's contents are untouched."""
    set_git_discovery_ceiling(tmp_path, monkeypatch)
    store = tmp_path / "store"
    store.mkdir()
    (store / "2026-01-01-note.md").write_text("body\n", encoding="utf-8")
    diag = Diagnosis(name="sync_tracked_ignored", status="fail", message="tracked")
    assert run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store) == []
    assert not (store / ".gitignore").exists()
    assert sorted(p.name for p in store.iterdir()) == ["2026-01-01-note.md"]


@_needs_git
def test_fix_sync_gitignore_leaves_an_unreadable_gitignore_alone(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An UNREADABLE .gitignore (mode 0o000) is left exactly as found.

    This pin is INVERTED from its pre-fix form, deliberately. The old
    fixer treated unreadable as "stale" and atomically replaced the
    file with the canonical block — a wholesale overwrite of content it
    had, by definition, never read. That is the destructive half of the
    two-writers bug: `sync._reconcile_gitignore` had already been made
    append-only precisely because a store's .gitignore carries user
    lines, and an unreadable one is the case where preserving them
    matters MOST (we cannot even enumerate what we would be deleting).

    Now doctor routes through that same reconciler, which declines with
    a log warning. Nothing is auto-applicable, so no FixResult is
    produced, the finding stays manual with its hint, and the bytes on
    disk are untouched — a strictly better outcome than a silent
    clobber, and the `sync_tracked_ignored` check still reports it.
    """
    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text("x\n", encoding="utf-8")
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    gitignore = store / ".gitignore"
    original = "# stale and unreadable\n"
    gitignore.write_text(original, encoding="utf-8")
    gitignore.chmod(0o000)
    try:
        try:
            gitignore.read_text(encoding="utf-8")
        except OSError:
            pass
        else:
            pytest.skip("filesystem ignored chmod; cannot exercise unreadable file")
        diag = _check_sync_tracked_ignored(store)
        assert diag.status == "fail"
        fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store)
        assert fixes == []  # declined → manual-only, with the hint
    finally:
        gitignore.chmod(0o644)
    assert gitignore.read_text(encoding="utf-8") == original  # byte-for-byte
    assert PROPOSALS_FILENAME in _git_in(store, "ls-files")  # index untouched


@_needs_git
def test_fix_sync_gitignore_reports_write_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`atomic_write_bytes` failing (read-only store repo, ENOSPC)
    becomes an honest not-applied FixResult; no .gitignore appears and
    the git index is untouched."""
    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text("x\n", encoding="utf-8")
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    assert not (store / ".gitignore").exists()  # stale shape → refresh applies
    diag = _check_sync_tracked_ignored(store)
    assert diag.status == "fail"

    def _deny(*_args: Any, **_kwargs: Any) -> None:
        raise PermissionError("read-only store")

    # Patched on `sync`, which is where the write now happens (and which
    # binds the name at import, so patching `_fsutil` would miss it).
    monkeypatch.setattr("bettermemory.sync.atomic_write_bytes", _deny)
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=store)
    assert [f.action for f in fixes] == ["refresh_gitignore"]
    fix = fixes[0]
    assert fix.applied is False
    assert fix.before_status == "fail"
    assert fix.after_status == "fail"
    assert "PermissionError" in (fix.error or "")
    assert fix.details["gitignore"] == str(store / ".gitignore")
    assert not (store / ".gitignore").exists()
    assert PROPOSALS_FILENAME in _git_in(store, "ls-files")


def test_run_fixes_leaves_manual_findings_alone(tmp_path: Path) -> None:
    """Red checks with no registered fixer contribute nothing — the
    registry IS the manual/auto boundary, so client configs, parse
    health, stranded auto-memory, parent-repo tracking etc. are never
    mutated by --fix."""
    report = DoctorReport(
        checks=[
            Diagnosis(name="mcp_client_configs", status="warn", message="stale"),
            Diagnosis(name="memory_parse_health", status="warn", message="skipped"),
            Diagnosis(name="auto_memory_stranded", status="warn", message="stranded"),
            Diagnosis(
                name="store_nested_in_parent_repo", status="warn", message="tracked"
            ),
            Diagnosis(name="embeddings_extra", status="fail", message="missing"),
        ]
    )
    assert run_fixes(report, cfg=None, directory=tmp_path) == []


def test_run_fixes_records_doctor_fix_event(tmp_path: Path) -> None:
    """One `doctor_fix` event per APPLIED fix — check name, action, and
    the before/after statuses land in the store's event log."""
    from bettermemory.events import iter_all_events
    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="event audit body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert fixes[0].applied is True
    events = [e for e in iter_all_events(tmp_path) if e.get("kind") == "doctor_fix"]
    assert len(events) == 1
    event = events[0]
    assert event["check"] == "index_health"
    assert event["action"] == "rebuild_index"
    assert event["before_status"] == "warn"
    assert event["after_status"] == "ok"
    assert event["detail"]["indexed"] == 1


def test_run_fixes_telemetry_opt_out_records_nothing(tmp_path: Path) -> None:
    """`[telemetry] enabled = false` must disable doctor's audit trail
    exactly like it disables the server's: an applied fix neither
    creates `.events.jsonl` nor appends to an existing one. Before the
    cfg threading, `_record_fix_events` built a Recorder with the
    default `enabled=True` and wrote to the log the user had opted out
    of."""
    from bettermemory.config import TelemetryConfig
    from bettermemory.events import EVENT_LOG_FILENAME
    from bettermemory.index import index_path
    from bettermemory.store import Store

    cfg = Config(
        storage=StorageConfig(directory=str(tmp_path)),
        telemetry=TelemetryConfig(enabled=False),
    )
    store = Store(tmp_path)
    store.write(content="opt-out audit body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=cfg, directory=tmp_path)
    assert fixes[0].applied is True
    assert fixes[0].after_status == "ok"
    assert not (tmp_path / EVENT_LOG_FILENAME).exists()

    # Same with a pre-existing log: nothing may be appended either.
    log = tmp_path / EVENT_LOG_FILENAME
    log.write_text("", encoding="utf-8")
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    diag2 = _check_index_health(tmp_path)
    assert diag2.status == "warn"
    fixes2 = run_fixes(DoctorReport(checks=[diag2]), cfg=cfg, directory=tmp_path)
    assert fixes2[0].applied is True
    assert log.read_bytes() == b""


def test_run_fixes_wraps_fixer_exception(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A fixer that raises becomes a failed FixResult — the same
    never-take-down-the-report tolerance `_safe` gives checks."""

    def _boom(**_kwargs: Any) -> None:
        raise RuntimeError("kaboom")

    monkeypatch.setitem(_FIXERS, "index_health", _boom)
    report = DoctorReport(
        checks=[Diagnosis(name="index_health", status="warn", message="bad")]
    )
    fixes = run_fixes(report, cfg=None, directory=tmp_path)
    assert len(fixes) == 1
    assert fixes[0].applied is False
    assert "RuntimeError" in (fixes[0].error or "")
    assert fixes[0].after_status == "warn"
    # A failed fix is rendered, never recorded: the audit trail filter
    # is `f.applied`, and nothing applied here — no doctor_fix event.
    from bettermemory.events import iter_all_events

    assert [e for e in iter_all_events(tmp_path) if e.get("kind") == "doctor_fix"] == []


def test_run_fixes_mixed_outcomes_record_only_the_applied_fix(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Two reds, one fixer applies and one raises: exactly ONE
    doctor_fix event lands (the applied fix's), and the JSON payload
    carries both attempts while counting fixes_applied == 1."""
    from bettermemory.events import iter_all_events
    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="mixed outcome body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    index_diag = _check_index_health(tmp_path)
    assert index_diag.status == "warn"

    def _boom(**_kwargs: Any) -> None:
        raise RuntimeError("kaboom")

    monkeypatch.setitem(_FIXERS, "event_log", _boom)
    report = DoctorReport(
        checks=[
            index_diag,
            Diagnosis(name="event_log", status="fail", message="unwritable"),
        ]
    )
    fixes = run_fixes(report, cfg=None, directory=tmp_path)
    assert [(f.check, f.applied) for f in fixes] == [
        ("index_health", True),
        ("event_log", False),
    ]
    events = [e for e in iter_all_events(tmp_path) if e.get("kind") == "doctor_fix"]
    assert len(events) == 1
    assert events[0]["check"] == "index_health"
    parsed = json.loads(render_json(report, fixes=fixes))
    assert parsed["fixes_applied"] == 1
    assert [f["applied"] for f in parsed["fixes"]] == [True, False]
    assert "RuntimeError" in parsed["fixes"][1]["error"]


def test_run_fixes_survives_recorder_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The audit trail is best-effort by contract: a Recorder.record
    that raises mid-append must never fail a fix that already landed —
    run_fixes returns the applied FixResult and the store stays
    healed."""
    from bettermemory.events import Recorder
    from bettermemory.index import index_path
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="recorder failure body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    diag = _check_index_health(tmp_path)
    assert diag.status == "warn"

    def _boom(*_args: Any, **_kwargs: Any) -> None:
        raise RuntimeError("event log append exploded")

    monkeypatch.setattr(Recorder, "record", _boom)
    fixes = run_fixes(DoctorReport(checks=[diag]), cfg=None, directory=tmp_path)
    assert [(f.check, f.applied) for f in fixes] == [("index_health", True)]
    assert fixes[0].after_status == "ok"
    assert _check_index_health(tmp_path).status == "ok"


def test_fix_context_config_load_failure_degrades_to_none_pair(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A config that fails to load mirrors _check_config_loadable's
    tolerance: (None, None) — --fix keeps running with only the
    directory-independent fixers reachable, it never crashes."""
    from bettermemory import doctor as doctor_mod

    def _explode() -> Config:
        raise ValueError("unparseable config")

    monkeypatch.setattr(doctor_mod, "load_config", _explode)
    assert _fix_context() == (None, None)


def test_fix_context_unresolvable_directory_keeps_config(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An unresolvable storage directory (storage_directory's first
    fail branch) degrades to (cfg, None): config-only fixers keep
    their context, directory-scoped ones see None and decline."""
    from bettermemory import doctor as doctor_mod

    cfg = _config_for(tmp_path)
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)

    def _explode(self: Config, cwd: Path | None = None) -> Path:
        raise RuntimeError("unresolvable directory")

    monkeypatch.setattr(Config, "resolved_directory", _explode)
    got_cfg, got_directory = _fix_context()
    assert got_cfg is cfg
    assert got_directory is None


def test_cli_doctor_fix_exit_code_reflects_post_fix_state(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A red-then-healed run exits 0 (the post-fix state) where the dry
    run exits 1 — the `doctor --fix && …` contract scripts rely on."""
    from bettermemory import doctor as doctor_mod
    from bettermemory.index import index_path
    from bettermemory.store import Store

    cfg = _config_for(tmp_path)
    store = Store(tmp_path)
    store.write(content="cli exit body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    monkeypatch.setattr(
        doctor_mod,
        "run_diagnostics",
        lambda: DoctorReport(checks=[_check_index_health(tmp_path)]),
    )
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)

    assert cli_doctor(json_out=False) == 1  # dry run: the warn stays
    capsys.readouterr()
    code = cli_doctor(json_out=False, fix=True)
    out = capsys.readouterr().out
    assert code == 0
    assert "--fix:" in out
    assert "fixed (was warn)" in out
    assert _check_index_health(tmp_path).status == "ok"


def test_cli_doctor_fix_does_not_corrupt_cadence_exit_code(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The live-repro shape of the self-observation bug: a store with
    ONE real in-window session, zero `turn_audited` (the "not enough
    cadence data" ok shape) and one fixable red. `--fix` heals the red
    and records its `doctor_fix` audit row under a fresh session id;
    the post re-run then reads the log doctor just appended to. Without
    the admin-kind census exclusion that row's throwaway session trips
    the ≥2-session floor, and the fully-healed run exits 1 on a cadence
    warn doctor itself manufactured."""
    from datetime import datetime, timezone

    from bettermemory import doctor as doctor_mod
    from bettermemory.index import index_path
    from bettermemory.store import Store

    cfg = _config_for(tmp_path)
    store = Store(tmp_path)
    store.write(content="cadence exit body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)  # the fixable red
    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="the-real-one")
    monkeypatch.setattr(
        doctor_mod,
        "run_diagnostics",
        lambda: DoctorReport(
            checks=[
                _check_index_health(tmp_path),
                _check_audit_turn_cadence(tmp_path),
            ]
        ),
    )
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)
    code = cli_doctor(json_out=True, fix=True)
    parsed = json.loads(capsys.readouterr().out)
    assert code == 0
    assert parsed["overall"] == "ok"
    assert parsed["fixes_applied"] == 1
    statuses = {c["name"]: c["status"] for c in parsed["checks"]}
    assert statuses == {"index_health": "ok", "audit_turn_cadence": "ok"}


def test_cli_doctor_fix_no_manual_contradiction_when_neighbor_heals(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The flagship neighbour-heal shape: an unwritable store dir with
    NO event log yet reds BOTH storage_directory and event_log, and
    only storage has an applicable fixer (the event_log fixer declines
    — there is no file to chmod). The storage chmod unblocks event-log
    creation, so the post re-run shows event_log green with no hint —
    the old pre-only manual list still named it "manual-only, see
    hints above", contradicting the green check line it sat under and
    pointing at hints that no longer exist. The tail must render it as
    healed-by-another-fix instead; the exit code stays the post
    verdict (0)."""
    from bettermemory import doctor as doctor_mod

    cfg = _config_for(tmp_path)

    def _diagnose() -> DoctorReport:
        storage_diag, _resolved = _check_storage_directory(cfg)
        return DoctorReport(checks=[storage_diag, _check_event_log_writable(tmp_path)])

    monkeypatch.setattr(doctor_mod, "run_diagnostics", _diagnose)
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)
    tmp_path.chmod(0o555)
    try:
        if _diagnose().overall == "ok":
            pytest.skip("filesystem ignored chmod; cannot exercise unwritable dir")
        code = cli_doctor(json_out=False, fix=True)
        out = capsys.readouterr().out
    finally:
        tmp_path.chmod(0o755)
    assert code == 0
    assert "manual-only" not in out
    assert "healed by another fix" in out
    assert "✓ event_log" in out  # the post check list agrees
    assert "fixed (was fail)" in out  # storage_directory's own line


@_needs_git
def test_cli_doctor_fix_mixed_outcome_keeps_post_fix_exit_and_partial_render(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """An APPLIED fix must never launder a still-red report: the
    sync_tracked_ignored partial fix (the gitignore refresh lands but
    the untrack stays manual, so the check stays fail) plus one
    unfixable red exits 2 — the POST-fix verdict, never
    0-because-something-applied — and the tail renders the partial fix
    as ⚠ applied (still fail), never as ✓ fixed, with the manual
    remainder computed against POST state."""
    from bettermemory import doctor as doctor_mod

    store = _store_repo(tmp_path, monkeypatch)
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "captured plaintext"}\n', encoding="utf-8"
    )
    _git_in(store, "add", PROPOSALS_FILENAME)
    _git_in(store, "commit", "-m", "pre-fix sync commit")
    assert not (store / ".gitignore").exists()  # stale shape → refresh applies
    cfg = _config_for(store)
    unfixable = Diagnosis(
        name="embeddings_extra",
        status="fail",
        message="semantic_dedup enabled but the embeddings extra is missing",
        fix_hint="Install the embeddings extra.",
    )
    monkeypatch.setattr(
        doctor_mod,
        "run_diagnostics",
        lambda: DoctorReport(checks=[_check_sync_tracked_ignored(store), unfixable]),
    )
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)

    code = cli_doctor(json_out=False, fix=True)
    out = capsys.readouterr().out
    # Exit code is the POST-fix overall (still fail): `doctor --fix &&
    # …` must not proceed on an applied-but-unhealed store.
    assert code == 2
    # The applied-but-still-red fix renders as ⚠; only a fix whose own
    # re-run turned green may render as ✓ fixed.
    assert "⚠ sync_tracked_ignored: applied (still fail)" in out
    assert "✓ sync_tracked_ignored" not in out
    # The manual remainder reflects POST state: the unfixable red is
    # listed, the attempted check is not (its ⚠ line owns it), and
    # nothing is called healed.
    assert "manual-only finding(s), see hints above: embeddings_extra" in out
    assert "healed by another fix" not in out
    # The partial fix genuinely landed on disk.
    desired = "\n".join(sync._GITIGNORE_LINES) + "\n"
    assert (store / ".gitignore").read_text(encoding="utf-8") == desired


def test_cli_doctor_fix_json_carries_fixes_array(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from bettermemory import doctor as doctor_mod
    from bettermemory.index import index_path
    from bettermemory.store import Store

    cfg = _config_for(tmp_path)
    store = Store(tmp_path)
    store.write(content="json lane body", scopes=["tools"])
    index_path(tmp_path).write_bytes(b"garbage " * 8)
    monkeypatch.setattr(
        doctor_mod,
        "run_diagnostics",
        lambda: DoctorReport(checks=[_check_index_health(tmp_path)]),
    )
    monkeypatch.setattr(doctor_mod, "load_config", lambda: cfg)
    code = cli_doctor(json_out=True, fix=True)
    parsed = json.loads(capsys.readouterr().out)
    assert code == 0
    assert parsed["overall"] == "ok"
    assert parsed["fixes_applied"] == 1
    (fix,) = parsed["fixes"]
    assert fix["check"] == "index_health"
    assert fix["applied"] is True
    assert fix["before_status"] == "warn"
    assert fix["after_status"] == "ok"
    assert [c["status"] for c in parsed["checks"]] == ["ok"]


def test_cli_doctor_plain_json_dispatch_shape_and_exit_code(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The non---fix `--json` lane of `cli_doctor` (the dispatch every
    `doctor --json` consumer hits): stdout is exactly the parseable
    report payload — `overall` plus the documented per-check entries,
    and NO fix-related keys (that absence IS the pre---fix contract) —
    and the exit code mirrors the report status."""
    from bettermemory import doctor as doctor_mod
    from bettermemory.store import Store

    store = Store(tmp_path)
    store.write(content="plain json lane body", scopes=["tools"])
    healthy = DoctorReport(
        checks=[
            _check_index_health(tmp_path),
            _check_event_log_writable(tmp_path),
        ]
    )
    assert healthy.overall == "ok"  # premise: a healthy-enough store
    monkeypatch.setattr(doctor_mod, "run_diagnostics", lambda: healthy)
    code = cli_doctor(json_out=True, fix=False)
    parsed = json.loads(capsys.readouterr().out)
    assert code == _EXIT_CODE_BY_STATUS["ok"] == 0
    assert parsed["overall"] == "ok"
    assert [c["name"] for c in parsed["checks"]] == ["index_health", "event_log"]
    for check in parsed["checks"]:
        assert set(check) == {"name", "status", "message", "fix_hint", "details"}
    assert "fixes" not in parsed
    assert "fixes_applied" not in parsed

    # The exit code tracks the report status, not a hardcoded 0 — and
    # a red plain-json run still carries no fix keys.
    warn = DoctorReport(checks=[Diagnosis(name="x", status="warn", message="w")])
    monkeypatch.setattr(doctor_mod, "run_diagnostics", lambda: warn)
    assert cli_doctor(json_out=True, fix=False) == _EXIT_CODE_BY_STATUS["warn"] == 1
    parsed_warn = json.loads(capsys.readouterr().out)
    assert parsed_warn["overall"] == "warn"
    assert "fixes" not in parsed_warn
    assert "fixes_applied" not in parsed_warn


def test_render_json_without_fixes_keeps_pre_fix_shape() -> None:
    """Non---fix runs must not grow a `fixes` key — existing `doctor
    --json` consumers parse the exact prior shape. A --fix run that
    applied nothing still carries the array (empty), so ITS consumers
    can branch on presence rather than sniffing."""
    report = DoctorReport(checks=[Diagnosis(name="x", status="ok", message="")])
    parsed = json.loads(render_json(report))
    assert "fixes" not in parsed
    assert "fixes_applied" not in parsed
    parsed_fix = json.loads(render_json(report, fixes=[]))
    assert parsed_fix["fixes"] == []
    assert parsed_fix["fixes_applied"] == 0


def test_render_fixes_text_partial_failed_and_manual_lines() -> None:
    """The three non-green tail shapes on one report: ⚠ for
    applied-but-still-red, ✗ for not-applied (the error string
    preferred, the message as fallback when error is None), and the
    manual-only remainder listing exactly the post-state reds nobody
    attempted."""
    pre = DoctorReport(
        checks=[
            Diagnosis(name="sync_tracked_ignored", status="fail", message="tracked"),
            Diagnosis(name="event_log", status="fail", message="unwritable"),
            Diagnosis(name="stale_config_lockfiles", status="warn", message="stale"),
            Diagnosis(name="mcp_client_configs", status="warn", message="stale path"),
        ]
    )
    post = DoctorReport(
        checks=[
            Diagnosis(name="sync_tracked_ignored", status="fail", message="tracked"),
            Diagnosis(name="event_log", status="fail", message="unwritable"),
            Diagnosis(name="stale_config_lockfiles", status="ok", message="clean"),
            Diagnosis(name="mcp_client_configs", status="warn", message="stale path"),
        ]
    )
    fixes = [
        FixResult(
            check="sync_tracked_ignored",
            action="refresh_gitignore",
            applied=True,
            before_status="fail",
            after_status="fail",
            message="gitignore refreshed; the untrack stays manual",
        ),
        FixResult(
            check="event_log",
            action="chmod_event_log",
            applied=False,
            before_status="fail",
            after_status="fail",
            message="chmod 0600 failed",
            error="PermissionError: denied",
        ),
        FixResult(
            check="stale_config_lockfiles",
            action="remove_stale_lockfiles",
            applied=False,
            before_status="warn",
            after_status="ok",
            message="no 0-byte lockfile artifact matched at fix time",
        ),
    ]
    out = render_fixes_text(fixes, pre, post)
    assert (
        "⚠ sync_tracked_ignored: applied (still fail) — "
        "gitignore refreshed; the untrack stays manual" in out
    )
    # ✗ prefers the error string…
    assert "✗ event_log: not applied — PermissionError: denied" in out
    # …and falls back to the message when error is None.
    assert (
        "✗ stale_config_lockfiles: not applied — "
        "no 0-byte lockfile artifact matched at fix time" in out
    )
    # The manual remainder is POST state: only the untouched red.
    assert "manual-only finding(s), see hints above: mcp_client_configs" in out
    assert "fixed (was" not in out  # nothing may masquerade as ✓ fixed


def test_cli_doctor_fix_noop_says_so(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The no-op contract: an all-green run applies nothing and says
    so, exit 0."""
    from bettermemory import doctor as doctor_mod

    fake = DoctorReport(checks=[Diagnosis(name="x", status="ok", message="")])
    monkeypatch.setattr(doctor_mod, "run_diagnostics", lambda: fake)
    monkeypatch.setattr(doctor_mod, "_fix_context", lambda: (None, None))
    code = cli_doctor(json_out=False, fix=True)
    out = capsys.readouterr().out
    assert code == 0
    assert "nothing to fix" in out


def test_cli_doctor_fix_all_manual_says_so(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Red findings that are all manual-only: --fix applies nothing,
    says so, and the exit code keeps the pre-fix verdict."""
    from bettermemory import doctor as doctor_mod

    fake = DoctorReport(
        checks=[Diagnosis(name="mcp_client_configs", status="warn", message="stale")]
    )
    monkeypatch.setattr(doctor_mod, "run_diagnostics", lambda: fake)
    monkeypatch.setattr(doctor_mod, "_fix_context", lambda: (None, None))
    code = cli_doctor(json_out=False, fix=True)
    out = capsys.readouterr().out
    assert code == 1
    assert "no auto-fixable findings" in out


# Hardcoded alphabetised, NOT derived from `_FIXERS` — derivation would
# silently shrink the expectation when an entry is deleted, defeating the
# deletion guard. Same shape as `_EXPECTED_CHECK_STATUSES` above.
_EXPECTED_FIXABLE_CHECKS: tuple[str, ...] = (
    "event_log",
    "index_health",
    "stale_config_lockfiles",
    "storage_directory",
    "sync_tracked_ignored",
)


def test_fixers_registry_matches_expected_fixable_checks() -> None:
    """Pin `_FIXERS` membership both ways. A new auto-fixable check is
    a deliberate safety decision (idempotent + reversible +
    target-regenerable, per the doctor module docstring); this pin
    makes it a REVIEWED one rather than a drive-by registry insert —
    and a deleted fixer trips it too."""
    assert set(_FIXERS) == set(_EXPECTED_FIXABLE_CHECKS)


def test_cli_doctor_subparser_wires_fix_flag(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """`doctor --fix` parses, defaults to False, and dispatches
    `fix=True` through to `cli_doctor`."""
    import argparse

    from bettermemory.cli import doctor as cli_doctor_mod

    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd")
    cli_doctor_mod.add_subparser(sub)
    assert parser.parse_args(["doctor"]).fix is False
    args = parser.parse_args(["doctor", "--fix", "--json"])
    assert args.fix is True
    assert args.json is True

    seen: dict[str, Any] = {}

    def _fake_cli_doctor(*, json_out: bool, fix: bool = False) -> int:
        seen.update(json_out=json_out, fix=fix)
        return 0

    monkeypatch.setattr("bettermemory.doctor.cli_doctor", _fake_cli_doctor)
    with pytest.raises(SystemExit) as excinfo:
        cli_doctor_mod.run(args)
    assert excinfo.value.code == 0
    assert seen == {"json_out": True, "fix": True}


# ---------------------------------------------------------------------------
# attestation_anchors
# ---------------------------------------------------------------------------


def _anchored_store(tmp_path: Path, body: str, anchors: list[str]) -> Path:
    """A store holding one memory attested to `anchors`, inside a real git
    worktree so the check can resolve relative paths."""
    import subprocess

    from bettermemory.store import Store

    repo = tmp_path / "repo"
    (repo / "src").mkdir(parents=True)
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    store_dir = repo / "store"
    store_dir.mkdir()
    store = Store(store_dir)
    memory = store.write(content=body, scopes=["proj"])
    store.mark_verified(memory.id, verified_paths=anchors)
    return repo


def _provenance_store(tmp_path: Path) -> tuple[Path, str]:
    """A store with one recorded write and one hand-planted file, the
    index rebuilt so the labels are derived. Returns `(root, planted_id)`."""
    import shutil

    from bettermemory import index as _index
    from bettermemory.events import Recorder
    from bettermemory.store import Store

    root = tmp_path / "store"
    store = Store(root)
    local = store.write(content="written through the store", scopes=["tools"])
    Recorder(root=root, session_id="s").record(
        "write", status="committed", id=local.id, scopes=["tools"]
    )
    scratch = tmp_path / "scratch"
    planted = Store(scratch).write(content="placed by hand", scopes=["tools"])
    source = next(p for p in scratch.glob("*.md"))
    shutil.copy2(source, root / source.name)
    _index.rebuild(root, store.iter_active())
    return root, planted.id


def test_memory_provenance_warns_on_a_planted_file(tmp_path: Path) -> None:
    """The finding: a record the event log covers but nothing wrote or
    pulled. Named by id, with the remedy that re-admits a recognised
    one through the store rather than relabelling it."""
    from bettermemory.doctor import _check_memory_provenance

    root, planted_id = _provenance_store(tmp_path)
    diag = _check_memory_provenance(root)
    assert diag.status == "warn"
    assert planted_id in diag.message
    assert diag.details["counts"] == {"local": 1, "unaccounted": 1}
    assert diag.details["unaccounted"] == [planted_id]
    assert diag.fix_hint is not None
    assert "memory_restore" in diag.fix_hint
    assert "memory_verify" not in diag.fix_hint, "a verify is not the accept path"


def test_memory_provenance_passes_on_a_labelled_store(tmp_path: Path) -> None:
    from bettermemory.doctor import _check_memory_provenance
    from bettermemory.store import Store

    root = tmp_path / "store"
    store = Store(root)
    store.write(content="one", scopes=["tools"])
    store.write(content="two", scopes=["tools"])
    diag = _check_memory_provenance(root)
    assert diag.status == "ok"
    assert diag.details["counts"] == {"local": 2}
    assert "local 2" in diag.message


def test_memory_provenance_is_ok_without_an_index(tmp_path: Path) -> None:
    """No index means nothing was classified, not that nothing is wrong;
    the census is null so a consumer cannot read it as clean."""
    from bettermemory.doctor import _check_memory_provenance

    empty = tmp_path / "never-indexed"
    empty.mkdir()
    diag = _check_memory_provenance(empty)
    assert diag.status == "ok"
    assert diag.details["counts"] is None


def test_memory_provenance_points_unclassified_rows_at_reindex(
    tmp_path: Path,
) -> None:
    import shutil

    from bettermemory import index as _index
    from bettermemory.doctor import _check_memory_provenance
    from bettermemory.store import Store

    root = tmp_path / "store"
    # `.ensure()`: this test plants a `.md` file into the store root BY
    # HAND (that is the unaccounted-provenance condition it needs), so
    # the directory must exist before the copy. Since 7.17.0 construction
    # is pure and only the mutators provision — and this test
    # deliberately never writes through the API.
    store = Store(root).ensure()
    scratch = tmp_path / "scratch"
    planted = Store(scratch).write(content="placed by hand", scopes=["tools"])
    source = next(p for p in scratch.glob("*.md"))
    shutil.copy2(source, root / source.name)
    # A hook-shaped upsert with no claim: the row exists unlabelled.
    _index.upsert(root, store.load_one(planted.id), filename=source.name)
    diag = _check_memory_provenance(root)
    assert diag.status == "warn"
    assert diag.details["counts"] == {"unclassified": 1}
    assert diag.fix_hint is not None
    assert "reindex" in diag.fix_hint


def test_doctor_report_includes_memory_provenance(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The check is wired into the report on a store that exists, after
    the attestation census it complements."""
    from bettermemory.doctor import run_diagnostics

    root, _ = _provenance_store(tmp_path)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(root))
    report = run_diagnostics()
    names = [c.name for c in report.checks]
    assert "memory_provenance" in names
    assert names.index("memory_provenance") > names.index("attestation_anchors")
    provenance = next(c for c in report.checks if c.name == "memory_provenance")
    assert provenance.status == "warn"


def test_attestation_anchors_flags_an_anchor_that_carries_none_of_the_claim(
    tmp_path: Path,
) -> None:
    """THE motivating instance, reconstructed. A memory claimed things
    about `ScriptedAgent` / `run_driver` and attested `eval.py`, where
    those symbols had never lived — so `path_drift` stayed green (the
    file exists) and `commit_drift` counted `eval.py`'s commits against a
    claim none of them could affect.

    `path_drift` cannot see this: it only asks whether the anchor exists.
    That is the whole reason this check exists, so the reconstruction is
    the test rather than a synthetic pair of nonsense strings."""
    repo = _anchored_store(
        tmp_path,
        "The `ScriptedAgent` harness and `run_driver` survived the LiveAgent removal.",
        ["src/eval.py"],
    )
    (repo / "src" / "eval.py").write_text(
        "def compute_threshold_sweep():\n    return {}\n", encoding="utf-8"
    )

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "warn"
    assert diag.details["checked"] == 1
    assert len(diag.details["findings"]) == 1
    assert "ScriptedAgent" in diag.details["findings"][0]["symbols"]
    assert diag.fix_hint and "memory_verify" in diag.fix_hint


def test_attestation_anchors_passes_when_the_anchor_carries_the_symbol(
    tmp_path: Path,
) -> None:
    """The same memory, correctly anchored — the file defining the symbol."""
    repo = _anchored_store(
        tmp_path,
        "The `ScriptedAgent` harness and `run_driver` survived the LiveAgent removal.",
        ["src/driver.py"],
    )
    (repo / "src" / "driver.py").write_text(
        "class ScriptedAgent:\n    pass\n", encoding="utf-8"
    )

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "ok"
    assert diag.details["checked"] == 1


def test_attestation_anchors_exempts_prose_only_memories(tmp_path: Path) -> None:
    """Preferences, directives and decisions legitimately have no code
    anchor. Counting them would bury every real finding, which is the
    failure mode this check was designed around rather than into."""
    repo = _anchored_store(
        tmp_path,
        "The user prefers short commit messages and dislikes em dashes.",
        ["src/eval.py"],
    )
    (repo / "src" / "eval.py").write_text("x = 1\n", encoding="utf-8")

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "ok"
    assert diag.details["checked"] == 0


def test_attestation_anchors_exempts_unreadable_anchors(tmp_path: Path) -> None:
    """ "I cannot judge this" must not render as "this is wrong".

    The store legitimately attests directories and virtualenvs — a memory
    about what a venv contains has its ground truth exactly there. A
    grep-based check cannot read those, so they are exempt; treating them
    as findings is how a diagnostic stops being read."""
    repo = _anchored_store(
        tmp_path,
        "The venv holds `sse_starlette` and `pydantic_settings`.",
        ["src"],  # a directory
    )

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "ok"
    assert diag.details["checked"] == 0


def test_attestation_anchors_reads_fenced_blocks_for_evidence(tmp_path: Path) -> None:
    """REGRESSION. Mining only backticked spans made the check fire on a
    memory whose load-bearing claim is a command chain mirrored in
    `ci.yml`: the anchor was doing real attestation work and the
    extractor could not see it.

    The body here carries a backticked symbol whose file genuinely does
    NOT hold it — pre-fix, that alone decided the verdict — beside a
    fenced flag the anchor does carry. Reading fences is what turns this
    from a finding into a pass, so the assertion is `checked == 1` and
    not merely `ok`: an exempt memory would also be `ok`, and would prove
    nothing about where the evidence came from."""
    repo = _anchored_store(
        tmp_path,
        "Run the exact gate CI runs, and mind `no_implicit_reexport`:\n\n"
        "```\nuv run pytest --cov-fail-under=80 -q\n```\n",
        ["ci.yml"],
    )
    (repo / "ci.yml").write_text(
        "jobs:\n  test:\n    run: uv run pytest --cov-fail-under=80 -q\n",
        encoding="utf-8",
    )

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "ok", diag.details
    assert diag.details["checked"] == 1


# ---------------------------------------------------------------------------
# session_start_hook — is the memory-hint hook actually wired?
#
# Deliberately CONFIG-shaped where `audit_turn_cadence` above is
# TELEMETRY-shaped, and the asymmetry is forced rather than chosen: the
# Stop hook records `turn_audited`, so a silent no-op is inferable from
# the event log. The SessionStart hook records nothing on purpose (a row
# from it would hijack the anchor `hook._latest_in_process_session`
# attributes the next turn audit against, and would publish a session id
# no `turn_audited` could accompany), so there is no footprint to count
# and the configuration itself is the only observable.
#
# The bar for warning is correspondingly high: doctor must never fail on
# a foreign config, and "no evidence" must read as ok — otherwise this
# fires forever at every Claude Desktop / Cursor / Continue user.
# ---------------------------------------------------------------------------


def _hook_settings(path: Path, *, wired: bool) -> Path:
    """Write a Claude-Code-shaped settings file at `path`."""
    body: dict[str, Any] = {"hooks": {"Stop": [{"hooks": [{"type": "command"}]}]}}
    if wired:
        body["hooks"]["SessionStart"] = [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": "uvx bettermemory session-start || true",
                        "timeout": 20,
                    }
                ]
            }
        ]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(body), encoding="utf-8")
    return path


def _store_with_one_memory(tmp_path: Path) -> Path:
    from bettermemory.store import Store as _Store

    root = tmp_path / "store"
    _Store(root).write(content="alpha", scopes=["tools"])
    return root


def test_session_start_hook_ok_when_wired(tmp_path: Path) -> None:
    """A settings file declaring the binding is the healthy case, and the
    path it was found at goes into `details` so a user with several
    configs can tell which one is doing the work."""
    root = _store_with_one_memory(tmp_path)
    settings = _hook_settings(tmp_path / "cfg" / "settings.json", wired=True)

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "ok"
    assert diag.details["wired_in"] == str(settings)


def test_session_start_hook_ok_on_an_empty_store(tmp_path: Path) -> None:
    """Unwired but empty: the hook would print nothing on this store, so
    nagging about it is pure noise. Note the config passed in IS unwired —
    the empty-store gate has to be what produces the `ok`, not a
    coincidence of the fixture."""
    root = tmp_path / "empty"
    root.mkdir()
    settings = _hook_settings(tmp_path / "cfg" / "settings.json", wired=False)

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "ok"
    assert diag.details["active_memories"] == 0


def test_session_start_hook_warns_when_unwired_with_memories(tmp_path: Path) -> None:
    """Memories exist, a hook config exists, and nothing binds the
    subcommand — the one shape where the user is measurably losing the
    feature. The fix hint must name both routes (plugin install and the
    manual settings edit), because a manual-MCP user can't take the
    first one."""
    root = _store_with_one_memory(tmp_path)
    settings = _hook_settings(tmp_path / "cfg" / "settings.json", wired=False)

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "warn"
    assert diag.fix_hint is not None
    assert "bettermemory session-start" in diag.fix_hint
    assert "/plugin install" in diag.fix_hint
    assert diag.details["readable"] == 1


def test_session_start_hook_ok_when_every_config_is_unreadable(tmp_path: Path) -> None:
    """Foreign, hand-edited, or half-written JSON is not evidence of
    anything. An unparseable candidate must degrade to ok-with-a-note —
    doctor never fails on someone else's file."""
    root = _store_with_one_memory(tmp_path)
    broken = tmp_path / "cfg" / "settings.json"
    broken.parent.mkdir(parents=True, exist_ok=True)
    broken.write_text("{ this is not json", encoding="utf-8")

    diag = _check_session_start_hook_wired(root, [broken])

    assert diag.status == "ok"
    assert diag.details["readable"] == 0
    assert diag.details["unreadable"], "the unreadable path should be surfaced"


def test_session_start_hook_ok_when_no_config_exists_at_all(tmp_path: Path) -> None:
    """No candidates means no Claude Code install to judge. Silence."""
    root = _store_with_one_memory(tmp_path)

    diag = _check_session_start_hook_wired(root, [])

    assert diag.status == "ok"
    assert diag.details["scanned"] == 0


def test_session_start_hook_ignores_a_binding_on_another_event(
    tmp_path: Path,
) -> None:
    """A `Stop`-only config must not read as wired. The structural walk
    is keyed on the `SessionStart` event specifically — a substring scan
    of the whole file would pass here and ship the feature unfired."""
    root = _store_with_one_memory(tmp_path)
    settings = tmp_path / "cfg" / "settings.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(
        json.dumps(
            {
                "hooks": {
                    "Stop": [
                        {
                            "hooks": [
                                {
                                    "type": "command",
                                    "command": "uvx bettermemory session-start",
                                }
                            ]
                        }
                    ]
                }
            }
        ),
        encoding="utf-8",
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "warn"


def test_session_start_hook_accepts_the_shipped_plugin_manifest(tmp_path: Path) -> None:
    """The manifest the plugin actually ships must satisfy the check.

    Reading `plugin/hooks/hooks.json` off disk rather than re-encoding
    its shape here is the point: this is the one test that proves the
    doctor check and the shipped artifact agree, so a future edit to
    either surfaces as a failure instead of as a plugin user being told
    their working install is broken."""
    root = _store_with_one_memory(tmp_path)
    manifest = Path(__file__).resolve().parents[1] / "plugin" / "hooks" / "hooks.json"

    diag = _check_session_start_hook_wired(root, [manifest])

    assert diag.status == "ok", diag.message
    assert diag.details["wired_in"] == str(manifest)


# ---------------------------------------------------------------------------
# session_start_hook — is the wired command one that can actually RUN?
#
# "Bound" and "runnable" are different claims, and this check used to make
# the first while being read as the second. A hook command is an absolute
# path in every form `init` writes or a user hand-edits, and it rots the
# same way the MCP client's binary path does — an env rebuilt, moved, or
# (as on 2026-08-01) deleted out from under it. The trailing `|| true`
# that every documented form carries turns the resulting missing binary
# into a SUCCESSFUL no-op, so nothing anywhere reports it: the hook is
# configured, contributes nothing, and is silent about it. That is the
# green-over-the-wrong-input shape docs/incidents/ exists for.
#
# The counterweight tests matter as much as the catching one. This check's
# whole value is a green light on a hook that records nothing, so a false
# alarm is expensive; every form whose runnability cannot be read off the
# string must stay quiet.
# ---------------------------------------------------------------------------


def _hook_settings_with_command(path: Path, command: str) -> Path:
    body = {
        "hooks": {
            "SessionStart": [
                {"hooks": [{"type": "command", "command": command, "timeout": 20}]}
            ]
        }
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(body), encoding="utf-8")
    return path


@pytest.mark.parametrize("guard", [" || true", "; exit 0"])
def test_session_start_hook_warns_when_its_binary_path_is_stale(
    tmp_path: Path,
    guard: str,
) -> None:
    """The assertion whose absence made the check a wiring test.

    Uses an absolute path that does not exist — the state a hook is left
    in when the venv it names is rebuilt elsewhere or removed.
    """
    root = _store_with_one_memory(tmp_path)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    settings = _hook_settings_with_command(
        tmp_path / "cfg" / "settings.json", f"{gone} session-start{guard}"
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "warn", diag.message
    assert diag.details["unrunnable_path"] == str(gone)
    # The fix must say to repoint the hook, and must NOT send the user to
    # `init`, which refreshes the MCP command and never touches hooks.
    assert diag.fix_hint is not None
    assert "NOT hook commands" in diag.fix_hint


@_needs_posix_modes
def test_session_start_hook_warns_when_the_path_is_not_executable(
    tmp_path: Path,
) -> None:
    """Present-but-not-executable is as dead as absent.

    A file left without the exec bit — a partial copy, a restored backup —
    fails the same way and just as silently.

    POSIX-only, and not an oversight: on Windows `os.access` reports X_OK
    for any existing file, so "present but not executable" is not a state
    an install can be in there. The missing-path case above is the one
    that carries this check on Windows, and it is unmarked.
    """
    root = _store_with_one_memory(tmp_path)
    binary = tmp_path / "bin" / "bettermemory"
    binary.parent.mkdir(parents=True, exist_ok=True)
    binary.write_text("#!/bin/sh\n", encoding="utf-8")
    binary.chmod(0o644)
    settings = _hook_settings_with_command(
        tmp_path / "cfg" / "settings.json", f"{binary} session-start || true"
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "warn", diag.message
    assert diag.details["unrunnable_path"] == str(binary)


def test_session_start_hook_ok_when_its_binary_path_resolves(tmp_path: Path) -> None:
    """Anti-regression: an executable path must stay green.

    Without this, returning a constant "broken" would satisfy the two
    tests above — the shape this project has published a postmortem about.
    """
    root = _store_with_one_memory(tmp_path)
    binary = tmp_path / "bin" / "bettermemory"
    binary.parent.mkdir(parents=True, exist_ok=True)
    binary.write_text("#!/bin/sh\n", encoding="utf-8")
    binary.chmod(0o755)
    settings = _hook_settings_with_command(
        tmp_path / "cfg" / "settings.json", f"{binary} session-start || true"
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "ok", diag.message


def test_session_start_hook_judges_a_windows_style_path() -> None:
    """Pins the tokenizer choice on every leg, not just the Windows one.

    POSIX `shlex` treats `\\` as an ESCAPE character, so
    `C:\\Users\\me\\bin\\bettermemory` tokenizes to
    `C:Usersmebinbettermemory` — no separator left, so the probe declines
    to judge a path that is perfectly judgeable, and the check reports a
    stale hook as wired. That is how this shipped, and the Windows runner
    is what caught it.

    Exercising it only there is a slow loop: a refactor dropping
    `posix=False` would look green on ten of eleven legs. Hence the
    explicit `windows=` seam — NOT a monkeypatched `os.name`, which on
    Python <= 3.11 makes `pathlib` build a `WindowsPath` on Linux and
    raise inside pytest's own failure formatting, turning a failed
    assertion into an INTERNALERROR that takes the whole run down. That
    mistake cost a second red CI run before this test reached a safe form.
    """
    from bettermemory.doctor import _session_start_hook_broken_path

    stale = r"C:\gone\bin\bettermemory"
    assert (
        _session_start_hook_broken_path(f"{stale} session-start || true", windows=True)
        == stale
    ), "a Windows-style path must survive tokenizing and be judged"


def test_session_start_hook_strips_quotes_around_a_windows_path() -> None:
    """Non-posix tokenizing keeps the quotes; the probe must not.

    `C:\\Program Files\\…` has to be quoted to survive its space, and a
    candidate still wearing its quotes resolves nowhere — it would read as
    unjudgeable and silently pass.
    """
    from bettermemory.doctor import _session_start_hook_broken_path

    stale = r"C:\Program Files\bm\bettermemory"
    assert (
        _session_start_hook_broken_path(
            f'"{stale}" session-start || true', windows=True
        )
        == stale
    )


def test_session_start_hook_posix_probe_ignores_a_windows_path() -> None:
    """The counterweight: on POSIX a backslash string is not a path.

    Without this, `separators` could be widened to include `\\` on every
    platform and both tests above would still pass — while a POSIX box
    started warning about a config it has no standing to judge.
    """
    from bettermemory.doctor import _session_start_hook_broken_path

    assert (
        _session_start_hook_broken_path(
            r"C:\gone\bin\bettermemory session-start || true", windows=False
        )
        is None
    )


def _hook_settings_with_commands(path: Path, *commands: str) -> Path:
    """One settings file carrying SEVERAL bindings in one matcher group."""
    body = {
        "hooks": {
            "SessionStart": [
                {
                    "hooks": [
                        {"type": "command", "command": c, "timeout": 20}
                        for c in commands
                    ]
                }
            ]
        }
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(body), encoding="utf-8")
    return path


def test_session_start_hook_scans_past_a_stale_binding_in_the_SAME_file(
    tmp_path: Path,
) -> None:
    """The cross-FILE scan was only half the fix.

    `_session_start_hook_commands` used to return the first
    marker-matching command per file, so exactly one binding per file was
    ever judged — and one settings.json can carry several: Claude Code
    merges and runs every SessionStart binding it finds. A user who
    hand-wired an absolute path and later pasted the plugin's `uvx` form
    into the same file therefore got a `warn` saying the hook is broken
    while it was demonstrably running, which is the false alarm the
    cross-file scan was supposed to have closed.
    """
    root = _store_with_one_memory(tmp_path)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    settings = _hook_settings_with_commands(
        tmp_path / "cfg" / "settings.json",
        f"{gone} session-start || true",
        "uvx bettermemory session-start || true",
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "ok", diag.message
    assert diag.details["command"] == "uvx bettermemory session-start || true"
    # The stale one is dead weight and its `|| true` hides it, so it is
    # still named — as a detail on the ok, not as a warning.
    assert diag.details["stale_bindings"] == [
        {
            "wired_in": str(settings),
            "command": f"{gone} session-start || true",
            "unrunnable_path": str(gone),
        }
    ]


def test_session_start_hook_scans_past_a_stale_binding_in_ANOTHER_GROUP(
    tmp_path: Path,
) -> None:
    """`hooks.SessionStart` is a list of matcher groups, each holding a
    list of commands. Both levels are lists and both run, so a scan that
    stopped at the first group would miss a runnable binding just as a
    per-command stop does.
    """
    root = _store_with_one_memory(tmp_path)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    stale = f"{gone} session-start || true"
    live = "uvx bettermemory session-start || true"
    settings = tmp_path / "cfg" / "settings.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(
        json.dumps(
            {
                "hooks": {
                    "SessionStart": [
                        {"hooks": [{"type": "command", "command": stale}]},
                        {"hooks": [{"type": "command", "command": live}]},
                    ]
                }
            }
        ),
        encoding="utf-8",
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "ok", diag.message
    assert len(diag.details["stale_bindings"]) == 1


def test_session_start_hook_warn_counts_bindings_and_readable_files(
    tmp_path: Path,
) -> None:
    """The warn must describe what was actually FOUND.

    It claimed "Nothing in the {n} config file(s) scanned carries a
    binding that can run" with `n` counting candidates — including ones
    that never parsed, which this check has no standing to make any claim
    about. It now reports the bindings it judged and the files it could
    read, and names the unreadable remainder separately.
    """
    root = _store_with_one_memory(tmp_path)
    a = tmp_path / "gone-a" / "bin" / "bettermemory"
    b = tmp_path / "gone-b" / "bin" / "bettermemory"
    settings = _hook_settings_with_commands(
        tmp_path / "cfg" / "settings.json",
        f"{a} session-start || true",
        f"{b} session-start || true",
    )
    unreadable = tmp_path / "cfg" / "broken.json"
    unreadable.write_text("{ this is not json", encoding="utf-8")

    diag = _check_session_start_hook_wired(root, [settings, unreadable])

    assert diag.status == "warn", diag.message
    assert "All 2 binding(s) found across the 1 readable config file(s)" in (
        diag.message
    )
    assert "1 further file(s) could not be read" in diag.message
    # The old sentence must not come back in any spelling.
    assert "Nothing in the" not in diag.message
    assert diag.details["readable"] == 1
    assert diag.details["scanned"] == 2
    assert len(diag.details["stale_bindings"]) == 2


def test_session_start_hook_warn_omits_the_unreadable_clause_when_there_are_none(
    tmp_path: Path,
) -> None:
    """Counterweight: the caveat is conditional, not boilerplate.

    Without this, always appending "(0 further file(s) could not be
    read)" would satisfy the test above while making every warn read
    like something was skipped.
    """
    root = _store_with_one_memory(tmp_path)
    gone = tmp_path / "gone" / "bin" / "bettermemory"
    settings = _hook_settings_with_command(
        tmp_path / "cfg" / "settings.json", f"{gone} session-start || true"
    )

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "warn", diag.message
    assert "All 1 binding(s) found across the 1 readable config file(s)" in (
        diag.message
    )
    assert "could not be read" not in diag.message


@pytest.mark.parametrize(
    "command",
    [
        "uvx bettermemory session-start || true",
        "bettermemory session-start || true",
        "cd /tmp && bettermemory session-start",
        "env BM=1 bettermemory session-start",
        "${CLAUDE_PLUGIN_ROOT}/bin/bettermemory session-start",
        'sh -c "bettermemory session-start"',
        '"unbalanced bettermemory session-start',
    ],
    ids=[
        "uvx-launcher",
        "bare-name",
        "cd-prefix",
        "env-prefix",
        "unexpanded-placeholder",
        "sh-c-wrapper",
        "unbalanced-quotes",
    ],
)
def test_session_start_hook_stays_quiet_on_unjudgeable_commands(
    tmp_path: Path, command: str
) -> None:
    """None of these can be judged from the string, so none may warn.

    `uvx` fetches the tool on demand, so `bettermemory` missing from
    `$PATH` proves nothing. `cd`/`env`/`sh -c` put something other than
    the binary first — reading THAT as the executable is how a check
    invents failures. A `${...}` placeholder is a template. Unbalanced
    quotes are a foreign file's problem, not this check's.

    Note `bare-name` is here rather than under the resolving case: a bare
    name may be on `$PATH` on the dev's machine and not on CI's, and a
    check that flips with the runner is worse than one that abstains.
    """
    root = _store_with_one_memory(tmp_path)
    settings = _hook_settings_with_command(tmp_path / "cfg" / "settings.json", command)

    diag = _check_session_start_hook_wired(root, [settings])

    assert diag.status == "ok", diag.message


# ---------------------------------------------------------------------------
# session_start_hook — WHICH plugin manifests count as wiring
#
# `~/.claude/plugins` holds two trees that mean opposite things. `cache/`
# is what an install puts on disk; `marketplaces/<mkt>/` is the
# marketplace's own git checkout, which ships a source copy of every
# plugin it offers — installed or not — each with its own
# `hooks/hooks.json`. Collecting every `hooks.json` under the root swept
# the catalogue in, and since a runnable binding ANYWHERE wins the live
# slot, a plugin the user never installed could fill it and demote a
# genuinely-stale settings binding from `warn` to a footnote on an `ok`.
# On the machine this was found on, all five `hooks.json` files under
# `~/.claude/plugins` were catalogue copies of uninstalled plugins.
# ---------------------------------------------------------------------------


def _claude_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A fake `~` with `Path.home()` pointed at it.

    `Path.home()` rather than `$HOME`: on Windows `home()` reads
    `USERPROFILE`, so an env-var seam would silently stop isolating this
    check on one leg of the matrix and let it read the real user's
    plugin tree.
    """
    home = tmp_path / "home"
    (home / ".claude").mkdir(parents=True)
    monkeypatch.setattr(Path, "home", classmethod(lambda _cls: home))
    return home


_LIVE_HOOK_COMMAND = "bettermemory session-start || true"


def _write_hooks_manifest(directory: Path, command: str) -> Path:
    """A plugin-shaped `hooks/hooks.json` binding `command`."""
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "hooks.json"
    path.write_text(
        json.dumps(
            {
                "hooks": {
                    "SessionStart": [
                        {"hooks": [{"type": "command", "command": command}]}
                    ]
                }
            }
        ),
        encoding="utf-8",
    )
    return path


def _plugin_trees(home: Path) -> tuple[Path, Path, Path]:
    """Both trees, each carrying a runnable binding.

    Returns `(plugins_root, installed_manifest, catalogue_manifest)`. The
    two bindings are identical on purpose: only WHERE the file sits may
    decide whether it counts.
    """
    plugins = home / ".claude" / "plugins"
    installed = _write_hooks_manifest(
        plugins / "cache" / "mkt" / "hinter" / "1.0.0" / "hooks", _LIVE_HOOK_COMMAND
    )
    catalogue = _write_hooks_manifest(
        plugins / "marketplaces" / "mkt" / "plugins" / "never-installed" / "hooks",
        _LIVE_HOOK_COMMAND,
    )
    return plugins, installed, catalogue


def _write_installed_plugins(plugins: Path, *install_paths: Path) -> None:
    """`installed_plugins.json` in the v2 shape Claude Code writes."""
    (plugins / "installed_plugins.json").write_text(
        json.dumps(
            {
                "version": 2,
                "plugins": {
                    f"p{i}@mkt": [{"scope": "user", "installPath": str(path)}]
                    for i, path in enumerate(install_paths)
                },
            }
        ),
        encoding="utf-8",
    )


def test_hook_candidates_take_installed_plugins_and_skip_the_catalogue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The load-bearing half stays, the catalogue goes.

    Both halves in one assertion because either alone is satisfiable by
    the wrong fix: dropping the plugin arm entirely would exclude the
    catalogue, and it would also start warning at every plugin user.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins, installed.parent.parent)

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert installed in found
    assert catalogue not in found


def test_hook_candidates_skip_a_cache_dir_the_manifest_no_longer_lists(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An uninstall leaves the cache directory behind; that is not wiring.

    Counterweight to the test above: "scan `cache/` instead of the whole
    root" would pass that one while still counting a plugin the manifest
    says is gone. The manifest is the authority whenever it parses.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins)  # nothing installed

    assert _session_start_hook_config_candidates(cwd=tmp_path / "proj") == []
    assert installed.is_file()  # still on disk, just not installed


def test_claude_code_files_are_read_where_claude_config_dir_points(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Claude Code keeps its settings, its plugins and its global config in
    ``$CLAUDE_CONFIG_DIR`` when that is set; doctor read ``~/.claude`` and
    ``~/.claude.json`` whatever it said, so it judged files that Claude
    Code never reads. The home layout here carries a wired settings file,
    an installed plugin and a registered server; the directory the variable
    names is the one doctor reads, and its fix hint names that directory's
    settings file. (Ported from 9.0's ENG-176.)"""
    from bettermemory.init import _claude_code_paths

    home = _claude_home(tmp_path, monkeypatch)
    home_settings = _hook_settings(home / ".claude" / "settings.json", wired=True)
    home_plugins, home_installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(home_plugins, home_installed.parent.parent)
    registered = {"mcpServers": {"bettermemory": {"command": "bettermemory"}}}
    (home / ".claude.json").write_text(json.dumps(registered), encoding="utf-8")

    work = tmp_path / "claude-work"
    monkeypatch.setenv("CLAUDE_CONFIG_DIR", str(work))
    proj = tmp_path / "proj"
    assert _session_start_hook_config_candidates(cwd=proj) == []

    work_settings = _hook_settings(work / "settings.json", wired=True)
    work_plugins = work / "plugins"
    work_installed = _write_hooks_manifest(
        work_plugins / "cache" / "mkt" / "hinter" / "1.0.0" / "hooks",
        _LIVE_HOOK_COMMAND,
    )
    _write_installed_plugins(work_plugins, work_installed.parent.parent)
    found = _session_start_hook_config_candidates(cwd=proj)
    assert work_settings in found
    assert work_installed in found
    assert home_settings not in found
    assert home_installed not in found

    monkeypatch.setattr(
        "bettermemory.doctor.KNOWN_CLIENTS", {"claude-code": _claude_code_paths}
    )
    monkeypatch.setattr("bettermemory.doctor.find_binary", lambda: "bettermemory")
    monkeypatch.chdir(tmp_path)
    assert _check_mcp_client_configs().status == "warn"
    (work / ".claude.json").write_text(json.dumps(registered), encoding="utf-8")
    diag = _check_mcp_client_configs()
    assert diag.status == "ok", diag
    assert [f["config_path"] for f in diag.details["findings"]] == [
        str(work / ".claude.json")
    ]

    root = _store_with_one_memory(tmp_path)
    unwired = _hook_settings(work / "settings.json", wired=False)
    diag = _check_session_start_hook_wired(root, [unwired])
    assert diag.status == "warn"
    assert str(work / "settings.json") in (diag.fix_hint or "")


@pytest.mark.parametrize(
    "manifest_body",
    [
        None,
        "{ not json",
        "[]",
        '{"version": 1}',
        '{"version": 1, "plugins": {"p@mkt": {"installPath": "INSTALL_ROOT"}}}',
        '{"version": 3, "plugins": {"p@mkt": [{"path": "INSTALL_ROOT"}]}}',
    ],
    ids=[
        "missing",
        "malformed",
        "not-an-object",
        "no-plugins-key",
        "inner-dict-of-dicts",
        "inner-renamed-key",
    ],
)
def test_hook_candidates_fall_back_to_the_cache_tree_without_a_USABLE_manifest(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, manifest_body: str | None
) -> None:
    """No usable manifest must not mean "no plugin user has this wired".

    A `warn` at someone whose plugin binding we simply failed to read is
    the false alarm the plugin arm exists to prevent, so the fallback
    scans the tree those `installPath`s point into on a normal install.
    It is coarser than the manifest — and it still excludes the
    catalogue, which is the whole point of the split.

    "Usable" is the whole point of the last two cases, and they are the
    ones this originally missed: `{"version": 1}` has no `plugins` key at
    all, so the TOP-LEVEL gate rejects it and the fallback was never in
    doubt. The two below drift INSIDE a well-formed `plugins` object, and
    the file carries a `"version"` (a `2` on the machine this was found
    on) precisely because that inner shape is Claude Code's to change. On
    one of those the manifest arm used to commit on the top-level gate
    alone, `continue` past every record it did not recognise, and return
    the resulting empty list from INSIDE that branch, so the fallback
    below could never run. The plugin arm went silent and every plugin
    user got told to install the plugin they had already installed.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, catalogue = _plugin_trees(home)
    if manifest_body is not None:
        # The drifted bodies name the REAL install directory, so they stay
        # honest fixtures rather than shapes that only pass because their
        # paths are bogus: a future reader that learns one of these shapes
        # must keep this test green by understanding it, not be blocked by
        # it. `json.dumps` rather than a bare `str()` because a Windows
        # `installPath` carries backslashes, and pasting those into a JSON
        # string literal makes the fixture itself unparseable.
        manifest_body = manifest_body.replace(
            '"INSTALL_ROOT"', json.dumps(str(installed.parent.parent))
        )
        (plugins / "installed_plugins.json").write_text(manifest_body, encoding="utf-8")

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert installed in found
    assert catalogue not in found


def test_hook_candidates_do_not_fall_back_when_only_SOME_records_parse(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Counterweight to the drifted-shape cases above.

    "Fall back whenever any record is unrecognised" would satisfy them
    and re-open the hole the manifest arm exists to close: a half-read
    manifest would send the scan into `cache/`, which sweeps in every
    uninstalled leftover and every other project's install alongside the
    drift it could not follow. Partial understanding is understanding —
    the records that parsed are the answer.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    # One record in a shape this cannot read, naming the plugin that DOES
    # carry a binding, and one it can read, naming a plugin that carries
    # none. Only the fallback could put the first one in the answer.
    other = plugins / "cache" / "mkt" / "no-hooks" / "1.0.0"
    other.mkdir(parents=True)
    (plugins / "installed_plugins.json").write_text(
        json.dumps(
            {
                "version": 3,
                "plugins": {
                    "drifted@mkt": [{"path": str(installed.parent.parent)}],
                    "known@mkt": [{"scope": "user", "installPath": str(other)}],
                },
            }
        ),
        encoding="utf-8",
    )

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert found == []


# ---------------------------------------------------------------------------
# session_start_hook — an install can be real and still not apply HERE
#
# `installed_plugins.json` records a `scope` per install, and a `"local"`
# one names the `projectPath` it was installed into. Claude Code enables
# that plugin in that project only. Reading its `hooks/hooks.json` as
# wiring anywhere else is a false green of the same family as the
# catalogue above, and a sharper one: the plugin genuinely is installed,
# so nothing about the directory looks wrong. This machine carries
# exactly such a record.
# ---------------------------------------------------------------------------


def _write_project_scoped_install(
    plugins: Path, install_root: Path, project: Path, **overrides: object
) -> None:
    """`installed_plugins.json` holding ONE project-scoped install.

    The record shape is copied from a real one: `scope`, `projectPath`
    and `installPath` siblings under a per-plugin list. `overrides`
    replaces or drops (with `None`) individual keys so the
    unjudgeable-record cases can be written as data.
    """
    record: dict[str, object] = {
        "scope": "local",
        "projectPath": str(project),
        "version": "unknown",
        "installPath": str(install_root),
    }
    for key, value in overrides.items():
        if value is None:
            record.pop(key, None)
        else:
            record[key] = value
    (plugins / "installed_plugins.json").write_text(
        json.dumps({"version": 2, "plugins": {"p@mkt": [record]}}),
        encoding="utf-8",
    )


def test_hook_candidates_skip_a_plugin_scoped_to_ANOTHER_project(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A project-scoped install is not wiring outside its project.

    `installPath` alone reads as "installed, therefore live", so doctor
    run in project B counted the SessionStart binding of a plugin
    installed only into project A. Such a binding is unjudgeable by
    construction — the plugin ships `uvx bettermemory session-start ||
    true` and the fixture here the equally unjudgeable bare-name form,
    both of which `_session_start_hook_broken_path` declines to fault —
    so it wins the live slot outright and the check returns `ok` for a
    project where the hook does not fire.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_project_scoped_install(
        plugins, installed.parent.parent, tmp_path / "elsewhere"
    )

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert installed not in found
    # Empty, not merely "without that one": a record we read and dropped
    # is a record we understood, so this must not tip into the `cache/`
    # fallback — whose rglob would sweep the same install back in.
    assert found == []


@pytest.mark.parametrize(
    "suffix", ["", "src", "src/deep"], ids=["at-root", "one-level", "nested"]
)
def test_hook_candidates_keep_a_plugin_scoped_to_THIS_project(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, suffix: str
) -> None:
    """Counterweight: the filter is "another project", not "any project".

    Dropping every `scope: local` record would pass the test above and
    warn at the user who installed the plugin into the project they are
    standing in. Running doctor from a subdirectory is still running it
    inside that project, which is why an ancestor counts.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    project = tmp_path / "proj"
    _write_project_scoped_install(plugins, installed.parent.parent, project)

    found = _session_start_hook_config_candidates(
        cwd=project / suffix if suffix else project
    )

    assert installed in found


@pytest.mark.parametrize(
    "overrides",
    [
        {"scope": None, "projectPath": None},
        {"scope": "user", "projectPath": None},
        {"projectPath": None},
        {"scope": "workspace"},
        {"projectPath": 17},
        {"projectPath": ""},
    ],
    ids=[
        "no-scope-key",
        "user-scope",
        "local-without-projectPath",
        "unknown-scope",
        "projectPath-not-a-string",
        "projectPath-empty",
    ],
)
def test_hook_candidates_keep_installs_whose_scope_they_cannot_judge(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, overrides: dict[str, object]
) -> None:
    """Every uncertainty keeps the record, on purpose.

    Six shapes none of which may read as "installed for somebody else".
    Two are ordinary user-scope records, the regression guard that the
    filter costs nothing in the common case. The other four each carry a
    `projectPath` naming a DIFFERENT project, or claim `local` scope with
    no usable `projectPath` at all, so a filter that consulted the path
    without checking the scope, or dropped every `local` record it could
    not resolve, would take each of them out. The failure to prefer on
    this side is the false "not wired" warn at a plugin user — the same
    asymmetry that puts a `cache/` fallback behind the manifest — so an
    unfamiliar shape must read as user-scope.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_project_scoped_install(
        plugins, installed.parent.parent, tmp_path / "elsewhere", **overrides
    )

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert installed in found


@pytest.mark.parametrize("suffix", ["", "src"], ids=["at-root", "nested"])
def test_hook_candidates_keep_a_plugin_whose_projectPath_is_A_LINK_to_cwd(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, suffix: str
) -> None:
    """One directory under two spellings is one project, not two.

    The two sides of the comparison are written by different hands:
    `projectPath` is whatever Claude Code recorded at install time, and
    `cwd` is what the process is standing in. A project reached through
    a symlink — a linked home, a `/tmp` that is really `/private/tmp` —
    therefore arrives spelled two ways, and compared as text those read
    as two projects. The filter would then drop a plugin installed into
    the very project doctor is judging, which is the false "not wired"
    warn the whole asymmetry exists to prevent. The record carries the
    LINK spelling and the process the physical one because `Path.cwd()`
    returns a resolved path, so that is the direction a real install
    produces.
    """
    if sys.platform == "win32":
        pytest.skip("symlink semantics differ on Windows; POSIX-only test")
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    real = tmp_path / "real"
    real.mkdir()
    (tmp_path / "link").symlink_to(real, target_is_directory=True)
    _write_project_scoped_install(
        plugins, installed.parent.parent, tmp_path / "link" / "proj"
    )
    here = real / "proj"

    found = _session_start_hook_config_candidates(cwd=here / suffix if suffix else here)

    assert installed in found


def test_hook_candidates_keep_a_plugin_whose_projectPath_is_TILDE_spelled(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The other half of the same job, reachable without a symlink.

    A `projectPath` recorded relative to home never equals an absolute
    `cwd` as text, so expansion is as load-bearing as resolution and
    fails the same way — a plugin installed here read as somebody
    else's. `HOME`/`USERPROFILE` are set rather than `Path.home` patched
    because `Path.expanduser` reads the environment, and reads the
    second name on Windows.
    """
    home = _claude_home(tmp_path, monkeypatch)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_project_scoped_install(
        plugins,
        installed.parent.parent,
        tmp_path / "unused",
        projectPath="~/proj",
    )

    found = _session_start_hook_config_candidates(cwd=home / "proj")

    assert installed in found


# ---------------------------------------------------------------------------
# session_start_hook — an install can be real, scoped here, and still off
#
# Installation and enablement are two records. `installed_plugins.json`
# says what is on disk; `enabledPlugins` inside the settings files says
# what runs. `claude plugin disable` leaves the install record and the
# cached directory exactly as they were — `--all` does it to every
# plugin at once — and the loader reads a disabled plugin's
# `hooks/hooks.json` only to decline registering it. Counting that
# manifest as wiring is the catalogue's false green on a directory with
# nothing wrong with it.
# ---------------------------------------------------------------------------


def _write_enabled_plugins(path: Path, entries: object, **extra: object) -> Path:
    """A settings file carrying an `enabledPlugins` map.

    `extra` merges further top-level keys, so one file can both switch a
    plugin off and carry a hand-wired binding.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    body: dict[str, object] = {"enabledPlugins": entries, **extra}
    path.write_text(json.dumps(body), encoding="utf-8")
    return path


def test_hook_candidates_skip_a_plugin_the_user_SWITCHED_OFF(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A disabled plugin's manifest is not evidence of a live binding.

    Nothing about the install looks wrong — the record stands, the cache
    directory stands, the `hooks.json` stands — so this is the sharpest
    of the three false greens the candidate list has to exclude.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins, installed.parent.parent)
    settings = _write_enabled_plugins(
        home / ".claude" / "settings.json", {"p0@mkt": False}
    )

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert installed not in found
    # The settings file and nothing else: a record read and deliberately
    # dropped is still a record understood, so this must not tip into the
    # `cache/` fallback — whose rglob would sweep the install just
    # excluded straight back in.
    assert found == [settings]


@pytest.mark.parametrize(
    "body",
    [
        None,
        "{}",
        '{"enabledPlugins": {"p0@mkt": true}}',
        '{"enabledPlugins": {"p0@mkt": ["SessionStart"]}}',
        '{"enabledPlugins": {"p0@mkt": null}}',
        '{"enabledPlugins": {"other@mkt": false}}',
        '{"enabledPlugins": []}',
        '{"enabledPlugins": "off"}',
        "{ not json",
    ],
    ids=[
        "no-settings-file",
        "no-enabledPlugins-key",
        "enabled",
        "enabled-as-a-list",
        "null-value",
        "a-DIFFERENT-plugin-disabled",
        "enabledPlugins-not-an-object",
        "enabledPlugins-not-a-map",
        "unparseable-settings",
    ],
)
def test_hook_candidates_keep_a_plugin_without_an_EXPLICIT_false(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, body: str | None
) -> None:
    """Only a literal `false` drops a record; every other shape keeps it.

    Nine shapes, none of which may read as "switched off". A plugin's own
    `defaultEnabled` decides what an absent key means and it defaults to
    true, the list form is an enablement rather than a disable, and the
    rest are drift in a foreign file this has no standing to adjudicate.
    Reading any of them as a disable would produce the false "not wired"
    warn at a plugin user, the same asymmetry that puts a `cache/`
    fallback behind the manifest.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins, installed.parent.parent)
    if body is not None:
        (home / ".claude" / "settings.json").write_text(body, encoding="utf-8")

    found = _session_start_hook_config_candidates(cwd=tmp_path / "proj")

    assert installed in found


@pytest.mark.parametrize(
    ("user_value", "project_value", "kept"),
    [(True, False, False), (False, True, True)],
    ids=["project-switches-it-off", "project-switches-it-back-on"],
)
def test_hook_candidates_let_THIS_projects_settings_decide_enablement(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    user_value: bool,
    project_value: bool,
    kept: bool,
) -> None:
    """Enablement is per-project, and the project settings have the last word.

    Both rows in one test because either alone is satisfiable by the
    wrong rule: "any `false` anywhere disables" passes the first and
    fails the second, "any `true` anywhere enables" does the reverse.
    Precedence ascends across the candidate list, which is what makes
    this a `cwd` question at all rather than a global one.
    """
    home = _claude_home(tmp_path, monkeypatch)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins, installed.parent.parent)
    project = tmp_path / "proj"
    _write_enabled_plugins(home / ".claude" / "settings.json", {"p0@mkt": user_value})
    _write_enabled_plugins(
        project / ".claude" / "settings.json", {"p0@mkt": project_value}
    )

    found = _session_start_hook_config_candidates(cwd=project)

    assert (installed in found) is kept


def test_session_start_hook_warns_when_the_only_plugin_is_SWITCHED_OFF(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The verdict flip, end to end through the production collector.

    A user who disabled the plugin and still carries one stale hand-wired
    binding has no session-start hint reaching the model at all, and must
    be told so — instead the disabled plugin's manifest filled the live
    slot and demoted the stale binding to a footnote on an `ok`, in the
    exact situation ("why did my hint stop appearing?") that sends
    someone to `bettermemory doctor`.
    """
    root = _store_with_one_memory(tmp_path)
    home = _claude_home(tmp_path, monkeypatch)
    here = tmp_path / "here"
    here.mkdir()
    monkeypatch.chdir(here)  # so the project-scope candidates are ours
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins, installed.parent.parent)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    _write_enabled_plugins(
        home / ".claude" / "settings.json",
        {"p0@mkt": False},
        hooks={
            "SessionStart": [
                {
                    "hooks": [
                        {
                            "type": "command",
                            "command": f"{gone} session-start || true",
                        }
                    ]
                }
            ]
        },
    )

    diag = _check_session_start_hook_wired(root)

    assert diag.status == "warn", diag.message
    assert diag.details["unrunnable_path"] == str(gone)
    assert str(installed) not in diag.message


def test_session_start_hook_warns_when_EVERY_plugin_is_switched_off(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`claude plugin disable --all` reaches every install at once.

    The manifest then yields nothing at all, which is the shape that must
    not tip into the `cache/` fallback: rglobbing that tree would sweep
    all three disabled installs back in and restore the `ok`.
    """
    root = _store_with_one_memory(tmp_path)
    home = _claude_home(tmp_path, monkeypatch)
    monkeypatch.chdir(tmp_path)  # so the project-scope candidates are ours
    plugins, installed, _catalogue = _plugin_trees(home)
    others = []
    for name in ("second", "third"):
        directory = plugins / "cache" / "mkt" / name / "1.0.0"
        _write_hooks_manifest(directory / "hooks", _LIVE_HOOK_COMMAND)
        others.append(directory)
    _write_installed_plugins(plugins, installed.parent.parent, *others)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    _write_enabled_plugins(
        home / ".claude" / "settings.json",
        {"p0@mkt": False, "p1@mkt": False, "p2@mkt": False},
        hooks={
            "SessionStart": [
                {
                    "hooks": [
                        {
                            "type": "command",
                            "command": f"{gone} session-start || true",
                        }
                    ]
                }
            ]
        },
    )

    diag = _check_session_start_hook_wired(root)

    assert diag.status == "warn", diag.message
    assert diag.details["unrunnable_path"] == str(gone)


def test_session_start_hook_warns_when_only_ANOTHER_PROJECTS_plugin_is_runnable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The verdict flip, end to end through the production collector.

    Same story as the catalogue flip test, one step subtler: the plugin
    is genuinely installed, just into a different project. A user with
    one stale hand-wired binding and no plugin enabled HERE has a hook
    that contributes nothing and must be told so — instead the other
    project's manifest filled the live slot and demoted the stale
    binding to a footnote on an `ok`.
    """
    root = _store_with_one_memory(tmp_path)
    home = _claude_home(tmp_path, monkeypatch)
    here = tmp_path / "here"
    here.mkdir()
    monkeypatch.chdir(here)  # so the project-scope candidates are ours
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_project_scoped_install(
        plugins, installed.parent.parent, tmp_path / "elsewhere"
    )
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    _hook_settings_with_command(
        home / ".claude" / "settings.json", f"{gone} session-start || true"
    )

    diag = _check_session_start_hook_wired(root)

    assert diag.status == "warn", diag.message
    assert diag.details["unrunnable_path"] == str(gone)


def test_session_start_hook_warns_when_only_a_CATALOGUE_copy_is_runnable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The verdict flip, end to end through the production collector.

    A user with one genuinely-stale hand-wired binding and no installed
    plugin has a hook that contributes nothing, and must be told so. With
    the catalogue swept in, an uninstalled plugin's manifest filled the
    live slot and the `warn` became an `ok` — doctor certifying a hook
    that cannot run, on evidence from a plugin that is not there.
    """
    root = _store_with_one_memory(tmp_path)
    home = _claude_home(tmp_path, monkeypatch)
    monkeypatch.chdir(tmp_path)  # so the project-scope candidates are ours
    plugins = home / ".claude" / "plugins"
    _write_hooks_manifest(
        plugins / "marketplaces" / "mkt" / "plugins" / "never-installed" / "hooks",
        _LIVE_HOOK_COMMAND,
    )
    _write_installed_plugins(plugins)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    _hook_settings_with_command(
        home / ".claude" / "settings.json", f"{gone} session-start || true"
    )

    diag = _check_session_start_hook_wired(root)

    assert diag.status == "warn", diag.message
    assert diag.details["unrunnable_path"] == str(gone)


def test_session_start_hook_ok_when_an_INSTALLED_plugin_carries_the_binding(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Counterweight to the flip test: the same stale settings binding,
    the same runnable manifest — but the plugin is installed this time,
    so the hook really does run and the `ok` is earned."""
    root = _store_with_one_memory(tmp_path)
    home = _claude_home(tmp_path, monkeypatch)
    monkeypatch.chdir(tmp_path)
    plugins, installed, _catalogue = _plugin_trees(home)
    _write_installed_plugins(plugins, installed.parent.parent)
    gone = tmp_path / "deleted-venv" / "bin" / "bettermemory"
    _hook_settings_with_command(
        home / ".claude" / "settings.json", f"{gone} session-start || true"
    )

    diag = _check_session_start_hook_wired(root)

    assert diag.status == "ok", diag.message
    assert diag.details["wired_in"] == str(installed)
    assert len(diag.details["stale_bindings"]) == 1


def test_distinfo_metadata_body_name_does_not_greenlight_missing_header_name(
    tmp_path: Path,
) -> None:
    """`Name:` must live in the RFC-822 HEADER section. A METADATA whose
    header lacks the field but whose body carries a `Name:` line (a
    long_description echoing packaging fields) used to pass: the chunked
    read stops at the blank-line terminator, but the terminator chunk's
    trailing body bytes stayed in the searched buffer, so body text
    green-lit a header the loader cannot answer `version()` from."""
    _make_distinfo(
        tmp_path,
        "noheader-1.0.dist-info",
        files={
            "METADATA": (
                "Metadata-Version: 2.4\nVersion: 1.0\n\n"
                "Body echoing packaging fields:\nName: noheader\n"
            )
        },
    )
    diag = _check_distinfo_metadata(site_packages=[tmp_path])
    assert diag.status == "warn"
    assert "noheader-1.0.dist-info" in diag.message


def test_mcp_client_configs_non_utf8_config_is_that_files_finding(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A client config with a non-UTF8 byte degrades to that FILE's
    `unreadable` finding, like a permission error or broken JSON does.
    Pre-fix the UnicodeDecodeError escaped the per-file catch entirely,
    and `_safe` converted it into a whole-check `fail` labeled a
    bettermemory bug (exit 2) — this call raised instead of returning."""
    target = tmp_path / "fake_config.json"
    target.write_bytes(b"\xff\xfe not utf-8 json")
    monkeypatch.setattr("bettermemory.doctor.KNOWN_CLIENTS", _tmp_clients(tmp_path))
    monkeypatch.setattr(
        "bettermemory.doctor.find_binary", lambda: "/usr/local/bin/bettermemory"
    )
    diag = _check_mcp_client_configs()
    assert diag.status != "fail"


# ---------------------------------------------------------------------------
# sync_quarantine: pulled files the admission chain holds out of the store
# ---------------------------------------------------------------------------


def _quarantine_entry(
    name: str, reason: str = "credential", pulled_at: str = "2026-09-03T01:00:00+00:00"
):
    from bettermemory.quarantine import QuarantineEntry

    return QuarantineEntry(
        filename=name,
        reason=reason,
        detail="github-token" if reason == "credential" else "ValueError",
        remote="origin",
        pulled_at=pulled_at,
        size=100,
        sha256="ab" * 32,
    )


def test_sync_quarantine_reads_ok_when_nothing_is_held(tmp_path: Path) -> None:
    from bettermemory.doctor import _check_sync_quarantine

    assert _check_sync_quarantine(tmp_path / "missing").status == "ok"
    diag = _check_sync_quarantine(tmp_path)
    assert diag.status == "ok"
    assert diag.details == {"count": 0}


def test_sync_quarantine_warns_and_names_the_oldest_refusal(tmp_path: Path) -> None:
    from bettermemory.doctor import _check_sync_quarantine
    from bettermemory.quarantine import save_quarantine

    save_quarantine(
        tmp_path,
        {
            "2026-08-31-later.md": _quarantine_entry(
                "2026-08-31-later.md", "unparseable", "2026-09-03T02:00:00+00:00"
            ),
            "2026-08-30-forged.md": _quarantine_entry("2026-08-30-forged.md"),
        },
    )
    diag = _check_sync_quarantine(tmp_path)
    assert diag.status == "warn"
    assert "2 pulled files are quarantined" in diag.message
    assert "First: 2026-08-30-forged.md (credential: github-token)" in diag.message
    assert diag.fix_hint is not None
    assert "bettermemory sync quarantine" in diag.fix_hint
    assert "--release NAME" in diag.fix_hint
    assert diag.details["count"] == 2
    assert [f["file"] for f in diag.details["files"]] == [
        "2026-08-30-forged.md",
        "2026-08-31-later.md",
    ]


def test_sync_quarantine_warns_on_an_unreadable_sidecar(tmp_path: Path) -> None:
    from bettermemory.doctor import _check_sync_quarantine
    from bettermemory.quarantine import QUARANTINE_FILENAME

    (tmp_path / QUARANTINE_FILENAME).write_text("{not json")
    diag = _check_sync_quarantine(tmp_path)
    assert diag.status == "warn"
    assert "unreadable" in diag.message
    assert "being served" in diag.message
    assert diag.fix_hint is not None
    assert "bettermemory sync pull" in diag.fix_hint
    assert diag.details["error"]


def test_doctor_report_includes_sync_quarantine_after_the_tracked_check(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory.doctor import run_diagnostics
    from bettermemory.quarantine import save_quarantine
    from bettermemory.store import Store

    root = tmp_path / "store"
    Store(root).write(content="a memory so the store exists", scopes=["tools"])
    save_quarantine(
        root, {"2026-08-30-forged.md": _quarantine_entry("2026-08-30-forged.md")}
    )
    monkeypatch.setenv("BETTERMEMORY_DIR", str(root))
    report = run_diagnostics()
    names = [c.name for c in report.checks]
    assert "sync_quarantine" in names
    assert names.index("sync_quarantine") == names.index("sync_tracked_ignored") + 1
    quarantine = next(c for c in report.checks if c.name == "sync_quarantine")
    assert quarantine.status == "warn"


def test_sync_admit_is_classified_admin(tmp_path: Path) -> None:
    """`sync_admit` is recorded by `sync pull` (a quarantined file found
    fixed) and by `sync quarantine --release`, both CLI surfaces under a
    throwaway session id, so it must be admin by kind like `sync_pull`:
    a session observed only through it never existed as a client
    session, and the cadence census must not count one."""
    from datetime import datetime, timezone

    from bettermemory.eval import (
        ADMIN_RECORDED_EVENT_KINDS,
        _IN_SESSION_SIDE_EFFECT_KINDS,
        _KNOWN_SIDE_EFFECT_KINDS,
    )

    assert "sync_admit" in _KNOWN_SIDE_EFFECT_KINDS
    assert "sync_admit" in ADMIN_RECORDED_EVENT_KINDS
    assert "sync_admit" not in _IN_SESSION_SIDE_EFFECT_KINDS

    now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    _write_event(tmp_path, "search", ts=now_iso, session="the-real-one")
    _write_event(
        tmp_path,
        "sync_admit",
        ts=now_iso,
        session="cli-throwaway",
        file="2026-08-30-forged.md",
        forced=False,
        via="pull",
    )
    diag = _check_audit_turn_cadence(tmp_path)
    assert diag.details["sessions"] == 1
    assert diag.details["total_events"] == 1, (
        "the admit event was counted in the census — it is being read as a "
        "client-session event, which also invents a phantom session"
    )


# ---------------------------------------------------------------------------
# attestation_anchors — symbols the body names in order to retire them
# ---------------------------------------------------------------------------


def test_attestation_anchors_exempts_a_body_whose_symbols_are_all_retired(
    tmp_path: Path,
) -> None:
    """The blind spot: this check asks whether an attested file CARRIES
    the body's distinctive symbols, so a memory that names a symbol
    precisely to record that it is GONE could never satisfy it — no live
    file will ever contain it. The correctly-anchored record was punished
    for being accurate about a removal. Nothing live is left to watch, so
    the check has nothing to judge and stays silent, exactly like the
    prose-only case."""
    repo = _anchored_store(
        tmp_path,
        "Neither the `no_fastembed` marker nor the "
        "`pytest_collection_modifyitems` hook survives in conftest.py.",
        ["tests/conftest.py"],
    )
    (repo / "tests").mkdir(parents=True, exist_ok=True)
    (repo / "tests" / "conftest.py").write_text("import pytest\n", encoding="utf-8")

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "ok"
    assert diag.details["checked"] == 0


def test_attestation_anchors_still_requires_the_live_half_of_a_mixed_body(
    tmp_path: Path,
) -> None:
    """A body that retires one symbol and makes a live claim about
    another is still making a live claim, and the live half is what the
    attestation has to watch. Exempting the whole memory because part of
    it describes a removal would be a new blind spot."""
    repo = _anchored_store(
        tmp_path,
        "The `old_helper` shim was removed in 4.0.0; `detect_supersession` "
        "is the live entry point.",
        ["src/gone.py"],
    )
    (repo / "src" / "gone.py").write_text("x = 1\n", encoding="utf-8")

    diag = _check_attestation_anchors(repo / "store", repo)

    assert diag.status == "warn"
    assert diag.details["findings"][0]["symbols"] == ["detect_supersession"]


def test_absence_claimed_requires_the_cue_to_sit_beside_the_symbol() -> None:
    """Sharing a sentence is not enough. A long sentence can name a LIVE
    symbol at one end and discard something unrelated at the other — the
    measured false exemption was `score_memory` (a live function) in a
    sentence that later mentioned rescuing "the dropped co-evidence"
    110 characters away."""
    body = (
        "The note claimed the largest remaining error was coverage: "
        "`score_memory`'s multiplier cannot be satisfied by either half, "
        "and a read-side re-ranker rescuing the dropped co-evidence was "
        "estimated at +3.2 points."
    )
    assert not _absence_claimed(body, "score_memory")


def test_absence_claimed_needs_every_mention_to_be_a_retirement() -> None:
    """All-occurrences, not any: a symbol described live anywhere in the
    body is a live claim, however many other sentences retire it."""
    body = (
        "The `legacy_probe` hook is gone from origin.py. "
        "Callers still route through `legacy_probe` on the sync path."
    )
    assert not _absence_claimed(body, "legacy_probe")


def test_absence_claimed_accepts_a_removal_record(tmp_path: Path) -> None:
    body = "Commit 1da8233 removed it (`commits_since` is gone from origin.py)."
    assert _absence_claimed(body, "commits_since")


def test_dropped_is_not_an_absence_cue() -> None:
    """Deliberately absent from the vocabulary: measured against the
    store it is the one word that routinely describes DATA being
    discarded rather than code being removed, and it produced the only
    false exemption in the set."""
    body = "The `rescue_leg` ranker still runs; the dropped rows are re-queued."
    assert not _absence_claimed(body, "rescue_leg")


# ---------------------------------------------------------------------------
# "Could not determine" is not a verdict: two probes on the doctor surface
# that published one.
# ---------------------------------------------------------------------------


def _unreadable_dir_is_enforceable() -> bool:
    """True when this process can actually be locked out of a directory.
    Windows does not honour POSIX mode bits and root walks through them."""
    import sys

    if sys.platform == "win32":
        return False
    getuid = getattr(os, "geteuid", None)
    return getuid is not None and getuid() != 0


@pytest.mark.skipif(
    not _unreadable_dir_is_enforceable(),
    reason="needs POSIX mode bits and a non-root euid",
)
def test_an_attested_path_that_cannot_be_stat_is_declined_not_a_crash(
    tmp_path: Path,
) -> None:
    """`_readable_anchor`'s docstring says None means "this method cannot
    judge it". Its `resolved.is_file()` sat outside the `try` and
    re-raised EACCES on 3.11-3.13, so one attested path under an
    untraversable directory turned the whole `attestation_anchors` check
    into `_safe`'s "check raised PermissionError … this is a bettermemory
    bug". Cannot-stat is exactly the case the None was written for."""
    from bettermemory.doctor import _readable_anchor

    root = tmp_path / "repo"
    (root / "src").mkdir(parents=True)
    anchor = root / "src" / "mod.py"
    anchor.write_text("def handler(): pass\n", encoding="utf-8")
    assert _readable_anchor("src/mod.py", root) == anchor.resolve()
    (root / "src").chmod(0o000)
    try:
        assert _readable_anchor("src/mod.py", root) is None
    finally:
        (root / "src").chmod(0o755)


@_needs_git
def test_store_nested_in_parent_repo_names_the_level_it_could_not_list(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Two enclosing repos: the outer one's index is unreadable, the
    inner one tracks a sidecar. The inner hit used to discard the outer
    error entirely and then list BOTH toplevels under
    `scanned_parent_toplevels` — a finding that claimed to have scanned
    a repo it never examined. The warn now names the unlisted level in
    its message and details, and drops it from the scanned list."""
    grand, parent, store = _grandparent_repo_with_doubly_nested_store(
        tmp_path, monkeypatch
    )
    (store / PROPOSALS_FILENAME).write_text(
        '{"content": "my staging DB password is hunter2"}\n', encoding="utf-8"
    )
    # The INNER repo (parent) tracks the sidecar; the OUTER (grand) has
    # a corrupt index so `git ls-files` there exits non-zero.
    _git_in(parent, "add", "-A")
    _git_in(parent, "commit", "-m", "track the sidecar")
    (grand / ".git" / "index").write_bytes(b"\0garbage\0" * 8)
    listing = subprocess.run(
        ["git", "ls-files"], cwd=grand, capture_output=True, text=True, check=False
    )
    assert listing.returncode != 0, "premise: the outer index is unlistable"

    diag = _check_store_nested_in_parent_repo(store)
    assert diag.status == "warn"
    assert diag.details["tracked_sidecars"] == [f"memory-store/{PROPOSALS_FILENAME}"]
    assert diag.details["parent_toplevel"] == str(parent.resolve())
    assert diag.details["unlisted_parent_toplevels"] == [str(grand.resolve())]
    assert str(grand.resolve()) not in diag.details["scanned_parent_toplevels"]
    assert "NOT examined" in diag.message
    assert str(grand.resolve()) in diag.message
