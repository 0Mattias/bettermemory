//! Cases a plausible wrong port of the declared moves and merges fails:
//! the tenant read before `make_boundary`, the moving set chosen after the
//! source's row was written, a boundary in the chain ignored, a home row
//! rebuilt in another key order or with its rule dropped when None,
//! Python's truthiness and `str()` replaced by a plain string test, a
//! decoder error swallowed, an unresolved checkout counted, a target
//! merged into `global` checked as a project, the token given to the
//! checkout as it was before the split, and the parts' log read whole
//! (the store's error at a later row before a row's KeyError).

mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;

use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};
use common::membership_rows::{field, lines, name};

const FILE: &str = "membership_declare_moves.jsonl";

fn header() -> PyValue {
    lines(FILE).remove(0)
}

fn model(set: &str) -> (moves::Model, moves::Writes) {
    let h = header();
    let case = PyValue::Dict(vec![(PyValue::str("tables"), PyValue::str(set))]);
    let log = if set == "world" {
        moves::log_rows(&PyValue::str("world"), &h)
    } else {
        Vec::new()
    };
    moves::model_over(moves::tables(&case, &h), log)
}

fn c(text: &str) -> PyStr {
    cps(text)
}

fn tenant(m: &mut moves::Model, pid: &str) -> Option<String> {
    m.project(&c(pid))
        .expect("a project")
        .tenant
        .map(|t| unicode::to_string(&t).expect("a tenant"))
}

fn events(m: &moves::Model) -> Vec<PyValue> {
    m.store()
        .inner
        .0
        .borrow()
        .log
        .iter()
        .filter(|call| matches!(call, PyValue::List(v) if name(&v[0]) == "record"))
        .cloned()
        .collect()
}

#[test]
fn the_tenant_is_read_after_the_destination_became_a_boundary() {
    let (mut m, _) = model("boundary");
    m.merge(&c("Q2"), &c("Q20"), &c("ev")).expect("merged");
    // Q20 was in Q1's tenant; the boundary source made it a tenant of its own.
    assert_eq!(tenant(&mut m, "Q20").as_deref(), Some("Q20"));
    for pid in ["Q3", "Q4", "Q8", "Q10"] {
        assert_eq!(tenant(&mut m, pid).as_deref(), Some("Q20"), "{pid}");
    }
    // An independent boundary and its rows stay.
    assert_eq!(tenant(&mut m, "Q7").as_deref(), Some("Q5"));
}

#[test]
fn the_moving_projects_are_chosen_before_the_source_is_merged() {
    let (mut m, _) = model("tenant");
    m.merge(&c("P2"), &c("P20"), &c("ev")).expect("merged");
    for pid in ["P3", "P4", "P11", "P13"] {
        assert_eq!(tenant(&mut m, pid).as_deref(), Some("P20"), "{pid}");
    }
    // Walled by the boundary P9, and in P5's own tenant: unmoved.
    assert_eq!(tenant(&mut m, "P8").as_deref(), Some("P1"));
    assert_eq!(tenant(&mut m, "P6").as_deref(), Some("P5"));
    let src = m.project(&c("P2")).expect("P2");
    assert_eq!(src.merged_into, Some(c("P20")));
    assert_eq!(src.provisional, None, "the merge clears provisional");
    assert_eq!(src.tenant, Some(c("P1")), "the source keeps its tenant");
}

#[test]
fn a_merge_to_itself_writes_nothing() {
    let (mut m, _) = model("tenant");
    m.merge(&c("P10"), &c("P1"), &c("ev")).expect("no merge");
    m.merge(&c("P22"), &c("P20"), &c("ev")).expect("no merge");
    assert!(events(&m).is_empty());
    assert!(m.rows().is_empty());
}

#[test]
fn a_boundary_before_the_source_walls_a_project_off() {
    let (mut m, _) = model("tenant");
    let p2 = m.project(&c("P2")).expect("P2");
    let got = m.merging_projects(&p2).expect("selected");
    assert_eq!(got, vec![c("P3"), c("P4"), c("P11"), c("P13")]);
    let p1 = m.project(&c("P1")).expect("P1");
    let got = m.merging_projects(&p1).expect("selected");
    assert!(
        got.contains(&c("P8")),
        "a boundary source carries its tenant whole"
    );
    assert!(
        !got.contains(&c("P10")),
        "a merged project is never selected"
    );
}

