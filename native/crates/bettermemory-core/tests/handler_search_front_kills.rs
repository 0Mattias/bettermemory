//! Cases a plausible wrong port of memory_search's ranking front fails:
//! the boundary's strict cut, its reads only for a truthy session, a read
//! error after the rows, the turn bumped before the width is checked, the
//! session's disabled scopes in the excluded set, the pool's pricing by
//! path, the since slice filtered by the ranking alone, and the event's
//! optional keys and their places.

mod common;

use std::cell::Cell;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::search_request::event::{record_search, EventError, SearchEvent};
use bettermemory_core::handlers::search_request::front::FrontError;
use bettermemory_core::handlers::search_request::prior::find_prior_session_boundary;
use bettermemory_core::handlers::search_request::TopExpansion;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::summaries::MemoryHit;
use bettermemory_core::records::Confidence;
use bettermemory_core::response_rows::ResponseBuilder;
use bettermemory_core::store::digest;
use bettermemory_core::store::event_reads::{iter_events, visit_events};
use bettermemory_core::store::index_reads::rows_updated_since;
use bettermemory_core::store::pool::{Filters, PoolReader, POOL_SIZE};
use bettermemory_core::store::record_reads::{get_memory, light_by_ids};
use bettermemory_core::unicode;
use common::search_front::{self as sf, cps, Case};
use serde_json::{json, Value};

fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-06-01T12:00:00+00:00")).expect("now")
}

fn ev(session: &str, ts: &str) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("ts"), PyValue::str(ts)),
        (PyValue::str("session"), PyValue::str(session)),
    ])
}

#[test]
fn the_events_are_read_only_for_a_truthy_session() {
    let called = Cell::new(0);
    for current in [None, Some(cps(""))] {
        let found = find_prior_session_boundary::<()>(
            |visit| {
                called.set(called.get() + 1);
                visit(&ev("b", "2026-01-01T00:00:00Z"));
                None
            },
            current.as_deref(),
            None,
            None,
        );
        assert_eq!(found, Ok(None));
    }
    assert_eq!(called.get(), 0);
}

#[test]
fn a_read_error_after_the_rows_is_raised() {
    let found = find_prior_session_boundary(
        |visit| {
            visit(&ev("b", "2026-01-01T00:00:00Z"));
            Some("OperationalError")
        },
        Some(&cps("a")),
        None,
        None,
    );
    assert_eq!(found, Err("OperationalError"));
}

#[test]
fn the_store_events_are_visited_in_order_then_the_read_error() {
    // A telemetry row whose `ts` is not UTF-8 stops the read (`sqlite3`
    // refuses to decode it) after the rows before it were visited.
    let opened = sf::open("main", &[json!(sf::UNSHARED)]);
    sf::tamper(
        &opened.file,
        "ALTER TABLE log RENAME TO log_rows; \
         CREATE VIEW log AS SELECT seq, CASE WHEN seq = 1005 THEN CAST(X'FF' AS TEXT) ELSE ts END AS ts, \
         session, kind, payload, prev_mac, mac FROM log_rows",
    );
    let mut seen = Vec::new();
    let error = visit_events(opened.store.connection(), 1000, &mut |ev| seen.push(ev));
    let read = iter_events(opened.store.connection(), 1000);
    assert_eq!(seen.len(), 4, "the four rows before the undecodable ts");
    assert_eq!(seen, read.items);
    assert!(read.error.is_some(), "the read stops");
    assert_eq!(
        error.map(|e| e.class()),
        read.error.map(|e| e.class()),
        "the same raise"
    );
    assert!(seen.iter().all(|e| e.get("ts").is_some()));
}

#[test]
fn equal_instants_keep_the_first_and_its_offset() {
    let found = find_prior_session_boundary::<()>(
        |visit| {
            visit(&ev("b", "2026-01-03T00:00:00Z"));
            visit(&ev("c", "2026-01-03T06:00:00+06:00"));
            None
        },
        Some(&cps("a")),
        None,
        None,
    )
    .expect("no error")
    .expect("a boundary");
    assert_eq!(found.isoformat(), "2026-01-03T00:00:00+00:00");
}

