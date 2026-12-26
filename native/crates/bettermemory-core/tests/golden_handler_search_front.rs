//! Every case of `handler_search_front.jsonl` (ungated): the `prior` rows
//! through `find_prior_session_boundary` over their scripted events; and
//! every case of `handler_search_front_platform.jsonl` (gated on the
//! Unicode data and the platform, as `search_store.jsonl` is): the
//! `front` rows through `front` over `search_store.jsonl`'s main and big
//! stores rebuilt (`common::search_front`; a row naming `sql` on its own
//! copy with those statements after the recipe), each comparing the session
//! turn's recorder rows, the width, mode, surface, excluded set, boundary,
//! the side map's ids, the hits' dicts and legs, or the error's class;
//! then the `search` event `record_search` records for those dicts (with
//! the leg `_attach_hit_signals` sets) and the row's expansion.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::search_request::event::{record_search, SearchEvent};
use bettermemory_core::handlers::search_request::prior::find_prior_session_boundary_at;
use bettermemory_core::handlers::search_request::TopExpansion;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;
use common::parity::Ledger;
use common::search_front::{self as sf, compact, cps, py, row_json, Case, FRONT_FILE};
use common::{assert_count, jsonl};
use serde_json::{json, Value};

const FILE: &str = "handler_search_front.jsonl";

/// The rows handed to the visitor, then no read error.
fn over(rows: &[PyValue]) -> impl FnOnce(&mut dyn FnMut(&PyValue)) -> Option<()> + '_ {
    move |visit| {
        rows.iter().for_each(visit);
        None
    }
}

fn now(header: &Value) -> DateTime {
    DateTime::from_isoformat(&cps(header["now"].as_str().expect("now"))).expect("now")
}

