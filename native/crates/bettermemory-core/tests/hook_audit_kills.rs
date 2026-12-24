//! Mutations the Stop audit's golden file would not see: `find_chain`
//! over rows built here (a write or an update decides, a standing
//! refusal leaves the chain open, a parent is the root and its rows
//! count, the walk ends at `_CHAIN_SCAN_ROWS` rows and a little before
//! the root was minted, a read's raise comes back), and the live body
//! declining a lone surrogate in the Stop's session id.

use std::ops::ControlFlow;

use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::review_chain::{find_chain, Chain, ChainError, CHAIN_SCAN_ROWS};
use bettermemory_core::unicode::cps;

const ROOT: &str = "01HZ00000000000000000000AB";
const CHILD: &str = "01HZ00000000000000000000CD";

fn row(text: &str) -> PyValue {
    loads(&cps(text)).unwrap()
}

fn issued(id: &str, extra: &str) -> PyValue {
    row(&format!(
        r#"{{"kind": "review_issued", "review_id": "{id}"{extra}}}"#
    ))
}

/// `find_chain` over `rows`, newest first.
fn chain(rows: &[PyValue], id: &str) -> Chain {
    walk(rows, id).unwrap()
}

fn walk(rows: &[PyValue], id: &str) -> Result<Chain, ChainError<String>> {
    let mut read = |visit: &mut dyn FnMut(PyValue) -> ControlFlow<()>| {
        for r in rows {
            if visit(r.clone()).is_break() {
                break;
            }
        }
        None
    };
    find_chain(&mut read, &cps(id))
}

fn s(text: &str) -> PyStr {
    cps(text)
}

#[test]
fn an_issued_review_alone_is_open_and_holds_what_it_showed() {
    let rows = [issued(
        ROOT,
        r#", "related": ["m1", "m2"], "roster": ["m1"], "door": "d", "record": "r", "subject": "x""#,
    )];
    let got = chain(&rows, ROOT);
    assert!(got.found && got.open() && !got.decided && !got.standing_refused);
    assert_eq!(got.root, s(ROOT));
    assert_eq!(got.shown, [s("m1"), s("m2")].into());
    assert_eq!(got.roster, [s("m1")].into());
    assert_eq!(got.door, Some(s("d")));
    assert_eq!(got.record, Some(s("r")));
    assert_eq!(got.subject, Some(s("x")));
}

