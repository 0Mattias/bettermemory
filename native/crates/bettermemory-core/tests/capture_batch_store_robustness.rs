//! Hostile input for `capture_batch::store`: logs of 20,000 batches,
//! closes, members and answers, a payload nested 100,000 deep, a megabyte
//! body and a megabyte token, payloads of 100,000 keys, and the ends of
//! the calendar. No panic in debug or release, and linear growth where
//! the work is linear.

mod capture_batch_store_support;
mod timing;

use bettermemory_core::capture_batch::store::{self as st, DeferredReview};
use bettermemory_core::capture_batch::TOKEN_UNKNOWN;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::unicode::cps;
use capture_batch_store_support::{log_row, FakeFx, FakeStore};

const T: &str = "2026-11-15T10:00:00.000Z";

fn fx() -> FakeFx {
    FakeFx::new(
        DateTime::from_isoformat(&cps("2026-11-15T10:10:00+00:00")).unwrap(),
        19_800,
    )
}

/// `n` batches, each with a close (but every third), a member with two
/// pending ids and a closing call answering one of them.
fn log(n: usize) -> Vec<LogRow> {
    let mut rows = Vec::with_capacity(n * 4);
    let mut seq = 0;
    let mut push = |kind: &str, payload: String| {
        seq += 1;
        rows.push(log_row(seq, T, Some("s1"), kind, &payload));
    };
    for i in 0..n {
        push(
            "capture_open",
            format!(
                r#"{{"batch":"b{i}","token":"{i:016x}","session_id":"s{}"}}"#,
                i % 7
            ),
        );
        if i % 3 != 0 {
            push(
                "capture_close",
                format!(
                    r#"{{"batch":"b{i}","session_id":"s{}","watermark":{i}}}"#,
                    i % 7
                ),
            );
        }
        push(
            "capture_member",
            format!(
                r#"{{"batch":"b0","memory_id":"m{i}","body_hash":"h{i}","review":{{"pending":["a{i}","b{i}"]}}}}"#
            ),
        );
        push(
            "capture_relations",
            format!(r#"{{"batch":"b0","answers":{{"m{i}":{{"a{i}":"x"}}}}}}"#),
        );
    }
    rows
}

fn every_read(n: usize) -> std::time::Duration {
    let mut store = FakeStore::new(log(n));
    timing::once(|| {
        let mut f = fx();
        st::open_batches(&mut store, &mut f, None).unwrap();
        st::daily_count(&mut store, &mut f, None).unwrap();
        st::watermark(&mut store, &cps("s1")).unwrap();
        st::last_close(&mut store, &cps("s1")).unwrap();
        st::batch_for_token(&mut store, &mut f, &cps("ffffffffffffffff"), None).unwrap();
        st::relations_pending(&mut store, &cps("b0")).unwrap();
        st::record_undo(&mut store, &cps("b0"), &[cps("m1")], None).unwrap();
    })
}

#[test]
fn the_reads_grow_linearly_with_the_log() {
    let mut store = FakeStore::new(log(2_000));
    assert_eq!(
        st::relations_pending(&mut store, &cps("b0")).unwrap().len(),
        2_000
    );
    timing::grows_within(
        "store reads: 2,000 and 20,000 batches",
        timing::TENFOLD,
        &mut || every_read(2_000),
        &mut || every_read(20_000),
    );
}

/// The answer is the native `json::loads` policy, which raises past a
/// fixed depth on every system. The reference's `_payload` catches only
/// `ValueError`, so its answer follows the release and the system:
/// CPython 3.13 and macOS raise `RecursionError` here, CPython 3.14 on
/// Linux reads the input and answers. No golden row pins it.
#[test]
fn a_payload_nested_deep_raises_recursion() {
    let deep = format!(
        r#"{{"batch":"b","token":"t","session_id":"s","x":{}{}}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    for kind in ["capture_open", "capture_close", "capture_relations"] {
        let mut store = FakeStore::new(vec![log_row(1, T, None, kind, &deep)]);
        let e = match kind {
            "capture_open" => st::batches(&mut store).map(|_| ()),
            "capture_close" => st::closes(&mut store).map(|_| ()),
            _ => st::relations_rows(&mut store, None).map(|_| ()),
        };
        assert_eq!(e, Err(PyError::RecursionError.into()));
    }
}

#[test]
fn a_megabyte_token_is_refused_without_a_read() {
    let token: PyStr = vec![u32::from(b'a'); 1 << 20];
    let mut store = FakeStore::new(log(10));
    let (b, why) = st::batch_for_token(&mut store, &mut fx(), &token, None).unwrap();
    assert!(b.is_none());
    assert_eq!(why, Some(TOKEN_UNKNOWN));
    assert_eq!(store.reads, 0);
}

#[test]
fn a_megabyte_body_is_hashed_not_written() {
    let mut store = FakeStore::new(log(1));
    let batch = st::batches(&mut store).unwrap().remove(0);
    let body: PyStr = cps(&"Word \u{3000}".repeat(200_000));
    let row = st::record_member(
        &mut store,
        &batch,
        &cps("m"),
        &body,
        None,
        None,
        &cps("stop_session"),
        None,
    )
    .unwrap();
    assert!(row.payload.len() < 400);
}

fn wide(n: usize) -> Vec<(PyStr, PyValue)> {
    (0..n)
        .map(|i| {
            (
                cps(&format!("k{}", i % (n / 2 + 1))),
                PyValue::int(i as i128),
            )
        })
        .collect()
}

#[test]
fn wide_payloads_merge_in_linear_time() {
    let run = |n: usize| {
        let fields = wide(n);
        let relation: Vec<(PyStr, PyStr)> =
            fields.iter().map(|(k, _)| (k.clone(), k.clone())).collect();
        timing::once(|| {
            let mut store = FakeStore::new(Vec::new());
            st::record_relations(&mut store, &cps("b"), &fields, None).unwrap();
            st::deferred_review(&DeferredReview {
                relation: &relation,
                ..DeferredReview::default()
            })
        })
    };
    timing::grows_within(
        "record_relations and deferred_review: 10,000 and 100,000 keys",
        timing::TENFOLD,
        &mut || run(10_000),
        &mut || run(100_000),
    );
}

#[test]
fn the_ends_of_the_calendar_raise_and_never_panic() {
    let mut store = FakeStore::new(log(3));
    for (now, want) in [
        ("0001-01-01T00:00:00+00:00", Ok(0)),
        ("9999-12-31T23:59:59.999999+00:00", Ok(0)),
        ("0001-01-01T00:00:00+05:30", Err(PyError::OverflowError)),
        ("9999-12-31T23:59:59-05:00", Err(PyError::OverflowError)),
        ("0001-01-01T00:00:00", Err(PyError::ValueError)),
        ("0001-01-02T00:00:00", Ok(0)),
        ("9999-12-30T23:59:59.999999", Ok(0)),
        ("9999-12-31T00:00:00", Err(PyError::ValueError)),
    ] {
        let now = DateTime::from_isoformat(&cps(now)).unwrap();
        let got = st::daily_count(&mut store, &mut fx(), Some(&now));
        match want {
            Ok(_) => assert!(got.is_ok(), "{now:?}: {got:?}"),
            Err(e) => assert_eq!(got.unwrap_err().name(), e.name(), "{now:?}"),
        }
    }
    let min = DateTime::from_isoformat(&cps("0001-01-01T00:00:00+00:00")).unwrap();
    let max = DateTime::from_isoformat(&cps("9999-12-31T23:59:59.999999+00:00")).unwrap();
    for now in [min, max] {
        st::open_batches(&mut store, &mut fx(), Some(&now)).unwrap();
    }
}
