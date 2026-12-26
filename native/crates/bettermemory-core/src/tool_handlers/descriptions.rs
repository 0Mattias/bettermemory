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
    "declared writer."
);

/// `DESC_MEMORY_WRITE` (`handlers/write.py`).
pub const DESC_MEMORY_WRITE: &str = concat!(
    "Store a durable memory. `scopes`: narrow tags (projects:<name>, ",
    "tools), never general; key:<name> for a value that changes: the next ",
    "write replaces it. everywhere=True, with review.said, only when the ",
    "user means all their work (\"always\", \"in any repo\", a habit) and the text ",
    "names nothing of this repo; if unclear, save it here and say it holds here, ",
    "or ask. `category`: fact, user-inference (about the user), ambient ",
    "(context, never cited) or hunch. `source`: ",
    "explicit-statement for the user's own words, user-correction for their ",
    "fix, else inferred. Refuses control tokens (content, ",
    "claims); a refusal names its fix. `claims`: path or ",
    "path.py::symbol, watched for drift. `supersedes`: ids this replaces. ",
    "Send review={unsafe, secret, standing}, each 0 to 1; a rule for ",
    "later work has high standing."
);

/// `DESC_MEMORY_UPDATE` (`handlers/update.py`).
pub const DESC_MEMORY_UPDATE: &str = concat!(
    "Edit a memory; pass what changes. `content` needs `standing`, resets ",
    "verification. verified=True, alone: checked, still holds. ",
    "`links` replaces all edges (supersedes, contradicts, extends, ",
    "depends_on). `everywhere`: True for every project, False for this one. ",
    "`said`: the user's words, for a rule or guess."
);

/// `DESC_MEMORY_REMOVE` (`handlers/remove.py`).
pub const DESC_MEMORY_REMOVE: &str = concat!(
    "Forget a memory for good, its copies in the log too. restorable=True, ",
    "with a reason, keeps a tombstone for `bettermemory tombstones restore`. ",
    "`said`: the user's words, for a standing rule."
);
