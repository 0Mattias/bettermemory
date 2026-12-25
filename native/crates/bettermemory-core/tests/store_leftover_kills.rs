//! What a build that did not ask left of a forgotten memory in the log and in
//! the tables, and what a writer that read it before the forget would leave:
//! a check, an import or a rename told after it; a leftover no second forget
//! takes, or one taken again and again; and a leftover another device is sent.
#![cfg(unix)]

mod common;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::record_event::{import_event, EventTransaction};
use bettermemory_core::store::tables::Verification;
use bettermemory_core::store::writers::Relink;
use bettermemory_core::unicode::cps;
use common::owner::{owner, sync, sync_over, two};
use common::paired::{m, paired, provider, unpaired, Paired};
use common::written::{instant, payload};
use serde_json::{json, Value};

const WORD: &str = "quaggazephyr";
const AT: &str = "2001-02-03T04:00:00+00:00";

fn kinds(d: &Paired) -> Vec<String> {
    d.texts("SELECT kind FROM log ORDER BY seq")
}

fn forgets(d: &mut Paired, missing_ok: bool) -> Result<Vec<String>, String> {
    let ids = [m(1)];
    let (at, none) = (&mut provider(), Relink::default());
    let done = match missing_ok {
        true => d.store.forget_missing_ok(at, &ids, none, None),
        false => d.store.forget(at, &ids, none, None),
    };
    let (done, _) = done.map_err(|e| e.class())?;
    assert!(done.residue.cleared());
    Ok(done.ids)
}

/// What a build whose writers did not ask wrote of memory 1 after it was
/// forgotten here.
fn leaks(d: &mut Paired) {
    let pair = json!({"conflict": {"id": "cf-1", "a_id": m(1), "b_id": m(2),
        "summary_a": format!("the {WORD} limit is 5"), "summary_b": "the ladder",
        "similarity": 1.0, "method": "jaccard", "detector": "numeric", "created": AT,
        "status": "pending", "verdict_ts": null, "note": null, "verdict_hash_a": null,
        "verdict_hash_b": null}});
    let check = json!({"memory_id": m(1), "machine_id": null, "verified_at": AT,
        "verified_head": null, "verified_paths": [format!("/srv/{WORD}")],
        "verified_commits": [], "verified_versions": [], "verified_absent_paths": []});
    let import = json!({"source": format!("/notes/{WORD}.md"), "content_hash": "aa",
        "imported_at": "t", "memory_id": m(1)});
    for (kind, row) in [
        ("conflict_put", pair),
        ("verification_put", check),
        ("import_put", import),
    ] {
        d.store
            .mutate(kind, &payload(&row.to_string()), None, &mut provider())
            .expect("put");
    }
    let told = [
        json!({"kind": "use", "ids": [m(1), m(2)], "claim_excerpts": [WORD]}),
        json!({"kind": "verify", "id": m(1), "verified_paths": [WORD]}),
    ];
    for event in told {
        // The one writer of events that asks nothing: its caller does.
        let PyValue::Dict(ref event) = payload(&event.to_string()) else {
            panic!("an event is a dict")
        };
        let mut at = provider();
        let to = EventTransaction::Store(&mut d.store, &mut at);
        import_event(to, event, &cps("v8"), &mut |_: &[u32]| Vec::new()).expect("told");
    }
}

/// `d` with memory 1 forgotten, and quoted again since.
fn leaked(mut d: Paired) -> Paired {
    d.write(1, &format!("the {WORD} limit is 5"));
    d.write(2, "the ladder");
    assert_eq!(forgets(&mut d, false), Ok(vec![m(1)]));
    assert_eq!(d.holds(WORD), 0);
    leaks(&mut d);
    assert!(d.holds(WORD) >= 5);
    d
}

