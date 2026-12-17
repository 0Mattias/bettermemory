//! The record writers inside a batch against `store_batch.jsonl`: every
//! case replayed from the store `store_create.json` pins, opened for
//! writing natively and bound to the membership model
//! ([`MembershipBinding`]); a step at depth 0 runs the writer's own
//! transaction (`in_transaction`'s `own`), a `batch` step holds one
//! transaction across its sub-steps (`batch_with`), each sub-step's writer
//! joining it (`in_transaction`'s `held`, the writer's `Transaction` form),
//! a nested `batch` joining under a savepoint, `raise` rolling the batch
//! (or the nested one) back, a batch whose end refused recorded with its
//! sub-steps (`ended`), and a `raw` hand edit run uncommitted in the
//! transaction the connection is in. The provider replays the step's log-clock and
//! wall-clock readings and minted ids, each exactly once and in the
//! recorded order; the outcome (each sub-step's returned value or
//! refusal), the rows appended (every column), the state's digest with the
//! head and the FTS5 index all equal the reference's; then the native fold
//! check's replay equals the reference's `refold`. POSIX only, as the
//! fixture is; `store_batch_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::State;
use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::handlers::verify::bound::{self, Given};
use bettermemory_core::handlers::verify::handler::Refusal;
use bettermemory_core::handlers::verify::stamp::{stamp, Attested, Catch, Outcome};
use bettermemory_core::handlers::verify::{Machine, Refused};
use bettermemory_core::location_resolve::{Caller, CallerModel, RecordHome};
use bettermemory_core::machine::MachineIdentity;
use bettermemory_core::membership::{MembershipStore, Query};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Memory, Tombstone};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::home::{Answer, Home};
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::record_reads::load_one;
use bettermemory_core::store::tables::EpisodeArgs;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::store::writers::{
    Put, PutTombstone, RecordWriteError, Relink, Trim, Update, Verify, WriteArgs,
};
use bettermemory_core::symbols::{Binding, SymbolCitation, SymbolDriftReport};
use bettermemory_core::{json, unicode};
use common::opened::{self, differing, state};
use common::parity::Ledger;
use common::record_calls::{fixed_answer, fixed_home, py, refusal};
use common::rows::Replay;
use common::stores::scratch;
use common::written;
use serde_json::{json, Value};

/// The step's replay, shared with the binding that owns the provider.
struct Shared(Rc<RefCell<Replay>>);

impl Provider for Shared {
    fn store_id(&mut self) -> std::io::Result<String> {
        self.0.borrow_mut().store_id()
    }
    fn key(&mut self) -> std::io::Result<bettermemory_core::log::Key> {
        self.0.borrow_mut().key()
    }
    fn membership_store_id(&mut self) -> std::io::Result<String> {
        self.0.borrow_mut().membership_store_id()
    }
    fn now(&mut self) -> std::io::Result<bettermemory_core::datetime::DateTime> {
        self.0.borrow_mut().now()
    }
    fn wall_now(&mut self) -> std::io::Result<bettermemory_core::datetime::DateTime> {
        self.0.borrow_mut().wall_now()
    }
    fn engine_version(&self) -> String {
        self.0.borrow().engine_version()
    }
    fn ulid(&mut self) -> std::io::Result<String> {
        self.0.borrow_mut().ulid()
    }
}

const ABORT: &str = "_Abort";

fn abort() -> RecordWriteError {
    RecordWriteError::from(Raised {
        class: ABORT,
        message: String::new(),
    })
}

fn answer_of(v: &Value) -> Option<Answer> {
    let a = v.as_array()?;
    Some(Answer {
        probability: py(&a[0]),
        source: py(&a[1]),
        answered_by: py(&a[2]),
    })
}

fn home_of(v: &Value) -> Option<Home> {
    let h = v.as_array()?;
    Some(Home {
        project: py(&h[0]),
        checkout: py(&h[1]),
        rule: py(&h[2]),
    })
}

fn text(m: &Memory) -> Value {
    Value::String(m.payload_text().expect("payload"))
}

/// One writer's call at the binding's depth: its `Transaction` form in a
/// held batch, its `WritableStore` form outside one.
macro_rules! at_depth {
    ($b:expr, |$tx:ident| $held:expr, |$s:ident, $p:ident| $own:expr) => {
        $b.in_transaction(|$tx| $held, |$s, $p| $own)
            .map(|(v, _)| v)
    };
}

