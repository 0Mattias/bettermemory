"""Validate the Claude Code plugin manifests at the repo root.

The plugin scaffold is documentation/distribution rather than runtime
code — Python doesn't import any of it. But it ships in the repo, and
a malformed manifest or a version drift between `pyproject.toml`,
`.claude-plugin/marketplace.json`, and `plugin/.claude-plugin/plugin.json`
would break a real install. These tests are cheap and catch the typos
before they become a user-visible "the plugin won't enable" report.

A note on layout: the repo root carries `.claude-plugin/marketplace.json`
(declaring the repo as a plugin marketplace) plus a `plugin/`
subdirectory with the actual plugin (`.claude-plugin/plugin.json`,
`.mcp.json`, `skills/`, `README.md`). The marketplace points at
`./plugin` as the plugin source. Putting the plugin in a subdirectory
keeps `.mcp.json` from being auto-loaded as a project-scoped MCP
config when working *in* the bettermemory repo itself.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

# Repo root is two parents up from this test file (tests/test_plugin.py).
REPO_ROOT = Path(__file__).resolve().parent.parent

MARKETPLACE_PATH = REPO_ROOT / ".claude-plugin" / "marketplace.json"
PLUGIN_PATH = REPO_ROOT / "plugin"
PLUGIN_MANIFEST_PATH = PLUGIN_PATH / ".claude-plugin" / "plugin.json"
PLUGIN_MCP_PATH = PLUGIN_PATH / ".mcp.json"
PLUGIN_SKILL_PATH = PLUGIN_PATH / "skills" / "bettermemory" / "SKILL.md"
PLUGIN_README_PATH = PLUGIN_PATH / "README.md"
PLUGIN_HOOKS_PATH = PLUGIN_PATH / "hooks" / "hooks.json"
PYPROJECT_PATH = REPO_ROOT / "pyproject.toml"


def _load_pyproject_version() -> str:
    """Read `[project].version` from pyproject.toml. Pin a tomllib
    import rather than a third-party parser — Python 3.11+ has it
    in stdlib, and the project's `requires-python` is already 3.11."""
    import tomllib

    with PYPROJECT_PATH.open("rb") as fh:
        data = tomllib.load(fh)
    return data["project"]["version"]


# ---------------------------------------------------------------------------
# File existence — the plugin scaffold is a small set of files and
# every one is load-bearing. A missing one breaks the install.
# ---------------------------------------------------------------------------


def test_marketplace_json_exists() -> None:
    assert MARKETPLACE_PATH.exists(), (
        f"marketplace manifest is missing at {MARKETPLACE_PATH.relative_to(REPO_ROOT)}"
    )


def test_plugin_manifest_exists() -> None:
    assert PLUGIN_MANIFEST_PATH.exists(), (
        f"plugin manifest is missing at {PLUGIN_MANIFEST_PATH.relative_to(REPO_ROOT)}"
    )


def test_plugin_mcp_config_exists() -> None:
    assert PLUGIN_MCP_PATH.exists(), (
        f".mcp.json is missing from the plugin at "
        f"{PLUGIN_MCP_PATH.relative_to(REPO_ROOT)} — the plugin would "
        f"install but not register the MCP server"
    )


def test_plugin_skill_exists() -> None:
    assert PLUGIN_SKILL_PATH.exists(), (
        f"SKILL.md is missing at {PLUGIN_SKILL_PATH.relative_to(REPO_ROOT)} — "
        f"users would get the MCP tools but no system-prompt policy"
    )


def test_plugin_readme_exists() -> None:
    assert PLUGIN_README_PATH.exists()


# ---------------------------------------------------------------------------
# JSON validity — argparse for the plugin manifest. A trailing comma
# or smart quote here breaks the install.
# ---------------------------------------------------------------------------


def test_marketplace_json_is_valid_json() -> None:
    json.loads(MARKETPLACE_PATH.read_text(encoding="utf-8"))


def test_plugin_manifest_is_valid_json() -> None:
    json.loads(PLUGIN_MANIFEST_PATH.read_text(encoding="utf-8"))


