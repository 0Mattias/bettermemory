//! A memory changed in the store's file, around bettermemory
//! (`tests/test_altered_rows.py`): it reads `unaccounted`, no edit and no
//! check signs it, and a removal and a restore bring back what the log says.

mod common;

use bettermemory_core::store::keys::load_key_ring;
use bettermemory_core::store::provenance::{ConnSource, Provenance, UNACCOUNTED};
use bettermemory_core::store::writers::{Relink, Trim, Verify};
use common::paired::{m, provider, unpaired, Paired};
use rusqlite::params;

const SAID: &str = "The deploy key is in the vault.";
const ALTERED: &str = "The deploy key is on the desk.";

fn alter(p: &Paired, table: &str, column: &str, value: &str) {
    let changed = p
        .store
        .connection()
        .execute(
            &format!("UPDATE {table} SET {column} = ? WHERE id = ?"),
            params![value, m(1)],
        )
        .expect("changed");
    assert_eq!(changed, 1);
}

fn unaccounted(p: &Paired) -> Vec<String> {
    let ring = load_key_ring(&p.c.join("keys"), &p.id).expect("a ring");
    let source = ConnSource(p.store.connection());
    let reader = Provenance::new(&source, &ring, true, false).expect("reads");
    let ids = reader.unaccounted_ids().expect("reads");
    let (one, other) = (m(1), m(2));
    for (id, label) in reader.provenance_for(&[&one, &other]).expect("reads") {
        assert_eq!(label == UNACCOUNTED, ids.contains(&id), "{id}");
    }
    ids
}

fn body(p: &Paired) -> String {
    p.store
        .connection()
        .query_row("SELECT body FROM memories WHERE id = ?", [m(1)], |r| {
            r.get(0)
        })
        .expect("held")
}

fn said(name: &str) -> Paired {
    let mut p = unpaired(name);
    p.write(1, SAID);
    p.write(2, "The vault opens at nine.");
    assert!(unaccounted(&p).is_empty());
    p
}

#[test]
fn a_changed_row_is_not_accounted_for() {
    for (column, value) in [
        ("body", ALTERED),
        ("scopes_json", "[\"elsewhere\"]"),
        ("scopes_text", " elsewhere "),
        ("last_verified_at", "2026-12-01T00:00:00+00:00"),
        ("category", "ambient"),
        ("claims_json", "[\"path:/etc/hosts\"]"),
        ("provenance", "synced"),
    ] {
        let p = said(&format!("altered-{column}"));
        alter(&p, "memories", column, value);
        assert_eq!(unaccounted(&p), [m(1)], "{column}");
    }
}

#[test]
fn no_edit_and_no_check_signs_it() {
    let mut p = said("altered-signs");
    alter(&p, "memories", "body", ALTERED);
    let rows = |p: &Paired| -> i64 {
        p.store
            .connection()
            .query_row("SELECT count(*) FROM log", [], |r| r.get(0))
            .expect("a number")
    };
    let before = rows(&p);
    let checked = p
        .store
        .mark_verified(&mut provider(), &m(1), Verify::default());
    assert_eq!(checked.expect_err("refused").class(), "UnaccountedError");
    let repeated = p
        .store
        .record_corroboration(&mut provider(), &m(1), Some("s1"))
        .expect("passed over");
    assert!(repeated.value.is_none());
    assert_eq!(rows(&p), before);
    assert_eq!(unaccounted(&p), [m(1)]);
}

#[test]
fn removed_and_restored_it_says_what_the_log_has() {
    let mut p = said("altered-restored");
    alter(&p, "memories", "body", ALTERED);
    p.store
        .tombstone(&mut provider(), &m(1), "changed in the file", None, None)
        .expect("removed");
    // And changed again while it is away.
    alter(&p, "tombstones", "body", ALTERED);
    p.store
        .restore(&mut provider(), &m(1), None, Relink::default())
        .expect("restored");
    assert_eq!(body(&p).trim(), SAID);
    assert!(unaccounted(&p).is_empty());
    p.sound();
}

#[test]
fn a_removal_the_log_has_not_is_not_restored() {
    let mut p = said("altered-planted");
    p.store
        .tombstone(&mut provider(), &m(1), "x", None, None)
        .expect("removed");
    p.store
        .connection()
        .execute("UPDATE tombstones SET id = ?", [m(9)])
        .expect("changed");
    let back = p
        .store
        .restore_trimmed(&mut provider(), &m(9), Trim::default());
    assert_eq!(back.expect_err("refused").class(), "UnaccountedError");
}
