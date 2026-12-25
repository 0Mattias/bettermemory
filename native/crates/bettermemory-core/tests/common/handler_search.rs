//! The harness of `handler_search.jsonl` (`gen_handler_search`):
//! `memory_search` whole over `search_store.jsonl`'s main store rebuilt
//! as `common::search_front` rebuilds it, with the generator's doubles:
//! the links admission ([`Links`]), the store whose relation reads answer
//! from the row's script ([`Scripted`]), a session whose tokens count
//! from zero ([`Counting`]), and a caller outside any repository (no
//! origin, no anchoring, passes never opened) whose verdict's path drift
//! reports the row's `missing` paths, each cited by a claim.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::attestation_paths::PathRefs;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::{self as budget, Progresses, Scope};
use bettermemory_core::handlers::search_request::front::{Behavior, Deps, Request};
use bettermemory_core::handlers::search_request::hits::{
    memory_search, Admissions, KeptError, Machine, Relations, SearchError,
};
use bettermemory_core::handlers::search_request::width::Width;
use bettermemory_core::in_force::{Inbound, LinkReader};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Memory, Origin};
use bettermemory_core::response_objections::{
    AdmissionError, LinkMap, ObjectionAdmission, ObjectionStore, ReadError,
};
use bettermemory_core::response_rows::ResponseBuilder;
use bettermemory_core::response_trust::{Row, TrustRows};
use bettermemory_core::session::{self, SessionState};
use bettermemory_core::standing::{StandingRow, StandingStore};
use bettermemory_core::store::pool::PoolReader;
use bettermemory_core::store::provenance::TrustRow;
use bettermemory_core::store::reads::scopes_for;
use bettermemory_core::store::record_reads::{load_one, ReadError as LoadError};
use bettermemory_core::unicode;
use bettermemory_core::verify_anchoring::anchor::{Anchoring, ClaimAnchor};
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use serde_json::{json, Value};

use super::commit_legs::Scripted as NoPasses;
use super::search_front::{self as sf, compact, cps, py, row_json, Adm, NoPaths, Rec, Unrooted};

pub const FILE: &str = "handler_search.jsonl";

pub type Log = Rc<RefCell<Vec<Value>>>;

fn text(t: &[u32]) -> String {
    unicode::to_string(t).expect("text")
}

/// `admission.on(LINKS)`: every id admitted but the hidden ones, drift
/// counted for none; each call logged. Clones share the log.
#[derive(Clone)]
pub struct Links {
    pub hidden: Rc<HashSet<String>>,
    pub log: Log,
}

impl ObjectionAdmission for Links {
    fn prime(&mut self, ids: &[PyStr]) -> Result<(), AdmissionError> {
        let ids: Vec<String> = ids.iter().map(|i| text(i)).collect();
        self.log.borrow_mut().push(json!(["prime", ids]));
        Ok(())
    }
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, AdmissionError> {
        let id = text(id);
        self.log.borrow_mut().push(json!(["admits_id", id]));
        Ok(!self.hidden.contains(&id))
    }
}

impl KeptError for Links {
    fn kept(&self) -> Option<AdmissionError> {
        None
    }
}

impl DriftScope for Links {
    fn prime(&mut self, ids: &[String]) {
        self.log.borrow_mut().push(json!(["prime", ids]));
    }
    fn drift_counts(&mut self, id: &str) -> bool {
        self.log.borrow_mut().push(json!(["drift_counts", id]));
        false
    }
}

/// The real store's connection, but for the relations' reads, which
/// answer from the script by the generator's rules; each scripted read
/// logged.
pub struct Scripted<'c> {
    pub conn: &'c rusqlite::Connection,
    pub script: Value,
    pub reads: Log,
}

fn edges(rows: &[&Value], other: usize) -> Vec<(PyStr, PyStr, Option<PyStr>)> {
    rows.iter()
        .map(|r| {
            (
                cps(r[1].as_str().expect("type")),
                cps(r[other].as_str().expect("id")),
                r[3].as_str().map(cps),
            )
        })
        .collect()
}

