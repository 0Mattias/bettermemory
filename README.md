<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner.svg">
    <img src="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner-night.svg" alt="bettermemory" width="100%">
  </picture>
</p>

<h1 align="center">Memory for your coding agent</h1>

<p align="center">Local, Lightweight, Free</p>

<p align="center">Sets up Claude Code, Claude Desktop, Cursor, Cline and Hermes. Any other MCP client takes the entry it prints.</p>

<p align="center">
  <a href="https://pypi.org/project/bettermemory/"><img src="https://img.shields.io/pypi/v/bettermemory.svg" alt="PyPI"></a>
  <a href="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml"><img src="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://www.python.org/downloads/"><img src="https://img.shields.io/badge/python-3.11%20to%203.14-blue.svg" alt="Python 3.11 to 3.14"></a>
  <a href="https://github.com/0Mattias/bettermemory/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="MIT"></a>
  <a href="https://glama.ai/mcp/servers/0Mattias/bettermemory"><img src="https://glama.ai/mcp/servers/0Mattias/bettermemory/badges/score.svg" alt="bettermemory MCP server"></a>
</p>

<!-- mcp-name: io.github.0Mattias/bettermemory -->

## Install

Claude Code, with [uv](https://docs.astral.sh/uv/) installed:

```
/plugin marketplace add 0Mattias/bettermemory
/plugin install bettermemory@bettermemory
```

The plugin adds the server, the memory policy as a skill, and hooks on
four events: session start, each prompt, turn end, and before a tool
writes a file or reads outside content.

The clients `init` can set up get the server alone, with no hooks:

```sh
uv tool install bettermemory
bettermemory init --client claude-desktop   # or cursor / cline / claude-code / hermes
```

For any other client (Codex, Gemini CLI, Copilot), `bettermemory init`
prints the entry to add to its configuration by hand.

Restart the client and ask the model what memory tools it has; five
tools, `memory_search` among them, mean the server is wired.

Coming from 8.x: update bettermemory first, close every session that
uses it, then import the old store, once. 8.x itself has no `migrate v8`,
and what a version 8 session writes after the import stays in the old
files.

```sh
uv tool upgrade bettermemory        # or pipx upgrade / pip install -U
bettermemory migrate v8
```

With the plugin, quit Claude Code, run these in a terminal and start it
again:

```sh
claude plugin marketplace update bettermemory
claude plugin update bettermemory@bettermemory
uvx bettermemory@latest migrate v8
```

Until the import has finished the server refuses to start beside the old
files and says why. An import that was stopped is finished by running it
again. While 9.0.0 is a release candidate, name its version
instead: [installation][installation-8x] has the commands.

## What it does

- When a file a memory names is gone from your checkout, the search hit
  says so. In a git checkout that covers a deleted or renamed folder too,
  as far back as the last 512 commits (fewer below a folder that holds
  hundreds of files). A file that is still there but has changed is not
  flagged by itself: a memory says what was true when it was written, so
  read the file before you rely on it.
- The store is one SQLite file built from a hash-chained log, each row
  signed with a key kept outside the store. A record planted or forged
  outside the tool reads `unaccounted` on the next search, short of the
  cases [SECURITY][security] lists under "When a planted row is
  detected"; `bettermemory log verify` audits the whole chain.
- Memory reaches the model through tool calls. On Claude Code two hooks
  add to that. A session opens with your rules, whole, then the project's
  current values and a few recent memories, in at most 6,000 characters.
  Each prompt brings up to three pointers to matching memories from the
  project.
- Writes pass gates for transient state, secret-shaped tokens, a
  model's chat-template control tokens and near-duplicates, then a
  review: the model sees the stored statements the write resembles and
  answers a few questions before anything is written, so a save takes at
  least two calls, and a standing rule one more. Claims about you are
  stored labelled as inferences. No second model is involved.
- Removing is final. `memory_remove` erases what the memory said from
  the store and its log, and nothing brings it back. Ask for a removal
  you can undo ("remove it, but keep it restorable") and the model
  passes `restorable=True`, which keeps the text until you restore or
  forget it.
- Session capture is off by default. With
  `[capture] stop_checkpoint = true` in `config.toml`, the Stop hook
  asks the model in the session to save what each 12,000 tokens of
  conversation established. `bettermemory capture review` lists the
  batches and `capture undo` takes one back.
- Search ranks by keyword and BM25, fused, with no embedding model and
  nothing to download; the same query gets the same ranking.
- The agent has five tools: search, show, write, update and remove. The
  `bettermemory` command does the upkeep. Work in progress goes in one
  memory with a `key:<name>` scope, and the next write with that key
  replaces it.
- `bettermemory health` reports what drifted, what went cold and what
  contradicts what.
- One local daemon per store, on 127.0.0.1, serves every session and
  hook; `bettermemory up`, `down` and `status` manage it.
  `bettermemory export` writes the store as JSON or as the 8.x markdown
  directory.
- The benchmarks and their result files, misses included, are in
  [bench/][bench].

## For agents

You were likely handed this link with "Install bettermemory". On Claude
Code, ask the user to type the two plugin commands above, then go to
step 3. Everywhere else, every step is idempotent:

1. `uv tool install bettermemory`, or `pipx install bettermemory`, or
   `pip install bettermemory` into a venv. Python 3.11 to 3.14.
2. `bettermemory init --client claude-code`, or `claude-desktop`,
   `cursor`, `cline`, `hermes`. For any other MCP host, plain
   `bettermemory init` prints the canonical `mcpServers` JSON snippet
   plus known config locations. (Continue needs a hand-written YAML
   entry; see [docs/clients.md][clients-continue].)
3. Have the user restart the client so the server loads, then confirm
   by asking the model "what memory tools do you have?": five tools,
   `memory_search` among them (under the `mcp__bettermemory__` prefix
   on Claude Code).

With an 8.x store, update the package and run `bettermemory migrate v8`
(with the plugin, update it and run `uvx bettermemory@latest migrate
v8`) before step 3, with every session that uses bettermemory closed;
until then the server refuses to start.

Your operating contract (tool signatures, retrieval discipline, write
gates, the write review) is [docs/api.md][api]; the server's
`instructions` block delivers the core policy automatically. For the
long-form policy in your system prompt: `bettermemory init
--with-addendum`.

## Everything else

Mechanics, storage format, the full tool surface, CLI, configuration
and limitations are in [internals][internals]; per-client setup in
[clients][clients] and [installation][installation]; eval methodology
in [eval][eval]; running it for a team (service, monitoring, backups,
the audit export, the managed config) in [operations][operations]; the
threat model in [SECURITY][security]; postmortems
in [incidents][incidents]; release history in [CHANGELOG][changelog];
dev setup and the compatibility contract in
[CONTRIBUTING][contributing].

MIT licensed. See [LICENSE][license].

[api]: https://github.com/0Mattias/bettermemory/blob/v9/docs/api.md
[bench]: https://github.com/0Mattias/bettermemory/tree/v9/bench
[changelog]: https://github.com/0Mattias/bettermemory/blob/v9/CHANGELOG.md
[clients]: https://github.com/0Mattias/bettermemory/blob/v9/docs/clients.md
[clients-continue]: https://github.com/0Mattias/bettermemory/blob/v9/docs/clients.md#continue-legacy-shape-see-caveat
[contributing]: https://github.com/0Mattias/bettermemory/blob/v9/CONTRIBUTING.md
[eval]: https://github.com/0Mattias/bettermemory/blob/v9/docs/eval.md
[incidents]: https://github.com/0Mattias/bettermemory/blob/v9/docs/incidents/
[installation]: https://github.com/0Mattias/bettermemory/blob/v9/docs/installation.md
[installation-8x]: https://github.com/0Mattias/bettermemory/blob/v9/docs/installation.md#6-coming-from-8x
[internals]: https://github.com/0Mattias/bettermemory/blob/v9/docs/internals.md
[license]: https://github.com/0Mattias/bettermemory/blob/v9/LICENSE
[operations]: https://github.com/0Mattias/bettermemory/blob/v9/docs/operations.md
[security]: https://github.com/0Mattias/bettermemory/blob/v9/SECURITY.md
