//! The outside-input label at the tools' door (`outside_input.py`): which
//! calls read text from outside the user and the machine
//! (`is_outside_tool`), the table of the outside tools each harness
//! session called (`OutsideSeen`), the PreToolUse note (`note_pre_tool`)
//! and the lines of a body the user typed (`owner_lines`). The label's row
//! is written by the live tools (`live::guard`, `label_committed`); its
//! confirmation (`confirm`, `pending`) belongs to the command line.

use std::sync::{Mutex, MutexGuard};

use crate::daemon_hooks::HeardReads;
use crate::pyvalue::{PyStr, PyValue};
use crate::rule_line::{line_sha, rule_lines, spellings};

/// `LABEL_KIND`, the state row a labeled commit writes.
pub const LABEL_KIND: &str = "outside_input";
/// `CONFIRMED_KIND`, the row confirming writes.
pub const CONFIRMED_KIND: &str = "outside_confirmed";
/// `MAX_TOOLS`: the distinct tools a row names, first seen first.
pub const MAX_TOOLS: usize = 8;
/// `MAX_SESSIONS`: the sessions noted, least recently noted dropped.
pub const MAX_SESSIONS: usize = 500;

const OWN_PLUGIN_PREFIX: &str = "plugin_bettermemory_";
const WEB_TOOLS: [&str; 2] = ["WebFetch", "WebSearch"];
const RESOURCE_TOOLS: [&str; 2] = ["ReadMcpResourceTool", "ListMcpResourcesTool"];

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

fn starts(text: &[u32], prefix: &str) -> Option<usize> {
    let n = prefix.chars().count();
    (text.len() >= n && is(&text[..n], prefix)).then_some(n)
}

/// `_own_server`: `bettermemory`, or `plugin_bettermemory_` and one or
/// more of `[A-Za-z0-9_-]`.
fn own_server(server: &[u32]) -> bool {
    if is(server, "bettermemory") {
        return true;
    }
    starts(server, OWN_PLUGIN_PREFIX).is_some_and(|n| {
        let rest = &server[n..];
        !rest.is_empty()
            && rest.iter().all(|&c| {
                char::from_u32(c).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            })
    })
}

/// `_mcp_server`: the server of an `mcp__<server>__<tool>` name.
fn mcp_server(name: &[u32]) -> Option<&[u32]> {
    let rest = &name[starts(name, "mcp__")?..];
    let at = rest.windows(2).position(|w| w == [0x5F, 0x5F])?;
    let server = &rest[..at];
    (!server.is_empty()).then_some(server)
}

/// `is_outside_tool(name, tool_input)`.
pub fn is_outside_tool(name: &PyValue, tool_input: Option<&PyValue>) -> bool {
    let PyValue::Str(name) = name else {
        return false;
    };
    if WEB_TOOLS.iter().any(|t| is(name, t)) {
        return true;
    }
    if RESOURCE_TOOLS.iter().any(|t| is(name, t)) {
        let server = match tool_input {
            Some(input @ PyValue::Dict(_)) => input.get("server"),
            _ => None,
        };
        return !matches!(server, Some(PyValue::Str(s)) if own_server(s));
    }
    mcp_server(name).is_some_and(|server| !own_server(server))
}

type Notes = Vec<((PyStr, PyStr), Vec<PyStr>)>;

/// `OutsideSeen`: per (store path, session), the outside tools called, in
/// recency order of the sessions (least recently noted first).
#[derive(Debug, Default)]
pub struct OutsideSeen {
    tools: Mutex<Notes>,
}

impl OutsideSeen {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Notes> {
        self.tools.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `note(store_path, session, tool)`; `store_path` is `str(store_path)`.
    pub fn note(&self, store_path: &[u32], session: &[u32], tool: &[u32]) {
        let key = (store_path.to_vec(), session.to_vec());
        let mut notes = self.lock();
        let at = match notes.iter().position(|(k, _)| *k == key) {
            Some(at) => {
                let entry = notes.remove(at);
                notes.push(entry);
                notes.len() - 1
            }
            None => {
                notes.push((key, Vec::new()));
                while notes.len() > MAX_SESSIONS {
                    notes.remove(0);
                }
                notes.len() - 1
            }
        };
        let held = &mut notes[at].1;
        if !held.iter().any(|t| t == tool) && held.len() < MAX_TOOLS {
            held.push(tool.to_vec());
        }
    }

    /// `tools(store_path, session)`: nothing for no session or an empty one.
    pub fn tools(&self, store_path: &[u32], session: Option<&[u32]>) -> Vec<PyStr> {
        let Some(session) = session.filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        self.lock()
            .iter()
            .find(|((p, s), _)| p == store_path && s == session)
            .map(|(_, t)| t.clone())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        self.lock().clear();
    }
}

/// `note_pre_tool(store_path, payload)`: whether the payload's call is an
/// outside one, noted under its session where it names one.
pub fn note_pre_tool(seen: &OutsideSeen, store_path: &[u32], payload: &PyValue) -> bool {
    let none = PyValue::None;
    let name = payload.get("tool_name").unwrap_or(&none);
    if !is_outside_tool(name, payload.get("tool_input")) {
        return false;
    }
    if let (Some(PyValue::Str(session)), PyValue::Str(name)) = (payload.get("session_id"), name) {
        if !session.is_empty() {
            seen.note(store_path, session, name);
        }
    }
    true
}

/// `owner_lines(store_path, checkout, body)`: the hashes of the rule lines
/// of `body` the prompt hook saw the user type in `checkout`, in body
/// order. A line no hook saw is not taken as the user's.
pub fn owner_lines(
    heard: &dyn HeardReads,
    store_path: &[u32],
    checkout: Option<&[u32]>,
    body: &[u32],
) -> Vec<PyStr> {
    let Some(checkout) = checkout.filter(|c| heard.words_seen(store_path, c)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in rule_lines(body) {
        let typed = spellings(&line)
            .iter()
            .any(|s| heard.words_hold(store_path, checkout, s));
        if let Some(sha) = line_sha(&line).filter(|sha| typed && !out.contains(sha)) {
            out.push(sha);
        }
    }
    out
}
