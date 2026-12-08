//! The alias rule over the bound store against
//! `membership_alias_store.jsonl`: `_first_remotes` and `_declared` of a
//! real `Membership` over [`MembershipBinding`] (its [`AliasLog`]: the
//! store id, the store's memo identity, `committed_seq` and the
//! membership log after a sequence number), with rows written at depth 0,
//! inside a held batch that commits and inside one rolled back, under a
//! transaction no call owns (`committed_seq` 0), and after a reopen; each answer, each `committed_seq` and the memos each call
//! leaves equal the reference's. POSIX only, as the fixture is;
//! `store_batch_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

#[path = "common/membership_alias.rs"]
mod alias;
mod common;

use std::collections::BTreeSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::Key;
use bettermemory_core::membership::{Error, LivenessSeam, Membership, MembershipStore, Options};
use bettermemory_core::membership_alias::{self as ma, AliasLog};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::{self, cps};
use common::membership_rows::{dec, field, lines};
use common::opened;
use common::parity::Ledger;
use common::stores::scratch;
use serde_json::{json, Value};

const FILE: &str = "membership_alias_store.jsonl";

/// A provider whose log and wall clocks read one instant: the alias rule
/// reads payloads and sequence numbers, not times.
struct Tick;

impl Provider for Tick {
    fn store_id(&mut self) -> std::io::Result<String> {
        Err(std::io::Error::other("no store id is drawn"))
    }
    fn key(&mut self) -> std::io::Result<Key> {
        Err(std::io::Error::other("no key is drawn"))
    }
    fn membership_store_id(&mut self) -> std::io::Result<String> {
        Err(std::io::Error::other("no membership id is drawn"))
    }
    fn now(&mut self) -> std::io::Result<DateTime> {
        Ok(DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a time"))
    }
    fn engine_version(&self) -> String {
        opened::ENGINE.to_owned()
    }
}

type Model = Membership<MembershipBinding>;

fn model(b: &MembershipBinding) -> Model {
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        b.clone(),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, _: &View| cps("live")),
                many: Box::new(|views: &[(&Checkout, &View)]| vec![None; views.len()]),
            },
            token_writer: None,
            now: Box::new(move || dt),
            session: None,
        },
    )
}

fn text(v: &Value) -> PyStr {
    cps(v.as_str().expect("a str"))
}

fn sorted(set: Option<&BTreeSet<PyStr>>) -> Value {
    set.map_or(Value::Null, |s| {
        json!(s
            .iter()
            .map(|x| unicode::to_string(x).expect("text"))
            .collect::<Vec<_>>())
    })
}

fn opt(v: Option<i64>) -> Value {
    v.map_or(Value::Null, |n| json!(n))
}

fn dict(items: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn first_memo(b: &MembershipBinding, pid: &[u32]) -> Value {
    match ma::first_kept(b.memo_id(), &b.store_id(), pid) {
        None => Value::Null,
        Some((mint, read, first)) => json!([opt(mint), read, sorted(first.as_ref())]),
    }
}

struct Run<'a> {
    base: &'a PyValue,
    b: MembershipBinding,
    m: Model,
}

impl Run<'_> {
    fn step(&mut self, s: &Value, out: &mut Vec<Value>) -> Result<(), Error<WriteError>> {
        let a = s.as_array().expect("a step");
        let session = cps("s1");
        let mut row = json!({"s": s});
        match a[0].as_str().expect("a name") {
            "mint" => {
                let payload = dict(&[("project", PyValue::Str(text(&a[1])))]);
                self.b
                    .record_membership(&cps("project_minted"), &payload, Some(&session))?;
            }
            "checkout" => {
                let decoded = dec(self.base);
                let PyValue::Dict(items) = &decoded else {
                    panic!("a checkout row")
                };
                let remotes = PyValue::List(
                    a[3].as_array()
                        .expect("remotes")
                        .iter()
                        .map(|r| PyValue::Str(text(r)))
                        .collect(),
                );
                let items = items
                    .iter()
                    .cloned()
                    .map(|(k, v)| {
                        let value = match &k {
                            PyValue::Str(n) if *n == cps("id") => PyValue::Str(text(&a[1])),
                            PyValue::Str(n) if *n == cps("project") => PyValue::Str(text(&a[2])),
                            PyValue::Str(n) if *n == cps("remotes_json") => remotes.clone(),
                            _ => v,
                        };
                        (k, value)
                    })
                    .collect();
                self.b
                    .put_membership(&cps("checkout"), &PyValue::Dict(items), Some(&session))?;
            }
            "joined" => {
                let payload = dict(&[
                    ("checkout", PyValue::Str(text(&a[1]))),
                    ("principal", PyValue::str("declaration:me")),
                    ("project", PyValue::str("P1")),
                ]);
                self.b
                    .record_membership(&cps("resolution_joined"), &payload, Some(&session))?;
            }
            // A transaction no call owns, as a failed rollback leaves one.
            "residue" => self
                .b
                .with_connection(|c| c.execute_batch("BEGIN"))
                .expect("BEGIN"),
            "committed" => row["r"] = opt(AliasLog::committed_seq(&self.b)),
            "peek" => row["memo"] = first_memo(&self.b, &text(&a[1])),
            "first" => {
                let pid = text(&a[1]);
                row["r"] = sorted(self.m.first_remotes(&pid)?.as_ref());
                row["memo"] = first_memo(&self.b, &pid);
            }
            "declared" => {
                let (pid, q) = (text(&a[1]), text(&a[2]));
                let of = |v: &Value| -> Vec<Checkout> {
                    v.as_array()
                        .expect("clones")
                        .iter()
                        .map(|p| {
                            let pair = PyValue::List(
                                p.as_array()
                                    .expect("a pair")
                                    .iter()
                                    .map(|x| PyValue::Str(text(x)))
                                    .collect(),
                            );
                            alias::clone_of(self.base, &pair)
                        })
                        .collect()
                };
                let (clones, full) = (of(&a[3]), of(&a[4]));
                row["r"] = json!(self.m.declared(&pid, &q, &clones, &full)?);
                let at: BTreeSet<PyStr> =
                    clones.iter().chain(&full).map(|c| c.id.clone()).collect();
                let kept = ma::declared_kept(&self.b.store_id(), &pid, &q);
                row["memo"] = json!([kept, opt(ma::scanned_kept(self.b.memo_id(), &pid, &q, &at))]);
            }
            "batch" => {
                let mut inner = Vec::new();
                let rollback = a[2] == json!("rollback");
                let b = self.b.clone();
                let answer = b.batch_with::<(), Error<WriteError>>(&mut || {
                    for sub in a[1].as_array().expect("steps") {
                        self.step(sub, &mut inner)?;
                    }
                    if rollback {
                        return Err(Error::from(Raised {
                            class: "_Rollback",
                            message: String::new(),
                        }));
                    }
                    Ok(())
                });
                match answer {
                    Ok(()) => {}
                    Err(Error::Raised(r)) if r.class == "_Rollback" => {}
                    Err(e) => return Err(e),
                }
                row = json!({"inner": inner, "s": ["batch", a[2]]});
            }
            other => panic!("an unknown step {other}"),
        }
        out.push(row);
        Ok(())
    }
}

