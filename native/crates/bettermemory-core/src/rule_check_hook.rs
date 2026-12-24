//! `rule_check.pre_tool_check` past the route's gates, over the live
//! tools: `checked_targets`, then `find_rules` (`rule_check.py` 125-192)
//! on the store the worker lends (`LiveTools::with_deps`), then the
//! ledger and the answer ([`rule_check::paused`]), all under
//! `@hook_body("pre-tool")`.
//!
//! `find_rules` reads, in the reference's order: the caller as every
//! hook resolves it (`recall_hook::HookCall`, `_resolve_caller`) and its
//! admission on `SEARCH_AUTO_SCOPE` (`recall_hook::admission_for`); the
//! standing ids (`standing::standing_ids`); the search pool for
//! `RULE_PROBE` under the `POOL_PREFILTER` admission
//! (`PoolReader::resolve_search_pool`); `in_force`; the records
//! (`record_reads::load_many`) as `recall_brief._delivered` keeps them;
//! their trust rows, each record quoted only under a label in
//! [`QUOTED_PROVENANCE`]; and the outside-input labels
//! (`outside_label::withheld`).

use std::collections::{HashMap, HashSet};

use crate::daemon_hooks::{rule_answer, Heard, RuleArgs};
use crate::fsdata::StdFs;
use crate::in_force::{in_force, RecordView};
use crate::live::standing::bound;
use crate::live::{Call, Deps, LiveTools};
use crate::outside_label::withheld;
use crate::pyvalue::{py_str_limited, PyError, PyStr, PyValue};
use crate::recall::turn::{Resolved, TurnHost};
use crate::recall_brief::select::delivered;
use crate::recall_hook::{admission_for, hook_body, posix_path_text, HookCall, HookLog};
use crate::recall_prompt::PyException;
use crate::rule_check::{answer, paused, LedgerFs, RuleLine, RULE_PROBE};
use crate::rule_line::{line_sha, rule_lines};
use crate::rule_targets::{checked_targets, Host as TargetHost};
use crate::standing::standing_ids;
use crate::store::caller::{self, Membership, Surface};
use crate::store::pool::{Filters, PoolReader, POOL_SIZE};
use crate::store::{digest, record_reads};
use crate::store_bind::errors;
use crate::tool_handlers::Failure;
use crate::unicode::cps;
use crate::verify_candidates::scan::UserHome;

/// The hook event of `@hook_body`.
pub const PRE_TOOL_EVENT: &str = "pre-tool";

/// `rule_check.QUOTED_PROVENANCE`: the labels of the records whose rule
/// lines may stop a tool call. A record the brief delivers under any
/// other label (`synced`, from another of the owner's devices) stops
/// none.
pub const QUOTED_PROVENANCE: [&str; 2] = ["local", "imported"];

fn exception(class: &str, message: &[u32]) -> PyException {
    PyException {
        class: class.to_owned(),
        message: message.to_vec(),
    }
}

fn debug(e: &dyn std::fmt::Debug) -> PyException {
    exception("Exception", &cps(&format!("{e:?}")))
}

/// What a read of the bundle raised, as the body's raise.
fn failed(failure: Failure) -> PyException {
    match failure {
        Failure::Value(m) => exception("ValueError", &m),
        Failure::Sqlite(s) => exception("OperationalError", &s.text),
        Failure::Other(m) => exception("Exception", &m),
        other => debug(&other),
    }
}

/// `str(session_id)`, raising as `str` does.
fn str_of(value: &PyValue) -> Result<PyStr, PyException> {
    py_str_limited(value).map_err(|e| {
        let text = match e {
            PyError::RecursionError => {
                "maximum recursion depth exceeded while getting the repr of an object"
            }
            _ => "Exceeds the limit (4300 digits) for integer string conversion",
        };
        exception(e.name(), &cps(text))
    })
}

/// What `find_rules` answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Rules(Vec<RuleLine>),
    /// The membership exchange's question (`Exchange.to_reply()`).
    Asked(PyValue),
}

fn text_ids(ids: &[PyStr]) -> Result<Vec<String>, PyException> {
    ids.iter()
        .map(|i| crate::unicode::to_string(i).ok_or_else(|| debug(&"an id that is not text")))
        .collect()
}

