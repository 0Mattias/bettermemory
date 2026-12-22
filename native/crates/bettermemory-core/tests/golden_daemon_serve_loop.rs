//! Every case of `daemon_serve_loop.jsonl` against `daemon_loop`: `serve`'s
//! lock (taken under `LOCK_WAIT_SECONDS`, `DAEMON_HELD_STATUS` without
//! serving, given back last however the body ends) and `_serve_locked`'s
//! closures (`orphaned`, `settle`, the lifespan's end, the optimizer)
//! over the reference's scripts, then `_stop_serving` over the same
//! holder.

mod common;

use bettermemory_core::daemon_loop::{token_hex, VERSION};
use bettermemory_core::daemon_state::{DAEMON_HELD_STATUS, LOCK_WAIT_SECONDS};
use bettermemory_core::daemon_watch::OPTIMIZE_EVERY_SECONDS;
use common::daemon_serve_loop::{held_row, loop_row, recorded, reference_serve, REFERENCE};
use common::parity::Ledger;
use serde_json::json;

const FILE: &str = "daemon_serve_loop.jsonl";

#[test]
fn daemon_serve_loop_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["lock_wait_seconds"], json!(LOCK_WAIT_SECONDS));
    assert_eq!(header["held_status"], json!(DAEMON_HELD_STATUS));
    let rows = &lines[1..];
    assert_eq!(header["count"], json!(rows.len()));
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("daemon_serve_loop_every_case", FILE);
    let (mut held, mut loops) = (0, 0);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || match row["k"].as_str() {
            Some("held") => {
                held += 1;
                assert_eq!(held_row(row, header, reference_serve), *row);
            }
            Some("loop") => {
                loops += 1;
                let (built, waits) = loop_row(row, header, &REFERENCE);
                assert_eq!(built, recorded(row));
                assert_eq!(waits, [0.0, OPTIMIZE_EVERY_SECONDS]);
            }
            other => panic!("unknown row kind {other:?}"),
        });
    }
    assert!(held > 0 && loops > 0);
    ledger.finish(rows.len());
}

#[test]
fn the_token_is_sixty_four_hex_digits_and_the_version_the_trees() {
    let mut random = [0u8; 32];
    random[0] = 0xab;
    random[31] = 0x01;
    let token = token_hex(&random);
    assert_eq!(token.len(), 64);
    assert!(token.starts_with("ab00") && token.ends_with("0001"));
    assert!(!VERSION.is_empty());
}