def test_plugin_mcp_config_is_valid_json() -> None:
    json.loads(PLUGIN_MCP_PATH.read_text(encoding="utf-8"))


# ---------------------------------------------------------------------------
# Manifest schema — minimum required fields per Claude Code plugin docs.
# ---------------------------------------------------------------------------


def test_marketplace_lists_the_bettermemory_plugin() -> None:
    """The marketplace must enumerate the plugin under a recognizable
    name and point at the `plugin/` source. Without the source pointer,
    `/plugin install bettermemory@bettermemory` would 404 the plugin
    inside the marketplace."""
    data = json.loads(MARKETPLACE_PATH.read_text(encoding="utf-8"))
    assert data["name"] == "bettermemory"
    plugins = data.get("plugins", [])
    assert len(plugins) >= 1
    bm = next((p for p in plugins if p.get("name") == "bettermemory"), None)
    assert bm is not None, "marketplace must list a plugin named `bettermemory`"
    # Source must point at the plugin directory; relative paths are
    # resolved relative to the marketplace's own location.
    assert bm.get("source") in ("./plugin", "plugin"), (
        f"unexpected plugin source {bm.get('source')!r} — expected './plugin'"
    )
    assert bm.get("description"), "plugin description must be non-empty"


def test_plugin_manifest_has_required_fields() -> None:
    """Per Claude Code docs the manifest needs `name` + `version`
    minimum; the schema's `description`, `author`, `license`, and
    `homepage` are conventional but not strictly required. We assert
    the conventional set so a sloppy update doesn't ship without
    them."""
    data = json.loads(PLUGIN_MANIFEST_PATH.read_text(encoding="utf-8"))
    for key in ("name", "version", "description", "author", "license", "homepage"):
        assert key in data, f"plugin.json missing required field: {key!r}"
    assert data["name"] == "bettermemory"
    assert data["license"] == "MIT"


def test_plugin_mcp_config_registers_bettermemory_under_canonical_name() -> None:
    """The MCP server entry name becomes the prefix on the model's
    tool names (`mcp__bettermemory__memory_search`, etc.). Renaming
    this key is a breaking change for any consumer that hard-codes
    tool names — pin it. The shape includes `type/command/args/env`
    to match what Claude Code's own `claude mcp add` writes."""
    data = json.loads(PLUGIN_MCP_PATH.read_text(encoding="utf-8"))
    assert "mcpServers" in data
    servers = data["mcpServers"]
    assert "bettermemory" in servers, (
        "plugin .mcp.json must register the server under the key "
        "`bettermemory` so tool names match what users on the manual "
        "install path see"
    )
    entry = servers["bettermemory"]
    assert entry.get("type") == "stdio"
    assert entry["command"] == "uvx"
    assert entry["args"] == ["--from", "bettermemory>=8,<9", "bettermemory"]
    assert isinstance(entry.get("env"), dict)


# ---------------------------------------------------------------------------
# Version sync — the same number lives in three places. They must agree
# at release time, otherwise the marketplace lists a different version
# than the published wheel.
# ---------------------------------------------------------------------------


def test_plugin_manifest_version_matches_pyproject() -> None:
    """`pyproject.toml` is the single source of truth for the package
    version. The plugin manifest carries its own version field for
    Claude Code's internal versioning; if they diverge, users on the
    plugin path would see a different reported version than `pip show`
    or `bettermemory --version`. Keep them in lockstep."""
    pyproject_v = _load_pyproject_version()
    manifest_v = json.loads(PLUGIN_MANIFEST_PATH.read_text(encoding="utf-8"))["version"]
    assert manifest_v == pyproject_v, (
        f"plugin/.claude-plugin/plugin.json version ({manifest_v!r}) "
        f"does not match pyproject.toml version ({pyproject_v!r}). "
        f"Bump both at release time."
    )


def test_marketplace_version_matches_pyproject() -> None:
    """Same idea for the marketplace's metadata.version — surfaced in
    the listing UI and in `claude mcp list` output."""
    pyproject_v = _load_pyproject_version()
    market = json.loads(MARKETPLACE_PATH.read_text(encoding="utf-8"))
    market_v = market.get("metadata", {}).get("version")
    assert market_v == pyproject_v, (
        f".claude-plugin/marketplace.json metadata.version ({market_v!r}) "
        f"does not match pyproject.toml version ({pyproject_v!r}). "
        f"Bump both at release time."
    )


