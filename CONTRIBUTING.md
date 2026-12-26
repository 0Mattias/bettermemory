# Contributing to bettermemory

Patches, bug reports, and design feedback all welcome. Most of what follows is the small set of rules that exist so the project stays predictable for downstream users.

## Local setup

See [`docs/installation.md`](docs/installation.md) for the install side. For a development clone:

```sh
git clone https://github.com/0Mattias/bettermemory.git
cd bettermemory

# `.envrc` chooses the environment path: an in-repo `venv`, or a path
# outside the synced tree for a checkout under ~/Documents or ~/Desktop
# (see below). With direnv, `direnv allow` once per clone and it exports
# on every cd; without it, source the same rule rather than restating it.
. ./.envrc

uv sync --locked --extra dev
ln -sfn "$UV_PROJECT_ENVIRONMENT" .venv   # `[tool.pyright]` reads an in-repo `.venv`
source "$UV_PROJECT_ENVIRONMENT/bin/activate"
```

The default is `venv/`, not `.venv/`, because macOS Sequoia auto-applies the `UF_HIDDEN` BSD flag to any directory whose name starts with a leading dot inside iCloud-synced folders. Once flagged, the directory is invisible to `ls` (without `-la`), to most TUIs, and to the Finder, including the editor file pickers that surface "your active venv". Run `chflags nohidden .venv` to unhide a directory that's already been flagged.

Inside a synced folder the rename is not enough, because syncing itself damages an environment in place: duplicate `name 2.py` conflict copies, two dist-info directories for one package, a partially-materialised package tree that raises on import (see [`docs/incidents/2026-08-01-broken-optional-extra-killed-retrieval.md`](docs/incidents/2026-08-01-broken-optional-extra-killed-retrieval.md)). So [`.envrc`](.envrc) resolves a checkout under `~/Documents` or `~/Desktop` to `$HOME/.venvs/<checkout-dir-name>` (outside the synced tree, keyed by directory name so sibling worktrees keep separate environments) and leaves the in-repo `venv` default alone everywhere else.

## Running the suite

```sh
pytest -q                         # the whole suite, in one process
pytest -q -n 6                    # the whole suite on six workers (pytest-xdist)
pytest tests/test_store.py        # one file

ruff check .
ruff format --check .
mypy                              # strict, primary type gate
mypy --platform win32             # the Windows leg's type errors, locally
pyright                           # secondary type gate

# Bench (not part of the test suite):
python bench/storage.py --sizes 1000,10000,50000
```

The suite passes in one process and on parallel workers with the same counts. On a 12-core Apple M3 Pro, 12,525 tests took 33 minutes in one process, 5 minutes 22 seconds with `-n 6` and 5 minutes 2 seconds with `-n auto` (measured 2026-11-12 at `6b31ff29`). Each test's store, keys and home are its own (`tests/conftest.py`), which is what lets workers run side by side. A test that needs a fixed port, a path outside its `tmp_path`, or an order among tests would break that, so keep new tests to their own fixtures. CI runs the suite on two workers (`-n 2`) on Linux, macOS and Windows.

**Run tests from `tests/`, and product code outside the suite with its directories named.** The isolation above comes from the fixtures in `tests/conftest.py`, which pytest applies only to test files under `tests/`. A copy of a test file run from another folder (`pytest --rootdir=. /elsewhere/test_copy.py`) gets none of it, and anything else that imports `bettermemory` (a script, a one-liner, a harness) resolves your real state directory, keys directory and default store. On 2026-11-19 such copies of `tests/test_location_gitdir_pin.py` removed a developer's `gitdir-pins` records and left 193 throwaway stores' keys in the real keys directory. Two guards follow from it. Importing the `tests` package (`tests/__init__.py`) names scratch directories for `BETTERMEMORY_STATE_DIR`, `BETTERMEMORY_KEYS_DIR` and `BETTERMEMORY_DIR` wherever the environment names none, which covers the fixture generators (`python -m tests.contract.generate`) and any helper imported from `tests` (`tests/test_outside_suite.py` holds it). Code that imports only `bettermemory` sets those three variables itself before it runs. A scratch copy of a test goes under `tests/` with a temporary name.

