"""`migrate v8` comments out the config.toml lines 8.x wrote for settings
9.0 no longer reads (`config_upgrade`), so an upgraded machine is not
warned about lines nobody chose. ``fixtures/config-8.0.3.toml`` is the
file 8.0.3 created, byte for byte."""

from __future__ import annotations

import json
import os
import stat
import sys
import tomllib
from collections.abc import Callable
from pathlib import Path

import pytest

from bettermemory import config, config_upgrade
from bettermemory.config import load_config
from bettermemory.config import WRITTEN_BY_8X
from bettermemory.config_upgrade import plan
from bettermemory.server import main

SHIPPED = Path(__file__).parent / "fixtures" / "config-8.0.3.toml"


@pytest.fixture(autouse=True)
def _notices_unsaid(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(config, "_DEPRECATED_KEY_WARNED_PATHS", set())


@pytest.fixture
def path(tmp_path: Path) -> Path:
    target = tmp_path / "config" / "config.toml"
    target.parent.mkdir()
    target.write_bytes(SHIPPED.read_bytes())
    return target


def _edited(path: Path) -> str:
    upgrade = plan(path)
    assert upgrade is not None
    upgrade.write()
    assert upgrade.written and upgrade.problem is None
    return path.read_text(encoding="utf-8")


def _warnings(caplog: pytest.LogCaptureFixture) -> list[str]:
    return [r.getMessage() for r in caplog.records if "was removed" in r.getMessage()]


def test_the_shipped_config_is_read_without_a_warning(
    path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    """Before the upgrade edits it too: its twenty lines hid the message
    that names the command to run."""
    before = load_config(path)
    _edited(path)
    assert load_config(path) == before
    assert _warnings(caplog) == []


def test_only_the_retired_lines_change(path: Path) -> None:
    old = path.read_text(encoding="utf-8").split("\n")
    new = _edited(path).split("\n")
    assert len(old) == len(new)
    changed = [(a, b) for a, b in zip(old, new, strict=True) if a != b]
    assert len(changed) == 22  # twenty settings and two emptied sections
    assert all(b == config_upgrade._RETIRED + a for a, b in changed)
    assert plan(path) is None


def test_every_setting_named_is_one_the_loader_warns_about() -> None:
    registries = {
        "behavior": config._REMOVED_BEHAVIOR_KEYS,
        "scopes": config._REMOVED_SCOPES_KEYS,
        "telemetry": config._REMOVED_TELEMETRY_KEYS,
    }
    for section, key in WRITTEN_BY_8X:
        if section in registries:
            assert key in registries[section]
        else:
            assert section in config._REMOVED_SECTIONS
    shipped = tomllib.loads(SHIPPED.read_text(encoding="utf-8"))
    for (section, key), value in WRITTEN_BY_8X.items():
        if key != "corroboration_boost":  # it left in 8.0.0
            assert shipped[section][key] == value


def test_a_line_somebody_changed_stays_and_is_still_named(
    path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    text = path.read_text(encoding="utf-8")
    text = text.replace("full_tool_surface = false", "full_tool_surface = true")
    text = text.replace("max_pending = 20", "max_pending = 5  # mine")
    path.write_text(text, encoding="utf-8")
    after = _edited(path)
    assert "\nfull_tool_surface = true\n" in after
    assert "\n[proposals]\n" in after and "\nmax_pending = 5  # mine\n" in after
    load_config(path)
    assert len(_warnings(caplog)) == 2


@pytest.mark.parametrize(
    "text",
    [
        "",
        "[behavior]\ndefault_max_results = 5\n",
        "[behavior]\nendorsement_boost = 0\n",
        '[behavior]\nendorsement_boost = "false"\n',
        "[consolidate]\n",
        "behavior.endorsement_boost = false\n",
        "behavior = { endorsement_boost = false }\n",
        '[scopes]\nallowed = ["""\n[behavior]\nendorsement_boost = false\n"""]\n'
        "[behavior]\nendorsement_boost = false\n",
        "[behavior\n",
        "behavior = 3\n",
    ],
)
def test_a_file_with_no_line_it_can_retire_exactly_is_left(
    path: Path, text: str
) -> None:
    path.write_text(text, encoding="utf-8")
    assert plan(path) is None


def test_a_missing_or_unreadable_file_is_left(tmp_path: Path) -> None:
    assert plan(tmp_path / "none.toml") is None
    (tmp_path / "bytes.toml").write_bytes(b"\xff\xfe\x00")
    assert plan(tmp_path / "bytes.toml") is None
    assert plan(tmp_path) is None


def test_line_ends_a_mark_and_spacing_are_kept(path: Path) -> None:
    path.write_bytes(
        b"\xef\xbb\xbf[ behavior ] # mine\r\n  endorsement_boost  =  false # x\r\n"
        b"default_max_results = 7"
    )
    upgrade = plan(path)
    assert upgrade is not None
    upgrade.write()
    assert path.read_bytes() == (
        b"\xef\xbb\xbf[ behavior ] # mine\r\n# not read since bettermemory 9.0.0:   "
        b"endorsement_boost  =  false # x\r\ndefault_max_results = 7"
    )


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes and links")
def test_the_mode_is_kept_and_a_link_followed(path: Path, tmp_path: Path) -> None:
    path.chmod(0o640)
    link = tmp_path / "link.toml"
    link.symlink_to(path)
    _edited(link)
    assert link.is_symlink()
    assert stat.S_IMODE(path.stat().st_mode) == 0o640
    assert plan(path) is None


def test_a_file_changed_meanwhile_is_left(path: Path) -> None:
    upgrade = plan(path)
    assert upgrade is not None
    path.write_text("[behavior]\n", encoding="utf-8")
    upgrade.write()
    assert not upgrade.written
    assert "it changed while the migration ran" in upgrade.render_text()
    assert path.read_text(encoding="utf-8") == "[behavior]\n"


def test_a_file_that_cannot_be_written_is_left(
    path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def refuse(*args: object, **kwargs: object) -> None:
        raise PermissionError(13, "Permission denied")

    monkeypatch.setattr(config_upgrade, "atomic_write_bytes", refuse)
    upgrade = plan(path)
    assert upgrade is not None
    upgrade.write()
    assert (upgrade.written, upgrade.problem) == (False, "Permission denied")
    assert path.read_bytes() == SHIPPED.read_bytes()


Migrate = Callable[..., None]


@pytest.fixture
def migrate(monkeypatch: pytest.MonkeyPatch) -> Migrate:
    def run(*args: str) -> None:
        monkeypatch.setattr(sys, "argv", ["bettermemory", "migrate", "v8", *args])
        main()

    return run


@pytest.fixture
def machine(
    path: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[Path, Path]:
    """This machine's config is `path`, its store directory an empty 8.x one."""
    store = tmp_path / "store"
    store.mkdir()
    monkeypatch.setattr(config, "default_config_path", lambda: path)
    monkeypatch.setenv("BETTERMEMORY_DIR", os.fspath(store))
    return path, store


def test_migrate_retires_the_lines_and_names_none_of_them_in_a_warning(
    machine: tuple[Path, Path],
    migrate: Migrate,
    capsys: pytest.CaptureFixture[str],
    caplog: pytest.LogCaptureFixture,
) -> None:
    path, store = machine
    migrate("--dry-run")
    out = capsys.readouterr().out
    assert f"  config      20 lines 8.x wrote in {path} for settings" in out
    assert "to be commented out" in out
    assert path.read_bytes() == SHIPPED.read_bytes()
    migrate("--json")
    report = json.loads(capsys.readouterr().out)
    assert report["config"]["written"] is True
    assert len(report["config"]["settings"]) == 20
    assert plan(path) is None
    assert (store / "memory.sqlite").is_file()
    migrate("--json")
    assert json.loads(capsys.readouterr().out)["config"] is None
    assert _warnings(caplog) == []


def test_migrate_of_a_named_directory_leaves_the_config(
    machine: tuple[Path, Path],
    migrate: Migrate,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path, store = machine
    migrate("--from", os.fspath(store), "--to", os.fspath(tmp_path / "m.sqlite"))
    assert "  config " not in capsys.readouterr().out
    assert path.read_bytes() == SHIPPED.read_bytes()


def test_a_migration_that_fails_leaves_the_config(
    machine: tuple[Path, Path], migrate: Migrate
) -> None:
    path, store = machine
    (store / "memory.sqlite").write_bytes(b"not a store, and long enough" * 40)
    with pytest.raises(SystemExit) as ended:
        migrate()
    assert ended.value.code == 1
    assert path.read_bytes() == SHIPPED.read_bytes()
