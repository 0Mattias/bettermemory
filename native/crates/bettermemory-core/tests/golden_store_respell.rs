//! `store::respell` and `store::digest_mark` against `store_respell.jsonl`:
//! for every case, the same base bound to its file with the case's recipe
//! (an older tokenizer planted as the header's signed `index_rebuilt` row,
//! index text an older tokenizer spelled, scopes and bodies only an editor
//! writes), the owner's writing open (`open_for_writing_mut_with`, the log's
//! clock handing out the reference's stamps in order) once or more, under
//! the case's hold, then the case's steps on the owner's store; and for
//! each open the re-spelling (`IndexRebuild` without its seconds) and the
//! warnings said, for each step its answer and warnings, then the store's
//! tables, the digest's state, the head file, the memories' index
//! columns, meta's tokenizer, the log rows appended and the rebuilt index
//! as query outcomes, as the reference left them. The `cannot_write` rows
//! hold its three reasons and None.
//!
//! A warning's exception argument is compared by its class
//! (`<exc:Class>`), as the generator reduces it; a digest warning at the
//! open is the open's digest left (`DigestOutcome::Left`).
//!
//! POSIX only, as the fixture is; `store_respell_not_posix.rs` records the
//! gap.

#![cfg(unix)]

mod common;

use std::collections::VecDeque;
use std::io;
use std::path::Path;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::lexicon::python_tokenizer_fingerprint;
use bettermemory_core::log::Key;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::digest_mark::DigestMarkError;
use bettermemory_core::store::key_read::KeyLog;
use bettermemory_core::store::open::{
    open_for_writing_mut_with, Boundary, DigestOutcome, WritableStore,
};
use bettermemory_core::store::respell::{
    self, cannot_write, drift_named, rebuild_index, IndexRebuild, Respell,
};
use bettermemory_core::unicode;
use common::opened::{self, scrub, ENGINE};
use common::parity::Ledger;
use common::stores::scratch;
use common::written::instant;
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// The digest's warning (`digest_mark`).
const DIGEST: &str = "store %s: the digest could not be brought current (%s)";
/// The parts of the state a case records after (`gen_store_respell.AFTER`).
const AFTER: [&str; 5] = [
    "tables",
    "digest_state",
    "log",
    "digest_records",
    "digest_tokens",
];
/// `gen_store_respell.EDITED`.
const EDITED: [i64; 5] = [1, 2, 3, 5, 9];

/// The reference's clocks as the case read them, handed out in order.
struct Clocks {
    log: VecDeque<DateTime>,
    wall: VecDeque<DateTime>,
}

impl Clocks {
    fn of(case: &Value) -> Clocks {
        let list = |k: &str| {
            case[k]
                .as_array()
                .expect(k)
                .iter()
                .map(|t| instant(t.as_str().expect("stamp")))
                .collect()
        };
        Clocks {
            log: list("log_clock"),
            wall: list("wall_clock"),
        }
    }
}

impl Provider for Clocks {
    fn store_id(&mut self) -> io::Result<String> {
        Err(io::Error::other("no store id is drawn"))
    }
    fn key(&mut self) -> io::Result<Key> {
        Err(io::Error::other("no key is drawn"))
    }
    fn membership_store_id(&mut self) -> io::Result<String> {
        Err(io::Error::other("no membership id is drawn"))
    }
    fn now(&mut self) -> io::Result<DateTime> {
        self.log
            .pop_front()
            .ok_or_else(|| io::Error::other("the log's clock read more often than fixed"))
    }
    fn wall_now(&mut self) -> io::Result<DateTime> {
        self.wall
            .pop_front()
            .ok_or_else(|| io::Error::other("the wall clock read more often than fixed"))
    }
    fn engine_version(&self) -> String {
        ENGINE.to_owned()
    }
}

fn text(points: &[u32]) -> String {
    unicode::to_string(points).expect("UTF-8")
}

/// A warning as the fixture spells it.
fn said(log: &KeyLog, root: &Path, class: Option<&str>) -> Value {
    let mut args: Vec<String> = log.args.iter().map(|a| scrub(&text(a), root)).collect();
    if log.format == respell::RESPELL_FAILED {
        args[3] = format!("<exc:{}>", class.expect("the failure's class"));
    }
    json!({"msg": log.format, "args": args})
}

fn rebuilt(r: &IndexRebuild) -> Value {
    json!({
        "reason": r.reason,
        "old_fingerprint": r.old_fingerprint.as_deref().map(text),
        "new_fingerprint": r.new_fingerprint,
        "memories": r.memories,
        "respelled": r.respelled,
        "seq": r.seq,
    })
}