CI runs `uv sync --locked --extra dev`, then `ruff check .`, `ruff format --check .`, `mypy` and `pytest` on two workers with a combined 80% coverage floor (`--cov-fail-under=80`), on Python 3.11, 3.12, 3.13 and 3.14 on Ubuntu plus 3.14 on macOS and Windows. Separate jobs run `pyright` on 3.14, install the package from its declared constraints without `uv.lock` and import it, and lint the commit messages (see [Commit messages](#commit-messages)). Anything that fails CI is blocking on merge.

Note the scopes differ: `mypy` type-checks `src/` **and** `tests/`, `pyright` only `src/`. So a type error in a test file goes red via mypy, not pyright.

**A local green does not imply a green matrix.** The macOS dev loop cannot see the Windows slot, and POSIX-only attributes (`signal.SIGHUP`, `signal.SIGKILL`, `os.fork`, `fcntl`) sit behind `if sys.platform != "win32"` in typeshed, so a bare reference type-checks here and fails `windows-latest` with `attr-defined`. A `@pytest.mark.skipif(sys.platform == "win32")` marker does not help: mypy checks the whole file regardless of runtime markers. Guard the *reference*, not the execution: bind it once (`_SIGHUP: int = getattr(signal, "SIGHUP", 1)`) or use the raw signal number with a comment. `mypy --platform win32` selects the same conditional stubs and catches this in seconds instead of a full CI run. It swaps stubs only, so it will not reproduce Windows *runtime* behavior (path handling, CRLF, and file locking: on Windows `_fsutil.flock_excl` locks one byte of the sidecar lockfile with `msvcrt.locking(LK_NBLCK)` and retries with backoff for `_fsutil.FLOCK_TIMEOUT_SECONDS`, a fixed 30 s, then raises `TimeoutError`, where the POSIX `fcntl.flock` waits without a deadline); that still needs the real runner.

## Pull request conventions

- One logical change per PR. Easier to review, easier to revert.
- Commit messages follow the standard in [Commit messages](#commit-messages) below, and CI enforces it.
- Update `CHANGELOG.md` under the `## Unreleased` heading with one of: `Added`, `Changed`, `Deprecated`, `Removed`, `Fixed`, or `Security`. Keep the entry to a couple of paragraphs at most, but include the *why*. Readers come to the changelog for decisions, not just diffs.
- New tools and new tool parameters need an entry in [`docs/api.md`](docs/api.md) under its existing sections (Retrieval, Writing, Lifecycle, Verification, Curation, Identity, Episodes, The store, Membership, CLI, Naming conventions). A new configuration key needs a commented entry in the `config.toml` template in `src/bettermemory/config.py` and a mention under Configuration in [`docs/internals.md`](docs/internals.md#configuration). Do not ship a tool whose contract is not pinned in api.md.
- A comment or docstring that cites `design N.N`, `decision Dn`, `decision Bn`, a witness code, a case row (I34, T6, X2) or an experiment (E10) cites [`docs/membership-design.md`](docs/membership-design.md), the membership design with its decisions in two appendices, and [`tests/test_design_citations.py`](tests/test_design_citations.py) fails on a cited section or decision that document does not hold. The same test checks the document for the names its redaction took out; that list lives outside the repository, one name per line in the file the environment variable `BETTERMEMORY_REDACTION_LIST` names, and the check is skipped where the variable names no file.
- Tests are required for new behavior. The [`tests/`](tests/) directory has good examples of the hand-written plus property-based mix the project aims for.
- A version bump lands in every place [`docs/release.md`](docs/release.md#cutting-a-release) lists, among them the plugin scaffold's manifests (`plugin/.claude-plugin/plugin.json`, `.claude-plugin/marketplace.json`), the package the plugin's commands run (`plugin/.mcp.json`, `plugin/hooks/hooks.json`) and both `server.json` fields. [`tests/test_version.py`](tests/test_version.py) and [`tests/test_plugin.py`](tests/test_plugin.py) fail when a manifest, a plugin command or the `uv.lock` self-entry disagrees with `pyproject.toml`; fix it before pushing.

## Commit messages

The commit log is a permanent technical record that strangers read years later, usually while bisecting a regression at an inconvenient hour. Write it for that reader.

**Form.** Conventional Commits, subject at most 72 characters:

```
type(scope): imperative description of the change

Body: what changed and why, in plain declarative prose, wrapped at 100.
```

`type` is one of `feat`, `fix`, `docs`, `test`, `ci`, `perf`, `refactor`, `build`, `chore`, `style`, `revert`, `bench`, `release`. `scope` is optional and lowercase. The description starts lowercase, is written in the imperative mood ("release the lock", not "released the lock"), and does not end with a period. A `!` before the colon marks a breaking change.

**Register.** Technical and declarative. Describe the change, not the session that produced it, and not how anyone felt about it.

- **No first person.** No "I", "my", "myself". A quoted user utterance or a literal query is a citation and is exempt: `memory_search("how do I cut a release")` is fine.
- **No narration of the process.** "turns out", "finally!", "oops", "as promised" tell the reader nothing about the code. If a wrong first hypothesis is worth recording, record the *conclusion* it produced and the evidence, not the journey.
- **No references to the sitting that produced the commit.** "this session", "the last round", "an adversarial pass over the previous six commits" name a boundary that exists only in the author's calendar. The reader is bisecting; give them the sha. A domain window named plainly ("a demotion window", "the tag range") is unaffected, but the rule matches the demonstratives regardless of what they point at, so "this window" about a race window in the code trips it. Waive that case by name with a `Lint-skip:` trailer rather than rephrasing around the linter.
- **No editorialising about the project's own record.** State what the code did and what it does now. That a defect was embarrassing, is the third of its kind, or is "worth stating plainly" grades the defect instead of describing it, and none of it is actionable. What *is* actionable survives: name the incident file, the defect class, the earlier commit.
- **No aphorisms, jokes, or slogans in the subject.** The subject is an index entry. `perf(footprint): stop paying for prose and titles nobody reads` is a slogan; `perf(builder): drop pydantic schema titles from the served tool surface` is an index entry. A `release:` subject is the version alone; the release's argument goes in the CHANGELOG entry the tag points at, which has room to cite.
- **No anthropomorphism.** Guards do not have patience and ratchets cannot be taught. Say what the code now does.

**Body.** Explain *why* the change is correct and what it costs. Cite files, symbols, measured numbers, and commit SHAs. Every published number must trace to a committed artifact; see [Project values](#project-values).

Length follows from that and from nothing else. A body earns each paragraph by carrying a fact the reader cannot get from the diff: a reproduction, a measurement, a rejected alternative, a consequence. Bodies here run long because the changes are usually load-bearing, not because length is the house style; a one-line body over a one-line fix is correct, and a long body that restates the diff in prose is not.

**Enforcement.** [`tools/commit_lint.py`](tools/commit_lint.py) encodes the mechanical rules: envelope, subject shape and length, blank line before the body, body wrapping, first person, filler, session references, editorialising, and the bare `release:` subject. The rest of tone is not machine-checkable and is left to review. The `commit messages` CI job lints exactly the commits a push or pull request introduces; history written before the rules landed is not re-graded.

Two escapes exist, both narrow. A message may waive one **named** wording rule with a `Lint-skip: <rule>` trailer (`Lint-skip: session-narration`) for the residual case where a pattern cannot tell a real ambiguity apart. There is no wildcard, the envelope rules are not waivable, and the waiver stays in the permanent record where review sees it. Separately, a commit git attributes to a bot (`dependabot[bot]` and friends) is not graded in `--range` mode, because its subject and body come from a template the author cannot edit; `.github/dependabot.yml` pins a conforming `commit-message.prefix` so the exemption carries as little as possible. To catch a violation before it is recorded rather than after, install the hook once per clone:

```bash
git config core.hooksPath .githooks
```

## Versioning and the compatibility contract

The project uses semver with the conventions below. The headline: **within a major line, the surface defined in [`docs/api.md`](docs/api.md) and the store schema versioned by `store_schema.SCHEMA_VERSION` are stable.** Anyone who pins `bettermemory~=9.0` gets a contract they can rely on. The current major is 9. The rules below have held across every major line since 1.0; they describe the project's stance on stability, not a one-off cleanup.

### Surface (the five MCP tools)

Stable within the current major (9.x):

- Tool names. `memory_search` will not be renamed to `mem_search`.
- Required parameter names and positions. `memory_remove(id, reason)` will not flip to `(reason, id)`.
- Default values for optional parameters. `memory_search.expand_top` defaults to `False`; `memory_search.mode` defaults to `"hybrid"` (since 2.6.8).
- Closed-set string values for enum-typed parameters. `confidence` is `"low"` / `"medium"` / `"high"`; `category` is `"fact"` / `"user-inference"` / `"ambient"` / `"hunch"`; `mode` is `"keyword"` / `"bm25"` / `"hybrid"` (the pre-4.0 `"semantic"` value went out with the embedding lane); `link.type` is `"supersedes"` / `"contradicts"` / `"extends"` / `"depends_on"`.
- Return-shape keys for the same status. A `memory_write` response with `status="duplicate"` will continue to carry a `matches` list.

Permitted within a major:

- Adding new tools. Strangers do not break when their pinned client ignores tools it does not know about.
- Adding new optional parameters to existing tools, with defaults that preserve current behavior.
- Adding new fields to return shapes.
- Adding new return-status values to existing tools (clients should treat unknown status strings as a soft error and fall back to `memory_show`-style verification).
- Adding new enum values to the closed-set parameters above. Forward-compat: e.g. a future `link.type` like `"refines"` would load as an unknown link type on older readers without failing the whole record (the policy `MemoryLink`'s loader has enforced since 2.0).
- Tightening validation in ways that turn previously-undefined inputs into clear errors. Loosening validation in ways that accept previously-rejected inputs is also permitted.

Forbidden within a major:

- Renaming a tool or parameter.
- Removing a tool or parameter.
- Changing the type of a parameter or return field.
- Changing the default value of an optional parameter.
- Changing the meaning of an enum value (for example, redefining what `"explicit-statement"` means as a `source`).

### On-disk format (`store_schema.SCHEMA_VERSION`)

`SCHEMA_VERSION = 1` is the constant in `src/bettermemory/store_schema.py` (re-exported by `store.py`), recorded in the store's `meta` table beside the tokenizer and engine fingerprints. The 9.0 store is one SQLite file whose tables are the fold of a hash-chained log; `models.SCHEMA_VERSION`, the frontmatter version every 1.x through 8.x memory file carried, stays at 1 for the frozen v8 readers and the mirror, which still read and write those files.

Within a major, all changes to the store schema are **additive only**: new nullable columns, new tables, new log kinds, never a renamed or removed column, never a re-defined one. A step that changes the data within that schema may still ship within a major when it raises at most `min_writer_revision` ("Store versions", below). A reader from a later minor opens a store written by an earlier minor without a migration step, and a reader from an earlier minor opens one written by a later minor as long as the later minor only added what the earlier reader ignores. A log kind added in a later minor is folded by an earlier reader as a telemetry row, which is the rule that keeps the chain verifiable across minors.

### Store versions: who may read and who may write

Two builds of one major meet on one store: the daemon keeps a newer daemon running beside an older client, and an older CLI writes the store directly. So a store records which builds may read it and which may write it, and every open checks (`store_versions.check_versions`). The vocabulary is two integers and a package version, each with one job; all four live in the store's `meta`:

- `schema_version` (`SCHEMA_VERSION`): the major line's format. It moves only with a major release, and every build refuses a store whose value is above its own, including the builds from before this contract.
- `schema_revision` (`SCHEMA_REVISION`, 9 since 9.0.0): what the store holds within that format. A change to what a build writes raises it.
- `min_reader_revision` and `min_writer_revision`: the lowest revision that may read the store, and the lowest that may write it. `MIN_READER_REVISION` and `MIN_WRITER_REVISION` are what a store a build creates carries.
- `engine_version`: the package version of the newest build that opened the store to write, in release order (`_daemon_client.version_key`, a local `+...` part left off). It names a build in messages; nothing gates on it.

The rule every open applies, in this order:

1. A build whose `SCHEMA_REVISION` is below `min_reader_revision` refuses the store (`StoreVersionError`, a `ValueError`), naming the newest writer.
2. A build whose `SCHEMA_REVISION` is below `min_writer_revision` opens the store for reading only: its connection refuses every write as on read-only media, and the owner's open neither rekeys, binds the key ring nor anchors. Its reads still answer: a tool resolves its caller in a transaction that is rolled back (`store_versions.writes_rolled_back`), and a write through a tool is refused in words.
3. Otherwise the store's schema steps run (`store_steps.run_steps`, below): the owner's open (the daemon, the CLI, the hooks and the migrations open through it) applies each step numbered above `schema_revision`, in order, and each records its number as the revision and raises the minimums to its own, never lowering one. The owner's open then names its build in `engine_version` when it comes later. A reader's open records no step: it adds only what every open but a read-only one adds where a store lacks it (the membership tables and indexes, step 2's `returned` among them, and the store id: `store_schema._add_membership_tables`; not step 3's index of the questions, which only the step adds), and while a step that is not additive is pending it reads the store as it stands with every write refused (`PRAGMA query_only`), as `backup verify` and `backup restore` read a bundle taken before the step.

A store from before the contract (9.0.0rc13 and earlier) carries no revision and no minimums; they read as 0, so every build opens it, and its first writing open records them with step 1. A value that is not a whole number refuses the open: `meta` is not authenticated, and guessing would admit a build the store's writer kept out or keep out one it admitted.

What a change raises, decided by who could be misled by it:

- A change older readers and writers both leave alone (a plain table, a nullable column or an index on columns that only newer builds read, as the next paragraph limits them) raises `schema_revision` only.
- A change older writers would leave stale (a column or table every write must keep up, a value derived from fields an older writer edits) also raises `min_writer_revision` to the new revision: older builds still read the store and open it for reading only.
- A change older readers would misread (a renamed, removed or redefined column, a changed fold for an existing log kind, a new log kind that mutates a table older builds fold, which their `log verify` would then read as tampered) also raises `min_reader_revision`. A new value of a field the models check, such as a memory's category, is such a change: an older build refuses the record that holds it, and with it every search that reads the record, and its `log verify` reads the row as tampered. `hunch` came in before 9.0.0, so only the release candidates before it meet that. Within a major that is not allowed: it is a major release, which moves `SCHEMA_VERSION` too, so the builds from before this contract refuse the store as well.

What a later build may add without raising `min_reader_revision` is decided by the older build's admission check (`store_admission.admit_store`, ENG-172), which every opener runs before it reads a value from the file and which is the boundary of what runs on its connection: a table, index, view or trigger runs SQL on that connection whenever the build reads or writes beside it, and the check refuses every object that could run SQL the file chose. It admits, beside its own schema:

- a plain table (not a virtual one) with no generated column, no CHECK, no foreign key and no default but a literal (`NULL`, `TRUE`, `FALSE`, a number in SQLite's decimal, exponent or hex form, a string or a blob);
- a column on one of its own tables with no default or a literal one, and `NOT NULL` only with a default;
- an index on columns alone: no expression, no `WHERE`, no collation but SQLite's own (`BINARY`, `NOCASE`, `RTRIM`), and not unique when the table is one of its own.

Each goes under a name none of its own objects has, in any case: SQLite compares names without regard to case.

Its own tables it holds to the shape it gives them (`store_admission.shape_refusal`): each column it declares, with its type affinity, NOT NULL, default and place in the primary key, and its UNIQUE and PRIMARY KEY keys with their collations and no other, WITHOUT ROWID when its own is, read with `PRAGMA table_xinfo` and the constraints' indexes rather than from the text, which SQLite rewrites on `ALTER TABLE`. A column a later build added passes, as does one of `store_schema._OPTIONAL_COLUMNS` that a store from before its step lacks. This closes what admitting a later build's plain table opens: an older build admits a table under any name it does not use, so a store can hold one under the name a later step creates with `CREATE TABLE IF NOT EXISTS`, which would take it as made; the later build refuses that store at every open instead. The full-text table's shadow tables are FTS5's, whose shape may differ between SQLite's versions, and are held to their kind and indexes only. `tests/fixtures/release_schemas/` freezes the schema each release created, and `tests/test_store_admission.py` admits each.

Those raise `schema_revision` only, or `min_writer_revision` too when an older writer would leave them stale. Everything else that build's admission refuses before it reads a value: a view, a trigger it did not write, a virtual table, an index on an expression or with a `WHERE`, one of its own indexes, triggers or full-text table with another text or under another table, a generated column, a CHECK, a foreign key, or a default that is an expression, on any table; a unique index on one of its own tables, the full-text table's shadow tables among them, whether a `CREATE UNIQUE INDEX` or a `UNIQUE` or `PRIMARY KEY` its own table text does not have (its `INSERT OR REPLACE`, `INSERT OR IGNORE` and FTS5's replace would delete or drop rows without a word, and `log verify` would then read the chain as tampered); and a `NOT NULL` column with no default that its own table text does not have (every insert it makes would fail). A change that adds one raises `min_reader_revision`, as a change older readers would misread does (the third case above), since the older build cannot open the store either way. It then says so: a file its admission refuses whose `schema_revision` is above its own is refused with a `StoreVersionError` that says to upgrade (`store_admission.LaterStoreError`, a `StoreRefusedError` too, so every opener reports it as it reports a refused file), in `check_versions`' words when `min_reader_revision` is above its own as well, with what its admission refused named either way, and not as a file it did not write. Its `meta` is read for that only when it is a plain table the admission's table check passes, in a deadline window of its own and under the same length limit. `tests/test_store_admission.py` holds each case.

A change to how the store's index text is spelled is one older writers would leave stale. That is anything that moves `search_lexicon.tokenizer_fingerprint`: a table in `search_lexicon` (a stopword, a stem exception, an acronym plural), a rule of its code that a probe exercises (a code change no probe exercises adds one that does), or the FTS5 table's definition. It ships as a step of its own that raises `min_writer_revision` to its number and may add nothing else, so its `apply` finds nothing to do. The newer build's owner's open runs the step and then re-spells every row (ENG-100, `store_index.rebuild_index`, under the write lock: 0.53 s for 5,000 memories, 6.9 s for 50,000, 34 s for 250,000), and a build with the older tokenizer then opens the store for reading only: it writes no row in the old spelling and does not re-spell the store back at its own owner's open. Two installs of different tokenizers on one store would otherwise do that at every owner's open. That build's searches miss the rows the new spelling holds until it is upgraded. `tests/test_store_tokenizer.py` pairs each fingerprint with the revision of the step that introduced it and fails until a new fingerprint has one.

A change to the schema ships as a numbered step in `store_steps.STEPS`: the next number, which becomes `SCHEMA_REVISION`, with the minimum reader and writer revisions a store needs once the step has run, decided by the list above. `MIN_READER_REVISION` and `MIN_WRITER_REVISION` are the highest any step names, and `tests/test_store_steps.py` pins the three. `Store.create` writes every step's tables, so a new store starts at the newest revision, and every step is idempotent. `meta`'s `schema_steps` lists each step the runner applied, with its build, its time and its backup; no check reads it.

- An additive step adds only what a store lacks (`CREATE ... IF NOT EXISTS`, a column every reader may ignore), takes its own transaction, and leaves a file it cannot write as it is; the runner records it after it runs, so a crash between the two runs it again and finds nothing to add. Step 1, the membership tables and indexes of decision D9 (`_add_membership_tables`), is one; `Store.open` also runs it at every open, as before the runner. Step 3 (ENG-215), the index of the questions by state and kind (`_add_proposals_index`), is one that raises `schema_revision` alone; only the step and `Store.create` add it, since a store without it reads the questions by a walk of the table. A step that adds a column to a table an earlier build created (`ALTER TABLE ... ADD COLUMN`) lists it in `store_schema._OPTIONAL_COLUMNS`, or the admission's shape check refuses every store from before the step before the step can run; the test that admits each release's frozen schema fails until it does. An additive step must not add a column to a table the log folds until refold compares over the columns both sides hold: a reader's open does not run the step, so that build's `log verify` of a store not yet opened to write, and its `backup verify` of every bundle taken before the step, would read the missing column as tampering.
- A step that is not additive changes what is there. The runner takes the store's write lock, reads the revision again under it, writes a backup bundle of the store as it stands (`backup.create_backup`, signed when the store's key is held), verifies it (`backup.verify_bundle`, which folds the bundle's log again: about a third of a second for 5,000 memories), then applies the step and records it in that one transaction. A crash or an error at any point leaves the store as it was, readable and writable by the builds that used it before, and the bundle in place; the next owner's open backs the store up again and runs the step. A step whose backup fails or does not verify does not run, and the open fails naming why. A reader's open of a store waiting on such a step reads the store as it stands and writes nothing, so a step must leave the store readable by its own build before it has run. The steps run before the owner's open claims the key ring (`Store.open`), so an owner's open of a second file that carries a store's id while the ring is bound to another runs a step and signs its bundle's manifest with the ring's key before it goes on as a reader; 9.0 ships no step that is not additive, and `backup create` already signs any file that carries the id.

`tests/test_cross_build.py` opens a store a later build changed with this build, and a store this build or one from before the contract wrote with a later build, simulating the other build by patching `SCHEMA_REVISION`, the minimums, `store_steps.STEPS` and `bettermemory.__version__`: the other build is this one patched, not a release's code. A step that changes what one build may do with another's store adds its case there. CI's `cross-release` job runs a release's code: the newest release of the major on PyPI at or below the checkout's version (`tools/ci/previous_release.py`), installed as of its wheel's upload, against the checkout built as the next candidate when the two carry one version (`tools/ci/cross_release_builds.py`). `tests/test_cross_release.py` has each build search, write and verify the other's store and backup bundles, the release's shim, `status` and session-start hook work against the checkout's daemon, and the checkout's `up` replace the release's daemon under an open shim, which follows it and asks for a client restart.

Step 4 (ENG-253, ENG-280) records optional `verified_path_targets` and
`verified_absent_path_targets` fields in signed payloads. Record reads
recover them through the row's `log_mac`; per-machine stamps read the
latest matching verification payload. The physical record and stamp
tables retain the shape rc3's fold compares in full. The step raises the
revision alone, keeping reader minimum 1 and writer minimum 2. Unset
fields are omitted from signed record payloads so ordinary records remain
writable by an older build. Builds with the unknown-field guard refuse
rewriting affected records; a pre-contract writer's replacement has its
own signed payload, so it cannot inherit stale target metadata.


Step 5 (ENG-267, ENG-275, ENG-234) adds the plain
`native_membership_rows` table and its `native_member_put` and
`native_member_delete` log kinds. An exact row containing surrogate-escaped
filesystem names is stored as ASCII JSON, keyed by its original membership
kind and ASCII JSON key. A Unicode-keyed legacy row keeps its IDs and
conservative evidence; a non-Unicode path key has no legacy row. Reads merge
the exact rows with legacy rows before filtering and ordering, without
confusing a filename with its printable escape spelling. Native record
origins travel as the optional `native_origin` string in the signed put
envelope and mirror frontmatter; legacy origin columns keep only Unicode
fields. The log escapes unpaired surrogates while preserving every existing
UTF-8 spelling. Reader minimum 1 remains; writer minimum 5 prevents older
contract-aware writers from overlooking native views or losing the origin
extension. The pre-contract builds described below still ignore minimums.
Before raising a writer minimum that could
exclude a pre-revision-5 connection, the opener blocks new opens and proves
that no other SQLite connection remains open. It refuses without running a
step until those connections close. Revision 5 also rechecks the minimum
inside each write transaction; a connection opened before a later upgrade
then becomes read-only before changing records or writing checkout tokens.
Read-only membership simulations remain temporary and roll back together,
including nested reads.

Step 6 adds `log_by_session`, an index of the log's rows by session and
sequence number, which a session's recall state is rebuilt through
(`Store.session_events_of_kinds`). An earlier build never reads it and
SQLite keeps it up under that build's writes, so the minimums stay at 1
and 5, and that build's admission admits it as a plain index on columns.
Only the step and `Store.create` add it; a store without it reads a
session's rows by a walk of the kind index.

Step 7 changes nothing in the file. It numbers the `erased` rows that
forgetting a memory writes (`store_forget.py`): an earlier build would
report the log payloads they replaced as tampering, and would free pages
without clearing them. The step leaves the minimums at 1 and 5, and the
write that first forgets a memory raises both to 7 in that store alone
(`store_versions.raise_minimums`), in its own transaction. This is the one
place a minimum is raised by a write and not by a step, because the
reason for raising it is there only once the write is.

A field a later build adds to a record (`Memory`, `TombstonedMemory`) travels in the payload of the record's put, is optional like every field added within a major, and raises no minimum: an older reader reads the record without it, and an older writer refuses every change to a record whose last put carries a field its model does not define (`UnknownFieldsError`, a `ValueError` naming the fields) rather than write the record back without it. Round-tripping the field would keep its bytes and lose whatever the later build ties to the fields the older one edits (a body edit clears the verification it vouched for), so the older writer leaves such a record to the build that understands it. The same holds for a removal, a restore and a purge; a prune and a scope rename leave such a record and go on to the rest. Such a field may be read from its signed payload, or get a column of its own only when every supported reader's fold leaves unknown columns out (`store_rows._table_rows` compares the columns that build knows). It never occupies part of a column an older build compares, where that build's `log verify` would read every such row as tampered. The rc3 rollback contract requires the signed-payload form because its fold compares every physical column.

The builds from before this contract read none of the three revision keys: they open and write a store whatever its minimums say, and only `schema_version` keeps them out. They also drop a field they do not define when they write its record back.

### A client and a daemon of different versions

The plugin runs its own version (`uvx bettermemory==X`) and moves when the plugin is updated, while a `uv tool install` or a venv beside it does not, so a client (the shim, a hook, a CLI command) meets a daemon of another version on one store. A client keeps a daemon of its own version or a newer one and replaces an older one, or one whose version it cannot read (`_daemon_client._keeps`); two installs therefore never restart the daemon under each other, and the newer one's daemon serves both.

So within a major the previous release's client must keep working against the next release's daemon: the state file's keys, `/health` and its proof, the bearer token, `/mcp` and the hook paths stay readable by it, and a change that cannot keep them so is a major release. The shim forwards `tools/list` and `tools/call` and carries the daemon's instructions, so an older shim serves the newer daemon's own tools. What it cannot follow is a daemon replaced while its session is open: the MCP client keeps the tools and instructions it loaded at the session's start. A shim that finds its store's daemon again at another version serves through it and logs one warning per version asking for a restart of the MCP client (`_daemon_client._session_version`). `tests/test_shim_versions.py` runs this build's shim against this build's daemon reporting the next candidate.

### Deprecation cycle

When a tool, Python API, config key, parameter, or field is destined for removal at the next major bump:

1. The deprecation lands in a minor of the current major with a `Deprecated` entry in the changelog. The entry names the deprecated surface, the replacement (if any), and the planned-removal target version.
2. The implementation emits a runtime warning when the deprecated surface is used, with the same replacement pointer. Which channel carries the warning depends on who consumes the surface: two lanes, described below.
3. The deprecated surface keeps working, as semver requires, until the next major.
4. That major removes it, and its release notes list every removed item.

Write step 1's planned-removal target as the *next* major at the time of writing, and re-target it if the surface outlives that major. The `origin.py` trio below is the worked example of the failure mode: it was deprecated against 4.0, 4.0 and 5.0 both shipped as removal releases without taking it, and the messages went on naming a version that was already history. Nothing forces the removal except the release that decides to take it; 7.0 took it.

The two warning lanes, keyed on who the consumer is:

- **Python-API deprecations** (functions, methods and parameters, the surfaces *code* imports and calls) use `warnings.warn(..., DeprecationWarning, stacklevel=2)`: raised per call, on Python's standard warnings channel. That channel is the one downstream tooling already hooks: this repo's message-pattern `filterwarnings` line escalates our own deprecations to test errors, and consumers get `-W` policy flags and their own pytest fences for free; display policy belongs to the consumer's filters, not to us. `stacklevel=2` attributes the warning to the caller's frame, so each call site is the one pointed at. The worked example was the trio in `src/bettermemory/origin.py` (`commits_since`, `commits_touching_pathspecs`, `commits_since_touching_paths`): deprecated against 4.0, re-targeted at 6.0 and then 7.0, removed in 7.0.0. Its messages followed the shape `<name> is deprecated and will be removed in bettermemory <version>; <replacement guidance>`, which every future deprecation keeps. The phrase `deprecated and will be removed in bettermemory` is **load-bearing**: the message-scoped `filterwarnings` regex in `pyproject.toml` keys on exactly that text, and the "Deprecation fence" tests in `tests/test_origin.py` scan the package for every `DeprecationWarning` and pin its message against the regex, so a reworded message would silently escape the fence. Do not also log from API deprecations: production log readers are not the audience, and the warnings channel already carries it.
- **Config-key and other runtime-operational deprecations** (TOML keys: anything an operator *sets* rather than code calls) log a one-time WARNING per process via `log.warning`, guarded by a module-level seen-set: `_warn_removed_key` in `src/bettermemory/config.py`, whose one-shot guard `_DEPRECATED_KEY_WARNED_PATHS` holds each config file and key or section already warned about, is the pattern every removed key and section goes through. Their consumers read server logs, not the Python warnings channel: a `DeprecationWarning` is default-invisible in production (Python's default filters silence it outside `__main__`, and it lands on stderr rather than the log stream), and per-call logging would spam a long-lived server that rereads config on signal.

Patches and bug fixes do not count as "uses" of the deprecated surface for the warning; the warning fires when *callers* use the surface. The implementation may continue to call into the deprecated path internally for compatibility; in the API lane that means routing internal callers through a non-deprecated module-private seam rather than letting internal frames trip the warning (the pattern the deprecated commit-count trio in `src/bettermemory/origin.py` followed until 7.0.0 removed it).

### Major bumps

A major bump is reserved for genuinely breaking changes:

- Any of the "forbidden within a major" list above.
- A non-additive store schema change (a renamed or removed column or table, a changed fold for an existing log kind, a `SCHEMA_VERSION` bump).
- A change in the relationship between tools (for example, requiring a `memory_show` before a `memory_update`, which is optional today).

The 2.0 and 3.0 releases are the examples of what does *not* require a hard-break major bump under this policy: 2.0 shipped nine additive features with no renames, and 3.0 trimmed defensive `bettermemory.server` re-exports after verifying zero in-tree consumers, a soft API break narrow enough to be the *only* break in the release. Each bump was a scope signal to consumers ("the surface meaningfully grew" / "an import path you may have relied on is gone") rather than a wholesale compatibility break.

4.0, 5.0 and 9.0 are the examples of what *does*. The first two removed whole surfaces the "forbidden within a major" list protects (4.0 the embedding lane, 5.0 the web UI), and 9.0 replaced the store: one SQLite file with a signed log in place of a markdown directory with a derived index, twenty-seven tools reduced to five, and ten off-by-default flags removed with their code. The 8.x directory is imported once by `bettermemory migrate v8` and never written again.

Every major bump ships with:

- A `Migration` section in the release's `CHANGELOG.md` entry (or its own `docs/migrations/<from>-to-<to>.md` if substantial) walking the user through the upgrade; 9.0.0 is the most recent example.
- A `bettermemory migrate <subcommand>` for any breaking store change. The migration is idempotent (re-running imports only what is new) and atomic (one transaction; a failure part way leaves the store as it was). `bettermemory migrate v8` is the pattern.

## High-leverage contributions

- Run `python bench/surface_use.py` against your own store and tell us the
  counts it prints: how much of what bettermemory shows by itself gets used
  is known from one user's data.
- Setup notes for MCP clients beyond the ones in
  [docs/clients.md](docs/clients.md).
- Reports of stored memories that misled you in a way the verification
  surface did not catch; those locate exactly where the drift
  detection needs to widen.

## Project values

These are not rules so much as the trade-offs the project makes consistently. Use them to judge whether a change is in or out of scope:

- **Memory is opt-in retrieval, guarded where it is not.** Indiscriminate auto-injection is the failure mode this project exists to fix. The two surfaces that put context in front of the model unasked, the session brief and the prompt recall, deliver pointers and never bodies: an id and an 80-character summary (the recall adds a matched snippet of at most 100 characters), eight standing and eight work pointers at most at session start and three per prompt, and no id twice in a session segment. Each has an off switch (`[behavior] session_brief = false`, `[behavior] prompt_recall = "off"`). Default-to-not-retrieve over default-to-include.
- **False negatives beat false positives.** Missed context the user supplies in one followup turn is much cheaper than irrelevant context cascading through a conversation.
- **The store is the user's data, and it keeps receipts.** One SQLite file the user can open with `sqlite3`, export as JSON or as the 8.x markdown directory, and audit with `bettermemory log verify`. Code that obfuscates the records (encoding bodies, hashing them, anything that requires the running server to read them back) is out; the log's MACs authenticate the rows; they do not hide them.
- **Disclosure beats caveats.** The "Limitations" section of [`docs/internals.md`](docs/internals.md) lists what the project does not do. New limitations land there explicitly when discovered, rather than being papered over in a footnote elsewhere.
- **Static surfaces beat configuration.** Each new config-toml-knob is friction and documentation debt; default behavior should be sensible without ever editing the file. A setting exists only where a user or an administrator must decide it, and the shipped config names that decision in one sentence above the key; 9.0.0rc20 fixed eleven `[behavior]` knobs no one decided at their defaults. 9.0 removed ten off-by-default flags with their code because none had earned its keep on a measurement.

## Releasing

Out of scope for typical contributions, but documented for completeness in [`docs/release.md`](docs/release.md). Releases are cut by project maintainers via tag push; trusted-publishing on PyPI handles the rest.

## License

By contributing, you agree your contributions land under the project's MIT license. See [`LICENSE`](LICENSE).
