//! Every case of `store_tail.jsonl`: `Store.status` over a plain SQLite
//! file made with the header's SQL and each case's meta rows, named as the
//! case names it, with an empty key ring and no key. The `store` row is
//! stated difference D1 (README, "The store's read tail").

mod common;

use common::jsonl;
use common::parity::Ledger;
use common::store_tail::status_answer as answer;

const NAME: &str = "store_tail.jsonl";

#[test]
fn status_every_case() {
    let rows = jsonl(NAME);
    let header = &rows[0];
    let stated = header["stated_differences"]
        .as_object()
        .expect("stated differences");
    let mut ledger = Ledger::new("status_every_case", NAME);
    let mut differing = 0;
    for (i, row) in rows.iter().enumerate().skip(1) {
        if let Some(id) = row.get("difference") {
            differing += 1;
            assert!(stated.contains_key(id.as_str().expect("id")), "{row}");
        }
        ledger.case(format!("{NAME}:{}", i + 1), || {
            assert_eq!(answer(header, row), row["answer"], "{row}");
        });
    }
    assert!(
        stated.is_empty() || differing > 0,
        "a stated difference has no row"
    );
    assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
    ledger.finish(rows.len() - 1);
}