#[test]
fn a_home_keeps_its_key_order_and_spells_its_rule_by_str() {
    let (mut m, _) = model("world");
    let k = m.checkout(&c("K1")).expect("K1");
    let parts = [c("P3")].into_iter().collect();
    m.rehome_checkout(&k, &c("P2"), &c("by"), &parts)
        .expect("rehomed");
    let homes = m
        .store()
        .inner
        .0
        .borrow()
        .tables
        .get("homes")
        .cloned()
        .expect("homes");
    let find = |rid: &str| {
        homes
            .iter()
            .find(|h| h.get("record_id") == Some(&PyValue::str(rid)))
            .cloned()
            .expect("a home")
    };
    let r5 = find("R5");
    let PyValue::Dict(items) = &r5 else {
        panic!("a dict")
    };
    let keys: Vec<String> = items.iter().map(|(k, _)| name(k)).collect();
    assert_eq!(keys, ["record_id", "project", "checkout", "rule", "n"]);
    assert_eq!(field(&r5, "rule"), &PyValue::str("7|by"));
    assert_eq!(field(&find("R6"), "rule"), &PyValue::str("None|by"));
    // R2 is homed in the part P3, R3 in P8 which is merged into P3.
    assert_eq!(field(&find("R2"), "project"), &PyValue::str("P3"));
    assert_eq!(field(&find("R3"), "project"), &PyValue::str("P8"));
    assert_eq!(field(&find("R1"), "project"), &PyValue::str("P2"));
}

#[test]
fn the_parts_read_file_ids_by_python_truthiness_and_str() {
    let (mut m, _) = model("world");
    let parts = m.parts_in(&c("K1")).expect("parts");
    let ids: Vec<PyStr> = parts.iter().map(|p| p.1.clone()).collect();
    assert_eq!(ids, [c("F1"), c("F6"), c("7"), c("True"), c("1e+16")]);
    let dirs: Vec<Option<PyStr>> = parts.iter().map(|p| p.2.clone()).collect();
    assert_eq!(
        dirs,
        [
            Some(c("/w/r/a")),
            None,
            Some(c("/w/r/n")),
            Some(c("True")),
            Some(c("2.5"))
        ]
    );
}

#[test]
fn a_payload_that_is_not_json_raises_by_the_decoder_class() {
    let h = header();
    let (tables, mut log) = moves::world(&h);
    log.truncate(1);
    for (payload, class) in [
        ("{bad".to_string(), "JSONDecodeError"),
        (
            format!("{{\"file_id\": {}}}", "1".repeat(4301)),
            "ValueError",
        ),
        (String::new(), "JSONDecodeError"),
    ] {
        let mut rows = log.clone();
        rows.push(moves::log_row(2, "project_file_bound", payload));
        let (mut m, _) = moves::model_over(tables.clone(), rows);
        match m.parts_in(&c("K1")) {
            Err(Error::Raised(r)) => assert_eq!(r.class, class),
            other => panic!("expected {class}, got {other:?}"),
        }
    }
    // Another kind's payload is never decoded.
    let mut rows = log.clone();
    rows.insert(0, moves::log_row(1, "checkout_registered", "{bad".into()));
    let (mut m, _) = moves::model_over(tables, rows);
    assert_eq!(m.parts_in(&c("K1")).expect("parts").len(), 1);
}

/// The world's log cut to F1's row, a row whose file binds a project
/// that is not recorded (`project` raises KeyError) and F8's row, over
/// the world's tables with that binding added.
fn a_lost_part_then_a_later_row() -> moves::Model {
    let h = header();
    let (mut tables, log) = moves::world(&h);
    let files = tables.get_mut("project_files").expect("project_files");
    let mut lost = files[0].clone();
    let PyValue::Dict(items) = &mut lost else {
        panic!("a dict")
    };
    for (k, v) in items.iter_mut() {
        match name(k).as_str() {
            "file_id" => *v = PyValue::str("FX"),
            "project" => *v = PyValue::str("PGONE"),
            _ => {}
        }
    }
    files.push(lost);
    let rows = vec![
        log[0].clone(),
        moves::log_row(
            2,
            "project_file_bound",
            r#"{"checkout": "K1", "file_id": "FX"}"#.into(),
        ),
        moves::log_row(
            3,
            "project_file_bound",
            r#"{"checkout": "K1", "file_id": "F8"}"#.into(),
        ),
    ];
    moves::model_over(tables, rows).0
}

#[test]
fn the_parts_walk_the_log_row_by_row_so_a_raise_comes_before_a_later_store_error() {
    // The reference's `for` raises KeyError at the lost part's row and
    // never reads the next one, which the store cannot read here.
    let mut m = a_lost_part_then_a_later_row();
    m.store().lazy_fail_at.set(Some(2));
    match m.parts_in(&c("K1")) {
        Err(Error::Raised(r)) => assert_eq!(r.class, "KeyError"),
        other => panic!("expected KeyError, got {other:?}"),
    }
    // The log is asked once.
    let asked = m
        .store()
        .inner
        .0
        .borrow()
        .log
        .iter()
        .filter(|call| matches!(call, PyValue::List(v) if name(&v[0]) == "log"))
        .count();
    assert_eq!(asked, 1);
    // A store error at the lost part's own row comes first.
    let mut m = a_lost_part_then_a_later_row();
    m.store().lazy_fail_at.set(Some(1));
    match m.parts_in(&c("K1")) {
        Err(Error::Store(e)) => assert_eq!(e, c("unreadable row")),
        other => panic!("expected the store's error, got {other:?}"),
    }
}

