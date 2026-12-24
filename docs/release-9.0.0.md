# Releasing 9.0.0

The run sheet for this one release. Delete it afterwards.
[release.md](release.md) explains the machinery.

**Rehearsed on December 24, 2026** from v9 at `d3afe54b`, with the version set to
9.0.0 on a private copy and a stand-in for PyPI and GitHub on one Linux machine.
Nothing was tagged, uploaded or announced.

## What has to land first

| Piece | Where | Why it can't follow later |
|---|---|---|
| Sync between devices | PR 52, then the restores (`claude/sync-restores`), SSH, and pairing with its commands, each its own pull request | Decided for 9.0.0. The commands exist and work, over a stand-in for `ssh`. What's missing is below. |
| The Rust program in the package | a patch on `release.yml`, not up yet | `sync` and `device` are Rust, and today's package is Python alone. Goes in after the sync commands. |
| Five tools instead of nine | PR 58, into PR 54's branch, for both Python and Rust | [The contract](../CONTRIBUTING.md#versioning-and-the-compatibility-contract) forbids removing a tool inside 9.x. After 9.0.0 the next chance is 10.0. |
| One-call save, and unused facts that stop coming up | PR 54 | It changes answers of `memory_write` and an action of `memory_admin`, which 9.0.0 fixes in place. |
| What's left of the upgrade fixes | PR 56 | People upgrade once. |
| Folder changes in `bettermemory serve` | PR 55 | It could follow in 9.0.1. |
| The crowd test's fixes | `claude/v9-crowd-test-eearfi` | Most could follow. "A new session isn't mistaken for the last one" shouldn't. |
| The security audit | last, once sync is in | |

Then `main` has to join `v9`: see step 1.

### What sync still lacks

Tried on December 24 with the pairing branch, through the package's own command and
with both background processes running. Pairing, syncing, editing, removing for
now, rotating the key and taking a device off all worked. In order:

1. **Forgetting.** In a paired store `memory_remove` and `tombstones prune` refuse,
   and no command does it instead.
2. **Finding bettermemory on the other computer.** `ssh` doesn't look in
   `~/.local/bin`, where `uv` puts it, and the error doesn't say what to do.
3. **Saying how it stands.** `sync now` tells you what it did and what waits for a
   yes, once. Afterwards nothing shows when a device last synced, so a scheduled
   sync that keeps failing goes unnoticed.
4. **Proof.** GitHub's full tests on those branches, and one pairing between two real
   computers, one of them a Mac.

Not in 9.0.0, and said so in the notes: a timer, Windows, Intel Macs, Linux on ARM.


## What to re-read as each piece lands

Every sentence that depends on unfinished work ends in a hidden note. List them:

```sh
grep -rn "reread:" README.md CHANGELOG.md docs plugin
```

| Note | Change it to |
|---|---|
| `sync` | Nothing if the four points above are done: [sync.md](sync.md), the README, the upgrade guide and the release notes already describe it. Check that forgetting reaches the other device, and what `device join` says about `ssh`. If sync doesn't make it, take these sentences out and put back "`bettermemory sync` is gone". |
| `five tools` | Nothing: these sentences already say five, and are true once PR 58 is in. Then delete the notes. |
| `one-call save` | README, "It remembers": "each session opens with your rules, word for word, and a few recent memories". Release notes: add "**Saving takes one call,** and a fact nobody uses stops coming up after 90 days. Nothing is erased, a search still finds it, and your own words never expire." Upgrade guide: check whether the first session still tidies up. |
| `crowd fixes` | Whether a preference said in one project now reaches the others. Today it doesn't, and neither does a version 8 memory with the scope `global`. |

PR 54 also edits `README.md`, `docs/installation.md` and `plugin/README.md`, so
expect a conflict there. For the README, keep this version and use the table.

The other places that say "nine tools" (`SECURITY.md`, `CONTRIBUTING.md`,
`docs/api.md`, `docs/internals.md`, `docs/clients.md`, the plugin's `SKILL.md`
and `.claude-plugin/marketplace.json`) change in PR 58.

