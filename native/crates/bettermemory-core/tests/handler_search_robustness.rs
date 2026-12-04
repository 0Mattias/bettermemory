//! Hostile input to the composition's own passes: many rows and legs,
//! repeated and odd ids (a lone surrogate, very long text), with no
//! panic and linear growth of the leg pass.

mod common;
mod timing;

use bettermemory_core::admission_handle::AdmissionHandle;
use bettermemory_core::handlers::search_request::hits::attach_matched_legs;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::response_objections::ObjectionAdmission;
use bettermemory_core::response_reason::Raised;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::store::caller::Surface;

fn rows(n: usize) -> (Vec<Row>, Vec<(String, String)>) {
    let out = (0..n)
        .map(|i| vec![(PyValue::str("id"), PyValue::str(&format!("{i:026}")))])
        .collect();
    let legs = (0..n)
        .map(|i| {
            (
                format!("{i:026}"),
                if i % 3 == 0 {
                    String::new()
                } else {
                    "lexical".to_owned()
                },
            )
        })
        .collect();
    (out, legs)
}

#[test]
fn the_leg_pass_is_linear() {
    let (small_out, small_legs) = rows(20_000);
    let (large_out, large_legs) = rows(200_000);
    timing::grows_within(
        "handler_search_legs",
        timing::TENFOLD,
        &mut || {
            let mut out = small_out.clone();
            timing::once(|| attach_matched_legs(&mut out, &small_legs).expect("legs"))
        },
        &mut || {
            let mut out = large_out.clone();
            timing::once(|| attach_matched_legs(&mut out, &large_legs).expect("legs"))
        },
    );
}

#[test]
fn odd_ids_do_not_panic() {
    let long = "x".repeat(10_000_000);
    let mut out: Vec<Row> = vec![
        vec![(PyValue::str("id"), PyValue::Str(vec![0xD800, 0x41]))],
        vec![(PyValue::str("id"), PyValue::str(&long))],
        vec![(PyValue::str("id"), PyValue::int(7))],
    ];
    let legs = vec![
        ("\u{FFFD}A".to_owned(), "lexical".to_owned()),
        (long.clone(), "lexical".to_owned()),
    ];
    attach_matched_legs(&mut out, &legs).expect("legs");
    assert_eq!(
        get(&out[0], "matched_leg"),
        None,
        "a surrogate id matches no leg"
    );
    assert_eq!(get(&out[1], "matched_leg"), Some(&PyValue::str("lexical")));
    assert_eq!(get(&out[2], "matched_leg"), None);
    let mut unhashable = vec![vec![(PyValue::str("id"), PyValue::List(vec![]))]];
    assert_eq!(
        attach_matched_legs(&mut unhashable, &legs),
        Err(Raised::TypeError)
    );
    let mut h = AdmissionHandle::new(Surface::SearchUnscoped, None, None).on(Surface::Links);
    let ids: Vec<_> = (0..100_000u32)
        .map(|i| vec![0xD800 + (i % 0x800), i])
        .collect();
    ObjectionAdmission::prime(&mut h, &ids).expect("prime");
    assert_eq!(ObjectionAdmission::admits_id(&mut h, &[0xDC00]), Ok(false));
}
