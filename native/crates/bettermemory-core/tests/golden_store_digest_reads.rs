//! Every case of `store_digest_reads.jsonl` against `digest_reads`: the
//! reads over each store, with the digest's mark from a script (the
//! answers, the `build` flags asked, whether a warning came), and the memo
//! scripts through the three callers' accessors. The header names stated
//! difference D1; its rows carry `"difference": "D1"` and no reference
//! answer, which follows the connection's error history there.

mod common;

use std::collections::{BTreeSet, VecDeque};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::digest_reads::{
    bodies_of, digest_ambient_ids, digest_scope_groups, digest_tokens_of, digest_unanswered_ids,
    digest_unanswered_shas, light_records, memo_mark, scopes_memo, similar_memo, supersession_memo,
    DigestMemoKey, LightRecord, MarkError, MarkSource, ReadError, StoreDigestMemo,
};
use bettermemory_core::float_repr;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::Confidence;
use bettermemory_core::scope_match::detect::ScopeMemoKey;
use bettermemory_core::scope_match::ScopeError;
use bettermemory_core::search_dedup::{DedupError, MemoKey, SimilarHit};
use bettermemory_core::store::SqlValue;
use bettermemory_core::supersession::{
    DetectError, SupersessionMatch, SupersessionMemoKey, SupersessionReport,
};
use bettermemory_core::unicode;
use common::jsonl;
use common::parity::Ledger;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const SCHEMA: [&str; 4] = [
    "CREATE TABLE digest_records (doc INTEGER PRIMARY KEY, removed, id, rid, \
     category, sha, scopes, cwd, tokens)",
    "CREATE TABLE memories (id, scopes_json, confidence, body, created, updated)",
    "CREATE TABLE tombstones (id, scopes_json, confidence, body, created, updated, \
     removed, removed_reason)",
    "CREATE TABLE standing (record_id, body_sha256)",
];

const LONG: usize = 1500;

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn untag(v: &Value) -> Sql {
    if v.is_null() {
        return Sql::Null;
    }
    let x = &v[1];
    match s(&v[0]) {
        "i" => Sql::Integer(x.as_i64().unwrap()),
        "f" => Sql::Real(s(x).parse().unwrap()),
        "s" => Sql::Text(s(x).to_owned()),
        "b" => Sql::Blob(common::unhex(s(x))),
        other => panic!("tag {other}"),
    }
}

fn run_sql(conn: &Connection, statements: &Value) {
    for st in statements.as_array().unwrap() {
        let params: Vec<Sql> = st[1].as_array().unwrap().iter().map(untag).collect();
        conn.execute(s(&st[0]), rusqlite::params_from_iter(params.iter()))
            .unwrap();
    }
}

fn insert(conn: &Connection, sql: &str, values: Vec<Sql>) {
    conn.execute(sql, rusqlite::params_from_iter(values.iter()))
        .unwrap();
}

/// The store `many` names, by `gen_store_digest_reads._many_rows`' rule.
fn many(conn: &Connection, n: i64) {
    let t = |x: String| Sql::Text(x);
    for i in 0..n {
        let rid = format!("m{i:04}");
        insert(
            conn,
            "INSERT INTO digest_records (doc, removed, id, rid, category, sha, scopes, \
             cwd, tokens) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                Sql::Integer(i + 1),
                Sql::Integer(i64::from(i % 5 == 4)),
                t(rid.clone()),
                Sql::Integer(n - i),
                t(if i % 7 == 0 { "ambient" } else { "fact" }.into()),
                t(format!("h{}", i % 3)),
                t(format!("[\"s{}\"]", i % 4)),
                t(format!("/w{}", i % 3)),
                t(format!("t{} u{} v{i}", i % 11, i % 13)),
            ],
        );
        insert(
            conn,
            "INSERT INTO memories (rowid, id, scopes_json, confidence, body, created, \
             updated) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                Sql::Integer((i * 7919) % n + 1),
                t(rid.clone()),
                t(format!("[\"s{}\"]", i % 4)),
                t("medium".into()),
                t(format!("body {i}")),
                t(format!("2026-01-{:02}T00:00:00Z", 1 + i % 28)),
                t(format!("2026-02-{:02}T00:00:00Z", 1 + i % 28)),
            ],
        );
        if i % 2 == 0 {
            insert(
                conn,
                "INSERT INTO tombstones (rowid, id, scopes_json, confidence, body, created, \
                 updated, removed, removed_reason) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    Sql::Integer(i / 2 + 1),
                    t(rid.clone()),
                    t("[]".into()),
                    t("low".into()),
                    t(format!("gone {i}")),
                    t("2026-01-01T00:00:00Z".into()),
                    t("2026-01-01T00:00:00Z".into()),
                    t(format!("2026-02-{:02}T00:00:00Z", 1 + i % 5)),
                    if i % 4 != 0 {
                        t(format!("r{}", i % 3))
                    } else {
                        Sql::Null
                    },
                ],
            );
        }
        if i % 3 == 0 {
            insert(
                conn,
                "INSERT INTO standing (record_id, body_sha256) VALUES (?, ?)",
                vec![
                    t(rid),
                    t(if i % 2 == 0 {
                        format!("h{}", i % 3)
                    } else {
                        "x".into()
                    }),
                ],
            );
        }
    }
}

