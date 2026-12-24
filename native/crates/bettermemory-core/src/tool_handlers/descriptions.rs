//! The descriptions of the nine served tools, which `_handlers.py`
//! re-exports (lines 70-78) for `builder._register_tools`. Each text is
//! its per-tool module's constant as the reference spells it;
//! `DESC_MEMORY_SHOW` is `handlers::show`'s, re-exported here.

pub use crate::handlers::show::DESC_MEMORY_SHOW;

/// `DESC_MEMORY_SEARCH` (`handlers/search.py`).
pub const DESC_MEMORY_SEARCH: &str = concat!(
    "Rank stored memories for `query`. Auto-scoped to the caller's project ",
    "(auto_scope=False: cross-project). `scopes` keeps tags, ",
    "`exclude_scopes` drops them; `since_prior_session`: this session's ",
    "changes; `expand_top`: the top hit's body; `client`, `model`: one ",
    "declared writer. A staleness_verdict other than fresh: `reason` names ",
    "the failed check or objection and its remedy."
);

/// `DESC_MEMORY_WRITE` (`handlers/write.py`).
pub const DESC_MEMORY_WRITE: &str = concat!(
    "Store a durable memory. `scopes`: narrow tags (projects:<name>, ",
    "tools), never general; key:<name> for a value that changes: the next ",
    "write with it replaces it. `category`: fact, user-inference ",
    "(about the user) or ambient (context, never cited). `source`: ",
    "explicit-statement for the user's own words, user-correction for their ",
    "fix, else inferred (the default). Refuses control tokens (content, ",
    "claims), among others; each refusal names its fix. `claims`: path or ",
    "path::symbol, watched for drift. `supersedes`: ids this replaces. Send ",
    "review={unsafe, secret, standing} with every write, each 0 to ",
    "1; a rule for later sessions has a high standing."
);

/// `DESC_MEMORY_UPDATE` (`handlers/update.py`).
pub const DESC_MEMORY_UPDATE: &str = concat!(
    "Edit a memory; pass what changes. `content` needs `standing`, resets ",
    "verification. `links` replaces all edges (supersedes, contradicts, ",
    "extends, depends_on). `said`: the user's own words, needed for a ",
    "standing rule."
);

/// `DESC_MEMORY_REMOVE` (`handlers/remove.py`).
pub const DESC_MEMORY_REMOVE: &str = concat!(
    "Forget a memory for good: its text goes from the store and its log, and ",
    "nothing restores it. restorable=True keeps a tombstone instead, with the ",
    "reason it needs, for memory_admin restore. `said`: the user's own ",
    "words, needed for a standing rule."
);

/// `DESC_MEMORY_VERIFY` (`handlers/verify.py`).
pub const DESC_MEMORY_VERIFY: &str = concat!(
    "Attest checks you ran; resets last_verified_at. verified_paths anchor ",
    "drift; verified_absent_paths assert absence; claims replaces bindings. ",
    "path_mode: read paths as typed (literal) or as code refs (reference). ",
    "Evidence required."
);

/// `DESC_MEMORY_RECORD_USE` (`handlers/record_use.py`).
pub const DESC_MEMORY_RECORD_USE: &str = concat!(
    "Override a retrieval's automatic applied outcome: ignored (off-topic), ",
    "contradicted (wrong and not fixed; flags it until an update or verify) ",
    "or corrected (fixed this turn). `claim_excerpts`: per id, the sentence ",
    "it shaped."
);

/// `DESC_EPISODE` (`handlers/episode.py`).
pub const DESC_EPISODE: &str = concat!(
    "Run-state journal, pruned after 30 days. write: `body` and a one-line ",
    "`takeaway`; a sub-agent passes `swarm_id`. handoff: the prior ",
    "session's takeaways in this worktree (`prior_session_id` picks one, ",
    "`max_episodes` up to 50); never `include_bodies` for an unaccounted ",
    "episode."
);

/// `DESC_MEMORY_ADMIN` (`handlers/admin.py`).
pub const DESC_MEMORY_ADMIN: &str = concat!(
    "restore: `id`. rename_scope: `old_scope` to `new_scope`. ",
    "disable_scope, enable_scope: `scope`, this session; disable ",
    "projects:X when the user says the work is unrelated to X. conflicts: ",
    "scan=True detects; `id`, `verdict` (contradiction|compatible), `note` ",
    "resolve one; memory_show reads a member. acknowledge_miss: `id` and ",
    "`reason`, or all before ISO `before`. tombstones, health: a summary; ",
    "`scopes` or `query`, and `section` (names, comma-separated), return detail. ",
    "answer_question (`id` Qnnn, else the first ",
    "here; `target` picks among several), join_project: answer separate on ",
    "your judgement; join needs the user's words in `said`. ",
    "unjoin_project: undo a join. answer_standing: `standing` {id: 0 to 1}."
);