fn prior(row: &Value) {
    let events: Vec<PyValue> = row["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(py)
        .collect();
    let current = row["current"].as_str().map(cps);
    let harness = row["harness"].as_str().map(cps);
    let at = row.get("now").map(|_| now(row));
    let found =
        find_prior_session_boundary_at(over(&events), current.as_deref(), harness.as_deref(), at)
            .expect("no read error");
    assert_eq!(
        found.map(|d| d.isoformat()),
        row["boundary"].as_str().map(str::to_owned),
        "{}",
        row["label"]
    );
}

fn expansion(extra: &Value) -> TopExpansion {
    let Some(e) = extra.get("expansion").and_then(Value::as_array) else {
        return TopExpansion {
            expanded_id: None,
            drift_missing: "0".to_owned(),
            commit_drift_status: None,
            commits_since_verify: None,
        };
    };
    TopExpansion {
        expanded_id: e[0].as_str().map(cps),
        drift_missing: e[1].as_i64().expect("int").to_string(),
        commit_drift_status: e[2].as_str().map(cps),
        commits_since_verify: e[3].as_i64().map(|n| n.to_string()),
    }
}

fn front_row(row: &Value, opened: &sf::Opened, at: DateTime) {
    let label = &row["label"];
    let case = Case {
        opened,
        who: row["who"].as_str().expect("who"),
        request: &row["request"],
        extra: &row["extra"],
    };
    let mut ran = sf::run(&case, at);
    let turn: Vec<Value> = ran.rec.rows.iter().map(|(k, f)| row_json(k, f)).collect();
    assert_eq!(json!(turn), row["turn_rows"], "{label}: turn rows");
    let front = match ran.result {
        Err(e) => {
            assert_eq!(json!(sf::error_class(&e)), row["error"], "{label}");
            return;
        }
        Ok(f) => f,
    };
    assert!(
        row.get("error").is_none(),
        "{label}: expected {}",
        row["error"]
    );
    assert_eq!(json!(front.max_results), row["max_results"], "{label}");
    let mode = match front.mode {
        bettermemory_core::search::Mode::Keyword => "keyword",
        bettermemory_core::search::Mode::Bm25 => "bm25",
        bettermemory_core::search::Mode::Hybrid => "hybrid",
    };
    assert_eq!(json!(mode), row["mode"], "{label}");
    assert_eq!(json!(front.surface), row["surface"], "{label}");
    let excluded: Vec<String> = front
        .excluded
        .iter()
        .map(|s| unicode::to_string(s).expect("scope"))
        .collect();
    assert_eq!(json!(excluded), row["excluded"], "{label}");
    assert_eq!(
        json!(front.prior_boundary.map(|d| d.isoformat())),
        row["boundary"],
        "{label}"
    );
    let ids: Vec<String> = front
        .memories
        .iter()
        .map(|m| unicode::to_string(&m.fields.id).expect("id"))
        .collect();
    assert_eq!(json!(ids), row["memories"], "{label}: side map");
    assert_eq!(json!(front.matched_leg), row["legs"], "{label}: legs");
    assert_eq!(json!(front.unlisted), row["unlisted"], "{label}: unlisted");
    let rows = Value::Array(front.out.iter().map(compact).collect());
    assert_eq!(rows, row["rows"], "{label}: hit dicts");
    assert_eq!(
        ran.drift_calls,
        front.hits.len(),
        "{label}: one drift read a hit"
    );

    // The served rows with each hit's leg, then the event.
    let mut served = front.out.clone();
    for r in &mut served {
        let id = r.get("id").cloned();
        let leg = front
            .matched_leg
            .iter()
            .find(|(k, _)| matches!(&id, Some(PyValue::Str(s)) if *s == cps(k)))
            .map(|(_, v)| v.clone());
        if let (Some(leg), PyValue::Dict(items)) = (leg.filter(|l| !l.is_empty()), r) {
            items.push((PyValue::str("matched_leg"), PyValue::str(&leg)));
        }
    }
    ran.rec.rows.clear();
    let req = &row["request"];
    let query = cps(req["query"].as_str().expect("query"));
    let client = req.get("client").and_then(Value::as_str).map(cps);
    let model = req.get("model").and_then(Value::as_str).map(cps);
    let expansion = expansion(&row["extra"]);
    let nothing = row["extra"].get("nothing").and_then(Value::as_str);
    let ev = SearchEvent {
        query: &query,
        scopes: front.scopes.as_deref(),
        exclude_scopes: front.exclude_scopes.as_deref(),
        client: client.as_deref(),
        model: model.as_deref(),
        max_results: front.max_results,
        expand_top: req
            .get("expand_top")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        expansion: &expansion,
        auto_scope: req
            .get("auto_scope")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        surface: front.surface,
        nothing,
        since_prior_session: req
            .get("since_prior_session")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        prior_boundary: front.prior_boundary.as_ref(),
        whole: &[],
    };
    record_search(&mut ran.rec, &served, &front.hits, &ev).expect("the event");
    let event: Vec<Value> = ran.rec.rows.iter().map(|(k, f)| row_json(k, f)).collect();
    assert_eq!(json!(event), row["event"], "{label}: event");
}

#[test]
fn every_prior_case() {
    let rows = jsonl(FILE);
    assert_eq!(rows[0]["fixture"], "handler_search_front");
    let mut checked = 0;
    for row in &rows[1..] {
        assert_eq!(row["kind"], "prior", "{}", row["label"]);
        prior(row);
        checked += 1;
    }
    assert_count(FILE, checked, rows.len() - 1);
}

#[test]
fn every_front_case() {
    let rows = jsonl(FRONT_FILE);
    let header = &rows[0];
    assert_eq!(header["fixture"], "handler_search_front_platform");
    let at = now(header);
    let main = sf::open("main", &[]);
    let big = sf::open("big", &[]);
    let mut ledger = Ledger::new("golden_handler_search_front", FRONT_FILE);
    let mut checked = 0;
    for row in &rows[1..] {
        assert_eq!(row["kind"], "front", "{}", row["label"]);
        let name = row["store"].as_str().expect("store");
        let own = row["extra"]
            .get("sql")
            .and_then(Value::as_array)
            .map(|sql| sf::open(name, sql));
        let opened = match (&own, name) {
            (Some(o), _) => o,
            (None, "main") => &main,
            (None, _) => &big,
        };
        ledger.case(row["label"].as_str().expect("label"), || {
            front_row(row, opened, at);
        });
        checked += 1;
    }
    ledger.finish(checked);
    assert_count(FRONT_FILE, checked, rows.len() - 1);
}
