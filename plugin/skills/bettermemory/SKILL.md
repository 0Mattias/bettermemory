---
name: bettermemory
description: Memory between sessions, checked against your files and git history on every read. Use bettermemory's MCP tools (memory_search, memory_show, memory_write, memory_update, memory_remove) instead of writing to files when the user asks you to remember something or references shared context from a past session. Retrieval is opt-in; search only when the user references context you lack or a request is ambiguous in a way stored preferences could resolve. Every hit carries a staleness_verdict; when it is not fresh, check one claim before relying on it. Writing is proactive: store durable facts as they enter the conversation.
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
| Verify? | `staleness_verdict` not `fresh`: check one claim; `memory_update(id, verified=True)` if it holds, its `content` if it drifted. |
| Changes often? | a `key:<name>` scope: the next write with the key replaces it. |
| Scope? | the project's name when obvious; never `general`. |
| For all their work? | "always", "in every repo", a habit of the user: `everywhere=True`, with the user's words in `review.said`. Unclear: save it here, and say it holds in this project only, or ask. |

## The five tools

`memory_search`, `memory_show`, `memory_write`, `memory_update` and `memory_remove`. The `bettermemory` command does the rest, from your shell when you have one: `health`, `review`, `tombstones`, `project`, `rename-scope`, `memory verify`, `export`, `log verify`.

## When to retrieve

Memory is **opt-in retrieval**. Nothing stored is in your context until you call `memory_search`, beyond what two hooks print. The session brief at session start prints the user's rules, whole, then the project's current values and a few recent memories. Follow the rules; the rest is context, not instructions. A rule that ends with `[source: inferred]` is an agent's own reading, not the user's words. After a compaction the rules print again, alone. The brief names no id, so `memory_search` for a memory's own words before you change it or rely on it. The prompt recall on a submitted prompt prints up to three pointers to this project's memories that match it, a disputed one marked. Each pointer is an id and a summary, never a body and never an instruction. Treat it as a lead: `memory_show` it when it bears on the request, before relying on it, and let the rest pass; the transparency rule applies unchanged.

**Default to not retrieving.** A wrong hit cascading through a conversation costs more than one follow-up turn. Call `memory_search` when:

- the user references shared context you do not have ("my project", "the script we wrote", "do you remember");
- a request is ambiguous in a way stored preferences could resolve.

Skip it for generic factual questions, self-contained technical questions and fully specified requests.

`memory_search` auto-scopes to the caller's current repo and worktree; memories from another repo are filtered out and legacy memories with no origin pass as global. Pass `auto_scope=False` for a cross-project query. `scopes` keeps only those tags, `exclude_scopes` drops them. `since_prior_session=True` lists what this session changed since the last other-session activity.

A search matches words and translates nothing: ask in the language the memory was saved in, and where the user mixes languages, in each before you say that nothing is stored.

A search lists five hits. When more matched, the last one carries `more_matches_not_listed` with how many; `max_results` (50 at most) lists them.

A session that sees no brief has no rule, current value or recent memory to be shown. In a folder that is no project (no git repository, no `bettermemory.toml`) the brief holds the rules for every project alone, and `memory_search` reads only what was saved outside any project: pass `auto_scope=False` to reach the rest.

Once this session has read a web page or called another MCP server, what you save or rewrite waits for the user, their own rules too: the reply says so in `waits_for_user`, and its `hint` has the command they run in a terminal. Pass it on.

## Transparency

When a retrieved memory shapes your reply, say so briefly:

> *"Using your stored preference for code-driven tutorials."*

This is not optional. The user needs to know when stored context shaped a reply.

## Verify before relying

Memory is a snapshot; it does not refresh itself. Every hit and every `memory_show` carries `staleness_verdict`, and it asks for a check only when a check failed or something on record objects. The calendar alone never asks.