fn case<'a>(opened: &'a sf::Opened, request: &'a Value, extra: &'a Value) -> Case<'a> {
    Case {
        opened,
        who: "alpha/unscoped",
        request,
        extra,
    }
}

#[test]
fn a_record_updated_at_the_boundary_is_the_prior_sessions() {
    // An event of another session at the newest record's own `updated`.
    let opened = sf::open(
        "main",
        &[json!(
            "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) \
             VALUES (2001, '2026-05-31T13:00:00Z', 's-x', 'search', '{}', '', 'ff')"
        )],
    );
    let boundary = DateTime::from_isoformat(&cps("2026-05-31T13:00:00+00:00")).expect("dt");
    // The index read takes the equal row (`>=`); the front drops it.
    assert_eq!(
        rows_updated_since(opened.store.connection(), &boundary)
            .expect("rows")
            .len(),
        1
    );
    let request = json!({"query": "", "since_prior_session": true});
    let extra = json!({"session": "s-current", "harness": "s-harness"});
    let ran = sf::run(&case(&opened, &request, &extra), now());
    let front = ran.result.expect("a front");
    assert_eq!(
        front.prior_boundary.map(|d| d.isoformat()).as_deref(),
        Some("2026-05-31T13:00:00+00:00")
    );
    assert!(front.memories.is_empty());
    assert!(front.hits.is_empty());
}

#[test]
fn the_since_slice_is_filtered_by_the_ranking() {
    // The since pool is read with no filter, so the ranking's admission,
    // excluded set, scope filter and writer filters alone keep these
    // records out (ids only: no score is compared, so this holds on every
    // platform, where the gated golden rows are set aside).
    let opened = sf::open("main", &[]);
    let ids = |who: &str, request: Value, extra: Value| -> Vec<String> {
        let ran = sf::run(
            &Case {
                opened: &opened,
                who,
                request: &request,
                extra: &extra,
            },
            now(),
        );
        let front = ran.result.expect("a front");
        assert!(front.prior_boundary.is_some());
        front
            .hits
            .iter()
            .map(|h| unicode::to_string(&h.id).expect("id"))
            .collect()
    };
    let since = |more: Value| {
        let mut r = json!({"query": "", "since_prior_session": true});
        for (k, v) in more.as_object().expect("an object") {
            r[k] = v.clone();
        }
        r
    };
    let legacy = json!({"session": "s-legacy", "harness": "s-harness"});
    let unfiltered = ids("alpha/unscoped", since(json!({})), legacy.clone());
    assert_eq!(unfiltered.len(), 2, "{unfiltered:?}");
    let current = json!({"session": "s-current", "harness": "s-harness"});
    assert!(!ids("alpha/unscoped", since(json!({})), current.clone()).is_empty());
    assert!(ids("plain/auto_scope", since(json!({})), current).is_empty());
    for more in [
        json!({"exclude_scopes": ["tools"]}),
        json!({"scopes": ["db"]}),
        json!({"client": "claude-code"}),
        json!({"model": "m-1"}),
    ] {
        assert!(
            ids("alpha/unscoped", since(more.clone()), legacy.clone()).is_empty(),
            "{more}"
        );
    }
    let disabled = json!({"session": "s-legacy", "harness": "s-harness", "disabled": ["tools"]});
    assert!(ids("alpha/unscoped", since(json!({})), disabled).is_empty());
}

#[test]
fn the_turn_is_bumped_before_the_width_is_checked() {
    let opened = sf::open("main", &[]);
    let request = json!({"query": "docker", "mode": "fuzzy"});
    let extra = json!({});
    let ran = sf::run(&case(&opened, &request, &extra), now());
    assert!(matches!(ran.result, Err(FrontError::Request(_))));
    assert_eq!(ran.state.lock().turn_counter, 1);
    // A bad scope is refused before the pool is read: no admission call.
    let request = json!({"query": "docker", "scopes": ["ok", "Bad"]});
    let ran = sf::run(&case(&opened, &request, &extra), now());
    assert!(matches!(ran.result, Err(FrontError::Scope(_))));
    assert!(ran.admission_calls.is_empty());
}

