"""Short tool descriptions served by default.

The long ``DESC_*`` constants teach every field and status a tool can
return. That reference costs tens of kilobytes on every turn for a client
that loads tool schemas upfront, and most of it only matters at the moment
a response carries the field — where the response's own ``hint`` usually
explains it. These short forms keep what decides a call: what the tool
does, when to reach for it, and the arguments that matter. They keep the
words a tool search matches on (memory, remember, recall, search, verify).

The long forms stay one setting away: ``[behavior] full_tool_descriptions
= true`` serves them unchanged, and ``docs/api.md`` carries the reference.
A tool missing from this map is served with its long description.
"""

from __future__ import annotations


SHORT_DESCRIPTIONS: dict[str, str] = {
    "memory_search": (
        "Search stored memories (recall). Call only when the user references "
        "shared context you lack or stored preferences could resolve an "
        "ambiguous request; skip generic questions. Query with nouns a memory "
        "would contain (tool, file, error names); weak hits: re-query with "
        "other nouns. Args: query, scopes, max_results, expand_top, "
        "auto_scope, since_prior_session, mode. Each hit carries "
        "`staleness_verdict`; when it is not fresh, spot-check before relying "
        "(memory_verify if it holds, memory_update if drifted). Optional "
        "fields such as `depends_on_resolved` appear only when present. "
        "Announce a hit that shapes your reply. Use is recorded automatically."
    ),
    "memory_show": (
        "Fetch one memory's full body by id, usually after a memory_search "
        "snippet looks relevant. Carries the same `staleness_verdict`, "
        "`verification`, `path_drift` and `commit_drift` signals as a search "
        "hit, plus forward and reverse links. When not fresh, spot-check one "
        "claim before relying on it."
    ),
    "memory_list": (
        "List active memories as one-line summaries (ids, scopes, summary). "
        "Filter by scopes, client or model. `with_bodies=True` inlines every "
        "body in scope, so use it only on small stores. A row's "
        "`staleness_verdict` is calendar-only; memory_show gives the full "
        "verdict."
    ),
    "memory_scope_overview": (
        "Cheap session-start hint: per-scope memory counts plus "
        "`curation_pending`, with no bodies. Call once at the start of a "
        "conversation; if `total` is 0, skip memory_search unless asked. "
        "Non-zero `pending_writes` means a staged write awaits "
        "memory_write_confirm or memory_write_cancel; non-zero "
        "`recently_removed_in_worktree` means material was deliberately "
        "removed here, so don't re-suggest it. `auto_scope=False` gives the "
        "cross-project view."
    ),
    "memory_write": (
        "Remember something: create a new memory. Call proactively when "
        "something durable enters the conversation (a preference, a decision, "
        "a tool or infra fact); gates catch bad writes. Args: content, scopes "
        "(narrow tags such as `projects:<name>`), category (`fact`, "
        "`user-inference` for claims about the user, `ambient`), confidence, "
        "source, claims (paths or symbols the body cites, checked now), "
        "supersedes. Statuses: committed, duplicate, pending (confirm or "
        "cancel), ungrounded, or a `*_warning` reject whose `hint` names the "
        "fix and its `acknowledge_*` override. A committed write may carry a "
        "`curation_hint`."
    ),
    "memory_write_confirm": (
        "Commit a memory_write that returned status='pending', by pending_id. "
        "Pending writes expire after an hour. The write is re-gated, so it can "
        "return duplicate or a warning instead; the staged write then stays "
        "(`pending_retained`)."
    ),
    "memory_write_cancel": (
        "Drop a pending memory_write by pending_id without committing. Returns "
        "`existed=False` when it already expired or never existed."
    ),
    "memory_update": (
        "Correct an existing memory in place by id, keeping its id and "
        "created date. Pass content, scopes, links, confidence or category "
        "(`fact` or `ambient`). scopes and links replace the old list. A body "
        "edit clears `last_verified_at` and claims, so memory_verify again "
        'after. Returns `status="stale"` if another agent updated it first; '
        "re-fetch and retry."
    ),
    "memory_remove": (
        "Tombstone a memory that is wrong or no longer relevant, with a "
        "reason. Never hard-deleted; memory_restore undoes it, and later "
        "similar writes are warned with the removal reason."
    ),
    "memory_verify": (
        "Mark a memory as checked: bump `last_verified_at` after confirming "
        "its claims still hold. Args: id, note, verified_paths (the paths you "
        "checked exist; required when the memory cites paths that resolve), "
        "verified_absent_paths, claims. Lists replace earlier attestations; "
        "None keeps them. Does not change `updated`."
    ),
    "memory_record_use": (
        "Override the automatic `applied` outcome for memories a memory_search "
        "returned, by memory_ids. Outcomes: `ignored` (off-topic), `contradicted` (stored "
        "fact is wrong and not yet fixed), `corrected` (you already fixed it). "
        "Only call when one of these applies."
    ),
    "memory_audit_turn": (
        "Not for in-conversation use: the client's end-of-turn Stop hook "
        "calls it to log silent misses (a strong memory existed but no "
        "memory_search, memory_show, memory_list or recall fired)."
    ),
    "memory_scope_disable": (
        "Hide a scope from memory_search and memory_list for the rest of this "
        "session, e.g. when the user says a project is unrelated."
    ),
    "memory_scope_enable": ("Re-enable a previously disabled scope for this session."),
    "episode_write": (
        "Append a journal entry for this session: run-state, iteration "
        "takeaways, what was tried. Not a durable fact, so the transient gate "
        "does not apply; entries expire after a 30-day TTL. Read them back "
        "with episode_handoff or episode_search; promote a lasting takeaway "
        "with episode_promote. Args: body, takeaway, scopes, swarm_id."
    ),
    "episode_handoff": (
        "Read the most recent journal takeaways from the prior session in "
        "this worktree. Call first at a /loop iteration entry to learn what "
        "the last session concluded. Pass `prior_session_id` to pick a "
        "session explicitly."
    ),
    "episode_search": (
        "Cross-session lookup of journal entries (episodes), filtered by "
        "scope, since, session_id, swarm_id or parent_session_id; not ranked. "
        "Returns the most recent `max_results`, oldest first. For loop entry "
        "prefer episode_handoff."
    ),
    "episode_promote": (
        "Promote a journal entry (episode) into a durable memory through "
        "memory_write, with its gates. Loop state belongs in episodes; at "
        "session close, promote the takeaways that hardened. The episode is "
        "deleted once the memory commits."
    ),
    "memory_proposals": (
        "Review the write-reflex proposal queue: durable statements the Stop "
        "hook captured but never saved. Actions: list (default), accept "
        "(needs proposal_id and scopes), dismiss. Nothing is written without "
        "an explicit accept."
    ),
}


__all__ = ["SHORT_DESCRIPTIONS"]
