<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner.svg">
    <img src="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner-night.svg" alt="bettermemory" width="100%">
  </picture>
</p>

<h1 align="center">Memory for your coding agent</h1>

<p align="center">Local, Lightweight, Free</p>

<p align="center">
  <a href="https://pypi.org/project/bettermemory/"><img src="https://img.shields.io/pypi/v/bettermemory.svg" alt="PyPI"></a>
  <a href="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml"><img src="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://www.python.org/downloads/"><img src="https://img.shields.io/badge/python-3.11%20to%203.14-blue.svg" alt="Python 3.11 to 3.14"></a>
  <a href="https://github.com/0Mattias/bettermemory/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="MIT"></a>
  <a href="https://glama.ai/mcp/servers/0Mattias/bettermemory"><img src="https://glama.ai/mcp/servers/0Mattias/bettermemory/badges/score.svg" alt="bettermemory MCP server"></a>
</p>

<!-- mcp-name: io.github.0Mattias/bettermemory -->

Your coding agent forgets everything when a session ends. bettermemory
keeps what matters for the next one: your rules, your decisions and how
your project works.

## Install

Paste this into Claude Code, Codex, Cursor, Gemini, Copilot, Cline or
any other AI agent:

```text
Install bettermemory for me: https://github.com/0Mattias/bettermemory
```

Your agent sets it up, then asks you to restart it.

<details>
<summary>Rather do it yourself?</summary>

You need git and [uv](https://docs.astral.sh/uv/).

**Claude Code.** Type these, then restart it:

```text
/plugin marketplace add 0Mattias/bettermemory
/plugin install bettermemory@bettermemory
```

**Claude Desktop, Cursor, Cline or Hermes.** Run these in a terminal,
then restart the app:

```sh
uv tool install bettermemory
bettermemory init --client cursor    # or claude-desktop, cline, hermes
```

**Any other app that takes MCP servers.** Run `uv tool install bettermemory`,
then `bettermemory init`. It prints the entry to add; your app's docs say
where it goes.

</details>

**Coming from version 8?** Your memories need importing once.
[Upgrade from 8 to 9][upgrading] has the steps.

## Why you'll want it

- **It remembers.** Your preferences, your decisions, how your project
  works. With the Claude Code plugin, a new session opens with your rules,
  word for word, and a few recent memories. Other apps look them up when
  they need them.
- **It notices old notes.** When the agent looks up a memory that points to
  a file like `src/login.py`, and the file is gone, it's told so.
- **It knows a guess from a fact.** In a search, what the agent worked out
  by itself is marked, so it doesn't pass for something you said.
- **It forgets when you ask.** The text is erased from the store and its
  history, for good.
- **It's yours.** Everything is kept on your own computer. No account, no
  cloud. What your agent looks up goes to your app's model, like the rest of
  the chat. [Pair your other computers](docs/sync.md) and they share it, on
  Mac (Apple silicon) and Linux.

## Using it

Your agent decides what's worth keeping and brings it back when it
matters. A few things you can say if you like:

- *"Remember that deploys go out on Tuesdays."*
- *"In all my projects, answer in British English."*
- *"What do you remember about this project?"*
- *"Forget what you saved about the old login flow."*

What you say in one project stays with that project, in every copy of it on
your computer, unless you say it's for all of them. A project is a git
repository; what you say outside one, every project finds.

Want to see it catch an out-of-date note? Run `uvx bettermemory try`. It
uses a throwaway store and needs no setup.

## If something's off

```sh
bettermemory doctor
```

It checks the setup and gives a fix for anything that's wrong. With the
Claude Code plugin, that's `uvx bettermemory@latest doctor`.

---

## For the agent doing the install

The user asked you to set this up. Every step is safe to run again.

1. **Look for version 8 first.** If `~/.claude-memory`, or a `.claude-memory`
   folder in the project, holds `.md` files and no `memory.sqlite`, follow [Upgrade from 8 to 9][upgrading]
   instead of these steps. The server won't start until the import is done.

2. **Make sure [uv](https://docs.astral.sh/uv/) is installed**
   (`uv --version`), and git 2.34 or later (`git --version`). If one is
   missing, show the user its own install page.

3. **Claude Code:** install the plugin, then go to step 5.

   ```sh
   claude plugin marketplace add 0Mattias/bettermemory
   claude plugin install bettermemory@bettermemory
   ```

   If you can't run `claude`, ask the user to type the two `/plugin`
   commands above.

4. **Any other client:**

   ```sh
   uv tool install bettermemory
   bettermemory init --client <client>
   ```

   `<client>` is `claude-desktop`, `cursor`, `cline` or `hermes`. For any
   other, plain `bettermemory init` prints the entry, and the app's own docs
   say where it goes. Continue needs an entry written by hand: [clients][clients-continue].
   `pipx install bettermemory` works too (Python 3.11 to 3.14).

5. **Check it:** `bettermemory doctor`, or `uvx bettermemory@latest doctor`
   with the plugin. Fix anything marked `fail`. "No store yet" is normal: the
   first session makes it.

6. **Ask the user to restart the client.** You should then have tools
   named `memory_search`, `memory_write` and so on.

The server tells you how to use the tools. The full contract is in
[docs/api.md][api].

## More

- [Setup for each app][clients], [installation in detail][installation] and
  [how to uninstall][uninstall]
- [How it works][internals] and [every tool and command][api]
- [What it protects against][security]
- [Benchmarks, misses included][bench]
- [Running it for a team][operations]
- [Release notes][changelog] and [contributing][contributing]

MIT licensed, see [LICENSE][license].

[api]: https://github.com/0Mattias/bettermemory/blob/v9/docs/api.md
[bench]: https://github.com/0Mattias/bettermemory/tree/v9/bench
[changelog]: https://github.com/0Mattias/bettermemory/blob/v9/CHANGELOG.md
[clients]: https://github.com/0Mattias/bettermemory/blob/v9/docs/clients.md
[clients-continue]: https://github.com/0Mattias/bettermemory/blob/v9/docs/clients.md#continue-legacy-shape-see-caveat
[contributing]: https://github.com/0Mattias/bettermemory/blob/v9/CONTRIBUTING.md
[installation]: https://github.com/0Mattias/bettermemory/blob/v9/docs/installation.md
[internals]: https://github.com/0Mattias/bettermemory/blob/v9/docs/internals.md
[license]: https://github.com/0Mattias/bettermemory/blob/v9/LICENSE
[operations]: https://github.com/0Mattias/bettermemory/blob/v9/docs/operations.md
[security]: https://github.com/0Mattias/bettermemory/blob/v9/SECURITY.md
[uninstall]: https://github.com/0Mattias/bettermemory/blob/v9/docs/installation.md#uninstall
[upgrading]: https://github.com/0Mattias/bettermemory/blob/v9/docs/upgrading.md
