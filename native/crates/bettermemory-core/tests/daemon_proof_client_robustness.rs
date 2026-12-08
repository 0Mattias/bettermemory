//! Hostile input to `daemon_proof`'s client side: a 10 MB proof, a 1 MB
//! token, port values at and past every integer bound, and warning
//! values of a megabyte. None panics, a proof's check grows with its
//! size no worse than linearly, and a 10 MiB ASCII proof is checked
//! within four times the reference's time.

mod timing;

use std::time::Duration;

use bettermemory_core::daemon_proof::{self as dp, health_proof, Probe, ProbeRaise, Raise};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode;

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

#[test]
fn a_ten_megabyte_proof_is_not_ours() {
    let state = dict(vec![("token", PyValue::str("tok"))]);
    for cp in [u32::from(b'a'), 0xE9, 0xDC80, 0x1F600] {
        let answer = dict(vec![("proof", PyValue::Str(vec![cp; 10 << 20]))]);
        assert_eq!(dp::proves(&state, &answer, "n"), Ok(false));
    }
}

/// Four times the reference's `proves` over a proof of 10 MiB of `a`
/// under CPython 3.13.13, which copies an ASCII string's bytes: 0.8 to
/// 0.9 ms on the machine the reference was timed on while loaded, 0.20 ms
/// the least of 30 runs, where this build took 0.72 ms (reading the 40 MB
/// of code points alone takes 0.49 ms). Sixty times that again in an
/// unoptimised build (95 ms there). Encoding the proof one code point at
/// a time took 21 to 26 ms in an optimised build.
const FOUR_TIMES_THE_REFERENCE: Duration = if cfg!(debug_assertions) {
    Duration::from_millis(216)
} else {
    Duration::from_micros(3_600)
};

#[test]
fn a_ten_megabyte_ascii_proof_is_checked_as_fast_as_the_reference_copies_it() {
    let state = dict(vec![("token", PyValue::str("tok"))]);
    let answer = dict(vec![(
        "proof",
        PyValue::Str(vec![u32::from(b'a'); 10 << 20]),
    )]);
    timing::ends_within(
        "proves over a proof of 10 MiB of ASCII",
        FOUR_TIMES_THE_REFERENCE,
        &mut || timing::wall(|| assert_eq!(dp::proves(&state, &answer, "n"), Ok(false))),
    );
}

#[test]
fn a_proof_is_checked_in_linear_time() {
    let state = dict(vec![("token", PyValue::str("tok"))]);
    let small = dict(vec![("proof", PyValue::Str(vec![0xE9; 100_000]))]);
    let large = dict(vec![("proof", PyValue::Str(vec![0xE9; 1_000_000]))]);
    timing::grows_within(
        "proves over proofs of 100,000 and 1,000,000 code points",
        timing::TENFOLD,
        &mut || timing::once(|| assert_eq!(dp::proves(&state, &small, "n"), Ok(false))),
        &mut || timing::once(|| assert_eq!(dp::proves(&state, &large, "n"), Ok(false))),
    );
}

#[test]
fn a_one_megabyte_token_proves() {
    let mut token = unicode::cps(&"t".repeat(1 << 20));
    token.push(0xD800);
    let proof = health_proof(&token, "n").unwrap();
    let state = dict(vec![("token", PyValue::Str(token))]);
    let answer = dict(vec![("proof", PyValue::str(&proof))]);
    assert_eq!(dp::proves(&state, &answer, "n"), Ok(true));
    // An int token of 4,300 digits is its text; a float is its repr.
    let digits = "9".repeat(4300);
    let state = dict(vec![("token", PyValue::int_from_decimal(&digits).unwrap())]);
    let answer = dict(vec![(
        "proof",
        PyValue::str(&health_proof(&unicode::cps(&digits), "n").unwrap()),
    )]);
    assert_eq!(dp::proves(&state, &answer, "n"), Ok(true));
    // One digit more is past `str()`'s limit for an int: ValueError, as
    // the reference raises, in the proof and in the warnings alike.
    let past = PyValue::int_from_decimal(&"9".repeat(4301)).unwrap();
    let state = dict(vec![("token", past.clone())]);
    let answer = dict(vec![("proof", PyValue::str("x"))]);
    assert_eq!(
        dp::proves(&state, &answer, "n"),
        Err(Raise::Py(PyError::ValueError))
    );
    let state = dict(vec![
        ("pid", past),
        ("port", PyValue::int(1)),
        ("store", PyValue::str("/s")),
    ]);
    assert_eq!(
        dp::warn_foreign(&state),
        Err(Raise::Py(PyError::ValueError))
    );
    assert_eq!(
        dp::warn_unreplaceable(&state),
        Err(Raise::Py(PyError::ValueError))
    );
}

struct Echo(Vec<String>);

impl Probe for Echo {
    fn health(
        &mut self,
        port: &str,
        _: f64,
        _: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise> {
        self.0.push(port.to_string());
        Ok(None)
    }
}

#[test]
fn ports_at_every_bound() {
    let ports = [
        (PyValue::int(i128::MAX), Ok(i128::MAX.to_string())),
        (PyValue::int(i128::MIN), Ok(i128::MIN.to_string())),
        (
            PyValue::Float(f64::MAX),
            Ok("17976931348623157".to_string()),
        ),
        (
            PyValue::Float(f64::INFINITY),
            Err(Raise::Py(PyError::OverflowError)),
        ),
        (
            PyValue::Float(f64::NAN),
            Err(Raise::Py(PyError::ValueError)),
        ),
        (PyValue::str(&"1".repeat(4300)), Ok("1".repeat(4300))),
        (
            PyValue::str(&"1".repeat(4301)),
            Err(Raise::Py(PyError::ValueError)),
        ),
        (
            PyValue::str(&" ".repeat(1 << 20)),
            Err(Raise::Py(PyError::ValueError)),
        ),
        (
            PyValue::List(vec![PyValue::int(1)]),
            Err(Raise::Py(PyError::TypeError)),
        ),
    ];
    for (port, want) in ports {
        let mut probe = Echo(Vec::new());
        let state = dict(vec![("port", port)]);
        let got = dp::identify(&state, 0.5, &[0; 16], &mut probe).map(|_| probe.0[0].clone());
        match want {
            Ok(text) if text.len() == 17 => {
                let got = got.unwrap();
                assert_eq!(got.len(), 309);
                assert!(got.starts_with(&text));
            }
            want => assert_eq!(got, want),
        }
    }
}

#[test]
fn warnings_over_megabyte_values() {
    let big = PyValue::Str(vec![0xDC80; 1 << 20]);
    let deep = (0..10_000).fold(PyValue::int(1), |v, _| PyValue::List(vec![v]));
    let state = dict(vec![
        ("pid", big.clone()),
        ("port", PyValue::int(i128::MIN)),
        ("store", big),
    ]);
    let line = dp::warn_unreplaceable(&state).unwrap();
    assert!(line.len() > 5 << 20);
    let line = dp::warn_foreign(&state).unwrap();
    assert!(line.len() > 2 << 20);
    // A value whose str() nests past the limit answers its error.
    let state = dict(vec![
        ("pid", deep),
        ("port", PyValue::int(1)),
        ("store", PyValue::str("/s")),
    ]);
    assert!(dp::warn_foreign(&state).is_err());
}