## Before the day

1. **Bring `main`'s history into `v9`, keeping `v9`'s files.** An ordinary merge
   stops on conflicts, and `main` can't be force-pushed. This lets it move
   forward to the release:

   ```sh
   git switch v9 && git pull
   git merge -s ours origin/main -m "Merge main into v9, keeping v9's files"
   git diff --quiet HEAD^1 HEAD && echo same files
   ```

   First copy over what only `main` has and `v9` should keep. On December 24
   that was `bench/convmem` and `bench/dolphinbench`. Close PR 32 or point it at
   `release/8.0.x`, which is where any later fix for version 8 goes.

2. **Cut a candidate, `9.0.0rc20`,** by the steps below. The last one is from
   November 15, and more than 700 commits came after it. It runs the real
   tag, upload and GitHub release, and nobody gets it without asking for it by
   version. Leave out steps 5 and 6, and the README line of step 1, which are for
   the stable release.

3. **Use the candidate for real** on the Mac, upgrade included. The rehearsal
   had no Mac, no Windows and no live Claude Code session.

## The day

Run each step, then its check. Don't go on past a failed check.

**1. Set the version** on a clean `v9`:

```sh
OLD=9.0.0rc20 NEW=9.0.0
perl -pi -e "s/\Q$OLD\E/$NEW/g" plugin/.claude-plugin/plugin.json plugin/.mcp.json \
  plugin/hooks/hooks.json .claude-plugin/marketplace.json server.json
perl -pi -e "s/^version = \"\Q$OLD\E\"/version = \"$NEW\"/" pyproject.toml
perl -pi -e "s/^## $NEW - Unreleased/## $NEW - $(date +%F)/" CHANGELOG.md
perl -pi -e 's#/(blob|tree)/v9/#/$1/main/#' README.md
perl -pi -e "s/bettermemory \Q$OLD\E/bettermemory $NEW/" \
  tests/contract/golden/native_process_menu_python.jsonl
uv lock
uv sync --locked --extra dev
uv run python - <<'EOF'
from pathlib import Path
from tests.contract.gen_native_process_entry import generate
for name, data in generate().items():
    Path("tests/contract/golden", name).write_bytes(data)
EOF
```

Check: eleven files changed (nine for the candidate), no hidden notes left, and
the tests agree.

```sh
git diff --stat
grep -rn "reread:" README.md CHANGELOG.md docs plugin --exclude=release-9.0.0.md
uv run pytest -q tests/test_version.py tests/test_plugin.py tests/test_changelog_section.py
uv run pytest -q tests/test_contract_golden.py -k native_process
python3 tools/changelog_section.py CHANGELOG.md 9.0.0     # read it: this is the GitHub release
```

**2. Build it and try it here:**

```sh
rm -r dist                             # if there is one from the candidate
uv build
uvx twine check dist/*
uv tool run --from dist/bettermemory-9.0.0-py3-none-any.whl bettermemory --version
uv tool run --from dist/bettermemory-9.0.0-py3-none-any.whl bettermemory try
```

Check: `bettermemory 9.0.0`, both files `PASSED`, and the demo ends without an
error.

**3. Push `v9`, not `main`:**

```sh
git commit -am "release: 9.0.0"
git push origin v9
```

Check: every job of CI on that commit is green.

**4. Tag it. From here on it's public:**

```sh
git tag -a v9.0.0 -m "v9.0.0"
git push origin v9.0.0
```

The Release run tests everything again, uploads to PyPI and makes the GitHub
release. The last candidate took about two hours. Check:

```sh
uvx --refresh bettermemory@9.0.0 --version
gh release view v9.0.0
gh attestation verify "$(gh release download v9.0.0 -p '*.whl' -D /tmp/bm9 && ls /tmp/bm9/*.whl)" -R 0Mattias/bettermemory
```

