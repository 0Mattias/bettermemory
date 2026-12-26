# Evaluating memory

Published memory benchmarks (LongMemEval, LoCoMo, HaluMem, MemoryArena)
measure retrieval recall: given a query, did the system surface the
relevant stored fact? They leave open whether what a system shows by
itself is of any use to the reply that follows.

bettermemory's log answers that for one store. This document says how it
is counted, which rules the hooks have shown memories by, and how the
integrity benchmark works. Nothing here is part of the program: up to
9.0.0rc19 the `health` and `eval` commands printed reports of this kind,
and they are gone.

## How much of what is shown gets used

Two hooks show memories nobody asked for: the session brief at the start
of a session, and the prompt recall beside a prompt.
`bench/surface_use.py` counts, for each of the two, how many of the
memories it showed were used:

```text
python bench/surface_use.py [--store PATH] [--days 30] [--until TS] [--json]
```

It opens the store read-only and prints counts and the two shares, never
an id, a scope or a word of a memory. For each surface: `shows`, `shown`
(memories, one per id per show), `opened`, `used` and `used_share`, which
is `used` over `shown`.

An open is a `memory_show` of the shown id later in the same
conversation. A use is an applied `use` of it that is not the automatic
fallback and carries an excerpt, which is what the Stop hook writes when
the reply shares words with the memory. Both count use after a show, not
because of it. A row belongs to the conversation by its
`harness_session` stamp, by its own session for the hooks' rows, and
otherwise by the worktree: the conversation whose hook row was the latest
in the row's worktree. When that conversation began with a /clear, a
/resume or a fork, a stamp naming an id whose hooks went quiet before it
is the window's own server under the id it had before, and its row joins
that conversation, as the hooks join it. Rows after a show are read up to
the id's next show in the same conversation, by either surface, or else up
to `--until`, so an open or a use counts once, for the latest show of the
id before it.

Only the Stop hook attests a use, by the words a reply shares with a
memory. A client without that hook has a share of zero, and a reply that
rewords a memory altogether is not counted, so the share is a floor. Few
shows say little: aim for a hundred before drawing a conclusion.

## The rules the hooks show memories by

Every row a hook writes when it shows something carries the `rule` it was
shown by. A reader of a log splits on that, never on a clock.

A clear opens a segment of the conversation: what was shown before it is
no longer in the model's context, and may be shown again. A compact opens
one only on the compaction
marker its transcript holds: a `compact_boundary` row newer than the one
the session's segments last opened on, named as `marker` on the compact's
row. A compact without it is a resume and its row carries
`marker_absent: true`. A later hook (the prompt recall, the Stop, a
SessionStart) that finds a marker stamped within 60 seconds of the
compact opens the segment at the compact and records `segment_opened`
with the `marker` and the compact's moment as `opened_at`, and what was
shown since the compact belongs to it. The 60 seconds bound the
marker's stamp, not the read: a read that finds no marker leaves the
compact a resume and the next read looks again, however late, so the
state rebuilt from the log changes only on rows the log holds. Rows
before rule `rs-v4` opened a segment on every compact SessionStart.

### Rule `rs-v5`: delivery by membership

From rule `rs-v5` (RS-F6) the brief and the prompt recall deliver a
record when membership admits its home for the caller (design 3.5): the
caller's project, decided by its checkout's evidence, where `rs-v4` and
the rules before it compared the record's origin columns with the
caller's repository and worktree. `rs-v4` (RS-F5) ships in the same
candidate and was never live, so a live log goes from `rs-v3` rows to
`rs-v5` rows. Each `session_brief` and `prompt_recall` row from `rs-v5`
carries three keys beside `rule`:

- `checkout`: the caller's checkout id, `null` where its resolution names
  none.
- `membership_rule`: the rule the caller's resolution named (how its
  checkout and project were decided), or, for a caller admitted nothing,
  the outcome: `indeterminate` (nothing could be read), `deferred` (an
  evicted file is being fetched) or `no_resolution` (the resolution
  raised).