#[test]
fn a_write_or_an_update_with_the_id_decides_it() {
    for kind in ["write", "update"] {
        let answer = row(&format!(r#"{{"kind": "{kind}", "review_id": "{ROOT}"}}"#));
        let got = chain(&[answer, issued(ROOT, "")], ROOT);
        assert!(got.found && got.decided && !got.open(), "{kind}");
    }
}

#[test]
fn a_write_of_another_review_leaves_it_open() {
    let answer = row(&format!(r#"{{"kind": "write", "review_id": "{CHILD}"}}"#));
    let got = chain(&[answer, issued(ROOT, "")], ROOT);
    assert!(got.open());
}

#[test]
fn a_standing_refusal_leaves_it_open_and_says_so() {
    let refusal = row(&format!(
        r#"{{"kind": "write", "status": "refused_standing", "review_id": "{ROOT}"}}"#
    ));
    let got = chain(&[refusal.clone(), issued(ROOT, "")], ROOT);
    assert!(got.open() && got.standing_refused);
    let answer = row(&format!(r#"{{"kind": "write", "review_id": "{ROOT}"}}"#));
    let got = chain(&[answer, refusal, issued(ROOT, "")], ROOT);
    assert!(got.decided && !got.standing_refused);
}

#[test]
fn a_child_names_its_parent_the_root_and_a_write_of_the_root_decides_it() {
    let rows = [
        issued(
            CHILD,
            &format!(r#", "parent_review_id": "{ROOT}", "related": ["m3"]"#),
        ),
        issued(ROOT, r#", "related": ["m1"], "subject": "first""#),
    ];
    let got = chain(&rows, CHILD);
    assert_eq!(got.root, s(ROOT));
    assert_eq!(got.shown, [s("m1"), s("m3")].into());
    assert_eq!(got.subject, Some(s("first")));
    assert!(got.open());
    let answer = row(&format!(r#"{{"kind": "write", "review_id": "{ROOT}"}}"#));
    let mut decided = vec![answer];
    decided.extend(rows);
    assert!(chain(&decided, CHILD).decided);
}

#[test]
fn a_parent_that_is_no_ulid_is_not_the_root() {
    let rows = [issued(CHILD, r#", "parent_review_id": "nope""#)];
    assert_eq!(chain(&rows, CHILD).root, s(CHILD));
}

#[test]
fn the_walk_ends_at_its_row_bound() {
    let filler = row(r#"{"kind": "search"}"#);
    let mut rows = vec![filler.clone(); CHAIN_SCAN_ROWS - 1];
    rows.push(issued(ROOT, ""));
    assert!(chain(&rows, ROOT).found);
    let mut rows = vec![filler; CHAIN_SCAN_ROWS];
    rows.push(issued(ROOT, ""));
    assert!(!chain(&rows, ROOT).found);
}

#[test]
fn the_walk_ends_a_little_before_the_root_was_minted() {
    let old = row(r#"{"kind": "search", "ts": "2000-01-01T00:00:00+00:00"}"#);
    let recent = row(r#"{"kind": "search", "ts": "2099-01-01T00:00:00+00:00"}"#);
    assert!(chain(&[recent, issued(ROOT, "")], ROOT).found);
    assert!(!chain(&[old, issued(ROOT, "")], ROOT).found);
}

#[test]
fn a_read_that_raises_comes_back() {
    let mut read = |visit: &mut dyn FnMut(PyValue) -> ControlFlow<()>| {
        let _ = visit(issued(ROOT, ""));
        Some("disk".to_string())
    };
    let got = find_chain(&mut read, &cps(ROOT));
    assert_eq!(got, Err(ChainError::Read("disk".to_string())));
}

#[cfg(unix)]
mod common;
#[cfg(unix)]
mod hook_audit_support;
#[cfg(unix)]
mod hook_recall_support;

#[cfg(unix)]
#[test]
fn a_lone_surrogate_in_the_session_id_is_declined_and_writes_nothing() {
    use bettermemory_core::recall_state::RecallState;
    use hook_audit_support::{args_of, last_seq, later, run_call, transcript, Names};
    use hook_recall_support::{open, World};
    use serde_json::json;

    let world = World::new("audit-kill-surrogate");
    let root = world.text();
    let opened = open(&world, &json!({}));
    let mut names = Names::new(&root);
    let wall = bettermemory_core::live::host::now();
    let rows = [
        json!({"ago": 300, "user": "which character do Makefiles indent recipe lines with"}),
        json!({"ago": 290, "assistant": "Use tabs."}),
    ];
    transcript(&world.0.join("t.jsonl"), &rows, &wall);
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let call = json!({"cwd": "alpha", "session_id": "s1", "transcript": "t"});
    let mut args = args_of(&call, &root);
    let mut session: PyStr = cps("s1");
    session.push(0xD800);
    args.session_id = session;
    let state = RecallState::default();
    let before = last_seq(&opened.tools);
    let called = run_call(&opened, &state, &mut names, &args, &later);
    let raised = called.got.expect_err("a lone surrogate is declined");
    assert_eq!(raised.class, "NotImplementedError");
    assert_eq!(last_seq(&opened.tools), before);
    let fine = run_call(&opened, &state, &mut names, &args_of(&call, &root), &later);
    assert!(fine.got.is_ok());
    assert_eq!(fine.rows.len(), 1);
    drop(opened);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