/// The caller's model as `_stamp` uses it, over the store itself: the
/// generator's `_StampModel`.
struct StampModel {
    b: MembershipBinding,
    /// The class `add_witness` raises, if it does.
    refuse: Option<&'static str>,
}

/// What `_stamp_or_stale` raises: the stamp's own error, or the
/// handler's ValueError.
enum Stopped {
    Write(RecordWriteError),
    Refused(Refusal),
}

impl From<RecordWriteError> for Stopped {
    fn from(e: RecordWriteError) -> Self {
        Stopped::Write(e)
    }
}

impl From<WriteError> for Stopped {
    fn from(e: WriteError) -> Self {
        Stopped::Write(e.into())
    }
}

impl From<Raised> for Stopped {
    fn from(e: Raised) -> Self {
        Stopped::Write(e.into())
    }
}

impl From<Refusal> for Stopped {
    fn from(e: Refusal) -> Self {
        Stopped::Refused(e)
    }
}

impl From<Refused> for Stopped {
    fn from(e: Refused) -> Self {
        unreachable!("a POSIX machine declines nothing: {e:?}")
    }
}

impl StampModel {
    /// `self.home(record_id) is None`.
    fn homeless(&self, id: &[u32]) -> Result<bool, RecordWriteError> {
        let query = Query {
            where_: Some(vec![(unicode::cps("record_id"), PyValue::Str(id.to_vec()))]),
            column_in: None,
            order_by: Vec::new(),
        };
        let rows = self.b.membership_rows("homes", &query)?;
        Ok(rows.is_empty())
    }
}

impl CallerModel for StampModel {
    type Error = RecordWriteError;

    fn record_machine(&mut self, _: &MachineIdentity) -> Result<(), RecordWriteError> {
        unreachable!("a stamp records no machine")
    }

    fn resolve(&mut self, _: &Location, _: bool) -> Result<Resolution, RecordWriteError> {
        unreachable!("a stamp resolves nothing")
    }

    fn session_resolution(
        &mut self,
        _: &Location,
        _: &Resolution,
        _: &[u32],
    ) -> Result<Option<Resolution>, RecordWriteError> {
        unreachable!("a stamp resolves nothing")
    }

    fn unresolved_home(
        &mut self,
        _: &Location,
        session: Option<&[u32]>,
    ) -> Result<RecordHome, RecordWriteError> {
        let session = session.map_or("None".to_owned(), |s| {
            unicode::to_string(s).expect("a session")
        });
        Ok(RecordHome {
            project: unicode::cps(&format!("U-{session}")),
            checkout: None,
            rule: unicode::cps("provisional"),
        })
    }

    fn add_witness(
        &mut self,
        project: &[u32],
        head: &[u32],
        source: &[u32],
        history: Option<&[u32]>,
    ) -> Result<(), RecordWriteError> {
        if let Some(class) = self.refuse {
            let message = match class {
                "OSError" => "the disk is gone",
                _ => "a witness refused",
            };
            return Err(RecordWriteError::from(Raised {
                class,
                message: message.to_owned(),
            }));
        }
        assert!(history.is_none());
        let head = unicode::to_string(&head[..8]).expect("a head");
        let source = unicode::to_string(source).expect("a source");
        let row = PyValue::Dict(vec![
            (PyValue::str("project"), PyValue::Str(project.to_vec())),
            (
                PyValue::str("remote_key"),
                PyValue::str(&format!("{head}:{source}:None")),
            ),
        ]);
        self.b
            .put_membership(&unicode::cps("project_remote"), &row, None)?;
        Ok(())
    }
}

