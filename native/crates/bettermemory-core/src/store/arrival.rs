//! What a memory that another device sends has to pass here.

use super::received::{refused, Limits, Stop};
use crate::control_tokens::find_control_tokens;
use crate::credentials::spans::find_credential_markers;
use crate::handler_checks::{utf8_len, validate_content_size, validate_scope_count};
use crate::pyvalue::PyStr;
use crate::sync::content::{Outside, Record};
use crate::unicode;

/// What one link, scope, claim or line costs beside its text.
const ENTRY_BYTES: usize = 8;

/// Whose words are in a copy that arrives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Own {
    /// All are this store's.
    All,
    /// The text is, and how it is filed. That it was removed, or written
    /// after outside input, is the other device's to say.
    Filed,
    /// The text alone is.
    Text,
    Nothing,
}

/// The checks a memory written here passes: its size, and no secret or
/// control token in any text of it.
///
/// What is this store's `own` is not asked again ([`super::received`]).
pub(super) fn check_arrival(
    record: &Record,
    outside: Option<&Outside>,
    limits: Limits,
    own: Own,
) -> Result<(), Stop> {
    if own == Own::All {
        return Ok(());
    }
    let fields = record.fields();
    let body = &fields.body;
    let of = |e: crate::handler_checks::CheckError| {
        refused(unicode::to_string(e.message()).unwrap_or_else(|| "its text is not valid".into()))
    };
    let mut others: Vec<&PyStr> = Vec::new();
    if own == Own::Nothing {
        if body
            .iter()
            .all(|c| char::from_u32(*c).is_some_and(char::is_whitespace))
        {
            return Err(refused("it says nothing"));
        }
        let what = unicode::cps("content");
        validate_content_size(body, limits.max_content_bytes, &what).map_err(of)?;
        utf8_len(body).map_err(of)?;
        others.extend(&fields.claims);
    }
    if own != Own::Filed {
        validate_scope_count(fields.scopes.len(), limits.max_scopes).map_err(of)?;
        let links = match record {
            Record::Active(memory) => &memory.links,
            Record::Removed(_, links) => links,
        };
        others.extend(links.iter().filter_map(|l| l.note.as_ref()));
        others.extend(&fields.scopes);
        if let Some(actor) = &fields.actor {
            others.extend(actor.client.iter().chain(&actor.model));
        }
    }
    if let Some(outside) = outside {
        others.extend(outside.tools.iter().chain(&outside.owner_lines));
    }
    if let Record::Removed(dead, _) = record {
        others.push(&dead.removed_reason);
    }
    // Each is counted as an entry too, or empty ones would be free.
    let mut size = 0;
    for other in &others {
        size += utf8_len(other).map_err(of)? + ENTRY_BYTES;
    }
    if limits.max_content_bytes > 0 && size as u64 > limits.max_content_bytes as u64 {
        return Err(refused(format!(
            "its links, scopes and claims are too long: {size} bytes"
        )));
    }
    others.extend((own == Own::Nothing).then_some(body));
    for part in others {
        if let Some(hit) = find_credential_markers(part).first() {
            return Err(refused(format!(
                "it looks like it holds a secret ({})",
                hit.kind
            )));
        }
        if let Some(hit) = find_control_tokens(part).first() {
            return Err(refused(format!("it holds a control token ({})", hit.kind)));
        }
    }
    Ok(())
}