/// `find_rules(store, cfg=, cwd=, origin=None, posted=, session_id=)`.
pub fn find_rules(hook: &mut HookCall<'_>, call: Call<'_>) -> Result<Found, PyException> {
    let resolution = match TurnHost::resolve(hook)? {
        Resolved::Asked(exchange) => {
            let reply = exchange.to_reply().map_err(|e| exception(e.name(), &[]))?;
            return Ok(Found::Asked(reply));
        }
        Resolved::Resolution(r) => Some(r),
        Resolved::Raised => None,
    };
    let (tools, deps) = (call.tools, call.deps);
    let mut admission = admission_for(tools, deps, Surface::SearchAutoScope, resolution.as_ref());
    if admission.nothing().is_some() {
        return Ok(Found::Rules(Vec::new()));
    }
    let mut ids = call
        .standing(|reads, _| standing_ids(reads, &mut admission, None, false))
        .map_err(failed)?;
    let reader = &deps.store.reader;
    let conn = reader.connection();
    let model = Membership::read(conn);
    let table = caller::Admission::new(Surface::PoolPrefilter, resolution.as_ref(), &model)
        .pool_admission(conn)
        .map_err(|e| debug(&e))?;
    let filters = Filters {
        admission: Some(&table),
        ..Filters::default()
    };
    let pools = PoolReader::new(reader);
    let pool = pools
        .resolve_search_pool(RULE_PROBE, &filters, POOL_SIZE, Some(digest::fingerprint()))
        .map_err(|e| debug(&e))?;
    let pooled = text_ids(
        &pool
            .memories()
            .iter()
            .map(|m| m.fields.id.clone())
            .collect::<Vec<_>>(),
    )?;
    drop(pool);
    RecordView::prime(&mut admission, &pooled);
    for id in pooled {
        if !ids.contains(&id) && RecordView::admits_id(&mut admission, &id) {
            ids.push(id);
        }
    }
    if let Some(e) = admission.error() {
        return Err(debug(&e));
    }
    if ids.is_empty() {
        return Ok(Found::Rules(Vec::new()));
    }
    let forced = call
        .standing(|reads, _| Ok(in_force(reads, &ids, &mut admission)))
        .map_err(failed)?;
    if let Some(e) = admission.error() {
        return Err(debug(&e));
    }
    let forced: HashMap<&str, (&str, bool)> = forced
        .iter()
        .map(|f| (f.asked.as_str(), (f.id.as_str(), f.held)))
        .collect();
    let current: Vec<String> = ids
        .iter()
        .filter(|i| {
            forced
                .get(i.as_str())
                .is_none_or(|(id, held)| id == i && !held)
        })
        .cloned()
        .collect();
    let loaded = record_reads::load_many(conn, &current).map_err(|e| debug(&e))?;
    let ring = call.key_ring().map_err(failed)?;
    let mut trust = call.provenance(&ring).map_err(failed)?;
    let memories = match delivered(&mut trust, &loaded).map_err(|e| debug(&e))? {
        Some(m) if !m.is_empty() => m,
        _ => return Ok(Found::Rules(Vec::new())),
    };
    let mids = text_ids(
        &memories
            .iter()
            .map(|m| m.fields.id.clone())
            .collect::<Vec<_>>(),
    )?;
    let asked: Vec<&str> = mids.iter().map(String::as_str).collect();
    let rows = trust
        .trust_rows(&asked)
        .map_err(|e| failed(bound(&errors::provenance(e))))?;
    let labels: HashMap<String, String> = rows
        .unwrap_or_default()
        .into_iter()
        .map(|(id, r)| (id, r.label))
        .collect();
    let naive = |_: &crate::datetime::DateTime| None;
    let wanted: Vec<PyStr> = memories.iter().map(|m| m.fields.id.clone()).collect();
    let outside = withheld(conn, &wanted, &naive).map_err(|e| debug(&e))?;
    let mut found: Vec<RuleLine> = Vec::new();
    let mut seen: HashSet<PyStr> = HashSet::new();
    for (memory, id) in memories.iter().zip(&mids) {
        let label = labels.get(id).map_or("unclassified", String::as_str);
        if !QUOTED_PROVENANCE.contains(&label) {
            continue;
        }
        let waiting = outside.iter().find(|(rid, _)| *rid == memory.fields.id);
        for line in rule_lines(&memory.fields.body) {
            if let Some((_, label)) = waiting {
                let sha = line_sha(&line).ok_or_else(|| exception("UnicodeEncodeError", &[]))?;
                if !label.owner_lines.contains(&sha) {
                    continue;
                }
            }
            if seen.insert(line.clone()) {
                found.push(RuleLine {
                    memory_id: memory.fields.id.clone(),
                    text: line,
                    provenance: cps(label),
                });
            }
        }
    }
    // Newest ids first (ULIDs sort by time), so the latest ruling leads.
    found.sort_by(|a, b| b.memory_id.cmp(&a.memory_id));
    Ok(Found::Rules(found))
}

/// What the body needs past the tools: the account-home lookup the
/// targets' `expanduser` reads and the ledger's file system.
pub struct Sides<'a> {
    pub lookup: &'a dyn Fn(&[u32]) -> UserHome,
    pub ledger: &'a dyn LedgerFs,
}

/// `rule_check.pre_tool_check(payload, config=, store=, cwd=, posted=)`
/// past its session gate and its outside note, on the worker's store.
pub fn pre_tool_check(
    tools: &LiveTools,
    heard: &Heard,
    log: HookLog<'_>,
    args: &RuleArgs,
    sides: &Sides<'_>,
) -> Result<PyValue, PyException> {
    hook_body(PRE_TOOL_EVENT, || {
        let home = tools.host.home.clone();
        let host = TargetHost {
            fs: &StdFs,
            home: home.as_deref(),
            lookup: sides.lookup,
        };
        let targets = checked_targets(&host, &args.payload)?;
        if targets.is_empty() {
            return Ok(rule_answer());
        }
        let session = str_of(&args.session_id)?;
        let answered = tools.with_deps(|deps: &Deps, published| {
            let mut hook = HookCall {
                tools,
                deps,
                heard,
                log,
                cwd: args.cwd.as_deref().map(posix_path_text),
                posted: &args.posted,
                session: session.clone(),
            };
            let call = Call {
                deps,
                tools,
                published,
            };
            Ok(match find_rules(&mut hook, call) {
                Ok(Found::Asked(reply)) => {
                    let ask = PyValue::Dict(vec![(PyValue::str("ask"), reply)]);
                    Ok(answer(None, &[], Some(ask)))
                }
                Ok(Found::Rules(rules)) if rules.is_empty() => Ok(rule_answer()),
                Ok(Found::Rules(rules)) => {
                    paused(sides.ledger, &deps.store.path, &session, &rules, &targets)
                }
                Err(e) => Err(e),
            })
        });
        answered.map_err(failed)?
    })
}
