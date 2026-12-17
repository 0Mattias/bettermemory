//! Hostile params: values nested 100,000 deep wherever the models put a
//! value (an `Any`, a list, a union, a model), a dict of 100,000 keys, an
//! int of a million digits and texts of a million characters where the
//! lax readings parse them, a long `FileUrl` host and IPv6 literal; no
//! panic in debug or release, each in time linear in its size.

mod timing;

use bettermemory_core::mcp_params::{verdict, Verdict};
use bettermemory_core::pyvalue::PyValue;

use Verdict::{Refused, Valid};

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn dict(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn nested_list(depth: usize, leaf: PyValue) -> PyValue {
    (0..depth).fold(leaf, |v, _| PyValue::List(vec![v]))
}

fn nested_dict(depth: usize) -> PyValue {
    (0..depth).fold(PyValue::int(0), |v, _| dict(vec![("a", v)]))
}

fn call(extra: Vec<(&str, PyValue)>) -> PyValue {
    let mut pairs = vec![("name", s("t"))];
    pairs.extend(extra);
    dict(pairs)
}

fn responses(value: PyValue) -> PyValue {
    call(vec![("inputResponses", dict(vec![("k", value)]))])
}

/// The verdicts on values `n` deep in each place the models hold one.
fn deep(n: usize) -> Vec<Verdict> {
    vec![
        verdict(
            "tools/call",
            Some(&call(vec![("arguments", nested_dict(n))])),
        ),
        verdict(
            "tools/call",
            Some(&call(vec![(
                "arguments",
                dict(vec![("x", nested_list(n, PyValue::None))]),
            )])),
        ),
        verdict(
            "ping",
            Some(&dict(vec![(
                "_meta",
                dict(vec![("x", nested_list(n, PyValue::None))]),
            )])),
        ),
        verdict("notifications/initialized", Some(&nested_dict(n))),
        verdict(
            "tools/call",
            Some(&responses(nested_list(n, PyValue::None))),
        ),
        verdict(
            "tools/call",
            Some(&responses(dict(vec![
                ("role", s("user")),
                ("model", s("m")),
                ("content", nested_list(n, dict(vec![("text", s("t"))]))),
            ]))),
        ),
        verdict(
            "tools/call",
            Some(&responses(dict(vec![
                ("action", s("accept")),
                ("content", dict(vec![("v", nested_list(n, s("x")))])),
            ]))),
        ),
        verdict(
            "initialize",
            Some(&dict(vec![("capabilities", nested_dict(n))])),
        ),
        verdict("tools/call", Some(&nested_list(n, PyValue::None))),
    ]
}

#[test]
fn nested_100_000_deep() {
    let want = [
        Valid, Valid, Valid, Valid, Refused, Refused, Refused, Refused, Refused,
    ];
    assert_eq!(deep(100_000), want);
    timing::grows_within(
        "deep",
        30,
        &mut || timing::once(|| deep(10_000)),
        &mut || timing::once(|| deep(100_000)),
    );
}

fn wide(n: usize) -> Vec<Verdict> {
    let keys = |prefix: &str| -> Vec<(PyValue, PyValue)> {
        (0..n)
            .map(|i| (s(&format!("{prefix}{i}")), s("v")))
            .collect()
    };
    let mut init = keys("k");
    init.push((s("protocolVersion"), s("v")));
    init.push((s("capabilities"), PyValue::Dict(keys("c"))));
    init.push((
        s("clientInfo"),
        dict(vec![("name", s("c")), ("version", s("1"))]),
    ));
    vec![
        verdict("initialize", Some(&PyValue::Dict(init))),
        verdict(
            "prompts/get",
            Some(&dict(vec![
                ("name", s("p")),
                ("arguments", PyValue::Dict(keys("a"))),
            ])),
        ),
        verdict(
            "tools/call",
            Some(&call(vec![(
                "inputResponses",
                PyValue::Dict(
                    (0..n)
                        .map(|i| (s(&format!("r{i}")), dict(vec![("action", s("cancel"))])))
                        .collect(),
                ),
            )])),
        ),
        verdict(
            "tools/call",
            Some(&call(vec![("arguments", PyValue::Dict(keys("x")))])),
        ),
    ]
}

#[test]
fn a_dict_of_100_000_keys() {
    assert_eq!(wide(100_000), [Valid; 4]);
    timing::grows_within(
        "wide",
        30,
        &mut || timing::once(|| wide(10_000)),
        &mut || timing::once(|| wide(100_000)),
    );
}

fn ttl(value: PyValue) -> Verdict {
    verdict(
        "tools/call",
        Some(&call(vec![("task", dict(vec![("ttl", value)]))])),
    )
}

fn progress(value: PyValue) -> Verdict {
    let params = dict(vec![("progressToken", s("t")), ("progress", value)]);
    verdict("notifications/progress", Some(&params))
}

fn numbers(n: usize) -> Vec<Verdict> {
    let digits = "9".repeat(n);
    let underscored = "9_".repeat(n) + "9";
    let zeros = "0".repeat(n) + "1";
    vec![
        ttl(PyValue::Int(digits.clone())),
        ttl(s(&digits)),
        ttl(s(&underscored)),
        ttl(s(&zeros)),
        ttl(s(&format!("1.{}", "0".repeat(n)))),
        progress(PyValue::Int(digits.clone())),
        progress(s(&digits)),
        progress(s(&underscored)),
        progress(s(&format!("0.{digits}"))),
    ]
}

#[test]
fn huge_numbers() {
    let want = [
        Valid, Refused, Refused, Valid, Valid, Refused, Valid, Valid, Valid,
    ];
    assert_eq!(numbers(1_000_000), want);
    // At the bounds of i64 and of the lax int's 4,300 characters.
    assert_eq!(ttl(PyValue::Int(i64::MAX.to_string())), Valid);
    assert_eq!(ttl(PyValue::Int(format!("-{}", u128::MAX))), Valid);
    assert_eq!(ttl(PyValue::Float(i64::MAX as f64)), Refused);
    assert_eq!(ttl(PyValue::Float(f64::MAX)), Refused);
    assert_eq!(ttl(PyValue::Float(-f64::MIN_POSITIVE)), Refused);
    assert_eq!(progress(PyValue::Float(f64::MAX)), Valid);
    timing::grows_within(
        "numbers",
        30,
        &mut || timing::once(|| numbers(100_000)),
        &mut || timing::once(|| numbers(1_000_000)),
    );
}

fn url(uri: String) -> Verdict {
    let root = dict(vec![("uri", s(&uri))]);
    let value = dict(vec![("roots", PyValue::List(vec![root]))]);
    verdict(
        "resources/read",
        Some(&dict(vec![
            ("uri", s("u")),
            ("inputResponses", dict(vec![("k", value)])),
        ])),
    )
}

fn urls(n: usize) -> Vec<Verdict> {
    vec![
        url(format!("file://{}/x", "a".repeat(n))),
        url(format!("file://{}/x", "a.".repeat(n))),
        url(format!("file://{}1/x", "a.".repeat(n))),
        url(format!("file://{}/x", "%41".repeat(n))),
        url(format!("file://[{}]/", "1:".repeat(n))),
        url(format!("file://[::{}]/", "0".repeat(n))),
        url(format!("file:///{}", "x/".repeat(n))),
        url(format!("{}file:///x{}", " ".repeat(n), "\t".repeat(n))),
    ]
}

#[test]
fn long_file_urls() {
    let want = [Valid, Valid, Refused, Valid, Refused, Refused, Valid, Valid];
    assert_eq!(urls(1_000_000), want);
    timing::grows_within(
        "urls",
        30,
        &mut || timing::once(|| urls(100_000)),
        &mut || timing::once(|| urls(1_000_000)),
    );
}