/// The generator's `Caller`: a location of its head and session alone, a
/// resolution of its outcome, project and checkout.
fn stamp_caller(b: &MembershipBinding, who: &Value) -> Option<Caller<StampModel>> {
    if who.is_null() {
        return None;
    }
    let opt = |name: &str| who[name].as_str().map(unicode::cps);
    let location = Location {
        machine: unicode::cps("M1"),
        cwd: unicode::cps("/w/r"),
        state: State::Repo,
        root: None,
        kind: None,
        git_dir: None,
        object_key: None,
        common_object_key: None,
        root_object_key: None,
        head: opt("head"),
        branch: None,
        ref_tips: Vec::new(),
        remote_keys: Default::default(),
        alias_keys: Default::default(),
        shallow: false,
        token: None,
        token_written: None,
        token_status: unicode::cps("absent"),
        stamps: Vec::new(),
        ticks: None,
        files: Vec::new(),
        file_tracked: None,
        evicted: false,
        detail: Vec::new(),
        manifest: None,
        session: opt("session"),
    };
    let resolution = Resolution {
        outcome: opt("outcome").expect("an outcome"),
        project: opt("project"),
        checkout: opt("checkout"),
        rule: unicode::cps("stamped"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    };
    Some(Caller {
        location,
        history: None,
        resolution,
        model: StampModel {
            b: b.clone(),
            refuse: match &who["refuse"] {
                Value::Bool(false) => None,
                Value::Bool(true) => Some("ValueError"),
                other => {
                    assert_eq!(other, "os");
                    Some("OSError")
                }
            },
        },
    })
}

/// A list of texts, None for null or a key not given.
fn texts(v: Option<&Value>) -> Option<Vec<PyStr>> {
    let rows = v?.as_array()?;
    Some(
        rows.iter()
            .map(|x| unicode::cps(x.as_str().expect("a text")))
            .collect(),
    )
}

/// A target map given as `[path, target]` rows.
fn target_rows(v: Option<&Value>) -> Option<Vec<(PyStr, Option<PyStr>)>> {
    let rows = v?.as_array()?;
    Some(
        rows.iter()
            .map(|row| {
                let path = unicode::cps(row[0].as_str().expect("a path"));
                (path, row[1].as_str().map(unicode::cps))
            })
            .collect(),
    )
}

fn citations(v: &Value) -> Vec<SymbolCitation> {
    v.as_array()
        .expect("citations")
        .iter()
        .map(|row| SymbolCitation {
            symbol: unicode::cps(row[0].as_str().expect("a symbol")),
            module: unicode::cps(row[1].as_str().expect("a module")),
            binding: match row[2].as_str().expect("a binding") {
                "top_level" => Binding::TopLevel,
                "nested" => Binding::Nested,
                "absent" => Binding::Absent,
                "unresolved" => Binding::Unresolved,
                "unconfirmed" => Binding::Unconfirmed,
                other => panic!("no binding {other}"),
            },
        })
        .collect()
}

/// A `stamp_or_stale` step: the end of `memory_verify` from the snapshot
/// on, over a machine whose disk holds nothing (so `realpath` answers
/// each root as it is spelled, as the generator's roots are on any
/// machine).
fn ended(
    b: &MembershipBinding,
    call: &Value,
    caller: Option<&mut Caller<StampModel>>,
    snapshot: &Memory,
) -> Result<Value, RecordWriteError> {
    let kw = &call["kw"];
    let named = unicode::cps(call["named"].as_str().expect("named"));
    let fs = MemFs::new(Flavour::Posix);
    let m = Machine {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: Some(b"/"),
    };
    let at = &call["at"];
    let root_read = Cell::new(false);
    let mut caller_root = || {
        root_read.set(true);
        at["caller_root"].as_str().map(unicode::cps)
    };
    let anchor = at["anchor"].as_bool().expect("anchor");
    let anchoring = at["anchoring"].as_bool().expect("anchoring");
    let live_root = at["live_root"].as_str().map(unicode::cps);
    let lists = [
        texts(kw.get("verified_paths")),
        texts(kw.get("verified_commits")),
        texts(kw.get("verified_versions")),
        texts(kw.get("verified_absent_paths")),
        texts(kw.get("claims")),
    ];
    let maps = [
        target_rows(kw.get("verified_path_targets")),
        target_rows(kw.get("verified_absent_path_targets")),
    ];
    let head = kw
        .get("verified_head")
        .and_then(Value::as_str)
        .map(unicode::cps);
    let given = Given {
        verified_paths: lists[0].as_deref(),
        verified_commits: lists[1].as_deref(),
        verified_versions: lists[2].as_deref(),
        verified_absent_paths: lists[3].as_deref(),
        verified_path_targets: maps[0].as_deref(),
        verified_absent_path_targets: maps[1].as_deref(),
        claims: lists[4].as_deref(),
        verified_head: head.as_deref(),
    };
    let events = RefCell::new(Vec::new());
    let mut record = |event| {
        events.borrow_mut().push(PyValue::List(vec![
            PyValue::str("verify"),
            PyValue::Dict(event),
        ]));
        Ok(())
    };
    let out = bound::stamp_or_stale(
        &m,
        b,
        &named,
        caller,
        snapshot,
        bound::ReadAt {
            anchor,
            caller_root: anchoring.then_some(&mut caller_root as &mut dyn FnMut() -> _),
            live_root: live_root.as_deref(),
        },
        given,
        &mut |model: &mut StampModel, id| Ok(model.homeless(id)?),
        Catch {
            concurrent: &|e: &Stopped| match e {
                Stopped::Write(RecordWriteError::Concurrent {
                    memory_id,
                    current_updated,
                }) => Some((memory_id.clone(), *current_updated)),
                _ => None,
            },
            os_error: &|e: &Stopped| match e {
                Stopped::Write(e) if e.class() == "OSError" => e.text(),
                _ => None,
            },
            record: &mut record,
        },
    );
    // `anchoring.caller_root` is read only where there is no anchor.
    assert_eq!(root_read.get(), anchoring && !anchor);
    let said = |events: &RefCell<Vec<PyValue>>| {
        json::canonical_payload(&PyValue::List(events.borrow().clone())).expect("events")
    };
    match out {
        Ok(Outcome::Stamped(stamped)) => {
            let symbols = &call["symbols"];
            let report = SymbolDriftReport {
                checked: citations(&symbols["checked"]),
                unresolved: citations(&symbols["unresolved"]),
                unconfirmed: citations(&symbols["unconfirmed"]),
            };
            let note = call["note"].as_str().map(unicode::cps);
            let response =
                bound::respond::<Stopped>(&stamped, note.as_deref(), &report, &mut record)
                    .unwrap_or_else(|_| unreachable!("the recorder raises nothing"));
            Ok(json!({
                "stamped": text(&stamped),
                "stale": null,
                "response": json::canonical_payload(&response).expect("response"),
                "events": said(&events),
            }))
        }
        Ok(Outcome::Stale(stale)) => Ok(json!({
            "stamped": null,
            "stale": json::canonical_payload(&stale).expect("stale"),
            "response": null,
            "events": said(&events),
        })),
        Err(e) => {
            assert_eq!(said(&events), "[]", "a raise records nothing");
            Err(match e {
                Stopped::Write(e) => e,
                Stopped::Refused(Refusal(said)) => RecordWriteError::from(Raised {
                    class: "ValueError",
                    message: unicode::to_string(&said).expect("its words"),
                }),
            })
        }
    }
}

/// A sub-step of a batch, or a step at depth 0.
fn run(b: &MembershipBinding, call: &Value) -> Result<Value, RecordWriteError> {
    let session = call["session"].as_str();
    let id = call["id"].as_str().unwrap_or_default();
    let kw = &call["kw"];
    let relink = Relink {
        strict: false,
        unaccounted: &[],
    };
    match call["call"].as_str().expect("call") {
        "batch" => {
            let mut inner = Vec::new();
            let subs = call["steps"].as_array().expect("steps");
            let raise = call["raise"].as_bool().expect("raise");
            let entered = Cell::new(false);
            let out = b.batch_with::<(), RecordWriteError>(&mut || {
                entered.set(true);
                for sub in subs {
                    inner.push(match run(b, sub) {
                        Ok(v) => json!({"returned": v}),
                        Err(e) => json!({"refusal": refusal(&e)}),
                    });
                }
                if raise {
                    return Err(abort());
                }
                Ok(())
            });
            match out {
                Ok(()) => Ok(json!({"inner": inner, "aborted": false})),
                Err(e) if e.class() == ABORT => Ok(json!({"inner": inner, "aborted": true})),
                // The block ran and the batch's end refused.
                Err(e) if entered.get() => Ok(json!({
                    "inner": inner, "aborted": false, "ended": refusal(&e)
                })),
                Err(e) => Err(e),
            }
        }
        // A hand edit; `sql` is committed, `raw` runs in the transaction
        // the connection is in.
        "sql" | "raw" => {
            for s in call["statements"].as_array().expect("sql") {
                b.with_connection(|c| c.execute_batch(s.as_str().expect("sql")))
                    .expect("the hand edit");
            }
            Ok(Value::Null)
        }
        "put" => {
            let memory = Memory::from_payload(&py(&call["memory"])).expect("a record");
            let provenance = call.get("provenance").map(py);
            let standing = call.get("standing").and_then(answer_of);
            let put = Put {
                provenance: provenance.as_ref(),
                session,
                standing: standing.as_ref(),
                ..Put::default()
            };
            at_depth!(b, |tx| tx.put_memory(&memory, put), |s, p| s
                .put_memory(p, &memory, put)
                .map(|d| (d.value, d.committed)))
            .map(|m| text(&m))
        }
        "write" => {
            let a = &call["args"];
            let (content, scopes) = (py(&a["content"]), py(&a["scopes"]));
            let home = home_of(&call["home"]);
            let standing = answer_of(&call["standing"]);
            let args = WriteArgs {
                content: &content,
                scopes: &scopes,
                confidence: None,
                source: None,
                origin: None,
                category: None,
                claims: None,
                links: None,
                actor: None,
                session,
                home: home.as_ref(),
                standing: standing.as_ref(),
            };
            at_depth!(b, |tx| tx.write(args), |s, p| s
                .write(p, args)
                .map(|d| (d.value, d.committed)))
            .map(|m| text(&m))
        }
        "update" => {
            let memory = Memory::from_payload(&py(&call["memory"])).expect("a record");
            let standing = answer_of(&call["standing"]);
            let update = Update {
                force: call["force"].as_bool().expect("force"),
                preserve_verification: call["preserve_verification"].as_bool().expect("p"),
                session,
                standing: standing.as_ref(),
            };
            at_depth!(b, |tx| tx.update(&memory, update), |s, p| s
                .update(p, &memory, update)
                .map(|d| (d.value, d.committed)))
            .map(|m| text(&m))
        }
        "tombstone" => at_depth!(
            b,
            |tx| tx.tombstone(id, "removed", session, None),
            |s, p| s
                .tombstone(p, id, "removed", session, None)
                .map(|d| (d.value, d.committed))
        )
        .map(|t| Value::String(t.payload_text().expect("payload"))),
        "delete_tombstone" => at_depth!(b, |tx| tx.delete_tombstone(id, session), |s, p| s
            .delete_tombstone(p, id, session)
            .map(|d| (d.value, d.committed)))
        .map(|()| Value::Null),
        what @ ("stamp" | "stamp_or_stale") => {
            let snapshot = b
                .with_connection(|c| load_one(c, &unicode::cps(id)))
                .expect("the snapshot");
            for sub in call["between"].as_array().expect("between") {
                run(b, sub).expect("a step between the load and the stamp");
            }
            let given = |name: &str| kw.get(name).map(py);
            let values = [
                given("verified_paths"),
                given("verified_commits"),
                given("verified_versions"),
                given("verified_absent_paths"),
                given("verified_path_targets"),
                given("verified_absent_path_targets"),
                given("claims"),
                given("verified_head"),
            ];
            let attested = Attested {
                verified_paths: values[0].as_ref(),
                verified_commits: values[1].as_ref(),
                verified_versions: values[2].as_ref(),
                verified_absent_paths: values[3].as_ref(),
                verified_path_targets: values[4].as_ref(),
                verified_absent_path_targets: values[5].as_ref(),
                claims: values[6].as_ref(),
                verified_head: values[7].as_ref(),
            };
            let mut caller = stamp_caller(b, &call["caller"]);
            if what == "stamp_or_stale" {
                return ended(b, call, caller.as_mut(), &snapshot);
            }
            let home_it = call["home_it"].as_bool().expect("home_it");
            stamp(
                b,
                caller.as_mut(),
                &snapshot,
                home_it,
                attested,
                &mut |model: &mut StampModel, id| model.homeless(id),
            )
            .inspect_err(|e| {
                // A stale snapshot's refusal carries the id and the
                // stored stamp its text (compared below) is made of.
                if let RecordWriteError::Concurrent {
                    memory_id,
                    current_updated,
                } = e
                {
                    assert_eq!(memory_id, &unicode::cps(id));
                    let said = e.text().expect("its text");
                    let stamp = unicode::cps(&format!("={})", current_updated.isoformat()));
                    assert!(said.ends_with(&stamp));
                } else {
                    assert_ne!(e.class(), "ConcurrentUpdateError");
                }
            })
            .map(|m| text(&m))
        }
        "verify" => {
            let paths = kw.get("verified_paths").map(py);
            let head = kw.get("verified_head").map(py);
            let verify = Verify {
                verified_paths: paths.as_ref(),
                verified_head: head.as_ref(),
                session,
                ..Verify::default()
            };
            at_depth!(b, |tx| tx.mark_verified(id, verify), |s, p| s
                .mark_verified(p, id, verify)
                .map(|d| (d.value, d.committed)))
            .map(|m| text(&m))
        }
        "corroborate" => at_depth!(b, |tx| tx.record_corroboration(id, session), |s, p| s
            .record_corroboration(p, id, session)
            .map(|d| (d.value, d.committed)))
        .map(|m| m.as_ref().map_or(Value::Null, text)),
        "put_tombstone" => {
            let dead = Tombstone::from_payload(&py(&call["dead"]["tombstone"])).expect("dead");
            let provenance = kw.get("provenance").map(py);
            let corroborations = kw.get("corroborations").map(py);
            let args = PutTombstone {
                provenance: provenance.as_ref(),
                corroborations: corroborations.as_ref(),
                session,
                ..PutTombstone::default()
            };
            at_depth!(b, |tx| tx.put_tombstone(&dead, args), |s, p| s
                .put_tombstone(p, &dead, args)
                .map(|d| (d.value, d.committed)))
            .map(|t| Value::String(t.payload_text().expect("payload")))
        }
        "restore" => at_depth!(b, |tx| tx.restore(id, session, relink), |s, p| s
            .restore(p, id, session, relink)
            .map(|d| (d.value, d.committed)))
        .map(|m| text(&m)),
        "restore_trimmed" => {
            let clear = kw.get("clear_verification").map(py);
            let head = kw.get("drop_verified_head").map(py);
            let trim = Trim {
                clear_verification: clear.as_ref(),
                drop_verified_head: head.as_ref(),
                session,
                relink,
                ..Trim::default()
            };
            at_depth!(b, |tx| tx.restore_trimmed(id, trim), |s, p| s
                .restore_trimmed(p, id, trim)
                .map(|d| (d.value, d.committed)))
            .map(|m| text(&m))
        }
        "standing" => {
            let answer = answer_of(&call["answer"]).expect("answer");
            at_depth!(b, |tx| tx.put_standing(id, &answer, session), |s, p| s
                .put_standing(id, &answer, session, p))
            .map_err(RecordWriteError::from)
            .map(|row| Value::String(json::canonical_payload(&row).expect("row")))
        }
        "episode" => {
            let get = |k: &str| kw.get(k).map_or(PyValue::None, py);
            let args = EpisodeArgs {
                session_id: PyValue::str("s4"),
                body: py(&call["body"]),
                scopes: get("scopes"),
                takeaway: get("takeaway"),
                swarm_id: PyValue::None,
                origin: PyValue::None,
            };
            let home = kw.get("home").and_then(home_of);
            at_depth!(
                b,
                |tx| tx.write_episode(&args, None, home.as_ref()),
                |s, p| s.write_episode(&args, None, home.as_ref(), p)
            )
            .map_err(RecordWriteError::from)
            .map(|e| Value::String(e.payload_text().expect("episode")))
        }
        "floor" => {
            let sid = py(&call["session_id"]);
            at_depth!(
                b,
                |tx| tx.write_floor(&sid, &PyValue::None, None, None),
                |s, p| s.write_floor(&sid, &PyValue::None, None, None, p)
            )
            .map_err(RecordWriteError::from)
            .map(|e| Value::String(e.payload_text().expect("episode")))
        }
        "membership" => {
            let kind = unicode::cps(call["kind"].as_str().expect("kind"));
            let s = session.map(unicode::cps);
            b.put_membership(&kind, &py(&call["row"]), s.as_deref())
                .map(|w| json!(w.seq))
                .map_err(RecordWriteError::from)
        }
        "put_conflict" => {
            let record = py(&call["record"]);
            at_depth!(
                b,
                |tx| tx.put_conflict(&record, session).map(|_| ()),
                |s, p| s.put_conflict(&record, session, p).map(|c| ((), c))
            )
            .map_err(RecordWriteError::from)
            .map(|_| Value::Null)
        }
        "delete_conflict" => at_depth!(
            b,
            |tx| tx.delete_conflict(id, session).map(|_| ()),
            |s, p| s.delete_conflict(id, session, p).map(|c| ((), c))
        )
        .map_err(RecordWriteError::from)
        .map(|_| Value::Null),
        other => panic!("an unknown call {other}"),
    }
}

fn case(case: &Value, header: &Value) -> Result<usize, String> {
    let name = case["case"].as_str().expect("name");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    let dir = scratch("store-batch");
    let root = dir.0.clone();
    let c = root.join("c");
    let file = c.join("memory.sqlite");
    opened::made("created", &c);
    let store = open_for_writing(&file, &c.join("keys"), &opened::provider(header))
        .map_err(|e| format!("{name}: the open refused: {e}"))?;
    let parts = differing(&header["opened"], &state(&c, &root, store_id, pragmas));
    if !parts.is_empty() {
        return Err(format!("{name}: the opened store differs in {parts:?}"));
    }
    let replay = Rc::new(RefCell::new(Replay::of(&json!({
        "log_clock": [], "wall_clock": [], "minted": []
    }))));
    let binding = MembershipBinding::new(store, Box::new(Shared(Rc::clone(&replay))));
    let mut checked = 0;
    for step in case["steps"].as_array().expect("steps") {
        let label = format!("{name} step {}", step["step"]);
        *replay.borrow_mut() = Replay::of(step);
        let before_seq = written::last_seq(&file);
        let got = match run(&binding, &step["call"]) {
            Ok(returned) => json!({"written": true, "returned": returned}),
            Err(e) => json!({"written": false, "refusal": refusal(&e)}),
        };
        if got != step["outcome"] {
            return Err(format!(
                "{label}: got {got}\nthe reference {}",
                step["outcome"]
            ));
        }
        let order = replay.borrow().order.clone();
        if !replay.borrow().drained() || step["reads"] != json!(order) {
            return Err(format!(
                "{label}: reads {order:?}, the reference {}",
                step["reads"]
            ));
        }
        let rows = written::log_rows(&file, before_seq);
        if rows != step["rows"] {
            return Err(format!(
                "{label}: rows differ\nwant {}\ngot  {rows}",
                step["rows"]
            ));
        }
        let digest = written::state_digest(&state(&c, &root, store_id, pragmas));
        if digest != step["state"] {
            return Err(format!(
                "{label}: the state differs\nwant {}\ngot  {digest}",
                step["state"]
            ));
        }
        let fts = written::fts_view(&file);
        if fts != step["fts"] {
            return Err(format!(
                "{label}: the index differs: want {}, got {fts}",
                step["fts"]
            ));
        }
        checked += 1;
    }
    let parts = binding
        .into_parts()
        .map_err(|_| format!("{name}: the binding is still shared"))?;
    parts
        .store
        .close()
        .map_err(|e| format!("{name}: close: {e}"))?;
    let got = written::refold(&file);
    if got != case["refold"] {
        return Err(format!(
            "{name}: refold {got}, the reference {}",
            case["refold"]
        ));
    }
    Ok(checked)
}

#[test]
fn every_writer_in_a_batch_writes_as_the_reference() {
    let mut lines = common::jsonl("store_batch.jsonl");
    let header = lines.remove(0);
    let mut failures = Vec::new();
    let mut steps = 0;
    for c in &lines {
        match case(c, &header) {
            Ok(n) => steps += n,
            Err(e) => failures.push(e),
        }
    }
    assert!(steps > 0 || !failures.is_empty(), "no step checked");
    eprintln!(
        "store_batch.jsonl: {} cases, {steps} steps checked",
        lines.len()
    );
    let ledger = Ledger::new(
        "every_writer_in_a_batch_writes_as_the_reference",
        "store_batch.jsonl",
    );
    ledger.settle(lines.len(), &failures);
}

#[test]
fn the_fixture_names_its_home_and_answer() {
    // The fixed home and answer of `gen_store_records_b`, which the cases
    // spell as lists.
    assert_eq!(
        home_of(&json!(["global", null, "fallback"])),
        Some(fixed_home())
    );
    assert_eq!(
        answer_of(&json!([0.5, "explicit", "test"])),
        Some(fixed_answer())
    );
}
