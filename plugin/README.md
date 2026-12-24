# bettermemory: Claude Code plugin

Memory for Claude Code, with a session brief, recall on each prompt, and
a word on the hit when a file a memory names is gone. This is the
plugin for [bettermemory](https://github.com/0Mattias/bettermemory).

It adds the MCP server ([`.mcp.json`](.mcp.json)), the memory policy as
a skill ([`skills/bettermemory/SKILL.md`](skills/bettermemory/SKILL.md)),
and hooks on four events ([`hooks/hooks.json`](hooks/hooks.json)). The
SessionStart hook prints your rules and the project's current values
whole; the UserPromptSubmit hook prints pointers, never bodies.
All of them run the plugin's own version of bettermemory. A hook that
cannot run (no `uvx`, no network on first use) shows as a failed hook
and never blocks the turn.

- SessionStart: the session brief, in at most 6,000 characters: every rule
  that applies in the project, the project's current values (the memories
  in a `key:` scope), then up to eight recent memories by their first
  sentences. `[behavior] session_brief = false` turns it off.
- UserPromptSubmit: up to three pointers to this project's memories
  that match the prompt. `[behavior] prompt_recall` takes `project`
  (the default), `everywhere` or `off`.
- Stop: settles what the turn showed and used. With
  `[capture] stop_checkpoint = true` in `config.toml`, it also asks the
  model to save what each 12,000 tokens of conversation established;
  `bettermemory capture review` and `capture undo` manage the batches.
- PreToolUse: before a call that writes a prose file or a file outside
  the worktree, the stored rules on where such files go are shown to the
  model once, and the repeated call goes through. Before a call that
  reads outside content (the web, another MCP server), it notes that the
  session has read some, which labels a memory written afterwards.

## Install

```text
/plugin marketplace add 0Mattias/bettermemory
/plugin install bettermemory@bettermemory
```

Requires [`uv`](https://docs.astral.sh/uv/) on `$PATH`; `uvx` fetches
bettermemory from PyPI on first run. To use an installed binary
instead, run `uv tool install bettermemory` and set
`"command": "bettermemory"` and `"args": []` in `.mcp.json`. The hooks
in `hooks/hooks.json` still call `uvx`.

Coming from 8.x: quit every Claude Code session, then in a terminal
update the plugin and import the old store, once, and start Claude Code
again. What a version 8 session writes after the import stays in the old
files.

```sh
claude plugin marketplace update bettermemory
claude plugin update bettermemory@bettermemory
uvx bettermemory@latest migrate v8
```

`@latest` matters: a plain `uvx bettermemory` can run the 8.x it kept,
which has no `migrate v8`. For a release candidate, name the plugin's
version in its place (`uvx bettermemory==X migrate v8`). Until the
import has finished the server refuses to start beside the old files and
says why; one that was stopped is finished by running it again.

## Verify

Ask the model "what memory tools do you have?"; you should see tools
with the `mcp__bettermemory__` prefix. Then try "remember that I prefer
hands-on tutorials with runnable code". The model calls `memory_write`
with `category="user-inference"`, answers the write review that comes
back, and re-sends. The record then lands in
`~/.claude-memory/memory.sqlite`; you are not asked to confirm.

## Troubleshooting

```sh
uvx bettermemory@latest --version
uvx bettermemory@latest status
```

`--version` shows the package runs; `status` names the store and says
whether its daemon is up. If the tools still do not appear, run
`uvx bettermemory@latest` by hand and read what it prints.
`uvx bettermemory@latest health` says whether the Stop hook's settlement
telemetry is landing (`telemetry_coverage`).

## Uninstall

Run `uvx bettermemory@latest down` first to stop the daemon, then:

```text
/plugin uninstall bettermemory@bettermemory
```

This removes the server registration, the skill and the hooks.
Memories on disk (`~/.claude-memory/`) are not touched.

## Other clients

The plugin is the Claude Code wrapper around the same MCP server. For
Claude Desktop, Cursor, Cline, Hermes Agent, Continue or any other MCP
client, see [docs/installation.md](../docs/installation.md) and
[docs/clients.md](../docs/clients.md).

## License

MIT. See [LICENSE](../LICENSE).
