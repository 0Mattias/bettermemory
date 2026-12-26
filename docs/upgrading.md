# Upgrade from 8 to 9

Version 9 keeps your memories in a new place, so they need importing once.
Your version 8 memory files are only read, never changed, and you can go back.

With the Claude Code plugin there is no `bettermemory` command. Wherever this
page says `bettermemory`, type `uvx bettermemory@latest` instead.

## 1. Close every session

Quit Claude Code and every other app that uses bettermemory. A version 8
session left open keeps saving to the old files, where version 9 doesn't
look.

Version 9 needs git 2.34 or later (`git --version`).

## 2. Update and import

**With the Claude Code plugin**, in a terminal:

```sh
claude plugin marketplace update bettermemory
claude plugin update bettermemory@bettermemory
uvx bettermemory@latest migrate v8
```

If the second command says you're already on the latest version and names 8,
your plugin is pinned. [Unpin it](#if-the-plugin-stays-on-8), then import.

**Without the plugin:**

```sh
uv tool install bettermemory@latest
bettermemory migrate v8
```

If you installed it with pipx or pip, update it with `pipx upgrade bettermemory`
or `pip install -U bettermemory`.

The first lines of the report are the ones to read. This store had five
memories, and all five came over:

```text
  memories    5 found, 5 imported, 0 already present, 0 unparseable
  tombstones  0 found, 0 imported, 0 already present, 0 unparseable, 0 with the pre-2.6.4 name
```

`unparseable` counts files that were damaged. The report names each one, and the
file stays where it is.

- **To look before you leap,** add `--dry-run`. It writes nothing.
- **If the import gets stopped,** run it again. Until it has finished, version 9
  won't start.
- **If a project has its own `.claude-memory` folder,** run the import inside that
  project too.
- **If your settings name the folder with a variable,** as in
  `directory = "$HOME/memories"`, nothing opens until you write the whole path.
  Earlier versions made a folder named `$HOME` in each project instead, and your
  memories are in those. Move the one to keep to the new path first.

## 3. Check it

```sh
bettermemory doctor
```

Fix anything marked `fail`. Then start your app and ask it about something
you know is stored.

If the report named a problem, look its word up under
[Coming from 8.x](installation.md#6-coming-from-8x): `skipped`, `settled`,
`changed`, `journal`, `no folder` or `recheck`.

## What's different

- **What you saved in a project now shows only there,** even a general preference
  or a memory with the scope `global`. To share one
  with all your projects, find its id with `bettermemory export`, then run
  `bettermemory memory move ID --project global`. The agent finds shared ones
  when it searches, and a rule among them is shown when any session opens. A
  memory with a `projects:<name>` scope stays with that project until the scope
  is taken off, and the command says so. A project with its own
  `.claude-memory` folder is a store of its own, and nothing you share reaches
  it: have it saved there too.
- **Removing is final.** "Forget that" now erases the text for good. If you
  may want it back, say so ("remove it, but keep it restorable").
  The old files still hold it: see [the last step](#4-put-the-old-files-away).
- **There are five tools instead of eighteen.** Your agent learns them by
  itself, and does upkeep, like restoring a memory, with commands. In an app
  where it can't run commands, you run those yourself. If you wrote tool names
  into a `CLAUDE.md`, a script or a permission list, look them up in
  [the table](#tools-that-moved).
- **Saving takes three scores.** `memory_write` wants
  `review={"unsafe": 0, "secret": 0, "standing": 0}`, each from 0 to 1, and saves
  in one call. This matters if a script of yours calls it.
- **The first session tidies up.** With the plugin, your agent is asked once which
  old memories are standing rules, eleven at a time. It answers by itself.
- **Version 8 took a memory for your own words** unless the agent said otherwise.
  Imported ones keep that label. In version 9 it's the other way round.
- **Some settings are gone,** the one that asked you before each save
  (`require_write_confirmation`) among them. The import comments out most of the
  lines you never changed in `config.toml`. `bettermemory config check` names the
  rest, and you can delete those.
- **Sharing through git is gone.** `bettermemory sync` now goes
  from computer to computer over `ssh`. Import on one computer, then
  [pair the others](sync.md). If one of them runs Windows or has an Intel Mac chip,
  stay on version 8 for now.
- **`ingest`, `consolidate`, `proposals` and `reindex` are gone.**
- **Editing the old `.md` files does nothing any more.** Ask your agent to change
  a memory instead.
- **Each repository gets a small file,** `.git/info/bettermemory`, which says which
  project it is. Git never tracks it. To stop that, set `write_token = false`
  under `[membership]` in `config.toml`.

### Tools that moved

| Version 8 | Version 9 |
|---|---|
| `memory_list`, `memory_scope_overview` | `bettermemory export` in a terminal |
| `memory_verify` | `memory_update` with `verified=True`, or `bettermemory memory verify` |
| `memory_health` | gone; `bettermemory stats` counts what the store holds, `bettermemory doctor` says what needs care |
| `memory_conflicts` | `bettermemory review conflicts` |
| `memory_acknowledge_miss` | gone |
| `memory_rename_scope` | `bettermemory rename-scope` |
| `memory_restore` | `bettermemory tombstones restore` |
| `memory_list_tombstones` | `bettermemory tombstones list` |
| `memory_scope_disable`, `memory_scope_enable` | gone; `exclude_scopes` leaves a scope out of one search |
| `memory_record_use` | gone; with the plugin, uses are counted by themselves |
| `episode_write`, `episode_handoff` | `memory_write` with a `key:<name>` scope: one current note on where the work stands. No session is shown the old notes; `bettermemory episodes list` prints them |
| `memory_write_confirm`, `memory_write_cancel`, `memory_audit_turn`, `memory_curate`, `memory_proposals`, `episode_search`, `episode_promote`, `episode_patterns` | gone |

## 4. Put the old files away

Do this once you're happy with version 9. The old files still hold every
memory, including anything you've since asked version 9 to forget. This
moves them out of the store's folder and leaves version 9's own:

```sh
bettermemory down
mkdir ~/bettermemory-8-files &&
  find ~/.claude-memory -mindepth 1 -maxdepth 1 ! -name 'memory.sqlite*' ! -name backups -exec mv {} ~/bettermemory-8-files/ \;
```

If `bettermemory config path` prints another folder as your store, use that one.
A project with its own `.claude-memory` folder needs this too. Give each store a
new folder instead of `~/bettermemory-8-files`, or their files get mixed. Keep
those folders as copies, or delete them.

## Going back to version 8

Version 8 picks up where it was on the day you upgraded. Close every session
first.

**1. If you want to take along what you saved in version 9,** write it out while
version 9 is still installed, and note where your `config.toml` is. Run this in
your home folder:

```sh
bettermemory export --mirror ~/memory-for-8
bettermemory config path
```

If you go back a second time, name a new folder. The first one holds what
version 8 saved, and the command won't write over it.

Version 8 has no hunches. Yours come along as ordinary memories that open with
"Hunch, not checked:".

After step 4, version 8 reads this one folder and no other. So if a project has
its own `.claude-memory` folder, add its memories too, or that project has none.
Run this inside each such project, with a new folder name each time:

```sh
bettermemory export --mirror ~/memory-for-8-PROJECT
cp -a ~/memory-for-8-PROJECT/. ~/memory-for-8/
```

Two things stay behind, since version 8 has no place for them: which memories
hold in all your projects, and which ones are rules. They're gone too if you
come back to version 9 with this folder.

**2. If you put the old files away,** move them back, each to the folder it came
from:

```sh
bettermemory down
cp -a ~/bettermemory-8-files/. ~/.claude-memory/
```

**3. Install version 8.** With the plugin:

```sh
uvx bettermemory@latest down
claude plugin marketplace remove bettermemory
claude plugin marketplace add '0Mattias/bettermemory#v8.0.3'
claude plugin install bettermemory@bettermemory
```

Without the plugin:

```sh
bettermemory down
uv tool install bettermemory==8.0.3    # or: pipx install --force bettermemory==8.0.3
```

**4. If you did step 1,** set `~/memory-for-8` as `directory` under `[storage]` in
that `config.toml`, spelled out in full, and let version 8 read it:

```sh
bettermemory reindex                   # plugin: uvx bettermemory==8.0.3 reindex
```

### If the plugin stays on 8

A plugin added with `#v8.0.3` doesn't move by itself. To let it:

```sh
claude plugin marketplace remove bettermemory
claude plugin marketplace add 0Mattias/bettermemory
claude plugin install bettermemory@bettermemory
```

### Coming back to version 9

Update and import as [above](#2-update-and-import). If you did step 1,
`bettermemory config path` now names `~/memory-for-8` as your store, for every
project. Every memory is there as version 8 left it. Then:

- **Share again** what holds in all your projects, with
  `bettermemory memory move ID --project global`. Your agent is asked again which
  memories are rules.
- **Delete the older copies** once you're happy. What you ask version 9 to forget
  from now on stays in them: `~/.claude-memory` with the first version 9 store,
  `~/bettermemory-8-files`, the `~/memory-for-8-PROJECT` folders and a project's
  own `.claude-memory`. Delete none that `config path` still names as your store.

If you didn't do step 1, version 9 opens the store it left, and the import adds
what you saved in version 8. What you changed or removed there stays as version 9
had it: the report lists it under `changed`, so tell your agent again.