# ---------------------------------------------------------------------------
# SKILL.md — frontmatter shape + content sanity.
# ---------------------------------------------------------------------------


def test_skill_has_frontmatter_with_name_and_description() -> None:
    """Skills require YAML frontmatter at the top with `name` and
    `description`. The description is what tells the model when to load
    the skill — an empty or missing description is a silent failure
    (the skill exists but is never invoked)."""
    body = PLUGIN_SKILL_PATH.read_text(encoding="utf-8")
    assert body.startswith("---\n"), (
        "SKILL.md must start with a `---` frontmatter delimiter"
    )
    # Hand-parse the frontmatter rather than depend on a YAML library
    # (this test would otherwise need to import pyyaml unnecessarily;
    # the frontmatter is small and well-formed enough for a regex-free
    # walk).
    end = body.find("\n---\n", 4)
    assert end > 0, "SKILL.md frontmatter is unterminated"
    fm = body[4:end]
    assert "name:" in fm
    assert "description:" in fm
    # Description is what the model uses to triage; long-enough to be
    # a useful trigger but short enough to fit alongside other skills'
    # descriptions in the available-skills list.
    desc_line = next(
        (line for line in fm.splitlines() if line.startswith("description:")),
        None,
    )
    assert desc_line is not None
    description = desc_line.split(":", 1)[1].strip()
    assert len(description) >= 80, (
        f"skill description is suspiciously short ({len(description)} chars) "
        f"— the model needs enough text to know when to load this skill"
    )


def test_skill_mentions_load_bearing_tools() -> None:
    """A skill that doesn't enumerate the tools the user is supposed to
    invoke is just a vibes document. Pin the names so a refactor that
    drops one shows up here."""
    body = PLUGIN_SKILL_PATH.read_text(encoding="utf-8")
    for tool in (
        "memory_search",
        "memory_write",
        "memory_show",
        "memory_verify",
        "memory_record_use",
        "memory_scope_overview",
    ):
        assert tool in body, (
            f"skill body should reference the {tool!r} tool — without it "
            f"the model has no anchor to call the right thing"
        )


@pytest.mark.parametrize(
    "phrase",
    [
        # The opt-in policy is the whole reason the project exists.
        "OPT-IN retrieval",
        # The transparency requirement — without this the skill is
        # incomplete.
        "transparency",
        # The verification obligation — separates "use stale memory" from
        # "spot-check stale memory."
        "verify",
    ],
)
def test_skill_carries_load_bearing_phrases(phrase: str) -> None:
    body = PLUGIN_SKILL_PATH.read_text(encoding="utf-8").lower()
    assert phrase.lower() in body, (
        f"skill is missing the load-bearing phrase {phrase!r}"
    )


# ---------------------------------------------------------------------------
# Stop hook — wired so memory_audit_turn fires at end-of-turn for plugin
# users without manual settings.json edits.
# ---------------------------------------------------------------------------


def test_plugin_ships_stop_hook() -> None:
    """The 2.1 release shipped `memory_audit_turn` for silent-miss
    telemetry but didn't ship the Stop hook that fires it. Without
    the hook, the audit was opt-in-on-top-of-opt-in — the model had
    to choose to call it AND the user had to manually wire
    settings.json. The plugin now ships hooks/hooks.json declaring
    the Stop binding so plugin install is enough."""
    assert PLUGIN_HOOKS_PATH.exists(), (
        f"plugin hooks manifest missing at {PLUGIN_HOOKS_PATH.relative_to(REPO_ROOT)}"
    )