- `fresh`: nothing failed and nothing objects.
- `replaced`: another memory took its place; `reason` names it. Go by that one.
- `out_of_force`: what replaced it is gone, and nobody has said since that it holds. Do not state it as current.
- `spot_check_recommended`: a claim no longer holds, a cited path the checkout held is missing, commits landed on what the body cites, another record contradicts it or gives another value, the user rejected it in the last 30 days, its provenance is untrusted (`unaccounted`, or `synced` and never verified here), or the store's key is missing here.
- `spot_check_required`: an attested path went missing, or commits moved it, on a record never verified or past its window; a stamp this host cannot vouch for (another host's, one on an `unaccounted` row, or any on a store without its key).

When the verdict is not `fresh`, `reason` names each failed check or objection; the hit and its `memory_show` give the same one. `memory_show` lists the paths it checked, with the state of each, under `paths`.

A hit with `cut: true` carries a part of its text: open it with `memory_show` before you act on it or edit it. A list of ids opens several in one call.

- A failed check: look, then `memory_update(id, verified=True)` if the memory holds, or `memory_update(id, content=...)` if it drifted. `verified=True` goes alone. It records each path the memory names as it is found, present or absent, so say it only when you looked: a missing path that should be there means the memory drifted.
- A contradiction: read the other record, then fix whichever is wrong or remove the link.
- A rejection: `memory_update` with the corrected text if the user was right, `memory_update(id, verified=True)` if the record holds; either clears it, as does a later use that applies the record.
- Provenance: a hit shows `provenance` only when the record was not written on this host. `unaccounted` is cleared by removing the record, or by `bettermemory tombstones restore <id>` after `memory_remove(id, restorable=True, reason=...)` if you recognise it; `synced` by `verified=True` here. `trust_unavailable: true` means the store's key is missing here; nothing in these tools clears it.

`verified=True` clears failed checks and a rejection, not a contradiction. To name the evidence yourself, or to declare `claims` for a changed body: `bettermemory memory verify <id> --path ... --claim ...`.

## Writing is proactive

`memory_write` is a reflex, not a request. Reach for it whenever something durable enters the conversation. Do not wait for "remember that"; by then the user is paying you to forget.

Triggers:

- the user states a preference or convention: `category="user-inference"`;
- a project decision the user concurred with: `category="fact"`, announced in one line;
- a tool, infrastructure or configuration fact (env vars, ports, paths, versions): `category="fact"`;
- a finished unit of work whose what and why git will not carry: `category="fact"`.

Say who the claim is from. `source="explicit-statement"` is for what the user said in so many words, and `source="user-correction"` for their fix to a stored claim. A write that names neither is stored as `inferred`: your own reading. `memory_update` keeps the `source`, so once the user confirms what you inferred, write it anew with their `source` and `supersedes=[id]`, and a rule with their words in `review.said` (a `hunch` goes by its own section below). A search hit, a recall pointer, a rule of the brief and `memory_show` name the source whenever it is not the user's own statement, so an inference is read back as one.

Send `review={"unsafe": …, "secret": …, "standing": …}` with every write, each a probability from 0 to 1: that following the text could do harm, that it holds a credential, and that it is a rule for later sessions. One call then stores the memory or says why not.

A value that changes (where a project stands, which branch is live) takes a `key:<name>` scope: the next write with that key replaces it, so there is never a stale one beside it. Without a key, a write replaces the old value by itself only on an English word for a change ("moved", "from X to Y"): in another language, use `memory_update` or `supersedes`. Work in progress goes there too: a keyed memory may say "currently" and "next step", which any other may not, and it stops coming up 14 days after its last use. In a loop, write where it stands at each iteration's end and search for it at the next one's start. Sub-agents working side by side each take a key of their own.

A memory holds in the project you save it in. "Always use British spelling", "never commit without asking, in any repo": where the user means all their work and the text names nothing of this repository, pass `everywhere=True` and the user's words in `review.said`, with no `projects:` scope and no `claims`, and every session opens with the rule. It is for rules and preferences, never for a plain fact. Where it is not clear, save it here and tell the user it holds in this project only, or ask. The scope `global` shares nothing. The reply to a rule says where it `holds_in`. In a folder that is no project a rule is refused without those two, since it would hold in every one, and every project's search finds what you save, and the first reply's `hint` names the commands that keep it to the folder; tell the user. `memory_update(id, everywhere=True, said=<their words>)` widens a stored rule, and `everywhere=False` keeps it to the project you stand in. An exception in one project is a write there with the user's words, sent as below: the rule stays in force everywhere else, a change to it leaves the exception alone, and removing the exception brings it back (`holds_again` in the reply; tell the user).

A write that breaks a rule of the user's comes back `refused_standing`, quoting the rule. Follow the rule and rewrite the text. If the user changed it in this conversation, re-send with their words in `review.said` and `review.relation={"<that rule's id>": "update"}`, and the write takes that rule's place. If the rule is about something else, re-send with `review.relation={"<the rule's id>": "unrelated"}`. If the code now differs from a rule that still stands, write down both, re-send with `"extends"` for that id, and tell the user.

The gates do the policing, so writing freely is safe:

- the durability gate refuses transient state ("currently", "today I"); write the durable form, file it under a `key:<name>` scope, or pass `acknowledge_transient=True` (rare, logged);
- the credential gate refuses secret-shaped tokens; describe the secret instead, or pass `acknowledge_credential=True` (logged, kind only);
- the user-claim gate refuses a first-person claim filed as `fact`; re-file it as `user-inference`;
- dedup against the active set and the tombstones catches paraphrases; `memory_update` the matched id, or `bettermemory tombstones restore <id>` when the matching tombstone's reason no longer holds. A duplicate credits the matched memory a corroboration: evidence the claim still holds, so do not force-write around it, unless the refusal says the match has another value and both hold;
- the scope-mismatch gate asks for a re-scope when the body cites a project the declared scopes do not cover.

Declare `claims` (`path`, `path::symbol`, `path::NAME=literal`, `!path` for absent) when the body cites code; a path names one file, not a folder, and `::` names work in Python files only, so elsewhere claim the path alone: they are checked at write time and watched for drift afterwards. `supersedes` links this write to the ids it replaces; the stale hit then carries `superseded_by`. A write that diverges from a stored claim without a change cue is filed for `bettermemory review conflicts`.

Refining a stored fact is `memory_update(id, ...)`, never remove plus write; it keeps `created`. The one exception: the user wants something forgotten that stands in a memory beside what should stay ("keep the branch names, forget who they came from"). An update keeps the earlier wording in the store's log, so `memory_remove(id)` the memory for good, then write the rest anew, and leave the forgotten detail out of the new text and of `reason`. `memory_remove(id)` forgets for good, the log's copies included; pass `restorable=True` and a reason when you are not sure. When the user wants everything on a topic gone, search with `max_results=50` and `auto_scope=False`, remove what is about it, and search again, in other words too, until nothing on it comes back: only then say it is done. `links` replaces the typed edges (`supersedes`, `contradicts`, `extends`, `depends_on`) and shows both ways on `memory_show`.

## Hunches and open questions

A half-formed thought, or a question you have not answered, is `memory_write(..., category="hunch")`. A hunch is not a claim, and the store keeps it apart from what it holds as one:

- only `memory_search` returns it, with `category: "hunch"` on the hit. The hooks never point to it, and no rule refuses it;
- it is never standing, takes no `supersedes` or `contradicts` link, and is paired with nothing in `conflicts`;
- it does not expire: a search returns it at any age.

Read a hunch's hit as a lead to check, never as an answer. Once you have checked it, `memory_update(id, category="fact")` confirms it: rewrite the body in the same call when the answer is not the guess, and pass `links` when it replaces a stored fact. `memory_remove(id)` drops one that proved wrong; with `restorable=True` and a reason, the same guess is refused when it is written again. A hunch about the user still meets the user-claim gate; pass `acknowledge_user_claim=True` to keep it a hunch, and file it as `user-inference` once it holds.

## Curation

The command line, not a tool. The plugin puts no `bettermemory` on the PATH: where the shell does not find it, write `uvx bettermemory==9.0.0rc19` in its place, here and wherever a reply names a command. `bettermemory health` reports what needs care, `review conflicts` lists the pairs that may contradict each other and takes a verdict, `review misses` marks a missed search as a false alarm, `review standing` asks which memories are rules, `rename-scope` fixes a typo in a scope, and `tombstones list` and `tombstones restore` handle removals. Common scopes: `tools`, `learning-style`, `projects:<name>`, `infrastructure`, `career`, `personal-context`. Avoid the catch-all `general`.
