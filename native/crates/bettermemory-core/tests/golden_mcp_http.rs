//! Every row of `mcp_http.jsonl` (ungated) through `mcp_http`: the body
//! cap (`declared_too_large`, the body counted with `BodyCount`) and
//! `reply` over the born-ready stateless connection, with doubles for the
//! body parser (`json::loads`, refusing with the row's `x_parse`), the
//! message union (refusing with the text the row's reply holds after
//! `Validation error: `), the params models and the argument models.
//! Status, headers in order and body bytes are compared whole.
//!
//! Rows of another unit: `mcp_envelope_text` is checked whole with the
//! text passed in, and declined (`NotPorted`) without it; `mcp_args` is
//! checked whole with the row's validation text passed in;
//! `mcp_rest`, `mcp_modern` and `mcp_http_sse` are declined.

mod common;

use bettermemory_core::mcp_http::Answer;
use common::jsonl;
use common::mcp_http::{doubles_of, got_of, request_of, run, want_of, FILE, VERSION};
use common::parity::Ledger;

#[test]
fn every_row_of_mcp_http() {
    let lines = jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["fixture"], "mcp_http");
    assert_eq!(header["server_version"], VERSION);
    assert_eq!(header["max_request_body_size"], 4 * 1024 * 1024);
    let mut ledger = Ledger::new("golden_mcp_http::every_row_of_mcp_http", FILE);
    let (mut owned, mut declined) = (0usize, 0usize);
    for row in &lines[1..] {
        let case = row["case"].as_str().unwrap();
        let request = request_of(row);
        let mut d = doubles_of(row);
        let got = run(&request, &d);
        ledger.case(case, || match row.get("owner").and_then(|o| o.as_str()) {
            Some("mcp_rest" | "mcp_modern" | "mcp_http_sse") => {
                assert!(matches!(got, Answer::NotPorted(_)), "{case}: {got:?}");
                declined += 1;
            }
            owner => {
                let Answer::Reply(reply) = &got else {
                    panic!("{case}: declined {got:?}")
                };
                assert_eq!(got_of(reply), want_of(row), "{case}");
                if owner == Some("mcp_envelope_text") {
                    d.messages.refused = Some(None);
                    let again = run(&request, &d);
                    assert!(matches!(again, Answer::NotPorted(_)), "{case}: {again:?}");
                }
                if owner.is_some() {
                    owned += 1;
                }
            }
        });
    }
    assert!(
        owned > 0 && declined > 0,
        "{owned} owned, {declined} declined"
    );
    ledger.finish(lines.len() - 1);
}
