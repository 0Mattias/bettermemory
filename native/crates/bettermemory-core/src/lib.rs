//! The core of bettermemory 9's native build: the parts of the Python
//! reference that need no database, reproduced exactly.
//!
//! - [`config`]: the settings: the config file's loader, the managed
//!   file's pins, the first-run write, and `config check|show|path --json`;
//! - [`difflib`]: `difflib.unified_diff` as `history._body_diff` calls it
//!   (the matcher with autojunk, the grouped opcodes) and `str.splitlines`;
//! - [`identity`]: a request's caller as the reference resolves it, its
//!   leaves first (the declared-value check, the actor rule, `resolve`),
//!   the first usable `file://` root and `workspace_declaration`; in
//!   `identity::wire` the wire path (`prime_roots`, `middleware`) over a
//!   request context and a roots channel the transport implements;
//! - [`session`]: `session.py` whole: the per-session state (scopes, the
//!   turn counter, use-tokens), the per-client registry and its LRU;
//! - [`use_tokens`]: the per-turn use-token bookkeeping of
//!   `handlers/_shared.py` (the turn bump and its auto-commit, the expiry
//!   drain and its event, the settled-`use` scan, the hits' tokens);
//! - [`handler_log`]: the handlers' event log over the telemetry
//!   recorder and the store's backward event read (`HostLog`), with the
//!   recorder's and the read's raises carried as the store exception;
//! - [`json`]: `json.dumps` as the reference's call sites spell values
//!   (the log payload's canonical text among them) and `json.loads`;
//! - [`native_text`]: exact native strings at UTF-8 boundaries (the
//!   surrogate test, `utf8_text`, `encoded_json`, `origin_projection`);
//! - [`caches`], [`daemon_client`] and [`install_hints`]: the registry of
//!   module-level caches, the hook client's budget constants and
//!   `hook_budget_seconds`, and the install-command spellings;
//! - [`daemon_state`]: the daemon client's state files: the state
//!   directory, the canonical store path and the `daemon-<digest16>` names
//!   of the state, log, lock and spawn-lock files, and the state file's
//!   read, owner-only atomic write and pid-guarded removal;
//! - [`daemon_spawn`]: how a client starts a daemon: the child's pinned
//!   environment, the state folder a daemon started by hand enters, the
//!   owner-only log, the detached launch over a process trait, and the
//!   message of a child that exited before it answered;
//! - [`daemon_wait`]: how a client waits for its store's daemon: the
//!   proven answer, the session's versions and the restart warning, the
//!   wait on a child it started or on a lock holder, and the machine's
//!   child launcher;
//! - [`daemon_lock`]: the store's advisory locks (`try_lock`,
//!   `acquire_lock`, `release_lock`, `daemon_locks`) and `pid_alive`;
//! - [`daemon_loop`]: the daemon's serve loop around its store: the lock
//!   held while it serves, the orphan's save and settle, the optimizer;
//! - [`sync`]: sync between one owner's devices, native only: a memory's
//!   versions, and what two devices holding different ones end up with;
//! - [`in_force`]: what is in force at delivery (`in_force.py` whole):
//!   the supersession head, the newest extender, the held slot;
//! - [`admission`]: `admission.py`'s vocabulary beside `store::caller`'s
//!   `Admission`: `DriftScope`, `CountedRecords`, `EveryRecord`,
//!   `admitted_nothing`, and `recorded_caller`, the caller a store
//!   recorded at a path, read without writing a row;
//! - [`admission_handle`]: `admission.Admission` as one stateful handle:
//!   the homes rows read once per id across clones and `on`, the
//!   surface's memoized answers, and the crate's admission traits over it;
//! - [`health_summary`]: `health_summary.py` whole: the default health
//!   answer and the answer naming sections;
//! - [`health`]: `health.py`'s `compute_health`: the report's buckets and
//!   recommendations, with the commit drift of the caller's repository and
//!   of the others read through `EstateReads` ([`live::health`] serves it);
//! - [`health_model`]: the report model of `health.py`, whole in three
//!   units: the dead-weight, contradiction and hook-telemetry predicates,
//!   the applied tiers, and the per-memory, per-marker, per-scope and
//!   per-actor report types with their `to_dict`; the actor slices, the
//!   verification, commit-drift and cross-repo debt rollups, the
//!   cold-endorsement predicate and bucket, and the silent-miss types;
//!   unit 3 (`health_model::report`): the recommendation and provenance
//!   types and `HealthReport` with its `to_dict`;
//! - [`health_stats`]: the rollup arithmetic of `health.py`
//!   (`health_stats.py`), its first unit: `_StatsAccumulator`, the one walk
//!   over the event log, with `_parse_silent_miss_event` and the
//!   `_AccumulatorRollups` record it freezes, and the typo check behind
//!   `rare_scopes`;
//! - [`health_recommend`]: `health_recommend.py` whole: the
//!   recommendations distilled from a finished `HealthReport`, each kind
//!   at its floor with the reference's texts, counts and capped ids;
//! - [`health_render`]: `health_render.py` whole: `render_text`, the
//!   report as the plain text `bettermemory health` prints, and
//!   `render_json`, its dict as indented JSON;
//! - [`eval_model`]: the eval family's model (`eval_model.py`), its first
//!   two units: the defaults, `RateCI` with the Wilson interval, the two
//!   row types, the `--since` and `--until` parsing and the window, and
//!   the silent-miss readers of one event; unit 2 (`eval_model::rules`):
//!   the threshold and widening rule registries, the sweep row, the
//!   replayable-audit walk, `_probe_query_display` and the widening
//!   detail types; and its last two, unit 1b (`eval_model::split`): the
//!   surfaces' split on each show's rule with the membership delta, and
//!   unit 3 (`eval_model::tools`): the tool-usage tables and
//!   `ToolUsageRow`;
//! - [`eval`]: `eval.py`, its first four units: `EvalReport` with its
//!   `to_dict`; `compute_eval` and `_eval_report`, the report from the
//!   walk, the audit tally and the cold rows; (`eval::sweep`) the
//!   threshold sweep, the logged misses replayed under each rule; and
//!   (`eval::usage`) the admin-recorded classification, the tool-usage
//!   rollup and the report document;
//! - [`eval_render`]: the eval family's renderers (`eval_render.py`), its
//!   first unit: `render_text` for the rate trio with the review and
//!   surfaces sections and the helpers it calls; and unit eval_render-3a:
//!   `render_threshold_sweep_text`, and (`eval_render::markdown`) the
//!   markdown report's cell escape, rate cell, counted phrases,
//!   denominator note and recall surfaces section with its rule split;
//!   and unit eval_render-3b: `render_tool_usage_text`, and the markdown
//!   report's own sections with `render_report_markdown`;
//! - [`eval_rates`]: `eval_rates.py` whole, the steps of
//!   `eval.compute_eval`: the one walk of the event log with its search
//!   and use counts, the audit telemetry resolved against the
//!   invalidation markers, and the cold-endorsement rows;
//! - [`health_roots`]: `health_roots.py`'s estate progress cursor;
//! - [`float_repr`]: Python's `float.__repr__`, and `format` with `'.Nf'`
//!   and `'g'` (`format_fixed`, `format_general`);
//! - [`datetime`]: the datetime spellings and readings (`fromisoformat`
//!   with stated difference D1: a sub-second offset of zero whole seconds
//!   whose fraction follows the seconds kept in a text CPython 3.14 reads,
//!   as 3.13.18 and 3.14 keep it);
//! - [`argparse`]: the flat-parser subset of `argparse` the hook mains
//!   parse through, its first two units (optionals and positionals of one
//!   argument, the error exits and the usage line; subparsers and the
//!   PARSER `nargs`; `type=str` and `type=int`);
//! - [`transcript`]: a transcript read from its end, whole: the reader,
//!   the Stop turn, interrupted turns, the owner's words and the
//!   compaction marker (`ReverseLines`, `_row`, `_prompt_id`,
//!   `stop_turn`, `interrupted_turns`, `owner_words`, `compact_marker`),
//!   with the file
//!   and `owner_prompt.py` as traits;
//! - [`owner_probe`]: `owner_prompt.py`'s `_ENVELOPES` and `probe_text`
//!   over pyre, `owner_text` over them, and `probe`, the `Probe` the
//!   capture and the audit pass (units hb_stop, hb_recall-1);
//! - [`owner_prompt`]: `owner_prompt.py` but `probe_text`, which callers
//!   supply as a `Probe` ([`owner_probe`] holds it);
//! - [`policy`]: `policy.py` whole: the `[policy]` refusal of a write
//!   tool's override flags and its audit row;
//! - [`handler_update`]: the carried leaves of `handlers/update.py`
//!   (unit h_update-1): the memories an edit rests on the user's words
//!   for, the dropped supersedes links, the guard's row on commit, the
//!   policy and request checks, and the scopes and confidence an edit
//!   leaves;
//! - [`handler_update_edit`]: what an edit leaves, from `handlers/update.py`
//!   (unit h_update-2): the category, the body after the five write gates
//!   with their refusals and override evidence, the links, the guard on
//!   the change and whether the edit owes its standing answer;
//! - [`origin_history`]: how `origin` reads a repository's history: the
//!   leaves and the memo of author dates, and (`origin_history::located`)
//!   the repository's key, the history guard and the shallow cuts
//!   (`cuts_in`);
//! - [`origin_reach`]: units origin-3a and origin-3b of `origin.py`: the
//!   repository root and head reads (`repo_toplevel`,
//!   `repo_toplevel_and_head`, `toplevel_and_head_from_files`,
//!   `head_sha`), `commit_reachable`, the reachable walk
//!   (`_walk_reachable`) and (`origin_reach::walk`) its process-wide memo,
//!   `commits_since_anchor` and `_held_anchor`;
//! - [`origin_capture`]: unit origin-1 of `origin.py`: `capture`,
//!   `_resolved` and `capture_caller`, the caller's origin answered from
//!   the process's origin cache or the three git probes, with the reads a
//!   trait and their production binding (`Live`);
//! - [`origin_model`]: `Origin` as a caller captures it, the stored part
//!   with the private capture state beside it;
//! - [`origin_dates`]: the author dates a drift count is read off, its
//!   git-asking leaves (the log reads, why `git log HEAD` was refused,
//!   the extension of a remembered history), (`origin_dates::memo`)
//!   the memoised read of a head's whole history and
//!   (`origin_dates::paths`) the hold on the shallow file and the readers
//!   of the commits touching claim pathspecs;
//! - [`origin_pathspecs`]: units origin-4 and origin-5 of `origin.py`:
//!   a record's claimed paths as repository-root-relative pathspecs
//!   (`resolve_repo_pathspecs`) and the pinned `-U0` patch stream of the
//!   named commits (`commit_patch_stream`);
//! - [`origin_patch`]: `origin_patch.py` whole: the size bound a
//!   window's patch is read under (`too_large`), the patch over the
//!   commits whose blobs a partial clone holds (`local_patch_window`), and
//!   the memoised listing and check they share (`listed`, `held`);
//! - [`unicode`]: normalization, case mapping and the character classes,
//!   XID_Start and XID_Continue (`unicode::xid`, `str.isidentifier`), the
//!   names `\N{...}` reads (`unicode::names`), over tables generated from
//!   the reference Python's Unicode 15.1.0;
//! - [`pyre`]: Python's regular expressions as CPython 3.13.13's `re` runs
//!   them, its first units: the case folding and the test of one literal;
//!   the parser's tree and its dump, the parser's state and its tokenizer,
//!   the escapes, sets and flat sequences it reads, and `re.escape`; the
//!   repeats the parser reads and the width of a tree; `re._parser.parse`
//!   with alternatives, groups, lookarounds and inline flags, and the
//!   refusal of what the matcher has no rule for; a class
//!   compiled as `_optimize_charset` compiles it, with its opcode and the
//!   test of one code point against it; a parsed
//!   tree lowered to the engine's arena, its repeats classed as
//!   `re._compiler` classes them; a lowered program run as `_sre` answers
//!   `match`, `fullmatch` and `search`, lookarounds included;
//!   `re.Pattern` built from a pattern's text and flags, with `match`,
//!   `fullmatch`, `search`, `finditer` and `findall` and `re.Match`;
//!   `sub`, `subn` and `split` with a count, a literal or a function
//!   replacement; every pattern of the reference proven against `re`
//!   (tests only); the call-owned memo that keeps the hostile texts of
//!   the reference's patterns linear in steps, and the steps of a call;
//!   a capture group under a repeat of more than one, with `re`'s group
//!   values;
//! - [`models_text`]: the text helpers of `models.py`: a memory's slug
//!   and file name, its summary line, the truncation heuristic and the
//!   search snippets;
//! - [`standing`]: `standing.py`: its constants,
//!   the standing test, the probability check, the answer a put writes,
//!   and the lines and questions the surfaces carry; and its store
//!   reads (the body sha memo, the backlog, the standing, guarded and
//!   held ids, the refusal rows) over the `StandingStore` and
//!   `Admission` traits;
//! - [`review`]: `review.py`'s sealed tables (the related_for constants,
//!   the thresholds and their overrides, the labels and statements,
//!   `QUESTIONS` and the seal shas, the action names), the related-set
//!   records, the text one related entry shows, the roster line, and the
//!   answers with their readers, teaching errors and two checks, and the
//!   pure write decision, its replacement IDs and its event fields;
//! - [`review_counters`]: `review_counters.py` whole: its tables, its
//!   field readers, the three row readers of the event log (`IssuedRow`,
//!   `DecidedRow`, `GradeRow`) and `is_review_row`; the review chains with
//!   the closing rule, their window, the per-bucket tally (`_Tally`),
//!   `_share`, `_median` and `_iso_week`; and the review report
//!   (`ReviewReport`, `compute_review_report`) by client, model and week;
//! - [`mirror_format`]: the v8 file names and frontmatter the mirror
//!   writes (`mirror_format.py` whole);
//! - [`lexicon`]: the search tokenizer and its fingerprint;
//! - [`verify_candidates`]: the path candidates verification reads, its
//!   first four units (one candidate validated; `_BACKTICK_RE`,
//!   `_BARE_RE` and `_DOMAIN_ROUTE_RE` as hand matchers; the candidate
//!   scan of a body; the claim keys and the reads of the home and the
//!   disk, on POSIX);
//! - [`scope_match`]: `scope_match.py`'s first two units: the report
//!   types and the leaves the scope-mismatch detectors share (the roots,
//!   the home alias, the boundary and occurrence tests, the declared-root
//!   spans and cover, the evidence trim), and in `scope_match::detect` the
//!   two detectors, `detect_scope_mismatch`, the collectors of the project
//!   scopes and roots and the store read behind them (`ScopeStore`), on
//!   POSIX;
//! - [`write_gates`]: `handlers/write_gates.py`'s gate chain: the gate
//!   context and results, the gate trait, `GateDeps`, the nine gates
//!   (credential, control token, capture rules, previously undone,
//!   transient, user claim over `user_claims`, scope mismatch, active and
//!   tombstone dedup), their order (`write_gates`) and
//!   `apply_write_gates`;
//! - [`path_drift_steps`]: `_check_body_candidates`, the body-candidate
//!   pass of path drift, its effects as closures;
//! - [`attestation_paths`]: explicit path attestations compiled beside
//!   the legacy reference grammar (`attestation_paths.py` whole);
//! - [`project_file`]: the project file, its first two units (the
//!   vocabulary, `mint_id`, `render` and the id and name checks; `parse`
//!   and its bounded read);
//! - [`project_walk`]: the project file's upward walk (`Walk`,
//!   `above_start`, `find`, `_walk`, `_look`) and `write` (its third unit);
//! - [`log`]: the row MAC, the key ring and `verify_chain`, and the key
//!   ring's files (`log::ring`: the current key, the origin anchor, the
//!   binding); the segment map with the caller's key (`log::segments`)
//!   and the rows that say a history was replaced (`log::replaced`);
//! - [`machine`]: this machine's id, its first three units (the identity
//!   record, the id minted from given bytes, the clone rule; the hardware
//!   id, the hostname, the id file's object and the two files read;
//!   `open_machine` and `_write_record`, with the machine's own reads),
//!   and (`machine::fork`) `check_import_fork`, the rule by which a store
//!   copied whole takes a new store id;
//! - [`search`]: `search.search` over records in memory, bit for bit,
//!   the query-biased snippet and its memos, the token cache, each hit
//!   with its drift report and the page's claim anchors (`hit`), and the
//!   outer `search` and `rank` with the admission and writer filters, the
//!   browse, `hydrate` and the leg each hit was found by (`outer`);
//! - [`search_dedup`]: write-time dedup, the Jaccard scorer and its
//!   token cache;
//! - [`supersession`]: write-time supersession: the cue table, the
//!   patterns, the match and report models, the per-body features (cues,
//!   anchored values, proper nouns, value and anchor tokens, numeric
//!   shapes, kinship, context, surface forms), and the detector over the
//!   active records or a store's digest read best first through a trait;
//! - [`conflicts`]: corpus-level contradiction candidates: the queue row
//!   (`ConflictCandidate`, its dict form and its two hashes), the
//!   pairwise dedup scan with the negation and numeric guards that file a
//!   disagreement instead of crowning a keeper (its clause split keeps a
//!   version's dot inside its clause, stated difference D1), and the queue
//!   over the store's `conflicts` table (`conflicts::queue`: load, file, fold a
//!   scan in, resolve a verdict, split the judgeable rows, count the
//!   pending ones) through store traits;
//! - [`handler_conflicts`]: the conflicts action of `memory_admin`,
//!   `handlers/conflicts.py` whole: the judgeable queue listed with each
//!   pair's member summaries and the hint, the scan, and the contradiction
//!   and compatible verdicts with their link writes inside the queue's
//!   batch and their `conflict_verdict` rows;
//! - [`handler_host`]: the capture half of the handlers' host binding:
//!   `_handlers.capture_origin()` and `origin.capture_caller(cwd)` over
//!   `origin_capture::Live` and the process's origin cache, the class and
//!   text of what a capture raises, and the recorder's declaration and
//!   capture closures for the request's published caller;
//! - [`hook_host`]: the hooks' and recall's `origin.capture_caller(cwd)`
//!   bound to the host for the request's published caller, and the
//!   recorder a hook builds over `event_recorder::Recorder`, which keeps
//!   its first raise and writes nothing after it;
//! - [`records`]: the reference's record models (memory, tombstone,
//!   episode, origin, actor, link) validated from a payload or a row and
//!   written back, with pydantic's errors, and the result models
//!   (`records::summaries`: the search hit and the two listings' rows);
//! - [`history`]: one record's history read off the log, its first two
//!   units (the rows that name a record, with the linking records'
//!   versions and the rows that say the store's history was replaced; a
//!   row's MAC checked under its chain segment's key, and `_set`);
//! - [`history_rows`]: `history.py`'s third unit, what one log row of a
//!   record's history says (`HistoryRow`, `_changed`, `_event_detail`,
//!   `_record_row`, `_link_change_rows`);
//! - [`history_record`]: `history.py`'s fourth unit, one record's whole
//!   history (`RecordHistory`, `record_history`, `_read_history`,
//!   `_state`, `_table_kind`, `replaced_detail`);
//! - [`history_render`]: `history.py`'s fifth unit, a record's history
//!   as `memory history` prints it (`render_text` with `_actor_text`,
//!   `_value_text` and `_VERIFIED_TEXT`, and `render_json`);
//! - [`store`]: a store file read without writing to it: the version
//!   contract, the tables, the key ring from a keys directory, the chain
//!   verified on disk, the FTS5 prefilter, the additive schema steps
//!   with their leaves (`store::schema`), the steps run at the writing
//!   open in order, each recorded in meta, inside the quiescent barrier
//!   when an old writer could still be live (`store::steps`: `run_steps`,
//!   `quiescent`), the digest's questions
//!   (`store::digest_query`), the restore lock as a read
//!   and a writing open meet it and a restore holds it
//!   (`store::restore_lock`: `reading`, `admit`, `restore_state`,
//!   `acquire`, `held_here`, `probe`, `unlock`, `state_finding`), and
//!   `store_rows`' shared leaves (the
//!   membership specs, the row sort, the schema's columns, the
//!   verification row, a log row as a telemetry event and the kind sets);
//!   the membership tables' store methods (`store::membership`: the puts,
//!   deletes and control rows on the write transaction, a surrogate row's
//!   native writes beside its legacy projection, the batched reads over
//!   legacy and native rows, the membership log, the id counters,
//!   `committed_seq`, `in_batch`, `wrote_record`, the store id and its
//!   reissue); the membership model over the store
//!   (`store::membership_binding`: the model's three seams over the
//!   writing store, `Store.batch` held across the model's calls on a
//!   transaction that owns its store, `declared_scopes`, and the
//!   membership log read row by row, the record writers run inside the
//!   held batch through `batch_with` and `in_transaction`, and the alias
//!   rule's `AliasLog` over the bound store); the record writers' forms
//!   inside an open transaction (`Transaction::put_memory` and the
//!   others, `put_standing`, the episode writers) and the open store's
//!   memo identity (`WritableStore::memo_id`);
//!   `store.py`'s connection leaves and its admitted reads (`store::reads`);
//!   the finish of a committed key rotation (`store::rotation`); the
//!   keys a store opened without writing keeps
//!   (`store::key_read::open_reader`: `_open_connected`'s dispatch,
//!   `_open_reader`'s read key, `Store.can_verify`); the
//!   episode journal's reads and its chunked prune (`store::journal`,
//!   `WritableStore::prune_episode_sessions`); the upgrade's proof
//!   that no other connection holds the store (`store::upgrade`); the
//!   document frequency memo with the store's side as a trait
//!   (`store::docfreq`) and that side over a store connection with
//!   `document_frequencies`, `ranking_statistics`, an entry carried
//!   over a moved head by the log's record rows and the rows a request
//!   admits decided through it (`store::docfreq_store`: `admitted_rows`,
//!   `admitted_share`, `ranked_admitted_rows`); the search pool a
//!   request ranks, drawn through that memo (`store::pool`); the event and capture readers and the window
//!   floor (`store::event_reads`); the plain reads of the index and the
//!   records over a connection (`store::index_reads`,
//!   `store::record_reads`, with the standing rows, the linking records,
//!   the standing candidates and the mirror's memory rows; the tombstone
//!   reads, the mirror's tombstone rows and the two listings in
//!   `store::tombstone_reads`); the store's read tail
//!   (`store_versions.writes_rolled_back` as `RolledBack` over
//!   `store::membership_binding`, `verifications_for`, `list_imports` and
//!   `list_quarantine` in `store::tables`, `Store.status` in
//!   `store::status`, `_fit_read_only` as `store::key_read::fit_read_only`);
//!   the event writes with their retry and
//!   deadline, the v8 import, the migration and capture rows
//!   (`store::record_event`); the owner's writing open's upkeep with its
//!   key present, a foreign tail closed and the origin anchor settled
//!   (`store::open`, `open/upkeep.rs`), and with its key missing or
//!   foreign, the store reclaimed for the key in hand or rekeyed under a
//!   new one (`open/rekey.rs`), each path settling a restore's late rows
//!   after its upkeep; another connection to it, opened without a claim or
//!   an upkeep (`WritableStore::reopen`, `open/reopen.rs`: `Store.reopen`);
//!   the index re-spelled at the owner's writing open and on demand
//!   (`store::respell`: `settle_tokenizer`, `rebuild_index`,
//!   `cannot_write`, `tell_drift`, `drift_named`); the digest brought
//!   current by the open and by the store's method
//!   (`store::digest_mark`: `WritableStore::digest_mark`, `digest_sync`,
//!   `may_write`);
//!   the saved orphans a store was created
//!   after (`store::create::store_orphans`); a restore's late
//!   `store_restored` row, appended or withheld and named in the restore
//!   record (`store::restore_rows`: `pending`, `append_missing`,
//!   `append_for`, `settle`); and the returned marks' backfill on the
//!   writable store (`store::returned`: `missing_links`,
//!   `returned_rows`, `backfill`, `ensure_backfilled`);
//! - [`digest_reads`]: the store's lookups through the digest
//!   (`store_digest.py` 743-911): `digest_tokens_of`,
//!   `digest_scope_groups`, `digest_ambient_ids`, `digest_unanswered_ids`,
//!   `LightRecord`, `light_records` and `bodies_of` over a connection with
//!   the digest's mark from a `MarkSource`, and the one per-store memo of
//!   sixteen answers the three callers share (`digest_memo`);
//! - [`use_reads`]: the store's reads of its `use` rows and its
//!   conflicts (`store_index.py` 863-1027): `pending_conflict_pairs`, and
//!   `contradicted_at` and `negative_uses` through the per-store memo
//!   `UseReads`;
//! - [`doctor_model`]: the model of `bettermemory doctor`
//!   (`doctor_model.py` whole): the statuses with their rank and exit
//!   codes, `Finding`, `Check`, the context a later check reads,
//!   `_not_checked`, `_worst` and `_from_findings`;
//! - [`index_check`]: the integrity and optimize half of
//!   `store_index.py` (1107-1114, 1347-1686): `quick_check`,
//!   `fts_integrity`, `tokenizer_drift`, `index_report`,
//!   `index_problems`, doctor's index check (`doctor_check`) and
//!   `PRAGMA optimize` for the daemon (`optimize`, `optimize_apart`);
//! - [`doctor_store`]: doctor's store, key, restore and index checks
//!   (`doctor_store.py` whole): `check_store` with the class of a refused
//!   open (`OpenFailure`) and its remedy (`open_remedy`), the head against
//!   the log's end (`head_finding`), `check_restore` and `check_index`,
//!   every effect an argument;
//! - [`store_refusal`]: the stores a hook refuses before it starts a
//!   daemon (`_store_refusal.py` whole: `bundle_refusal`, `restore_state`,
//!   `restore_refusal`, `store_refusal`);
//! - [`membership_records`]: the vocabulary and records of the membership
//!   model, units 1 to 4 (the legacy ask rule and the helpers that
//!   compare, join and rebase recorded paths in either spelling; the
//!   manifest's JSON and match, the reader traits and the checkout,
//!   view, project and proposal records; the portable identity and the
//!   remaining frozen records);
//! - [`membership_shared`]: one git directory several machines see, its
//!   first unit (the stamp and tick comparisons, the re-mint read from
//!   another machine's view over carriers given, and the predicates over
//!   a checkout's question rows and log rows), and its heal half in
//!   `membership::shared_heal` (`_carriers`, `_restamped`, `_healed`,
//!   `_chosen`, `retired_into`, `_folded` over the `MembershipLog` trait)
//!   and its asking half in `membership::shared_ask` (`_ask_which`,
//!   `_retire_into`, `_asked_at`, `_asked_here`, `_unseen`, `_asked_plan`);
//! - [`membership_alias`]: the alias rule of `membership_alias.py`
//!   (ENG-207), whole: unit malias1, its constants, the memos `_DECLARED`,
//!   `_SCANNED` and `_FIRST` with `_kept`, `_keep` and `_clear`, and the
//!   helpers `_settled`, `_minted_on`, `_first_remotes`, `_committed`,
//!   `_loads`, `_declared`, `_says`, `_moved_into` and `_values` over the
//!   `AliasLog` trait, which `store::membership_binding` implements over
//!   the bound writing store; and unit malias2, `rejoin`, `_held`, `_keys`,
//!   `planned`, `_target` and `_alias_clones` with the memos `_PASSED`
//!   and `_HOLDS`;
//! - [`membership_rows`]: the membership table rows read into records and
//!   written back, the object-key and stamp codecs, `_jsonable`,
//!   `_signature`, `_unwritten` and `_Tally`;
//! - [`membership`]: the membership model over its store trait, units 1
//!   to 3 (its state and plumbing, the projects with merges followed, the
//!   members index, the witness, file-binding and checkout reads; the
//!   witness, remote, file-binding, boundary and checkout writes; the
//!   views and their liveness, continuity, the checkout of an object
//!   store, the history readings), unit 2b (the machine rows and the
//!   proposals) and unit 4a (the sighting of a known checkout,
//!   `_touch_view`, and the token re-mints: `_checkout_name`,
//!   `_give_token`, `token_written`, `_foreign`), and the read side of
//!   `membership_queries.py` in `membership::queries` (homes, the prompt
//!   recall's admission, a question as it is shown), and unit mlegacy in
//!   `membership::legacy` (the legacy questions settled, the open
//!   questions shown, a directory against a checkout's root, the record
//!   counts by project), and rung 2 of the resolution ladder in
//!   `membership::rung` (`_token_now`, `_token_read`, `_by_object`,
//!   `_rung_two` of `membership_resolve.py`), the ladder's plan and leaves
//!   in `membership::ladder` (`_liveness_plan`, `prefetch_liveness`,
//!   `_enclosing`, `_filed_tenant`, `_folder_became_repository`), first
//!   sight and the silent join in `membership::sight` (`_first_sight`,
//!   `_join`, with the unbuilt rungs as the trait `SightRungs`), rungs 5
//!   and 6 in `membership::ask` (`_content_candidates`, `_ask`, `_new`,
//!   `_display_name`), and unit membership-4 in `membership::why` (a
//!   record's home and the membership log rows that decided it: `why`,
//!   `_decides`);
//! - [`membership_folder`]: a plain folder's resolution, unit mresfolder
//!   of `membership_resolve.py` (`_resolve_folder`, `_asked_folder`,
//!   `_declared_folder`, `_declared_dirs`), an inherent block of the
//!   membership model outside `src/membership/`; unit mresprefetch:
//!   `prefetch_declared` and `_declared_todo`, the declared folders read
//!   before the transaction and kept in the liveness span;
//! - [`membership_subproject`]: the subprojects of the resolution
//!   ladder, unit mressub of `membership_resolve.py` (`_subproject_line`,
//!   `_nested_answer`, `_subproject`) with `Location.nested_files`, an
//!   inherent block of the membership model outside `src/membership/`;
//! - [`declare`]: `declare.py`'s `declaring_model`, the model a
//!   declaration opens, with its token writer (`write_token`);
//! - [`membership_declare`]: the declarations of `membership_declare.py`,
//!   unit mdecl1: the project merge with its tenant carry (`_merge`,
//!   `_merging_projects`, `Membership.merge`), `_absorb`, `_unmerge`,
//!   and (`membership_declare::moves`) the declared checkout moves,
//!   splits, part reparenting and record moves (`_rehome_checkout`,
//!   `_move_checkout`, `_join_checkout`, `_split`, `parts_in`,
//!   `_reparent_parts`, `_move_record`); and unit mdecl2
//!   (`membership_declare::unresolved`): the B6 writes where nothing
//!   could be read (`unresolved_home`, `_register_unresolved`,
//!   `_unresolved_at`, `_unresolved_of`), `session_resolution`,
//!   `_settle_unresolved` and the answers `_answer_unresolved` and
//!   `_answer_import`; and unit mdecl3 (`membership_declare::answers`):
//!   `_settle_part_questions`, the init below a checkout's root
//!   (`_declare_below_root`, `_declare_subproject`) and the join and
//!   separate answers to every question (`_answer_join`, `_answer_new`);
//!   and unit mdecl4 (`membership_declare::declare`): `declare`,
//!   `_declared`, `_join_question`, `_question_of` and `_declare`, with
//!   the view a declaration's directory is read as taken as an argument;
//! - [`membership_resolve`]: the witness tally of `membership_resolve.py`
//!   (`membership_resolve::tally`: `_tally`, `_at_the_path`, `_strength`,
//!   `_unordered`), what a sighting adds (`membership_resolve::observe`:
//!   `_observe`, with the alias rejoin as an argument) and the ladder's
//!   entry (`membership_resolve::resolve`: `resolve`, `_resolve`,
//!   `_caller`, `_resolve_repository` and the `SightRungs` binding);
//! - [`location_continuity`]: `location.continuity`, witness O where birth
//!   time cannot decide;
//! - [`toml`]: `tomllib.loads`, its values and its refusals;
//! - [`tool_handlers`]: `_handlers.py`: the refusal classes and the
//!   dependency bundle (unit handlers-2a), and the nine served tool
//!   methods over a trait of per-tool bodies with their arguments and
//!   descriptions (unit handlers-2b; the bodies are bound later);
//! - [`daemon_proof`] and [`daemon_guards`]: the daemon's HTTP app as
//!   pure decisions: the health proof and its nonce, the request target as
//!   uvicorn decodes it, the Host and Origin, bearer and body-cap checks in
//!   `_wire_app`'s order, Starlette's routing answers and the `/health` and
//!   shutdown bodies; and the client's side of the proof: `proves`,
//!   `identify` over a probe trait and the two warning lines (unit
//!   dc_proof);
//! - [`daemon_hooks`] and [`outside_input`]: the daemon's four hook
//!   routes over the request's body, a hook pool trait and a trait of the
//!   bodies they call (the payload helpers, `_failed`, each route's gates,
//!   the Stop's capture half and audit with their `except` branches), and
//!   the process's notes the tool side reads: the prompts the hooks saw
//!   and the outside tools each session called (unit d_hookroutes);
//! - [`daemon_orphan`]: the orphan store's save beside a removed or
//!   replaced store path (SQLite's backup through the daemon's
//!   connection, the stamped name, the owner-only folder) and the
//!   successor store's `created_after_orphans` hand-off (unit d_orphan);
//! - [`daemon_workers`]: the daemon's two worker pools (`_Workers`), each
//!   thread with its own store connection, their stop under one deadline
//!   with the interrupts after it, and `_wire_app`'s lifespan (unit
//!   daemon_min);
//! - [`daemon_serve`]: the daemon's listener (`bind` over a socket trait
//!   with a `TcpListener` implementation), its state file and the line it
//!   logs, the order of its stop's effects and the uvicorn settings it
//!   serves under (unit d_serve-1);
//! - [`pyhttp`]: CPython 3.13.13's `http.client` as the daemon client
//!   uses it: the request's bytes, the status line, the 100 Continue
//!   skip, the header block through `email.feedparser`'s rules, the
//!   Content-Length, chunked and close framing, `will_close` and the body
//!   reads, over a socket trait with a `TcpStream` implementation;
//! - [`events`]: the telemetry recorder's rows, its first unit (the
//!   event kinds, their row classes and the fields a state row keeps)
//!   and the id-list readers (`event_id_items`, `event_id_list`);
//! - [`event_redact`]: `events.py`'s second unit: the query redaction
//!   (`redact_query`, the five secret patterns, the detector spans passed
//!   in) and the named event fields (`named_event_fields`,
//!   `_redact_event_fields`);
//! - [`time_utils`]: `isoformat_utc_optional` and `ensure_utc`;
//! - [`event_hook`]: `events.py`'s suppression switch, a hook's deadline
//!   and busy timeout (`HookScope`), `StoreBusy`'s text and the SQLite
//!   busy test (`primary_code`, `is_busy`);
//! - [`event_recorder`]: `events.py`'s fourth unit: `Recorder`
//!   (`session_for_request`, `worktree_for_request`, `records`, `record`)
//!   over a store taken as the trait `EventSink`;
//! - [`audit`]: the silent-miss audit (the constants, `MissHit`,
//!   `MissReport`, the `turn_audited`, `search_miss`, `recall_held` and
//!   `prompt_recall` field builders, the re-audit dedup, the miss probe
//!   over a ranker trait and its retrieval shield);
//! - [`recall_settle`]: the Stop's settlement of shown pointers
//!   (`settle_shown`, `settle_unused`), `previous_audit_at` and
//!   `review_unanswered`, over traits for the store, recorder and state,
//!   and in `interrupted` `_probe_message` and `settle_interrupted`, the
//!   probe, the pool and the transcript read taken as closures;
//! - [`sessions`]: the session join read off the event log (the harness
//!   join, `hook_spans` and `runs_beside`, the worktree bridge
//!   `bridged_session`, `joined_sessions`, the disabled-scope replay),
//!   pure functions over the events, `event_joined` re-exported;
//! - [`recall_counters`]: the recall surface's counters read off the
//!   event log (`compute_surface_report`, the `surfaces` section of eval,
//!   with its conversation join, re-show bounds and grades), and the
//!   readers `is_surface_row`, `is_surface_show`, `surface_of`,
//!   `shown_ids` and `session_of`;
//! - [`recall_hook`]: the daemon's two recall hook bodies through their
//!   front gates, `recall.prompt_recall` through `_prompt_turn` and
//!   `recall.session_brief` through `_caller_resolution`, over the live
//!   tools (unit hb_recall-1);
//! - [`recall_prompt`]: the prompt recall's turn, window, settlement,
//!   probe and the `recall_held` and `prompt_recall` rows;
//! - [`control_tokens`]: the chat-template delimiters a stored text may
//!   not carry, found, counted, refused and written by their bare names;
//! - [`recall`]: the prompt recall: the table of the user's words
//!   (`WordsSeen`), the recall block's renderer, the hit choice and
//!   delivery (`recall::choose`), and the compact signal's resolution
//!   against the transcript with its take-back for a subagent
//!   (`recall::compact`);
//! - [`recall_brief`]: the session brief's selection pieces (the label
//!   gate `delivered`, the ranking by the owner's words `ranked` and
//!   `ranked_by`, why a withheld record was withheld), its text
//!   (`brief_text.py`: `lay_out`, `opening`), and the transcript reads behind the compact signal
//!   (`TranscriptReads`: the marker near a stamp, whether the session's
//!   conversation went on, a subagent's transcript and the subagent whose
//!   transcript holds a marker), and the orphan notice the brief leads
//!   with after a lost store (`orphan_notice`);
//! - [`recall_state`]: the recall surface's vocabulary, the per-session
//!   cooldown and its transitions, `SegmentView`, the cooldown rebuilt
//!   from the session's rows (`rebuild_session`), and the process-wide
//!   table of sessions (`RecallState`, `recall_state::held`) with the
//!   settlement's and the recall's state traits on it bound to a store;
//! - [`durability`]: the write gate's transient markers, its first unit
//!   (the marker's canonical form, quoted spans, the snippet and sentence
//!   helpers), its second (the marker tables, their patterns on the
//!   engine, the anchored `the new` and `find_transient_markers`), and its
//!   third, the capture rules (`CaptureRuleHit`, `find_capture_rule_hits`
//!   and their patterns on the engine);
//! - [`user_claims`]: the user-claim detector of `handlers/write_gates.py`
//!   (`_find_user_claims` with its sentence, list and claim patterns on
//!   the engine) and `UserClaimGate`'s decision, refusal and event fields;
//! - [`rules`] and [`lifetimes`]: whether a record reads as a rule, and
//!   whether it still comes up by itself given its dates, its standing
//!   answer and its last use;
//! - [`gitconfig`]: the text of a git config file as the reference reads it;
//! - [`git_read_budget`] and [`git_calls`]: the shared deadline of a
//!   call's history reads (`git_read_budget.py` whole), and `_git.py`'s
//!   call tallies, `printed_path`, `subcommand` and the nonzero-exit line;
//! - [`git_run`]: `_git.run_git` whole over a process the caller hands in,
//!   and `log_nonzero_exit`, the logged lines returned as values;
//! - [`git_process`]: the live process behind `git_run::GitProcess`
//!   (`subprocess.run` as `run_git` calls it, over `std::process`): the
//!   refusals, CPython's program search, the descriptors closed, both
//!   streams drained and `communicate`'s timeout;
//! - [`location_stamps`]: a git directory's init stamps and whether its
//!   file system keeps FILETIME's ticks (the whole module);
//! - [`location_view`]: `location.py`'s view continuity (`continuity`,
//!   `view_state` and their helpers), with `object_key`, `_at_dotgit`,
//!   the project file's parse and the history's `holds` as arguments;
//! - [`location_cache`]: the capture signature and the capture cache
//!   (`location.py`'s `signature`, `_capture_cached`, `capture`);
//! - [`location_host`]: a capture bound to the host: `RepositoryHistory`'s
//!   and `_asked_branch`'s git over `_git.run_git` (its raise passed out),
//!   the history `_history_of` hands on, and the process's capture cache
//!   (`_CACHE`, `forget`, `capture`, `capture_token`) over the ported
//!   discovery and pin records;
//! - [`location_answer`]: `location.py`'s client answer to a daemon's
//!   question and its liveness reads (`path_liveness`,
//!   `path_liveness_many`, `answer`, `Exchange`, `_history_of`), the
//!   history, the re-mint and the view read as arguments;
//! - [`location_git`]: a repository's head, ref tips, content manifest
//!   and bounded history walks, the readers of `location_git.py` that need
//!   neither discovery nor the object reader; unit locgitonce: the
//!   once-per-capture sources ask, git's answer for HEAD's branch, the
//!   `_ABOVE` cache's process static and its clearer, and discovery's
//!   `probed` binding;
//! - [`location`]: the caller's location (`location.py`), units 1a,
//!   1b and loc2steps: the capture's filesystem leaves (birth time, the
//!   object key, eviction and fetch, the HEAD stamp, the local remote
//!   key, the kept-apart rule, the working-tree record, the resolved git
//!   paths), the uncached capture (the project-file walk and its cache
//!   above a root, the tracked-file read, the token fields) and its live
//!   steps over the ported readers (with HEAD's tag peel);
//! - [`location_reads`]: the bounded reads of recorded paths as a timed
//!   runtime on worker threads (the whole module);
//! - [`location_discovery`]: the repository git finds from a directory
//!   (`GitDies`, `DiscoveryDies`, `_from_env`, `_discover`, `_at_dotgit`);
//! - [`repository_history`]: `location_git.RepositoryHistory` and its
//!   git fallback `_git`: a repository's objects through an object
//!   reader made on first use, `git cat-file` where it is incomplete, and
//!   `git merge-base --independent`;
//! - [`repository_history_readers`]: `RepositoryHistory` over the real
//!   object reader (`Objects` for `gitobjects::files::ObjectReader`) and
//!   as each fallible history trait (`HistoryReader`, `IndependentReader`,
//!   `MigrationHistory`, `AnswerHistory`), a reader's raise mapped to the
//!   reference's class and text and unwinding where the reference's does;
//! - [`githead`]: HEAD and refs read from a git directory's files, and
//!   discovery (unit githead-1: the walk git's `setup.c` makes, `stamp`;
//!   unit githead-2: `entry_above` and the change signature);
//! - [`location_probe`]: the hook client's namespace probe (the cwd's
//!   state, its view spelling, the host's name), on Windows over
//!   `fsdata::realpath`'s `ntpath.realpath` and `abspath` (unit ntreal);
//! - [`hook_stop`]: the Stop audit's front half (`run_audit` through
//!   `_is_repeat_audit`, unit hook-2a) as a sequence over
//!   [`hook_stop_side::StopSide`], the calls into modules not yet ported,
//!   with the settlement steps behind `hook_stop::StopSettle`;
//! - [`hook_settle`]: the Stop audit's settlement half (unit hook-2b):
//!   `_settle_stop_turn`, `_record_stop_rows`, `_count_stop_reviews` and
//!   `_settle_stop_interrupted`, as `hook_settle::Settlement`;
//! - [`location_witness`]: the witness exchange's history half: the
//!   question raised (`NeedWitnesses`), the readers over the client's
//!   answers, git's reading of tied witnesses and the keeping of one
//!   exchange's reads between rounds (unit location_witness-1);
//! - [`witness_questions`]: the question half of `location_witness.py`:
//!   the answered token and liveness readers, the client's re-mint answer
//!   and its refusal, and the client's reading of a view question;
//! - [`location_caller`]: a caller's resolution, its first unit (the
//!   per-process state around a resolution: the machine opened once,
//!   the per-location locks, where each session stands, the file
//!   errors' lines and the namespace test);
//! - [`location_resolve`]: a caller's resolution, unit loccaller (the
//!   capture, the model, the ladder under the location's lock, the
//!   token re-minted where asked, the session's stand kept by a hook);
//! - [`location_early`]: a caller's resolution, unit locearly (the
//!   earliest view still naming a kept-apart git directory and its pin
//!   rewrite, `_earlier_tree`; the caller of a process with no machine,
//!   `_machineless`, with its live `view_path`);
//! - [`location_hook`]: a caller's resolution, unit lochook (a hook's
//!   caller resolved from what it posted: captured here, from the
//!   client's token, or by asking it an exchange);
//! - [`gitobjects`]: git objects read from a repository's files, the
//!   whole module in four units (the byte parsers; the zlib streams and
//!   the delta chain over a file handle; the file reads, the object format
//!   and the alternates walk; the reader's object questions);
//! - [`fsdata`]: the file system as the config readers ask it, as data;
//! - [`fsutil`]: `_fsutil.py`, its first two units (`unlink_retrying` with
//!   its Windows retry, `bounded_stream_read`, `flock_excl` and its
//!   Windows branch `_flock_windows`);
//! - [`verify_anchoring`]: whether cited paths are anchored, its first
//!   two units and unit 2a (the sparse-checkout switch, git's varint, the
//!   index's skip-worktree reader, and the probe that reads them from disk
//!   with its memo; the drift report and the claim anchors; the attestation
//!   write gate; the attestation and citation read passes; the drift
//!   readers `detect_path_drift` and `holds_commit`);
//! - [`anchor_host`]: `verify_anchoring`'s module functions bound to the
//!   host's file system and repository rule (`HostReads`, the first raise
//!   kept and raised after the read), and `detect_path_drift` over them as
//!   the search's `Drift` and the verdict's closure (`HostDrift`);
//! - [`commit_anchors`]: `commit_anchors.py` whole (`relative_under`,
//!   `expected_home`, `project_commit_anchors`, and `HostPaths`, the
//!   anchors' path rules over them), the cwd, the home and the user
//!   lookup arguments;
//! - [`commit_legs`]: `commit_legs.py` whole (the unchecked whys and
//!   their recommendations, `unchecked_verdict`, `names_a_repository`,
//!   `counted_at_caller`, `_AtHome`, and `CommitLegs` over the drift
//!   passes and the anchoring as traits, bound as the verdict's legs);
//! - [`verify_status`] and [`attribution`]: a memory's verification
//!   staleness, and phrase-match attribution of memories to a reply;
//! - [`response_rows`]: `ResponseBuilder`'s search and list serializers
//!   (`hit_to_dict`, `summary_to_dict`, `tombstone_summary_to_dict`);
//! - [`response_write`]: `ResponseBuilder`'s write and review shapes
//!   (`committed`, `review`, `roster`, the similar and transient rows, the
//!   origin and actor dicts);
//! - [`handler_write`]: `memory_write`'s carried leaves (h_write-1): the
//!   capture token and admission, the policy check, the payload, the
//!   duplicate's corroboration, the capture refusal hints and the commit's
//!   arguments, over `WriteDeps`;
//! - [`handler_write_review`]: `memory_write`'s review rows and refusals
//!   to the ENG-408 design (h_write-2): the actor fields, the
//!   review_issued row, the pre-answered review id, the standing guard's
//!   read, the review fields of a write row, the secret, unsafe and
//!   refused_standing refusals and the questions-only page, over
//!   `ReviewDeps`;
//! - [`capture_batch`]: `capture.py`'s first half (capture-1a): the bar and
//!   the Stop hook's instruction, the token and the body hash, the batch
//!   vocabulary and the readers of the capture rows;
//! - [`capture_hook`]: `capture_hook.py` whole (unit hb_stop): the Stop
//!   hook's stretch since the last close, its transcript, the batch it
//!   opens or the instruction it repeats, and `close_failed`, over the
//!   capture store with a batch, the transcript files and the caller's
//!   project roots as traits;
//! - [`hook_audit`]: the front of `hook.audit_transcript` (unit hb_stop):
//!   the transcript path, its Stop turn and the reply it audits;
//! - [`rule_line`]: `rule_check.rule_lines` and the hash and the spellings
//!   of one line that `outside_input` reads;
//! - [`rule_targets`]: `_rule_targets.py` whole (unit hb_stop): the paths
//!   a tool call writes, a Bash command's redirections and `tee`
//!   arguments through a port of `shlex`, heredoc bodies cut by `pyre`,
//!   and the worktree a target is checked against;
//! - [`response_counts`]: the commit-drift stamps of a search's hits
//!   (`apply_commit_drift_unread`, `apply_commit_drift_unchecked`,
//!   `_stamp_hit_drift`, `count_hits` in `for_resume`'s order, and
//!   `attach_commit_drift_counts` over the commit legs);
//! - [`response_history`]: the location, key eligibility and whole-history reads of a drift pass;
//! - [`response_drift`]: a drift pass's row keys, lookup and publication
//!   (`_DriftKey`, the process's per-hit memo, `lookup`, `_key`,
//!   `unstored`, `store`);
//! - [`response_links`], [`response_memo`] and [`verdict_signals`]: the
//!   response layer's leaves (`candidate_link_rows`, the per-hit drift
//!   memo as a generic bounded LRU, and the verdict ladder);
//! - [`verify_basis`] and [`verify`]: the bases a commit-drift count is
//!   measured on and the count since a verify (`verify_basis.py` whole,
//!   `origin`'s two reads as a trait), and `verify.py`'s status leaves
//!   (`CommitDriftStatus`, `commit_drift_status`,
//!   `staleness_verdict_from_report` and the claim gates), and the
//!   claim-level narrowing (`_weak_tier_evaluation`, `_claim_legs`, both
//!   resolvers and `resolve_commit_drift`, git and the spelling as traits),
//!   and the claim anchors and `compute_commit_drift` with its count;
//! - [`verify_spelling`] and [`verify_layout`]: the spellings a claim's
//!   path is read under (`verify_spelling.py` whole: `git_bool`,
//!   `literal_pathspecs`, `Spelled`, `spelled`) and the literal floor
//!   over the window's listing and the local blobs (`verify_layout.py`
//!   whole: `literal_floor`, `_read_blobs`, `_single_line_assignments`
//!   with `ast.parse`'s decoding of bytes);
//! - [`hook`]: the hooks of `hook.py`, their first unit (the stdin
//!   payload reader, the pending-retrieval scan and the Stop's
//!   attribution settlement);
//! - [`response_render`]: the wire shapes of a search hit and of
//!   `memory_show` (`render_hit`, `render_show` and their helpers);
//! - [`response_reason`] and [`response_trust`]: the reason a row asks for
//!   a check and the verdict with its objection, and the trust appliers
//!   that rewrite a row's verdict from the store's trust rows;
//! - [`response_rejections`]: the recent rejections of a hit or a shown
//!   record (`attach_recent_negative_outcomes`, `recent_rejections`) over
//!   the store's use-event reads;
//! - [`response_objections`]: what a record's links object to a hit or a
//!   shown record (`attach_link_annotations`, `_admitted_ids`,
//!   `contradicting_ids`), the store and the admission as traits;
//! - [`store_bind`]: the store's reads bound to `response_objections`'
//!   `ObjectionStore` and the show's `ShowStore` over one store's
//!   connection (`links_for_many`, `load_one`, `records_linking_to`,
//!   `scopes_for`, `negative_uses`, `events_of_kinds`, `links_with_status`,
//!   `has_key`), each crate read error mapped to the reference's class;
//!   and the standing reads bound to `standing::reads::StandingStore` and
//!   `in_force::LinkReader` (`StandingReads`: `body_of`, `standing_rows`,
//!   `digest_unanswered_ids`, `returned_rows`, `standing_candidate_ids`,
//!   `get_many`, `tombstone_links`, `inbound_links`, `held_ids`) with
//!   `digest_mark` as a `MarkSource` (`StoreMarks`), the first error the
//!   reference raises carried and every later read empty;
//! - [`verdict`]: one staleness verdict per memory (`verdict.py`'s
//!   `resolve_verdicts`, `memoised_verdicts`, `memory_verdict` and
//!   `_verdict`), the commit legs a trait and the path drift read a
//!   closure;
//! - [`handlers`]: the MCP tool handlers, their first unit (the pure
//!   gates of `handlers/verify.py`), and of `handlers/search.py` the
//!   request's width and mode, the `Hydrator`, the ranking front
//!   (`handlers::search_request::front`: the session turn, the scope
//!   checks, `_prior_session_boundary` with
//!   `health_stats.find_prior_session_boundary`, `_candidate_pool`,
//!   `_rank_pool`, the hits' dicts) with `_record_search`, the
//!   top-hit expansion (`handlers::search_request::expand`),
//!   `memory_search` whole with `_attach_hit_signals` and
//!   `_attach_hit_relations` (`handlers::search_request::hits`), and
//!   `handlers/show.py` whole (`memory_show` over its store, objections,
//!   session, recorder and commit legs as arguments), and the bodies of
//!   `memory_remove`, `memory_record_use`, `memory_admin` and `episode`;
//! - [`live`]: the nine tools over a live store, a config and a checkout,
//!   safe to call from several threads;
//! - [`startup`]: how a process that serves the store starts
//!   (`cli/serve.py`'s `open_for_serve` and its run at open);
//! - [`mcp_serve`]: the MCP server over a pair of byte streams;
//! - `drift_host` (POSIX): the commit legs' drift passes over the host's
//!   readers, the process's per-hit memo and the walk bound to
//!   `origin.commits_since_anchor`, which both tools that read a commit
//!   leg open; and the count leg's git over the host
//!   (`drift_host::count_git`: the reads `verify.py` binds by import, under
//!   each hit's budget scope, sharing the walk's runner parts);
//! - [`printable`] and [`membership_lines`]: text made safe to show, and
//!   the lines shown about which project a folder belongs to;
//! - [`membership_migrate`]: the migration to the membership model, units
//!   1, 1b, 2a and 2b (the constants, the report types with `to_dict` and
//!   `lines`, the pure text helpers, the run's leaves: the record,
//!   decision, live-checkout and probe shapes and the five counting
//!   functions `_Run` reads; `_Run`'s state, its raw store reads
//!   through `RunReads`, its homes and its report) and 2b (`probe`: the
//!   run's bounded probes, its prefetch, its resolutions through the
//!   ladder and the live root, over the machine, the histories and the
//!   ladder taken as traits) and 3a (`roots`: the gone roots, the minted
//!   projects, the legacy checkouts and the prior views);
//! - [`entry`] and [`cli`]: the process entry's hook-word routing, and
//!   the CLI's shared leaves (`cli::common`: the refusals, the
//!   key-unreadable line, the migration line, the ISO cutoff parser; and
//!   `cli::common::context`: the owner's open, `cli_context` and
//!   `cli_recorder`, with the opener and the run at open as arguments) and
//!   the CLI root (`cli::root`: the root parser and `main`'s dispatch over
//!   command modules taken as trait objects), `bettermemory eval`'s
//!   parser, flag checks and window plan (`cli::eval`, unit cli_eval-1a),
//!   and `bettermemory log verify` on POSIX (`cli::log_cmd`,
//!   `cli::log_verify`, with its test seam `verify_with` and stated
//!   difference D1, ENG-320: a write between the private copy and the head
//!   read ends with the kept-changing line);
//! - [`origin_remote`]: a remote URL read into the triple `origin`
//!   compares, with `urllib.parse.urlparse` as CPython 3.13.13 has it;
//! - [`credentials`]: the write gate's credential detectors, whole: the
//!   vendor-prefixed shapes, the value gate, the generic keyword rule and
//!   the URI password on the engine, and the spans, snippets and markers;
//! - [`builder`]: the server builder's two pure schema scrubs
//!   (`_strip_titles`, `_fold_nullable`) and the served surface
//!   (`builder::surface`: the instructions, the nine tools and their
//!   schemas, the `initialize` result and its version negotiation);
//! - [`jiter`]: pydantic-core 2.50.1's `from_json` (jiter 0.16.0's
//!   `PythonParse` with its defaults), which the MCP SDK reads a
//!   streamable HTTP request body with: its values, its messages and
//!   their positions, its 200 levels and its 4,300-byte integers;
//! - [`mcp_call`]: the MCP server's request kernel for the handshake era
//!   (method routing, the initialize gate and its commit, the JSON-RPC
//!   errors) and the tool call (lookup, the arguments, the forwarders, the
//!   content blocks and `structuredContent` with pydantic-core's JSON, the
//!   error result and its defang);
//! - [`mcp_http`]: the daemon's `/mcp` route as the SDK's stateless
//!   streamable HTTP app answers it (the body cap, the era header, the
//!   Content-Type, Host and Origin checks, the method and Accept checks,
//!   the parse and message refusals, 202, and the kernel's response as
//!   `model_dump_json` writes it);
//! - [`mcp_message`]: how the SDK reads one incoming JSON-RPC message
//!   (`jsonrpc_message_adapter.validate_python`: pydantic-core's smart
//!   union over the four envelopes, `ErrorData`'s lax `int`, the
//!   `ValidationError` text);
//! - [`mcp_stdio`]: the SDK's stdio transport on the wire (stdin's bytes
//!   cut into lines as `TextIOWrapper` reads them, UTF-8 replaced and
//!   universal newlines; each line read as `validate_json` reads it, or
//!   dropped; each outgoing dump framed with `os.linesep`);
//! - [`mcp_args`]: the nine tools' argument models: the SDK's
//!   `pre_parse_json` and pydantic's lax validation of a tool call's
//!   arguments, with the `ValidationError` texts (unit mcp_args).
//! - [`mcp_params`]: the params models of the handshake surface: whether
//!   mcp 2.3.0 accepts a request's or a notification's params, the 2025
//!   surface model and the handler's own model together, under pydantic's
//!   lax validation (`SdkParams`, the kernel's `Params`);
//! - [`origin_gitfiles`]: the repository files `origin` reads in-process,
//!   its first three units (the pure decoders; the leaves that read the
//!   machine: a file's prefix, a path relative to the root, the root as
//!   the kernel spells it; and what git dies on in a config, what a config
//!   text says, and the directories a check holds), unit 4 (the config
//!   memo and the root read from the files), unit 6 (the attribute
//!   file signatures and the index's `.gitmodules` entry) and unit 7
//!   (the origin cache's signature, the files beside the history, the
//!   located head and the check at the end of a search), so the whole
//!   module;
//! - [`checkout_token`]: the checkout token, whole: the text, the reads
//!   over the file-system trait, the write, and the re-mint with its
//!   claim;
//! - [`claims`]: what a memory claims, its first two units (the claim
//!   record, the path spellings and the patterns a patch is read by; the
//!   claim parser and the literal readers over [`pysyntax`]);
//! - [`claim_drift`]: the drift index of `claims.py` (`_Headers`,
//!   `build_binding_index`, `claim_level_drift`), pure over a patch
//!   stream, with the literal helpers as a trait;
//! - [`symbols`]: `symbols.py`'s checker, its first unit: the bounds, the
//!   citation records and `check_symbol_citations` over parsed citations,
//!   with a module's names a trait;
//! - [`pysyntax`]: Python source as CPython 3.13.13 reads it, its first
//!   ten units: the eval-mode tokenizer `ast.literal_eval` meets, with
//!   string and number literals read, the literal reader with
//!   `claims._canonical_repr`, the module-mode tokenizer `ast.parse`
//!   meets (logical lines, INDENT and DEDENT) with its f-string modes
//!   (names past ASCII and `\N{...}` read), the expression grammar
//!   over it (acceptance, the parser's stack and `ast2obj`'s depth, the
//!   node arena), the simple statements (targets in Store and Del
//!   context, imports), blocks with `if`, `while`, `for` and `with`,
//!   `def`, `async def`, `class`, decorators and `try` with its handlers,
//!   `match` with its patterns, and type parameter lists and the `type`
//!   statement;
//! - [`gitfile_rule`]: the rule a `.git` entry is followed by, whole on
//!   POSIX: from a `gitdir:` file's bytes to the judge of an entry and the
//!   walk git's discovery makes, a `commondir` read as git reads it where
//!   git names a directory (ENG-342);
//! - [`gitdir_pin`]: the write side of the pin records (`gitdir_pin.py`):
//!   their folder, file name and bytes, the exclusive first record, `put`,
//!   `writable`, and the live store `follow` and `record_working_tree` take
//!   (a record opened without waiting, ENG-337);
//! - [`handler_checks`]: the write-payload validators of
//!   `handlers/_shared.py`, its first unit;
//! - [`handler_claims`]: the declared-claims check of
//!   `handlers/_shared.py` (305-430, its second unit:
//!   `_validate_declared_claims`);
//! - [`request_caller`]: the caller a request reads claims for and whether
//!   a record has a home (`handlers/_shared.py` 433-474, its third unit:
//!   `request_cwd`, `has_home`, `caller_anchoring`);
//! - [`standing_guard`]: the guard on a change to a standing memory
//!   (`handlers/_guard.py` whole).

