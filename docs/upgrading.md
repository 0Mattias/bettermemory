# Upgrade from 8 to 9

Version 9 keeps your memories in a new place, so they need importing once.
Your version 8 files are only read, never changed, and you can go back.

## 1. Close every session

Quit Claude Code and every other app that uses bettermemory. A version 8
session left open keeps saving to the old files, where version 9 doesn't
look.

## 2. Update and import

**With the Claude Code plugin**, in a terminal:

```sh
claude plugin marketplace update bettermemory
claude plugin update bettermemory@bettermemory
uvx bettermemory@latest migrate v8
```

**Without the plugin:**

```sh
uv tool install bettermemory@latest    # or: pipx upgrade bettermemory
bettermemory migrate v8
```

The first lines of the report are the ones to read. This store had five
memories, and all five came over:

```text
  memories    5 found, 5 imported, 0 already present, 0 unparseable
  tombstones  0 found, 0 imported, 0 already present, 0 unparseable, 0 with the pre-2.6.4 name
```

To see the report before anything is written, add `--dry-run`.

If the import gets stopped, run it again. Until it has finished, version 9
won't start, and it says which command to run.

## 3. Check it

```sh
bettermemory doctor                    # plugin: uvx bettermemory@latest doctor
```

Fix anything marked `fail`. Then start your app and ask it about something
you know is stored.

If the report named a problem, look its word up under
[Coming from 8.x](installation.md#6-coming-from-8x): `skipped`, `settled`,
`changed`, `no folder` or `recheck`.

## What's different

- **Removing is final.** "Forget that" now erases the text for good. If you
  may want it back, say so ("remove it, but keep it restorable").
  The old files still hold it: see [the last step](#4-put-the-old-files-away).
- **Memories belong to a project.** The agent sees the ones from the project
  it's in. <!-- reread: crowd fixes -->
- **There are nine tools instead of eighteen.** Your agent learns them by
  itself. If you wrote tool names into a `CLAUDE.md`, a script or a
  permission list, look them up in [the table](#tools-that-moved).
  <!-- reread: five tools -->
- **Version 8 didn't record who said a thing.** Imported memories count as
  your own words. New ones are marked when the agent worked them out itself.
- **The first session may tidy up.** Your agent can be asked which old
  memories are standing rules. It answers by itself. <!-- reread: one-call save -->
- **Some settings are gone.** `bettermemory config check` names each line in
  your config file that no longer does anything.
- **`bettermemory sync` is gone.** <!-- reread: sync --> If you share one set of
  memories between computers through git, stay on version 8 for now.
- **So are `ingest`, `consolidate`, `proposals` and `reindex`.**

### Tools that moved

<!-- reread: five tools -->

| Version 8 | Version 9 |
|---|---|
| `memory_list`, `memory_scope_overview` | `bettermemory export` in a terminal |
| `memory_health`, `memory_conflicts`, `memory_acknowledge_miss`, `memory_rename_scope`, `memory_restore`, `memory_list_tombstones`, `memory_scope_disable`, `memory_scope_enable` | `memory_admin`, with the job as its `action` |
| `episode_write`, `episode_handoff` | `episode`, with `write` or `handoff` as its `action` |
| `memory_write_confirm`, `memory_write_cancel`, `memory_audit_turn`, `memory_curate`, `memory_proposals`, `episode_search`, `episode_promote`, `episode_patterns` | gone |

## 4. Put the old files away

Do this once you're happy with version 9. The old files still hold every
memory, including anything you've since asked version 9 to forget. This
moves them out of the store's folder and leaves version 9's own:

```sh
bettermemory down                      # plugin: uvx bettermemory@latest down
mkdir ~/bettermemory-8-files
find ~/.claude-memory -mindepth 1 -maxdepth 1 ! -name 'memory.sqlite*' ! -name backups -exec mv {} ~/bettermemory-8-files/ \;
```

Keep that folder as a copy, or delete it.

## Going back to version 8

Your version 8 files are as they were on the day you upgraded, so version 8
picks up from there. Close every session first.

**With the plugin**, in a terminal:

```sh
uvx bettermemory@latest down
claude plugin marketplace remove bettermemory
claude plugin marketplace add '0Mattias/bettermemory#v8.0.3'
claude plugin install bettermemory@bettermemory
```

**Without the plugin:**

```sh
bettermemory down
uv tool install bettermemory==8.0.3
```

**To take along what you saved in version 9**, do this first, before the
steps above:

```sh
bettermemory export --mirror ~/memory-for-8
bettermemory config path
```

The second command prints where your `config.toml` is. Once you're back on
version 8, set the new folder as `directory` under `[storage]` in that file and
run `bettermemory reindex`.