/// The open's record: the re-spelling and what `settle_tokenizer` said,
/// with the digest's warning where the open's digest was left.
fn opened_record(store: &WritableStore, root: &Path) -> Value {
    let mut warnings = Vec::new();
    let rebuilt_value = match store.respell() {
        Respell::Rebuilt(r) => rebuilt(r),
        Respell::Failed { error, told } => {
            warnings.extend(told.iter().map(|t| said(t, root, Some(error.class()))));
            Value::Null
        }
        Respell::NotRespelled { told, .. } => {
            warnings.extend(told.iter().map(|t| said(t, root, None)));
            Value::Null
        }
        Respell::Settled => Value::Null,
    };
    if let DigestOutcome::Left(_) = store.digest() {
        if store.digest_reason().is_some() {
            warnings.push(json!({"msg": DIGEST, "args": ["<digest>"]}));
        }
    }
    json!({"opened": true, "rebuilt": rebuilt_value, "warnings": warnings})
}

/// The reference's open record with a digest warning's arguments reduced
/// as [`opened_record`] spells them (its class is the digest unit's).
fn reduced(want: &Value) -> Value {
    let mut want = want.clone();
    if let Some(list) = want.get_mut("warnings").and_then(Value::as_array_mut) {
        for w in list {
            if w["msg"] == DIGEST {
                w["args"] = json!(["<digest>"]);
            }
        }
    }
    want
}

fn digest_warnings(store: &WritableStore, root: &Path) -> Vec<Value> {
    store
        .digest_warnings()
        .iter()
        .map(|w| {
            json!({
                "msg": DIGEST,
                "args": [scrub(&w.path, root), format!("<exc:{}>", w.class)],
            })
        })
        .collect()
}

fn mark_error(e: &DigestMarkError) -> &str {
    match e {
        DigestMarkError::Overflow => "OverflowError",
        DigestMarkError::Index => "IndexError",
        DigestMarkError::Raised(class) => class,
    }
}

fn exec(c: &Path, sql: &str) {
    Connection::open(c.join("memory.sqlite"))
        .expect("open")
        .execute_batch(sql)
        .expect("sql");
}

fn hold(c: &Path) -> Connection {
    let holder = Connection::open(c.join("memory.sqlite")).expect("open");
    holder.execute_batch("BEGIN IMMEDIATE").expect("the lock");
    holder
}

/// One step on the owner's store, as `gen_store_respell._step` records it.
fn step(
    op: &Value,
    owner: &mut WritableStore,
    clocks: &mut Clocks,
    c: &Path,
    root: &Path,
    held: &mut Vec<Connection>,
) -> Value {
    let mut out = json!({"op": op});
    if let Some(n) = op.get("reopen") {
        let mut told = Vec::new();
        for _ in 0..n.as_u64().expect("count") {
            let _named = op["subject"]
                .as_str()
                .map(|s| drift_named(&unicode::cps(s)));
            let mut logged = Vec::new();
            let other = owner.reopen(&*clocks, None, &mut logged).expect("reopened");
            other.close().expect("close");
            let said: Vec<Value> = logged
                .iter()
                .filter(|l| {
                    [respell::TOKENIZER_DRIFT, respell::TOKENIZER_DRIFT_NAMED].contains(&l.format)
                })
                .map(|l| said(l, root, None))
                .collect();
            told.push(json!(said));
        }
        out["told"] = json!(told);
        return out;
    }
    if let Some(reason) = op.get("rebuild") {
        match rebuild_index(owner, clocks, reason.as_str().expect("reason")) {
            Ok(r) => out["answer"] = r.as_ref().map_or(Value::Null, rebuilt),
            Err(e) => out["raised"] = json!(e.class()),
        }
    } else if let Some(sql) = op.get("sql") {
        exec(c, sql.as_str().expect("sql"));
    } else if let Some(pragma) = op.get("pragma") {
        owner
            .connection()
            .execute_batch(&format!("PRAGMA {}", pragma.as_str().expect("pragma")))
            .expect("pragma");
    } else if op.get("hold").is_some() {
        held.push(hold(c));
    } else if op.get("release").is_some() {
        held.clear();
    } else if let Some(build) = op.get("mark") {
        match owner.digest_mark(build.as_bool().expect("build")) {
            Ok(mark) => out["answer"] = json!(mark),
            Err(e) => out["raised"] = json!(mark_error(&e)),
        }
    } else if op.get("sync").is_some() {
        match owner.digest_sync() {
            Ok(current) => out["answer"] = json!(current),
            Err(e) => out["raised"] = json!(mark_error(&e)),
        }
    } else if op.get("may_write").is_some() {
        out["answer"] = json!(owner.may_write().expect("may_write"));
    }
    out["warnings"] = json!(digest_warnings(owner, root));
    out
}

