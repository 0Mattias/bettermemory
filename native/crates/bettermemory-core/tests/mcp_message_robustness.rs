//! Hostile messages to `mcp_message`: params nested 100,000 deep (kept
//! whole, and in an error's input cut off where `repr` would raise), a
//! text of 10 MB as the method and as a refused id, a dict of 100,000
//! keys, a list of 1,000,000 items as the whole message, a code of
//! 1,000,000 characters; no panic, and each in time linear in its size.

mod timing;

use bettermemory_core::mcp_message::{validate, Message, Refused};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::{cps, to_string};

fn message(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        pairs
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn nested(depth: usize) -> PyValue {
    let mut v = PyValue::Dict(vec![]);
    for _ in 0..depth {
        v = PyValue::Dict(vec![(PyValue::str("k"), v)]);
    }
    v
}

fn invalid(v: &PyValue) -> String {
    match validate(v) {
        Err(Refused::Invalid(t)) => to_string(&t).unwrap(),
        other => panic!("{other:?}"),
    }
}

fn request(params: PyValue) -> PyValue {
    message(vec![
        ("jsonrpc", PyValue::str("2.0")),
        ("id", PyValue::int(1)),
        ("method", PyValue::str("m")),
        ("params", params),
    ])
}

#[test]
fn params_nested_100000_deep_are_kept_and_cut_off_in_an_error() {
    let m = validate(&request(nested(100_000))).unwrap();
    assert_eq!(m.kind(), "JSONRPCRequest");
    let refused = message(vec![
        ("jsonrpc", PyValue::str("2.0")),
        ("params", nested(100_000)),
    ]);
    let text = invalid(&refused);
    assert!(text.contains("input_value=<unprintable dict object>, input_type=dict"));
    timing::grows_within(
        "deep: 10,000 and 100,000 levels",
        timing::TENFOLD,
        &mut || {
            let v = request(nested(10_000));
            timing::once(|| validate(&v))
        },
        &mut || {
            let v = request(nested(100_000));
            timing::once(|| validate(&v))
        },
    );
}

#[test]
fn a_text_of_10_mb_is_read_and_refused_in_linear_time() {
    let big = |n: usize| PyValue::Str(vec![0x61; n]);
    let m = message(vec![
        ("jsonrpc", PyValue::str("2.0")),
        ("method", big(10_000_000)),
    ]);
    let Ok(Message::Notification { method, .. }) = validate(&m) else {
        panic!()
    };
    assert_eq!(method.len(), 10_000_000);
    let refused = |n: usize| {
        message(vec![
            ("jsonrpc", PyValue::str("2.0")),
            ("id", PyValue::List(vec![big(n)])),
            ("result", PyValue::Dict(vec![])),
        ])
    };
    let text = invalid(&refused(10_000_000));
    assert!(text.contains(&format!(
        "input_value=['{}...{}'], input_type=list",
        "a".repeat(23),
        "a".repeat(22)
    )));
    assert!(text.len() < 10_000);
    timing::grows_within(
        "text: 1 MB and 10 MB",
        timing::TENFOLD,
        &mut || {
            let v = refused(1_000_000);
            timing::once(|| validate(&v))
        },
        &mut || {
            let v = refused(10_000_000);
            timing::once(|| validate(&v))
        },
    );
}

#[test]
fn a_wide_dict_and_a_long_list() {
    let wide = |n: usize| {
        PyValue::Dict(
            (0..n)
                .map(|i| (PyValue::Str(cps(&format!("k{i}"))), PyValue::int(i as i128)))
                .collect(),
        )
    };
    let v = request(wide(100_000));
    assert_eq!(validate(&v).unwrap().kind(), "JSONRPCRequest");
    timing::grows_within(
        "keys: 10,000 and 100,000",
        timing::TENFOLD,
        &mut || {
            let v = wide(10_000);
            timing::once(|| validate(&v))
        },
        &mut || {
            let v = wide(100_000);
            timing::once(|| validate(&v))
        },
    );
    let long = |n: usize| PyValue::List(vec![PyValue::int(7); n]);
    let text = invalid(&long(1_000_000));
    assert!(text.starts_with("4 validation errors"));
    timing::grows_within(
        "items: 100,000 and 1,000,000",
        timing::TENFOLD,
        &mut || {
            let v = long(100_000);
            timing::once(|| validate(&v))
        },
        &mut || {
            let v = long(1_000_000);
            timing::once(|| validate(&v))
        },
    );
}

#[test]
fn a_code_of_a_million_characters() {
    let coded = |text: String| {
        message(vec![
            ("jsonrpc", PyValue::str("2.0")),
            ("id", PyValue::int(1)),
            (
                "error",
                message(vec![
                    ("code", PyValue::Str(cps(&text))),
                    ("message", PyValue::str("m")),
                ]),
            ),
        ])
    };
    let spaced = |n: usize| format!("{}1{}", " ".repeat(n / 2), " ".repeat(n / 2));
    let Ok(Message::Error { error, .. }) = validate(&coded(spaced(1_000_000))) else {
        panic!()
    };
    assert_eq!(error.code, "1");
    let digits = |n: usize| "1".repeat(n);
    assert!(invalid(&coded(digits(1_000_000))).contains("int_parsing_size"));
    let underscored = |n: usize| "1_".repeat(n / 2) + "1";
    assert!(invalid(&coded(underscored(1_000_000))).contains("[type=int_parsing,"));
    for make in [spaced, digits, underscored] {
        timing::grows_within(
            "code: 100,000 and 1,000,000 characters",
            timing::TENFOLD,
            &mut || {
                let v = coded(make(100_000));
                timing::once(|| validate(&v))
            },
            &mut || {
                let v = coded(make(1_000_000));
                timing::once(|| validate(&v))
            },
        );
    }
}