/// The paths of a check, and the path and the hash of an import, say what
/// the memory held.
#[test]
fn a_check_and_an_import_of_a_memory_forgotten_since_write_nothing() {
    let mut d = unpaired("leftover-tables");
    d.write(1, "the shed");
    d.write(2, "the ladder");
    assert_eq!(forgets(&mut d, false), Ok(vec![m(1)]));
    let before = kinds(&d).len();
    let text = |word: &str| PyValue::str(word);
    for (id, path) in [(m(1), format!("/srv/{WORD}")), (m(2), "/srv/held".into())] {
        let check = Verification {
            memory_id: text(&id),
            machine_id: PyValue::None,
            verified_at: instant(AT),
            verified_head: PyValue::None,
            verified_paths: vec![text(&path)],
            verified_commits: Vec::new(),
            verified_versions: Vec::new(),
            verified_absent_paths: Vec::new(),
            verified_path_targets: None,
            verified_absent_path_targets: None,
        };
        let at = &mut provider();
        d.store.put_verification(&check, None, at).expect("checked");
        d.store
            .put_import(&text(&path), &text("aa"), &text("t"), &text(&id), None, at)
            .expect("imported");
    }
    assert_eq!(kinds(&d)[before..], ["verification_put", "import_put"]);
    assert_eq!(d.holds(WORD), 0);
    d.sound();
}

/// A forget takes both names from the event of a rename where only the
/// forgotten memory had them, so an event written after it has none.
#[test]
fn a_rename_told_after_the_forget_names_no_scope_of_it() {
    let mut d = unpaired("leftover-rename");
    d.write(1, "the shed");
    d.write(2, "the ladder");
    assert_eq!(forgets(&mut d, false), Ok(vec![m(1)]));
    let told = |d: &mut Paired, new: &str, count: i64| -> Value {
        d.event(
            "rename_scope",
            &json!({"old": WORD, "new": new, "active_count": count, "tombstoned_count": 0}),
        );
        let last = "SELECT payload FROM log ORDER BY seq DESC LIMIT 1";
        serde_json::from_str(&d.texts(last)[0]).expect("json")
    };
    // One whose scopes can't be read holds none, and stops nothing.
    d.write(3, "the hammer");
    let conn = rusqlite::Connection::open(&d.file).expect("open");
    conn.execute("UPDATE memories SET scopes_json = '[' WHERE id = ?", [m(3)])
        .expect("changed");
    drop(conn);
    let gone = told(&mut d, "nobody-has-it", 1);
    assert_eq!(gone, json!({"active_count": 1, "tombstoned_count": 0}));
    assert_eq!(d.holds(WORD), 0);
    // `write` files its memories under `global`.
    assert_eq!(told(&mut d, "global", 1)["old"], json!(WORD));
    // One that renamed nothing says what was asked.
    assert_eq!(told(&mut d, "nobody-has-it", 0)["old"], json!(WORD));
}

/// Forgotten once more, in a paired store and in one that is not, and only
/// where something is left to take.
#[test]
fn a_memory_a_row_still_quotes_is_forgotten_again() {
    for missing_ok in [false, true] {
        for d in [unpaired("leftover-alone"), paired("leftover-paired")] {
            let mut d = leaked(d);
            assert_eq!(forgets(&mut d, missing_ok), Ok(vec![m(1)]));
            assert_eq!(d.holds(WORD), 0);
            for table in ["conflicts", "verifications", "imports"] {
                let left = d.texts(&format!("SELECT 'one' FROM {table}"));
                assert!(left.is_empty(), "{table}");
            }
            assert_eq!(d.texts("SELECT body FROM memories"), ["the ladder"]);
            d.sound();
            // What an event may say of it is no reason to.
            d.event("remove", &json!({"id": m(1), "forgotten": true}));
            let used = json!({"ids": [m(1), m(2)], "claim_excerpts": [WORD]});
            d.event("use", &used);
            let before = kinds(&d);
            assert_eq!(forgets(&mut d, true), Ok(Vec::new()));
            assert_eq!(forgets(&mut d, false), Err("NotFoundError".to_owned()));
            assert_eq!(kinds(&d), before);
        }
    }
}