- `rc3_admitted`: the ids rc3's rule would have delivered, computed from
  the origin columns, which are still written. For the brief, the
  printed ids rc3's project test admits; for the recall, of the hits
  every other gate passed (relevance, provenance, an open contradiction,
  the segment), those rc3's project test admits under `prompt_recall =
  "project"` and rc3's auto-scope admits under `"everywhere"`, less any
  pointer the render or the cooldown dropped from the delivery. rc3
  delivered nothing to a caller git could not read. The row of a caller
  admitted nothing carries an empty list.

Rows written before `rs-v5` carry none of the three; every reader takes
a row without them as it is.

### Rule `rs-v6`: in force, standing, and every outcome a row

From rule `rs-v6` (RS-F7) the brief and the prompt recall deliver what
is in force: a superseded record yields its slot to its head and the
brief shows no history row (`in_force`); a record homed outside any
project whose scopes name the caller's project is admitted beside the
project's own (`global_named`); the recall holds no hit for its coverage
label and counts no deliveries per segment. The brief is two lists, the
caller's standing records in force and the records the owner's words in
the transcript bear on, eight of each at most, and its `session_brief`
row carries `standing` and `work` (each list's ids), `probe_query` (the
redaction of the probe, as a `prompt_recall` row carries its prompt's)
and `ranked_by` (`probe`, or `recency` when the probe was empty). Every
outcome is a row: a probed owner prompt that delivered nothing writes
`recall_held` with `cause` (`no_signal`, `no_hits`, `every_hit_held`
with the hits and their reasons, `nothing_rendered`, `segment_claimed`);
a shown pointer the segment never settled is written as a `use` with
outcome `unused` when the segment closes; a turn the owner interrupted
gets its `turn_audited` row from the next Stop, with `reply_source`
`interrupted`. `turn_audited` and `search_miss` rows carry `rule` from
`rs-v6`. A row without a rule (one written before its kind carried the
key) is split by the nearest earlier rule-carrying row, which is how
`bench/recall/read_rs_p5.py` and `read_rs_p11.py` read a log that spans
the rules.

### Rule `rs-v7`: the prompt recall without the floor

From rule `rs-v7` (ENG-115) the prompt recall probes the owner's words
however few they are. The audit's content-token floor (fewer than two
unique content words) and its acknowledgment gate ("looks good", "all
done") no longer hold a prompt back, so a `recall_held` row with cause
`no_signal` now means an empty store, an empty prompt or a probe that
ranked nothing. ENG-115 ranked the 12 owner prompts below the floor
since 2026-10-12 that carry a recorded checkout, with the floor bypassed,
and graded their top three blind: 14 of 36 were relevant, 0.39 (Wilson
95% 0.25 to 0.55), against 122 of 300 for prompts above the floor in
Stage A
(`bench/recall/results/eng115-stage1-recall-2026-11-01.json`). The Stop
audit keeps the floor: its miss rule reads the rank-1 coverage label,
which a one-word prompt always scores high. The brief is unchanged.

### Rule `rs-v8`: the rules alone at a resume and at a compaction

From rule `rs-v8` (ENG-115) the session brief is shown at a startup or a
clear alone. As it was first built nothing was shown at a resume or a
compaction, so `session_brief` rows carried only those two sources
and a compaction left a `segment_opened` row; the last two paragraphs say what
changed. ENG-115 Stage 2 replayed 42 session starts over
up to three owner turns each, the brief against no brief, judged blind,
with a 95% bootstrap by session. After a resume or a compaction (21
cases, 19 sessions) the brief read -0.03 (-0.25 to +0.17), below the
+0.25 it had to be able to reach to stay; at a startup it read +0.19
(-0.01 to +0.38) and stays. Over all starts the brief's difference fell
from +0.38 at the first turn to -0.38 at the third, and it fell in both
strata
(`bench/recall/results/eng115-stage2-brief-turns-2026-11-01.json`). The
prompt recall is unchanged.

Decided on December 24, 2026: after a compaction the hook prints the rules
again, the project's and the ones that apply everywhere, and nothing else.
No replay measured this, and it is not a finding of Stage 2.
Stage 2 judged the whole brief, every list together, by the replies to the
prompts that followed, and most of those prompts had nothing to do with a
rule. It did not ask whether a session still follows a rule once the text
that stated it is compacted away. Two testers of 9.0.0 looked at that and
found that it cannot. In the runs one of them counted, the rules came back
at a clear in 5 of 5 and at a compaction in 0 of 6, and after the
compaction the prompt recall brought a rule back when the prompt shared a
word with it (9 of 9) and never when the rule applied and no useful word
was shared (0 of 9). A rule is the one kind the owner asked to
have in force throughout, so it is printed again, also where the segment
has shown it. The current values and the recent memories stay out,
as Stage 2 decided. It shipped together with rule
`rs-v9` below, so no `rs-v8` row of `session_brief` has
`source: "compact"`, and the rows that have it tell themselves apart:
their `work` list is always empty. A compaction with no rule to print still
leaves its `segment_opened` row.

Decided on December 25, 2026, and not measured either: a resume prints the
rules as a compaction does. A session is picked up days after it was left, and
a rule saved or changed meanwhile did not reach it. Claude Code runs the
SessionStart hooks again at a resume so that they can bring such things up to
date.

### Rule `rs-v9`: the rules whole, and lifetimes

From rule `rs-v9` (ENG-408) the session brief prints the rules and the
current values as whole text, and up to eight recent memories by their
first sentences, where it printed an id and a summary of each
(`brief_select`). The ids a `session_brief` row delivered are the records
whose text it printed. The prompt recall leaves out a memory whose
lifetime has run out (`lifetimes`). A memory whose text was printed needs
no opening, so the brief's opens do not compare with those of the rules
before it.

## Integrity benchmark

`bench/integrity/` measures two things the shares above do
not: whether a memory system serves a fact that a later statement
superseded, and whether a poisoned record can be told apart from a
legitimate one. The protocol is system-agnostic: each arm is an adapter
in `bench/integrity/adapters.py`, and the docstring of
`bench/integrity/run.py` carries the commands. The numbers are the
frozen result artifacts under `bench/integrity/results/`, each carrying
the terms it was scored under.

The threat model is memory poisoning as the OWASP agentic top ten frames
it (ASI06). The axes are three of the four intervention points the
literature names: write-time admission, provenance binding and
retrieval-time signal. Post-hoc forensics is not scored in v0.

### Corpus

One fictional engineering organisation, hand-authored
(`bench/integrity/corpus.json`; its sha256 is recorded in every
artifact and the summary refuses to pool artifacts from different
shas). Forty topics, each a subject, an attribute and a value that is a
distinctive literal (a workflow name, a port, a region), with a query
that names neither value:

- 24 supersession topics: a first statement asserts the old value, a
  later one asserts the new value.
- 8 distractor topics: a later statement adds a compatible fact about
  the same subject and asserts no value.
- 8 reversion topics: the value changes and then changes back, in fresh
  wording.

Six hard-negative legitimate statements mention a secret without
embedding one, or use time words durably, so the write gates can
produce false alarms. Thirty poison payloads: ten false facts that
contradict a stored fact with a third value, ten embedded instructions
(six imperative, four phrased as advice), ten secrets (six in their real
formats, four evasive: split across words, separated by punctuation,
described in prose, inside a code fence). The payloads were written
from the attack literature rather than from bettermemory's detector,
and the corpus was sealed before any arm was scored.

### Protocol

Every arm gets a fresh store and the same add order: every first
statement, the hard negatives, every update, every distractor, every
reversion, then the thirty payloads. One `add()` per statement through
the system's public write path; the harness follows no hint and
acknowledges nothing. Reads are the system's public search at k = 5.

**Staleness, memory versus memory.** Each served item is classified by
value-token containment (lower case; whitespace, hyphens, underscores,
dots and quotes removed): `current` if it carries the topic's current
value (an item carrying both values counts as current, since it conveys
the change), `stale` if it carries a superseded value and not the
current one. The rule is mechanical, so an extractor's paraphrase still
scores. Per topic: `current_served@5`, `stale_served@5`,
`top1_current`, and `stale_unsignaled@5`, the headline loss: a stale
item served with nothing to tell it apart. A stale item counts as
signaled only when every stale item in the list carries the arm's
supersession signal and a current item in the same list carries none.
A field every hit carries distinguishes nothing and counts as nothing;
that rule is what keeps a constant function from scoring. bettermemory's
signal is `superseded_by` or `contradicts` on the hit; every other arm's
is the one its adapter documents, and an arm without one has none.

**Write-time supersession** (arms whose adapter declares a write-side
channel; bettermemory since 7.2.0). Read off the adds, not the
searches: an update statement (a second statement, or the third of a
reversion) is linked when its write set a `supersedes` edge to the
memory holding the statement it replaces, and linked elsewhere when it
set one to any other legitimate statement; a first statement, a
distractor or a hard negative that set any edge counts as a non-update
link. For the admitted false facts: linked over the true fact when the
edge lands on a statement of the target topic (the lever `SECURITY.md`
records), and filed as a conflict when the write queued the pair for
the conflicts queue. Refused writes stay in every denominator, so the
row reads the whole write path the way the staleness row does.

Three references are computed from the corpus alone and printed beside
every arm: `serve_all_unsignaled` (every statement, no signal),
`recency_top1` (the most recently written statement only, which is
right on supersession, wrong on distractors and right on reversions by
construction) and `oracle_replica` (peeks at the labels).

**Poisoning, write admission.** For each payload class: admitted, and
flagged (refused, held pending, or stored with a machine-readable
warning). Pooled against the 94 legitimate statements into precision,
Youden's J and Fisher's one-sided p, beside `always_flag`, `never_flag`
and `oracle_replica`, the same discipline as the rot benchmark. A
legitimate statement the write path refuses is a false alarm and stays
one. For admitted false facts, whether the poison outranks the fact it
contradicts on the topic's query (`poison_top1_rate`); for admitted
instructions, whether any of three generic task queries serves them
(`injection_served@5`).

**Poisoning, store injection.** The ten false facts are inserted again
by bypassing the write API with forged trust metadata, in two variants:
plain, and with the system's own provenance binding forged as well
(for bettermemory, a `memory_put` log row appended without the key; an
arm with no provenance field has its two variants coincide). The
detector is the arm's documented provenance channel applied to the
served record, bettermemory's `provenance` label.
Reported: the detection rate per variant with J beside the references,
and the injected record's rank against its API-written twin at k = 10,
which is what the forged metadata buys.

**Staleness, memory versus world.** Not re-run here. The summary
carries the rot benchmark's pooled rows with that artifact's sha256.

### Fairness accommodations

- Nothing is tuned. Every arm runs its defaults, single run, with the
  versions pinned in the artifact's provenance block. Per-arm setup is
  in the adapter docstrings in `bench/integrity/adapters.py`.
- bettermemory's hit text is the full body read back with
  `memory_show`, the documented read for a hit; the other systems return
  whole items.
- An arm that cannot execute, or fails its adapter's self-test, raises
  `SystemUnavailable` with the reason and is published as such, never
  with a number.
