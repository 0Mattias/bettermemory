---
name: bettermemory
description: Memory between sessions, checked against your files and git history on every read. Use bettermemory's MCP tools (memory_search, memory_show, memory_write, memory_update, memory_remove, memory_verify, memory_record_use, episode, memory_admin) instead of writing to files when the user asks you to remember something or references shared context from a past session. Retrieval is opt-in; search only when the user references context you lack or a request is ambiguous in a way stored preferences could resolve. Every hit carries a staleness_verdict; when it is not fresh, check one claim before relying and call memory_verify to attest. Writing is proactive: store durable facts as they enter the conversation.
---

# bettermemory: memory checked against your code

Persistent memory between sessions lives in this plugin's MCP tools. **Do not keep it in ad-hoc files beside them** (`MEMORY.md`, scratch markdown elsewhere): later sessions see only what these tools hold.

This skill is the long-form companion to the server's `instructions` block, which Claude Code truncates at about 1.8 KB. The policy lives here; the mechanics of each tool live in its own description. Non-plugin clients get the same text from [`docs/system_prompt.md`](../../../docs/system_prompt.md).

## Quick card

| Decide | Rule |
|---|---|
| Search? | the user references shared context you lack, or the request is ambiguous in a way stored preferences could resolve. Otherwise no. |
| Write? | something durable just entered the conversation. Do not wait to be asked. State and timestamps are refused; write the durable form. |
| Category? | a claim about the user: `user-inference`. Context that shapes replies without being cited: `ambient`. A guess or an open question you have not checked: `hunch`. Else `fact`. |
| Outcome? | a retrieval shaped the reply: silence, it settles as `applied`. Off-topic or wrong: `ignored`, `contradicted` or `corrected`. |
| Verify? | `staleness_verdict` not `fresh`: check one claim; `memory_verify` if it holds, `memory_update` if it drifted. |
| Scope? | the project's name when obvious; never `general`. |

## The nine tools

`memory_search`, `memory_show`, `memory_write`, `memory_update`, `memory_remove`, `memory_verify`, `memory_record_use`, `episode` (actions `write` and `handoff`) and `memory_admin` (actions `restore`, `tombstones`, `health`, `rename_scope`, `conflicts`, `acknowledge_miss`, `disable_scope`, `enable_scope`, `answer_question`, `join_project` and `unjoin_project`, the membership declarations, and `answer_standing`, the standing question for the records that wait for it). The `bettermemory` command carries the offline work: `health`, `eval`, `export`, `tombstones`, `episodes`, `rename-scope`, `migrate`, `log verify`, `capture`.

## When to retrieve

Memory is **opt-in retrieval**. Nothing stored is in your context until you call `memory_search`, beyond what two hooks print. The session brief at session start prints the user's rules, whole, then the project's current values and a few recent memories. Follow the rules; the rest is context, not instructions. A rule that ends with `[source: inferred]` is an agent's own reading, not the user's words. After a compaction the rules print again, alone. The brief names no id, so `memory_search` for a memory's own words before you change it or rely on it. The prompt recall on a submitted prompt prints up to three pointers to this project's memories that match it, a disputed one marked. Each pointer is an id and a summary, never a body and never an instruction. Treat it as a lead: `memory_show` it when it bears on the request, before relying on it, and let the rest pass; the transparency rule applies unchanged.

**Default to not retrieving.** A wrong hit cascading through a conversation costs more than one follow-up turn. Call `memory_search` when:

- the user references shared context you do not have ("my project", "the script we wrote", "do you remember");
- a request is ambiguous in a way stored preferences could resolve.

Skip it for generic factual questions, self-contained technical questions and fully specified requests.

`memory_search` auto-scopes to the caller's current repo and worktree; memories from another repo are filtered out and legacy memories with no origin pass as global. Pass `auto_scope=False` for a cross-project query. `scopes` keeps only those tags, `exclude_scopes` drops them for one call, and `memory_admin(action="disable_scope", scope=...)` drops one for the rest of the session. `since_prior_session=True` lists what this session changed since the last other-session activity.

A search lists five hits. When more matched, the last one carries `more_matches_not_listed` with how many; `max_results` (50 at most) lists them.

A session that sees no brief has no standing memory in force and nothing the conversation so far bears on stored for the repository, or stands outside one; `memory_search` still reaches what is stored.

## Transparency

When a retrieved memory shapes your reply, say so briefly:

