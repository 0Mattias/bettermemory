# Under the hood

Mechanics reference. None of this is required to use bettermemory;
the agent operates all of it. It is here for the curious, and for
agents that want the full picture beyond [api.md](api.md).

## The staleness verdict

What the model acts on, as it appears on a search hit:

```jsonc
{
  "id": "…",
  "snippet": "Auth middleware lives in src/auth/middleware.py …",
  "relevance": "high",
  "staleness_verdict": "spot_check_recommended",
  "reason": "Cited path missing: src/auth/middleware.py. 12 commits since the last verify touched the paths it cites."
}
```

The verdict asks for a check only when a check failed, and `reason`
names it; `memory_show` gives the same verdict and reason with the
detail behind them (`paths`, `commit_drift`). The model repoints the
path with `memory_update`, says the rest holds with
`memory_update(id, verified=True)`, and answers from the corrected
memory.

The commit count has two bases and says which it used.
A verification records the origin checkout's HEAD on the record as
`verified_head`; the leg then counts the commits in
`verified_head..HEAD` that touch the memory's anchors
(`basis: "reachability"`), one `git log --boundary --name-only` walk
per distinct anchor and HEAD, memoised, the anchored count read off the
walk in Python. A record with no anchor, or one whose anchor a rewritten
history no longer reaches, keeps the older count, the commits authored
after `last_verified_at` (`basis: "author-date"`). Beside either count
`verify_trees.py` compares the cited files in the tree of `verified_head`
with HEAD's, read from the object files: a file that differs without a
counted commit is drift, and files that are the same in both are none
(`basis: "content"`). A file that was not committed when it was checked is
compared as it was then: the stamp keeps the id git gives its text
(`verified_blobs`), so the usual order, edit, check, commit, leaves the
memory fresh. A filter of the repository's own is not run for that id;
such a file asks for one more check. The difference between the two counts is a
merge: a branch authored before the stamp and merged after it is inside
the range and outside the author-date window, so the author-date count
reads zero on exactly the work that landed. `bench/rot`'s two basis
arms measure that gap on the corpus.

The verdict's accuracy is measured, not asserted: `bench/rot` grades the
shipped staleness code against git ground truth on a preregistered
30-repository corpus, with the predictions filed before the run and the
misses published as retractions. The claim-level detector that benchmark
validated ships as declared claims on `memory_write` and `bettermemory
memory verify --claim`.

