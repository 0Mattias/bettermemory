//! Every case of `handler_search.jsonl` (gated on the Unicode data and the
//! platform, as `handler_search_front_platform.jsonl` is): `memory_search`
//! whole over `search_store.jsonl`'s main store rebuilt
//! (`common::search_front`; a row naming a `recipe` on its own copy with
//! those statements after it), a caller outside any repository and the
//! generator's doubles (`common::handler_search`), each comparing the
//! rendered answer or the error's class, the recorder's rows (the turn's
//! and the `search` event), the scripted relation reads in order and the
//! links admission's calls. On a platform the gates leave open a differing
//! row is set aside and named (`Ledger`).

mod common;

use bettermemory_core::datetime::DateTime;
use common::handler_search::{run, FILE};
use common::jsonl;
use common::parity::Ledger;
use common::search_front::{self as sf, cps};
use serde_json::Value;

#[test]
fn every_case() {
    let rows = jsonl(FILE);
    let header = &rows[0];
    let now = DateTime::from_isoformat(&cps(header["now"].as_str().expect("now"))).expect("now");
    let main = sf::open("main", &[]);
    let mut ledger = Ledger::new("golden_handler_search", FILE);
    for row in &rows[1..] {
        let label = row["label"].as_str().expect("label");
        let own = row["extra"]
            .get("recipe")
            .and_then(Value::as_array)
            .map(|recipe| sf::open("main", recipe));
        let opened = own.as_ref().unwrap_or(&main);
        ledger.case(label, || {
            let ran = run(opened, header, row, now);
            match (&ran.answer, row.get("error")) {
                (Ok(answer), None) => assert_eq!(answer, &row["answer"], "{label}: answer"),
                (Err(class), Some(Value::String(want))) => {
                    assert_eq!(class, want, "{label}: error");
                }
                (got, want) => panic!("{label}: got {got:?}, want error {want:?}"),
            }
            assert_eq!(ran.recorded, row["recorded"], "{label}: recorded");
            assert_eq!(ran.reads, row["reads"], "{label}: reads");
            assert_eq!(ran.links, row["links"], "{label}: links");
        });
    }
    ledger.finish(rows.len() - 1);
}