/// `json.dumps(value, ensure_ascii=True)` of the memories' index rows.
fn dumps(rows: &[(i64, String, String)]) -> String {
    let quoted = |t: &str| {
        let mut out = String::from("\"");
        for unit in t.encode_utf16() {
            match unit {
                0x22 => out.push_str("\\\""),
                0x5c => out.push_str("\\\\"),
                0x0a => out.push_str("\\n"),
                0x0d => out.push_str("\\r"),
                0x09 => out.push_str("\\t"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                0x20..=0x7e => out.push(char::from(u8::try_from(unit).expect("ASCII"))),
                u => out.push_str(&format!("\\u{u:04x}")),
            }
        }
        out.push('"');
        out
    };
    let items: Vec<String> = rows
        .iter()
        .map(|(r, b, s)| format!("[{r}, {}, {}]", quoted(b), quoted(s)))
        .collect();
    format!("[{}]", items.join(", "))
}

/// `gen_store_respell._index`.
fn index(c: &Path) -> Value {
    let conn = Connection::open(c.join("memory.sqlite")).expect("open");
    let rows: Vec<(i64, String, String)> = conn
        .prepare("SELECT rowid, body_fts, scopes_fts FROM memories ORDER BY rowid")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("rows");
    let meta: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'tokenizer_fingerprint'",
            [],
            |r| r.get(0),
        )
        .ok();
    let mut tokens: Vec<String> = rows
        .iter()
        .flat_map(|(_, b, s)| {
            format!("{b} {s}")
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|t| {
            let bare: String = t.chars().filter(|&ch| ch != '-' && ch != '.').collect();
            t.is_ascii() && !bare.is_empty() && bare.chars().all(|ch| ch.is_ascii_alphanumeric())
        })
        .collect();
    tokens.sort();
    tokens.dedup();
    let found = |query: &str| -> Vec<i64> {
        conn.prepare("SELECT rowid FROM memories_fts WHERE memories_fts MATCH ? ORDER BY rowid")
            .expect("prepare")
            .query_map([query], |r| r.get(0))
            .expect("match")
            .collect::<Result<_, _>>()
            .expect("match")
    };
    let mut lines = String::new();
    for t in &tokens {
        let ids: Vec<String> = found(&format!("\"{}\"", t.replace('"', "\"\"")))
            .iter()
            .map(ToString::to_string)
            .collect();
        lines.push_str(&format!("{t}\t{}\n", ids.join(",")));
    }
    let edited: Vec<Value> = rows
        .iter()
        .filter(|(r, _, _)| EDITED.contains(r))
        .map(|(r, b, s)| json!([r, b, s]))
        .collect();
    json!({
        "memories": {
            "count": rows.len(),
            "sha256": common::hex(&Sha256::digest(dumps(&rows).as_bytes())),
            "edited": edited,
        },
        "tokenizer": meta,
        "matched": {
            "tokens": tokens.len(),
            "sha256": common::hex(&Sha256::digest(lines.as_bytes())),
            "staging": found("\"staging\""),
        },
    })
}

fn max_seq(c: &Path) -> i64 {
    Connection::open(c.join("memory.sqlite"))
        .expect("open")
        .query_row("SELECT max(seq) FROM log", [], |r| r.get(0))
        .expect("max")
}

fn log_from(c: &Path, seq: i64) -> Value {
    let conn = Connection::open(c.join("memory.sqlite")).expect("open");
    let rows: Vec<Value> = conn
        .prepare(
            "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log WHERE seq > ? \
             ORDER BY seq",
        )
        .expect("prepare")
        .query_map([seq], |r| {
            Ok(json!([
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ]))
        })
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("rows");
    json!(rows)
}

/// The recipe with `planted` spelled out from the header.
fn expanded(recipe: &[Value], base: &str, header: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for op in recipe {
        if op.get("planted").is_some() {
            out.extend(header["planted"][base].as_array().expect("planted").clone());
        } else {
            out.push(op.clone());
        }
    }
    out
}

fn check(name: &str, part: &str, want: &Value, got: &Value) -> Result<(), String> {
    if want == got {
        return Ok(());
    }
    Err(format!("{name}: {part}\nwant {want}\ngot  {got}"))
}

fn run(case: &Value, header: &Value) -> Result<(), String> {
    // `gen_store_respell.run_case` empties the told set before each case.
    respell::clear_drift_told();
    let name = case["case"].as_str().expect("name");
    let base = case["base"].as_str().expect("base");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    let dir = scratch("respell");
    let root = dir.0.clone();
    let c = root.join("c");
    opened::made(base, &c);
    let recipe = expanded(case["recipe"].as_array().expect("recipe"), base, header);
    opened::setup(&recipe, &c, store_id);
    let before = opened::state(&c, &root, store_id, pragmas);
    for part in ["master", "tables"] {
        check(name, part, &case["before"][part], &before[part])?;
    }
    let first = max_seq(&c);
    let mut clocks = Clocks::of(case);
    let times = case.get("times").and_then(Value::as_u64).unwrap_or(1);
    let mut owner: Option<WritableStore> = None;
    let mut opens = Vec::new();
    for _ in 0..times {
        let mut holder = None;
        let respell_hold = case["hold"] == "respell";
        let got = open_for_writing_mut_with(
            &c.join("memory.sqlite"),
            &c.join("keys"),
            &mut clocks,
            &mut |b| {
                if respell_hold && b == Boundary::RestoreSettled {
                    holder = Some(hold(&c));
                }
            },
        );
        drop(holder);
        match got {
            Ok(store) => {
                opens.push(opened_record(&store, &root));
                if let Some(previous) = owner.replace(store) {
                    previous.close().expect("close");
                }
            }
            Err(e) => {
                opens.push(json!({"opened": false, "class": e.class()}));
                break;
            }
        }
    }
    let want_opens: Vec<Value> = case["opens"]
        .as_array()
        .expect("opens")
        .iter()
        .map(reduced)
        .collect();
    check(name, "opens", &json!(want_opens), &json!(opens))?;
    let mut steps = Vec::new();
    let mut held = Vec::new();
    if let Some(list) = case.get("then").and_then(Value::as_array) {
        let owner = owner.as_mut().expect("the owner's store");
        for op in list {
            steps.push(step(op, owner, &mut clocks, &c, &root, &mut held));
        }
    }
    drop(held);
    if let Some(owner) = owner {
        owner.close().expect("close");
    }
    if let Some(want) = case.get("steps") {
        check(name, "steps", want, &json!(steps))?;
    }
    if !clocks.log.is_empty() || !clocks.wall.is_empty() {
        return Err(format!(
            "{name}: the clocks were read less than the reference's"
        ));
    }
    let after = opened::state(&c, &root, store_id, pragmas);
    for part in AFTER {
        check(name, part, &case["after"][part], &after[part])?;
    }
    let head = after["keys"]
        .as_array()
        .expect("keys")
        .iter()
        .find(|k| k["name"] == "<id>.head")
        .map(|k| k["text"].clone())
        .unwrap_or(Value::Null);
    check(name, "head", &case["after"]["head"], &head)?;
    check(name, "index", &case["index"], &index(&c))?;
    check(name, "log", &case["log"], &log_from(&c, first))?;
    Ok(())
}

/// A `cannot_write` row: its answer for the inputs the reference read.
fn run_cannot_write(row: &Value) -> Result<(), String> {
    let conn = Connection::open_in_memory().expect("open");
    if row["query_only"] == 1 {
        conn.execute_batch("PRAGMA query_only = ON")
            .expect("pragma");
    }
    let got = cannot_write(
        &conn,
        row["read_only"].as_bool().expect("read_only"),
        row["has_key"].as_bool().expect("has_key"),
    )
    .expect("cannot_write");
    check(
        row["cannot_write"].as_str().expect("name"),
        "answer",
        &row["answer"],
        &json!(got),
    )
}

#[test]
fn every_case_re_spells_and_marks_as_the_reference() {
    let file = "store_respell.jsonl";
    let mut lines = common::jsonl(file);
    let header = lines.remove(0);
    assert_eq!(header["engine_version"], ENGINE);
    let mut failures = Vec::new();
    if header["live"] != python_tokenizer_fingerprint() {
        failures.push("the live fingerprint is not the reference's".to_owned());
    }
    let mut cannot = 0;
    for line in &lines {
        let out = if line.get("cannot_write").is_some() {
            cannot += 1;
            run_cannot_write(line)
        } else {
            run(line, &header)
        };
        if let Err(e) = out {
            failures.push(e);
        }
    }
    assert!(lines.len() > cannot, "{file}: no case");
    assert_eq!(cannot, 4, "{file}: the cannot_write rows");
    Ledger::new("every_case_re_spells_and_marks_as_the_reference", file)
        .settle(lines.len(), &failures);
}