#[test]
fn a_join_with_only_an_unresolved_checkout_merges() {
    let (mut m, _) = model("world");
    let k = m.checkout(&c("K6")).expect("K6");
    let got = m.join_checkout(&k, &c("P1"), &c("by")).expect("joined");
    assert_eq!(got, c("P1"));
    assert_eq!(m.project(&c("P2")).expect("P2").merged_into, Some(c("P1")));
    // The checkout row itself is not moved by a merge.
    assert_eq!(m.checkout(&c("K6")).expect("K6").project, c("P16"));
}

#[test]
fn a_join_with_another_checkout_moves_only_this_one() {
    let (mut m, _) = model("world");
    let k = m.checkout(&c("K1")).expect("K1");
    m.join_checkout(&k, &c("P2"), &c("by")).expect("joined");
    assert_eq!(m.project(&c("P1")).expect("P1").merged_into, None);
    assert_eq!(m.checkout(&c("K1")).expect("K1").project, c("P2"));
    assert_eq!(m.checkout(&c("K2")).expect("K2").project, c("P1"));
    assert_eq!(m.project(&c("P3")).expect("P3").parent, Some(c("P2")));
}

#[test]
fn a_target_merged_into_global_is_global() {
    let (mut m, _) = model("world");
    assert_eq!(
        m.move_record(&c("R1"), &c("P15"), &c("by")).expect("moved"),
        c("global")
    );
    match m.move_record(&c("R1"), &c("P99"), &c("by")) {
        Err(Error::Raised(r)) => assert_eq!(r.class, "KeyError"),
        other => panic!("{other:?}"),
    }
    match m.move_record(&c("R404"), &c("P2"), &c("by")) {
        Err(Error::Raised(r)) => assert_eq!((r.class, r.message.as_str()), ("KeyError", "'R404'")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_split_gives_the_token_to_the_checkout_read_anew() {
    let (mut m, writes) = model("world");
    let k = m.checkout(&c("K3")).expect("K3");
    let new = m.split(&k, &c("n"), &c("by"), &[]).expect("split");
    let w = writes.borrow();
    assert_eq!(w.len(), 1);
    assert_eq!(
        w[0],
        PyValue::List(vec![
            PyValue::str("K3"),
            PyValue::Str(new.clone()),
            PyValue::str("written")
        ])
    );
    // The placeholder with no checkout left is merged into the new project.
    assert_eq!(
        m.project(&c("P13")).expect("P13").merged_into,
        Some(new.clone())
    );
    assert_eq!(m.project(&new).expect("new").tenant, Some(c("P2")));
}

#[test]
fn a_split_of_a_shared_placeholder_keeps_it() {
    let (mut m, _) = model("world");
    let k = m.checkout(&c("K4")).expect("K4");
    m.split(&k, &c("n"), &c("by"), &[]).expect("split");
    assert_eq!(m.project(&c("P14")).expect("P14").merged_into, None);
}

#[test]
fn the_rows_name_their_fields_in_the_reference_order() {
    let (mut m, _) = model("world");
    let k = m.checkout(&c("K1")).expect("K1");
    m.absorb(&k, &c("P2"), &c("by"), Some(&c("said")))
        .expect("absorbed");
    m.unmerge(&c("P2"), &c("by")).expect("unmerged");
    let keys: Vec<(String, Vec<String>)> = events(&m)
        .iter()
        .map(|call| {
            let PyValue::List(v) = call else {
                unreachable!()
            };
            let PyValue::Dict(items) = &v[2] else {
                panic!("a payload")
            };
            (name(&v[1]), items.iter().map(|(k, _)| name(k)).collect())
        })
        .collect();
    let want = |kind: &str, ks: &[&str]| -> (String, Vec<String>) {
        (kind.to_string(), ks.iter().map(|s| s.to_string()).collect())
    };
    assert_eq!(
        keys,
        [
            want("project_merged", &["project", "into", "evidence"]),
            want(
                "project_absorbed",
                &["project", "into", "checkout", "evidence", "said"]
            ),
            want("project_unmerged", &["project", "was_into", "evidence"]),
        ]
    );
    match m.unmerge(&c("P1"), &c("by")) {
        Err(Error::Raised(r)) => assert_eq!(r.class, "ValueError"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn reparented_parts_name_the_previous_parent_merges_followed() {
    let (mut m, _) = model("world");
    let k = m.checkout(&c("K1")).expect("K1");
    let parts = m.parts_in(&k.id).expect("parts");
    m.reparent_parts(&k, &parts, &c("P2"), &c("by"), "project join")
        .expect("reparented");
    let ev = events(&m);
    // P6's parent P7 is merged into P1: `previous` is P1.
    let p6 = ev
        .iter()
        .find(|call| {
            matches!(call, PyValue::List(v) if v[2].get("project") == Some(&PyValue::str("P6")))
        })
        .expect("P6 reparented");
    let PyValue::List(v) = p6 else { unreachable!() };
    assert_eq!(v[2].get("previous"), Some(&PyValue::str("P1")));
    assert_eq!(v[2].get("dir"), Some(&PyValue::None));
    assert_eq!(
        v[2].get("evidence"),
        Some(&PyValue::str(
            "by: bettermemory project join in checkout K1"
        ))
    );
}
