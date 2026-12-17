"""`cli/_common.py`'s owner opener: `cli_context` (with `open_owner_store`)
and `cli_recorder`, called on real POSIX files in a scratch root.

The config file, the managed file, the home and the working directory are
in the scratch root, and `BETTERMEMORY_DIR` names a directory there or is
unset. The real `load_config` (with its first-run write), the real
`Config.resolved_directory` and the real `backup.bundle_refusal` run;
`Store.open_or_create` is a scripted opener (a store stand-in, a
`KeyUnreadableError`, a `StoreRefusedError` with a fixed text, another
error) and `migrate_at_open` a stub that writes its line or raises. A row
pins the calls in order (the store closed among them), stderr, the exit
code or the class of what escaped, the config warnings, the context's
values, and whether the config file was written. Paths are spelled by the
host's `Path`, so the file is POSIX only; the scratch root is written
`<root>`. An exception that escapes is pinned by its class alone (an
outcome row): a malformed config's message quotes `tomllib`, whose
wording follows the release.

`cli_recorder` is called over a context whose config has telemetry on or
off, with the session id given, empty or omitted; `secrets.token_hex` is
patched in `session` to a fixed draw, and the row pins how many draws
were made and the recorder's fields.
"""

from __future__ import annotations

import contextlib
import io
import json
import logging
import os
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

from bettermemory import config, managed, session
from bettermemory._printable import printable
from bettermemory.cli import _common
from bettermemory.log import KeyUnreadableError
from bettermemory.store import Store, StoreRefusedError

from ._common import captured_by, jsonl, text_field

#: The config files a case starts with (None: no file).
CONFIGS: dict[str, str | None] = {
    "absent": None,
    # With a removed key, which the loader warns about.
    "telemetry_off": "[telemetry]\nenabled = false\nmax_bytes = 10\n",
    "directory": '[storage]\ndirectory = "<root>/chosen"\n',
    "invalid": "[broken\n",
}
DIRS = ("env", "env_missing", "bundle", "linked", "config_dir", "project", "default")
OPENERS = ("ok", "key", "refused", "refused_break", "other")
MIGRATES = ("off", "quiet", "line", "raise")
TOKEN = "0123456789abcdef"
MIGRATED_LINE = (
    "bettermemory: membership migrated: 2 records homed, 1 legacy questions opened\n"
)
REFUSED_WHY = "its schema holds an object this build does not admit"
#: A refusal whose text holds a line break (an object name it quotes).
REFUSED_BREAK_WHY = "its schema holds the view 'one\ntwo'"
STATED_DIFFERENCES = {
    "D1": "a refused store's line goes through printable, so it stays one line",
}