def test_stop_hook_calls_audit_turn() -> None:
    """The Stop binding must invoke `bettermemory audit-turn`. Pin
    the exact command so a rename of the CLI subcommand or the hook
    config shape shows up here, not as a silent telemetry regression
    when users next install the plugin."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    assert "hooks" in body, "missing top-level 'hooks' key"
    assert "Stop" in body["hooks"], "Stop event binding missing"
    stop_entries = body["hooks"]["Stop"]
    assert stop_entries, "Stop entry list is empty"
    # Find the command-form hook.
    command_hooks = [
        h
        for entry in stop_entries
        for h in entry.get("hooks", [])
        if h.get("type") == "command"
    ]
    assert command_hooks, "no command-form hook under Stop"
    matched = [
        h for h in command_hooks if "bettermemory audit-turn" in h.get("command", "")
    ]
    assert matched, (
        f"none of the Stop command hooks call `bettermemory audit-turn`; "
        f"got: {[h.get('command') for h in command_hooks]}"
    )


@pytest.mark.parametrize("shell_name", ["sh", "bash", "pwsh", "powershell"])
def test_hook_launcher_passes_the_package_range_and_ignores_failure(
    shell_name: str, tmp_path: Path
) -> None:
    if sys.platform == "win32" and shell_name in ("sh", "bash"):
        pytest.skip("the shell on PATH may be a WSL launcher")
    shell = shutil.which(shell_name)
    if shell is None:
        pytest.skip(f"{shell_name} unavailable")
    # Print the launcher's actual arguments, then return the CLI's usage-error status.
    launcher = tmp_path / "launcher.py"
    launcher.write_text(
        "import json, sys\nprint(json.dumps(sys.argv[1:]))\nsys.exit(2)\n"
    )
    powershell = shell_name in ("pwsh", "powershell")
    program = ("& " if powershell else "") + f'"{sys.executable}" "{launcher}"'
    shell_args = ["-NoProfile", "-NonInteractive", "-Command"] if powershell else ["-c"]
    hooks = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))["hooks"]
    expected = {
        "Stop": ["audit-turn", "--quiet"],
        "SessionStart": ["session-start"],
        "UserPromptSubmit": ["prompt-recall"],
        "PreToolUse": ["rule-check"],
        "PostToolUse": ["external-check"],
    }
    assert set(hooks) == set(expected)
    for event, args in expected.items():
        [entry] = hooks[event]
        [hook] = entry["hooks"]
        command = hook["command"]
        assert command.startswith("uvx ")
        run = subprocess.run(
            [shell, *shell_args, program + command[len("uvx") :]],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert run.returncode == 0, run.stderr
        assert json.loads(run.stdout) == [
            "--from",
            "bettermemory>=8,<9",
            "bettermemory",
            *args,
        ]


def test_stop_hook_has_reasonable_timeout() -> None:
    """The hook fires on every Stop event. A missing or huge timeout
    would block turn completion if the CLI ever wedged. Pin a
    sub-minute upper bound to lock in the principle — hooks must not
    visibly block."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    command_hooks = [
        h
        for entry in body["hooks"]["Stop"]
        for h in entry.get("hooks", [])
        if h.get("type") == "command"
    ]
    for hook in command_hooks:
        timeout = hook.get("timeout")
        assert timeout is not None, f"Stop hook is missing a timeout field: {hook!r}"
        assert 0 < timeout <= 60, (
            f"Stop hook timeout {timeout!r} is outside the 1..60s window "
            f"— hooks must not visibly block turn completion"
        )


# ---------------------------------------------------------------------------
# SessionStart hook — the memory hint a fresh session opens with.
#
# A SessionStart hook's stdout is one of the three (with UserPromptSubmit
# and UserPromptExpansion) that Claude Code injects into the model's
# context rather than routing to the debug log. That is the whole feature:
# `bettermemory session-start` prints the per-scope counts, so the model
# starts every conversation knowing what is stored instead of spending a
# `memory_scope_overview` call to find out — or, far more often, never
# finding out, since retrieval is opt-in and, between prompts the recall
# hook's high bar doesn't fire on, nothing prompts it.
#
# The matcher is the failure mode worth guarding. Per the Claude Code
# hooks reference, SessionStart's matcher values are `startup`, `resume`,
# `clear`, `compact`, and `fork`, and an omitted / empty / `"*"` matcher
# means "match all". A matcher naming an event that does not exist would
# ship a feature that never fires, with every test in this file green — so
# the assertion below refuses anything outside the documented set rather
# than merely requiring the key to be present.
# ---------------------------------------------------------------------------