fn script_row(v: &Value) -> Row {
    match &py(v) {
        PyValue::Dict(pairs) => pairs.clone(),
        other => panic!("an event: {other:?}"),
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|i| i.as_str().expect("id").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

impl Scripted<'_> {
    fn log(&self, entry: Value) {
        self.reads.borrow_mut().push(entry);
    }
}

impl ObjectionStore for Scripted<'_> {
    fn open_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, ReadError> {
        self.log(json!(["open_conflict_pairs"]));
        let word = |v: &Value| cps(v.as_str().expect("an id"));
        let pairs = self.script["pairs"].as_array().into_iter().flatten();
        Ok(pairs
            .map(|p| (word(&p[0]), word(&p[1]), word(&p[2])))
            .collect())
    }

    fn links_for_many(&mut self, ids: &[PyStr]) -> Result<LinkMap, ReadError> {
        let mut wanted: Vec<String> = Vec::new();
        for id in ids.iter().map(|i| text(i)) {
            if !wanted.contains(&id) {
                wanted.push(id);
            }
        }
        self.log(json!(["links_for_many", wanted]));
        let rows: Vec<&Value> = self.script["links"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        let key = |r: &&Value, a: usize, b: usize| {
            (
                r[a].as_str().unwrap_or("").to_owned(),
                r[1].as_str().unwrap_or("").to_owned(),
                r[b].as_str().unwrap_or("").to_owned(),
            )
        };
        Ok(wanted
            .iter()
            .map(|id| {
                let mut out: Vec<&Value> = rows.iter().copied().filter(|r| r[0] == *id).collect();
                out.sort_by_key(|r| key(r, 0, 2));
                let mut inb: Vec<&Value> = rows.iter().copied().filter(|r| r[2] == *id).collect();
                inb.sort_by_key(|r| key(r, 2, 0));
                (cps(id), (edges(&out, 2), edges(&inb, 0)))
            })
            .collect())
    }

    fn load_one(&mut self, id: &[u32]) -> Result<Memory, ReadError> {
        // The store's own read: a record it lacks or holds as a tombstone
        // raises the class the link reads skip.
        load_one(self.conn, id).map_err(|e| match e {
            LoadError::Raised {
                class: "MemoryNotFoundError",
                ..
            } => ReadError::MemoryNotFound,
            LoadError::Raised {
                class: "TombstonedError",
                ..
            } => ReadError::Tombstoned,
            other => ReadError::Other(format!("{other:?}")),
        })
    }

    fn records_linking_to(
        &mut self,
        _ids: &[PyStr],
        _admit: Option<bettermemory_core::response_objections::Admit<'_>>,
    ) -> Result<Vec<Memory>, ReadError> {
        panic!("the links table answers: no fallback read")
    }

    fn scopes_for(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Vec<PyStr>)>, ReadError> {
        let ids: Vec<String> = ids.iter().map(|i| text(i)).collect();
        Ok(scopes_for(self.conn, &ids)
            .map_err(|_| ReadError::Sqlite)?
            .into_iter()
            .map(|(k, v)| (cps(&k), v))
            .collect())
    }

    fn negative_uses(&mut self, since: &DateTime) -> Result<Vec<Row>, ReadError> {
        self.log(json!(["negative_uses", since.isoformat()]));
        Ok(self.script["negative"]
            .as_array()
            .into_iter()
            .flatten()
            .map(script_row)
            .collect())
    }

    fn events_of_kinds(
        &mut self,
        kinds: &[&str],
        since: &DateTime,
        naming: Option<&[PyStr]>,
    ) -> Result<Vec<Row>, ReadError> {
        let mut named: Vec<String> = naming.expect("named ids").iter().map(|i| text(i)).collect();
        named.sort();
        self.log(json!(["events_of_kinds", kinds, since.isoformat(), named]));
        Ok(self.script["uses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| {
                kinds.contains(&e["kind"].as_str().unwrap_or(""))
                    && names(&e["ids"]).iter().any(|i| named.contains(i))
            })
            .map(script_row)
            .collect())
    }
}

impl LinkReader for Scripted<'_> {
    fn inbound_links(&mut self, _: &[String], _: &[&str]) -> HashMap<String, Vec<Inbound>> {
        HashMap::new()
    }
    fn held_ids(&mut self, _: &[String]) -> HashSet<String> {
        HashSet::new()
    }
}

