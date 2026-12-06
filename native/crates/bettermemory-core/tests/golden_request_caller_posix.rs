//! Every case of `request_caller_posix.jsonl`: `has_home` over a store
//! rebuilt from `store_bases.json`'s `intact` with the header's recipe
//! (home rows written by SQL), opened by its owner.
//!
//! POSIX only, as the fixture is; `request_caller_not_posix.rs` records
//! the gap.

#![cfg(unix)]

mod common;

use bettermemory_core::request_caller::has_home;
use bettermemory_core::store::open::open_for_writing;
use common::opened::{self, engine_provider};
use common::parity::Ledger;
use common::stores::scratch;
use common::{jsonl, text_field};
use serde_json::Value;

#[test]
fn has_home_every_case() {
    let name = "request_caller_posix.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let store_id = header["store_id"].as_str().expect("store id");
    let mut ledger = Ledger::new("has_home_every_case", name);
    let mut checked = 0;
    for (case, recipe) in header["recipes"].as_object().expect("recipes") {
        let dir = scratch("has_home");
        let c = dir.0.join("c");
        opened::made("intact", &c);
        opened::setup(recipe.as_array().expect("recipe"), &c, store_id);
        let store = open_for_writing(
            &c.join("memory.sqlite"),
            &c.join("keys"),
            &engine_provider(),
        )
        .expect("the owner's open");
        for (i, row) in rows.iter().enumerate().skip(1) {
            if row["case"] != case.as_str() {
                continue;
            }
            checked += 1;
            ledger.case(format!("{name}:{} {case}", i + 1), || {
                let id = text_field(row, "record_id");
                let got = has_home(store.connection(), &id).expect("has_home");
                assert_eq!(row["answer"], Value::from(got), "{row}");
            });
        }
        store.close().expect("close");
    }
    assert_eq!(checked, rows.len() - 1);
    assert_eq!(header["cases"].as_u64(), Some(checked as u64));
    ledger.finish(rows.len() - 1);
}