/// A record of a later build keeps a link that this one can't take out. That
/// is left once, and no reason to forget again each time.
#[test]
fn a_link_that_stays_is_no_reason_to_forget_again() {
    for mut d in [unpaired("leftover-newer"), paired("leftover-newer-p")] {
        d.write(1, "the shed");
        d.write(2, "the ladder");
        let puts = format!(
            "SELECT payload FROM log WHERE kind = 'memory_put' AND instr(payload, '{}') > 0",
            m(2)
        );
        let mut newer: Value = serde_json::from_str(&d.texts(&puts)[0]).expect("json");
        newer["memory"]["links"] = json!([{"type": "extends", "target_id": m(1), "note": WORD}]);
        newer["memory"]["of_a_later_build"] = json!("x");
        d.store
            .mutate(
                "memory_put",
                &payload(&newer.to_string()),
                None,
                &mut provider(),
            )
            .expect("put");
        assert_eq!(forgets(&mut d, false), Ok(vec![m(1)]));
        let before = kinds(&d);
        assert_eq!(forgets(&mut d, true), Ok(Vec::new()));
        assert_eq!(forgets(&mut d, false), Err("NotFoundError".to_owned()));
        assert_eq!(kinds(&d), before);
        // One of this build that gets such a link later loses it.
        d.write(3, "the hammer");
        let mut late: Value =
            serde_json::from_str(&d.texts(&puts.replace(&m(2), &m(3)))[0]).expect("json");
        late["memory"]["links"] = json!([{"type": "extends", "target_id": m(1), "note": "late"}]);
        d.store
            .mutate(
                "memory_put",
                &payload(&late.to_string()),
                None,
                &mut provider(),
            )
            .expect("put");
        assert_eq!(forgets(&mut d, false), Ok(vec![m(1)]));
        let links = format!("SELECT links_json FROM memories WHERE id = '{}'", m(3));
        assert_eq!(d.texts(&links), ["[]"]);
        assert_eq!(forgets(&mut d, true), Ok(Vec::new()));
    }
}

/// The copy of a conflict is forgotten, the memory goes on, and a row quotes
/// the copy. Forgotten again, that row goes and nothing else.
#[test]
fn a_repeated_forget_leaves_what_others_said_since() {
    let mut d = owner("leftover-history", 2);
    d[0].write(1, "base");
    sync(&mut d, 0, 1);
    d[0].write(1, "port one");
    d[1].write(1, "port two");
    sync(&mut d, 0, 1);
    let one = &mut d[0];
    let copy = one.texts(&format!("SELECT id FROM memories WHERE id != '{}'", m(1)));
    let forgets = |one: &mut Paired| {
        let done = one
            .store
            .forget(&mut provider(), &copy, Relink::default(), None);
        done.map(|(done, _)| done.ids).map_err(|e| e.class())
    };
    assert_eq!(forgets(one), Ok(copy.clone()));
    one.write(1, "said since");
    one.write(1, "as it stands");
    let check = json!({"memory_id": m(1), "machine_id": null, "verified_at": AT,
        "verified_head": null, "verified_paths": ["/srv/shed"], "verified_commits": [],
        "verified_versions": [], "verified_absent_paths": []});
    let late = json!({"source": format!("/notes/{WORD}.md"), "content_hash": "aa",
        "imported_at": "t", "memory_id": copy[0]});
    for (kind, row) in [("verification_put", check), ("import_put", late)] {
        one.store
            .mutate(kind, &payload(&row.to_string()), None, &mut provider())
            .expect("put");
    }
    let salts = "SELECT id || salt FROM versions WHERE salt IS NOT NULL ORDER BY id";
    let before = one.texts(salts);
    assert_eq!(forgets(one), Ok(copy.clone()));
    assert_eq!(one.holds(WORD), 0);
    assert!(one.holds("said since") > 0);
    assert_eq!(one.texts("SELECT memory_id FROM verifications"), [m(1)]);
    assert_eq!(one.texts(salts), before);
    one.sound();
    sync(&mut d, 0, 1);
    assert_eq!(d[0].all(), d[1].all());
}

