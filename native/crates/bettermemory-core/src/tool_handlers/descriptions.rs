//! The descriptions of the five served tools, which `_handlers.py`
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
    "write replaces it. `category`: fact, user-inference ",
    "(about the user) or ambient (context, never cited). `source`: ",
    "explicit-statement for the user's own words, user-correction for their ",
    "fix, else inferred (the default). Refuses control tokens (content, ",
    "claims); each refusal names its fix. `claims`: path or ",
    "path.py::symbol, watched for drift. `supersedes`: ids this replaces. Send ",
    "review={unsafe, secret, standing} with every write, each 0 to ",
    "1; a rule for later sessions has a high standing."
);

/// `DESC_MEMORY_UPDATE` (`handlers/update.py`).
pub const DESC_MEMORY_UPDATE: &str = concat!(
    "Edit a memory; pass what changes. `content` needs `standing`, resets ",
    "verification. verified=True, alone: you checked it and it still holds. ",
    "`links` replaces all edges (supersedes, contradicts, extends, ",
    "depends_on). `said`: the user's words, for a standing rule."
);

/// `DESC_MEMORY_REMOVE` (`handlers/remove.py`).
pub const DESC_MEMORY_REMOVE: &str = concat!(
    "Forget a memory for good: its text goes from the store and its log, and ",
    "nothing restores it. restorable=True, with a reason, keeps a tombstone ",
    "that `bettermemory tombstones restore` brings back. `said`: the user's ",
    "words, for a standing rule."
);
