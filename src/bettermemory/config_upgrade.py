"""The lines an 8.x release wrote into config.toml that 9.0 no longer reads.

8.x created config.toml with every setting spelled out at its default, so
every user of it has some eighteen lines for settings that left in 9.0.0,
none of them a choice, and the loader warns about each on every command
(`config._warn_removed_key`). `bettermemory migrate v8` comments them out
once it has imported the store, and only them: a line whose value is not
the default 8.x wrote is somebody's choice, stays, and keeps its warning,
which says what became of the setting.

The file is edited as text, a line at a time, so the user's comments, order
and spacing stay. The edit is used only when the edited text parses to the
old settings without the retired ones; any other file is left alone.
"""

from __future__ import annotations

import codecs
import os
import stat
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from . import config
from ._fsutil import atomic_write_bytes

__all__ = ["ConfigUpgrade", "plan"]

#: Every setting 9.0 removed that an 8.x default config spelled out, with
#: the value it was written at. No release wrote any of them at another.
WRITTEN_BY_8X: dict[tuple[str, str], object] = {
    ("behavior", "corroboration_boost"): False,
    ("behavior", "require_write_confirmation"): False,
    ("behavior", "rescue_expansion"): False,
    ("behavior", "endorsement_boost"): False,
    ("behavior", "outcome_demotion"): False,
    ("behavior", "standing_tier"): False,
    ("behavior", "full_tool_surface"): False,
    ("behavior", "curation_hint_threshold"): 5,
    ("behavior", "curation_hint_enabled"): True,
    ("behavior", "recall_in_project"): True,
    ("telemetry", "log_queries_verbatim"): False,
    ("telemetry", "max_bytes"): 10_000_000,
    ("consolidate", "auto_apply"): False,
    ("consolidate", "auto_apply_interval_hours"): 24.0,
    ("consolidate", "auto_apply_max_memories"): 500,
    ("proposals", "auto_propose"): False,
    ("proposals", "max_pending"): 20,
}

#: What a retired line starts with: it stays readable, and says why.
_RETIRED = "# not read since bettermemory 9.0.0: "
_BOM = codecs.BOM_UTF8


@dataclass(slots=True)
class ConfigUpgrade:
    """The edit of one config.toml, and what became of it."""

    path: Path
    #: The settings retired, as ``[section] key``, in the file's order.
    settings: list[str]
    before: bytes = field(repr=False)
    after: bytes = field(repr=False)
    written: bool = False
    #: Why the file was left as it was, when a run tried to write it.
    problem: str | None = None

    def quiet(self) -> None:
        """Take the retired settings as told: this process's loader names
        none of them again, since the caller's report does."""
        resolved = config._resolved_for_guard(self.path)
        for setting in self.settings:
            section, key = setting.removeprefix("[").split("] ", 1)
            config._DEPRECATED_KEY_WARNED_PATHS.add(
                config._removed_guard(resolved, section, key)
            )

    def write(self) -> None:
        """Write the edited file in the old one's place, its mode kept and
        a symbolic link followed, unless it changed since it was read. A
        file that cannot be written is left and `problem` says why: the
        settings it names are harmless, so no caller fails over it."""
        target = Path(os.path.realpath(self.path))
        try:
            if target.read_bytes() != self.before:
                self.problem = "it changed while the migration ran"
                return
            mode = stat.S_IMODE(target.stat().st_mode)
            atomic_write_bytes(target, self.after, mode_before_rename=mode)
        except OSError as exc:
            self.problem = exc.strerror or type(exc).__name__
            return
        self.written = True

    def to_dict(self) -> dict[str, Any]:
        return {
            "path": str(self.path),
            "settings": list(self.settings),
            "written": self.written,
            "problem": self.problem,
        }

    def render_text(self) -> str:
        """The report's line."""
        n = len(self.settings)
        lines = (
            f"{n} line{'' if n == 1 else 's'} 8.x wrote in {self.path} for "
            "settings 9.0.0 no longer reads"
        )
        if self.written:
            return f"{lines}, commented out"
        if self.problem is not None:
            return f"{lines}, left as they are: {self.problem}"
        return f"{lines}, to be commented out"


def _table(line: str) -> str | None:
    """The table a ``[name]`` line opens; None for any other line."""
    header = line.partition("#")[0].strip()
    if header[:1] != "[" or header[-1:] != "]":
        return None
    return header[1:-1].strip()


def _same(value: object, default: object) -> bool:
    """Equal and of one type: ``1`` is not the ``true`` 8.x wrote."""
    return type(value) is type(default) and value == default


def _without(
    data: dict[str, Any], retired: set[tuple[str, str]], emptied: set[str]
) -> dict[str, Any]:
    """`data` less the retired settings and the removed sections they emptied."""
    return {
        section: (
            {k: v for k, v in table.items() if (section, k) not in retired}
            if isinstance(table, dict)
            else table
        )
        for section, table in data.items()
        if section not in emptied
    }


def plan(path: Path) -> ConfigUpgrade | None:
    """The edit `path` needs; None when it holds no such line, is not
    there, does not parse, or is written in a shape the edit cannot make
    exactly (a dotted key, an inline table)."""
    try:
        before = path.read_bytes()
        # A byte-order mark is read past, as the loader does, and kept.
        mark = _BOM if before.startswith(_BOM) else b""
        text = before.removeprefix(mark).decode("utf-8")
        data = tomllib.loads(text)
    except (OSError, ValueError):
        return None
    retired = {
        (section, key)
        for (section, key), default in WRITTEN_BY_8X.items()
        if isinstance(data.get(section), dict)
        and _same(data[section].get(key), default)
    }
    if not retired:
        return None
    emptied = {
        section
        for section in config._REMOVED_SECTIONS
        if data.get(section) and all((section, key) in retired for key in data[section])
    }
    settings: list[str] = []
    lines = text.split("\n")
    section = ""
    for at, line in enumerate(lines):
        table = _table(line)
        if table is not None:
            section = table
            if section in emptied:
                lines[at] = _RETIRED + line
            continue
        key, equals, _value = line.partition("=")
        if equals and (section, key.strip()) in retired:
            lines[at] = _RETIRED + line
            settings.append(f"[{section}] {key.strip()}")
    after = "\n".join(lines)
    try:
        read = tomllib.loads(after)
    except tomllib.TOMLDecodeError:
        return None
    if read != _without(data, retired, emptied) or len(settings) != len(retired):
        return None
    return ConfigUpgrade(path, settings, before, mark + after.encode("utf-8"))