# The five documented SessionStart matcher values (Claude Code hooks
# reference). Omitting the matcher — which this manifest does — is
# equivalent to listing all five, and stays correct if a sixth is ever
# added; `clear` and `compact` in particular have just discarded the
# context this hook supplies, which is when re-injecting it matters most.
_SESSION_START_MATCHERS = frozenset({"startup", "resume", "clear", "compact", "fork"})


def test_plugin_ships_session_start_hook() -> None:
    """The SessionStart binding exists and calls the right subcommand.

    Pin the exact subcommand: a rename would otherwise degrade silently
    into "the hook runs, argparse exits 2, `; exit 0` swallows it" — a
    feature that ships and never fires."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    assert "SessionStart" in body["hooks"], "SessionStart event binding missing"
    entries = body["hooks"]["SessionStart"]
    assert entries, "SessionStart entry list is empty"
    command_hooks = [
        h
        for entry in entries
        for h in entry.get("hooks", [])
        if h.get("type") == "command"
    ]
    assert command_hooks, "no command-form hook under SessionStart"
    matched = [
        h for h in command_hooks if "bettermemory session-start" in h.get("command", "")
    ]
    assert matched, (
        f"none of the SessionStart command hooks call `bettermemory "
        f"session-start`; got: {[h.get('command') for h in command_hooks]}"
    )
    # `; exit 0` is why an older published wheel without the subcommand
    # (argparse exits 2) can't surface as a hook-error banner.
    for hook in matched:
        assert "; exit 0" in hook["command"], (
            f"SessionStart hook drops the `; exit 0` guard: {hook['command']!r}"
        )


def test_session_start_matcher_is_omitted_or_documented() -> None:
    """A matcher outside the documented set means the hook never fires.

    Omission is the deliberate choice here (it means "match all"), so the
    assertion accepts an absent/empty/`"*"` matcher and otherwise requires
    every named value to be one Claude Code actually emits."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    for entry in body["hooks"]["SessionStart"]:
        matcher = entry.get("matcher")
        if matcher is None or matcher in {"", "*"}:
            continue
        assert isinstance(matcher, str), f"matcher must be a string: {matcher!r}"
        named = {part.strip() for part in matcher.replace(",", "|").split("|")}
        unknown = named - _SESSION_START_MATCHERS
        assert not unknown, (
            f"SessionStart matcher names {sorted(unknown)}, which Claude Code "
            f"never emits — the hook would ship and never fire. Valid values: "
            f"{sorted(_SESSION_START_MATCHERS)}, or omit the field to match all."
        )


def test_session_start_hook_has_reasonable_timeout() -> None:
    """This hook blocks session OPEN, where latency is visible to the
    user in a way the Stop hook's isn't. Same sub-minute ceiling."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    command_hooks = [
        h
        for entry in body["hooks"]["SessionStart"]
        for h in entry.get("hooks", [])
        if h.get("type") == "command"
    ]
    for hook in command_hooks:
        timeout = hook.get("timeout")
        assert timeout is not None, (
            f"SessionStart hook is missing a timeout field: {hook!r}"
        )
        assert 0 < timeout <= 60, (
            f"SessionStart hook timeout {timeout!r} is outside the 1..60s "
            f"window — hooks must not visibly block session open"
        )


# ---------------------------------------------------------------------------
# UserPromptSubmit hook — score-gated recall at prompt time (3.41.0).
#
# The second of the stdout-injecting events. `bettermemory prompt-recall`
# runs the same silent-miss predicate the Stop hook audits with and prints
# a one-hit pointer block only on the ~2% of prompts that clear it; empty
# stdout — the common case — adds nothing to context. The four guards
# below mirror the SessionStart set: exact-subcommand pin, `; exit 0`,
# matcher discipline, timeout window. UserPromptSubmit differs from
# SessionStart on the matcher axis — the hooks reference defines NO
# matcher values for it at all — so where the SessionStart guard checks
# names against a documented set, this one refuses any named matcher
# outright: a matcher here means someone assumed semantics Claude Code
# doesn't implement, and the hook would fire anyway (or never), neither
# of them what the author intended.
# ---------------------------------------------------------------------------


def test_plugin_ships_prompt_recall_hook() -> None:
    """The UserPromptSubmit binding exists and calls the right
    subcommand, with the `; exit 0` guard that keeps an older published
    wheel (argparse exit 2) from surfacing as a hook-error banner on
    every single prompt — the same degradation the SessionStart pin
    guards, but per-prompt instead of per-session."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    assert "UserPromptSubmit" in body["hooks"], "UserPromptSubmit event binding missing"
    entries = body["hooks"]["UserPromptSubmit"]
    assert entries, "UserPromptSubmit entry list is empty"
    command_hooks = [
        h
        for entry in entries
        for h in entry.get("hooks", [])
        if h.get("type") == "command"
    ]
    assert command_hooks, "no command-form hook under UserPromptSubmit"
    matched = [
        h for h in command_hooks if "bettermemory prompt-recall" in h.get("command", "")
    ]
    assert matched, (
        f"none of the UserPromptSubmit command hooks call `bettermemory "
        f"prompt-recall`; got: {[h.get('command') for h in command_hooks]}"
    )
    for hook in matched:
        assert "; exit 0" in hook["command"], (
            f"UserPromptSubmit hook drops the `; exit 0` guard: {hook['command']!r}"
        )