impl StandingStore for Scripted<'_> {
    fn body_of(&mut self, _id: &str) -> Option<PyStr> {
        None
    }
    fn standing_rows(&mut self, ids: Option<&[String]>) -> Vec<StandingRow> {
        let ids = ids.expect("ids").to_vec();
        self.log(json!(["standing_rows", ids]));
        self.script["standing"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| ids.iter().any(|i| r["id"] == *i))
            .map(|r| StandingRow {
                id: r["id"].as_str().expect("id").to_owned(),
                category: r["category"].as_str().map(str::to_owned),
                updated: r["updated"].as_str().expect("updated").to_owned(),
                scopes: names(&r["scopes"]).iter().map(|s| cps(s)).collect(),
                recorded: r["recorded"].as_str().map(cps),
                log_mac: r["log_mac"].as_str().map(str::to_owned),
                probability: r["probability"].as_f64(),
                body_sha256: r["body_sha256"].as_str().map(str::to_owned),
            })
            .collect()
    }
    fn digest_unanswered_ids(&mut self) -> Option<Vec<String>> {
        panic!("not read by a search")
    }
    fn returned_rows(&mut self, ids: Option<&[String]>) -> Vec<(String, String)> {
        let ids = ids.expect("ids").to_vec();
        self.log(json!(["returned_rows", ids]));
        // A dict: each id once, in the script's order.
        let mut out: Vec<(String, String)> = Vec::new();
        for id in names(&self.script["returned"]) {
            if ids.contains(&id) && !out.iter().any(|(seen, _)| *seen == id) {
                out.push((id, "v".to_owned()));
            }
        }
        out
    }
    fn standing_candidate_ids(&mut self, _tau: Option<f64>) -> Option<Vec<String>> {
        panic!("not read by a search")
    }
    fn get_many(&mut self, _ids: &[String]) -> Vec<Memory> {
        panic!("not read by a search")
    }
    fn tombstone_links(
        &mut self,
        _id: &str,
    ) -> Result<Vec<bettermemory_core::records::MemoryLink>, bettermemory_core::standing::ReadError>
    {
        panic!("not read by a search")
    }
}

impl TrustRows for Scripted<'_> {
    type Error = ();
    fn trust_rows(&self, ids: &[String]) -> Result<Option<Vec<(String, TrustRow)>>, ()> {
        self.log(json!(["trust_rows", ids]));
        let Some(trust) = self.script["trust"].as_object() else {
            return Ok(None);
        };
        Ok(Some(
            trust
                .iter()
                .filter(|(k, _)| ids.contains(k))
                .map(|(k, v)| {
                    (
                        k.clone(),
                        TrustRow {
                            label: v[0].as_str().expect("label").to_owned(),
                            verified_at: v[1].as_str().map(str::to_owned),
                        },
                    )
                })
                .collect(),
        ))
    }
}

/// `secrets.token_hex(8)` counting from zero, `time.time()` fixed.
pub struct Counting {
    pub next: u64,
    pub time: f64,
}

impl session::Effects for Counting {
    fn time(&mut self) -> f64 {
        self.time
    }
    fn token_hex8(&mut self) -> String {
        let t = format!("{:016x}", self.next);
        self.next += 1;
        t
    }
}

/// One row's run: the answer (or the error's class), the recorder's rows,
/// the scripted reads and the links admission's calls, as the generator
/// writes them.
pub struct Ran {
    pub answer: Result<Value, String>,
    pub recorded: Value,
    pub reads: Value,
    pub links: Value,
}

fn scopes(v: Option<&Value>) -> Option<Vec<PyStr>> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().map(|s| cps(s.as_str().expect("scope"))).collect())
}

/// The class a [`SearchError`] stands for, as the generator writes it.
pub fn class<P: std::fmt::Debug, T: std::fmt::Debug>(e: &SearchError<P, T>) -> String {
    match e {
        SearchError::Front(f) => sf::error_class(f),
        other => format!("{other:?}"),
    }
}

/// The caller a run stands for: its links admission and its origin. The
/// generator's is [`Links`] and no origin.
pub struct Caller<L> {
    pub links: L,
    pub origin: Option<Origin>,
}

/// `memory_search` over one row, the clock at `now`, as the generator
/// runs it: the [`Links`] double and a caller with no origin.
pub fn run(opened: &sf::Opened, header: &Value, row: &Value, now: DateTime) -> Ran {
    let links = Links {
        hidden: Rc::new(names(&row["extra"]["hidden"]).into_iter().collect()),
        log: Log::default(),
    };
    let log = Rc::clone(&links.log);
    let mut ran = run_as(
        opened,
        header,
        row,
        now,
        Caller {
            links,
            origin: None,
        },
    );
    ran.links = Value::Array(log.borrow().clone());
    ran
}

/// A row's stale days: the response builder's and the verdict's
/// (`behavior.verification_stale_days`), each the header's unless the row
/// names its own.
pub fn stale_days(header: &Value, extra: &Value) -> (i64, i64) {
    let base = header["stale_after_days"].as_i64().expect("stale days");
    let of = |key: &str| extra.get(key).and_then(Value::as_i64).unwrap_or(base);
    (of("stale_after_days"), of("verification_stale_days"))
}