fn open(store: &Value) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    for sql in SCHEMA {
        conn.execute(sql, []).unwrap();
    }
    match store.get("many") {
        Some(n) => many(&conn, n.as_i64().unwrap()),
        None => run_sql(&conn, &store["sql"]),
    }
    conn
}

/// `digest_mark` answering from a script, recording each `build`.
struct Script {
    answers: VecDeque<Value>,
    asked: Vec<bool>,
}

impl MarkSource for Script {
    fn digest_mark(&mut self, build: bool) -> Result<Option<String>, MarkError> {
        self.asked.push(build);
        match self.answers.pop_front().expect("a scripted mark") {
            Value::Null => Ok(None),
            Value::String(m) if m == "!overflow" => Err(MarkError::Overflow),
            Value::String(m) if m == "!index" => Err(MarkError::Index),
            Value::String(m) => Ok(Some(m)),
            other => panic!("mark {other}"),
        }
    }
}

fn script(answers: Option<&Value>) -> Script {
    Script {
        answers: answers
            .map(|a| a.as_array().unwrap().iter().cloned().collect())
            .unwrap_or_default(),
        asked: Vec::new(),
    }
}

fn ids(spec: Option<&Value>) -> Vec<PyStr> {
    let mut out = Vec::new();
    for item in spec.and_then(Value::as_array).into_iter().flatten() {
        if let Some(range) = item.get("many") {
            let (a, b) = (range[0].as_u64().unwrap(), range[1].as_u64().unwrap());
            out.extend((a..b).map(|i| unicode::cps(&format!("m{i:04}"))));
        } else if item.get("cps").is_some() {
            out.push(common::cps_of(&item["cps"]));
        } else {
            out.push(unicode::cps(s(item)));
        }
    }
    out
}

fn text(cps: &[u32]) -> String {
    unicode::to_string(cps).expect("no surrogate")
}

/// A JSON value as the fixture spells it.
fn py(value: &PyValue) -> Value {
    match value {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) => json!(t.parse::<i64>().unwrap()),
        PyValue::Float(f) => json!({ "float": float_repr::repr(*f) }),
        PyValue::Str(t) => json!(text(t)),
        PyValue::List(items) => Value::Array(items.iter().map(py).collect()),
        PyValue::Dict(pairs) => json!({
            "dict": pairs.iter().map(|(k, v)| json!([py(k), py(v)])).collect::<Vec<_>>()
        }),
        other => panic!("not a JSON value: {other:?}"),
    }
}

fn tag(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(n) => json!(["i", n]),
        SqlValue::Real(f) => json!(["f", float_repr::repr(*f)]),
        SqlValue::Text(t) => json!(["s", t]),
        SqlValue::Blob(b) => json!(["b", common::hex(b)]),
    }
}

fn light(r: &LightRecord) -> Value {
    json!([
        text(&r.id),
        py(&r.scopes),
        text(&r.confidence),
        text(&r.body),
        r.created.isoformat(),
        r.updated.isoformat(),
        r.removed.as_ref().map(DateTime::isoformat),
        tag(&r.removed_reason),
    ])
}

/// `_out`: an answer longer than 1,500 characters as its length and hash.
fn out(value: Value) -> Value {
    let compact = serde_json::to_string(&value).unwrap();
    let n = compact.chars().count();
    if n <= LONG {
        return value;
    }
    json!({ "digest": [n, common::hex(&Sha256::digest(compact.as_bytes()))] })
}

fn raised(e: &ReadError) -> Value {
    json!({ "raise": e.class() })
}

fn strings(ids: &[PyStr]) -> Vec<String> {
    ids.iter().map(|i| text(i)).collect()
}