def test_prompt_recall_matcher_is_omitted() -> None:
    """UserPromptSubmit defines no matcher values in the hooks
    reference, so the only correct shapes are absent / empty / `"*"`.
    A named matcher would encode semantics the event doesn't have."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    for entry in body["hooks"]["UserPromptSubmit"]:
        matcher = entry.get("matcher")
        assert matcher is None or matcher in {"", "*"}, (
            f"UserPromptSubmit entry names a matcher {matcher!r}, but the "
            f"event defines no matcher values — omit the field"
        )


def test_prompt_recall_hook_has_tight_timeout() -> None:
    """This hook sits between the user pressing enter and the model
    seeing the prompt — the most latency-sensitive seat of the three
    hooks. The manifest grants it the TIGHTEST budget: the sub-minute
    principle of the other two, plus a 15s ceiling of its own so a
    wedged resolve can't hold every prompt for half a minute."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    command_hooks = [
        h
        for entry in body["hooks"]["UserPromptSubmit"]
        for h in entry.get("hooks", [])
        if h.get("type") == "command"
    ]
    for hook in command_hooks:
        timeout = hook.get("timeout")
        assert timeout is not None, (
            f"UserPromptSubmit hook is missing a timeout field: {hook!r}"
        )
        assert 0 < timeout <= 15, (
            f"UserPromptSubmit hook timeout {timeout!r} is outside the "
            f"1..15s window — this hook blocks every prompt submission"
        )


# ---------------------------------------------------------------------------
# server.json — the MCP registry publish manifest.
#
# Three separate copies of the same facts (two version fields, the server
# name, and the `mcp-name:` ownership token in README.md) have to agree, and
# each disagreement fails in its own way at publish time rather than here:
#   - a stale version  -> the registry validates ownership against
#     pypi.org/pypi/bettermemory/<version>/json and 404s or reads a README
#     without the token;
#   - a name/token mismatch -> ownership validation fails outright;
#   - the wrong namespace case -> 403 before ownership is even checked, since
#     the GitHub grant is built from the login verbatim (`0Mattias`) and
#     matched with a case-sensitive prefix.
# The repo already learned the version-drift lesson once with
# marketplace.json; this is the same guard for the same reason.
# ---------------------------------------------------------------------------

SERVER_JSON_PATH = REPO_ROOT / "server.json"
README_PATH = REPO_ROOT / "README.md"


def test_server_json_versions_match_pyproject() -> None:
    """Both version fields track the release version. The release flow bumps
    pyproject; without this guard server.json silently advertises a stale
    version to the registry."""
    pyproject_v = _load_pyproject_version()
    server = json.loads(SERVER_JSON_PATH.read_text(encoding="utf-8"))
    assert server.get("version") == pyproject_v, (
        f"server.json version ({server.get('version')!r}) does not match "
        f"pyproject.toml ({pyproject_v!r}). Bump both at release time."
    )
    pkg_v = server["packages"][0].get("version")
    assert pkg_v == pyproject_v, (
        f"server.json packages[0].version ({pkg_v!r}) does not match "
        f"pyproject.toml ({pyproject_v!r}). Bump both at release time."
    )


