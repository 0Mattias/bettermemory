"""What setting up and diagnosing tell a user whose store, config file or
client entry is not where it should be: doctor names the saved copy of a
lost store and keeps its key ring; a config file that is a link to a folder
not there just now stays that link."""

from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

import pytest

from bettermemory import config, doctor, init
from bettermemory import _daemon_client as client
from bettermemory import key_lifecycle as lifecycle
from bettermemory._daemon_client import resolved_store_path
from bettermemory.cli import config_cmd
from bettermemory.doctor_model import FAIL, OK, WARN, Check, _Context
from bettermemory.doctor_store import check_store
from bettermemory.store import STORE_FILENAME, Store

from .conftest import shielded_child_env

STAMP = "20261225T021301Z"


def _lost_store(directory: Path) -> tuple[Path, Path, str]:
    """A store whose file was deleted under a daemon, which saved what it
    had open: the store's path, the saved copy and the store's id."""
    path = directory.resolve() / STORE_FILENAME
    with Store.create(path) as store:
        store.write(content="the deploy host is orion-7", scopes=["infra"])
        store_id = store.store_id
    saved = path.with_name(f"{STORE_FILENAME}.orphaned-{STAMP}.sqlite")
    shutil.move(path, saved)
    for sidecar in path.parent.glob(f"{STORE_FILENAME}-*"):
        sidecar.unlink()
    return path, saved, store_id


def _store_check(directory: Path) -> Check:
    context = _Context(cwd=None, config=None, directory=directory.resolve())
    [check] = [c for c in check_store(context) if c.id == "store"]
    return check


def test_doctor_names_the_saved_copy_of_a_lost_store(
    tmp_path: Path, keys_dir: Path
) -> None:
    path, saved, _ = _lost_store(tmp_path / "store")
    # The files an 8.x import leaves do not hide it: a second import would
    # bring back only what version 8 knew.
    (path.parent / ".events.jsonl").write_bytes(b"")
    check = _store_check(path.parent)
    assert check.status == FAIL
    assert saved.name in check.summary
    assert check.remedy is not None and f"copy the saved file to {path.name}" in (
        check.remedy
    )
    assert check.details["orphans"] == [str(saved)]


def test_the_key_ring_of_a_saved_store_is_kept(tmp_path: Path, keys_dir: Path) -> None:
    """Doctor's advice to clear orphaned key rings left the saved copy
    without the key its log verifies under."""
    path, saved, store_id = _lost_store(tmp_path / "store")
    [ring] = lifecycle.survey_rings(None).rings
    assert (ring.store_id, ring.state) == (store_id, lifecycle.RING_KEPT)
    assert saved.name in ring.reason
    assert lifecycle.clear_orphan_rings(None, apply=True)["moved"] == []
    saved.unlink()
    (path.parent / "README.md").write_text("another file\n", encoding="utf-8")
    [ring] = lifecycle.survey_rings(None).rings
    assert ring.state == lifecycle.RING_ORPHANED


def test_the_restore_advice_keeps_what_was_saved_since(
    tmp_path: Path, keys_dir: Path
) -> None:
    path, saved, store_id = _lost_store(tmp_path / "store")
    with Store.create(path) as fresh:
        fresh.write(content="the CI runner is basil", scopes=["infra"])
    check = _store_check(path.parent)
    assert check.remedy is not None
    name = path.name
    assert f"move {name}, {name}-wal and {name}-shm to another folder" in check.remedy
    aside = tmp_path / "aside"
    aside.mkdir()
    for file in path.parent.glob(f"{name}*"):
        if file != saved:
            shutil.move(file, aside / file.name)
    shutil.copyfile(saved, path)
    with Store(path) as restored:
        assert (restored.store_id, restored.key_state.state) == (store_id, "present")
    with Store.open(aside / name, read_only=True) as fresh:
        assert fresh.count_memories() == 1


