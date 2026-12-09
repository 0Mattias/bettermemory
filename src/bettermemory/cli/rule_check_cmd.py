"""`bettermemory rule-check` — Claude Code PreToolUse rule restatement.

Hook-facing, so the module carries the cmd suffix like its siblings
(`prompt_recall_cmd`, `session_start_cmd`). The logic lives in
`bettermemory.rule_check`.
"""

from __future__ import annotations

import argparse


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``rule-check`` subparser on the parent parser."""
    help_text = (
        "Restate stored owner rules before a tool call breaks them. "
        "Intended as a Claude Code PreToolUse hook target: reads the "
        "hook's stdin JSON (`session_id`, `cwd`, `tool_name`, "
        "`tool_input`). When the call would write a prose file (.md, "
        ".txt and kin) or a file outside the current worktree, and a "
        "memory in scope holds a rule line about where planning or "
        "documentation goes, it prints a PreToolUse `deny` whose reason "
        "restates those lines whole. Each target is paused once per "
        "session; repeating the identical call lets it through. Prints "
        "nothing otherwise. Disable with `[behavior] rule_check = false`. "
        "Always exits 0 so a hook misfire never blocks a tool call."
    )
    return sub.add_parser("rule-check", help=help_text, description=help_text)


def run(args: argparse.Namespace) -> None:
    """Dispatch handler for ``bettermemory rule-check``."""
    del args
    from ..rule_check import main as _main

    raise SystemExit(_main())
