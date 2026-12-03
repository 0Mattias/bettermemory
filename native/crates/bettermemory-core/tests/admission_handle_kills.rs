//! Cases a plausible wrong port of `admission.Admission` fails: memos
//! not shared by clones and `on`, an answer memo shared across surfaces,
//! a record with no row read again, ids asked in another order or twice,
//! a failed read remembered, the first error lost or kept per surface, a
//! request that goes on reading after its error, the projects not read
//! again after a homes read, a global record decided without the projects
//! its scopes name, the canonical project where the recorded one is asked,
//! a home decided without its tenant, chain or unresolved mark, the homes
//! source's error text, and the pool table without `global` or without the
//! scope lists.

mod common;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::admission_handle::{pool_admission, AdmissionHandle, HandleError, Sources};
use bettermemory_core::in_force::RecordView;
use bettermemory_core::search::outer::{self, EffectError};
use bettermemory_core::standing::Admission as StandingAdmission;
use std::collections::BTreeMap;

use bettermemory_core::admission_handle::HomesSource;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::caller::{Home, Membership, ModelError, Relation, Surface, Val};
use bettermemory_core::unicode::cps;
use common::admission_table::{
    alpha, caller, handle, ids, project, projects, row, rows, t, Reads, Table,
};

fn runtime() -> HandleError {
    HandleError::Homes(EffectError("RuntimeError".into()))
}