/// `memory_search` over one row for `caller`; the links admission's calls
/// are not logged here (`links` is null).
pub fn run_as<L>(
    opened: &sf::Opened,
    header: &Value,
    row: &Value,
    now: DateTime,
    caller: Caller<L>,
) -> Ran
where
    L: ObjectionAdmission + DriftScope + KeptError + Clone,
{
    let req = &row["request"];
    let extra = &row["extra"];
    let width = req.get("max_results").map_or(PyValue::None, py);
    let mode = req.get("mode").map_or(PyValue::None, py);
    let default_width = PyValue::int(5);
    let default_mode = PyValue::str("hybrid");
    let scope_list = scopes(req.get("scopes"));
    let exclude_list = scopes(req.get("exclude_scopes"));
    let request = Request {
        query: req["query"].as_str().expect("query"),
        scopes: scope_list.as_deref(),
        exclude_scopes: exclude_list.as_deref(),
        max_results: Width::Value(&width),
        mode: &mode,
        auto_scope: req
            .get("auto_scope")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        since_prior_session: req
            .get("since_prior_session")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        client: req.get("client").and_then(Value::as_str),
        model: req.get("model").and_then(Value::as_str),
    };
    let expand_top = req
        .get("expand_top")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut fx = Counting {
        next: 0,
        time: header["time"].as_f64().expect("time"),
    };
    let state = Arc::new(SessionState::new(&mut fx));
    for scope in names(&extra["disabled"]) {
        state.lock().disable(cps(&scope));
    }
    let mut rec = Rec {
        session: cps(extra
            .get("session")
            .and_then(Value::as_str)
            .unwrap_or("s-request")),
        rows: Vec::new(),
    };
    let harness = extra.get("harness").and_then(Value::as_str).map(cps);
    let (stale, verification_stale) = stale_days(header, extra);
    let responses = ResponseBuilder {
        stale_after_days: stale,
    };
    let pools = PoolReader::new(&opened.store);
    let who = row["who"].as_str().expect("who");
    let table = &opened.admissions[who];
    let conn = opened.store.connection();
    let mut adm = Adm::new(table, conn);
    let Caller { links, origin } = caller;
    let reads = Log::default();
    let mut store = Scripted {
        conn,
        script: row["store"].clone(),
        reads: Rc::clone(&reads),
    };
    let nothing = extra.get("nothing").and_then(Value::as_str).map(cps);
    let mut passes = NoPasses::new(&json!({}), Rc::default());
    let mut scope = Scope::default();
    let progresses: Progresses<usize> = Progresses::default();
    let key = budget::Store::Keyed(0usize);
    let mut drift = Unrooted::default();
    // The row's `missing` paths, each checked, missing and cited by a
    // claim; else nothing.
    let missing = names(&extra["missing"]);
    let mut path_drift = move |_: &PyStr,
                               _: &PathRefs<'_>,
                               _: &PathRefs<'_>,
                               _: Option<&[u32]>,
                               _: Option<&ClaimAnchor>| PathDriftReport {
        checked: missing.clone(),
        missing: missing.clone(),
        claim_anchored_missing: missing.clone(),
        ..PathDriftReport::default()
    };
    let mut clock = move || now;
    let result = {
        let mut deps = Deps {
            store: &opened.store,
            pools: &pools,
            sessions: &state,
            session_key: None,
            session_fx: &mut fx,
            recorder: &mut rec,
            harness_session: harness.as_deref(),
            behavior: Behavior {
                default_max_results: Width::Value(&default_width),
                search_mode: &default_mode,
                recency_boost_half_life_days: 30.0,
                conversational: true,
            },
            responses: &responses,
            clock: &mut clock,
        };
        let machine = Machine {
            passes: &mut passes,
            scope: &mut scope,
            progresses: &progresses,
            store_key: &key,
            flavour: Flavour::Posix,
            origin,
            anchoring: None::<&mut Anchoring>,
            paths: &NoPaths,
            drift: &mut drift,
            path_drift: &mut path_drift,
        };
        let admissions = Admissions {
            search: &mut adm,
            nothing,
            links,
            table,
        };
        let trust = Scripted {
            conn,
            script: row["store"].clone(),
            reads: Rc::clone(&reads),
        };
        let mut relations = Relations {
            objections: &mut store,
            standing: &mut Scripted {
                conn,
                script: row["store"].clone(),
                reads: Rc::clone(&reads),
            },
            tau_set: extra.get("tau").and_then(Value::as_bool).unwrap_or(true),
        };
        memory_search(
            &mut deps,
            &request,
            expand_top,
            admissions,
            machine,
            &mut relations,
            &trust,
            verification_stale,
        )
    };
    let answer = result
        .map(|rows| {
            Value::Array(
                rows.into_iter()
                    .map(|r| compact(&PyValue::Dict(r)))
                    .collect(),
            )
        })
        .map_err(|e| class(&e));
    let recorded = Value::Array(rec.rows.iter().map(|(k, r)| row_json(k, r)).collect());
    let reads = Value::Array(reads.borrow().clone());
    Ran {
        answer,
        recorded,
        reads,
        links: Value::Null,
    }
}