fn reopened(file: &std::path::Path, keys: &std::path::Path) -> MembershipBinding {
    let store = open_for_writing(file, keys, &opened::engine_provider()).expect("the open");
    MembershipBinding::new(store, Box::new(Tick))
}

fn case(raw: &Value, base: &PyValue, store_id: &str) -> Result<usize, String> {
    let name = raw["case"].as_str().expect("name");
    ma::clear();
    let dir = scratch("alias-store");
    let c = dir.0.join("c");
    opened::made("created", &c);
    let (file, keys) = (c.join("memory.sqlite"), c.join("keys"));
    let b = reopened(&file, &keys);
    let m = model(&b);
    let mut run = Run { base, b, m };
    let mut out = Vec::new();
    for s in raw["input"].as_array().expect("input") {
        if s[0] == json!("reopen") {
            let old = run.b.memo_id();
            let Run { b, m, .. } = run;
            drop(m);
            let parts = b
                .into_parts()
                .map_err(|_| format!("{name}: still shared"))?;
            parts
                .store
                .close()
                .map_err(|e| format!("{name}: close: {e}"))?;
            // The closed store's memos are forgotten with it.
            if ma::first_kept(old, &cps(store_id), &cps("P1")).is_some() {
                return Err(format!("{name}: the closed store's memo was kept"));
            }
            let b = reopened(&file, &keys);
            let m = model(&b);
            run = Run { base, b, m };
            out.push(json!({"s": s}));
            continue;
        }
        run.step(s, &mut out)
            .map_err(|e| format!("{name}: {s} raised {e:?}"))?;
    }
    let want = raw["steps"].as_array().expect("steps");
    if out.len() != want.len() {
        return Err(format!(
            "{name}: {} steps, the reference {}",
            out.len(),
            want.len()
        ));
    }
    for (i, (got, want)) in out.iter().zip(want).enumerate() {
        if got != want {
            return Err(format!("{name} step {i}: got {got}\nthe reference {want}"));
        }
    }
    let Run { b, m, .. } = run;
    drop(m);
    if let Ok(parts) = b.into_parts() {
        parts
            .store
            .close()
            .map_err(|e| format!("{name}: close: {e}"))?;
    }
    ma::clear();
    Ok(out.len())
}

#[test]
fn the_alias_rule_reads_the_bound_store_as_the_reference() {
    let _turn = alias::serial();
    let text = std::fs::read_to_string(common::golden_path(FILE)).expect("the fixture");
    let rows: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect();
    let header = &lines(FILE)[0];
    let store_id = rows[0]["store_id"].as_str().expect("the store id");
    let base = field(header, "checkout");
    let mut failures = Vec::new();
    let mut steps = 0;
    for raw in &rows[1..] {
        match case(raw, base, store_id) {
            Ok(n) => steps += n,
            Err(e) => failures.push(e),
        }
    }
    assert!(steps > 0 || !failures.is_empty(), "no step checked");
    eprintln!("{FILE}: {} cases, {steps} steps checked", rows.len() - 1);
    Ledger::new(
        "the_alias_rule_reads_the_bound_store_as_the_reference",
        FILE,
    )
    .settle(rows.len() - 1, &failures);
}