class _Warnings(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.messages: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.messages.append(record.getMessage())


class _HookFailed(Exception):
    pass


class _OpenFailed(Exception):
    pass


def _layout(root: Path, config_kind: str, dir_kind: str) -> dict[str, str]:
    """Make the case's files; answer the environment it runs under."""
    (root / "account").mkdir()
    (root / "cwd").mkdir()
    text = CONFIGS[config_kind]
    if text is not None:
        (root / "config").mkdir()
        (root / "config" / "config.toml").write_text(
            text.replace("<root>", str(root)), encoding="utf-8"
        )
    env = {"HOME": str(root / "account")}
    if dir_kind == "env":
        (root / "store").mkdir()
        env[config.ENV_DIR_OVERRIDE] = str(root / "store")
    elif dir_kind == "env_missing":
        env[config.ENV_DIR_OVERRIDE] = str(root / "nowhere")
    elif dir_kind == "bundle":
        (root / "bundle").mkdir()
        (root / "bundle" / "manifest.json").write_text(
            json.dumps({"format": "bettermemory.backup"}), encoding="utf-8"
        )
        (root / "bundle" / "memory.sqlite").write_bytes(b"snapshot")
        env[config.ENV_DIR_OVERRIDE] = str(root / "bundle")
    elif dir_kind == "linked":
        (root / "linked").mkdir()
        (root / "elsewhere.sqlite").write_bytes(b"snapshot")
        os.link(root / "elsewhere.sqlite", root / "linked" / "memory.sqlite")
        env[config.ENV_DIR_OVERRIDE] = str(root / "linked")
    elif dir_kind == "project":
        (root / "cwd" / ".claude-memory").mkdir()
    return env


def refused_path(root: Path, dir_kind: str) -> Path:
    """The store file the refusing opener was given."""
    names = {"env": "store", "env_missing": "nowhere"}
    return root / names[dir_kind] / "memory.sqlite"


def d1_printable_refusal(stderr: str, refusal: str) -> str:
    """D1: the reference writes `bettermemory: {exc}` as it is, so a line
    break in the refusal makes its one line two; this build writes the
    line through `printable`, as `key_unreadable_line` does."""
    raw = refusal + "\n"
    assert stderr.endswith(raw), (stderr, raw)
    return stderr[: -len(raw)] + printable(refusal) + "\n"


def _case(config_kind: str, dir_kind: str, opener: str, migrate: str) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as d:
        root = Path(d).resolve()

        def scrub(text: str) -> str:
            return text.replace(str(root), "<root>")

        env = _layout(root, config_kind, dir_kind)
        calls: list[str] = []
        store = SimpleNamespace(close=lambda: calls.append("close"))

        def open_or_create(path: Path) -> object:
            calls.append("open " + scrub(str(path)))
            if opener == "key":
                raise KeyUnreadableError(
                    root / "keys" / "current.key",
                    PermissionError(13, "Permission denied"),
                )
            if opener == "refused":
                raise StoreRefusedError(path, REFUSED_WHY)
            if opener == "refused_break":
                raise StoreRefusedError(path, REFUSED_BREAK_WHY)
            if opener == "other":
                raise _OpenFailed("open failed")
            return store

        def migrate_at_open(got: object, cfg: object) -> None:
            assert got is store
            calls.append("migrate")
            if migrate == "line":
                sys.stderr.write(MIGRATED_LINE)
            if migrate == "raise":
                raise _HookFailed("hook failed")

        err = io.StringIO()
        sink = _Warnings()
        row: dict[str, Any] = {
            "config": config_kind,
            "dir": dir_kind,
            "opener": opener,
            "migrate": migrate,
        }
        with (
            contextlib.chdir(root / "cwd"),
            patch.dict(os.environ, env),
            patch.object(
                config,
                "default_config_path",
                return_value=root / "config" / "config.toml",
            ),
            patch.object(
                managed, "managed_config_path", return_value=root / "managed.toml"
            ),
            patch.object(config, "_DEPRECATED_KEY_WARNED_PATHS", set()),
            patch.object(Store, "open_or_create", side_effect=open_or_create),
            patch.object(_common, "migrate_at_open", side_effect=migrate_at_open),
            captured_by(
                logging.getLogger("bettermemory.config"), sink, logging.WARNING
            ),
            contextlib.redirect_stderr(err),
        ):
            if config.ENV_DIR_OVERRIDE not in env:
                os.environ.pop(config.ENV_DIR_OVERRIDE, None)
            try:
                ctx = _common.cli_context(migrate=migrate != "off")
            except SystemExit as exc:
                row["exit"] = exc.code
            except Exception as exc:  # noqa: BLE001 - pinned by class
                row["raised"] = type(exc).__name__
            else:
                assert ctx.store is store
                row["context"] = {
                    **text_field("directory", scrub(str(ctx.directory))),
                    "telemetry": ctx.config.telemetry.enabled,
                }
        row["calls"] = calls
        stderr = err.getvalue()
        corrected = stderr
        if opener.startswith("refused") and row.get("exit") == 1:
            why = REFUSED_WHY if opener == "refused" else REFUSED_BREAK_WHY
            store_path = refused_path(root, dir_kind)
            corrected = d1_printable_refusal(
                stderr, f"bettermemory: {store_path} is not opened: {why}"
            )
        row.update(text_field("stderr", scrub(corrected)))
        if corrected != stderr:
            row.update(text_field("reference", scrub(stderr)))
            row["difference"] = "D1"
        row["warnings"] = [scrub(m) for m in sink.messages]
        row["config_written"] = (
            CONFIGS[config_kind] is None and (root / "config" / "config.toml").is_file()
        )
        return row


def _recorder(telemetry: bool, given: str | None, triggered: str) -> dict[str, Any]:
    draws: list[int] = []

    def token_hex(n: int) -> str:
        draws.append(n)
        return TOKEN

    store: Any = object()
    cfg = config.Config()
    cfg.telemetry.enabled = telemetry
    ctx = _common.CliContext(config=cfg, directory=Path("/fixture"), store=store)
    kwargs: dict[str, Any] = {"attribution": "cli_fixture"}
    if given is not None:
        kwargs["session_id"] = given
    if triggered:
        kwargs["triggered_from"] = triggered
    with patch.object(session.secrets, "token_hex", token_hex):
        rec = _common.cli_recorder(ctx, **kwargs)
    assert rec.store is store
    return {
        "telemetry": telemetry,
        "given": given,
        "triggered": triggered,
        "draws": draws,
        "session_id": rec.session_id,
        "enabled": rec.enabled,
        "worktree_root": rec.worktree_root,
        "attribution": rec.attribution,
        "triggered_from": rec.triggered_from,
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    # Every config against every directory, through the open and a run
    # at open that writes its line.
    for config_kind in CONFIGS:
        for dir_kind in DIRS:
            rows.append(_case(config_kind, dir_kind, "ok", "line"))
    # Every opener against every run at open, over one config and one
    # directory, and a fresh config file with a store directory not made.
    for config_kind, dir_kind in (("telemetry_off", "env"), ("absent", "env_missing")):
        for opener in OPENERS:
            for migrate in MIGRATES:
                rows.append(_case(config_kind, dir_kind, opener, migrate))
    # A bundle and a linked file are refused whatever the opener and run.
    for dir_kind in ("bundle", "linked"):
        for opener, migrate in (("key", "raise"), ("other", "off")):
            rows.append(_case("absent", dir_kind, opener, migrate))
    recorders = [
        _recorder(telemetry, given, triggered)
        for telemetry in (True, False)
        for given in (None, "", "sess_given")
        for triggered in ("", "capture")
    ]
    header = {
        "cases": len(rows),
        "recorders": len(recorders),
        "configs": CONFIGS,
        "draw": TOKEN,
        "migrated_line": MIGRATED_LINE,
        "refused_why": REFUSED_WHY,
        "refused_break_why": REFUSED_BREAK_WHY,
        "stated_differences": STATED_DIFFERENCES,
    }
    return {
        "cli_context_posix.jsonl": jsonl(
            [header, *rows, *({"recorder": r} for r in recorders)]
        )
    }
