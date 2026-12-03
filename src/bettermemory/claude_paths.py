"""Where Claude Code keeps its files on this host: one answer for `init`
and `doctor`.

Claude Code resolves its home-directory files from one variable.
``CLAUDE_CONFIG_DIR`` moves the configuration directory (``~/.claude``
otherwise), and with it the files bettermemory reads or patches there:
the user settings file, the installed plugins, and the global config,
which holds the user-scope MCP servers and the per-project registry
(``projects``, the local scope). Claude Code 2.1.296 to 2.1.309 resolve
them as follows (read from the bundled CLI; the names are the minified
ones of 2.1.309)::

    config home:   (CLAUDE_CONFIG_DIR ?? join(homedir(), ".claude")).normalize("NFC")   # Le
    userSettings:  join(<config home>, "settings.json")
    globalConfig:  getGlobalClaudeFile() -> V_():
                     <config home>/.config.json, when that legacy file is a
                       regular file and non-empty, or empty, writable and
                       with no .claude${suffix}.json beside it;
                     else join(CLAUDE_CONFIG_DIR || homedir(), `.claude${suffix}.json`)

where the suffix is ``-custom-oauth`` when ``CLAUDE_CODE_CUSTOM_OAUTH_URL``
is set and empty otherwise (a shipped build's environment is "prod"). So
with the variable set the global config sits inside the directory, not
beside it, and the settings file is the directory's own ``settings.json``.
Claude Code's environment-variable documentation says of the variable that
"all settings, session history, and plugins are stored under this path". A
reader or writer that assumed ``~/.claude.json`` and
``~/.claude/settings.json`` patched a file that Claude Code never reads and
checked files it ignores.

The variable's value is used as written, as Claude Code uses it (its
config home is the raw value): a ``~`` that reaches the process is not
expanded, so ``~/x`` names a directory called ``~`` under the working
directory, and a relative value is joined onto the working directory. A
shell expands an unquoted ``~`` before either program sees it. An empty
value is read as unset here.

The project files (``.mcp.json`` and ``.claude/settings*.json`` under the
directory Claude Code starts in) do not move with the variable.

Every function reads the environment and the home directory when called,
so a test that points ``HOME`` or ``CLAUDE_CONFIG_DIR`` at a scratch
directory moves every answer with it.

Ported from bettermemory 9.0's resolver of the same name (ENG-176),
trimmed to what the 8.0.x callers read.
"""

from __future__ import annotations

import os
import stat
import unicodedata
from pathlib import Path

#: The variable that moves Claude Code's configuration directory.
CLAUDE_CONFIG_DIR_ENV = "CLAUDE_CONFIG_DIR"
#: The variable whose presence renames the global config
#: (``.claude-custom-oauth.json``).
CUSTOM_OAUTH_URL_ENV = "CLAUDE_CODE_CUSTOM_OAUTH_URL"
#: The legacy global config an old install left in the configuration
#: directory, which Claude Code still reads first (`global_config_path`).
LEGACY_GLOBAL_CONFIG_NAME = ".config.json"
#: The settings file's name, in the configuration directory and in a
#: project's ``.claude`` directory.
SETTINGS_NAME = "settings.json"
#: The settings file kept out of git, beside `SETTINGS_NAME`.
LOCAL_SETTINGS_NAME = "settings.local.json"
#: The directory a project keeps its settings in, and the home directory's
#: default configuration directory.
CLAUDE_DIR_NAME = ".claude"
#: A project's MCP servers (the project scope).
PROJECT_MCP_NAME = ".mcp.json"


def _override(*, nfc: bool) -> Path | None:
    value = os.environ.get(CLAUDE_CONFIG_DIR_ENV)
    if not value:
        return None
    if nfc:
        value = unicodedata.normalize("NFC", value)
    return Path(value).absolute()


def config_dir() -> Path:
    """Claude Code's configuration directory: ``$CLAUDE_CONFIG_DIR`` when
    set (as written, NFC-normalised as Claude Code normalises its config
    home, and made absolute against the working directory), ``~/.claude``
    otherwise."""
    override = _override(nfc=True)
    if override is not None:
        return override
    return Path(unicodedata.normalize("NFC", str(Path.home() / CLAUDE_DIR_NAME)))


def oauth_suffix() -> str:
    """The suffix Claude Code puts in its global config's name:
    ``-custom-oauth`` when ``CLAUDE_CODE_CUSTOM_OAUTH_URL`` is set, empty
    otherwise."""
    return "-custom-oauth" if os.environ.get(CUSTOM_OAUTH_URL_ENV) else ""


def legacy_config_path() -> Path:
    """The legacy global config, ``.config.json`` in `config_dir`."""
    return config_dir() / LEGACY_GLOBAL_CONFIG_NAME


def global_config_path() -> Path:
    """The global config Claude Code reads (``getGlobalClaudeFile``): the
    legacy ``.config.json`` in `config_dir` when it is a regular file and
    either non-empty, or empty, writable by someone and with no
    ``.claude`` json beside it; otherwise ``.claude.json``
    (``.claude-custom-oauth.json`` under ``CLAUDE_CODE_CUSTOM_OAUTH_URL``)
    in ``$CLAUDE_CONFIG_DIR`` when the variable is set, in the home
    directory otherwise. Its ``mcpServers`` are the user scope and
    ``projects[<dir>].mcpServers`` the local scope."""
    override = _override(nfc=False)
    base = override if override is not None else Path.home()
    current = base / f".claude{oauth_suffix()}.json"
    legacy = legacy_config_path()
    try:
        found = os.stat(legacy)
    except (OSError, ValueError):
        return current
    if stat.S_ISREG(found.st_mode) and (
        found.st_size > 0 or (found.st_mode & 0o222 and not os.path.exists(current))
    ):
        return legacy
    return current


def user_settings_path() -> Path:
    """The user settings file, ``settings.json`` in `config_dir`."""
    return config_dir() / SETTINGS_NAME


def user_local_settings_path() -> Path:
    """``settings.local.json`` in `config_dir`, beside the user settings."""
    return config_dir() / LOCAL_SETTINGS_NAME


def plugins_dir() -> Path:
    """Where Claude Code installs plugins, ``plugins`` in `config_dir`."""
    return config_dir() / "plugins"


def project_settings_paths(project: Path) -> tuple[Path, Path]:
    """A project's shared and local settings files, in the order Claude
    Code layers them over the user's: ``.claude/settings.json``, then
    ``.claude/settings.local.json``."""
    base = project / CLAUDE_DIR_NAME
    return base / SETTINGS_NAME, base / LOCAL_SETTINGS_NAME


def project_mcp_path(project: Path) -> Path:
    """A project's MCP servers file, ``.mcp.json`` at its root."""
    return project / PROJECT_MCP_NAME


__all__ = [
    "CLAUDE_CONFIG_DIR_ENV",
    "CLAUDE_DIR_NAME",
    "CUSTOM_OAUTH_URL_ENV",
    "LEGACY_GLOBAL_CONFIG_NAME",
    "LOCAL_SETTINGS_NAME",
    "PROJECT_MCP_NAME",
    "SETTINGS_NAME",
    "config_dir",
    "global_config_path",
    "legacy_config_path",
    "oauth_suffix",
    "plugins_dir",
    "project_mcp_path",
    "project_settings_paths",
    "user_local_settings_path",
    "user_settings_path",
]
