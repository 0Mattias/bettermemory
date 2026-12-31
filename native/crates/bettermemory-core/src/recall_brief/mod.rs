//! `recall_brief.py`: the session brief's selection pieces, the
//! transcript reads of the compact signal, and the orphan notice; and
//! `brief_text.py`, the brief's text.
//!
//! The module is cut in three units (README, "The session brief's
//! pieces"):
//!
//! - recall_brief-1, built: `_suppressed_reason`, `_ranked_by`,
//!   `_delivered` and `_ranked` ([`select`]), and `brief_text.py` whole
//!   ([`render`]);
//! - recall_brief-2, built: `COMPACT_MARKER_WINDOW_SECONDS`,
//!   `_marker_near`, `_CONVERSATION_TYPES`, `_EVER`,
//!   `HOOK_TIMEOUT_SECONDS`, `_session_went_on`, `_AGENT_ID`,
//!   `_subagents_folder`, `_subagent_transcript`, `SUBAGENT_WAIT_SECONDS`,
//!   `SUBAGENT_TRANSCRIPTS_READ`, `_HEAD_BYTES`, `_first_stamp`,
//!   `_agent_type` and `_subagent_marker_near` (64, 212-455): the reads
//!   behind `recall::compact::TranscriptLeaves` ([`transcript_reads`]);
//! - recall_brief-3, built: the orphan notice (`_NOTICE_PATH_CHARS`,
//!   `_home_as_tilde`, `_notice_path`, `_down_command`, `orphan_notice`,
//!   458-518) over `store::create::store_orphans` ([`orphan`]).

pub mod orphan;
pub mod render;
pub mod select;
pub mod transcript_reads;

pub use orphan::{
    down_command, home_as_tilde, notice_path, orphan_notice, shlex_quote, NoticeHost, OrphanError,
    NOTICE_PATH_CHARS,
};
pub use render::{
    lay_out, opening, BriefTextError, Item, Layout, CEILING, CHANGED_MARK, CUT_MARK, DISPUTED_MARK,
    HEADER, KEPT, LABELS, OPENING_ONE, OPENING_TWO, RULE_SHARES, VALUE_SHARE, WAITS_MARK,
};
pub use select::{
    delivered, ranked, ranked_by, suppressed_reason, BriefAdmission, DeliveredError, TrustRead,
};
pub use transcript_reads::{
    subagents_folder, TranscriptReads, COMPACT_MARKER_WINDOW_SECONDS, HOOK_TIMEOUT_SECONDS,
    SUBAGENT_TRANSCRIPTS_READ, SUBAGENT_WAIT_SECONDS,
};