/// One call's answer as the fixture spells it: `r`, `asked`, `w`.
fn call(conn: &Connection, line: &Value) -> Value {
    if let Some(pre) = line.get("pre") {
        run_sql(conn, pre);
    }
    for text in line
        .get("fail")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        assert!(conn.execute(s(text), []).is_err(), "{text} is refused");
    }
    let mut marks = script(line.get("marks"));
    let ids = ids(line.get("ids"));
    let rm = line.get("rm").and_then(Value::as_bool).unwrap_or(false);
    let mut w = false;
    let r = match s(&line["do"]) {
        "tokens" => match digest_tokens_of(conn, &strings(&ids), rm) {
            Ok(map) => {
                let mut pairs: Vec<_> = map.into_iter().collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                json!(pairs
                    .iter()
                    .map(|(k, v)| json!([k, v.iter().collect::<Vec<_>>()]))
                    .collect::<Vec<_>>())
            }
            Err(e) => raised(&e),
        },
        "groups" => match digest_scope_groups(conn, "S", &mut marks) {
            Ok(a) => {
                w = a.warning.is_some();
                match a.rows {
                    None => Value::Null,
                    Some(rows) => json!(rows
                        .iter()
                        .map(|(scopes, cwd, n)| json!([
                            scopes.iter().map(py).collect::<Vec<_>>(),
                            text(cwd),
                            n
                        ]))
                        .collect::<Vec<_>>()),
                }
            }
            Err(e) => raised(&e),
        },
        "ambient" => match digest_ambient_ids(conn, "S", &mut marks) {
            Ok(a) => {
                w = a.warning.is_some();
                match a.rows {
                    None => Value::Null,
                    Some(mut rows) => {
                        rows.sort();
                        json!(rows)
                    }
                }
            }
            Err(e) => raised(&e),
        },
        "unanswered" => match digest_unanswered_ids(conn, &mut marks) {
            Ok(None) => Value::Null,
            Ok(Some(mut rows)) => {
                rows.sort();
                json!(rows)
            }
            Err(e) => raised(&e),
        },
        "shas" => match digest_unanswered_shas(conn, &mut marks) {
            Ok(None) => Value::Null,
            Ok(Some(mut rows)) => {
                rows.sort();
                json!(rows)
            }
            Err(e) => raised(&e),
        },
        "light" => match light_records(conn, &ids, rm) {
            Ok(records) => Value::Array(records.iter().map(light).collect()),
            Err(e) => raised(&e),
        },
        "bodies" => match bodies_of(conn, &strings(&ids)) {
            Ok(map) => {
                let mut pairs: Vec<_> = map.into_iter().collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                json!(pairs
                    .iter()
                    .map(|(k, v)| json!([k, text(v)]))
                    .collect::<Vec<_>>())
            }
            Err(e) => raised(&e),
        },
        other => panic!("call {other}"),
    };
    let r = if r.get("raise").is_some() { r } else { out(r) };
    assert!(marks.answers.is_empty(), "every scripted mark asked");
    json!({ "r": r, "asked": marks.asked, "w": w })
}

fn date() -> DateTime {
    DateTime::from_isoformat(&unicode::cps("2026-01-01T00:00:00+00:00")).unwrap()
}

fn hit(token: &str) -> SimilarHit {
    SimilarHit {
        id: unicode::cps(token),
        scopes: Vec::new(),
        confidence: Confidence::High,
        snippet: Vec::new(),
        similarity: 0.5,
        relevance: "high",
        created: date(),
        updated: date(),
        removed_at: None,
        removed_reason: None,
    }
}

fn report(token: &str) -> SupersessionReport {
    let t = unicode::cps(token);
    SupersessionReport {
        eligible: true,
        supersedes: vec![SupersessionMatch {
            memory_id: t.clone(),
            outcome: t.clone(),
            evidence: t.clone(),
            cue: None,
            new_value: t.clone(),
            old_value: t.clone(),
            similarity: 0.5,
            summary: t,
        }],
        conflicts: Vec::new(),
    }
}

/// A memo key as the fixture spells it.
fn memo_key(key: &Value) -> DigestMemoKey {
    match s(&key[0]) {
        "similar" => DigestMemoKey::Similar(MemoKey {
            removed: key[1].as_bool().unwrap(),
            body: unicode::cps(s(&key[2])),
        }),
        "supersession" => DigestMemoKey::Supersession(SupersessionMemoKey {
            body: unicode::cps(s(&key[1])),
            exclude: key[2]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| unicode::cps(s(x)))
                .collect(),
        }),
        "project scopes and roots" => DigestMemoKey::Scopes(ScopeMemoKey::ProjectScopesAndRoots),
        other => panic!("key {other}"),
    }
}

/// A held key as the fixture spells it.
fn key_out(key: &DigestMemoKey) -> Value {
    match key {
        DigestMemoKey::Similar(k) => json!(["similar", k.removed, text(&k.body)]),
        DigestMemoKey::Supersession(k) => json!([
            "supersession",
            text(&k.body),
            k.exclude.iter().map(|x| text(x)).collect::<Vec<_>>()
        ]),
        DigestMemoKey::Scopes(k) => json!([k.as_str()]),
    }
}

struct Holder {
    memo: StoreDigestMemo,
    ran: bool,
}