#[test]
fn disabled_scopes_are_excluded_without_any_exclusion_asked() {
    let opened = sf::open("main", &[]);
    let request = json!({"query": "docker"});
    let extra = json!({"disabled": ["tools"]});
    let ran = sf::run(&case(&opened, &request, &extra), now());
    let front = ran.result.expect("a front");
    assert!(front.exclude_scopes.is_none());
    assert_eq!(front.excluded.len(), 1);
    assert!(front
        .memories
        .iter()
        .all(|m| m.fields.scopes != vec![cps("tools")]));
    let open = sf::run(&case(&opened, &request, &json!({})), now())
        .result
        .expect("a front");
    assert!(open
        .memories
        .iter()
        .any(|m| m.fields.scopes == vec![cps("tools")]));
}

#[test]
fn only_the_query_pool_is_priced() {
    let opened = sf::open("main", &[]);
    let reader = PoolReader::new(&opened.store);
    let table = &opened.admissions["alpha/unscoped"];
    let filters = Filters {
        admission: Some(table),
        ..Filters::default()
    };
    let pool = reader
        .resolve_search_pool("docker", &filters, POOL_SIZE, Some(digest::fingerprint()))
        .expect("a pool");
    assert!(pool.priced());
    assert!(pool
        .statistics(&["docker".to_owned()])
        .expect("stats")
        .is_some());
    let ids: Vec<String> = pool
        .memories()
        .iter()
        .map(|m| unicode::to_string(&m.fields.id).expect("id"))
        .collect();
    assert_eq!(ids, pool.ids());
    let since = reader.since_pool(&pool.rowids).expect("a pool");
    assert!(!since.priced());
    assert_eq!(
        since.statistics(&["docker".to_owned()]).expect("stats"),
        None
    );
    assert_eq!(since.ids(), pool.ids());
}

fn hit_row(id: &str, terms: &[&str], leg: Option<&str>) -> PyValue {
    let mut items = vec![
        (PyValue::str("id"), PyValue::str(id)),
        (PyValue::str("relevance"), PyValue::str("high")),
        (PyValue::str("score"), PyValue::Float(1.5)),
        (
            PyValue::str("match_terms"),
            PyValue::List(terms.iter().map(|t| PyValue::str(t)).collect()),
        ),
    ];
    if let Some(leg) = leg {
        items.push((PyValue::str("matched_leg"), PyValue::str(leg)));
    }
    PyValue::Dict(items)
}

fn keys(rec: &sf::Rec) -> Vec<String> {
    rec.rows[0]
        .1
        .iter()
        .map(|(k, _)| match k {
            PyValue::Str(s) => unicode::to_string(s).expect("key"),
            _ => panic!("a str key"),
        })
        .collect()
}

fn value<'r>(rec: &'r sf::Rec, key: &str) -> Option<&'r PyValue> {
    rec.rows[0]
        .1
        .iter()
        .find(|(k, _)| *k == PyValue::str(key))
        .map(|(_, v)| v)
}