/// A conflict scan read memory 1 at the text that a sync made a copy of its own,
/// and the copy was forgotten before the scan wrote what it found.
#[test]
fn a_conflict_found_in_a_text_forgotten_as_a_copy_says_what_stands() {
    let text = format!("{WORD} in the cellar");
    let is_copy = |one: &Paired| {
        let ids = one.texts(&format!("SELECT id FROM memories WHERE body = '{text}'"));
        ids[0].clone()
    };
    let mut both = (0..40).map(|n| {
        let mut d = owner(&format!("leftover-scan-{n}"), 2);
        d[0].write(1, "the kettle is in the hall");
        d[0].write(2, "the ladder");
        sync(&mut d, 0, 1);
        d[0].write(1, "the kettle is in the attic");
        d[1].write(1, &text);
        sync(&mut d, 0, 1);
        d
    });
    let mut d = both.find(|d| is_copy(&d[1]) != m(1)).expect("a copy");
    let one = &mut d[1];
    let copy = [is_copy(one)];
    let forget = |one: &mut Paired| {
        one.store
            .forget(&mut provider(), &copy, Relink::default(), None)
    };
    forget(one).expect("forgotten");
    let words = json!({"id": "cf-1", "a_id": m(1), "b_id": m(2), "summary_a": text,
        "summary_b": "as it was read", "similarity": 0.5, "method": "lexical",
        "detector": "d", "created": "2001-01-01", "status": "pending"});
    let found = payload(&words.to_string());
    one.store
        .put_conflict(&found, None, &mut provider())
        .expect("put");
    assert_eq!(one.holds(WORD), 0);
    let summaries = "SELECT summary_a || ', ' || summary_b FROM conflicts WHERE id = 'cf-1'";
    assert_eq!(
        one.texts(summaries),
        ["the kettle is in the attic, as it was read"]
    );
    // The one it is about is removed by then: what is listed takes a verdict,
    // and nothing new is listed.
    one.store
        .tombstone(&mut provider(), &m(1), "stale", None, None)
        .expect("removed");
    let mut settled = words;
    settled["status"] = json!("dismissed");
    let settled = payload(&settled.to_string());
    one.store
        .put_conflict(&settled, None, &mut provider())
        .expect("put");
    let status = "SELECT status || ', ' || summary_a FROM conflicts WHERE id = 'cf-1'";
    assert_eq!(one.texts(status), ["dismissed, the kettle is in the attic"]);
    assert_eq!(one.holds(WORD), 0);
    one.store
        .delete_conflict("cf-1", None, &mut provider())
        .expect("deleted");
    let before = kinds(one);
    one.store
        .put_conflict(&found, None, &mut provider())
        .expect("put");
    assert_eq!(kinds(one), before);
}

/// Neither the log nor the conflicts, the checks or the imports travel: a
/// store with a leftover sends no word of it, called or answering, to a
/// device that has the other memory and to one that has nothing.
#[test]
fn a_leftover_is_sent_to_no_other_device() {
    let mut d = owner("leftover-sent", 3);
    d[0].write(1, &format!("the {WORD} limit is 5"));
    d[0].write(2, "the ladder");
    sync(&mut d, 0, 1);
    assert!(d[1].holds(WORD) > 0);
    assert_eq!(forgets(&mut d[0], false), Ok(vec![m(1)]));
    leaks(&mut d[0]);
    d[0].write(3, "the hammer");
    let word = WORD.as_bytes();
    for (a, b, calls) in [(0, 1, true), (0, 2, false), (0, 1, false), (0, 2, true)] {
        let (left, right) = two(&mut d, a, b);
        let ends = match calls {
            true => sync_over(left, right, usize::MAX),
            false => {
                let [there, here] = sync_over(right, left, usize::MAX);
                [here, there]
            }
        };
        let [(ended, wrote), (there, _)] = ends;
        assert!(ended.expect("it ends well").same && there.expect("it ends well").same);
        assert!(!wrote.is_empty());
        assert!(!wrote.windows(word.len()).any(|at| at == word));
    }
    for other in &d[1..] {
        assert_eq!(other.holds(WORD), 0);
        assert_eq!(
            other.texts("SELECT body FROM memories ORDER BY id"),
            ["the ladder", "the hammer"]
        );
        assert!(other.texts("SELECT id FROM conflicts").is_empty());
    }
    // The word is still here, and goes when it is forgotten again.
    assert!(d[0].holds(WORD) > 0);
    assert_eq!(forgets(&mut d[0], false), Ok(vec![m(1)]));
    assert_eq!(d[0].holds(WORD), 0);
    d[0].sound();
}