/// One memo step: `r`, `ran`, `held`.
fn memo_step(holder: &mut Holder, step: &Value) -> Value {
    holder.ran = false;
    let mut marks = script(Some(&json!([step["mark"]])));
    let c = step["c"].clone();
    let r = match memo_mark(&mut marks) {
        Err(e) => json!({ "raise": e.class() }),
        Ok(mark) => {
            let mark = mark.as_deref();
            let token = |c: &Value| c.as_str().map(str::to_owned);
            let raise = c == json!("!raise");
            match memo_key(&step["key"]) {
                DigestMemoKey::Similar(k) => {
                    let got =
                        similar_memo(holder, |h| &mut h.memo, mark, &k, &mut |h: &mut Holder| {
                            h.ran = true;
                            if raise {
                                return Err(DedupError::EmptyCache);
                            }
                            Ok(token(&c).map(|t| vec![hit(&t)]))
                        });
                    match got {
                        Ok(Some(hits)) => json!(text(&hits[0].id)),
                        Ok(None) => Value::Null,
                        Err(_) => json!({"raise": "ValueError"}),
                    }
                }
                DigestMemoKey::Supersession(k) => {
                    let got = supersession_memo(
                        holder,
                        |h| &mut h.memo,
                        mark,
                        &k,
                        &mut |h: &mut Holder| {
                            h.ran = true;
                            if raise {
                                return Err(DetectError::Tokens(DedupError::EmptyCache));
                            }
                            Ok(token(&c).map(|t| report(&t)))
                        },
                    );
                    match got {
                        Ok(Some(r)) => json!(text(&r.supersedes[0].memory_id)),
                        Ok(None) => Value::Null,
                        Err(_) => json!({"raise": "ValueError"}),
                    }
                }
                DigestMemoKey::Scopes(k) => {
                    let got =
                        scopes_memo(holder, |h| &mut h.memo, mark, &k, &mut |h: &mut Holder| {
                            h.ran = true;
                            if raise {
                                return Err(ScopeError::Index);
                            }
                            Ok(token(&c).map(|t| (BTreeSet::from([unicode::cps(&t)]), vec![])))
                        });
                    match got {
                        Ok(Some((set, _))) => json!(text(set.iter().next().unwrap())),
                        Ok(None) => Value::Null,
                        Err(_) => json!({"raise": "ValueError"}),
                    }
                }
            }
        }
    };
    json!({
        "r": r,
        "ran": holder.ran,
        "held": holder.memo.keys().map(key_out).collect::<Vec<_>>(),
    })
}

#[test]
fn store_digest_reads_every_case() {
    let lines = jsonl("store_digest_reads.jsonl");
    let mut ledger = Ledger::new("golden_store_digest_reads", "store_digest_reads.jsonl");
    let mut total = 0;
    let mut conn: Option<Connection> = None;
    let (mut calls, mut memo_steps) = (0, 0);
    let header = &lines[0];
    assert_eq!(header["k"], "header");
    assert_eq!(header["fixture"], "store_digest_reads");
    let stated = header["stated_differences"]
        .as_object()
        .expect("stated_differences");
    let mut differing = 0;
    for (i, line) in lines.iter().enumerate().skip(1) {
        assert!(line.get("reference").is_none(), "#{i} carries a reference");
        if let Some(id) = line.get("difference") {
            let id = s(id);
            assert!(stated.contains_key(id), "#{i}: {id} is not in the header");
            differing += 1;
        }
        match s(&line["k"]) {
            "store" => conn = Some(open(line)),
            "call" => {
                let got = call(conn.as_ref().unwrap(), line);
                let want = json!({"r": line["r"], "asked": line["asked"], "w": line["w"]});
                ledger.case(format!("#{i} {}", s(&line["do"])), || {
                    assert_eq!(got, want, "#{i}")
                });
                calls += 1;
                total += 1;
            }
            "memo" => {
                let mut holder = Holder {
                    memo: StoreDigestMemo::new(),
                    ran: false,
                };
                for (j, step) in line["steps"].as_array().unwrap().iter().enumerate() {
                    let got = memo_step(&mut holder, step);
                    let want = json!({"r": step["r"], "ran": step["ran"], "held": step["held"]});
                    ledger.case(format!("#{i} memo step {j}"), || {
                        assert_eq!(got, want, "#{i} step {j}")
                    });
                    memo_steps += 1;
                    total += 1;
                }
            }
            other => panic!("line kind {other}"),
        }
    }
    assert!(
        stated.is_empty() || differing > 0,
        "the header names a difference and no row carries one"
    );
    assert!(stated.contains_key("D1"), "the header names D1");
    assert!(
        calls > 60 && memo_steps > 50,
        "{calls} calls, {memo_steps} memo steps"
    );
    ledger.finish(total);
}