#[test]
fn the_event_keeps_its_optional_keys_in_place() {
    let expansion = TopExpansion {
        expanded_id: None,
        drift_missing: "0".to_owned(),
        commit_drift_status: None,
        commits_since_verify: None,
    };
    let query = cps("docker");
    let empty: Vec<Vec<u32>> = Vec::new();
    let excluded = vec![cps("misc")];
    let mut hit = MemoryHit::new(
        cps("A"),
        Vec::new(),
        Confidence::High,
        Vec::new(),
        1.5,
        now(),
        now(),
    );
    hit.query_unique = 3;
    let rows = [
        hit_row("A", &["docker"], Some("lexical")),
        hit_row("B", &[], None),
    ];
    let base = SearchEvent {
        query: &query,
        scopes: Some(&empty),
        exclude_scopes: Some(&empty),
        client: None,
        model: None,
        max_results: 5,
        expand_top: false,
        expansion: &expansion,
        auto_scope: true,
        surface: "search_auto_scope",
        nothing: None,
        since_prior_session: false,
        prior_boundary: None,
        whole: &[],
    };
    let mut rec = sf::Rec {
        session: cps("s"),
        rows: Vec::new(),
    };
    record_search(&mut rec, &rows, std::slice::from_ref(&hit), &base).expect("event");
    let k = keys(&rec);
    assert!(!k.contains(&"exclude_scopes".to_owned()) && !k.contains(&"membership".to_owned()));
    assert_eq!(
        value(&rec, "scopes_filter"),
        Some(&PyValue::List(Vec::new()))
    );
    assert_eq!(value(&rec, "query_unique"), Some(&PyValue::int(3)));
    assert_eq!(
        value(&rec, "relevance_v2"),
        Some(&PyValue::List(vec![
            PyValue::str("low"),
            PyValue::str("low")
        ]))
    );
    assert_eq!(
        value(&rec, "matched_leg"),
        Some(&PyValue::List(vec![PyValue::str("lexical"), PyValue::None]))
    );
    assert_eq!(
        value(&rec, "match_counts"),
        Some(&PyValue::List(vec![PyValue::int(1), PyValue::int(0)]))
    );

    let boundary = DateTime::from_isoformat(&cps("2026-01-03T06:00:00+06:00")).expect("dt");
    let set = SearchEvent {
        exclude_scopes: Some(&excluded),
        nothing: Some("no caller"),
        prior_boundary: Some(&boundary),
        whole: &[],
        ..base
    };
    let mut rec = sf::Rec {
        session: cps("s"),
        rows: Vec::new(),
    };
    record_search(&mut rec, &rows, &[], &set).expect("event");
    let k = keys(&rec);
    let at = |name: &str| k.iter().position(|x| x == name).expect(name);
    assert_eq!(at("membership"), at("membership_surface") + 1);
    assert_eq!(at("since_prior_session"), at("membership") + 1);
    assert_eq!(at("exclude_scopes"), k.len() - 1);
    assert_eq!(
        value(&rec, "membership"),
        Some(&PyValue::str("admitted nothing: no caller"))
    );
    assert_eq!(value(&rec, "query_unique"), Some(&PyValue::int(0)));
    // `isoformat_utc` replaces `+00:00` only: an offset boundary keeps
    // its offset, as the reference records it.
    assert_eq!(
        value(&rec, "prior_session_boundary"),
        Some(&PyValue::str("2026-01-03T06:00:00+06:00"))
    );
}

#[test]
fn a_served_row_without_an_id_records_nothing() {
    let expansion = TopExpansion {
        expanded_id: None,
        drift_missing: "0".to_owned(),
        commit_drift_status: None,
        commits_since_verify: None,
    };
    let query = cps("q");
    let ev = SearchEvent {
        query: &query,
        scopes: None,
        exclude_scopes: None,
        client: None,
        model: None,
        max_results: 5,
        expand_top: false,
        expansion: &expansion,
        auto_scope: true,
        surface: "search_auto_scope",
        nothing: None,
        since_prior_session: false,
        prior_boundary: None,
        whole: &[],
    };
    let mut rec = sf::Rec {
        session: cps("s"),
        rows: Vec::new(),
    };
    let rows = [PyValue::Dict(vec![(
        PyValue::str("relevance"),
        PyValue::str("high"),
    )])];
    assert_eq!(
        record_search(&mut rec, &rows, &[], &ev),
        Err(EventError::KeyError("id"))
    );
    assert!(rec.rows.is_empty());
}