def test_server_json_name_matches_readme_ownership_token() -> None:
    """The registry proves PyPI ownership by finding `mcp-name: <name>` in the
    published long description (README.md). The two must be byte-identical,
    including namespace case."""
    server = json.loads(SERVER_JSON_PATH.read_text(encoding="utf-8"))
    name = server["name"]
    readme = README_PATH.read_text(encoding="utf-8")
    token = f"mcp-name: {name}"
    assert token in readme, (
        f"README.md is missing the ownership token {token!r}. The MCP registry "
        f"reads it out of the PyPI long description; without it, publish fails "
        f"ownership validation."
    )
    # The token must not be glued to a trailing server-name character, or the
    # registry's boundary check rejects it. `-->` is explicitly allowed.
    rest = readme.split(token, 1)[1]
    assert (
        rest[:1] == ""
        or not (rest[0].isalnum() or rest[0] in "._-/")
        or rest.startswith(("-->", "--!>"))
    ), f"the {token!r} token is glued to {rest[:6]!r}; it needs a boundary"


def test_server_json_description_fits_registry_schema() -> None:
    """The published server.schema.json caps `description` at 100 chars. A
    longer one is rejected by the registry API before auth or ownership runs,
    so keep the prose in the README."""
    server = json.loads(SERVER_JSON_PATH.read_text(encoding="utf-8"))
    desc = server.get("description", "")
    assert 1 <= len(desc) <= 100, (
        f"server.json description is {len(desc)} chars; the registry schema "
        f"allows 1..100. Shorten it — the README carries the long form."
    )


# ---------------------------------------------------------------------------
# PreToolUse hook: stored owner rules restated at the tool call (ENG-430).
# ---------------------------------------------------------------------------


def test_pretooluse_hook_binds_rule_check_to_the_writing_tools() -> None:
    """The binding calls `bettermemory rule-check`, keeps the `; exit 0`
    guard, carries a short timeout (it sits in front of a tool call),
    and names exactly the tools that can write a file, so every other
    call never starts the process."""
    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    [entry] = body["hooks"]["PreToolUse"]
    assert set(entry["matcher"].split("|")) == {
        "Write",
        "Edit",
        "MultiEdit",
        "NotebookEdit",
        "Bash",
    }
    [hook] = entry["hooks"]
    assert hook["type"] == "command"
    assert "bettermemory rule-check" in hook["command"]
    assert hook["command"].rstrip().endswith("; exit 0")
    assert 0 < hook["timeout"] <= 10


# ---------------------------------------------------------------------------
# PostToolUse hook: memories written after outside content are labeled.
# ---------------------------------------------------------------------------


def test_posttooluse_hook_binds_external_check_to_the_memory_writers() -> None:
    """The binding calls `bettermemory external-check`, keeps the
    `; exit 0` guard and a short timeout, and its matcher selects
    bettermemory's three writing tools under the server names Claude
    Code gives them, and nothing else."""
    import re

    body = json.loads(PLUGIN_HOOKS_PATH.read_text(encoding="utf-8"))
    [entry] = body["hooks"]["PostToolUse"]
    matcher = re.compile(entry["matcher"])
    for name in (
        "mcp__bettermemory__memory_write",
        "mcp__bettermemory__memory_write_confirm",
        "mcp__plugin_bettermemory_bettermemory__memory_update",
    ):
        assert matcher.fullmatch(name), name
    for name in (
        "mcp__bettermemory__memory_search",
        "mcp__bettermemory__memory_show",
        "mcp__other__memory_write",
        "WebFetch",
    ):
        assert not matcher.fullmatch(name), name
    [hook] = entry["hooks"]
    assert hook["type"] == "command"
    assert "bettermemory external-check" in hook["command"]
    assert hook["command"].rstrip().endswith("; exit 0")
    assert 0 < hook["timeout"] <= 10
