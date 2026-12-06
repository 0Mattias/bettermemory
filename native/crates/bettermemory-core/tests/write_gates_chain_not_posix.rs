//! `write_gates_chain_posix.jsonl` has no Windows case: its rows reach the
//! scope mismatch gate, whose store read declines under the Windows
//! flavour (`ScopeError::NotPorted`, the crate's Windows gap, ENG-124),
//! where the reference on Windows answers. The rows that stop before that
//! gate run everywhere (`golden_write_gates_chain`); here the gap is
//! recorded and the decline checked through the whole chain.

#![cfg(not(unix))]

mod common;

use bettermemory_core::scope_match::ScopeError;
use bettermemory_core::write_gates::{apply_write_gates, write_gates, GateContext, GateError};
use common::write_gates::{cps, Deps};

#[test]
fn the_chain_declines_at_the_scope_gate() {
    let mut d = Deps::default();
    d.store.groups = Some(Vec::new());
    d.home = Some(cps("C:\\Users\\u"));
    let mut gc = GateContext::new(cps("plain words"), vec![cps("projects:b")], cps("fact"));
    assert_eq!(
        apply_write_gates(&mut d, &mut gc, &write_gates()),
        Err(GateError::Scope(ScopeError::NotPorted))
    );
    // The dedup reads after it are not made.
    assert!(!d.store.log.iter().any(|c| c == "similar"));
}

#[test]
fn the_write_gates_chain_posix_fixture_has_no_case_here() {
    common::parity::record(
        "write_gates_chain_posix_every_case",
        "write_gates_chain_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "os.sep, os.altsep and WindowsPath's home are not ported; Windows has no case"
                .to_owned(),
        ],
    );
}
