# LoCoMo: why multi-hop and open-domain trail

Measured 2026-12-10 with `bench/convmem/run.py` on the full pinned
LoCoMo set (adversarial excluded). Recall is macro session recall, the
LongMemEval attribution rule. Engine at `9e9087e0`.

## Where the gap is

| type | n | recall@1 | recall@5 | recall@10 |
|---|---|---|---|---|
| single-hop | 841 | 0.755 | 0.938 | 0.976 |
| temporal | 321 | 0.524 | 0.803 | 0.901 |
| open-domain | 92 | 0.267 | 0.537 | 0.690 |
| multi-hop | 282 | 0.188 | 0.506 | 0.686 |

Multi-hop is a second-hop problem, not a nothing-found problem:

- 95% of multi-hop questions have two or more evidence sessions.
- At k=5, 79.1% of them surface at least one evidence session, but only
  26.2% surface all of them. At k=10: 91.1% and 44.3%.
- 754 of 755 evidence sessions do appear somewhere in the 200-deep
  ranking. The missing hop is ranked low, not absent.

The second hop typically shares the person but not the question's
words: "Where did Caroline move from 4 years ago?" has evidence in two
sessions, and only one of them repeats "move".

## Levers tried (multi-hop + open-domain, 374 questions)

Baseline recall@5 on this subset is 0.514 (CI half-width about 0.03).

| arm | recall@5 | note |
|---|---|---|
| baseline | 0.514 | |
| `rescue_expansion=True` | 0.513 | the engine's existing expansion lane |
| `conversational=False` | 0.503 | |
| pseudo-relevance feedback, 3 docs, 5 terms, RRF with the first pass | 0.505 | single-hop and temporal unchanged (0.942, 0.806) |
| PRF, 3 docs, 10 terms | 0.504 | open-domain 0.566, multi-hop 0.483 |
| PRF, 5 docs, 8 terms | 0.510 | |
| session score = sum of its top 2 rounds | 0.487 | hurts |
| session score = sum of its top 3 rounds | 0.471 | hurts |
| mask the top session, re-query, interleave | 0.515 | multi-hop 0.508 vs 0.506 |

None moves multi-hop outside noise. Term expansion from the first hop
pulls in words of the session already found, which re-ranks that same
session, not the second one.

## What is most likely to lift it

In order of expected effect per unit of work, none of them tested yet. Masking the found session and re-querying was tested (table above) and did nothing, which says the same question words cannot reach the second hop at all; the fix has to bring in new words or meaning.

1. **Entity-anchored second pass.** Take the named entity in the
   question (LoCoMo questions almost always name a speaker), search the
   rounds that mention it with the question's content words minus the
   ones already matched by the first hop's session, and fuse. Targets
   exactly the "shares the person, not the words" failure above.
2. **A dense leg for paraphrase.** Open-domain questions are inferential
   ("what fields would she likely pursue") with little lexical overlap.
   `bench/embed_hybrid.py` already measures an embedding leg; it has not
   been run on LoCoMo.
3. **Write-time fact lines.** One extracted fact per round (who, what,
   when) gives the second hop a lexical handle. Largest change: it puts a
   model on the write path, which the AML entry rules out.

Scripts for the arms above were throwaway; each is a few lines over
`bench/convmem/run.py`'s `load_locomo`, `build_store` and `run`.
