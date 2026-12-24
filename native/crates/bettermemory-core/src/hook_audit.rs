//! `hook.audit_transcript`'s front (`hook.py` 289-300): the transcript
//! the Stop names, expanded and read for its turn (`transcript.stop_turn`
//! with the probe's owner prompt), and the reply the audit is given. The
//! audit itself (`run_audit`, over `hook_stop` with a live `StopSide`)
//! is a later unit's.

use std::num::NonZeroUsize;

use crate::capture_hook::files::path_expanduser;
use crate::daemon_hooks::PyException;
use crate::gitfile_rule::follow::fsencode;
use crate::owner_prompt::{Probe, Reference};
use crate::pyvalue::PyStr;
use crate::transcript::stop::{stop_turn, StopTurn};
use crate::transcript::{Opener, CHUNK_BYTES, WALK_BYTES};
use crate::verify_candidates::scan::UserHome;

/// What `run_audit` is given past the front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    /// `str(transcript_path)` after `expanduser`.
    pub path: PyStr,
    pub turn: StopTurn,
    pub assistant: Option<PyStr>,
    /// `"payload"` or `"tail"`, None without a reply.
    pub reply_source: Option<&'static str>,
}

/// The front's inputs past the opener.
pub struct Front<'a> {
    pub transcript_path: &'a [u32],
    pub prompt_id: Option<&'a [u32]>,
    pub assistant_message: Option<&'a [u32]>,
    pub home: Option<&'a [u32]>,
    pub lookup: &'a dyn Fn(&[u32]) -> UserHome,
    pub probe: Probe<'a>,
}

/// `audit_transcript` up to `run_audit`: None where there is nothing to
/// audit (no such regular file, no turn the transcript names).
pub fn audit_front<O: Opener>(opener: &O, f: &Front<'_>) -> Result<Option<Turn>, PyException> {
    let path = path_expanduser(f.transcript_path, f.home, f.lookup)?;
    // `Path.is_file()`: False for a path that does not encode, too.
    let Some(bytes) = fsencode(&path) else {
        return Ok(None);
    };
    if !opener.is_file(&bytes) {
        return Ok(None);
    }
    let owner = Reference { probe: f.probe };
    let chunk = NonZeroUsize::new(CHUNK_BYTES).expect("a chunk of bytes");
    let turn = stop_turn(opener, &owner, &bytes, f.prompt_id, chunk, WALK_BYTES).map_err(|e| {
        PyException {
            class: e.name().to_owned(),
            message: Vec::new(),
        }
    })?;
    let Some(turn) = turn else {
        return Ok(None);
    };
    let (assistant, reply_source) = match (f.assistant_message, &turn.reply) {
        (Some(m), _) if !m.is_empty() => (Some(m.to_vec()), Some("payload")),
        (_, Some(r)) => (Some(r.clone()), Some("tail")),
        _ => (None, None),
    };
    Ok(Some(Turn {
        path,
        turn,
        assistant,
        reply_source,
    }))
}