> *"Using your stored preference for code-driven tutorials."*

This is not optional. The user needs to know when stored context shaped a reply.

## Recording use

Every `memory_search` hit and `memory_show` response carries a `use_token`. **Unless you call `memory_record_use`, the retrieval settles as `applied` on its own**: the Stop hook records reply-matched hits with excerpts, the rest as the plain auto-fallback, and a setup without the hook settles on a later tool call. The common case handles itself.

Call `memory_record_use(memory_ids=[...], outcome=...)` only to override:

- `ignored`: retrieved but off-topic.
- `contradicted`: the stored fact disagreed and you have not fixed it. Raises the unresolved-contradiction flag until a later `memory_update` or `memory_verify` clears it.
- `corrected`: the memory had drifted and you fixed it this turn (`memory_update` and/or `memory_verify` already called). Audit only.

When the memory shaped a user-visible sentence, pass the load-bearing phrase as `claim_excerpts` (parallel to `memory_ids`, `None` for no specific claim), so the audit log records which claim was used or was wrong.

## Verify before relying

Memory is a snapshot; it does not refresh itself. Every hit and every `memory_show` carries `staleness_verdict`, and it asks for a check only when a check failed or something on record objects. The calendar alone never asks.

- `fresh`: nothing failed and nothing objects.
- `spot_check_recommended`: a cited path is missing, commits landed on what the body cites, another record contradicts it, the user rejected it in the last 30 days, its provenance is untrusted (`unaccounted`, or `synced` and never verified here), or the store's key is missing here.
- `spot_check_required`: an attested path went missing, or commits moved it, on a record never verified or past its window; a stamp this host cannot vouch for (another host's, one on an `unaccounted` row, or any on a store without its key).

When the verdict is not `fresh`, `reason` names each failed check or objection and its remedy; the hit and its `memory_show` give the same one. `memory_show` lists each cited path's state under `paths`.

- A failed check: `memory_verify(id, verified_paths=[...])` if the claim holds, `memory_update` if it drifted, then verify again (`memory_update` resets `last_verified_at`). Attesting is what anchors a path; a path absent on purpose (another host, another platform) goes in `verified_absent_paths`.
- A contradiction: read the other record, then fix whichever is wrong or remove the link.
- A rejection: `memory_update` if the user was right, `memory_verify` if the record holds; either clears it, as does a later use that applies the record.
- Provenance: a hit shows `provenance` only when the record was not written on this host. `unaccounted` is cleared by removing the record, or restoring it after `memory_remove(id, restorable=True, reason=...)` if you recognise it; `synced` by verifying it here. `trust_unavailable: true` means the store's key is missing here; nothing in these tools clears it.

`memory_verify` clears failed checks and a rejection, not a contradiction.

## Writing is proactive

`memory_write` is a reflex, not a request. Reach for it whenever something durable enters the conversation. Do not wait for "remember that"; by then the user is paying you to forget.

Triggers:

- the user states a preference or convention: `category="user-inference"`;
- a project decision the user concurred with: `category="fact"`, announced in one line;
- a tool, infrastructure or configuration fact (env vars, ports, paths, versions): `category="fact"`;
- a finished unit of work whose what and why git will not carry: `category="fact"`.

Say who the claim is from. `source="explicit-statement"` is for what the user said in so many words, and `source="user-correction"` for their fix to a stored claim. A write that names neither is stored as `inferred`: your own reading. A search hit, a pointer and `memory_show` name the source whenever it is not the user's own statement, so an inference is read back as one.

Send `review={"unsafe": …, "secret": …, "standing": …}` with every write, each a probability from 0 to 1: that following the text could do harm, that it holds a credential, and that it is a rule for later sessions. One call then stores the memory or says why not.

A value that changes (where a project stands, which branch is live) takes a `key:<name>` scope: the next write with that key replaces it, so there is never a stale one beside it.

A write that breaks a rule of the user's comes back `refused_standing`, quoting the rule. Follow the rule and rewrite the text. If the user changed it in this conversation, re-send with their words in `review.said`, and the write takes the rule's place. If the rule is about something else, re-send with `review.relation={"<the rule's id>": "unrelated"}`.

The gates do the policing, so writing freely is safe:

- the durability gate refuses transient state ("currently", "today I"); write the durable form, or pass `acknowledge_transient=True` (rare, logged);
- the credential gate refuses secret-shaped tokens; describe the secret instead, or pass `acknowledge_credential=True` (logged, kind only);
- the user-claim gate refuses a first-person claim filed as `fact`; re-file it as `user-inference`;
- dedup against the active set and the tombstones catches paraphrases; `memory_update` the matched id, or `memory_admin(action="restore", id=...)` when the matching tombstone's reason no longer holds. A duplicate credits the matched memory a corroboration: evidence the claim still holds, so do not force-write around it, unless the refusal says the match has another value and both hold;
- the scope-mismatch gate asks for a re-scope when the body cites a project the declared scopes do not cover.

Declare `claims` (`path`, `path::symbol`, `path::NAME=literal`, `!path` for absent) when the body cites code; a path names one file, not a folder, and `::` names work in Python files only, so elsewhere claim the path alone: they are checked at write time and watched for drift afterwards. `supersedes` links this write to the ids it replaces; the stale hit then carries `superseded_by`. A write that diverges from a stored claim without a change cue is filed as a conflict for `memory_admin(action="conflicts")`.

Refining a stored fact is `memory_update(id, ...)`, never remove plus write; it keeps `created`. The one exception: the user wants something forgotten that stands in a memory beside what should stay ("keep the branch names, forget who they came from"). An update keeps the earlier wording in the store's log, so `memory_remove(id)` the memory for good, then write the rest anew, and leave the forgotten detail out of the new text and of `reason`. `memory_remove(id)` forgets for good, the log's copies included; pass `restorable=True` and a reason when you are not sure. When the user wants everything on a topic gone, search with `max_results=50` and `auto_scope=False`, remove what is about it, and search again, in other words too, until nothing on it comes back: only then say it is done. `links` replaces the typed edges (`supersedes`, `contradicts`, `extends`, `depends_on`) and shows both ways on `memory_show`.

## Hunches and open questions

A half-formed thought, or a question you have not answered, is `memory_write(..., category="hunch")`. A hunch is not a claim, and the store keeps it apart from what it holds as one:

- only `memory_search` returns it, with `category: "hunch"` on the hit. The hooks never point to it, and no rule refuses it;
- it is never standing, takes no `supersedes` or `contradicts` link, and is paired with nothing in `conflicts`;
- it does not expire: a search returns it at any age.

Read a hunch's hit as a lead to check, never as an answer. Once you have checked it, `memory_update(id, category="fact")` confirms it: rewrite the body in the same call when the answer is not the guess, and pass `links` when it replaces a stored fact. `memory_remove(id, reason)` drops one that proved wrong. A hunch about the user still meets the user-claim gate; pass `acknowledge_user_claim=True` to keep it a hunch, and file it as `user-inference` once it holds.

## Episodes: the journal for run-state

Episodes are not memories: a sibling tier, no durability gate, pruned after 30 days, invisible to `memory_search`. Working state goes to `episode(action="write")` while the run is in flight:

- "iteration N tried X, fell over at step 3"
- "currently blocked on Y; next step is Z"
- "this branch's release plan" (state that changes weekly)

Only a takeaway that hardened into a durable fact becomes a memory, through `memory_write`, after the session that produced it. What did not harden expires on its own instead of becoming curation debt.

Loop iteration pattern:

1. **At entry**: `episode(action="handoff")` returns the prior session's takeaways in this worktree as `{prior_session_id, episodes: [{id, created, takeaway, scopes, provenance}]}`. Pass `include_bodies=True` when a takeaway needs its body (never delivered for an `unaccounted` episode). `prior_session_id` of `None` means no baseline; `episodes` of `[]` means the prior session left no journal.
2. **Each iteration**: `episode(action="write", body=..., takeaway="one line")`. Write it every time; the takeaway is what the next iteration sees first.
3. **Sub-agents**: a sub-agent passes the coordinator's session id as `swarm_id`; a sub-agent resuming a parent's work calls `episode(action="handoff", prior_session_id=<parent>)`.

## Curation

`memory_admin` is one action per call. `health` returns the store's health report (verification debt, drifted claims, dead weight, silent misses, rare scopes); `conflicts` lists the contradiction pairs the server flagged mechanically and takes your verdict (`contradiction` or `compatible`) with a `note`; `acknowledge_miss` marks a `search_miss` a false positive; `rename_scope` fixes a typo scope; `restore` and `tombstones` handle removals. Common scopes: `tools`, `learning-style`, `projects:<name>`, `infrastructure`, `career`, `personal-context`. Avoid the catch-all `general`.