#[test]
fn the_side_map_holds_each_hits_full_record_and_the_rest_as_read() {
    // A signed `memory_put` row for the newest record: its full read
    // carries the origin the payload signs, which the light read (no
    // attestation payload) does not.
    let put = "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) \
        VALUES (3001, '2026-05-31T13:00:00Z', NULL, 'memory_put', \
        '{\"memory\": {\"id\": \"01J00000000000000000000000\"}, \
        \"native_origin\": \"{\\\"cwd\\\": \\\"/r\\\", \\\"repo\\\": \\\"/r\\\"}\"}', \
        '', 'aa')";
    let mac = "UPDATE memories SET log_mac = 'aa' WHERE id = '01J00000000000000000000000'";
    let opened = sf::open("main", &[json!(mac), json!(put)]);
    let conn = opened.store.connection();
    let id = "01J00000000000000000000000".to_owned();
    let full = get_memory(conn, &id).expect("the full read");
    let light = light_by_ids(conn, std::slice::from_ref(&id))
        .expect("the light read")
        .remove(0);
    assert_ne!(
        full, light,
        "the full read carries what the light one lacks"
    );
    let request = json!({"query": "docker compose", "max_results": 1});
    let extra = json!({});
    let front = sf::run(&case(&opened, &request, &extra), now())
        .result
        .expect("a front");
    let hits: Vec<String> = front
        .hits
        .iter()
        .map(|h| unicode::to_string(&h.id).expect("id"))
        .collect();
    assert!(hits.contains(&id), "the newest record is a hit");
    let mut others = 0;
    for m in &front.memories {
        let mid = unicode::to_string(&m.fields.id).expect("id");
        if hits.contains(&mid) {
            assert_eq!(m, &get_memory(conn, &mid).expect("full"), "{mid}");
        } else {
            others += 1;
            let read = light_by_ids(conn, std::slice::from_ref(&mid)).expect("light");
            assert_eq!(m, &read[0], "{mid}");
        }
    }
    assert!(others > 0, "the pool holds records that are not hits");
}

#[test]
fn a_statistics_read_that_fails_is_raised() {
    // The index is gone once the ranking primes the admission, after the
    // pool was drawn: the statistics read of the query's terms fails.
    let opened = sf::open("main", &[json!(sf::UNSHARED)]);
    let request = json!({"query": "postgres connection pool"});
    let extra = json!({});
    let at = now();
    let ran = sf::run_with(
        &case(&opened, &request, &extra),
        &mut move || at,
        Some("DROP TABLE memories_fts"),
    );
    assert!(
        matches!(ran.result, Err(FrontError::Pool(_))),
        "{:?}",
        ran.result.as_ref().err()
    );
}

#[test]
fn a_tokenizer_stamp_that_cannot_be_read_is_raised_on_the_since_path() {
    // The stamp's row (`index_rebuilt`) answers a NULL seq, which the
    // event walk never reads (`seq > 0`) and the stamp read refuses.
    let opened = sf::open(
        "main",
        &[
            json!(
                "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) VALUES \
             (4001, '2026-05-01T00:00:00Z', NULL, 'index_rebuilt', \
             '{\"new_fingerprint\": \"x\"}', '', 'ee')"
            ),
            json!(sf::UNSHARED),
        ],
    );
    sf::tamper(
        &opened.file,
        "ALTER TABLE log RENAME TO log_rows; \
         CREATE VIEW log AS SELECT CASE WHEN kind = 'index_rebuilt' THEN NULL \
         ELSE seq END AS seq, ts, session, kind, payload, prev_mac, mac FROM log_rows",
    );
    let request = json!({"query": "", "since_prior_session": true});
    let extra = json!({"session": "s-legacy", "harness": "s-harness"});
    let ran = sf::run(&case(&opened, &request, &extra), now());
    assert!(
        matches!(ran.result, Err(FrontError::Pool(_))),
        "{:?}",
        ran.result.as_ref().err()
    );
}

#[test]
fn the_dicts_are_made_at_the_clocks_second_read() {
    // A verified record, whose verification the instant decides.
    let opened = sf::open(
        "main",
        &[json!(
            "UPDATE memories SET last_verified_at = '2026-05-30T00:00:00+00:00' \
             WHERE id = '01J00000000000000000000000'"
        )],
    );
    let request = json!({"query": "docker"});
    let extra = json!({});
    let first = now();
    let second = DateTime::from_isoformat(&cps("2027-09-01T12:00:00+00:00")).expect("dt");
    let mut reads = vec![second, first];
    let ran = sf::run_with(
        &case(&opened, &request, &extra),
        &mut || reads.pop().expect("two reads"),
        None,
    );
    let front = ran.result.expect("a front");
    assert_eq!(front.now, second);
    let responses = ResponseBuilder {
        stale_after_days: 90,
    };
    let at = |t: DateTime| -> Vec<PyValue> {
        front
            .hits
            .iter()
            .map(|h| responses.hit_to_dict(h, t).expect("a dict"))
            .collect()
    };
    assert!(!front.hits.is_empty());
    assert_ne!(at(first), at(second), "the instants give other dicts");
    assert_eq!(front.out, at(second));
}
