//! Every script of `store_use_reads.jsonl` against `use_reads`: the
//! pending conflict pairs, the contradicted stamps and the negative uses
//! over one memo per script, with where each call read the `use` rows
//! from (the log growing, a MAC replaced, the head deleted, `since`
//! moving earlier and later, payloads that are not objects).

mod common;

use common::parity::Ledger;

#[test]
fn every_use_read_answers_as_the_reference() {
    let name = "store_use_reads.jsonl";
    let ledger = Ledger::new("golden_store_use_reads", name);
    let (in_file, checked, failures) = common::use_reads::check_file(name, None);
    assert!(checked > 0 && checked == in_file, "{checked} of {in_file}");
    ledger.settle(checked, &failures);
}