#[test]
fn a_clone_and_on_share_the_rows_read() {
    let (a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    let b = a.clone();
    let c = a.on(Surface::SessionBrief);
    b.try_prime(&ids(&["R1", "R2"])).unwrap();
    assert!(a.try_admits_id("R1").unwrap());
    assert!(c.try_admits_id("R2").unwrap());
    let d = c.on(Surface::Links);
    assert!(d.home("R1").unwrap().is_some());
    assert_eq!(reads.borrow().asked, vec![ids(&["R1", "R2"])]);
}

#[test]
fn on_keeps_its_own_answers() {
    let (a, _) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    // `plain` is another project: search_unscoped admits it, the brief not.
    assert!(a.admits_project(Some(&cps("P006"))).unwrap());
    let brief = a.on(Surface::SessionBrief);
    assert!(!brief.admits_project(Some(&cps("P006"))).unwrap());
    assert!(a.try_admits_id("R6").unwrap());
    assert!(!brief.try_admits_id("R6").unwrap());
    assert_eq!(a.surface, Surface::SearchUnscoped);
}

#[test]
fn a_record_with_no_row_is_read_once() {
    let (a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    assert!(a.home("R0").unwrap().is_none());
    assert!(a.home("R0").unwrap().is_none());
    assert!(!a.try_admits_id("R0").unwrap());
    a.try_prime(&ids(&["R0"])).unwrap();
    assert_eq!(reads.borrow().asked, vec![ids(&["R0"])]);
}

#[test]
fn prime_asks_each_new_id_once_in_first_order() {
    let (a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    a.try_prime(&ids(&["R3"])).unwrap();
    a.try_prime(&ids(&["R5", "R3", "R1", "R5", "R0", "R1"]))
        .unwrap();
    a.try_prime(&ids(&["R1", "R3"])).unwrap();
    a.try_prime(&[]).unwrap();
    assert_eq!(
        reads.borrow().asked,
        vec![ids(&["R3"]), ids(&["R5", "R1", "R0"])]
    );
}

#[test]
fn a_failed_read_is_not_remembered() {
    let (a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    reads.borrow_mut().fail_at = vec![1];
    assert_eq!(
        a.try_prime(&ids(&["R1"])),
        Err(HandleError::Homes(EffectError("RuntimeError".into())))
    );
    assert!(a.try_admits_id("R1").unwrap());
    assert_eq!(reads.borrow().asked.len(), 2);
}

#[test]
fn the_infallible_views_end_the_request_at_the_first_error() {
    let (mut a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    reads.borrow_mut().fail_at = vec![1];
    RecordView::prime(&mut a, &ids(&["R1", "R2"]));
    assert_eq!(a.error(), Some(runtime()));
    // The reference raised at the read: nothing is read after it, and no
    // later answer admits, though the store would answer now.
    assert!(!RecordView::admits_id(&mut a, "R1"));
    assert!(!DriftScope::drift_counts(&mut a, "R2"));
    RecordView::prime(&mut a, &ids(&["R3"]));
    assert_eq!(reads.borrow().asked, vec![ids(&["R1", "R2"])]);
    assert_eq!(a.error(), Some(runtime()));
    // The fallible methods still read and answer.
    assert!(a.try_admits_id("R1").unwrap());
    assert_eq!(a.error(), Some(runtime()));
}

#[test]
fn checked_raises_where_the_reference_raises() {
    let (mut a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    assert_eq!(a.checked(|v| RecordView::admits_id(v, "R1")), Ok(true));
    reads.borrow_mut().fail_at = vec![2];
    // R1 is admitted when its read succeeds; R2's read raises, so the
    // whole computation does.
    let got = a.checked(|v| {
        let first = RecordView::admits_id(v, "R1");
        let second = RecordView::admits_id(v, "R2");
        (first, second)
    });
    assert_eq!(got, Err(runtime()));
    // A request that failed stays failed.
    assert_eq!(a.checked(|_| ()), Err(runtime()));
}

#[test]
fn an_error_on_another_surface_is_the_requests() {
    let (a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    reads.borrow_mut().fail_at = (1..100).collect();
    let mut links = a.on(Surface::Links);
    RecordView::prime(&mut links, &ids(&["R1"]));
    assert!(!RecordView::admits_id(&mut links, "R1"));
    assert_eq!(a.error(), Some(runtime()));
    assert_eq!(a.clone().checked(|_| ()), Err(runtime()));
    let mut brief = links.on(Surface::SessionBrief);
    assert!(!DriftScope::drift_counts(&mut brief, "R1"));
    assert_eq!(reads.borrow().asked.len(), 1);
    // A new request starts clean.
    let (b, _) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    assert_eq!(b.error(), None);
}

#[test]
fn the_first_error_is_kept() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let broken = Membership::read(&conn);
    let reads = std::rc::Rc::new(std::cell::RefCell::new(Reads::default()));
    reads.borrow_mut().fail_at = vec![1];
    let table = Table {
        rows: rows()
            .into_iter()
            .map(|r| (r.record_id.clone(), r))
            .collect(),
        reads: std::rc::Rc::clone(&reads),
    };
    let mut a = AdmissionHandle::new(
        Surface::SearchUnscoped,
        Some(alpha()),
        Some(Sources::new(
            Box::new(move || broken.clone()),
            Box::new(table),
        )),
    );
    RecordView::prime(&mut a, &ids(&["R1"]));
    // The projects' read would raise too; the homes error stays.
    assert!(!RecordView::admits_id(&mut a, "P001"));
    assert_eq!(
        a.try_admits_id("R2"),
        Err(HandleError::Model(ModelError::Raised("OperationalError")))
    );
    assert!(!DriftScope::drift_counts(&mut a, "R2"));
    assert_eq!(a.error(), Some(runtime()));
}

#[test]
fn the_projects_are_read_again_after_a_homes_read() {
    let (a, reads) = handle(Surface::SessionBrief, Some(alpha()), rows());
    assert_eq!(reads.borrow().projects_read, 0);
    assert!(a.admits_project(Some(&cps("P001"))).unwrap());
    assert!(!a.admits_project(Some(&cps("P003"))).unwrap());
    assert_eq!(reads.borrow().projects_read, 1);
    // Another process merges plain (P006) and eight (P008) into alpha.
    let mut merged = vec![
        project("P001", "alpha", None, None),
        project("P002", "beta", Some("P001"), None),
        project("P003", "gamma", None, Some("P001")),
        project("P006", "plain", Some("P001"), None),
        project("P008", "eight", Some("P001"), None),
    ];
    reads.borrow_mut().projects = Some(Membership::from_projects(merged.clone()));
    // Until the next homes read, the projects read stands.
    assert!(!a.admits_project(Some(&cps("P006"))).unwrap());
    assert_eq!(reads.borrow().projects_read, 1);
    a.try_prime(&ids(&["R1"])).unwrap();
    assert!(a.admits_project(Some(&cps("P008"))).unwrap());
    assert!(a.admits_global().is_ok());
    assert_eq!(reads.borrow().projects_read, 2);
    // A homes read that raised drops the projects too.
    merged.pop();
    reads.borrow_mut().projects = Some(Membership::from_projects(merged));
    reads.borrow_mut().fail_at = vec![2];
    assert!(a.try_prime(&ids(&["R2"])).is_err());
    assert_eq!(a.admitted_projects().unwrap(), Some(vec![cps("P001")]));
    assert_eq!(reads.borrow().projects_read, 3);
    // A memo of a project home is the reference's too: kept.
    assert!(!a.admits_project(Some(&cps("P006"))).unwrap());
}

#[test]
fn a_projects_read_that_raised_is_read_again() {
    let reads = std::rc::Rc::new(std::cell::RefCell::new(Reads::default()));
    let count = std::rc::Rc::clone(&reads);
    let table = Table {
        rows: rows()
            .into_iter()
            .map(|r| (r.record_id.clone(), r))
            .collect(),
        reads: std::rc::Rc::clone(&reads),
    };
    let a = AdmissionHandle::new(
        Surface::SearchUnscoped,
        Some(alpha()),
        Some(Sources::new(
            Box::new(move || {
                let mut r = count.borrow_mut();
                r.projects_read += 1;
                if r.projects_read == 1 {
                    let conn = rusqlite::Connection::open_in_memory().unwrap();
                    Membership::read(&conn)
                } else {
                    projects()
                }
            }),
            Box::new(table),
        )),
    );
    assert!(a.admits_project(Some(&cps("P001"))).is_err());
    assert!(a.admits_project(Some(&cps("P001"))).unwrap());
    assert!(a.admits_project(Some(&cps("P002"))).unwrap());
    assert_eq!(reads.borrow().projects_read, 2);
}

#[test]
fn a_projects_read_that_raised_is_kept() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let broken = Membership::read(&conn);
    let reads = std::rc::Rc::new(std::cell::RefCell::new(Reads::default()));
    let table = Table {
        rows: rows()
            .into_iter()
            .map(|r| (r.record_id.clone(), r))
            .collect(),
        reads,
    };
    let mut a = AdmissionHandle::new(
        Surface::SearchUnscoped,
        Some(alpha()),
        Some(Sources::new(
            Box::new(move || broken.clone()),
            Box::new(table),
        )),
    );
    let raised = ModelError::Raised("OperationalError");
    assert_eq!(a.admits_project(Some(&cps("P001"))), Err(raised.clone()));
    assert_eq!(
        a.try_admits_id("R1"),
        Err(HandleError::Model(raised.clone()))
    );
    assert!(!RecordView::admits_id(&mut a, "R1"));
    assert!(!RecordView::admits_id(&mut a, "R2"));
    assert_eq!(a.error(), Some(HandleError::Model(raised.clone())));
    assert_eq!(
        outer::Admission::admits_row(&mut a, &[], Some(&cps("P001"))),
        Err(EffectError("OperationalError".into()))
    );
    // The global home needs no project read.
    assert!(a.project_home(&cps("global")).is_ok());
}

#[test]
fn a_global_record_is_decided_with_the_projects_it_names() {
    let (a, _) = handle(Surface::SessionBrief, Some(alpha()), rows());
    assert!(!a.admits_global().unwrap());
    assert!(a.try_admits_id("R4").unwrap());
    assert!(!a.try_admits_id("R5").unwrap());
    assert!(a
        .admits_row(&[cps("projects:ALPHA")], Some(&cps("global")))
        .unwrap());
    assert!(!a
        .admits_row(&[cps("projects:")], Some(&cps("global")))
        .unwrap());
    // Off `global`, the scopes are not read.
    assert!(a
        .admits_row(&[cps("projects:plain")], Some(&cps("P001")))
        .unwrap());
    assert_eq!(
        a.relation(a.home("R4").unwrap().as_ref().map(|h| &h.home)),
        Relation::GlobalNamed
    );
}

#[test]
fn drift_counts_only_a_projects_record() {
    let (mut a, _) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    assert!(a.try_admits_id("R5").unwrap());
    assert!(!a.try_drift_counts("R5").unwrap());
    assert!(!a.try_drift_counts("R4").unwrap());
    assert!(a.try_drift_counts("R2").unwrap());
    assert!(!a.try_drift_counts("R0").unwrap());
    let counted = a
        .counted(&ids(&["R1", "R2", "R4", "R5", "R6", "R0"]))
        .unwrap();
    let mut got: Vec<_> = counted.ids.into_iter().collect();
    got.sort();
    assert_eq!(got, ids(&["R1", "R2", "R6"]));
    assert!(DriftScope::drift_counts(&mut a, "R6"));
}

#[test]
fn same_project_reads_the_chain_and_nothing() {
    let (a, _) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    assert!(a.same_project("R2").unwrap());
    assert!(a.same_project("R3").unwrap());
    assert!(!a.same_project("R6").unwrap());
    let gamma = caller(Some("P003"), &["P003", "P001"], "silent");
    let (g, _) = handle(Surface::SearchUnscoped, Some(gamma), rows());
    assert!(g.same_project("R1").unwrap());
    let (n, reads) = handle(
        Surface::SearchUnscoped,
        Some(caller(None, &[], "indeterminate")),
        rows(),
    );
    assert!(!n.same_project("R1").unwrap());
    assert!(reads.borrow().asked.is_empty());
    assert_eq!(n.nothing(), Some(cps("indeterminate")));
}

#[test]
fn nothing_and_in_project_read_caller_and_model() {
    let (raised, _) = handle(Surface::Links, None, rows());
    assert_eq!(raised.nothing(), Some(cps("no_resolution")));
    assert!(!raised.try_admits_id("R1").unwrap());
    assert_eq!(raised.admitted_projects().unwrap(), None);
    let no_model = AdmissionHandle::new(Surface::Links, Some(alpha()), None);
    assert_eq!(no_model.nothing(), Some(cps("no_resolution")));
    assert!(!no_model.in_project());
    assert!(no_model.home("R1").unwrap().is_none());
    let (global, _) = handle(
        Surface::Links,
        Some(caller(Some("global"), &[], "global")),
        rows(),
    );
    assert_eq!(global.nothing(), None);
    assert!(!global.in_project());
    let (a, _) = handle(Surface::Links, Some(alpha()), rows());
    assert!(a.in_project());
    let (d, _) = handle(
        Surface::Links,
        Some(caller(Some("P001"), &["P001"], "deferred")),
        rows(),
    );
    assert_eq!(d.nothing(), Some(cps("deferred")));
}

#[test]
fn the_search_reads_the_recorded_project() {
    let (mut a, _) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    outer::Admission::prime(&mut a, &ids(&["R2", "R0"])).unwrap();
    assert_eq!(
        outer::Admission::home(&mut a, "R2").unwrap(),
        Some(cps("P002"))
    );
    assert_eq!(outer::Admission::home(&mut a, "R0").unwrap(), None);
    assert!(StandingAdmission::admits_row(&mut a, &[], Some(&cps("P002"))).unwrap());
    assert!(!StandingAdmission::admits_row(&mut a, &[], None).unwrap());
}

#[test]
fn admitted_ids_keep_the_order_asked() {
    let (a, reads) = handle(Surface::SessionBrief, Some(alpha()), rows());
    let got = a
        .admitted_ids(&ids(&["R6", "R4", "R2", "R0", "R1", "R4"]))
        .unwrap();
    assert_eq!(got, ids(&["R4", "R2", "R1", "R4"]));
    assert_eq!(reads.borrow().asked.len(), 1);
    // The brief does not admit a sub-project's records.
    assert_eq!(a.admitted_projects().unwrap(), Some(vec![cps("P001")]));
    assert!(!a.try_admits_id("R3").unwrap());
}

#[test]
fn the_pool_table_names_global_and_each_list() {
    let (a, _) = handle(Surface::PoolPrefilter, Some(alpha()), rows());
    let lists = vec![vec![], vec!["projects:alpha".to_owned()]];
    let table = pool_admission(&a, &[], &lists).unwrap();
    assert_eq!(table.projects.len(), 1);
    assert_eq!(table.projects["global"], a.admits_global().unwrap());
    assert_eq!(table.global_rows.len(), 2);
    assert!(table.global_rows[&lists[1]]);
    let more = pool_admission(&a, &["P002".to_owned(), "P006".to_owned()], &[]).unwrap();
    assert!(more.projects["P002"]);
    assert_eq!(
        more.projects["P006"],
        a.admits_project(Some(&cps("P006"))).unwrap()
    );
    let brief = a.on(Surface::SessionBrief);
    let own = pool_admission(&brief, &["P006".to_owned()], &[]).unwrap();
    assert!(!own.projects["P006"]);
    assert!(!own.projects["global"]);
}

#[test]
fn the_pool_table_decides_each_list_by_its_names() {
    // On the brief a global record is admitted only where its scopes name
    // the caller's project: `admits_project(global)` is False for both.
    let (a, _) = handle(Surface::SessionBrief, Some(alpha()), rows());
    let lists = vec![
        vec![],
        vec!["projects:alpha".to_owned()],
        vec!["projects:plain".to_owned()],
    ];
    let table = pool_admission(&a, &[], &lists).unwrap();
    let got: Vec<bool> = lists.iter().map(|l| table.global_rows[l]).collect();
    assert_eq!(got, vec![false, true, false]);
    assert!(!table.projects["global"]);
}

#[test]
fn a_home_is_decided_with_its_tenant_chain_and_mark() {
    let (a, _) = handle(Surface::SessionBrief, Some(alpha()), rows());
    let home = |tenant: Val, chain: &[&str], unresolved: bool, project: &str| Home {
        project: t(project),
        chain: chain.iter().map(|c| cps(c)).collect(),
        tenant,
        unresolved,
        named: Vec::new(),
    };
    let plain = home(Val::Null, &["P001"], false, "P001");
    assert!(a.admits(Some(&plain)));
    assert!(!a.admits(Some(&home(t("T2"), &["P001"], false, "P001"))));
    assert!(a.admits(Some(&plain)));
    // gamma below alpha: a sub-project, which links admit; the same
    // project without the chain is another project, which they do not.
    let (g, _) = handle(Surface::Links, Some(alpha()), rows());
    let sub = home(Val::Null, &["P003", "P001"], false, "P003");
    assert_eq!(g.relation(Some(&sub)), Relation::SubProject);
    assert!(g.admits(Some(&sub)));
    assert!(!g.admits(Some(&home(Val::Null, &["P003"], false, "P003"))));
    assert!(!g.admits(Some(&home(Val::Null, &["P003", "P001"], true, "P003"))));
    assert!(g.admits(Some(&sub)));
    let (b, _) = handle(Surface::SessionBrief, Some(alpha()), rows());
    assert!(!b.admits(Some(&sub)));
    assert!(b.admits(Some(&home(Val::Null, &["P001"], true, "P001"))));
    let tenant = caller(Some("P001"), &["P001"], "silent");
    let (c, _) = handle(
        Surface::SessionBrief,
        Some(bettermemory_core::store::caller::Resolution {
            tenant: Some(cps("T1")),
            ..tenant
        }),
        rows(),
    );
    assert!(!c.admits(Some(&home(Val::Null, &["P001"], false, "P001"))));
    assert!(c.admits(Some(&home(t("T1"), &["P001"], false, "P001"))));
    assert!(!c.admits(Some(&home(t("T2"), &["P001"], false, "P001"))));
}

#[test]
fn the_models_errors_reach_the_homes_source_as_class_or_text() {
    let homes = |rows: Vec<PyValue>, fail: Option<(String, usize)>| {
        let mut tables = BTreeMap::new();
        tables.insert("homes".to_owned(), rows);
        tables.insert("projects".to_owned(), Vec::new());
        common::membership_core::model(&common::admission_handle::init(), tables, fail, false)
    };
    let id = |i: &str| PyValue::Dict(vec![(PyValue::str("record_id"), PyValue::str(i))]);
    // A row without its project: the model raises KeyError.
    let mut m = homes(vec![id("R1")], None);
    assert_eq!(
        HomesSource::homes(&mut m, &[cps("R1")]).err(),
        Some(EffectError("KeyError".into()))
    );
    // The store's own failure: its debug text.
    let mut m = homes(vec![id("R1")], Some(("rows".to_owned(), 1)));
    assert_eq!(
        HomesSource::homes(&mut m, &[cps("R1")]).err(),
        Some(EffectError(format!("{:?}", cps("injected"))))
    );
}

#[test]
fn a_named_home_from_the_row_is_not_recomputed_from_the_scopes() {
    // The row names alpha; the projects model would read the scopes
    // afresh only in `admits_row`, never in `admits_id`.
    let named = vec![
        row("R7", "global", &["P001"]),
        row("R8", "global", &["P006"]),
    ];
    let (a, _) = handle(Surface::SessionBrief, Some(alpha()), named);
    assert!(a.try_admits_id("R7").unwrap());
    assert!(!a.try_admits_id("R8").unwrap());
}
