//! The native episode prune (`WritableStore::prune_episode_sessions`)
//! against `store_bulk_prune.jsonl`: every case replayed as
//! `golden_store_bulk.rs` replays `store_bulk.jsonl`'s, from the store
//! `store_create.json` pins, opened for writing natively, its episodes put
//! with the native writers under the setup's one stamp, then each call
//! with a provider that replays every clock the reference read (the wall
//! clock twice where no `now` was given, the log clock, the monotonic
//! clock), each once and in the recorded order, with every pause and every
//! chunk's begin and commit in the same place, and the SQL another
//! connection ran at the first pause (`at_pause`) run there; the pruned
//! ids or the refusal's class and text, the rows appended (count, kinds,
//! digest), the state's digest, the head's text and the FTS5 index all
//! equal the reference's; then the native fold check's replay equals the
//! reference's `refold`. POSIX only, as the fixture is;
//! `store_bulk_prune_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::unicode;
use common::bulk::{self, boundaries, same_refusal, Failed, Replay};
use common::opened::{self, differing, state};
use common::parity::Ledger;
use common::stores::scratch;
use common::written::{self, py_dumps};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const FILE: &str = "store_bulk_prune.jsonl";

fn call(store: &mut WritableStore, step: &Value, p: &mut Replay) -> Result<Value, Failed> {
    let c = &step["call"];
    assert_eq!(c["call"], "prune_episodes", "an unknown call");
    let order = p.order.clone();
    let mut hook = boundaries(&order);
    let now = c["now"]
        .as_str()
        .map(|t| DateTime::from_isoformat(&unicode::cps(t)).expect("now"));
    let got = store.prune_episode_sessions_hooked(
        p,
        c["ttl"].as_i64().expect("ttl"),
        c["keep"].as_str(),
        now,
        c["session"].as_str(),
        Some(&mut hook),
    )?;
    Ok(json!(got.value))
}

fn run(case: &Value, header: &Value) -> Result<usize, String> {
    let name = case["case"].as_str().expect("name");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    let at = DateTime::from_isoformat(&unicode::cps(header["setup_ts"].as_str().expect("setup")))
        .expect("setup ts");
    let dir = scratch("bulk_prune");
    let root = dir.0.clone();
    let c = root.join("c");
    let file = c.join("memory.sqlite");
    opened::made("created", &c);
    let provider = opened::provider(header);
    let mut store = open_for_writing(&file, &c.join("keys"), &provider)
        .map_err(|e| format!("{name}: the open refused: {e}"))?;
    let parts = differing(&header["opened"], &state(&c, &root, store_id, pragmas));
    if !parts.is_empty() {
        return Err(format!("{name}: the opened store differs in {parts:?}"));
    }
    let mut checked = 0;
    let mut first_call = true;
    for step in case["steps"].as_array().expect("steps") {
        if let Some(edit) = step.get("edit") {
            bulk::setup(edit, &mut store, at);
            continue;
        }
        let label = format!("{name} step {}", step["step"]);
        let mut p = Replay::of(step);
        if first_call {
            if let Some(lock) = case["lock"].as_str() {
                p.lock = Some((file.clone(), lock.to_owned()));
            }
            if let Some(sql) = case["at_pause"].as_str() {
                p.at_pause = Some((file.clone(), sql.to_owned()));
            }
        }
        first_call = false;
        let before = written::last_seq(&file);
        let got = call(&mut store, step, &mut p);
        if let Some(other) = p.held.take() {
            other.execute_batch("ROLLBACK").expect("release");
            drop(other);
        }
        let want = &step["outcome"];
        match (&got, want["written"].as_bool().expect("written")) {
            (Ok(v), true) if *v == want["returned"] => {}
            (Err(e), false) if same_refusal(&e.refusal(), &want["refusal"]) => {}
            (got, _) => {
                let got = got.as_ref().map_err(Failed::refusal);
                return Err(format!("{label}: got {got:?}, the reference {want}"));
            }
        }
        let mut order: Vec<String> = p.order.borrow().clone();
        // A BEGIN the busy database refused is in the reference's trace
        // and passes no native boundary (`golden_store_bulk.rs`).
        let busy = want["refusal"]["class"] == "OperationalError";
        let reads = step["reads"].as_array().expect("reads");
        if busy && reads.len() == order.len() + 1 {
            if let Some(last @ ("begin" | "commit")) = reads.last().and_then(Value::as_str) {
                order.push(last.to_owned());
            }
        }
        if json!(order) != step["reads"] {
            return Err(format!(
                "{label}: reads {order:?}, the reference {}",
                step["reads"]
            ));
        }
        if !p.drained() {
            return Err(format!("{label}: a clock was read less often"));
        }
        let rows = written::log_rows(&file, before);
        let list = rows.as_array().expect("rows");
        let digest = hex(&Sha256::digest(py_dumps(&rows).as_bytes()));
        let kinds: Vec<Value> = list.iter().map(|r| r[3].clone()).collect();
        let summary = json!({"count": list.len(), "kinds": kinds, "sha256": digest});
        if summary != step["rows"] {
            return Err(format!(
                "{label}: rows {summary}, the reference {}",
                step["rows"]
            ));
        }
        let st = written::state_digest(&state(&c, &root, store_id, pragmas));
        if st != step["state"] {
            return Err(format!(
                "{label}: the state differs\nwant {}\ngot  {st}",
                step["state"]
            ));
        }
        if written::fts_view(&file) != step["fts"] {
            return Err(format!("{label}: the index differs"));
        }
        checked += 1;
    }
    store.close().map_err(|e| format!("{name}: close: {e}"))?;
    let got = written::refold(&file);
    if got != case["refold"] {
        return Err(format!(
            "{name}: refold {got}, the reference {}",
            case["refold"]
        ));
    }
    Ok(checked)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn every_episode_prune_writes_as_the_reference() {
    let (header, cases) = bulk::cases_of(FILE);
    assert_eq!(header["fixture"], "store_bulk_prune");
    let mut failures = Vec::new();
    let mut steps = 0;
    for case in &cases {
        match run(case, &header) {
            Ok(n) => steps += n,
            Err(e) => failures.push(e),
        }
    }
    assert!(steps > 0 || !failures.is_empty(), "no call checked");
    eprintln!("{FILE}: {} cases, {steps} calls checked", cases.len());
    let ledger = Ledger::new("every_episode_prune_writes_as_the_reference", FILE);
    ledger.settle(cases.len(), &failures);
}