**5. Look at the MCP registry.** "Publish to MCP Registry" starts by itself when
the Release run is green. Check that its run is green too. If it isn't, open that
run and press "Re-run failed jobs". Don't start a new one with "Run workflow":
until step 6 that would list 8.0.3. Nothing below waits for it.

**6. Move `main`, only now.** The plugin asks PyPI for exactly 9.0.0, so if `main`
moves first, the plugin starts nothing for everyone who updates. Don't leave a gap
either: until `main` moves, the front page and the release notes link to pages
that aren't there yet.

```sh
git push origin "v9.0.0^{}:refs/heads/main"
```

Check, in a home folder that has never seen it (the brackets keep your own as it
is):

```sh
(
  export HOME="$(mktemp -d)"
  claude plugin marketplace add 0Mattias/bettermemory
  claude plugin install bettermemory@bettermemory
  claude plugin list                   # 9.0.0
  uvx bettermemory@latest doctor       # 0 fail
)
```

**7. Read the front page** on GitHub and on PyPI, and click every link.

## Backing out

| When | Do this | What it leaves |
|---|---|---|
| Before the tag | Undo the commit with a new one. | Nothing is public. |
| The tag is up, the run failed before PyPI | Fix, commit, then move the tag. [release.md](release.md#troubleshooting) has the commands. | Nothing on PyPI. |
| On PyPI, `main` not moved | Yank 9.0.0 on PyPI's page. | New installs get 8.0.3 again. Anyone who has 9.0.0 keeps it. The number can't be used again, so the fix is 9.0.1. |
| `main` moved | Yank it, then put version 8's plugin back on `main` (below). | People who update the plugin go back to 8.0.3. Their old files are as they were. What they saved in 9 stays in `memory.sqlite`. |

```sh
git switch -c undo-9 origin/main
git rm -rq plugin .claude-plugin
git checkout v8.0.3 -- plugin .claude-plugin
git commit -m "revert: put the 8.0.3 plugin back"
git push origin undo-9:main
```

After either yank:

- `@latest` means 8.0.3 again, which has no `migrate v8` and no `down`. Change
  `uvx bettermemory@latest` to `uvx bettermemory==9.0.0` in the upgrade guide, for
  the people who already moved.
- The MCP registry still lists 9.0.0, and an exact version still installs. Mark the
  GitHub release as a pre-release, so 8.0.3 is "latest" again.
- Before 9.0.1, join `main` into `v9` once more (`git merge -s ours origin/main`), or
  `main` can't move forward to it.

Prefer a quick 9.0.1 when the bug can wait an hour or two. For someone who has
already imported, going back is more work than going forward.

## What the rehearsal showed

| Tried | Result |
|---|---|
| Version set in all eight files, version and plugin tests | pass |
| Built twice | the same bytes both times |
| `twine check`, and the README through PyPI's renderer | pass |
| Clean install of the wheel on Python 3.11, 3.13 and 3.14, and of the sdist | runs |
| `uv tool`, `pipx` and the plugin, from 8.0.3 to 9.0.0 | five of five memories came over |
| 9.0.0 started before the import | refuses, and names the command |
| Plugin 8.0.0, which doesn't pin its version, meeting 9.0.0 | refuses the same way, nothing lost |
| 9.0.0 yanked | new installs get 8.0.3 |
| `main` put back to version 8's plugin | `claude plugin update` goes from 9.0.0 to 8.0.3 |
| All the Python tests with the version at 9.0.0 | one failure comes from the version: a stored copy of what `--version` prints. Step 1 now makes it again, and the Rust test that reads it passes too. About 120 others fail on that machine with either version, many because it runs them as root. CI's run is the one that counts. |
| Three fresh readers: a new user, someone on version 8, and one trying to disprove the docs | nothing lost in the upgrade. Their findings are fixed in the docs or passed on. |
| `v9` with `main`'s history joined | same files, and `main` can move forward to it |

Not rehearsed: GitHub Actions, the real PyPI and MCP registry, macOS, Windows, and
a live Claude Code session.