#![forbid(unsafe_code)]

pub mod admission;
pub mod admission_handle;
pub mod anchor;
pub mod anchor_host;
pub mod argparse;
pub mod attestation_paths;
pub mod attribution;
pub mod audit;
pub mod brief_hook;
pub mod brief_select;
pub mod builder;
pub mod caches;
pub mod capture;
pub mod capture_batch;
pub mod capture_hook;
pub mod checkout_token;
pub mod claim_drift;
pub mod claims;
pub mod cli;
pub mod commit_anchors;
pub mod commit_legs;
pub mod config;
pub mod conflicts;
pub mod control_tokens;
pub mod credentials;
pub mod daemon_client;
pub mod daemon_guards;
pub mod daemon_hooks;
pub mod daemon_lock;
pub mod daemon_loop;
pub mod daemon_orphan;
pub mod daemon_proof;
pub mod daemon_serve;
pub mod daemon_spawn;
pub mod daemon_state;
pub mod daemon_wait;
pub mod daemon_watch;
pub mod daemon_workers;
pub mod datetime;
pub mod declare;
pub mod difflib;
pub mod digest_reads;
pub mod doctor_model;
pub mod doctor_store;
#[cfg(unix)]
pub mod drift_host;
pub mod durability;
pub mod entry;
pub mod erasure;
pub mod eval;
pub mod eval_model;
pub mod eval_rates;
pub mod eval_render;
pub mod event_hook;
pub mod event_recorder;
pub mod event_redact;
pub mod events;
pub mod float_repr;
pub mod fsdata;
pub mod fsutil;
pub mod git_calls;
pub mod git_process;
pub mod git_read_budget;
pub mod git_run;
pub mod gitconfig;
pub mod gitdir_pin;
pub mod gitfile_rule;
pub mod githead;
pub mod gitobjects;
pub mod gitsystem;
pub mod handler_checks;
pub mod handler_claims;
pub mod handler_conflicts;
pub mod handler_host;
pub mod handler_log;
pub mod handler_update;
pub mod handler_update_edit;
pub mod handler_write;
pub mod handler_write_review;
pub mod handlers;
pub mod health;
pub mod health_model;
pub mod health_recommend;
pub mod health_render;
pub mod health_roots;
pub mod health_stats;
pub mod health_summary;
pub mod history;
pub mod history_record;
pub mod history_render;
pub mod history_rows;
pub mod hook;
pub mod hook_audit;
pub mod hook_host;
pub mod hook_settle;
pub mod hook_stop;
pub mod hook_stop_side;
pub mod identity;
pub mod in_force;
pub mod index_check;
pub mod install_hints;
pub mod jiter;
pub mod json;
pub mod lexicon;
pub mod lifetimes;
pub mod live;
pub mod location;
pub mod location_answer;
pub mod location_cache;
pub mod location_caller;
pub mod location_continuity;
pub mod location_discovery;
pub mod location_early;
pub mod location_git;
pub mod location_hook;
pub mod location_host;
pub mod location_probe;
pub mod location_reads;
pub mod location_resolve;
pub mod location_stamps;
pub mod location_view;
pub mod location_witness;
pub mod log;
pub mod machine;
pub mod mcp_args;
pub mod mcp_call;
pub mod mcp_http;
pub mod mcp_message;
pub mod mcp_params;
pub mod mcp_serve;
pub mod mcp_stdio;
pub mod membership;
pub mod membership_alias;
pub mod membership_declare;
pub mod membership_folder;
pub mod membership_lines;
pub mod membership_migrate;
pub mod membership_records;
pub mod membership_resolve;
pub mod membership_rows;
pub mod membership_shared;
pub mod membership_subproject;
pub mod mirror_format;
pub mod models_text;
pub mod native_text;
pub mod origin_cache;
pub mod origin_capture;
pub mod origin_dates;
pub mod origin_git;
pub mod origin_gitfiles;
pub mod origin_history;
pub mod origin_match;
pub mod origin_model;
pub mod origin_patch;
pub mod origin_pathspecs;
pub mod origin_reach;
pub mod origin_remote;
pub mod outside_input;
pub mod outside_label;
pub mod owner_probe;
pub mod owner_prompt;
pub mod path_drift_steps;
pub mod policy;
pub mod printable;
pub mod project_file;
pub mod project_walk;
pub mod pyhttp;
pub mod pyre;
pub mod pysyntax;
pub mod pyvalue;
pub mod recall;
pub mod recall_brief;
pub mod recall_counters;
pub mod recall_hook;
pub mod recall_prompt;
pub mod recall_settle;
pub mod recall_state;
pub mod records;
pub mod repository_history;
pub mod repository_history_readers;
pub mod request_caller;
pub mod response_counts;
pub mod response_drift;
pub mod response_history;
pub mod response_links;
pub mod response_memo;
pub mod response_objections;
pub mod response_reason;
pub mod response_rejections;
pub mod response_render;
pub mod response_rows;
pub mod response_trust;
pub mod response_write;
pub mod review;
pub mod review_chain;
pub mod review_counters;
pub mod rule_check;
pub mod rule_check_hook;
pub mod rule_line;
pub mod rule_targets;
pub mod rules;
pub mod scope_match;
pub mod search;
pub mod search_dedup;
pub mod session;
pub mod sessions;
pub mod standing;
pub mod standing_guard;
#[cfg(unix)]
pub mod startup;
pub mod stop_live;
pub mod store;
pub mod store_bind;
pub mod store_refusal;
pub mod supersession;
pub mod symbols;
pub mod sync;
pub mod time_utils;
pub mod toml;
pub mod tool_handlers;
pub mod transcript;
pub mod unicode;
pub mod use_reads;
pub mod use_tokens;
pub mod user_claims;
pub mod verdict;
pub mod verdict_signals;
pub mod verify;
pub mod verify_anchoring;
pub mod verify_basis;
pub mod verify_candidates;
pub mod verify_layout;
pub mod verify_spelling;
pub mod verify_status;
pub mod witness_questions;
pub mod write_gates;