@pytest.mark.skipif(sys.platform == "win32", reason="links need a privilege there")
def test_a_linked_config_whose_folder_is_away_stays_a_link(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """The first-run write replaced the link with the defaults, for good:
    another store than the user's, and telemetry switched on again."""
    dotfiles = tmp_path / "dotfiles"
    dotfiles.mkdir()
    kept = dotfiles / "config.toml"
    kept.write_text("[telemetry]\nenabled = false\n", encoding="utf-8")
    path = tmp_path / "config.toml"
    path.symlink_to(kept)
    away = dotfiles.rename(tmp_path / "away")
    for create in (True, False):
        with pytest.raises(ValueError, match="symlink to a file that does not exist"):
            config.load_config(path, create=create)
    assert path.is_symlink() and capsys.readouterr().err == ""
    monkeypatch.setattr(config, "default_config_path", lambda: path)
    check = doctor.check_config(_Context(cwd=None, config=None, directory=None))
    assert check.status == FAIL
    assert "symlink to a file that does not exist" in check.summary
    away.rename(dotfiles)
    assert config.load_config(path).telemetry.enabled is False


@pytest.mark.parametrize("value", ["$HOME/memories", "${env:HOME}/m", "%APPDATA%/m"])
def test_a_store_path_that_begins_with_a_variable_is_refused(
    value: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nothing expands it, and as a folder's name it gave every folder a
    session ran in a store of its own, inside the repository."""
    path = tmp_path / "config.toml"
    path.write_text(f"[storage]\ndirectory = '{value}'\n", encoding="utf-8")
    with pytest.raises(ValueError, match="nothing expands a variable"):
        config.load_config(path)
    monkeypatch.setenv(config.ENV_DIR_OVERRIDE, value)
    for resolve in (config.Config().resolved_directory, resolved_store_path):
        with pytest.raises(ValueError, match="nothing expands a variable"):
            resolve()
    check = doctor.check_store_location(
        _Context(cwd=None, config=config.Config(), directory=None)
    )
    assert check.status == FAIL
    assert f"BETTERMEMORY_DIR is set to {value}" in check.summary
    [entry] = [config_cmd.path_report()["store"]]
    assert entry["path"] is None and value in entry["notes"][0]


@pytest.mark.skipif(sys.platform == "win32", reason="a folder named by the variable")
@pytest.mark.parametrize("by_env", [False, True])
def test_a_refused_store_path_says_where_its_memories_are(
    by_env: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An earlier version saved into the folder of that very name. Whoever
    only wrote the whole path, as they were told, opened an empty store."""
    keys, home = tmp_path / "keys", tmp_path / "home"
    old = tmp_path / "project" / "$HOME" / "memories"
    with Store.create(old / STORE_FILENAME, keys_dir=keys) as made:
        store_id = made.store_id
    env = {
        **shielded_child_env(),
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "BETTERMEMORY_KEYS_DIR": str(keys),
        "BETTERMEMORY_STATE_DIR": str(tmp_path / "state"),
    }
    env.pop("BETTERMEMORY_DIR", None)
    file = home / ".config" / "bettermemory" / "config.toml"
    file.parent.mkdir(parents=True)
    if by_env:
        env["BETTERMEMORY_DIR"] = "$HOME/memories"
    else:
        file.write_text("[storage]\ndirectory = '$HOME/memories'\n", encoding="utf-8")
    for argv in (["log", "verify"], ["up"], ["export"], []):
        done = subprocess.run(
            [sys.executable, "-m", "bettermemory", *argv],
            env=env,
            cwd=tmp_path / "project",
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=60,
        )
        code = {"log": 3, "export": 2}.get(argv[0] if argv else "", 1)
        assert done.returncode == code, argv
        assert "Traceback" not in done.stderr, argv
        assert "a folder of this very name in each folder a session ran in" in (
            done.stderr
        )
    # What it says to do brings them back.
    shutil.move(old, home / "memories")
    monkeypatch.setenv("BETTERMEMORY_KEYS_DIR", str(keys))
    with Store.open_or_create(home / "memories" / STORE_FILENAME) as moved:
        assert (moved.store_id, moved.key_state.state) == (store_id, "present")


def test_a_variable_further_in_or_a_tilde_is_a_path(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    whole = tmp_path / "$odd" / "%m%"
    monkeypatch.setenv(config.ENV_DIR_OVERRIDE, str(whole))
    assert config.Config().resolved_directory() == whole.resolve()
    monkeypatch.setenv(config.ENV_DIR_OVERRIDE, "~/%x")
    assert config.Config().resolved_directory().is_absolute()


def test_a_relative_store_path_is_named(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv(config.ENV_DIR_OVERRIDE, raising=False)
    monkeypatch.chdir(tmp_path)
    path = tmp_path / "config.toml"
    path.write_text("[storage]\ndirectory = 'memories'\n", encoding="utf-8")
    monkeypatch.setattr(config, "default_config_path", lambda: path)
    [finding] = config_cmd.check_report()["findings"]
    assert (finding["level"], finding["code"]) == ("warning", "relative_directory")
    loaded = config.load_config(path)

    def location() -> Check:
        context = _Context(cwd=tmp_path, config=loaded, directory=None)
        return doctor.check_store_location(context)

    check = location()
    assert check.status == WARN
    assert "[storage] directory is memories" in check.summary
    # A keys folder that counts from the session's folder gives one store a
    # new key in each.
    loaded.storage.directory = str(tmp_path / "store")
    assert location().status == OK
    monkeypatch.setenv(config.KEYS_DIR_ENV, "keys")
    check = location()
    assert check.status == WARN and "BETTERMEMORY_KEYS_DIR is keys" in check.summary


def _script(folder: Path) -> Path:
    """A `bettermemory` console script in ``folder``."""
    folder.mkdir(parents=True)
    script = folder / (
        "bettermemory.exe" if sys.platform == "win32" else "bettermemory"
    )
    script.write_text("#!/bin/sh\n", encoding="utf-8")
    script.chmod(0o755)
    return script


def test_init_writes_no_path_in_a_package_managers_cache(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`uvx bettermemory` puts its cached environment first on PATH, and a
    client entry that named it died with the next `uv cache clean`."""
    cached = _script(tmp_path / "cache" / "uv" / "archive-v0" / "Qx3kZ1" / "bin")
    kept = _script(tmp_path / "local" / "bin")
    monkeypatch.setenv("PATH", os.pathsep.join(map(str, (cached.parent, kept.parent))))
    assert Path(init.find_binary() or "") == kept  # PATHEXT's own letter case
    monkeypatch.setenv("PATH", str(cached.parent))
    target = tmp_path / "mcp.json"
    with pytest.raises(ValueError, match="uv tool install bettermemory"):
        init.cli_init(
            client="cursor",
            print_only=False,
            json_out=False,
            name=None,
            with_addendum=False,
            config_path=target,
        )
    assert not target.exists()


def test_doctor_run_by_uvx_compares_no_entry_with_its_cached_copy(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cached = _script(tmp_path / "cache" / "uv" / "archive-v0" / "Qx3kZ1" / "bin")
    kept = _script(tmp_path / "local" / "bin")
    kept.write_text("#!/bin/sh\n# another\n", encoding="utf-8")
    monkeypatch.setattr(doctor, "this_install_binary", lambda: cached)
    assert doctor.launcher_problem(str(kept), what="the entry", remedy="r") is None
    found = doctor.launcher_problem(str(cached), what="the entry", remedy="r")
    assert found is not None and found.status == WARN
    assert "a clean-up deletes" in found.summary


def test_doctors_command_repairs_the_entry_it_names(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`init` writes the entry `bettermemory`: for one under another name it
    added a second, without the store folder the first one names."""
    binary = _script(tmp_path / "bin")
    monkeypatch.setenv("PATH", str(binary.parent))
    monkeypatch.setattr(doctor, "this_install_binary", lambda: binary)
    folder = tmp_path / "My Project"
    folder.mkdir()
    default, target = folder / "default.json", folder / "mcp.json"
    client = init.ClientPaths("cursor", "Cursor", (default, target))
    monkeypatch.setattr(init, "KNOWN_CLIENTS", {"cursor": lambda: client})
    gone = str(tmp_path / "old venv" / "bin" / binary.name)

    def command_for(key: str) -> list[str]:
        entry = {"command": gone, "args": [], "env": {"BETTERMEMORY_DIR": "/mem"}}
        target.write_text(json.dumps({"mcpServers": {key: entry}}), encoding="utf-8")
        check = doctor.check_clients(_Context(cwd=None, config=None, directory=None))
        assert check.status == FAIL and check.remedy is not None
        return shlex.split(check.remedy.split("`")[1])

    assert command_for("mem work")[2:] == [
        *["--client", "cursor", "--config-path", str(target)],
        *["--name", "mem work"],
    ]
    # The 1.0 name is taken over by the plain command, its folder with it,
    # though the program it ran is gone.
    assert "--name" not in command_for("memory")
    init.patch_client_config(target, binary=str(binary), client="cursor")
    servers = json.loads(target.read_text(encoding="utf-8"))["mcpServers"]
    assert list(servers) == ["bettermemory"]
    assert servers["bettermemory"]["env"]["BETTERMEMORY_DIR"] == "/mem"


def test_a_1_0_entry_of_another_install_that_is_there_is_named_in_place(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    other = _script(tmp_path / "other")
    entry = {"command": str(other), "args": []}
    assert not init.takes_over_legacy(entry, str(_script(tmp_path / "bin")))


def test_doctor_says_what_config_check_says(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    path = tmp_path / "config.toml"
    monkeypatch.setattr(config, "default_config_path", lambda: path)

    def config_line(text: str) -> Check:
        path.write_text(text, encoding="utf-8")
        return doctor.check_config(_Context(cwd=None, config=None, directory=None))

    check = config_line("[daemon]\nport = 70000\n")
    assert check.status == FAIL and "does not start" in check.summary
    assert config_line("[telemetry]\nenabled = 'flase'\n").status == WARN
    assert config_line("[behaviour]\nsession_brief = false\n").status == WARN
    assert config_line("[telemetry]\nenabled = false\n").status == OK


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes")
@pytest.mark.skipif(
    getattr(os, "geteuid", lambda: 1)() == 0, reason="root writes any file"
)
def test_a_store_this_account_cannot_write_is_a_failure(
    tmp_path: Path, keys_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    directory = tmp_path / "store"
    with Store.create(directory / STORE_FILENAME) as store:
        store.write(content="the deploy host is orion-7", scopes=["infra"])
    monkeypatch.setenv(config.ENV_DIR_OVERRIDE, str(directory))
    (directory / STORE_FILENAME).chmod(0o400)
    [check] = [c for c in doctor.run_checks(cwd=tmp_path) if c.id == "store"]
    assert check.status == FAIL and "cannot be written" in check.summary
    (directory / STORE_FILENAME).chmod(0o600)
    [check] = [c for c in doctor.run_checks(cwd=tmp_path) if c.id == "store"]
    assert check.status == OK


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes")
@pytest.mark.skipif(
    getattr(os, "geteuid", lambda: 1)() == 0, reason="root writes any folder"
)
def test_a_config_folder_that_cannot_be_written_reads_the_defaults(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """A container with a read-only home: the first-run file, which sets
    nothing, kept every command from starting."""
    home = tmp_path / "home"
    home.mkdir(mode=0o500)
    for path in (home / "bettermemory" / "config.toml", home / "config.toml"):
        assert config.load_config(path) == config.load_config(path, create=False)
    assert capsys.readouterr().err == ""
    # A file that may be there and cannot be reached is no missing file.
    home.chmod(0o000)
    with pytest.raises(PermissionError):
        config.load_config(home / "config.toml")
    home.chmod(0o700)


def test_a_home_folder_nobody_has_is_no_bug_in_doctor(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv(config.ENV_DIR_OVERRIDE, "~nosuchuser9/mem")
    if sys.platform == "win32":
        # There Python makes up a folder beside the user's own for any name.
        def unknown(path: Path) -> Path:
            raise RuntimeError(f"no home for {path}")

        monkeypatch.setattr(Path, "expanduser", unknown)
    check = doctor.check_store_location(
        _Context(cwd=None, config=config.Config(), directory=None)
    )
    assert check.status == FAIL and "no such home folder" in check.summary


def test_the_plugin_beside_an_entry_of_its_own_is_named(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """Both register a server, so every memory tool is there twice."""
    claude = tmp_path / "claude"
    claude.mkdir()
    monkeypatch.setenv("CLAUDE_CONFIG_DIR", str(claude))
    monkeypatch.chdir(tmp_path)
    binary = _script(tmp_path / "bin")
    _script(tmp_path / "bin2").rename(tmp_path / "bin" / f"uvx{binary.suffix}")
    monkeypatch.setenv("PATH", str(binary.parent))

    def add_the_entry() -> str:
        init.cli_init(
            client="claude-code",
            print_only=False,
            json_out=False,
            name=None,
            with_addendum=False,
            config_path=None,
        )
        return capsys.readouterr().err

    def claude_code() -> Check:
        context = _Context(cwd=tmp_path, config=None, directory=None)
        return doctor.check_claude_code(context)

    assert "plugin" not in add_the_entry()
    assert "twice" not in claude_code().summary
    settings = claude / "settings.json"
    settings.write_text('{"enabledPlugins": {"bettermemory@bettermemory": true}}')
    assert "every memory tool twice" in add_the_entry()
    check = claude_code()
    assert check.status == WARN and "every memory tool twice" in check.summary
    # A project that turns the plugin off has the entry alone.
    (tmp_path / ".claude").mkdir()
    (tmp_path / ".claude" / "settings.json").write_text(
        '{"enabledPlugins": {"bettermemory@bettermemory": false}}'
    )
    assert "twice" not in add_the_entry()
    assert "twice" not in claude_code().summary


def test_init_changes_nothing_else_in_a_clients_file(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Every letter outside ASCII in the file came back as ``\\uXXXX``, a
    file with a byte order mark was refused, and a quoted ``~`` made a
    folder of that name."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    monkeypatch.setenv("PATH", str(_script(tmp_path / "bin").parent))
    target = tmp_path / "mcp.json"
    target.write_bytes(
        b"\xef\xbb\xbf" + '{"projects": {"/Zoë/日本": {}}, "mcpServers": {}}'.encode()
    )

    def run(name: str | None, path: str) -> None:
        init.cli_init(
            client="cursor",
            print_only=False,
            json_out=False,
            name=name,
            with_addendum=False,
            config_path=Path(path),
        )

    run(None, "~/mcp.json")
    assert '"/Zoë/日本"' in target.read_text(encoding="utf-8")
    assert "bettermemory" in init.read_server_entries(target)
    with pytest.raises(ValueError, match="--name is empty"):
        run("", str(target))
    # Half of a pair fits no UTF-8 file; it stays the escape it was.
    target.write_text('{"a": "\\ud83d é", "mcpServers": {}}', encoding="utf-8")
    run(None, str(target))
    assert json.loads(target.read_text(encoding="utf-8"))["a"] == "\ud83d é"


def test_a_settings_file_newer_than_the_daemon_is_said(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """`config show` gave a value as the user's while the daemon that serves
    every session still used the one from its start."""
    path = tmp_path / "config.toml"
    path.write_text("[behavior]\nsession_brief = false\n", encoding="utf-8")
    monkeypatch.setattr(config, "default_config_path", lambda: path)
    monkeypatch.setenv(config.ENV_DIR_OVERRIDE, str(tmp_path / "store"))
    store_file = (tmp_path / "store" / STORE_FILENAME).resolve()

    def shown(started: float) -> str:
        stamp = datetime.fromtimestamp(started, timezone.utc).isoformat()
        client.write_state(
            client.resolve_state_dir(),
            {
                "pid": os.getpid(),
                "port": 7397,
                "token": "t",
                "version": "9",
                "store": str(store_file),
                "started": stamp.replace("+00:00", "Z"),
            },
        )
        with pytest.raises(SystemExit):
            config_cmd._run_show(argparse.Namespace(json=False))
        return capsys.readouterr().err

    written = path.stat().st_mtime
    os.utime(path, (written - 600, written - 600))
    assert "run `bettermemory down`" in shown(written - 1200)
    assert shown(written - 60) == ""