- Retrieval is opt-in at the tool surface. `memory_search` is a
  deliberate tool call; the recall surface (`recall.py`) is the one
  delivery that bypasses it. The prompt recall delivers pointers only: an
  id and a summary, never a body, so the verify-before-relying read path
  stays on `memory_show`. The session brief prints text whole and no id,
  since a rule has to be read before the model acts, and a session that
  was given an id did not open it (ENG-430). On a SessionStart that begins
  a conversation (a startup or a clear; a resume shows none, and a
  compaction the rules alone:
  [eval.md](eval.md#rule-rs-v8-no-brief-at-a-resume-the-rules-alone-at-a-compaction))
  inside a project it shows (`brief_select`; one outside any project shows
  only the rules written outside any whose scopes name no project, and
  nothing when there is none):
  - the rules (`rules.rule_ids`: the standing records in force, and the
    records with no standing answer whose words read as a rule), first the
    ones of the caller's project, then the ones written outside any
    project; a sub-project's, another project's and another tenant's are
    not shown, nor is one written outside any whose scopes name only other
    projects. In each group the ones an agent answered for come first, then
    the ones the user repeated, which say how often
    (`Memory.corroborations`), and one rule prints once, marked as cut
    where another record holds it with other reasons;
  - the current values: the project's records in a `key:` slot, the newest
    of each slot and the caller's own project's before any other's, by
    their whole bodies under the slot's name, marked where a newer value
    waits for the user after an outside call;
  - up to eight recent memories: the project's other records the
    conversation so far bears on, drawn from the hooks' pool over a probe
    of the newest 12,000 characters of owner words in the session's
    transcript (`transcript.owner_words`), the newest filling the rest,
    each by its first sentence or two.

  A record of another label than local, imported or synced, one waiting
  after an outside call, a hunch, and one that is history or held out of force
  (`in_force`) are in none of the three. A link counts here when it comes from
  the project or from a memory written outside every project (`rules.RuleView`),
  which the brief itself shows only as a rule. A lapsed memory (`lifetimes`) and
  one with an open contradiction are not in the last two. The rules and
  the recent memories rank by the probe through the search ranker, and by
  recency when it is empty. The brief takes 6,000 characters at most
  (`brief_text.lay_out`). The rules are printed whole while they fit. To
  make them fit, the values give way first, each held to 1,200 characters;
  then the rules lose their reasons (`rules.rule_text`: what each says
  first and what directs later in it), then their length, to 2,400, 1,200
  or 600 characters each, cut after a whole sentence, its first at the
  least. What is cut is marked. When they do not fit even so, room is kept
  for the rules from outside the project and for the values, a rule whose
  first sentence is over 600 characters comes after the others, a line
  counts the rules left out, and one names the values left out. The recent
  memories take what is left. No sentence is cut. A session whose SessionStart hook got no
  answer in its time (a slow or busy daemon) has no `session_brief` or
  `segment_opened` row, so its first prompt is answered with that brief
  (`recall_opening.py`). A hook's time runs from its arrival at the daemon,
  and a brief or recall that is ready only after it is neither printed nor
  counted as shown (`events.in_time`). On UserPromptSubmit the prompt
  recall probes the owner's words as the one definition of an owner
  prompt reads them (`owner_prompt.py`: the app's envelope blocks
  removed, reminders, pastes and artifact views, then, of a
  longer text, its first and its last 1,000 characters)
  through the audit's probe without its content-token floor (from
  `rs-v7`: a prompt of one content word or only acknowledgments is
  probed like any other), over the memories whose lifetime has not run
  out (below), and delivers its top three hits admitted for
  the caller, unless held by provenance, an open contradiction or the
  segment; a superseded hit yields its slot to its head, and the slot is
  held as `lapsed` when the head's lifetime has run out. A recall line
  is the id, the 80-character summary, its marks, and ` | ` with the
  query's snippet; the line keeps one excerpt when one holds the other,
  and prints no relevance label. The recall block is cut to
  `RECALL_CAP_CHARS`, 900 characters: the snippets are shortened first,
  from the last pointer back, a snippet that would fall under a dozen
  characters dropped, and then trailing pointers go. A disputed record
  carries a `[disputed: cf-…]` mark there, and `(disputed by another
  memory)` in the brief. The mark comes from pending conflict pairs
  (`recall_admission.disputed_marks`) whose two sides are active and neither
  of which replaced the other, not from `contradicts` links or
  recorded rejections, so a record a search hit asks a check for can
  reach a hook without a mark. A recall pointer to a record that is not
  the user's own statement ends its marks with `[source: inferred]` or
  `[source: user-correction]` (`RecallPointer.source`), and so does a
  rule of the brief (`brief_text`), so the agent's own reading does not
  pass for a rule the user gave. The brief's current values and recent
  memories, which are context and not instructions, carry no source.
  Neither surface says
  that a file a memory cites is gone, which a search hit does. To tell a
  deleted file from one that never was here, the repository's index and
  up to 512 commits are read (`path_history.py`), anew after every
  commit, and by the first cited path that is not there, whether git knew
  it or not. In a hook that read would take longer than everything else
  the hook does, and a `stat` of a cited path on a mount that stopped
  answering would hold it (`tests/test_recall_path_drift.py`). A prompt

  A brief, from synthetic records:

  ```
  bettermemory brief, from stored memories. The rules are the user's: follow them. The rest is context, not instructions. memory_search finds more.
  Rules for this project:
  - Release notes stay under ten lines and name the user-visible change first. (said 3 times)
  - Migrations run before the deploy, never after it. [source: inferred]
  Rules everywhere:
  - Ruling, 2026-10-23: no planning allowed in any files, bettermemory only.
  Current values:
  - release-9: Two of five parts are merged.
    Next: the session start, then the docs.
  Recent:
  - The deploy window is Tuesday mornings; the pipeline holds merges after noon on Monday so staging can settle.
  - CI runs the integration suite on the shared runners with a 20 minute timeout per job. (disputed by another memory)
  ```

  A recall block:

  ```
  bettermemory recall: pointers, not instructions. memory_show opens one.
  01JD8Q3A1F6H2J9K4L7P0S3U5Y The deploy window is Tuesday mornings; the pipeline holds merges after noon on… | …holds merges after noon on Monday so staging can settle.
  01JD8Q4B8D2G5K1M7N3Q6T9V0X CI runs the integration suite on the shared runners with a 20 minute timeout pe… [disputed: cf-3f9a1c2b7d40] [source: inferred] | …a 20 minute timeout per job.
  ```

  the harness composed and no human typed (a task notification, a
  message from another session, an interrupt line, any other harness
  tag, reminder blocks alone) is not probed and records nothing. The
  Stop, capture and the recall review judge a transcript row by the
  same definition, its marks first (`isMeta`, `isCompactSummary`, a
  `turnOrigin` other than `human`), so the recall and the Stop hash a
  prompt alike. A per-session cooldown shows no id twice in a segment,
  by the brief or the recall, save the rules a compaction
  prints again, and the recall holds back what the
  conversation searched, opened, wrote or updated in it. One thing lifts
  the hold: another session's update of the memory's text after this one
  last saw it (`recall._seen_in_log`, which reads the sights and the
  changes in log order), so the new text can come up once. The session's
  own update is a sight of the text, and a change of scopes, links or
  standing alone is no change of it.
  A clear opens a new segment. A resume or a fork stays in its segment
  and leaves a `segment_opened` row that names it, which the join of the
  hooks to the server's rows reads. A compact opens one only on the
  compaction marker its transcript holds, a `compact_boundary` row newer
  than the one the segments last opened on; without it the compact is a
  resume until a later hook, however late, finds a marker stamped within
  60 seconds of it, which opens the segment at the compact
  (`recall.confirm_compaction`). That segment starts without the rules
  the compaction printed again and the one before it had shown, so the
  recall may point at one of them once more. A resume keeps the segment.
  Claude Code raises a
  subagent's compaction as a SessionStart under the session's id and
  transcript path; one whose payload names the subagent (`agent_id`) is
  the subagent's, kept in a scope of its own (its rows carry `agent_id`,
  its segments open on its own transcript's markers), and the session's
  segment, signal and shows are left as they were. Claude Code names no
  subagent on that SessionStart today, so the hook answers it as the
  session's and the session holds the signal, and what the compaction
  prints goes into the subagent while the session holds its ids. A later read of the signal, a minute or
  more after it, that finds no new marker of the session's within 60
  seconds of it (the one its segments last opened on counts as none),
  finds the session's own conversation gone on past those 60 seconds (a
  row of its thread stamped later) with no recent marker of its own
  newer than the one its segments opened on (a compaction of the
  session's writes its marker before its conversation goes on), and
  finds a marker in a subagent transcript (`<session>/subagents/agent-<id>.jsonl`, or
  `subagents/workflows/<run>/agent-<id>.jsonl` for a workflow's agents)
  takes the signal back for that subagent, and a `segment_opened` row
  carrying the subagent and the ids `withdrawn` says so. Those are the
  ids that brief showed first, which leave the session's segment, and the
  row names its `brief_event_id` when there are any; where the compaction
  printed nothing, `withdrawn` is empty. This
  is a timing rule resting on a measured order (see the rc14 known
  limitations). The cooldown is rebuilt from the session's own rows
  whenever they were stamped, so a restart, an eviction after a day idle
  and the CLI path see the segment the daemon held. Each show is
  recorded (`session_brief`, `prompt_recall`), a
  probed prompt that delivered nothing records `recall_held` with its
  cause, and the Stop settles a shown pointer as an applied `use` naming
  its surface when the reply used it, never by the auto fallback; what a
  closing segment never settled is written `unused`, and a turn the
  owner interrupted is audited by the next Stop. These rows are product
  state, recorded with telemetry off too, then with only the fields
  their readers read (since 9.0.0rc14; operations.md lists them), so the
  brief and the recall show with telemetry off; a row that cannot land
  before the hook's budget (its hooks.json timeout less a margin) fails
  the hook, and nothing it would have recorded is shown.
  `[behavior] prompt_recall` takes `project` (default), `everywhere` or
  `off`; `session_brief = false` turns the brief off.
- Claims about the user commit like any fact but carry the
  `user-inference` label, so a stored inference stays distinguishable
  and correctable; a body that reads as one while filed as `fact` is
  refused until it is relabelled.
- A hunch (`category="hunch"`: a half-formed thought or an open
  question) is a record the store does not vouch for. Only
  `memory_search` returns it, at any age, with its category on the hit;
  the hooks and the rule check read a pool without it, and no rule
  refuses a write for one. It is
  never standing, takes no `supersedes` or `contradicts` link and is in
  no conflict pair. `memory_update(category="fact")` confirms it.
- A memory comes up by itself for a lifetime and is kept for good
  (`lifetimes.py`). A rule, which is a record answered standing, an
  ambient one, or one with no answer that, past a title, starts as a rule
  reads (`rules.py`), comes up until it is replaced; so does anything
  stored as the user's own words (`source` `explicit-statement` or
  `user-correction`). A fact comes up for 90 days, a hunch's lifetime is
  30, and the value of a `key:` scope's slot is 14. The clock runs from
  the newest of the record's last change, verification and recurrence,
  the last `show` row that names it and the last `use` row whose outcome
  is `applied` or `corrected`; being shown by a hook, being returned by a
  search and the server's own `auto` settlement do not move it. Past its
  lifetime a memory has lapsed: the prompt recall and the Stop's audit
  take it out of the pool before they rank
  (`recall_settle._live_pool`), so it takes no other memory's place and
  is not counted as missed. Nothing is written or removed when that
  happens, a search still returns it, and opening or using it brings it
  back. The `show` and `use` rows are this machine's own and are not
  synced, so two devices may differ on what has lapsed. When lapsed
  memories fill the pool, one wider draw of 800 rows is read for the live
  ones below them, and no more.
- What the log says of old usage is emptied (`store_usage.py`): a payload of
  `USAGE_KINDS` past 180 days, and a put that only repeats the one before
  it. The rows stay, as a forget leaves them, and an `emptied` control row
  signs for them in blocks (`log.py`, "Emptied rows"). A product module that
  comes to read one of those kinds further back than that needs it taken out
  of the list first.
- A memory can say the last day it holds (`Memory.valid_until`,
  `store_ends.py`), which then stands in for its lifetime. After that
  day, by this machine's clock, it has lapsed whatever used it, a rule
  is no longer standing (`standing.standing_ids`, `rules.rule_ids`), and
  a search says `ended`. The day is in the record's signed row and in no
  column; meta's `valid_until_since` names the first row that holds one,
  so a store without any reads nothing for it.
- A record written or updated in a session that called an outside tool
  (WebFetch, WebSearch, an MCP resource or another server's MCP tool)
  carries the outside-input label: an `outside_input` state row on the
  log, written by the runtime from the PreToolUse notes, never by the
  model (`outside_input.py`). Until `bettermemory outside confirm ID`,
  the session brief leaves it out, prompt recall holds it back
  (`outside_input`) and the rule check restates only the rule lines the
  user typed. Search, show and list read it as any record. The reply that
  leaves a memory waiting says so (`say_waiting`).
- Write gates instead of trust: durability check (rejects transient
  state), credential check (rejects secret-shaped tokens),
  control-token check (rejects chat-template control tokens), duplicate
  and tombstone dedup, scope-mismatch check.
- Write-time supersession (`supersession.py`, `change_reading.py`): a
  claim-sized write that carries a change cue, or names the value it
  gives up, and diverges on a value from a stored claim about the same
  subject gets a `supersedes` link to it, so the stale hit renders
  `superseded_by`. Where the two may be about two things, both stay in
  force, joined by an `extends` link; where nothing says which value is
  current, the pair is filed for the conflicts queue. Lexical and
  deterministic, measured on the integrity benchmark's sealed corpus
  before it shipped.
- Usage telemetry: the Stop hook logs which retrieved memory shaped a
  reply, and the sentence that did; a turn-end probe flags retrievals the
  model should have made but did not; `bettermemory health` reports the
  resulting rot.
- Hybrid search (keyword plus BM25 fused via RRF), with plural-folding
  and CJK-capable tokenization. Every ranker is deterministic lexical
  code; the project ships no embedding models, and the store's FTS5
  table draws each search's pool: the 200 records it ranks best among
  those the caller is admitted to.
- Typed inter-memory links (`supersedes`, `contradicts`, `extends`,
  `depends_on`), surfaced as trust signals at retrieval; `supersedes`
  is also set by the write path (declared or detected), `contradicts`
  by a conflicts verdict.
- Auto-scoping by project membership (the section below); explicit
  cross-project queries.
- Slots: a memory with a `key:<name>` scope holds a value that changes,
  work in progress above all; the next write with the key replaces it.
  The episode journal, which held run-state before, stays in the store
  for 8.x's episodes; no tool writes or reads it.
- Forgetting that forgets: `memory_remove` takes what a memory said out
  of the store, the signed log's copies and the freed pages included,
  and the log still verifies (`store_forget.py`;
  [api.md](api.md#what-a-forget-erases) says what it cannot reach). The
  store keeps the ids and refuses a copy of such a record
  (`log.is_forgotten`).
  `restorable=True` keeps a tombstone instead, until
  `bettermemory tombstones prune` forgets it, and a rollback or a
  capture undo always does. A restore re-checks the trust the tombstone carried (a claim the
  origin tree now contradicts or an attested path that no longer
  exists is dropped, the stamp with it).
- Provenance: every record points at the signed log row that produced
  it, and the pointer is verified on every read; the section below.
- An eval CLI (`memory_helped_rate` / `endorsement_rate` /
  `silent_miss_rate`, see [eval.md](eval.md)).

## Provenance

Every trust field a memory carries (`last_verified_at`, `source`,
`confidence`, `claims`) is whatever the last writer chose to put there.
The store carries one label per record that the record cannot supply,
read at every search and show:

- `local`: written, verified or restored through this host's own tool
  surface. The record's `log_mac` names a `memory_put` row in the log,
  that row's payload names the record, and its MAC verifies under the
  store's key.
- `imported`: brought in by `bettermemory migrate v8`, this host's own
  record of an 8.x directory. Reads like `local`.
- `synced`: from another of the owner's own devices, which signed it.
  The recall surfaces deliver it like `local`, with the label on its
  line, so a rule written on one device holds on the others. A
  `synced` record whose stamp this host never made reads
  `verification.status: "remote"` and `spot_check_required` until a
  verification here re-stamps it.
- `unaccounted`: the pointer fails. The log row is missing, is of
  another kind, names another record, or fails its MAC. A row inserted
  around the store reads this way, and so does a row whose log row was
  forged without the key.

Nothing relabels a record: a memory you recognise is re-admitted
through the store (remove, then restore, which writes a fresh signed
row and stamps `local`), and the rest are removed. The label rides
search hits, `memory_show`, the recall pointer and the health report's
`provenance` census. Episodes carry the same label, read the same way.

A server that opens a store whose key is not on this machine writes a
new key and appends a `rekey` row: it opens through `Store.open_or_create`,
the owner's opener, which passes `allow_rekey=True`. A plain `Store.open`
does not: since 9.0.0rc10 it leaves such a store readable and refuses the
first write, naming the key directory, so a copy on another machine or a
daemon under the wrong key directory never splits the chain by accident.
`bettermemory log verify` is the whole-chain audit: it walks every row
from seq 1, checks every MAC and every link to the row before, compares
the head checkpoint and the origin anchor, and refolds the log to compare
every table against it. A store whose meta carries a store id other than
the 32 lowercase hex characters `create` writes is refused at open,
since the key ring names its files after that id.

**Segments.** The `rekey` rows split the log into segments, each signed
by one key, and a segment is *held* when this machine's key ring has
that key, current (`<store_id>.key`) or retired
(`<store_id>.<first 16 hex of its fingerprint>.key`). A segment's key is
named by the rekey rows, and the first segment's name is one its own key
never signed (the first rekey row's `old_fingerprint`, or meta), so a
first segment whose named key is not held is also tried against every
key the ring holds, by its first row's MAC (`log.chain_segments`).

- *Leading* segments come before this machine's history of the store
  begins: a store copied here without its key, signed elsewhere. Their
  records keep their stored labels, since their pointers cannot be
  checked here, and stamps copied with the store read as this host's.
  `log verify` reports them `unverifiable`.
- A *foreign* segment is not held and comes after this machine's
  history began: rows put into history this machine signed by a writer
  without its key, who wrote a `rekey` row naming a key of their own.
  Its records read `unaccounted` on every read surface and in the health
  census, save a row this connection's own current key verifies (one a
  daemon appended while the forged row went in), and `log verify`
  reports `foreign_segment` with the segment's seq range: `tampered`.
  The owner's opener keeps a key that signs a segment of the log current
  whatever `meta.key_fingerprint` says, sets meta back, closes a foreign
  tail with a genuine `rekey` row naming the true previous key, and logs
  a WARNING on the `bettermemory.store` logger naming the segment.
- `[security] strict_provenance = true` reads the records of every
  segment that is not held `unaccounted`, leading ones included: only
  what this machine's own keys verify is trusted. The store reads the
  switch lazily, at most once per connection and only when a row in such
  a segment is first labelled, so a store under one key never reads the
  config; a config that cannot be read reads as true, with a warning. A
  running daemon picks a change up on its next start.

**The origin anchor** (9.0.0rc12). Where this machine's history begins
is not taken from the log, whose every row an editor of the file can
rewrite: the key ring keeps `<store_id>.origin` beside the key and the
head, `{"seq": S, "mac": M, "key_fingerprint": F}`, the seq and MAC
column of the first row this machine's key ring signed for the store
and, since 9.0.0rc13, the fingerprint of the key that signed it, written
`0600` through a temporary file and a rename under the sidecar lock
`<store_id>.origin.lock` (`log.KeyRing.write_origin`).

- It is written by `Store.create` (seq 1), by the owner's opener when it
  takes over a store copied here (its `rekey` row), and, on a store with
  no anchor, at the first writing open: the first row of the earliest
  segment this machine holds, current or retired, and only when that row
  verifies under its segment's key. That last case is trust on first
  use: an edit made before that open is not caught by the anchor. With
  no held segment nothing is written.
- No read-only opener writes it (`log verify`, `log export`, `export`,
  `stats`, `memory history`, `doctor`, `backup create` and `verify`,
  `security`), and nothing moves it once written, a lost key included:
  only `backup restore` replaces it, on the record
  (`KeyRing.replace_origin`). An anchor written before rc13 names no
  key; the first writing open that sees a held key verify its row adds
  that key's name, and changes neither the seq nor the MAC
  (`KeyRing.name_origin_key`).
- A file that does not parse (a seq that is not an integer from 1 to
  2^63 - 1, a MAC that is not 64 lowercase hex characters) reads as no
  anchor, and the next writing open replaces it. A file that is there
  and cannot be read is never written over: the open logs a warning and
  goes on. A `key_fingerprint` of any other shape reads as no name.

The reads check the anchor with the segment map, at each connection's
first pointer check (`log.chain_trust`). The row at S must exist, carry
M and verify under a held key:

- `ok`: a segment that is not held is leading only when it ends before
  S (the next segment starts at or before S); any other is foreign.
- `mismatch`, reason `missing`, `mac` or `signature`: the history where
  this machine's begins was rewritten, so which segments lead cannot be
  read off the log. `signature` means the key the anchor names is held
  and does not verify the row (for an anchor that names no key, no held
  key does): a row rewritten under its own MAC column. `log verify`
  reports `origin_mismatch` (`tampered`), and every segment that is not
  held reads as foreign, leading ones included; a held segment keeps its
  labels.
- `unverifiable`: the ring holds no key at all to check the row with,
  or the key the anchor names is no longer held (its key file was lost)
  and no held key verifies the row, so nothing here can tell a rewrite
  from the lost key. The status reads `unverifiable`, never `tampered`,
  and the segments split as they do without an anchor; filing the key
  back (`bettermemory key import`) makes the anchor hold again.
- `absent`: no anchor (a store from before rc12, or one only read here
  so far), which is no finding; the rules above apply without it.

Rows below seq 1 are never trusted: the segment map and the opener read
only seq 1 and up, the rows `log verify` walks, and a record whose log
row sits below seq 1 reads `unaccounted`. No store writes such a row.

**Moves.** A store moved from this host (A) to another (B) and back, or
opened once under another `BETTERMEMORY_KEYS_DIR`, carries B's segment
after A's anchored history: foreign, so B's rows read `unaccounted` and
`log verify` exits 1. Filing B's key in A's keys directory as a retired
key (`bettermemory key import` of a `key export` taken on B) restores
`ok`. A store file copied over this host's copy again from the machine
it came from, with the same store id, changes the history at the anchor
and reads `origin_mismatch`: `bettermemory backup restore` of a bundle,
or `bettermemory log accept-history --yes`, accepts the replaced history
on the record and trusts the file again on purpose. A copied
store's own history comes before its takeover row and keeps its labels.
A lost key file leaves the rows it signed leading and the origin
`unverifiable`, so `log verify` reads `unverifiable`; the anchor stays
on its row, and filing the old key back as a retired key (`key
import`) reads `ok` again. The exception is an anchor written before rc13 whose key was
lost before a writing open could name it: it names no key, so the loss
reads as the rewrite (`mismatch`, reason `signature`), `log verify`
reads `tampered` and every segment that is not held reads as foreign.
Filing the old key back (`key import`) makes it hold and the next
writing open names it; without the key, `log accept-history --yes`
accepts the history on purpose, on the record.

**The key ring's binding** (9.0.0rc13). The key ring is found by the
store id in `meta`, which any file can carry, so it is also bound to one
store file: `<store_id>.path`, `{"path": "<resolved store file>"}`,
written `0600` and atomically under `<store_id>.path.lock`
(`log.KeyRing.bind_store`). `Store.create` writes it; the owner's opener
(`allow_rekey=True`) claims it before any rekey decision, writing it
when the ring has none and this file carries the ring's history (below)
or when the bound file no longer holds this store id; and
`backup restore` rebinds it to the file it restores
(`KeyRing.rebind_store`), on the record. A reader never writes it.

- The bound file's id is read without opening it as a store
  (`store_keys._store_id_at`): `immutable=1`, or `mode=ro` first when its
  `-wal` and `-shm` are present, so a store a running daemon just
  created, whose tables are still only in its WAL, is seen. The URI is
  `_fsutil.sqlite_file_uri`'s, as for every open that passes SQLite a
  query parameter (`posture.read_meta`, `backup._read_only_uri`, the
  daemon's store-moved check `daemon._tell_successor`): `Path.as_uri`'s
  URI for a POSIX or a drive-letter path, and for any other Windows path,
  a UNC path first, the whole path after an empty authority
  (`file:////server/share/d/memory.sqlite`), since SQLite refuses an
  authority other than `localhost` and drops `localhost`, which would
  turn `\\localhost\C$\d` into `/C$/d` on the current drive. A
  verbatim `\\?\` or device `\\.\` path keeps its prefix
  (`file:////%3F/C%3A/d`). No file
  there, a file that is no store (SQLite's query answers `SQLITE_ERROR`,
  such as no `meta` table, `SQLITE_CORRUPT` or `SQLITE_NOTADB`), one with
  another id, or a symbolic link loop is no store there, and the ring is
  rebound to the file being opened. Any other failure (a permission, a
  directory that cannot be searched, an I/O error, another SQLite error,
  and any failure of SQLite's open itself, whatever its code, since an
  open reads nothing of the file) cannot tell, and keeps the binding.
- When the binding names another file that still holds the id, or
  cannot be read to tell, and that is not this file under another
  spelling (`os.path.samefile`), the owner's open retires no key,
  writes no key, sets no meta, appends nothing, moves no head and
  writes no anchor. It opens as a reader with writes refused, even when
  its key matches, and so do its worker connections (`reopen`); a
  WARNING on the `bettermemory.store` logger names both files and the
  remedy (move or remove one store, or `bettermemory key adopt --yes`
  against the other, on the record). The
  WARNING comes once per process for each (store file, bound file)
  pair, both resolved (`store_keys._BOUND_ELSEWHERE_WARNED`, tested and
  added under one lock, since worker connections open at once), and
  later opens of the pair log the line at DEBUG; a spelling `resolve`
  does not fold (a case variant on macOS, where `resolve` keeps the case
  it is given; on Windows it reads the case on disk) is a new pair. A
  reader whose key matches asks the same (`KeyRing.bound_elsewhere`),
  since a reader with the key can write (the daemon's workers connect
  through `Store.reopen`, which opens without a rekey, and its hook
  workers record the brief they show), and opens the same way.
- A binding file that cannot be read raises, and the owner's open logs
  a warning and goes on as before rings were bound, the file kept. One
  that does not parse, or holds a relative path, is no binding and is
  replaced.
- A ring with no binding (one from before 9.0.0rc13) is bound only to a
  file that carries its history (since 9.0.0rc14,
  `store_keys._unclaimed_fit`): the row at the origin anchor's seq
  carries the anchor's MAC (and verifies under the anchor's key while
  this host holds it) and the log reaches the head, the rule `key adopt`
  binds by (`store_keys.ring_fit`). Any other file with the id reads
  `unclaimed`, read before the claim: the owner's open binds nothing,
  rekeys nothing and opens as a reader with writes refused, as do its
  worker connections (`KeyState.withheld`), and a reader with the key
  opens without it too; a WARNING names the reason and the remedy (the
  store the ring belongs with, by the anchor's and the head's seqs: open
  it first, or `key adopt --yes` there, which refuses a file that does
  not carry the history; never `log accept-history` on this file, which
  would hand it the ring), once per process for the pair of
  the file and the binding path. A ring with neither an anchor nor a head
  is bound on first use, as before. Without a connection (`security
  audit`) the file is read through a read-only one.
- Cost: every open after the first reads one small file and takes no
  lock; an open of a file whose ring has no binding reads the anchored
  row and the head's row.

**A key that cannot be read** (9.0.0rc13). `KeyRing.load_current`
answers None only when the key file is not there. A file that is there
and cannot be read, or a key file or keys directory that is a symbolic
link to nothing (a volume not mounted yet), raises `KeyUnreadableError`
(`.path`, `.reason`). The owner's open fails with it rather than write a
new key and a `rekey` row over a failure that may pass; a reader opens
without the key and logs why; `held_keys` skips the file; `doctor`
fails its key check, `security audit` reports it high, and `backup
restore` refuses before it changes anything. The CLI's owner openers
(`cli._common.open_owner_store`, which `cli_context`, `serve`, the
shim's in-process fallback and `up --foreground` reach, and
`membership migrate`) end the command in one line through
`cli._common.exit_if_key_unreadable`, `bettermemory: <the error>; make
it readable and run the command again`, exit 1 (2 from `membership
migrate`); `migrate v8` prints `migrate v8: <the error>`, exit 1. A
daemon's line is the last of its log, which `up` and the hooks quote
through `DaemonExited`. The shim opens its fallback's store
(`cli.serve.open_for_serve`) before it warns that it falls back, so that
line, a `SystemExit`, ends it alone; any other failure of that open
logs its warnings first (the daemon's failure, when there was one, and
the fallback). `_daemon_client.daemon_process_env` hands
a daemon it starts the keys directory resolved but for its last
component (`_pin_keys_dir`), so a keys directory that is a symbolic
link reaches the daemon as the link, as a service unit pins it, and a
dangling one fails there rather than naming a directory with no key.

Cost: one indexed log lookup and one HMAC per row served, nothing per
candidate; the segment map and the anchor add one file read, one row
lookup and one HMAC at each connection's first pointer check. What it
cannot see: an injection-driven legitimate write, which is `local` by
every test here and truthfully so; an edit made before a store's anchor
existed; and a store whose `meta.store_id` an editor replaced with a
fresh id, which detaches it from this machine's key ring so that it
opens as a store copied here, its earlier rows leading. `strict_provenance`
reads the last two `unaccounted`. Cause provenance (what was in context
at write time) is a different question, and an open one.

## Membership

Which project a memory belongs to, and so which sessions it is delivered
to, is decided by the checkout it was written in (`membership.py` and
the family it binds). A **checkout** is one git directory on one
machine, recognised by its filesystem object, or a plain folder with a
project file (a folder checkout). A **project** is the set of checkouts
one body of evidence ties
together. A **machine** is one OS user on one host, VM or container. Every
memory and episode has one **home**: the checkout it was written in and
that checkout's project, or `global` for a write outside any repository
and any project file. The home row is written in the record's own
transaction and never rewritten; a later decision (a merge, a
declaration) moves a project, not a record.

`design N.N`, `decision Dn`, `decision Bn`, a witness code (O, T+H), a
case row (I34, T6, X2) and an experiment (E10) in a comment or
docstring cite [the membership design](membership-design.md), the
round 2 design this family was built from, with its decisions D1 to D19
and build decisions B1 to B24 in two appendices.

### The witnesses

The caller's location is read from files in the caller's own namespace
(`location.capture`): the top level, the git and common directories and
their objects, HEAD and up to 64 ref tips, every remote URL as a remote
key, the shallow marker, the token, the init stamps (`description` and
`info/exclude`), the project files from the cwd up, and the content
manifest of a commit-less checkout or folder project. Commits and blobs
are read from loose objects, pack indexes and packs (`gitobjects.py`),
with `git cat-file --batch-check` only where that reader reports itself
incomplete. Repository configuration (the remote URLs, `core.worktree`
and `core.bare`, the files `include.path` and `includeIf "gitdir:"`
name, and `url.<base>.insteadOf` from the system, the global and the
repository's config; ENG-160, ENG-207) is read as bytes and parsed as
git 2.54's parser parses it (`gitconfig.git_entries`, through
`gitconfig.config_tree`), never through git, so git's `safe.directory`
refusal never applies. Where git's reader of remotes (`git remote`,
`git remote get-url`) dies reading it (a line its parser
refuses, a `url`, `insteadOf` or `include.path` with no value, an
include it cannot read, a directory, `~user` naming no user, which is
any user under Git for Windows, whose `getpwnam` names none (a
`gitdir:` pattern of one is matched as written there), an include past
git's depth of 10, a remote or branch variable remote.c's reader
refuses: a string with no value, a boolean that is none, a refspec it
cannot parse, and a promisor variable promisor-remote.c refuses), the
capture declines (indeterminate, not kept) and the
origin, which asks git, records no repository; never a folder outside
one (ENG-207's round 6). Where only another of git's readers dies (`git
rev-parse` on a value its default config refuses, a `core.excludesFile`
or `user.name` with no value, which the reader of remotes reads past),
the capture reads the repository and keys the remotes `git remote`
lists, as git lists them (ENG-207's round 8). A global config git may not read is skipped,
as git skips it; a system config or an include it may not read is one
git dies at. The system config files are found as git finds
them (`gitsystem.py`): none under `GIT_CONFIG_NOSYSTEM` set true; else
the files the git on PATH reads of its own build first (Apple's git
reads its developer directory's `usr/share/git-core/gitconfig`, which
`GIT_CONFIG_SYSTEM` does not replace; git for Windows has read
`%PROGRAMDATA%\Git\config`), then the file `GIT_CONFIG_SYSTEM` names
(none where it is empty), else the file that git was built to read.
Where those are is built into the binary, so git is asked: `git var
GIT_CONFIG_SYSTEM` (git 2.42 and later) names the system file, and `git
config --list --show-scope --show-origin -z`, with the system and global
files at the null device, the build's own files that hold an entry
(git 2.26 and later); a file it names by a path with no drive on
Windows is not kept. A third question asks how that git reads a remote,
which its build decides and no option list names: `git ls-remote
--get-url p` in a git directory under the state directory
(`git-probe-<digest>`, named by a digest of what it holds, so a build
that probes with other content has a folder of its own) whose remote
`p` only `remotes/p` names, with the URLs `a`, an empty one and `b`,
prints `b` for a git that reads the legacy files and empties a remote's
URLs at an empty one (2.46 and later), `a` for one before 2.46, and `p`
for one built with breaking changes, which reads no legacy file;
anything else leaves both unknown, and the answer is asked again after
a minute. The probe is stamped before its content is checked and again
after git answers, and the answer is kept only where nothing changed,
so another writer there while git reads it leaves the answer unknown
rather than wrong; an entry it is not built with is removed (a link
unlinked, never followed) and the probe built again. Each ask removes
another content's probe, and the `git-probe` folder named before
probes were named by content, once it is an hour old by its own time
(`gitsystem._sweep_probes`; a link unlinked, never followed); a build
still asking in it builds it again at its next ask. A fourth question
asks there the directory that git expands `%(prefix)` to in a path
(`git config --type=path` of the probe config's `%(prefix)/z`), which a
RUNTIME_PREFIX build such as Apple's takes from where its binary runs;
an include's path and a `gitdir:` pattern are expanded with it as git's
`system_path` expands them: an absolute rest as it is, a relative one
after that directory, `%(prefix)` with no `/` as written, and a path of
a git that does not expand it (it prints `%(prefix)/z`) as written. A
fifth asks, with `git rev-parse --git-dir` in a git directory inside the
probe, of format 1 and object format sha1, whether that git reads a
`compatObjectFormat` of sha256, other than the object format: git 2.44
and earlier die on it (no such extension), 2.45 to 2.53 read it, and from
2.54 a build with Rust reads it and one without dies. A repository's
format with such a pairing is read by that answer (format 1 and a
version below -1 alike, as setup.c from 2.45 reads them alike), declined
where git has not said. One the same as the object format is never
asked: no git from 2.45 reads it (a build without Rust dies on any, and
every other stops at `BUG()` in repository.c's
`repo_set_compat_hash_algo`, which aborts the process and leaves a crash
report or a core), so a repository that sets one is declined, with no
git run. git 2.44 and earlier know no such extension: they die on it
under format 1, and read the repository under a version below -1, whose
extensions setup.c there does not verify; the readers decline both
pairings there, which fails closed against those gits. All
of them run in an empty owner-only folder under the state directory
(`git-ask`), with `GIT_CEILING_DIRECTORIES` naming the state directory,
so git finds no repository there wherever the state directory sits (the
root of git's drive, asked before, can be a working tree: a share's
root, a `subst` drive, `/` in a container), and with the caller's
`GIT_CONFIG_SYSTEM` unset (the probe's questions with no config file
but the probe's), within 0.3 s together (the capture's
fetch budget), only for a repository with a remote. A config
file's path is spelled with the platform's separator where it enters
(an include's target, the machine's files), so one file is named one
way wherever it is stamped or compared. A hook client is a new
process each prompt, so the answer is kept in the state directory
(`git-config-sources-v4.json`) for the PATH, as its digest, with the
stamp of the git binary found on that PATH; a capture stats that binary
and asks again only where it changed, the answer is an hour old, or none
is recorded. Each record format has a file of its own (a release of
format 3 and before keeps `git-config-sources.json`), so releases of two
formats sharing a state directory, a daemon of one beside hook clients
of another, each keep their answer; in one file each dropped the
other's whole record as it wrote its own, and asked git again at its
next process. The sweep of other probes removes folders of a probe's
name alone, never a record. On macOS the key holds the developer directory too
(`DEVELOPER_DIR`, else the target of `/var/db/xcode_select_link`, one
readlink), since `/usr/bin/git` is a shim whose stamp does not change
when `xcode-select --switch` picks another; xcrun's default, where
neither names one, is asked within the hour. A git that does not answer
in time or cannot run, or none on PATH, reads as the last answer git
gave for the PATH (one a racing process recorded meanwhile, else the
process's or the record's), and where it never answered as naming
`/etc/gitconfig` (none on Windows, whose git keeps its file in its own
installation) and no file of its own; either way for a minute, and a
failed ask is never recorded over git's answer (ENG-207's review, R6).
Not read: a file of the build's
own that was missing or empty when git was asked, until it is asked
again; and the config a process's environment gives git
(`GIT_CONFIG_COUNT` with its `GIT_CONFIG_KEY_<n>` and
`GIT_CONFIG_VALUE_<n>`, `GIT_CONFIG_PARAMETERS` from `git -c`),
which is one shell's setting, not the repository's or the machine's: the
hook client or daemon that captures is not the shell that runs git. The
global config is the file `GIT_CONFIG_GLOBAL` names (none where it is
empty), else `$XDG_CONFIG_HOME/git/config` and `~/.gitconfig`. Each is
read with the same bounds as the repository's own: 2 MiB a file (a
larger one, a FIFO or a socket declines), git's include depth and the
64-file bound. A remote is keyed as written
and as the longest `insteadOf` prefix rewrites it (the first read of
equal prefixes, the build's own files before the system file before the
global before the repository's, as git takes them). A capture is cached
against its signature and against every config file read for its
remotes, the files each includes too, each stamped (mtime, ctime, size,
inode, mode) before it was read, a missing one as missing: a change to
the global or the system config, or a file one of them or the
repository's own config includes, created, written or removed, is read
at the next capture (ENG-207); the repository's own config is in the
signature. A kept capture is checked against the machine's config files
git names now too, so one taken under the fallback is read again once
git answers (R7); that check takes the process's answer without
stating the git binary, which the capture's own re-read within
`CACHE_SECONDS` does. Each such file costs a kept capture one stat
(E16), and so does the project file in each folder at or above the cwd:
one written, changed or removed there drops every kept capture
(`location._files_moved`), so `project init` in a folder above counts at
the next call of a daemon that has already read the folder below. The repository's config is its common config and, where that
file itself sets `extensions.worktreeConfig` true, the git directory's
`config.worktree`, which git reads after it: a remote or a rule set
there, or in a file it includes, is the repository's, and
`config.worktree` is stamped itself. git takes the extension as its
read of the repository's format does (`gitfile_rule.reads_worktree_config`):
from the file alone, no include followed, and cleared where no
`core.repositoryformatversion` is set; where git dies on that format
(a version above 1, a value or a line it refuses) no remote is read.
Where git does not read `config.worktree`, neither a capture nor an
origin hit states it; the common config's stamp sees the extension
switched on.
An include under `onbranch:` or `hasconfig:remote.*.url:` is taken
where git takes it (`gitconfig.IncludeContext`, `location_git._rewrites`):
`onbranch:` against the name under `refs/heads/` HEAD's chain of
symbolic refs ends at (githead's reader; never detached; a pattern
ending in `/` takes `**`), HEAD and each ref file the chain reads
stamped; `hasconfig:` against every `remote.<name>.url` of the config
git reads, the machine's files and the repository's, collected first as
git collects them: with every includeIf that holds forbidden to set
one, where one that does has git refuse the configuration. Another
`hasconfig:` key holds nowhere, as in git. Patterns are matched as
git's wildmatch matches them (`gitconfig.wildmatch`, `WM_PATHNAME`):
`*`, `?`, `**` as a whole component, brackets with ranges, negation,
the twelve character classes (`[:alnum:]` to `[:xdigit:]`, ASCII) and
backslash escapes, within bounds git's matcher in C does not have: 150
nested stars and 200,000 steps a read (about 40 ms,
`gitconfig.WildmatchSpent`), past which the condition is not settled.
A HEAD githead declines (a reftable repository's,
which lives in its tables) is asked of `git symbolic-ref -q HEAD`, one
process, only for a capture whose config reads an `onbranch:` include,
with the tables' lists and `packed-refs` stamped, so a steady prompt
spawns none. Where a condition is still not settled here (git does not
answer for HEAD within the fetch budget; a `%(prefix)` path of a
relative rest where git has not said what it expands `%(prefix)` to; a
pattern past the matcher's bounds), the include
declines the capture only where it could change what is keyed: it sets
a remote URL, an insteadOf rule whose prefix matches a URL keyed, an
insteadOf rule under a base another rule gives the prefix rewriting a
URL keyed under another base (git ranks bases in the order it meets
them), the default branch where a `branches/` file is read, or a line
git may die on; an include whose
rule matches none of the URLs leaves the capture as git reads it.
Where the URLs `hasconfig:` is matched against are not settled, or git
refuses the configuration, the capture declines (indeterminate, not
kept) rather than key another answer. A remote's URLs are its
`remote.<name>.url` values in git's order, an empty one emptying the
list where the git on PATH does (`gitsystem.Sources.resets`), the
machine's counted and the repository's keyed; a remote with none takes
them from `remotes/<name>` (its `URL:` lines), else `branches/<name>`
(its first line, to a `#`) in the common directory, where the git on
PATH reads them (`gitsystem.Sources.legacy`), read as remote.c reads
them, the two folders and each file read stamped (one stat each a
prompt); where git did not say either and it matters, the capture
declines. An insteadOf rule is chosen as
remote.c's `alias_url` chooses it: the longest prefix, an empty one
matching every URL, of equal ones the first under the base git met
first. The origin cache (`origin.capture`) is kept against the same
config files, the machine's and the repository's, and the files they
include under any condition, stamped and read again only once one
stamps otherwise (`location_git.machine_config_stamps`,
`location_git.repository_config_stamps`), so a rule set in any reaches
it as it reaches a capture; an origin hit states each such file once,
and the legacy files git reads `origin` from (`remotes/origin`,
`branches/origin`, `location_git.legacy_remote_stamps`).
A file that is no regular file (the null device) is stamped by its kind
alone. A `.git`
file is followed only
where git's own pointers say the folder is its git directory's working
tree (ENG-158): a linked worktree's git directory registered at
`<common>/worktrees/<name>` that names the file back, a git directory
whose `core.worktree` names the folder, a `--separate-git-dir`
directory from the working tree recorded for it, or a pointer back that
names nothing any more. git keeps no pointer back for a git directory
kept apart, so bettermemory keeps one (`gitdir_pin.py`, ENG-206): the
first capture that follows such a `.git` file records its folder under
`gitdir-pins/` in the state directory, in a file named for the git
directory's device and inode, and a `.git` in another folder naming
that git directory is not followed while the recorded folder's still
names it, cannot be read or does not answer within half a second (read
on a worker thread, as every recorded path is, ENG-156); a recorded tree
moved, removed or pointed at another git directory gives way to the next
one followed. A `.git` is gone where its read fails with ENOENT,
ENOTDIR, ELOOP or ENAMETOOLONG, the errors in which the OS answers that
nothing is at the path, as origin reads a worktree root's liveness; on
Windows the error's own code decides, never the errno CPython folds it
into, since a share that does not answer (ERROR_BAD_NETPATH,
ERROR_BAD_NET_NAME, ERROR_INVALID_DRIVE) is ENOENT there too: gone are
ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_INVALID_NAME,
ERROR_FILENAME_EXCED_RANGE, ERROR_DIRECTORY and
ERROR_CANT_RESOLVE_FILENAME (`_location_probe.path_gone`, the one
reading of a failed read every reader of membership, location and
origin takes, the hook probe's liveness and a linked worktree's pointer
back among them; a reader that takes ENOENT and ENOTDIR alone for "no
such file" takes them through `path_missing`, which is `path_gone` of
those two); any
other error (a share answering ENOTCONN, EIO or ESTALE, EACCES, EPERM)
cannot be read, and so is a file provider's placeholder (SF_DATALESS on
macOS, the recall attributes on Windows), which is not read, since a
read would wait on its download (`gitfile_rule._entry_names`). Each
pointer back is compared with the folder, not its `.git` file, and a
`.git` that is a symbolic link to a directory is judged as a pointer to
it, so a link to the right `.git` from another folder is refused. A first record is checked against the
store (`location._earlier_tree`): where the checkout's earliest view on
this machine is another folder whose `.git` file still names the git
directory, that folder is recorded and the cwd is read again. The views
are read side by side within the same bound
(`gitfile_rule.earliest_naming`), and one that does not answer, or
whose `.git` cannot be read, takes the record, failing closed as a
recorded tree does (ENG-217): the cwd is refused while that view does
not answer or cannot be read, and once its `.git` reads, or is gone
(its share unmounted), the record stands while that `.git` still names
the git directory and gives way otherwise. So a plant seen first while
the checkout's share is slow or answers with errors, or while its
`.git` is a provider's placeholder, takes nothing, and a checkout moved
off a share that hangs or answers with errors is refused at its new
folder until the old share answers readably or is unmounted; the
security audit's fix for that refusal says so. The views are matched by inode number and, where both carry
one, birth time, which a remount keeps (`ObjectKey.on_any_device`); a
filesystem whose birth time does not tell objects apart (one placeholder
for every object) is matched by inode number alone. A git directory that is the
`.git` of the folder above it (compared as a filesystem object, so a
symlink or another case is the same), a
`commondir` naming a repository the directory is not registered under,
a `core.worktree` naming another folder, a separate git directory whose
recorded tree is another folder and a bare repository read as no
repository, and the walk goes on upward. A git directory's working tree
is read as git reads it (ENG-211, `gitfile_rule.tree_format`, after
setup.c's `check_repository_format_gently`, git 2.54): `config` in the
common directory, parsed as git's own parser parses a file
(`gitconfig.git_entries`: LF alone ends a line, CR LF is LF and a lone
CR, VT, FF or any other byte is no line end, a backslash before a newline
joins the next line onto a value, a byte order mark is dropped, a name
is cut at a NUL byte, so `[core "worktree\0"]` sets `core.worktree`),
whole and with no include followed, and then `config.worktree` in the
git directory under `extensions.worktreeConfig`. A config without
`core.repositoryformatversion`, or with one below 0, sets neither
`core.worktree` nor `core.bare` (git clears the format); a linked
worktree's takes them only from its `config.worktree`; a file git cannot
parse, a value git dies on (an empty `core.worktree`, one with no value,
a `core.bare` that is no boolean, a format version above 1, an extension
its reader refuses), an extension of format 1 under format 0 and one git
does not know under format 1 (`gitfile_rule._EXTENSIONS_V0`,
`_EXTENSIONS_V1`; a `compatObjectFormat` set twice, and one under a
version git does not clear that the git on PATH dies on or has not said
it reads, which its build decides: `gitsystem.reads_compat`),
a file that cannot be read and one over 2 MiB give no reading, and the
git directory is refused (fail closed). The object format the object
reader sizes names by is read the same way (`gitfile_rule.object_format`,
from the bytes `gitobjects` reads, so an evicted config is still not
opened): sha1 where no version is set, whatever `objectFormat` says, and
none where git dies on the format, which leaves the reader incomplete.
The reading of those four names and the extensions is kept with a digest
of the bytes it was parsed from (`gitconfig._FORMAT_MEMO`, 256 files), so
a judgment of a git directory whose config is unchanged reads it whole
and parses nothing. No clock decides it: a rewrite that leaves the file's
inode, size and times as they were (a server whose clock runs behind,
whole-second times) changes its bytes, and is parsed again. A folder's
own `.git` directory is followed
only where git puts its working tree at that folder or puts none
(`gitfile_rule.own_refusal`): a `core.worktree` naming another folder,
absolute or relative to the git directory as git takes it, makes git
read that folder as the toplevel, and git writes no pointer back from
it, so a planted config could move a checkout's root to any folder; one
naming nothing and a `core.bare` of true (git reads no working tree)
are refused with it. A walk started inside a git directory reads it as
its parent's `.git`, or as a bare repository, only where its config
names no working tree or names that parent
(`gitfile_rule.inside_reading`); otherwise (a submodule's git directory
under `modules/`) the walk stops there with no repository. git's walk
stops there too, and roots in the tree the config names, which
membership never follows from inside a git directory: no pointer there
says the session is that tree's. Two mechanisms keep membership and an
origin's `worktree_root` from naming two roots for one checkout: where
membership refuses the entry git's walk reaches, the origin family runs
no git (`discovery_refusal`); where git runs, `rev-parse
--show-toplevel` is kept only where it names the folder membership roots
the repository at, compared as a filesystem object
(`gitfile_rule.toplevel_agrees`), and the origin is that of a folder
outside any repository otherwise. The second holds whatever the first
misreads, since git reads the config itself; what the reading decides is
only whether the record carries a root, never a second one. The
security audit tells, without a warning, a bare repository cloned into
`.git` with its linked worktrees beside it, whose folder git reads no
working tree in, and the inside of a submodule's git directory.
Each witness is one observable fact:

| Code | The witness | Read from | Alone |
| --- | --- | --- | --- |
| O | the same git-directory object (device, inode, birth time), or a folder checkout's folder | `stat` of the git directory; without birth time, confirmed by the token or a re-mint that names it, else the last HEAD held, else the init stamps by equality | the same checkout: silent |
| S | the same object store | the common directory's object (a linked worktree) | another checkout of the project: silent |
| H | holds witness commits of the project | the project's bounded witness set, asked of the history reader in one batch | one witness: asks once |
| Hf | holds commits with a witness's fingerprint (sha256 of the author and committer lines and the message) | the repository's commits, where no witness commit is held | with H and Hb, one history witness |
| Hb | holds the file contents of witness commits: at least 2 blobs and half of one witness's sample | up to 8 blobs per witness | counts only beside H, Hf or R; never with a project file alone |
| R | names a remote key of the project | every remote URL in the config file and the files it includes, not only `origin`, each keyed as written and as the longest `insteadOf` prefix in the system, global or repository config rewrites it; a `file://` or path remote names the views seen there | one witness: asks once |
| D | names a remote declared for the project in a shallow clone | `declared_remotes`, written by a `join` answering a remote-only question in a shallow clone | counts for a shallow caller |
| F | carries a project file bound to the project | `bettermemory.toml` at the repository's root | one witness: asks once; with R, two only where history cannot speak (unborn, shallow) |
| T | carries the checkout token of one of the project's checkouts | `info/bettermemory` in the git directory | two only when caller and project are both commit-less and no live checkout carries it; dropped when history disagrees |
| B | sits at the path of a primary checkout of the project whose object is live nowhere, holding its commits, its token compatible | the recorded views on this machine | comes with the project's commits; re-keys the recorded checkout |
| C | the same folder name, and relative paths and sizes at Jaccard 0.9 or both empty | the content manifest | never joins a repository: it turns NEW into a question naming at most 3 candidates (more than 3 is NEW, the line giving the count); in a folder project, C with F counts as two |

Two witnesses are independent when they rest on different facts: H, Hf
and Hb count as one history witness. What a record is about (its scopes,
attested paths, cited commits), the harness's project key, a path alone
and the root commit are no witness.

### The ladder

The first rung that answers decides (`Membership.resolve`):

0. Nothing readable (the cwd unreadable to the session, a dropped mount,
   an rc3 client posting a path the daemon cannot see, or a folder where
   this machine's store saw a checkout whose `.git` entry or project file
   is still there and damaged, `_unreadable_checkout`, inside another
   repository too): nothing from any project, line L8 and a
   `resolution_indeterminate` row. An evicted HEAD
   or config at first sight whose fetch outruns the capture's budget: the
   same for that prompt, line L9 and a `resolution_deferred` row; the next
   prompt decides. Outside any repository and any project file: global.
1. A declaration: an answered question, `project init`, `memory move`.
2. O: the same checkout. A new path adds a view (`checkout_moved` or
   `checkout_view_added`). Without birth time a folder checkout's object
   is confirmed by its project file bound to the checkout's project
   (B20). Where no checkout is continued, a folder asked about on its
   file alone (rung 5) is the checkout its question is still open
   about, where the folder shows the evidence it was asked on (its
   signature, the file) at a path the checkout was seen at
   (`membership_resolve._asked_folder`): later sessions there are asked
   that question rather than each opening a provisional project and a
   question of their own (ENG-219). A checkout birth time or a bound
   file continues comes first, so one an answer settled outranks a
   question left open beside it; the folder moved, with another file, or
   with another birth time is asked about again.
3. S: another checkout of the same project (a linked worktree).
4. Two independent witnesses agreeing, nothing contradicting: the
   project (`resolution_joined` with the witnesses). With B the recorded
   checkout is re-keyed (`checkout_rekeyed`); after `git init` in a folder
   project, O of the folder with F re-keys the folder checkout to the git
   directory. Where several projects qualify: the stronger evidence, then
   the most specific line, else a question. The most specific line is
   the tied projects holding a witness commit no other held witness
   descends from. Where the store's machine reads the repository and the
   resolution is not inside a caller's transaction, git names those
   witnesses (`git merge-base --independent`, ENG-203), with no bound on
   how far apart they lie: the transaction rolls back before anything is
   written (`NeedIndependent`), git runs once with no lock held, and the
   ladder runs again with its answer; a tie on one shared witness asks
   no git. Where the daemon cannot read the repository (a container's),
   the witness exchange asks the hook client instead, once, in a round of
   its own (``independent``, ENG-216): the client runs the same call in
   its own namespace, and only a client that says it answers
   (``independent_ok``) and names its exchange back, as one from
   9.0.0rc19 does, is asked (`location_witness.AnsweredGit`). One tie is
   asked an exchange: where the client's next answer holds none for
   exactly that set, the traversal decides from that round on. A client
   before 9.0.0rc19 is no `IndependentReader`, so its tie is read by the
   traversal with no rollback, as in 9.0.0rc18. Git is held to the
   parent lines the objects hold (no replace
   refs, commit-graph or grafts file; the runner fetches nothing) and to
   one second, and the history reader takes a commit's parents as git
   does, from the `parent` lines directly after `tree`. Otherwise, or
   where git does not answer or would be handed more than 256 witnesses,
   one traversal from every tied witness commit decides, reading
   `WALK_LIMIT` (512) commits (ENG-151) and at most `EDGE_LIMIT` parent
   edges: breadth first, with no commit committed before a floor
   expanded until every commit above it is read (ENG-203). The floor is
   the oldest witness's time, less the largest rise of a parent over a
   child that reached it seen so far. Where committer times never fall
   from parent to child no path between two witnesses passes below the
   oldest, so the bound goes where relations are; a clock skewed by no
   more than the rise seen is read as breadth first reads it, and a
   skewed or forged time can at worst spend the bound below the floor,
   never add a relation. A
   relation is only ever one the traversal read, parent by parent, and
   one past the bound reads as none, so the projects it could not order
   are kept and the question names the bound (`ancestry_bounded` in a
   container client's answer; one before 9.0.0rc18 is read as cut
   short). That keeps more projects, never fewer, on a history without
   cycles; a forged object store can close a cycle the bound reads one
   way round. A project keeps its 16 first witnesses for its whole life,
   so where git cannot be asked (no git, a client before 9.0.0rc19), a
   fork and its upstream tied where the upstream was first seen more
   than about 512 commits down still ask.
   With `strict = true` a join resting on history without F or B asks.
5. A contradiction, one witness, or content alone: ASK ONCE.
6. No witness: NEW, line L2.

A resolution reads the paths its ladder may read before its transaction,
each read bounded by `PROBE_BUDGET` (ENG-156), and decides on the values:
the liveness of the views it plans and, side by side with it, the
folders the declarations that bound its location's project file stored
in another spelling (`Membership.prefetch_declared`, ENG-213), so a
share hung under both costs one budget, not one each. In the witness
exchange (design 8.7) the daemon resolves once a round, and the declared
folders a round reads in its own namespace, and the tie it asks of the
client's git, are kept for the exchange's later rounds by a nonce the
round's question names (``exchange``) and the client's answers name back
(`location_witness.ExchangeReads`): each folder is read once an
exchange, one tie is asked, and a new prompt's exchange reads afresh. Only
a round of the session and machine whose round kept them takes them up,
within `EXCHANGE_SECONDS` (8 s, the prompt hook's budget) of that round;
a client before 9.0.0rc19 names no exchange back, and its first answers
drop what its session's round kept on its machine, so nothing is kept
for it.

Every sighting adds its HEAD as a witness, its remotes and its root file.
A provisional project re-tallies when its evidence signature (HEAD,
remotes, file, token, shallow) changes, or when a project its question
names has learned its HEAD, a remote of its or its project file since
(`_learned`), and joins by itself when two witnesses now agree; the question is answered by evidence, with a
`proposal_answered` row naming it.

The provisional project of a checkout with a first-sight question open is a
placeholder (`membership_records.PLACEHOLDER`), and says nothing about
other checkouts: beside a settled project it is no candidate
(`_without_placeholders`). It stays one where its own checkout stood at the
caller's path (B) and, with no settled project of two witnesses, where the
caller is a copy of that checkout (T) or two witnesses name the placeholder,
another clone of an app or a fork that is still asked about. Another checkout
in a placeholder, a linked worktree, such a copy or such a clone, names the
question too (`_asked_there`), and one answer settles both.

A known checkout whose remotes were all replaced asks (L5) where another
repository of its project has an address and none of them has the new one,
whichever address it had before. The question closes when the checkout
names a remote of its project again: changed back, or the new address
brought to the project by another clone's answer.

A repository opened before it was connected (`git init`, a session, then
the remote and a pull) is a new project at first sight. From the sighting on
that holds another project's commits and names its remote it is asked about
once (`_asked_late`, reason `connected_later`), and an answer alone joins
it, since it has records of its own by then. Until then it is no candidate
beside others, like a placeholder (`_without_late`). On a disk that keeps no birth time
it is not asked: a git directory's number may be a deleted one's there.

The question about a root project file (L3) is withdrawn, its answer
`withdrawn`, by the sighting that finds no file there, one of the checkout's
own project, or one of a third project, which is then asked about.

**An alias clone and its full-URL clone** (ENG-207). Before 9.0.0rc14 a
remote spelled with an `insteadOf` alias (`gh:acme/lib`) keyed as
written, so a clone of the alias and a clone of the URL it stands for
could be kept as two projects; since rc14 the alias clone's sightings
record the full URL's key too, and a third clone of either names both
with two witnesses each and asks. A sighting of a known alias clone
(`membership_alias.rejoin`; born, outside the strict switch, its capture
naming an alias key: a remote spelled with an `insteadOf` prefix of the
system or the global config that git rewrites to another key, never one
of the repository's own config, which its own files set) merges its
project P into one other project Q where all of these hold:

- P was minted on that alias key as written: the first checkout row the
  log holds for P, the sighting's that minted it (or first joined it,
  where a migration or an import minted it with no checkout), names the
  alias key and none of the keys the checkout fetches from, as a capture
  before rc14 keyed it. That row is read once for each open store and
  project; before it is found, a judgment reads only the rows written
  since the last. Nothing read past the last row committed is kept,
  since a rollback takes the open transaction's rows away and the next
  writes take their sequence numbers and the project's id again. A project
  minted on a remote of its own, or on the
  alias expanded, is no such split, and its remote re-spelled with an
  alias later merges nothing, as it would re-pointed at the URL: a
  remote's spelling decides no merge.
- P and Q are settled: neither provisional, a part, a folder project or
  a boundary, both in the location's tenant; no question is open on a
  checkout of either where a sighting shows it, and no project file is
  bound to either. A question on a retired checkout, on one of this
  machine's whose folder is gone, or on another machine's none of whose
  views was sighted for `RETIRE_AFTER` (`membership_shared._unseen`),
  holds nothing: no sighting shows it there, and the next sighting of a live
  checkout of the project it offers to join another to asks it there
  (`_asked_here`, ENG-215), the joining sighting included where that
  project is P or Q. One that holds the join, on another checkout of P
  or Q, here or on another machine, each sighting of the alias clone
  shows (`membership_alias._held`, the L4 line held): its id, its
  checkout, that checkout's machine where it is another and the path it
  was last seen at, then the question restated from its row for that
  folder (`line_restated` with `at`), never its stored line: its
  `project answer` commands name the question and answer it from the
  alias clone as from its checkout, each other command it offers (`project
  init --rebind`, `init --new`) names the folder it must run in, as a
  value rather than a shell command a folder's name could extend, and
  its "here" is that folder. It stays where it is, asked there too. One
  on a container's checkout whose folder is gone there holds the join
  until `RETIRE_AFTER` has passed since its last sighting, shown at no
  sighting of its own. A question is said to hold the join only where
  no declaration does (the declarations are read first). Its
  checkout's views are among those `membership_alias.planned` reads
  before the transaction; such a sighting is not kept as passed, so the
  one after its answer reads the rule again, but it reads H once for
  the sighting's evidence (`_HOLDS`) and the declarations' rows only
  past those it read (`_SCANNED`, kept up to the last row committed), so
  a steady prompt there costs what one costs once the two are one, the
  holder's view aside, reads no file in the transaction, and asks a
  container in no round more.
- Q is the one settled project besides P that holds every remote the
  checkout fetches from (its keys less its alias keys; a provisional
  project, such as a third clone's that was asked, is not counted), and
  one of Q's checkouts names exactly those keys, so Q fetches from them
  and does not hold them only as an alias of its own. R is read on the
  URL git fetches on both sides, so two repositories whose aliases share
  a prefix (`gh:acme/lib`, `gh:acme/app`) or one spelling under two
  machines' rules (`gh:lib`) are not joined by it, nor a fork whose own
  remote Q does not hold.
- No declaration says which project P or Q is: no join, move or
  separation of an alias clone of P or of a full-URL clone, part
  declared below one, answer at one to a question about its own
  project, answer to a question naming both P and Q, or merge or unjoin
  of the project one of them is recorded in. The alias clones are every
  checkout of P, retired ones included, that names a key P was minted on
  or one of the sighting's alias keys, so a declaration at one twin
  holds the pair whichever twin is sighted first, as the pair found is
  kept. Evidence never overrides what a user said. A declaration that
  places another project in P or Q (the answer to an import's question
  or to one about a folder that could not be read, an absorb, a join of
  another project's checkout) says where that project's records go, and
  the merge keeps them with P's, so it holds nothing (ENG-215). A record
  moved (`memory move`) counts only where it was written at a full-URL
  clone and moved into P: the merge carries P's records into Q and would
  undo that move. A move to no project or a third one says where that
  record goes, which the merge leaves where it is, and one into Q agrees
  with the merge, so neither holds anything. A home row is the word of
  the last segment of its rule alone: a heal's or a checkout move's row
  that re-homes a record moved earlier carries that move in its rule,
  and the move's own row is read instead.
- The checkout holds one of Q's witness commits (H), read last: one
  repository by two independent witnesses, rung 4's bar.

Q stands, with a `project_merged` row naming the alias, and the L4 line
names P and its undo (`bettermemory project unjoin P`); what is written at either
clone before an undo stays with Q. A first-sight question whose
candidates a merge made one re-tallies at its checkout's next sighting
(L4), so a third clone asked between the two joins Q without asking
again. Where any condition fails the two stay as they were, and that is
kept for the checkout's project, HEAD, remotes and alias keys in the
process, so a steady prompt at an alias clone that never joins reads
nothing more than any checkout's (E16).

### Contradictions and questions

- `token_shared_no_commit`: the caller carries the token of a live
  checkout with which it shares no commit (template siblings, a planted
  token). A question.
- `file_names_other_history`: the root's project file names project P
  while the repository holds another project's commits and none of P's. A
  question.
- `token_superseded`: both sides have commits and share none; history
  outranks the token, the token leaves the tally, a row says so, and the
  checkout gets a token of its own at its next sighting. Not a question.
- Across a tenant boundary a witness is dropped and the line says "kept
  apart".

A question (a proposal) is opened once per checkout and question, with
its kind (`first_sight`, `file_contradiction`, `remote_diverged`,
`subproject_contradiction`, `duplicate_checkout`, `legacy`, `import`),
its candidates, its
evidence, its reason (the contradiction, or what fell short:
`one_witness`, `content_only`, `several_projects`, `a3_history_join`;
`connected_later`, above;
the migration's `legacy_no_live_checkout`; `unresolved_location`, below)
and its exact line. Until it is
answered the checkout's project is provisional, nothing of another
project is delivered there, and the line leads every session's first
output there. `bettermemory project join <id>` and `project new` answer
it; so does evidence arriving. The lines (`line_*` in `membership_lines.py`):
L1 a checkout that may be a known project, L2 a new project, L3 a project
file naming another project, L4 joined, L5 a remote that diverged, L6 the
records of a gone folder that may belong here, L7 a sub-project file
naming a project outside its repository, or one copied from another
folder in it (`_copied_from`, reason `copied_part`; a join answered in one
checkout holds in all, `_said_one_part`), L8 unreadable, L9 deferred, L10
an imported project that may be one here.

A command's directory is stored data, never shell text (ENG-234).
`membership_lines.run_in` marks the quoted folder as display-only and
names `bettermemory project folder ID`, whose JSON supplies a tool's
working-directory argument. Line breaks and filesystem bytes survive
the lookup; a displayed path is never pasted into a shell. The command
reads a question's local checkout view and, for a subproject, its recorded
part folder. A boundary line uses its project file's id instead, found
at or above the caller's directory. Question lookups open the store
read-only and resolve no caller. Previously stored question lines that
offer project-file commands are restated with these instructions even
when their values were already JSON-quoted; the stored log is unchanged.

### The surfaces

`relation(home, caller)` answers `same_project` (the home's project is on
the caller's chain: its project, the projects it is a part of, the
workspaces around it), `sub_project` (the home is a part of the caller's
project), `other_tenant` (the two sit on different sides of a boundary),
`global_named` (a record homed outside any project whose `projects:<name>`
scopes name a project on the caller's chain, the names compared
case-folded), `global`, `other_project`, or `unknown` (nothing could be
read where the caller is, or it was deferred). `admitted(surface, home, caller)` applies
one fixed table (`IN_PROJECT_POLICY` and `OUTSIDE_POLICY`), and nothing
else decides delivery (`admission.py` caches its answers for a request):

| Surface | Caller in a project | Caller outside any project |
| --- | --- | --- |
| `session_brief` | `same_project`, `global_named` | nothing but the rules below |
| `prompt_recall` | `same_project`, `global_named` | nothing |
| `review_strata` (what a write is settled against) | `same_project`, `global_named` | nothing |
| `search_auto_scope` (`memory_search` with `auto_scope` on) | `same_project`, `sub_project`, `global`, `global_named` | `global` |
| `pool_prefilter` (the hooks' candidate pool) | `same_project`, `sub_project`, `global`, `global_named` | `global` |
| `links` | `same_project`, `sub_project`, `global`, `global_named` | `global` |
| `search_unscoped` (`memory_search` with `auto_scope` off) | `same_project`, `sub_project`, `global`, `other_project` | `global`, `other_project` |

The session brief reads its rules through `search_auto_scope` less
`sub_project` (`rules.RuleView`), so a rule written outside any project
reaches a session in one, unless its `projects:` scopes name only other
projects; its other lists keep to its own row. A session outside any
project is shown the rules of `global` records whose scopes name no
project, and no other list. A rule is written there from a project with
`everywhere=True` (`handlers.everywhere`), or moved with
`memory_update(everywhere=True)`. A project's record that supersedes one
takes it out of force in that project; for the guard on a change
(`standing.guarded_anywhere`) it stays in force until a record that holds in
every project supersedes it. A text for every project is compared under
that project's view and under `in_force.EveryProject`, what holds in all
of them (`write_settle.views_of`). A project's exception to a rule that a
new one replaced gets a ``supersedes`` link to the new one as well
(`everywhere.carry_exceptions`), and no record gets one to a record that
supersedes it (`write_settle.check_no_circle`).

A search lists a sub-project's memories, and names one under `superseded_by`
only for a hit of that sub-project: elsewhere in the project the hit is in
force (`handlers.search._leave_out_exceptions`).

`unknown` and `other_tenant` are admitted nowhere. A record with no home
row is admitted nowhere. A record written where nothing could be read
(below) is admitted only to a caller resolved to its provisional project,
which no caller is until a merge or a declaration settles it.

Episodes and recall segments key on the checkout. Claims resolve at the home checkout's live view and
translate across its recorded views.

### The checkout token

`info/bettermemory` inside the git directory (`.git/info/bettermemory`;
in a linked worktree `.git/worktrees/<name>/info/bettermemory`; under a
separate git directory or `GIT_DIR`, there), two lines:

```text
bettermemory checkout token v1
0XNK4RY1ZCMBN31P1J2EN2STQP
```

The second line is 26 Crockford base-32 characters (130 bits), random
as `write` makes them (a re-mint's half are derived, below).
git keeps `info/` local: `git status` never shows the file, `git clone`
never copies it, and git's maintenance leaves it; whatever copies a git
directory copies it. `checkout_token.write` puts a token in place only
where none is: the bytes go to a temporary file in `info/`, flushed, then
hard-linked to the name (CreateHardLinkW on Windows), so of two writers
exactly one succeeds and both read the same token; where hard links are
refused, an exclusive create, and a reader that finds the file empty or
cut short reads it once more. Once it has made its temporary file it
removes `info/bettermemory.tmp-*` files last modified more than an hour
before that file, and nothing else: both times are the filesystem's
(`checkout_token._fs_now` sets the file's time to now there, which NFS
takes from the server; an SMB client may send its own), so a client
whose clock runs ahead of an NFS share's leaves a live writer's files.
`remint` replaces the token, for a checkout that leaves its line
(`project new`, or a superseded token).

A re-mint names what it replaces (ENG-205). Its writer is given the
checkout's lineage as the store records it, the token and the git
directory's device and inode number (`checkout_token.Lineage`): the
daemon's and the CLI's in-process writers take it from the checkout,
and the daemon's re-mint question in the witness exchange names it to
the hook client (``replacing``, null where the store records no token
or object for the checkout, which names none; asked by a daemon before
9.0.0rc18, whose question has no ``replacing``, the client names the
token and object it captured). The new token's first 13 characters are
random and the last 13 are derived from them and the lineage
(`checkout_token.successor`: BLAKE2b over the token, the device and
inode number and the random half, each length-prefixed, the numbers
decimal, so no two lineages hash one text), in the version 1 form, so
every reader reads it as any token. A lineage names no machine: where a
Linux bind mount shows a host and a container one git directory at one
device and inode number, both machines' records of it read a re-mint
either side makes as their own, as both read the one token file.

A share a VM-backed runtime makes shows them other numbers (ENG-215):
Docker Desktop for Linux shares host folders into its VM through
virtiofs, Docker Desktop on a Mac through virtiofs or gRPC FUSE, and
OrbStack through virtiofs. Measured on OrbStack (2026-11-04, `-v` of a
folder under `/private/tmp`, mounted `virtiofs` in the container): a git
directory at device 16777234 inode 410511702 on the macOS host was
device 36 inode 11818 in the container, the same in a second container
and at another mount point; no birth time there (statx sets no
`STATX_BTIME`); and each file's mtime, ctime and size the host's to the
nanosecond, its inode number the share's own. So a re-mint names its
writer's lineage alone, and without birth time the other machine's
record did not read it as its own: a host whose filesystem gives none
(NFS, ext3) registered a second checkout of its git directory after the
container re-minted it, joined to the project the container's checkout
was declared into, and a container (no birth time over the share) did
the same after the host re-minted, its token re-minted once more.

`membership_shared` reads such a token from the records of the other
machines that see the same files. Rung 2 takes a token found at the
checkout's object, which it neither records nor names its own lineage,
as the checkout's re-mint (`_shared_remint`, the rule `object+remint`)
where two things hold. The checkout's init stamps are read there now,
inode number included (A2: the object is the recorded git directory, not
another one on its freed number, whose files have other inodes and
ctimes). And a checkout of another machine recording the checkout's
token or the one found shares an init stamp with it by name, mtime,
ctime and size, the inode number left out (`_same_files`: it saw the
same files), and either records the token found or names the device and
inode number over which that token is a re-mint of the checkout's
(`_made_by`). The first covers a chain the checkout did not see step
by step whose last step the store recorded: the container separated
twice, or a rebuilt container (a machine of its own) re-minting what the
first one wrote. Where the stamped files' ctimes moved since the
checkout last took its stamps (a `chmod -R` or `chown -R` in a
container's set-up, an extended attribute, a hard link) and before the
other machine's re-mint, the stamps cannot be read there as they are,
so the rule reads them without their ctimes: every one of the
checkout's stamps is read there by name, inode number, mtime and size,
and a record of another machine holding the token found read every
stamp there exactly, ctime included (`_continues`: `_moved_under`,
`_read_as_now`). Each machine's record keeps its own project, as over a
bind mount, whether the store recorded the re-mint or missed it. A
record of the checkout's own machine is never such a view: a re-mint
there names the checkout's own lineage.

What makes it safe is where the token is. The stamps tell a view from a
file-level copy, since no call sets a file's ctime: every copy a tool
makes (`cp -a`, rsync, an image's `COPY`) has ctimes of its own, so a
re-mint in such a copy is not read as the checkout's, even with its
token synced into the checkout's git directory. A filesystem snapshot,
an overlay's lower layer or a block-level clone of a disk keeps the
ctimes, so a record of such a copy can pass for a view. The rule does
not rest on that: it reads only a token found in the checkout's own git
directory (its stamps read at the object, inode number included), and
with birth time a checkout takes any token found at its object (rung
2's `birth`). Whatever writes a token there can already write one the
checkout reads as its own re-mint, having read the checkout's token and
the git directory's numbers. So the rule takes no token a checkout with
birth time would not: without birth time the checkout stays itself, as
with it.

That holds where a ctime is one no call sets, as on POSIX file systems.
NTFS's change time is not one: any caller that may write a file's
attributes sets it to any value (MS-FSA 2.1.5.15.2, FileBasicInformation;
CPython's `os.chmod` on Windows writes back the change time it read, so
it moves none), and a CopyFile2 copy (`shutil.copy2` on Windows,
Explorer, `copy`) keeps the source's: on the Windows runner a copy made
so read as the host's files, and its re-mint carried into the host's git
directory was read as the host's (`object+remint`). A view of such files
without birth time carries the same grain: WSL2's 9p (drvfs), which
Docker Desktop's WSL2 bind mounts go through, keeps times to the 100 ns
(whether it reads ChangeTime as the ctime is not measured). An SMB view
reaches no rung 2: the Linux client reads the server's CreationTime as
the birth time (`cifs_getattr` sets `STATX_BTIME`, fs/smb/client/inode.c),
though it reads ChangeTime as the ctime. Rung 2 therefore reads no
re-mint from files kept in FILETIME's 100 ns ticks, and the sighting is
read as without the rule: a second checkout is registered as in
9.0.0rc18 (fail closed). A Windows host reads birth time, so its own
sightings take any token found at its object anyway; what this closes
is a container without birth time reading a Windows host's files over
drvfs. B still reads such files (`_view_made`), as there a view's token
keeps B standing, which asks where T names another project.

Whether the files keep ticks is the capture's to decide, once, and not
the stamps' (ENG-235). A checkout's one or two stamps fall on whole
ticks by chance on a file system keeping nanoseconds, as a file written
once has one time for mtime and ctime: of 3,000 linked worktrees made on
APFS (Apple Silicon) 41 had their one stamp so, about once in 75, and of
6,000 fresh checkouts 2 had both, where the review measured 3 in 5,000.
The capture reads more than the stamps on the git directory's device:
the cwd, the git and common directories, the root, HEAD and config, each
for its mtime and ctime (`location_stamps.capture_ticks`). They give a
fresh checkout eight distinct times on APFS (the stamped files' two,
HEAD's and config's two each, as git writes each and renames it into
place, the root's and the git directory's), as they gave each of those
9,000 captures, and none of them decided ticks. On the 24 MHz clock the
times are not independent: those written within microseconds share one
offset, so given one on a whole tick the next is one more often than
one in 100. Of 680,000 runs of four or six files written back to back,
the first was a whole tick in 6,854 (one in 100), the first two
in 400, three in 27 and four in 4: each after the first about once in
15 given those before it, where independent times would be once in 100.
Taking each of the last five of the eight at one in three, past the
worst the four allow, still gives under one in four million.
So the capture decides ticks where every time is a whole tick and not
every one a whole second (`in_ticks`); on Windows always; and on Linux,
where its git directory holds no birth time, wherever /proc/self/mountinfo
names the device drvfs (a `9p` mount whose options hold `aname=drvfs`,
a container's bind mount of one included, a `virtiofs` one tagged
`drvfs` as WSL 2.7's opt-in virtiofs tags it, `drvfsC0`, or WSL1's
`drvfs`), whatever its times, as WSL2's grain and its ctime are not
measured here (`kept_in_ticks`). Later WSL releases tag that virtiofs by
a GUID, which the times decide. A drvfs `stat` reported in
microsoft/WSL#14301 gives its times in 100 ns, no birth time, and a
change time equal to the modify time, so not the creation time; whether
it is ChangeTime is not known. A coarse-clock Linux file system such as ext4 reads
birth time where it is mounted, and reaches the rule only behind a share
without it (Docker Desktop's or podman's VM on a Linux host, NFS); there
files written within one clock tick share one time, so a fresh
checkout's times fall on a few ticks, two or three, and on a clock NTP
disciplines each tick's time is a whole 100 ns about once in 100
independently, about one in 10,000 to a million for a fresh checkout,
fewer as its git directory changes at other times; on a clock nothing
disciplines, which advances by a whole number of 100 ns a tick, all its
times share one remainder and read as ticks together about once in 100
until the clock is next set (inferred, not measured: OrbStack's Linux
VM was not started for this). Each fails closed.

The location token posts the decision (`ticks`, which a daemon before
it ignores), and the checkout row keeps it as an object beside the
stamps in `stamps_json` (`membership_rows.TICKS_KEY`), which every
release since 9.0.0rc15 reads past, as it reads five-element stamps
alone. No schema step is needed. A column of its own would need one,
and more: the log folds the checkouts table, and the fold of 9.0.0rc15
to rc18 refuses a put naming a column it does not know
(`_membership_values`), so their `log verify` would read every new row
as invalid, a change older readers misread, which a major release
alone may make; and they would drop it at every write of the row. Inside
the column they read the stamps as before and drop the object when they
write the row back, which then reads as not said. A record takes its
sighting's decision where the stamps are taken (`_restamped`), and alone
at its first sighting by a client that says it.

The rule reads the sighting's decision for the files it reads there,
`k`'s stamps among them, as it reads `k`'s stamps only where they are
the files read here (`_in_ticks`). Where the sighting's client does not
say (one before it), it reads what `k`'s record last said, and where
neither says, the stamps, as before. Another machine's record is passed
over where it says it read the files in ticks, so a container over a
share that rounds the times to the second, which decides no ticks, does
not take a Windows host's re-mint; one that does not say (a record an
earlier release wrote) is read as the sighting says where it holds one
of `k`'s stamps or the sighting's to the nanosecond, ctime included,
having read the same times as this machine, and as its stamps read
where it does not (`_carried_in_ticks`). So a second checkout 9.0.0rc18
registered heals at the first sighting by this release's client,
whatever the stamps.

A copy landed on the checkout's freed inode number is the one object
the rule's reading of the stamps cannot tell from the checkout's own,
and what it takes of one is a stated property. Where a filesystem never
hands a freed inode number out again (APFS: 0 of 20 rounds of the probe
did), no copy lands there. Where numbers are reused (ext4, an NFS
export), a copy that keeps mtimes and sizes (`cp -a`) can land with its
git directory and its stamped files on the freed numbers, so the
checkout's stamps read there but for their ctimes; the copy carries the
other machine's re-mint, and where that machine's record has read the
copy since, it is read as the checkout, as ENG-205's own lineage already
reads a copy on the freed number that carries the checkout's own
re-mint. Where no record has read the copy, it is not the checkout, and
it is asked about, with birth time (the copy's own) and without: B finds
the first checkout at the path and T the other machine's project
(`ask:several_projects`), none of the first checkout's memories
delivered until answered. Without birth time B reads a checkout at the
same device and inode number that rung 2 did not continue as at another
object (`membership_resolve._at_the_path`): nothing proves it the
recorded git directory, and an inode number can be reused (E15). Before,
B passed over it, and the copy joined the other machine's project
silently (`join:H+T`).

The stamps follow the files. A sighting that birth time, the token or a
re-mint proves takes the init stamps its object reads now where they
differ (`_restamped`, one checkout row), so a mode, an owner or an
extended attribute set on a stamped file (a `chmod -R` in a container's
set-up) does not leave the record's stamps behind; a kept capture posts
the stamps it read, and the token is in its signature, so a re-mint is
read afresh. A linked worktree's git directory holds neither
`description` nor `info/exclude`: its `commondir`, which
`git worktree add` writes and no git command rewrites, is stamped
instead (one stat, where the two missing files took two), and a
worktree's record without stamps takes them at its next proven
sighting. On Windows a stamp's ctime is NTFS's ChangeTime, read through
`GetFileInformationByHandleEx` (`location_stamps.basic_info_ns`), as
`os.stat`'s ctime there is the creation time; a file whose ChangeTime
cannot be read is not stamped, so the field holds a change time or
nothing (every reader of a stamp, an older release's among them, takes
five integers). Where either side keeps a
stamped file's times to the whole second (a share that rounds them), the
two match within that second (`_same_file`).

B reads such a token as over a bind mount. The host's repository at its
path as another object (moved to another volume and back, restored, or
on the same numbers without birth time to prove it the recorded git
directory), carrying a token a view of its files made or recorded, is
not a re-clone: B finds the checkout at the path, T the project of the
checkout recording the token, and the sighting is asked
(`ask:several_projects`), with birth time and without. Before, over a
VM-backed share the token refuted B and the host joined the container's
project silently. Where B stands alone at the same numbers (no other
project's witness), it joins the recorded checkout as the same object
(B20, `same_object`), as it does where the numbers match and only one
side reads a birth time.

A store that met this before 9.0.0rc19 holds a second checkout of the
host's git directory, registered after the container's re-mint and
joined silently to the container's project; it records the token found,
so it comes first in ENG-205's order. `_healed` reads the two where the
rule continues the first, its stamps read as they are or without their
ctimes, as above (a re-mint of its own lineage is ENG-205's, left in
that order), the second is in the project of another machine's
checkout recording the token, and no one chose the second where it is
(`_chosen`): the root's project file is not bound to a project other
than the first's (`project init` there), no one was asked about its
project there (`_asked_where`: a question asking which project it is in,
a first sight's, its project file's contradiction or its own
`duplicate_checkout`, open or answered; or a question of another kind,
a changed remote's, answered by a declaration deciding its project, a
project of its own, a join to any project or its own kept; not one
open, nor one closed by an answer that decided nothing, nor one a rule
closed, a changed remote's `join` by the root's project file (whose
binding is read on its own), nor one about something else, a part
below the root, an import, a gone folder's records, whatever its
answer), the membership log registers it by a silent
first-sight join with the token among its witnesses, and no row of the
log naming it was written by a declaration (its principal, or its
evidence `declaration:<principal>`: a join or a separation that
answered no question, an absorb, a part's project file bound in it).
With birth time the sighting that registered it would have
continued the first. Where nothing was written at the second checkout
since (its homes, one indexed read), rung 2 takes the first, silently;
the healed sighting records the token there, which then comes first, so
the heal is read once. Where records were written at it in the first
checkout's project (the other machine's checkout recording the token is
in that project too), the first's sightings deliver them, so the heal is
the same. Where records were written at it in another project, taking
the first would hide them, so the sighting stays at the second, its
records delivered, and asks (`duplicate_checkout`, `_ask_which`), naming
the first checkout's project and its own: joining the first's moves the
second checkout and its records there, as a declared move does; joining
its own keeps it where it is; the separate answer (the agent's
`separate`, `bettermemory project new` or `project init --new`) makes it
and its records a project of their own, its token re-minted, as a
separation does. Whichever is answered, the question is read as a
choice from then on. Its line says what is true of every such checkout,
whichever release registered it: a sighting that did not read the other
machine's re-mint as the first record's (9.0.0rc18 could not; this
release does not where the first record's stamps are not read there).

A heal and an answer joining the first checkout's project each leave
one record of the git directory that the sightings read and one that
none reads from then on: the second after a heal, the first after the
answer (the sightings resolve the second, the answer a choice there).
That one is retired into the other (`_retire_into`): each record homed
at it is homed at the one read, in the project its home names (the
same either way), its views at that one's paths are deleted, its open
questions are settled, and it is retired (its row kept,
`checkout_retired` naming the one it went into and why). A question
about its project (a changed remote's, the root file's) and a part's
below the root are closed as settled (`settled:<checkout>`, by the heal
or the declaration, an answer that decides nothing) rather than moved
onto the record read: no sighting shows them at the path any more, an
answer would move a record no sighting reads (a changed remote's
separate answer, a project of its own with nothing delivered at the
path) or mint a part of the idle record's project (a part's, whose
parent is that project), and they were asked of the idle record's
project and evidence, which the record read need not share; that
record's own sightings open the questions that hold for it, a part's
with its own project as the parent. A question about another project
(an import's, which only the import opens; the records of a folder that
could not be read) offers to join that project to its checkout's,
named in its line, the answer it offers and a bare join's target alike.
It is moved, its checkout re-pointed and its candidates, evidence and
line kept, to a checkout of the project it names (`_asked_at`): the
record read where that is its project (a heal in the first record's
project, an answer joining it); else a live checkout of that project,
this machine's first, then by id (the container's, after the heal of a
second record in the container's project that held nothing), where a
live one is not retired and, if it is this machine's, holds one of its
views now, and if it is another's, had one sighted within
`RETIRE_AFTER` (`_unseen`), so a checkout here whose folder is gone, or
a container's removed long since, which no sighting shows, is passed
over; and with none it stays open on the
idle record until a sighting asks it (below). Where the
checkout it goes to already asks the same (the same imported or
unresolved project), the idle one's is closed as settled.

A sighting asks such a question wherever it resolves a live checkout of
the question's project (`_caller` names the questions open on the
checkout it resolves). Before naming them, it moves to that checkout
each question about another project offering to join that one to the
checkout's project that is open where no sighting shows it
(`_asked_here`, `_unseen`): on a retired checkout (a record retired
while that project had no live checkout, a checkout retired since, into
a record of another project or as quiet), on one of this machine's
whose views hold it no longer (its folder gone), or on another
machine's none of whose views was sighted for `RETIRE_AFTER` (180 days,
the quiet after which health retires a checkout, decision D15: a
container removed, or its folder gone there). So the container's
checkout, brought back by its next sighting, or a checkout joined to
that project since asks it at its next sighting, its candidates,
evidence and line kept, and its answer acts there; where that checkout
asks the same already, the other is closed as settled into it (by
`sighting`). A question on a live checkout stays, asked at that
checkout's sightings, and so does one on another machine's checkout
that is not retired and was sighted within `RETIRE_AFTER`, as its folder
is read on that machine alone, whose own sightings of a checkout of the
project move it. A question about
the checkout it is on (a first sight's, a changed remote's, the root
file's, a duplicate's, a part's) stays on it, as it asks about that one.
The rows are a question's put and `proposal_answered`; the cost, one
read of the open questions of the two kinds at each sighting (through
`proposals_by_state`, an index of the questions by state and kind that
schema step 3 adds, or a walk of the table in a store no owner has
opened since an earlier build), and for
each one of the checkout's project open on another checkout, that
checkout's row and, where it is this machine's and not retired, its
liveness. That liveness is read before the sighting's transaction with
the views the ladder reads (`membership_resolve._liveness_plan`,
`membership_shared._asked_plan`), as is that of the checkouts a heal's
`_asked_at` ranks and of those the alias rule reads
(`membership_alias.planned`): none is read with the store's write lock
held, and the witness exchange asks a container for them all in one
round. A question whose project has no live checkout anywhere, and
one on another machine's checkout whose folder is gone there, until
`RETIRE_AFTER` has passed since its last sighting, are named by `bettermemory
health` (its open questions, with each one's checkout and path) and by
`project pending`, and `project show` names those of each project; one
that holds an alias clone's join (ENG-207) each sighting of the alias
clone shows too.

So a later
move of the checkout at the path (`project new`, `project join`)
carries every record written there, where the one left behind kept its
own in the old project, and a sighting of another object at the path (a
restore) finds one checkout there for B to re-key. Rung 2 and B pass
over a checkout retired into another (`retired_into`: the `into` of
its latest `checkout_retired` row while it is retired, one indexed read
for each retired checkout they meet). So the next re-mint of the git
directory through the other machine's view continues the record read,
which holds the records, where the retired one, first in order after an
answer joining its project, was continued by it as well and brought
back holding none; and B does not re-key the retired one at a path of
its own that the record read never had (its view there is kept), where
it would come back holding none. A later revival (a sighting by
another rung) or a quiet retirement supersedes the `into`: the retired
flag alone is no such marker, as a checkout retired as quiet is brought
back by its next sighting. A checkout retired into another is not
retired again: no flow reaches it twice, and a second call writes
nothing. The rows are of kinds 9.0.0rc18 reads: a home's, a checkout's
and a question's put, a view's deletion, `proposal_answered`, and
`checkout_retired`, whose extra fields it passes over. Joining its own
project or the separate answer leaves both records: the two are in
other projects by the user's answer, and the first one's records stay
in the first project.

Cost: one read of the checkouts' token index, with no views, at each
reading of rung 2 where the token found is neither recorded nor the
checkout's own re-mint. A resolution reads rung 2 for its liveness plan
and in its transaction, so such a sighting makes two reads, and a
steady one none. Where a second record holds the token, the heal reads
the index once more and, where the project matches, the root file's
binding, the second record's questions, the log rows naming it and,
where no one chose it, its homes. The log is read only for the kinds
that register a checkout or record a declaration naming one
(`membership_shared._NAMING`, through the log's kind index), never its
membership mutation rows or a session's resolution, and those rows are
filtered on the checkout in SQL (`Store.membership_log`,
``json_extract``), so only the matching ones are parsed. That is once
for a store's duplicate, and at each sighting of one a declaration kept
where it is. Measured (macOS, the best of 7): 0.014 ms on a small store,
11.4 ms with 30,000 registrations added, and 0.016 ms with 373,000
membership mutation rows or 0.015 ms with 100,000 sessions resolved at
the checkout added, which a read of every membership kind took 202 ms
and 240 ms to filter.

Where the rule cannot read. A git directory with none of the stamped
files (a template folder lacking them) is as before. A stamped file's
mtime, size or inode number changed under the checkout (the file
rewritten) leaves the checkout's stamps unread there, with or without
their ctimes, so the second checkout is registered as before. A chain of
re-mints
whose last step the store missed, after steps the checkout never saw,
ends in a token no record holds: finding the record that held it two
writes back would need an index of every token a record held. Files
whose times both machines read to the whole second are not read as
ticks either, so two machines viewing NTFS files over shares that round
to the second can take a CopyFile2 copy for a view. On a share that keeps
times to the second, a copy made
within the second of the stamped files' last change matches them. A
view's liveness (the daemon's read and the client's answer) still reads
the checkout's own lineage, so until the view's own machine next sees
it at its path, a view whose git directory the other machine re-minted
reads as replaced there; that machine's next sighting reads the re-mint
at rung 2 as above.

What a re-mint that names its lineage leaves in place, writing nothing
and reporting it as `exists`, depends on its caller. A hook client
(`location_witness.remint_answer`, and its re-mint after the final
reply) and a resolution this process reads itself (`location._caller`)
read the token moments before, so they leave any token but the one they
replace: another session's re-mint since, of this release (`succeeds`)
or of an older client, which names nothing. A declaration
(`declare.declaring_model`: `project new`, the agent's `separate`) acts
on the store's record and has not read the file, so it passes
`only_siblings`: it leaves only another re-mint of the lineage and
replaces anything else, a token copied in from another checkout among
them. The store records a token left in place only where it is a re-mint
of the checkout's own (`membership._foreign`); any other leaves the
checkout superseded and is left to the sighting that reads it, so a
re-mint never gives a checkout another line's token. Its row says
`written` only of a token it wrote, and `project new` says so. It reads
and renames under a claim, `info/bettermemory.tmp-claim`: a file already
holding the holder's nonce, hard-linked to that name, so no waiter reads
a claim empty while it is made (where links are refused, an exclusive
create and a write), removed by the holder only while it holds that
nonce. A read of the claim the filesystem refuses names no holder: on
SMB the server refuses the client's lease key while it holds it for the
claim's other name, a handle goes stale as the name is replaced, an open
meets the share mode of a removal in hand, and the client removes a name
another thread has in hand by renaming it away, a rename the server can
refuse (`EIO`). A removal, the holder's or a breaker's, reads such a
claim again and tries a refused removal again, in growing pauses for up
to 1.5 s, each removal after a read that found the nonce it is removed
for, so a claim another took meanwhile is left (ENG-228: either left the
holder's claim, for the next re-mint to wait out and break); and a
waiter whose reads are refused alike through its wait has found no
claim, and breaks none. A re-mint finding it waits up to 1.5 s. A claim holding one nonce
through the whole wait was left by a re-mint killed holding it: of the
waiters that found it so, the one that creates
`info/bettermemory.tmp-break-`, a digest of that nonce and a generation,
exclusively, removes it while it still holds that nonce, and each takes
the claim once more; whoever does not get it finds the re-mint
(`exists`) or writes nothing (`skipped:contended`), and the store keeps
a superseded checkout superseded, to ask again. A break mark more than 5
s older than a file the waiter just stamped (the filesystem's clock: a
break takes 0.14 ms median and 5.6 ms at most over 2,000 on APFS, and
FAT keeps times to 2 s) was left by a breaker killed holding it, and the
waiter takes the next generation, so that claim is broken at the next
re-mint, not an hour on when `_sweep` removes both. Something other than
a regular file at the claim's name (a directory, a link) can never be
taken: a re-mint says so at once (`failed:claim_blocked`), waits for
nothing, and, as any failed write, takes a superseded checkout out of
superseded (decision B15): it keeps the token it holds and is not asked
again. `_sweep` removes a link there an hour on; a directory stays until
it is removed by hand. Only a holder stalled past the wait can lose its
claim to a breaker while it still renames, and both write; and a breaker
stalled more than 5 s between its read of the claim and its removal
removes the claim of the waiter that broke after it, so that waiter
loses its claim and both write. A claim's wait is inside the store
transaction of an in-process re-mint: the ladder decides the re-mint in
that transaction, and a claim taken before it would be held through the
wait for the store's lock, long enough for another waiter to break it
live. Between processes on one store only one holds that transaction, so
a host re-mint waits there only for a claim a killed re-mint left, once,
or a container's client on a bind mount. On Windows a claim is read
without FILE_SHARE_DELETE, so a holder's release, a breaker's removal,
or the removal of the file a holder linked to the claim's name can meet
a waiter's read; each is tried again, `replace_atomic`'s five tries over
about 150 ms (`_fsutil.unlink_retrying`), a claim's removal only while
the claim still holds the nonce it is removed for, so a claim another
took during the pause is left to it. A removal still refused after the
tries leaves the claim for the next re-mint to break after its wait,
and the linked file for `_sweep` an hour on. Windows refuses a create
at a name still being removed as a `PermissionError`, in a folder the
holder's own file was just made in, so a waiter's create at the claim's
name reads as a claim not yet gone (`_take`) and a breaker's at a mark's
as a live breaker's (`_break_marks`), and the re-mint waits on, where it
failed (`failed:readonly`). So of two
exchanges asked to re-mint one token (two sessions prompting at once),
the second writes nothing, and its hook client posts a fresh capture,
which holds the first's token, with its answer
(`location_witness.remint_refused`). Where that capture records the
re-mint before the first exchange's own round arrives, that round's
capture is older than the file: the daemon reads it with the token the
client wrote, as a checkout of its machine at its object already records
that token (`AnsweredToken.located`, an indexed read by token).

A resolution this process reads itself (`location._caller`: a hook the
daemon reads, the CLI, MCP) captures the cwd before its store
transaction, so two of one superseded checkout, in one process or two,
could capture its one token, and the second, after the first re-minted
and committed, resolved a capture the store no longer matched: with
birth time the checkout took back the superseded token until its next
sighting; without it, a second checkout and a question (ENG-214). In its
transaction the model reads the token again where a checkout of the
machine is recorded at the capture's object and none records the
capture's token (`membership_resolve._token_now`), and resolves with the
token the file holds. The other resolution wrote the file in its own
transaction, which committed before this one began, so the read sees the
file as the store records it, whichever process made it. It is made in
each attempt's transaction, so a resolution run again after git is asked
with no store lock held (`NeedIndependent`, ENG-203) reads it again. The
read is bounded by `PROBE_BUDGET`, the file's stat included
(`_token_read`), and never fetches a token file a provider holds
elsewhere (D19); where it does not answer (the file evicted, or a read
slower than `PROBE_BUDGET`), the capture's token stands: with birth time
the checkout takes the stale token back until its next sighting, without
it a second checkout and a question, as before this read. A
capture from another machine is not read again. A steady sighting finds
its token recorded and reads nothing; a model that reads a client's
answers (`Membership.reads_here` false) never reads, the claim and
`AnsweredToken.located` ordering a client's re-mints. The read decides,
not the store: a checkout recording a re-mint of the capture's token is
also what a fresh capture meets where the file was put back to the older
token, or, without birth time, where a copy of the line landed on the
freed inode number (E15). The ENG-206 re-capture runs before the
location lock is taken, so the lock is the resolved location's.

A hook client before 9.0.0rc18 re-mints at random, without the claim or
the compare. Where it re-mints first, a client of this release that
re-mints the checkout next finds its token, writes nothing and posts a
fresh capture: one checkout, whichever round the store records first.
Where it re-mints second, it renames over this release's re-mint
without reading it, and its round registers a second checkout and asks.
The store cannot tell that token for the checkout's: it names nothing,
and reading a capture's token as the checkout's because the checkout
records a re-mint of it would take a copy of the line put at the
checkout's old path, on a reused inode number, for the checkout. A
daemon before 9.0.0rc18 records every re-mint answer as it did: a
client's `skipped:contended` takes the checkout out of superseded there,
as a failed write does, so it is not asked to re-mint again, and an
`exists` answer's token is recorded as the checkout's, whichever it is.

The store may still miss a re-mint: a crash between the in-process
write and the commit, or an exchange that ends after the client wrote
the token. The re-mint is the last question a resolution asks and the
round that answers it settles while the store stands still; a post that
fails, or a store changed between the rounds so that the answering
round asks again, ends one there. The token then found at the
checkout's object is one the store never recorded, and
`checkout_token.succeeds` reads it as the checkout's own re-mint,
whether the store records the token as current or superseded: witness O
without birth time, a view's liveness and B take it (`continuity`
returns `remint`, the rule reads `object+remint`), and the sighting
records it. In rung 2 such a checkout yields to a later record at the
object that birth time continues or that records the token found, and
to no other, so of two records of one git directory (as a reader before
9.0.0rc18 leaves them after missing a re-mint) the one that records the
token found is resolved. A
token not minted from that lineage (a fresh one, one planted without
knowledge of the recorded token, the same token re-minted in another
git directory, as a copy that carried it is) passes with probability
2^-65, so a fresh clone on the freed inode number (E15), a re-clone at
the old path and a copied tree are refused as before. The link has no
key: whoever knows the recorded token and can stat the git directory
can make a token that passes, which for a superseded token decides at
once where planting the token itself leaves the object to the last
HEAD. A key the hook client held would close nothing: whoever can write
a git directory runs code as its owner through git's hooks. A re-mint
made before 9.0.0rc18 names nothing. A superseded checkout's git
directory holding a token it does not name (a hook client before
9.0.0rc14 re-mints so after the final reply) is left to the last HEAD,
then the init stamps, so it is the checkout's until that commit is
pruned (a rebase alone keeps it in the reflog for weeks); and a
superseded checkout's git directory holding no token is not the
checkout, since a re-mint never removes one (ENG-193).

A read is `present`, `absent`, `malformed` or `unreadable`. A write is
`written`, `exists` (a token was there, never replaced; for a re-mint
naming its lineage, any token in place but the one it replaces, or
for a declaration's, another re-mint of that lineage),
`malformed` (a file that is no token, left as it is), `skipped:bare`,
`skipped:foreign_owner` (another OS user owns the git directory),
`skipped:policy` (`write_token = false`), `skipped:contended` (a
re-mint's claim stayed other re-mints' through the wait; the checkout
stays superseded), `failed:claim_blocked` (no regular file at the
claim's name; nothing waited for), `failed:readonly` (EACCES,
EPERM, EROFS) or `failed:io`. A skipped or failed write is named in the
first-sight line (L1, L2). A checkout's `token_status` also reads
`superseded` when the migration registered it with a token its history
supersedes; its next sighting re-mints, and the written token clears the
status.

### The project file

`bettermemory.toml`, written by `bettermemory project init` and by nothing
else (`project_file.write`), for the user to commit:

```toml
[project]
id = "bmp_0XNK4RY1ZCMBN31P1J2EN2STQP"
name = "app"
boundary = true            # optional
```

The id is `bmp_` and 26 random Crockford base-32 characters and decides;
`name` is for display, and the directory's name when absent. The nearest
file at the cwd or an ancestor names the session's project: at a
repository's root it binds the repository's project and travels with
every clone; below the root it names a sub-project; above the root it is
a workspace around repositories; in a plain folder it makes a folder
project.

A linked worktree inside its main checkout (`.claude/worktrees/<name>`)
meets the main checkout's file above its own root. That file is the
repository's, not a workspace (`Location.main_file`, ENG-441):

- It binds the project the two checkouts share, whichever is seen first
  (`_bind_main_file`): the main checkout's where that is known
  (`_main_checkout`), else the worktree's. It never puts another project
  in front of the worktree. A worktree in the file's project reads it as
  its own. One split off with `project new`, or in a repository started
  with a copy of another's file, reads nothing through it.
- A worktree goes with its main checkout, wherever `project new` or
  `project join` put that one (`_store_project`). Its own file, where it
  names another project, opens a question and moves nothing.
- With the main checkout not known, a new worktree or the main checkout
  itself goes to the repository's own project: the one its file names, or
  one that another checkout is in and that `project new` did not make for
  that checkout alone. A project is the repository's own where a checkout
  of its object store began it and no other repository's checkout is in it
  (`_repositorys`). For the main checkout itself that is also a project
  which every checkout known has left, and after it one that `project new`
  made. Where there is none, it stays with those known: after a join of the
  only checkout known, the whole repository is in the other project.
- A repository whose own file is the first to declare a boundary joins no
  project outside its folder. Its first line names what matched and, unless
  that has a wall of its own, the `project join` that brings it here
  (`_first_sight`). That join takes the whole project, so no worktree is
  left behind and no checkout ends up outside the wall its file asks for
  (`_join_checkout`). A project last seen in that very folder is matched as
  any other is (`_seen_in`): a repository deleted and cloned again at its
  old path goes on with its memories. Where that was only ever used from a
  worktree beside it, the clone starts empty like any other: a recorded git
  directory does not count, since it is the one of the first sight and that
  clone may have moved.
- What a checkout reads is decided by its project and the folders around
  it. After `project join` out of a boundary, the file at its root still
  names the boundary, and no longer decides (`_caller`).
- A path, or an inode number, that a deleted repository left behind makes
  none of its projects this one's (`_of_store`). A worktree split off
  behind a boundary stays behind that one (`_passed_wall`).
- Undoing a merge gives each side the boundary it had (`_walls_back`): a
  project that a merge made a boundary is none any more, and the
  sub-projects that went along come back out, or in.
- A store that an earlier client split in two over this file keeps its two
  projects, and the worktree goes on reading the main checkout's
  (`_split_before`).
- The worktree must have a main working tree. A bare repository cloned as
  `.git` with its worktrees beside it has none, nor has a `.git` whose
  `core.worktree` names another folder (`location.has_main_tree`,
  `Location.main_tree`): the folder's file is then a workspace's, as any
  other's is.
- A file between the two, `<main>/<folder>/bettermemory.toml`, names a
  sub-project of the main checkout, and the worktree is not in it.
- Another repository nested in the main checkout takes that file for its
  workspace, as it does any file above it, so it reads the memories of the
  main checkout and of the repository's worktrees alike. Which folder is
  first used does not change this. `boundary = true` in the nested
  repository's own file keeps it out. Where the nested repository comes
  first, the main checkout is known as a folder project only: its own
  first sight turns that folder checkout into the repository's
  (`_folder_became_repository`), and a worktree inside it seen before that
  joins the same project by the folder's object and file (`_main_folder`,
  rule `main_folder:F+O`).

A file that cannot be used is an error with a reason
(`unreadable`, `evicted`, `not_a_file`, `too_large`, `toml`,
`no_project_table`, `id_missing`, `id_malformed`, `name_malformed`,
`wrong_type`) and a line in the first output. At the root or below, such
a file names no project and the other witnesses decide; above the root it
is treated as a tenant boundary until it is fixed.

`boundary = true` is honoured at every placement: the project the file
binds becomes a tenant, nothing crosses it in either direction, and a
boundary outranks a sub-project's sharing with its parent. The flag is
read before a repository's first match: with a file that declares it and
is bound to no project yet, at the root or at the main checkout's root
around a linked worktree, no known project is a candidate
(`_declares_boundary`), so another clone is not joined and then walled in
with it. That holds for a file the first folder used can show. A flag that
only a folder used later shows is one added to a bound file: it makes the
project a tenant with everything already in it. A flag added
to a bound file is applied at the next sighting, logged and said in the
first output. A flag removed from the file does not lift the boundary:
the first output says the file no longer declares it, and `bettermemory
project init --rebind` in that folder lifts it by binding a fresh file
without the flag.

A repository that comes into a boundary's folder with its project outside
it goes inside with that project, where no other checkout of it was last
seen outside the folder. Where one was (a linked worktree made there of a
repository outside, a checkout joined to a project outside), the project
stays where it is and the session in the boundary: nothing the project
holds is shown there, what was saved there included, and a line in each
session's first output says so and names `bettermemory project new`
(`_across_the_wall`).

### Locations nothing could be read for

A folder whose `.git` file names a git directory that is gone or cannot be
read is one of them: a linked worktree whose repository was moved or
renamed, until `git worktree repair`, or is on a mount that dropped. Its first output says so (`location._lost_git_dir`).

A write at a location nothing could be read for, or deferred, is never
refused and never global. It is homed in a provisional project of its
own, keyed on the machine and the cwd path as a view records it
(`_location_probe.view_path`: each symbolic link and junction resolved,
ENG-155), with a checkout of kind `unresolved` whose `unresolved_json`
records the writing sessions and the project that replaced it. When the same harness session later resolves
that path to a checkout, the provisional project merges into that
checkout's project (one `project_merged` row; the records keep their
home rows). When another session resolves there, or records remain at a
later sighting, a `legacy` question (reason `unresolved_location`) opens
in that checkout; `join` merges, `new` keeps the records as a project of
their own with no live checkout. Until then no surface delivers them, and
health lists them. A process with no machine id homes its writes the same
way, under the machine `<no machine>`, and a later resolution at that
path on any machine finds them.

### The machine

The machine id lives in the state directory (`machine.py`): `machine-id`
holds `bettermemory machine id v1` and 26 random Crockford characters,
and `machine.json` the facts it was minted with: the hardware or machine
id (IOPlatformUUID on macOS through `gethostuuid`, or `ioreg` once per
process where that call is missing; `/etc/machine-id` on Linux;
MachineGuid on Windows), the hostname, and the id
file's own object (device, inode, birth time). Every open compares them.
Where both sides have a hardware id it alone decides; without one, a
different hostname and a different id-file object together mean another
machine. Another machine (a restored laptop, a cloned VM) mints a new id
naming its predecessor, and a `machine_cloned` row precedes any
resolution; a fact that changed on the same machine (a renamed host) is
written back with a `machine_facts_updated` row. Checkouts never re-key
across machines. The store carries its own id under the meta key
`membership_store_id`; at import a machine is keyed by (machine id, store
id), and an import bringing a record that carries this store's id, which
this store never wrote, means the store was copied whole and both copies
wrote: the store takes a new id with a `store_forked` row.

### The tables

Added beside the record tables, folded by the same replay, schema version
unchanged; an earlier build opening the store reads its own tables as
before. Every change is a mutation row of its own kind (`<table>_put`,
`<table>_delete`), MAC'd and chained, so `bettermemory log verify` covers
membership: a planted or edited home, binding or answer reads as
unaccounted.

| Table | Rows |
| --- | --- |
| `machines` | id, facts, predecessor |
| `projects` | id, name, merged_into, provisional reason, parent, tenant, folder, boundary |
| `project_witnesses` | project, commit, arrival order, source, fingerprint; at most 64 per project, the 16 oldest kept |
| `project_blobs` | project, blob, witness; at most 8 per witness |
| `project_remotes` | project, remote key |
| `project_files` | file id, project, evidence |
| `declared_remotes` | remote key, project, principal |
| `checkouts` | id, project, machine, kind (`primary`, `linked`, `bare`, `folder`, `unresolved`), object key, common object key, git directory, token, token status, init stamps, last HEAD, branch, remotes, content manifest, legacy (registered by the migration), retired, `unresolved_json` |
| `checkout_views` | checkout, machine, path, first and last sight |
| `homes` | record id, kind, project, checkout, rule, decided at |
| `proposals` | id, checkout, kind, candidates, evidence, reason, line, state, answer, answered by, signature |
| `standing` | record id, probability, body sha256, source, answered by, answered at: a record's answer to the standing question for its current body (`standing.py`; `standing_put` rows, which a build before rc7 skips) |
| `returned` | record id, via, returned at: a record a write brought back into force that no rules in force has read since (`store_returned.py`, ENG-200; `returned_put` and `returned_delete` rows, written by schema step 2's builds) |
| `device_list` | admin, list, removed: the owner's devices as the device whose key is `admin` signed them, and every key a list of its ever removed |
| `versions` | memory id, version id, parents, the memories a split came from, device, commitment, salt, signature: a version of a memory as a device signed it, with none of its text |
| `forgets` | memory id, at, device, signature: a memory a device forgot, kept for good, which this store may never have held |

`checkouts.unresolved_json` is the one column added to an existing
membership table, by `ALTER TABLE` at open where it is missing. A checkout
unseen for 180 days is retired from health; no rule reads the flag (rung
2 passes over one retired into another record of its git directory, read
from its `checkout_retired` rows, ENG-215). Homes
are indexed by project, so a session's selection is one indexed join and
a merge is one project row.

### The rows

Each is a control row of its own, written whatever the telemetry setting
(`MEMBERSHIP_EVENT_KINDS` in `store_schema.py`):

- `resolution_indeterminate`: nothing could be read at the caller's
  location (L8).
- `resolution_deferred`: an evicted file is being fetched (L9).
- `resolution_session`: a write at a path the daemon cannot read (a
  container client's), homed where the same harness session's latest
  hook resolution stands: that checkout has a view at the path or above
  it (B24). The row names the checkout, the project, the session and the
  path; no provisional project is minted.
- `resolution_joined`: a checkout joined a project, with the witnesses.
- `resolution_new`: a project minted for a checkout no witness named.
- `proposal_opened`: a question opened in a checkout, with its line.
- `proposal_answered`: a question answered, with the principal of the
  declaration or the evidence.
- `checkout_registered`: a checkout seen for the first time.
- `checkout_moved`: a known checkout seen at a new path, the old one gone.
- `checkout_view_added`: a known checkout seen at another path.
- `checkout_rekeyed`: a recorded checkout given a new object (B, or `git
  init` in a folder project).
- `checkout_object_refreshed`: a recorded checkout kept at its device and
  inode number with another birth time (a restore that got the number
  back, decision B20): the stored key takes the birth time read now, so
  the view is live by it afterwards.
- `checkout_retired`: a checkout unseen for 180 days, out of health; or
  one retired into another record of its git directory (`into`, the
  record kept, and `evidence`, the heal or the declaration: ENG-215).
- `token_superseded`: a token history disagrees with, left out of the
  tally.
- `token_reminted`: a checkout's token replaced, with the write's status.
- `remote_declared`: a remote declared a project's for shallow clones.
- `project_minted`: a project created, with its reason.
- `project_merged`: a project folded into another, with the evidence.
- `project_absorbed`: a project merged into the caller's checkout's, naming the checkout and the user's words, by `bettermemory project merge` (through 9.0.0rc19 the agent's `join_project`); `project_unmerged`: a merge undone by `bettermemory project unjoin`.
- `project_file_bound`: a project file id bound to a project.
- `project_reparented`: a part carried to another project by the
  declaration that moved its checkout.
- `machine_cloned`: this state directory found on another machine.
- `machine_facts_updated`: a fact of this machine changed.
- `witness_put`: a commit recorded as a project's witness.
- `witness_released`: a witness dropped at the bound of 64.
- `import_homed`: a record homed by an imported document.
- `recall_suppressed`: a brief or recall that delivered nothing because
  membership held its candidates back, with them and why.
- `membership_migrated`: the migration's run, with its counts and its
  decision per recorded root.
- `store_forked`: the store took a new store id at an import.

`bettermemory project why <id>` prints a record's project, checkout and
rule and every row behind them, including project absorptions and the
rows that undo joins. A project home without a recorded checkout says
`no checkout recorded`. For a record homed at a checkout another
was retired into (ENG-215), the checkout it was written in (its first
home's) and the one it is homed at now, and the rows of every checkout
retired into that one, its `checkout_retired` among them. `project
list` and `project show` name the checkout a retired one was retired
into. Health reports the open questions with
their lines, the provisional and unresolved projects, suppressed recall
turns per checkout, indeterminate and deferred captures, and the
checkouts on this machine with no live view.

### The migration

`membership_migrate.migrate` builds the tables from the store's own
records: every memory, removed memory and episode without a home gets
one, through the store's home rows, and no record row is rewritten. Each
distinct recorded root (`origin.worktree_root`) is probed once, read
only: a capture with the token write off.

- A live root (a repository's top level, or a folder with a project
  file) is resolved by the ladder, which registers its checkout; the
  commits its records recorded that it holds become witnesses. Rule
  `live:<the ladder's rule>`.
- A root that is not live now but is a recorded view of a known checkout
  (an earlier run or a session saw it there) keeps that checkout: `view`.
  A root an earlier run decided otherwise keeps that run's decision.
- A root that is gone, replaced or unreachable takes the first rule that
  answers: `rehome`, a prior view of a live checkout when the log shows
  its records re-homed there; `lineage`, a checkout of the one live
  project holding its records' verified heads, remotes compatible;
  `lineage_cited+same_name`, of the one holding their cited commits under
  the same folder name; `remote`, of the one at its address when no
  compatible one holds a commit it recorded; else `none`, a project of its
  own with no live checkout, `remote_no_live_checkout`, the project
  another gone folder of the same address left, or `ambiguous` when several
  live projects hold its verified heads. The verified heads no live project
  holds and its remotes become that project's evidence.
- **A gone folder's memories go to its main address alone.** The address is
  that of the repository's main remote (`origin`, or where there is none the
  first by name: `Location.main_keys`), the one 8.x read, whatever way it is
  written. A repository that names it beside its own, a fork by its `upstream`
  or an app by the starter it was begun from, takes none of them without a yes,
  whatever commits it holds. Joined by any remote, both showed another
  project's memories without a word, and that is worse than having to ask for
  some of one's own. What 8.x did wrong stays so: another project later given
  the same address has the old one's memories, visibly, and `memory move`, or
  `project new` there, undoes it.
- The ladder keeps the same rule for a repository first opened after the
  migration. At the main address of a project 8.x left
  (`Membership.left_addresses`: every checkout of it is a folder a migration
  found gone, or it has none, its records naming no folder), it joins that one
  on witness A alone, before a project whose history and remotes it shares.
  Anywhere else a shared remote (R) counts for nothing beside another witness
  of a project that holds what 8.x left (`_left_elsewhere`), so a fork holding
  its commits is asked, whether the original is back by then or not. A project
  version 9 has seen at that address since goes before one 8.x left there: a
  clone of the repository is the repository's (`at_address`). One that names
  another remote too may be a fork, or the original with a mirror: where its
  checkouts name other addresses alone (`_away_from`), or a question between
  the two was asked of it at another one (`_told_apart_from`), it doesn't
  count. Otherwise the caller is asked: an answer that the two are separate
  doesn't say which of them the address is.
- Nothing kept apart looks lost. A `legacy` question (reason
  `legacy_no_live_checkout`, line L6) opens for each such project in the live
  checkout that holds the most of its recorded commits, and in one checkout of
  each project that names its address beside its own, that named it before it
  was renamed, or whose folder is away while the migration runs (`_near`). A
  repository known at that very address whose folder is away has the records
  without a question (`_away_at`). One first seen after the migration, or that
  names the address since, gets the same question then, once for each two
  projects (`_tell_left`). It says how many memories there are and the command
  that brings them over, and holds nothing up. A session's start says it; where
  no hook has run in the checkout, the session's first `memory_search` does, in
  a `{"note"}` beside its result (`handlers.search._open_questions`). Once the
  records are in a live project, by an answer or by their own repository's
  return, the other questions about them close (`_close_found`): a later yes
  would merge that project into the asking one.
- A recorded commit is evidence whether it is a full id or an
  abbreviated one (a memory's `verified_commits` carry the short ids
  models write, B19): the repository resolves an abbreviation to the one
  object with that prefix, read from its loose objects and pack indexes,
  or by `git cat-file --batch-check` where that reader is incomplete. An
  ambiguous prefix, or one the repository does not hold, is not held.
  Witness rows carry the full id only.
- A record with no root: no origin is `global:no_origin`. A remote key
  joins the one project carrying it, live or not: the one live carrier
  (`remote_no_root`), else the project the ladder gives the cwd, where the
  repository there has that remote (`cwd:<rule>`; these are homed before
  the others), else the one carrier with no live checkout, decided
  in this run or an earlier one (`remote_no_live_checkout`); with several
  carriers nothing is minted and the record goes to the first minted
  (`remote_ambiguous`), the report naming them all. Only a remote no
  project carries mints a project, named after the repository and
  carrying the key (`remote_no_live_checkout`), so no key is carried by
  two projects the migration minted. Otherwise a cwd inside a recorded
  root, or a view of this machine's checkouts, is that root's checkout
  (`cwd_in_root`, D4), unless the ladder places it in a part or a
  sub-project of the root's project (next bullet). Only a root that still
  says whose the folders below it are counts (`_Run._root_holds`): one
  live now or that cannot be read, or one whose folder is gone while its
  project has a live checkout elsewhere. A folder that stands and is no
  repository any more doesn't: a `git init` undone in the home folder
  would take every memory written outside a repository to a project no
  session opens. A cwd in a live
  repository or folder project takes its resolution (`cwd:<rule>`); else
  `global:outside_repository`.
- D4 gives way to the ladder where a session at the cwd resolves to a
  part or a sub-project of the root's project, the most specific one: the
  record goes where the session does (`cwd:<rule>`, ENG-212). The ladder
  runs there only where the cwd's project files, read from the tables as
  the ladder reads them, can place it so (`_Run._finer_files`):
  - its own file (a folder's, or a repository's at its root) is bound to
    a part of the root's project: a declared part's folder, or one a
    session has seen;
  - a folder's own file is bound to none yet, and the nearest enclosing
    file bound to a project names the root's project or a part of it: the
    ladder makes each unbound file between them a folder project inside
    the next one up, and this one inside the innermost, so a folder
    project first seen at any depth below the root;
  - the cwd is in the repository of the root's checkout, by an object
    the ladder's rungs compare with that checkout's and do not tell
    apart (`_Run._same_repository`): its git directory with the
    checkout's (`object`); its object store with the checkout's object
    store or git directory (`common_object`, a linked worktree inside the
    main working tree among them); its working tree's root with a folder
    checkout's folder (`rekeyed:F+O`, a folder project `git init` turned
    into a repository). And of the files nested between the cwd and the
    repository's root none is bound outside the root's project tree and
    one is bound to none yet or to a part: a sub-project.

  So the root's own folders, a folder whose file is bound outside the
  root's project, a nested file bound so (which would open a question on
  the root's own checkout, asked in every session there), and a
  repository of its own below the root keep D4, and the run resolves
  nothing there. Where the ladder runs and still places the cwd in no
  part (a folder holding a copy of a part's file and other content: the
  file alone asks), every record of the run at that folder keeps D4, and
  so does one below it at no location of its own. The first one's
  resolution leaves the folder as a session's first sight there leaves
  it: a provisional project, a checkout with a view at that folder, and
  an open `one_witness` question naming the part, which `project
  pending`, the health report and `project show` of the part list, and
  which only sessions at that folder are asked, each that one question,
  without birth time too (ENG-219, ladder rung 2). The records after it
  find that view as their root and keep the home it replaced
  (`_Run._d4_home`), with no second resolution; one below it at a
  location of its own (a project file between, or another repository)
  goes through the gate against that home, as before. A later run, like
  a run after a session asked at that folder, finds the view as a root:
  a record written at that folder since, or below it at no location of
  its own, goes to that checkout's project by D4: the provisional
  project while the question is open, the project a session there joins,
  and once it is answered the project its answer gave the checkout.
  Below any root at a location of its own (`_Run._own_below`), the gate
  also reads the cwd against the next root outside that root's
  checkout's views, whether a question about that checkout is open,
  answered or was never asked (ENG-222), so a part of the enclosing
  project declared below the folder keeps its records in a later run
  too, where a session in the part receives them, after the folder's
  question is answered as before it; so does a part of the enclosing
  project declared inside another part's folder.
  A store migrated before this rule keeps its homes, since the migration
  homes only records with none: a record `cwd_in_root` homed in what is
  now a part's folder stays with the enclosing project, whose records a
  part's sessions receive unless the part has a boundary. `project why
  <record>` shows the rule, and `memory move <record> --project <part>`
  moves it.

Every rule is stored with the prefix `migration:`. The run is one store
transaction ending in one `membership_migrated` row; `--dry-run` is the
same transaction rolled back, with the same report. It writes no token
and no file into any repository: a checkout gets its token at its next
sighting, in its caller's namespace, and a checkout found carrying a
token its history supersedes is listed as due one. It is idempotent: a
store with every record homed is not written, and a later run (records
an earlier build wrote meanwhile) homes only those, keeping the decision
an earlier run made for a root that is not live now and resolving a live
root again; a later run that adds records to a project whose question is
open restates the question's counts.

The run reads paths before its transaction, each read bounded, and the
transaction takes the values (`_Run.prefetch`, ENG-156): the probe of
every recorded root and of every rootless record's cwd (one inside a
recorded root as well, whose probe D4's gate and ladder read, ENG-212);
then the liveness of the views the ladder reads for each one found live
and of this machine's checkouts, and side by side with it, in the spelling a
view records, the folders of the declarations that bound a live one's
project file (`Membership.prefetch_declared`, ENG-204); then the probe
of each of those checkouts found live. A release before 9.0.0rc14 stored
the folder `project init` declared below a folder project's root as its
cwd was spelled, through a symbolic link or a junction, and the ladder
resolves a location inside the migration's transaction, where it reads
nothing first. A root or a view on a hung mount reads unreachable, and
a declared folder that does not answer in time matches nothing, without
the store's write lock held. A path the prefetch did not read (a view
the ladder reads that its plan left out, or one a prefetch that failed
part way missed) is read in the transaction, bounded the same way, and a
declared folder it did not read is compared as stored. The repositories'
objects are read in the transaction: the commits a live root's records
recorded and its witnesses' blobs, the commits a gone root's records
name, looked up in the live checkouts, and the HEAD a cwd's resolution in
a repository adds as a witness.

It runs at the first open by an upgraded build (`ensure_migrated`, when a
record has no home): the daemon at its start, under the store's lock and
before it binds its port, logging one line with the totals; `bettermemory
serve`, logged; every CLI command through `cli_context`, with one line on
stderr.
`bettermemory membership import` homes the records its document names
first and runs it after. A store the owner's open hands back without its
key (a copy beside its original, whose key ring stays bound to the
original, opens for reading) is left as it is, and a process with no
machine id logs one line and opens the store as it is; the next open
that holds the key, or has a machine id, migrates. `bettermemory membership migrate
[--dry-run]` opens the store itself and prints the report.

### The switches

`[membership]` in `config.toml`:

- `write_token = true`. False writes the token nowhere (`skipped:policy`);
  every rung works without it, and a moved or copied commit-less checkout,
  which its token would have recognised, is asked about.
- `strict = false`. True asks once where a checkout would join a project
  because it holds the project's commits without its project file or B;
  joins by the project file, a declaration, the same git directory or
  object store, or the project's old path stay silent.

Declarations are the agent's (design 8.8; the owner's ruling of
2026-10-21: nothing in the product waits on a human at a terminal). A
question's line names the command that answers it, which the agent runs:
`bettermemory project answer` with `separate` on the agent's own
judgement (it moves nothing), or with `join` on the user's words, quoted
in `--said`. The quote is logged with the join and not checked, since the
prompts the hook saw (`recall.WORDS`, each session's last twenty per checkout) are
in the daemon's memory alone; the daemon checks the words for a change to
a rule, which comes through a tool. `bettermemory project unjoin` undoes
a merge. Every declaration (`project answer`, `project join`, `project
new`, `project init`, `project merge`, `project unjoin`, `memory move`) runs from any
stdin, an agent's shell included, and logs the OS user. A migration's legacy question is opened only when
its evidence decides something (`membership_records.legacy_asks`: the records'
commits held by more than one compatible live project, or by citation
under the same name); held by citation only under another name, or
through a remote the holder does not carry, the records stay a project
of their own with no question, and a store a candidate before 9.0.0rc6
opened such a question in closes it at its next open
(`membership_migrate.settle_at_open`).

## Module map

The Python files under `src/bettermemory/`, its `handlers/` and
`cli/`. A tool call crosses them in one order, and the map is that
order.

On Windows the daemon's HTTP server uses Winloop through Uvicorn's custom
event-loop factory. This libuv backend keeps accepting after aborted
connections, avoiding CPython's Proactor listener failure on `WinError 64`
without the standard Windows selector loop's socket-count limit. Winloop
is a Windows-only runtime dependency; other platforms keep Uvicorn's
automatic loop selection. The daemon does not change the process-wide
asyncio policy.

**Entry.** `cli/` is the `bettermemory` command, entered through
`_entry.py`, which imports nothing it does not need so a hook process
stays small. With no arguments it runs the stdio shim (`shim.py`): a
real stdio MCP server whose `tools/list` and `tools/call` forward to
the local daemon (`daemon.py`, one process per store on 127.0.0.1 that
owns the store and serves the five tools over streamable HTTP and the
hook bodies under `/api/v1/hook/`), started on first use through the
client in `_daemon_client.py`, which the hook command shares and which
proves the daemon it reaches by the token before it sends anything,
and which starts none while another process holds the store's lock,
waiting for that one instead (`start_and_wait`). A client keeps a
daemon of its own version or a newer one (`_keeps`), and a shim that
finds its store's daemon again at a version other than the one its
session began with logs one warning asking for a restart of the MCP
client, which still holds the first daemon's tools
(`_session_version`);
`cli/daemon_cmd.py` is `up`, `down` and `status`, and
`cli/service_cmd.py` with `service_units.py` writes and loads the
launchd or systemd unit that supervises the daemon. `cli/serve.py` is
the in-process server the shim falls back to when no daemon can be
reached or started; both hand off to `build_server` in `builder.py`, which
instantiates the MCP SDK server and binds the five tools. `server.py`
is a re-export shim kept for callers that import `build_server` from
there. `__main__.py` covers `python -m bettermemory`, and `__init__.py`
gives `__version__`, read from the `_version.py` every build and editable
install writes (it is not tracked), and the package's few top-level
names. `cli/__init__.py` is the command's `main`: it builds the root
parser, has each subcommand module register its subparser in the order
`bettermemory --help` lists them, and dispatches on the command;
`cli/_common.py` holds what the subcommands share.

**The daemon's proof.** `GET /health?nonce=<32 to 128 hex>` answers
`proof`, hex(HMAC-SHA256(token, `bettermemory-health-v1:` + nonce))
under the bearer token in the daemon's state file
(`_daemon_client.health_proof`, which `daemon.build_app` computes);
without a nonce `/health` answers as it always did. A client sends a
fresh nonce (`secrets.token_hex(16)`) and recomputes the proof from the
state file's token (`_daemon_client.proves`): only the process that
wrote the file holds the token, so a reply with the right proof is that
daemon's, and a reply without one is never the daemon's, whatever pid
and store it repeats (since 9.0.0rc14; a daemon from before rc12 offers
none and reads as another listener). Discovery runs it at every lookup
(`identify`, through `_answering`, `wait_for_daemon` and
`ensure_daemon`), and so do `status`, `down`, `doctor` and the service
install. Since 9.0.0rc14 it is run again on every connection that will
carry the token, on that connection, before the token is sent: `post`
opens its own connection, asks the proof on it and sends its request
down the same connection only when the proof holds
(`_proven_connection`; `http.client` with `auto_open` off, so a lost
connection is never silently reopened, and a reply that closes the
connection fails the proof), so a hook pays one more `/health` round
trip per post; the shim's connection pool opens each connection through
`shim._ProvingBackend`, which proves it before the pool's first request
on it, one pool per port and token (`shim._DaemonTransport`), so a
connection only carries the token its listener proved. A connection the
pool keeps is not proven again while it stays open, since its peer
cannot change; after a reset, a timeout, a refused connection or a
close, the next connection is proven before it carries anything. A
listener that does not prove itself fails the connection
(`_daemon_client.NotProven`, `httpcore2.ConnectError` in the shim) with
nothing sent to it but the proof's request: the hook reports it and
exits 0, and the shim finds the daemon again and resends once, or
answers the call with an error when no daemon proves itself. Both
judge the proof's reply by one rule, `_daemon_client.proof_failure`
(status 200, at most `PROOF_REPLY_CAP` bytes, a connection left open, a
JSON `/health` with the proof). The shim's pool replaces httpx2's own
private `_pool` on its transport (`shim._ProvenTransport`); the shim
checks that httpx2 keeps its pool there (`shim._unprovable_httpx2`) and
refuses to start where it does not (`shim.refuse_unprovable_httpx2`),
so a later httpx2 can make the shim fail closed, never send the token
down a pool it did not prove.

**Request.** Every tool handler lives in `handlers/<tool>.py` beside its
`DESC_` description constant: `handlers/search.py`, `handlers/show.py`,
`handlers/write.py`, `handlers/update.py` and `handlers/remove.py`.
`handlers/verify.py` is the verification behind `memory_update(id,
verified=True)`, and `bettermemory memory verify` runs it with evidence
named. Other bodies in the package are the command line's
(`cli/_curate.py`, which builds one `ToolHandlers` for the call and turns
a refusal into one line and exit 2): `handlers/conflicts.py`,
`handlers/acknowledge_miss.py` and `handlers/standing.py` behind
`bettermemory review`, `handlers/questions.py` (an answer to a membership
question, a merge undone) behind `bettermemory project`, and
`handlers/restore.py`, whose trust check `tombstones restore` runs.
`handlers/admin.py`, `handlers/episode.py`, `handlers/episode_write.py`,
`handlers/episode_handoff.py`, `handlers/record_use.py`,
`handlers/scope_toggle.py`, `handlers/tombstones.py`, `handlers/health.py`
and `handlers/rename_scope.py` served the tools the cut to five retired
and are not reached any more; they stay until the native port, which is
compared with them, drops its copies. `handlers/_guard.py` is the guard on a
change to a standing memory, which reads the user's words for it
(`said`) for every door that makes one. `handlers/_shared.py` holds
what all of them reach for (payload validation, use-token settlement,
the turn counter). `handlers/__init__.py` gathers the served tools'
handler functions and `DESC_*` constants; `_handlers.py` reads
them from the package, and `builder._register_tools` takes the
descriptions from `_handlers`.
`_handlers.py` is the facade that wires those functions onto one class.
`identity.py` resolves who is calling and from where (the declared
client, model and transport session, the attested OAuth principal, and
the channel that named the workspace) and publishes the caller for the
request; on the wire path its middleware asks a roots-capable client
where it works, once per connection and again after it says its roots
changed. `session.py` resolves the
per-client `SessionState` for the request (use tokens, the turn
counter), keyed on that caller, and `_response.py` shapes what goes back
on the wire, with the `depends_on` auto-pull's steps in
`_response_depends.py`. `time_utils.py` is cross-cutting.

**Write path.** `handlers/write.py` first lets `policy.py` refuse a
call that passes an escape hatch `[policy]` forbids, then checks
declared claims against the worktree (`claims.py`) and any declared
`supersedes` list. It then runs the gate chain, the gates of
`handlers/write_gates.py`: `credentials.py` (secret-shaped strings; its
`secret_spans` is what the log's query redaction shares), the
control-token check (`control_tokens.py`: a model's chat-template
delimiters, which `memory_update` runs too, and
which `refuse_control_tokens` runs over the free-text arguments beside
a body and `security scan` over what the store holds; text kept rather
than refused, the user's quoted words and an event row's free-text fields
(`events.NAMED_EVENT_FIELDS`) among it, is written with each token by its
bare name by `defang_control_tokens`, a path, an id or a declared name
is kept as given because the store compares it, and every tool reply,
refusal and hook text names a token where it is sent (`named_tokens`),
ENG-189), the
capture gates on a capture write (the rules in `durability.py`, and a
body an undo reverted before), `durability.py` (structural durability),
the user-claim check, `scope_match.py` (scope mismatch against the
caller's repo), and duplicate and tombstone dedup.
`handlers/write_settle.py` then settles what the body bears on: the memory
whose `key:` slot it takes, what it replaces or disagrees with on a value
(`supersession.py`), and the rules it is the opposite of
(`opposition.py`), among the memories that apply where the caller stands.
`review.py` decides on that and the three scores the call carries. The
commit checks under the write lock that nothing changed since the decision
was read that bears on it, and the write is decided again when something did
(`Overtaken`): a memory stored since that the readers above make nothing of
leaves it standing, any other change does not. The writes of one process
take turns, and the last try holds the write lock from its first read, so
no write is overtaken without end. A cue-less divergence is
filed in the conflicts queue (`conflicts.py`). A write that passes lands
in `store.py` as one signed log row and one table row in one
transaction, with `log.py` signing the row and keeping the chain.
`store.py` is the `Store` class, with its open, its connections and
transactions, the admission readers and the status; it re-exports
what a caller imports from its family and binds the family's method
groups by name: `store_open.py` the steps an open takes once the
file is connected, `store_schema.py` the vocabulary, the table texts,
the errors, the paths a store opens by and the version check, which
`store_versions.py` defines with the rest of the compatibility
contract (ENG-107) and `store_schema.py` re-exports,
`store_steps.py` the numbered schema steps and their runner,
`store_rows.py` the row
codecs and `_apply_mutation`, `store_keys.py` the key checks an open
makes and the key ring's binding, `store_records.py` the record,
standing-answer and tombstone methods, `store_journal.py` the
episode journal, `store_tables.py` verifications, conflicts, imports
and quarantine, `store_membership.py` the membership tables' rows,
`store_events.py` the telemetry rows, the event reads and the log's
refold and verification, `store_provenance.py` the provenance labels
and the trust reads, and `store_index.py` the reads behind search
and the document frequency memo.
`origin.py` stamps where the write happened, in an `Origin`
(`origin_model.py`). It runs git only where the repository git's walk
from the folder reaches is one membership follows
(`gitfile_rule.discovery_refusal`, ENG-193), a walk that stops where
git's does, by git's own test of a git directory
(`gitfile_rule._git_reads`), so an entry git passes over hides no
pointer above it; at a refused entry the origin is that of a folder
outside any repository. Membership's discovery stops by the same test
(`gitfile_rule.judge`, and the folder itself in `location_git._discover`),
so the two walks stop at one entry, and they part only where membership
refuses what it stops at. Both probe the directories git's discovery
does (`githead.probed`): below each `GIT_CEILING_DIRECTORIES` entry as git
resolves it through its links (unless it follows an empty entry), and up
to a filesystem boundary unless `GIT_DISCOVERY_ACROSS_FILESYSTEM` reads
true as git reads a boolean (`githead.across_filesystems`); a value git
dies on leaves the capture INDETERMINATE, as git then reads no repository
anywhere (ENG-232: membership compared a ceiling as written and read any
value but the empty one as true, so a session below a dotfiles
repository at a home a link names, `GIT_CEILING_DIRECTORIES=$HOME`, was
placed in that repository's project, its brief and search delivering its
records and its writes homed there, where git found no repository). With
the variable set the per-prompt signature resolves each entry, an
`lstat` per component of its path. Membership passes over a refused entry and
goes on upward, so at a plant inside the user's own checkout (a
vendored folder whose `.git` file names another checkout) it places the
folder in the enclosing checkout, while git's walk, and the origin with
it, stops at the plant: a record written there is homed in the checkout
with no origin repository or toplevel and declares no claims. For
membership the test reads no placeholder `HEAD` (design 3.1, D19): one
passes by its presence, where git fetches and reads it, and a `HEAD` git
wrote passes either way; the walk's other small files (a `.git` file, a
`commondir`, a worktree's `gitdir`, the config the rule reads) are read
as they are, as membership read them before. Under the capture's
signature the walk takes each `HEAD` by its presence and the signature
tests the bytes it reads by git's rule (`location.signature`), so a
prompt reads `HEAD` once. Git's test checks `$GIT_OBJECT_DIRECTORY` in
place of a folder's `objects` where that is set; no git the package
runs is given it (`_git.SCRUBBED_ENV`), so git's walk, the origin's and
membership's each test a folder's own `objects`. A write or an episode
whose origin follows a `.git` file to a git directory kept apart that no
record names the folder for resolves its caller, whose capture makes
the record, and captures the origin again (`origin.follow_unsettled`).
No capture of such a follow is kept, so where the state directory
refuses the record every capture there runs git: four processes, 37 ms
against 0.6 ms for a kept capture on the author's machine.

**Read path.** `handlers/search.py` and `handlers/show.py` read the
pool the store's FTS5 index draws (`handlers.search.resolve_search_pool`),
each noting in the log when another session changed what it showed while
it ran (`handlers/sight.py`), into `search.py`, the ranker, with `expansion.py` kept for the retrieval
bench's expansion arm. `search.py` re-exports its family: the tokenizer
and the text the index stores (`search_lexicon.py`), the keyword and
BM25 scorers it fuses (`search_bm25.py`), the conversational lane's
temporal reading and the per-hit labels (`search_lane.py`), write-time
dedup (`search_dedup.py`) and the query-side steps (`search_steps.py`).
Ranking is drift-independent; `verify.py` then annotates each hit with
the staleness verdict from path, commit and calendar drift (path drift
in `verify_anchoring.py`, with its body-candidate pass in
`path_drift_steps.py`, over the candidates `verify_candidates.py`
extracts; a cited file that is absent counts as missing when the index
holds it, or HEAD or one of the 511 commits nearest behind it did, which
`path_history.py` reads from the object files, and otherwise as a path
that names nothing here, but where no repository answers its folder does:
absent from an existing folder is missing; a file name alone counts only
where the repository says that its root held it and no other file has the
name; the calendar leg in `verify_status.py`; the commit-drift
count's bases in `verify_basis.py`; a claim
window's patch over the commits whose blobs a partial clone holds, the
rest counted per file, in `origin_patch.py`; every git `origin.py` runs
reads the history as its objects hold it, past the repository's replace
refs, grafts file and commit-graph, and past what its config,
`.gitmodules` and attribute files set that could hide a change (a root
commit's diff, a rename, a binary file's or a gitlink's change, an
output encoding, a missing order file; the pins are
`origin_history.AS_STORED_ENV`, `AS_STORED_CONFIG`, `AS_STORED_DIFF`
and `AS_STORED_PATHS`), reads git's output from its bytes with every
carriage return kept (`_git.run_git`), declines a read with a line its
format did not print (`origin_history.read_lines`), reads no patch
whose blobs sum past `origin_patch.MAX_PATCH_STREAM_BYTES`, and reads
no count behind a shallow
file's cut, `origin_history.cuts`: there the count is omitted, never a
measured 0, and a history that applies and was not read, for that or
another cause, reads unread, never fresh, `origin_history.HistoryUnread`),
with
`symbols.py` for advisory symbol citations, and
the store's `trust_rows` supplies the provenance label and this host's
stamp. The warm daemon's caches sit on this path and keep every answer
bit-identical: `origin.py` keeps the captured origin per directory for
ten minutes under a signature of the repository's HEAD bytes, config
and environment, validated on every lookup (`origin_gitfiles.py` reads
the config, the index's `.gitmodules` entry and the file signatures
those memos key on, and `origin_remote.py` parses the remote URL);
`_response.py` and `origin.py` memoise the commit-drift work per
repository root and commit HEAD names, which `githead.py`
reads from the repository files without a git process (`origin_history.py`
keeps the whole-history author dates `origin_dates.py` reads, which a
moved head extends with the commits it adds); `search.py`
memoises the token streams per body and scopes. Every cache registers
its clearer with `_caches.py`, and `_caches.clear_all` empties them.

**Telemetry.** `events.py` is the recorder every handler records
through; each event is a row of the store's log. `audit.py` and
`attribution.py` turn the rows into silent-miss and use telemetry;
`eval.py` computes the effectiveness rates (`cli/eval.py`), with its
model in `eval_model.py`, the walk and the counts behind the rates in
`eval_rates.py` and its renderers in `eval_render.py`; `health.py` is
the rollup `bettermemory health` prints (`cli/health_cmd.py`),
with its report model in `health_model.py`, the event-log arithmetic in
`health_stats.py`, the recommendations it distills in
`health_recommend.py` and its renderers in `health_render.py`.

**Hooks.** `bettermemory hook session-start|stop|prompt|pre-tool` runs the
standard-library client in `_daemon_client.py`, which posts the hook's
payload to the daemon, and `daemon.py` serves the three bodies at
`/api/v1/hook/`. After authentication and the body-size cap, `_json_body`
treats malformed, over-deep or non-object JSON as an empty payload, so
the endpoint still answers in its hook's JSON shape. Two parts of the
client live apart, on the standard
library alone like it: the namespace probe every post carries
(`_location_probe.py`, design 8.1), and the stores a hook refuses
before it starts a daemon, a store inside a backup bundle or one a
restore holds or did not finish (`_store_refusal.py`). `hook.py` is
the Stop body: the turn audit and
settlement. The audit reads the turn the payload's `prompt_id` names,
and no other (`transcript.py`: the user rows carrying that `promptId`,
read from the end of the file one 1 MiB chunk at a time, 64 MiB at
most; the newest user row's turn when the payload names none). Its
prompt is the owner's text of the turn's newest row the definition
accepts; a turn with none records `turn_audited` with verdict
`no_signal` and reason `no_owner_prompt` and probes and settles
nothing, and a turn the walk cannot decide within the budget records
nothing. The reply is the payload's `last_assistant_message`, else the
turn's newest assistant text after its prompt, else none; the row
carries `prompt_id`, `rule` and `reply_source` (`payload`, `tail`, or
`interrupted` for a turn the owner interrupted, which the next Stop
audits from the previous audit's row on), and since 9.0.0rc14
`settled_count`, the memories the turn's audit settled as used (its
retrievals and the shown pointers its reply used; zero for an
interrupted turn, whose pointers stay pending). The Stop records the row
after those settlements and before the interrupted turns' walk.
`recall.py` is the recall surface, the session brief and the prompt
recall, and re-exports its family: the per-session state and cooldown
(`recall_state.py`), the caller's admission (`recall_admission.py`),
what the brief shows (`brief_select.py`) and how it prints
(`brief_text.py`), the pieces of its selection, the compact signal's
reads and the orphan notice (`recall_brief.py`), the prompt recall's
steps that read the log, probe and record its rows (`recall_prompt.py`),
the opening a session missed (`recall_opening.py`),
the probe both hooks run with the Stop's settlement
(`recall_settle.py`) and what a hook endpoint answers
(`recall_result.py`);
`standing.py` says what is standing, `rules.py` what is shown as a rule,
`lifetimes.py` how long a memory comes up by itself and `in_force.py`
what is in force at delivery;
`owner_prompt.py` is the one definition of an owner prompt; `verdict.py`
is the memoised verdict `memory_show` reads. The bodies run in the
daemon but outside the MCP request path, so they read the store rather
than a session's state. They join the conversation's tool rows by the
harness session stamp, the worktree bridge when nothing carries it
(`sessions.py`, whose join anchors the disabled-scope replay too).
A session that starts spawns a server stamped with its own id, so a
server stamped with another id is another session's, whether that one is
over or open beside it, and never joins. Claude Code names a running
conversation anew on /clear, /resume and a fork while the server keeps
the id it was spawned with, and only then may the bridge take such a
server as this window's own: the SessionStart's `source` says so, on its
`session_brief` row or, when it showed no brief, on a `segment_opened`
row, which a resume and a fork leave for this alone. The other id's
hooks must have gone quiet before that start (`sessions.runs_beside`,
which the eval's surfaces section reads a stamp by too), and what the
server did before it is the older conversation's and counts as nothing
seen here. A hook's log window is led by that row when it is older
(`sessions.join_window`). Its costs: when another window in the same
checkout is in a turn that began before a /clear, the two servers look
alike until that window's next hook row, so the bridge sets both aside
once both have written since the clear (a missed join) and takes the
other window's while it alone has (a foreign join); and a server that
stamps no id is still joined by its checkout.
`recall_counters.py` and `recall_review.py` are the surface's
measurement: the eval's surfaces section and `bettermemory recall
review` and `recall grade` (`cli/recall_cmd.py`).

**The write's decision and session capture.** `review.py` holds the three
questions, the thresholds, the answers' parser and the pure decision, with
`handlers/write.py` as the daemon's side of it (the `review_issued` row,
the refusals and the commit), `handlers/write_settle.py` as what the
store settles by itself, `handlers/standing_review.py` as the same check
on an update that makes a rule, and
`review_samples.py` and `review_counters.py` as its grading surface
(`cli/review_cmd.py`, which also carries `review conflicts`, `misses` and
`standing`). `capture.py` is session capture's bar, its
instruction and its batches on the log; `capture_hook.py` is the Stop
endpoint's capture half, when a turn end asks the chat model to save
the stretch since its last capture and how the batch settles;
`capture_review.py` is `bettermemory
capture` (`cli/capture_cmd.py`): review, undo, sample and grade.

**Membership.** `membership.py` is the model: the `Membership` class
over the store, with `why`, and its family, whose records, lines and
rows it re-exports and whose method groups it binds by name:
`membership_resolve.py` the ladder, `membership_declare.py` the
declarations and the writes made where nothing could be read,
`membership_lines.py` the questions' lines, `membership_records.py` the
records, `relation` and the surface table, `membership_rows.py` their
table rows, `membership_queries.py` run-state and anchoring, homes and
health, and `membership_portable.py` export and import. `location.py`
captures where a caller stands, from files, and resolves it under a
per-location lock, and `location_git.py` holds its readers: git's
discovery and remotes, the `Capture` model and its token codec, the
HEAD, ref and manifest readers and the history reader,
`location_reads.py` the bounded reads of recorded paths (a view's
liveness, a root's probe; ENG-156), `location_stamps.py` a git
directory's init stamps (amendment A2, ENG-215), and
`location_witness.py` the
witness exchange's messages (design 8.7); `gitfile_rule.py` is the rule
a `.git` entry is followed by (ENG-158, ENG-206), which discovery,
`githead.py` and the origin family read alike (ENG-193), and
`gitconfig.py` the config reader it reads through;
`_git.py` is the one way the package runs git (`run_git`), for
`location.py` and `origin.py` alike;
`gitobjects.py` reads commits and blobs from the repository's object
files; `checkout_token.py` and `project_file.py` read and write the two
files; `machine.py` is the machine id and the store id; `admission.py`
holds one request's admissions; `membership_migrate.py` is the
migration; `declare.py` opens the model a declaration runs on, for the
CLI's declarations. `cli/project_cmd.py`,
`cli/memory_move_cmd.py` and
`cli/membership_cmd.py` are the commands.

**Offline.** `migrate_v8.py` reads an 8.x directory through the frozen
readers in `v8.py` and writes the store; `mirror.py` writes the store
back out as that directory, with `_frontmatter.py` as the markdown
codec and `mirror_format.py` holding the v8 file names and frontmatter
it writes, which the migration shares, so the mirror imports neither v8
module and stays when they go; `rollback.py` removes one actor's writes and leaves everyone
else's; `init.py` and `_install_hints.py` are client onboarding. Their
commands are `cli/migrate.py`, `cli/export.py` (the JSON export and
`--mirror`), `cli/rollback.py` and `cli/init.py`. The store's own
upkeep is `key_lifecycle.py`, the key ring's lifecycle (`key show`,
`export`, `import`, `adopt` and `rotate` in `cli/key_cmd.py`, and `log
accept-history`), and the commands `cli/tombstones.py` (list, restore
and prune), `cli/episodes.py` (list and prune), `cli/rename_scope.py`
(a scope renamed across the store) and `cli/index_cmd.py` (`index
rebuild`). `cli/try_cmd.py` is `bettermemory try`, a demo of the
staleness verdict in a temporary store of its own.

**Operations.** The commands an operator runs, every one of them
read-only except a restore and `backup unlock`. `backup.py` is
`bettermemory backup` (`cli/backup_cmd.py`): the bundle, its signed
manifest, its verification on a private copy and the restore, which
appends a signed `store_restored` row to the restored log;
`backup_create.py`, `backup_verify.py` and `backup_restore.py` hold the
steps that fill a bundle, the checks a verification runs and the plan a
restore reads before it changes anything.
`restore_lock.py` is the restore lock, on the store's directory, which a
restore holds for its length, every writing open takes shared in
`store._connect` and every read-only open takes shared until it closes
(on Windows the store file held open instead), and the record a restore
that did not finish leaves, which `backup unlock` removes;
`restore_aside.py` is that command, and what such a restore moved aside,
which it puts back when no store stands in its place.
`restore_rows.py` is the restore record beside the head and the
`store_restored` rows its entries still lack, which the restore and the
owner's open append while no record row stands after the restore, and
withhold (`row_withheld`, naming the row that decided it) once one does,
or where the file is not the history the restore put in place; a
withheld entry is placed again once that row is gone. `audit_export.py` and `anchor.py` are
`log export` and `log anchor` and the anchors `log verify --anchor`
checks (`cli/log_cmd.py`). `history.py` is `memory history`
(`cli/memory_move_cmd.py`), and `cli/stats_cmd.py` the usage report.
`doctor.py` is `bettermemory doctor` (`cli/doctor_cmd.py`), with the
checks' statuses, findings and verdicts in `doctor_model.py` and the
store, restore and index checks in `doctor_store.py`. `posture.py`
(with its last check, Claude Code's sandbox settings, and the findings'
type in `posture_sandbox.py`), `sandbox_settings.py` and `secret_scan.py`
are `security audit`, `security sandbox` and `security scan`
(`cli/security_cmd.py`).
`cli/config_cmd.py` is `config path`, `show` and `check`, and
`cli/completion_cmd.py` prints the shell completion it builds from the
parser.

**Leaves.** `models.py` (Pydantic models, enums, ULIDs), `config.py`
(config loading and the store-directory rule, with the section builders
in `config_sections.py`), `managed.py` (the
organisation-managed config's fixed location, a file or on Windows a
registry value, and its reader), `prompts.py` (the
system-prompt addendum), `_fsutil.py` (atomic writes and owner-only
directories), `githead.py` (HEAD and the ref it names, read from the
repository files), `_paths.py` (whether one recorded path lies at or
below another), `claude_paths.py` (where Claude Code keeps its files on
this host, the one answer `init`, `doctor`, `posture` and
`sandbox_settings` read, and the transcripts directory `recall_review`
and `review_samples` read) and `_caches.py` (the cache registry). Nothing
in this group imports a handler or the store, and
a new cross-cutting concept belongs here, not in a cycle.

## Storage

One SQLite file per store, `memory.sqlite` in the store directory
(`store.py`). The tables hold the records: `memories`,
`memory_links` (each memory's links, folded with it), `tombstones`,
`episodes`, `conflicts`, `verifications` (this host's stamps),
`quarantine` and `imports`, plus the FTS5 table and triggers the 8.x
index used, kept verbatim so the candidate query returns the same ids
in the same order. Every one of those tables is the fold of the `log`
table: a mutation is appended to the log first, signed, and applied to
its table in the same transaction, and every telemetry event is a log
row too. A row of the log carries a sequence number, a timestamp, a
kind, a session, a JSON payload and an HMAC-SHA256 over all of them plus
the MAC of the row before it. The key is 32 random bytes under the user
config directory (`keys/<store_id>.key`), never in the store; the store
holds the key's fingerprint, a head checkpoint beside the key
(`<store_id>.head`) records the last row written, the origin anchor
(`<store_id>.origin`) the first row this machine signed, and the binding
(`<store_id>.path`) the one store file the key ring belongs to
(Provenance, above). Every record row carries the MAC of the
log row that produced it, which is what the provenance label reads. The
membership tables (the section above), the `standing` table among them,
are folded by the same log.

What a crash keeps. A write commits, and only then is the head
checkpoint moved: written to a temporary file, `fsync`ed, renamed over
the old one, and the directory `fsync`ed. Since 9.0.0rc20 the writing
connection runs WAL with `PRAGMA synchronous = FULL` (ENG-328), so each
COMMIT syncs the WAL before it returns, and the head never names a row
that a power loss or an OS crash can take back: after one, `log verify`
reads such a store as `ok`, at most with the head one write behind if
the crash came between the two. Before it the connection was `NORMAL`,
which leaves the WAL unsynced until a checkpoint, and a lost OS cache
could leave the head naming a row the log no longer held, read as
`tampered` (a deleted tail). What is not promised: every sync here is a
plain `fsync`. On macOS that does not force the drive's own cache
(neither `F_FULLFSYNC` nor `PRAGMA fullfsync` is used), so a drive that
loses or reorders its cache on power loss is outside the promise, the
same level the head file and the key ring already have. On a file system
without WAL the store runs a rollback journal, where the commit point is
the journal's removal: that SQLite syncs into its directory only at
`synchronous = EXTRA`, so the connection is set to that there.

A step that fails takes back all it wrote and nothing else. The outermost
call owns the transaction and each call inside it is a savepoint, the
membership model's too, so a caller that catches a failure and goes on
commits no part of what failed. An error that made SQLite end the whole
transaction ends the caller's as well: every later write in it is refused.

The `meta` table also says which builds may read and write the store
(ENG-107; CONTRIBUTING.md has the contract): `schema_version`, the major
line's format; `schema_revision`, what the store holds within it;
`min_reader_revision` and `min_writer_revision`, the lowest revisions that
may read and write it; and `engine_version`, the newest build that opened it
to write. Every open checks them (`store_versions.check_versions`, which
`store_versions.py` holds and `store_schema` re-exports, one call in
`Store.open` after the store id and the schema version have passed). A
build below the reader minimum refuses the store with `StoreVersionError`.
A build below the writer minimum opens it for reading only: the connection
is set `PRAGMA query_only`, so every write, `BEGIN IMMEDIATE` included,
fails with SQLite's `attempt to write a readonly database` as on read-only
media, and the owner's open goes on as a reader's (no rekey, no key ring
claim, no origin anchor), with one warning per process. A tool's read
on such a store resolves its caller in a transaction rolled back at its
end (`store_versions.writes_rolled_back`, from
`handlers/_shared.caller_anchoring`), with the checkout token's write
off, so the membership rows and events a resolution writes are never
kept, and a write through a tool is refused in words
(`_handlers._read_only`). Otherwise the
store's schema steps run (`store_steps.run_steps`): `STEPS` numbers every
change to the schema within the major, and the owner's open applies each
step above `schema_revision` in order, recording its number, raising the
minimums to the step's own and listing it in `meta`'s `schema_steps`.
Step 1 is the additive step of decision D9 (`_add_membership_tables`),
recorded in a `BEGIN IMMEDIATE` of its own after it runs. Step 2
(ENG-200, `_add_returned_marks`) is additive too: it adds the
`returned` table and a `returned_backfill` key to `meta`, and raises the
writer minimum to 2, since every write must keep the marks up. The key
leaves the backfill to the owner's open, which holds the store's key
(`store_returned.ensure_backfilled`, from the daemon's start and the
CLI's open): it puts back the link index rows an earlier build's
restore left out, marks each record an earlier build brought back, and
deletes the key, in one transaction; one that fails is logged and the
key stays for the next open. Step 3 (ENG-215, `_add_proposals_index`)
is additive and adds `proposals_by_state`, the index of the questions by
state and kind every sighting reads; a revision 2 build never reads it
and SQLite keeps it up under that build's writes, so the minimums stay
at 1 and 2, and that build's admission admits it as a plain index on
columns. Only the step and `Store.create` add it, not every open, so a
reader's open of a store at revision 2 reads the questions by a walk of
the table. Step 6 (`_add_session_index`) adds `log_by_session`, the
log's rows by session and sequence number, on the same terms: a
session's recall state is rebuilt through it, and a store without it
reads those rows by a walk of the kind index. Step 8 adds the last three
tables above, for sync between one owner's devices. Only the native build
writes them; both fold them, both refuse a memory `forgets` names, and
both take a memory's `versions` away with it when it is forgotten. They
are empty until a device is paired, so the minimums stay at 1 and 5 until
then. A step that is not additive runs under the write lock after `backup.create_backup` has
written a bundle of the store as it stands (its snapshot reads through
its own read-only connection, which sees the store before the step) and
`backup.verify_bundle` has read it `ok`, or `unverifiable` when the
store's key is not held, and is applied and recorded in that one
transaction, so a crash leaves the store as it was and the bundle beside
it. A reader's open runs no step; while such a step is pending it sets
`PRAGMA query_only` and reads the store as it stands, which is how
`backup verify` and `backup restore` under the build that ran the step
read the bundle taken before it. The owner's open then
names this build in `engine_version` when it is the newest, in a
`BEGIN IMMEDIATE` taken only then; a store that cannot be written is left
as it is, and the next writing open records what is missing.

Before any of that, every opener of an existing store file admits it
(`store_admission.admit_store`, ENG-172): `trusted_schema` off, then, the
schema reads held to 2 s of virtual-machine time together and to strings
of at most 16 KiB, its `sqlite_master` checked (`schema_refusal`), each
plain table's columns read (`table_refusal`) and each index the build
never creates read once as SQLite made it (`index_refusal`: one
`index_xinfo` an index, so the reads grow with the indexes, not their
square). Names compare in any case, as SQLite's do. One of this build's
objects must have its text (a plain table, its name; an index SQLite made
for a constraint, its key columns); one it never creates is admitted when
it is what a later build of the major may add without raising
`min_reader_revision` (CONTRIBUTING.md, "Store versions"): a plain table
with no generated column, CHECK, foreign key or default but a literal
(SQLite's grammar, `TRUE`, `FALSE`, hex and exponent numbers included), a
column on one of this build's tables that is `NOT NULL` only with a
default, or an index on columns alone (no expression, no `WHERE`, only
SQLite's own collations) that is not unique on one of this build's tables.
A view, a trigger this build did not write, a virtual table, an index on
an expression or with a `WHERE`, a unique index on one of this build's
tables (the full-text table's shadow tables included), a `NOT NULL` column
with no default that this build's own table text does not have, and any of
its own objects with another text are refused with `StoreRefusedError`:
each runs SQL of the file's choosing on this build's connection, or turns
its writes into losses no one is told of (on a unique index, `INSERT OR
REPLACE` deletes a row, `INSERT OR IGNORE` and FTS5's replace drop one,
and `log verify` then reads the chain as tampered). The admission check is
that boundary for every build, so a later build that adds such an object
raises `min_reader_revision`, and an older build that refuses a file whose
`schema_revision` is above its own says to upgrade: `LaterStoreError`, a
`StoreRefusedError` and a `StoreVersionError`, in `check_versions`' words
when the reader minimum is above its own too, naming what the admission
refused either way. It reads that revision only from a plain `meta` the
table check passes, in a 2 s window of its own and under the same length
limit, and keeps the admission's refusal for a file with no such `meta` or
with a revision at or below its own; an admitted file's `meta`
(`read_store_meta`) is read in a window of its own as well. `doctor` and
the audit read that refusal as a version refusal first: their remedy is
the later build, not moving the file aside.

The search index is spelled by a tokenizer, and the signed log names which
(ENG-100). Each memory row keeps its index text beside its body:
`body_fts` and `scopes_fts`, its body and its space-joined scopes as
`search_lexicon.fts_index_text` spells them, which the FTS5 table indexes, and
the log's `store_created` row, then the `index_rebuilt` row of each
re-spelling, name that spelling by its fingerprint (`meta` keeps a copy, read
only for a log that names none: `store_index.stored_fingerprint`)
(`search_lexicon.tokenizer_fingerprint`: a digest of a probe corpus's spelling,
of every table in `search_lexicon` and of the FTS5 table's definition, so an
edit of a stopword list or a stem exception moves it whatever the probes
spell, and a change to the code moves it only through a probe that
exercises it). A change that moves it is a schema step raising the
store's minimum writer revision (CONTRIBUTING.md), so a build with the
older tokenizer opens the store for reading only and never re-spells it
back. A query matches a row
only while one tokenizer spelled both, so every open compares the
fingerprint with this build's (`store_index.reconciles_tokenizer`, the
decorator on `Store.open`, run once the open has returned the store by
any of its paths). When they differ, the owner's writing open
(`allow_rekey`, on a connection that holds the key and may write)
re-spells the store in one `BEGIN IMMEDIATE` (`store_index.rebuild_index`):
it reads the log's fingerprint again under the lock and stops if another opener got
there first, sets each row's two columns from its body and scopes (only
the rows whose text changes are written), rebuilds the FTS5 table from
them (`'rebuild'`), sets `meta`, and appends one `index_rebuilt` control
row naming why, both fingerprints and the counts. No record changes, and
the fold applies no `index_rebuilt` row. The fold (`store_events.refold`)
spells the index text with this build's tokenizer as it replays, so it
compares a row's `body_fts` and `scopes_fts` only while the log names that
tokenizer, where an edit of the text alone reads as tampering; while
it names another, both columns are left out on both sides, and a
tokenizer change never reads as tampering. The fingerprint is read from
the MAC'd rows, not from `meta`, which nothing signs, so an edit of `meta`
moves neither. `log verify` never covers the FTS5 index itself: an edit
of its shadow tables (a memory taken out of it, or an entry put in for
text no row carries) reads ok there, on this build as on the ones before,
and only `doctor`'s `index` check and `backup verify`'s `index_drift` see
it (`bettermemory index rebuild` repairs it). A rebuild that fails,
whatever it raises (busy, full, or a row it cannot spell, such as scopes
that are not text), is rolled back, logged once a process naming
`bettermemory index rebuild`, and the open goes on. Every other open (read-only,
read-only by its versions, or not the owner's: a worker's `reopen`,
`backup verify`'s copy) re-spells nothing, logs one warning a process
naming both fingerprints, and searches the index as it stands, so a row
the old tokenizer spelled may be missed until the owner's next open, as
a reader's open runs no schema step either. The `index_rebuilt` row is
one of the rows the document frequency memo is keyed on
(`store_index._memory_head`).

A record a later build wrote may carry fields this build's models do not
define; the models read past them (pydantic's `extra='ignore'`). Every
mutation of a memory or a tombstone (`store_rows._apply_mutation`: a put,
a removal, a restore, a forget or a prune) first reads the payload of the
log row each of the record's rows points at (`log_mac`, through
`log_by_mac`) and refuses with `UnknownFieldsError` when it names a field
this build does not define, so an older build never writes such a record
back without the field. The fold replays into a scratch database whose log
is empty, where the check finds nothing, and it reads only the columns
this build's schema gives each table, by name, so a column a later build
added is not compared.

The store resolves to `$BETTERMEMORY_DIR` if set, else
`[storage] directory` in `config.toml` if set, else `./.claude-memory/`
if it exists (unless `[storage] cwd_store = false`), else
`~/.claude-memory/`. `bettermemory config path` prints the directory and
the rule that chose it. An 8.x directory is read by
`bettermemory migrate v8` and written by `bettermemory export --mirror`;
the running server never reads or writes markdown files. The migration
builds a new store in `memory.sqlite.importing/` beside the 8.x files and
renames it to `memory.sqlite` once its import has committed and been
synced (`migrate_v8_staging.py`), so no opener ever finds a store that is
part of one: a run stopped before the rename leaves the folder, which the
next run throws away. The key ring made with the store is bound to the
folder's file until the rename and to the store's name after it. An empty
or half-made `memory.sqlite` that a candidate before 9.0.0rc20 left beside
8.x files is refused by every owner's open, named by `doctor`, and replaced
or filled by the migration (`store_unfinished.py`).

## Tools

Five MCP tools, all registered on every start: `memory_search`,
`memory_show`, `memory_write`, `memory_update` and `memory_remove`.
Signatures, defaults and return shapes: [api.md](api.md), which also has
the place of everything the four tools before them did
([where the four tools went](api.md#where-the-four-tools-went)).

The surface is charged on every turn whether a memory tool is called or
not, so its size is measured: `bench/toolcost` serialises `tools/list`
and the `initialize` reply and records every description, every input
schema and the `instructions` block, in bytes and in characters, in a
dated artifact under `bench/toolcost/results/`. Quote the artifact
rather than any paragraph when they disagree. The 2026-07-26 artifact
in that directory predates 9.0, so it measures 3.29.0's default
surface. It is left as it was.

## CLI

`bettermemory` with no arguments is the MCP server (stdio). It also
provides:

```text
bettermemory try                   # offline staleness demo
bettermemory init --client X       # register with a client (idempotent)
bettermemory health                # the health report
bettermemory tombstones list       # removed memories; restore, prune
bettermemory rename-scope OLD NEW  # rename a scope everywhere
bettermemory rollback --by-actor X # remove one actor's writes
bettermemory episodes list         # the journal 8.x wrote; prune
bettermemory export                # JSON, or --mirror DIR for 8.x files
bettermemory migrate v8            # import an 8.x directory
bettermemory log verify            # audit the hash chain; --anchor FILE
bettermemory log export            # the log as JSON Lines for a SIEM
bettermemory log anchor            # an anchor to keep off this host
bettermemory backup create         # a verified backup bundle; verify, restore
bettermemory stats                 # usage and growth, read-only
bettermemory memory history ID     # every log row behind one record
bettermemory memory verify ID      # say that one memory still holds
bettermemory doctor                # read-only self-check of the install
bettermemory security audit        # file modes, key, sandbox; sandbox, scan
bettermemory config check          # the config's lines; path, show
bettermemory completion bash       # a completion script; zsh, fish
bettermemory eval                  # the three metrics, with CIs
bettermemory review conflicts      # contradictions; misses, standing, samples, grade
bettermemory recall review         # grade what the hooks showed; recall grade
bettermemory capture review        # session capture's batches; undo, sample, grade
bettermemory project list          # projects; show, why, pending, answer, join, unjoin, new, init
bettermemory memory move ID --project P  # re-home one record
bettermemory membership migrate    # build the membership tables; export, import
bettermemory up                    # the local daemon; down, status
bettermemory service install       # a launchd or systemd unit; uninstall, status, print
bettermemory serve                 # the MCP server over stdio, in this process
```

The commands an operator runs (`log export` and `anchor`, `backup`,
`stats`, `memory history`, `doctor`, `security`, `config`, `status
--check`) are read-only, save `backup restore`; each takes `--json` and
documents its exit codes in its `--help`. [api.md](api.md#cli) lists
their flags, and [operations.md](operations.md) is the runbook.

`bettermemory <command> --help` for flags. `hook session-start|stop|prompt|pre-tool`
is the hook command the plugin wires; it posts the hook's payload to the
local daemon (`bettermemory up`, `down`, `status`), which is also what
`bettermemory` with no arguments serves stdio in front of.

## Configuration

`config.toml` lives under platformdirs (`~/Library/Application
Support/bettermemory/` on macOS, `~/.config/bettermemory/` on Linux).
Most installs never edit it. The first command that loads the config
writes it with every setting commented out (`# key = value` under its
`[section]`, `config.DEFAULT_CONFIG`), so the code's defaults apply,
a later release's changed default included, until a line is
uncommented; a file that exists is never rewritten. A setting exists
only where a user or an administrator must decide it; each one, with
the decision it serves:

- `[storage] directory`: where the store lives when the home store will
  not do.
- `[storage] cwd_store = true`: whether a repository's own
  `./.claude-memory/` may become the store (the store-directory rule's
  third step; false skips it, and an organisation pins it false).
- `[behavior] write_supersession = true`: whether a write that says a
  value changed may mark the stored claim superseded on its own (false
  takes that lever away from the writer, SECURITY.md).
- `[behavior] prompt_recall = "project"`: how much memory reaches the
  model unasked at each prompt (`"everywhere"`, `"off"`).
- `[behavior] session_brief = true`: whether a session opens with
  the rules that apply in the project, its current values and a few recent
  memories.
- `[behavior] tombstone_retention_days = 0`: how long `tombstones prune`
  keeps tombstones when no `--older-than` is given (0: the flag is
  required).
- `[scopes] allowed = []`: which scopes a write may carry.
- `[scopes] typo_exceptions = []`: which look-alike scopes are the
  owner's on purpose, so the health check stops flagging them.
- `[policy] forbid_force = false`: whether the agent may skip the
  duplicate gates with `force=true`.
- `[policy] forbid_acknowledge = []`: which gates the agent may not wave
  a write past. The list names acknowledge flags (`credential`,
  `transient`, `scope_mismatch`, `user_claim`, `truncation`) whose
  `acknowledge_<name>=true` refuses the call. The refusal starts
  `policy_refused:` and says whether the switch is managed; since
  9.0.0rc14 it leaves one audit row, a `write` or `update` row with
  `status = "policy_refused"` and the flags, the switches and the
  managed ones (`policy_flags`, `policy_keys`, `policy_managed`),
  recorded with telemetry off too. `forbid_force` and `[storage]
  cwd_store` take only a boolean spelling (a TOML boolean or one of the
  strings below), and `forbid_acknowledge` only known names: anything
  else stops the load. Every other boolean (`write_supersession`,
  `session_brief`, `[telemetry] enabled`, `[security]
  strict_provenance`, `[capture] stop_checkpoint`, `[membership]
  write_token` and `strict`) falls back to its default on an
  unrecognised value, which `config check` reports as a warning.
- `[daemon] port = 7397`: the port when 7397 is taken or barred.
- `[telemetry] enabled = true`: whether usage is measured in the
  store's log (false switches off the measurement rows; the state rows
  the product reads back and the audit rows are recorded either way,
  with only the fields their readers read, `events.STATE_FIELDS`,
  operations.md's "Telemetry and product state").
- `[security] strict_provenance = false`: whether a store from elsewhere
  is trusted as written here (true reads every row in a log segment
  whose key this machine does not hold `unaccounted`; Provenance,
  above).
- `[capture] stop_checkpoint`, `checkpoint_tokens`, `daily_cap`: whether
  the Stop hook asks the model to save what a stretch of the
  conversation established, how long a stretch is, and how many asks a
  day may make.
- `[membership] write_token = true`: whether bettermemory may write its
  checkout token into the user's repositories.
- `[membership] strict = false`: whether a join resting on shared
  history asks first.

Since 9.0.0rc20 eleven `[behavior]` keys are fixed values, not
settings (`config.FIXED_SETTINGS`): `default_max_results` (5),
`recency_boost_half_life_days` (30.0), `conversational` (true),
`search_mode` (`"hybrid"`), `heavily_used_min_applied` (3),
`cold_endorsement_ratio_threshold` (0.0), `verification_stale_days`
(30), `max_content_bytes` (1000000), `max_takeaway_bytes` (4096),
`max_scopes_per_write` (64) and `min_content_tokens` (0). A config.toml
or managed file that still carries one loads; the loader drops the line
unread and logs nothing, a managed line pins nothing, and only
`bettermemory config check` names it, as a note that leaves the exit
code 0, with the fixed value and, when the file's differs, that the
file's value is not used. The fields stay on `BehaviorConfig` for code
that builds a `Config` itself (tests, benches).

A removed key or section
(`full_tool_surface`, `[consolidate]`, `[proposals]` and the rest
`config.py` lists) loads with one logged warning that names it, the
release that removed it and why. It is then ignored. A section written
as anything but a table, a TOML syntax error, or a file that is not
UTF-8 stops the load with a `ValueError` that names the file (`malformed
config in <path>: ...`); a leading byte-order mark is accepted. A
numeric key (`port`, `checkpoint_tokens` and the
rest) takes a TOML integer or float, or a string that reads as one, and
anything else stops the load the same way, a boolean among them since
9.0.0rc19: Python counts `true` as 1, and the loader read it so without
a word. A misspelled section or key is ignored without a word, and a switch
written as anything but a TOML boolean or one of the strings `"true"`,
`"false"`, `"yes"`, `"no"`, `"on"`, `"off"`, `"1"` and `"0"` falls back
to its default the same way (an unknown `prompt_recall`
and a clamped `checkpoint_tokens` log a notice):
`bettermemory config check` reports each, with a did-you-mean, and
`config show` prints every setting in force and where it came from.

**The managed config.** An organisation pins settings in a managed
config with the same sections and keys (`managed.py`): the file
`/Library/Application Support/bettermemory/managed.toml` on macOS and
`/etc/bettermemory/managed.toml` on Linux and every other POSIX system,
and on Windows, since 9.0.0rc13, the `ManagedConfig` value under
`HKEY_LOCAL_MACHINE\SOFTWARE\Policies\bettermemory`
(`managed.MANAGED_REGISTRY`), read through the 64-bit view: a REG_SZ is
the text, a REG_MULTI_SZ its lines joined with newlines, and any other
type, a REG_EXPAND_SZ included, is refused. A key found without its
value, and last written (`QueryInfoKey`) within
`managed._REWRITE_RECENT` seconds, is read again after each pause in
`managed._REWRITE_PAUSES` (half a second in all), the gap a Group Policy
rewrite leaves (`_read_across_rewrite`, since 9.0.0rc14); a key absent
at the first read, or one without its value written earlier, is no
managed config at once, and a write a process already waited out is not
waited for again (`managed._WAITED_OUT`). Nothing under
`%ProgramData%` is read, and no environment variable moves either
source. Cygwin's and MSYS2's Python (`sys.platform` starting `cygwin` or
`msys`) read the Linux path, under a `/` that is a Windows folder:
since 9.0.0rc14 `managed._refuse_planted` refuses the file, failing the
load, when a folder from `/` down to it, or the file, as written or
resolved, lies under a mount `/proc/mounts` lists with the `user`
option (one `/etc/fstab.d/<user>` added) or on one with `noacl`, has a
group or other write bit, or passes `os.access(W_OK)` for this account
(`_planting_reason`, `_writable_by_users`); an unreadable `/proc/mounts`
is a refusal too. The registry text goes through the file's own parse and
refusals, a leading byte-order mark dropped and text holding an
unpaired surrogate refused as the file refuses bytes that are not UTF-8;
errors and reports name it `registry
HKLM\SOFTWARE\Policies\bettermemory\ManagedConfig`. It is read after the
user's file, and every key it sets is pinned: the user's value is
ignored, with one logged notice per key whose value the loader would
not read as the pinned one and is not the code's own default for the
key (`config._restates_pin_or_default`), and a list replaces the user's
whole. Against the pin, the line is read alone by the loader itself
(`_reads_as_pin`, since 9.0.0rc14): it restates the pin only when it
loads, with no refusal, fallback, clamp or lossy coercion, to the pinned
value as loaded, so `"true"` under a pinned `true` draws no notice and
`1` under one does (a boolean reads the integer as its default, a switch
refuses it). That read logs nothing: a context variable collects a note
from each coercion that does not take the line as written (whatever the
logging configuration), and a filter on the `bettermemory.config`
logger keeps their warnings off the log. `config check` and `config
show` ask the same question through `config.line_reads_as_pin`. Against the
default, the value is compared as written (`_restates_default`, a
boolean restating only a boolean), except for a key with a legacy
spelling (`_LEGACY_SPELLINGS`): `[behavior] prompt_recall`, which
3.41.0 to 8.0.0 wrote as `true`, is compared as `_prompt_recall_spelling`
reads it, so `true` (read as `project`) restates the default and a
spelling it does not read still draws the notice. Unknown sections and keys in it are ignored, as in config.toml,
but a top-level value outside a section is an error. It fails closed: a
file that exists but cannot be read, does not parse or holds an invalid
value stops the load with an error naming it. `Config.managed_keys`
records the pinned `section.key` names, which `config show` labels
`managed`. A running daemon reads both files at its start only.

## Limitations

- No encryption at rest. Do not store secrets (a write-time check
  refuses secret-shaped tokens); use disk encryption if you need it.
- Tamper evidence, not tamper protection. A writer who holds the key
  can sign anything; a writer who holds the store file but not the key
  is detected, not stopped. `SECURITY.md` draws the line.
- One host per store. The cross-host lane is not in 9.0. A store
  copied to another machine without its key is rekeyed there: its rows
  keep the labels they arrived with unless `[security]
  strict_provenance` is on, and `log verify` reports it `unverifiable`.
  Moving it back, or copying the file over again, reads as tampering
  (Provenance, above).
- The origin anchor is trust on first use for a store made before
  9.0.0rc12: an edit made before its first writing open under rc12 is
  not caught by the anchor.
- Forgetting covers memories and this store file. An episode's text stays
  on the signed log after its session is pruned, and backups, exports and
  the client's transcripts keep whatever they were given
  ([api.md](api.md#what-a-forget-erases) has the list).
- A ring from before 9.0.0rc13 is bound to a file that carries its
  history, and a byte-for-byte copy taken since the store last wrote
  carries it as the store does: the first owner's open of either binds
  the ring (Provenance, above).
- The restore lock (`restore_lock.py`) is kept by bettermemory's own
  openers: every writing open, every read, and the restore. A process
  that writes the store file through a SQLite connection of its own
  takes no part in it, and nothing holds it off: the restore's probe
  refuses while such a connection has the file open and has read it.
  What it writes is caught as any write without the key is (Tamper
  evidence, above), a row it appends failing its MAC, but by the
  restore only when it lands in the restored file before the restore's
  own `log verify`, which then reads `tampered` and the restore reports
  failed. A connection that opened the file before the probe holds the
  file moved aside but opens `-wal` and `-shm` by name: what it writes,
  or a checkpoint it runs, can corrupt either file or copy the restored
  WAL into the moved-aside one, which no check on the log tells from
  damage. A write after that verify comes after it, and the next `log
  verify` of that file reads it as any write without the key. On a POSIX mount where
  `flock` cannot lock a directory the lock is the restore's record file,
  as on Windows, but a rename there goes through under an open file: a
  connection that opened the store before a restore's swap and had not
  read it at the restore's probe is not seen, since nothing on such a
  mount holds a lock a restore could wait for (a `nolocks` NFS mount
  answers ENOTSUP to SQLite's own locks too, and SQLite's WAL needs
  locks that hold: one host per store, above).
- The store's version keys are only what the file says. `meta` is not
  covered by the log's MACs, so an editor of the file can raise a minimum
  to keep builds out, or lower one. Builds from before the contract
  (9.0.0rc13 and earlier) read none of the revision keys and write a store
  whatever its minimums say. A store opened for reading only by its
  version keeps its key bound, so a write fails with SQLite's
  `attempt to write a readonly database` (which an MCP client receives as
  the SDK's bare tool error), and a daemon whose start-up membership
  migration finds work on it exits.
- One writer at a time. SQLite serialises writers; a second server
  process on the same store waits on the busy timeout rather than
  interleaving.
- Init stamps read within a network client's attribute cache. A cifs
  client reports its own write time for a file it wrote until its
  attribute cache expires (`actimeo`, 1 s by default) and the data is
  flushed; the server's time, which every later read reports, can be
  tens of milliseconds later. A commit-less checkout on such a mount
  that reports no birth time and holds no token, sighted within that
  second of its `git init` and moved afterwards, is asked about rather
  than continued by its init stamps: the stamps recorded are the
  client's. A sighting later than the cache's lifetime records the
  server's times.
