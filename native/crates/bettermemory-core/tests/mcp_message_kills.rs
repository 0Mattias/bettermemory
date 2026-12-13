//! Mutation-killing tests for `mcp_message`: the union's choice (the most
//! fields set, a nested model's counted, the first on a tie), the strict
//! request id, `ErrorData.code`'s lax int at each of its edges, the error
//! text's pieces (location, message, type, the input's repr cut at 50
//! bytes on a character's edge, `safe_repr`'s fallback, the URL), and the
//! values `from_json` never gives, declined.

use bettermemory_core::json::loads;
use bettermemory_core::mcp_message::{
    clean_int_str, float_as_int, number_int, render, safe_repr, str_as_int, truncated, validate,
    ErrorData, ErrorType, LineError, Message, NotInt, Refused, RequestId,
};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::{cps, to_string};

fn value(text: &str) -> PyValue {
    loads(&cps(text)).expect("JSON")
}

fn read(text: &str) -> Result<Message, Refused> {
    validate(&value(text))
}

fn kind(text: &str) -> &'static str {
    read(text).expect("valid").kind()
}

fn error_text(text: &str) -> String {
    match read(text) {
        Err(Refused::Invalid(t)) => to_string(&t).unwrap(),
        other => panic!("{other:?}"),
    }
}

fn code(spelled: &str) -> Result<String, String> {
    let body =
        format!(r#"{{"jsonrpc": "2.0", "id": 1, "error": {{"code": {spelled}, "message": "m"}}}}"#);
    match read(&body) {
        Ok(Message::Error { error, .. }) => Ok(error.code),
        Ok(other) => panic!("{other:?}"),
        Err(Refused::Invalid(t)) => {
            let t = to_string(&t).unwrap();
            let at = t
                .find("JSONRPCError.error.code\n")
                .expect("the code's line");
            let kind = t[at..].split("[type=").nth(1).unwrap();
            Err(kind.split(',').next().unwrap().to_owned())
        }
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn the_most_fields_set_wins_and_the_first_on_a_tie() {
    // A request and a response both valid with three fields: the first.
    assert_eq!(
        kind(r#"{"jsonrpc": "2.0", "id": 1, "method": "m", "result": {}}"#),
        "JSONRPCRequest"
    );
    // An error's two nested fields outnumber a request's params.
    let both = r#"{"jsonrpc": "2.0", "id": 1, "method": "m", "params": {}, "error": {"code": 1, "message": "m"}}"#;
    assert_eq!(kind(both), "JSONRPCError");
    // An error beats a response listed before it.
    let both = r#"{"jsonrpc": "2.0", "id": 1, "result": {}, "error": {"code": 1, "message": "m"}}"#;
    assert_eq!(kind(both), "JSONRPCError");
    // A request with params (4) beats a notification with them (3).
    assert_eq!(
        kind(r#"{"jsonrpc": "2.0", "id": 1, "method": "m", "params": null}"#),
        "JSONRPCRequest"
    );
    // An id a request refuses leaves the notification.
    assert_eq!(
        kind(r#"{"jsonrpc": "2.0", "id": true, "method": "m"}"#),
        "JSONRPCNotification"
    );
    assert_eq!(
        kind(r#"{"jsonrpc": "2.0", "id": 1.0, "method": "m"}"#),
        "JSONRPCNotification"
    );
    // A response's invalid error is no error: the response stands.
    assert_eq!(
        kind(r#"{"jsonrpc": "2.0", "id": 1, "result": {}, "error": {}}"#),
        "JSONRPCResponse"
    );
}

#[test]
fn the_fields_set_are_kept_apart_from_their_defaults() {
    let m = read(r#"{"jsonrpc": "2.0", "method": "m", "params": null}"#).unwrap();
    assert_eq!(
        m,
        Message::Notification {
            method: cps("m"),
            params: Some(PyValue::None)
        }
    );
    let m = read(r#"{"jsonrpc": "2.0", "method": "m"}"#).unwrap();
    assert_eq!(
        m,
        Message::Notification {
            method: cps("m"),
            params: None
        }
    );
    let m = read(
        r#"{"jsonrpc": "2.0", "id": null, "error": {"code": "7", "message": "x", "data": null}}"#,
    )
    .unwrap();
    let Message::Error { id, error } = m else {
        panic!()
    };
    assert_eq!(id, None);
    assert_eq!(error.data, Some(PyValue::None));
    assert_eq!(error.code, "7");
    let rpc = error.rpc_error().unwrap();
    assert_eq!((rpc.code, rpc.data), (7, Some(PyValue::None)));
    let big = ErrorData {
        code: "9223372036854775808".into(),
        message: cps("m"),
        data: None,
    };
    assert_eq!(big.rpc_error(), None);
    let m = read(r#"{"jsonrpc": "2.0", "id": "a", "result": {"k": 1}}"#).unwrap();
    assert_eq!(
        m,
        Message::Response {
            id: RequestId::Str(cps("a")),
            result: value(r#"{"k": 1}"#)
        }
    );
}

#[test]
fn the_code_is_a_lax_int_at_every_edge() {
    let ok = |s: &str, want: &str| assert_eq!(code(s), Ok(want.to_owned()), "{s}");
    let bad = |s: &str, want: &str| assert_eq!(code(s), Err(want.to_owned()), "{s}");
    ok("true", "1");
    ok("false", "0");
    ok("-0.0", "0");
    ok("9.2e18", "9200000000000000000");
    ok("-9223372036854774784.0", "-9223372036854774784");
    bad("9223372036854775807.0", "int_parsing_size");
    bad("-9223372036854775808.0", "int_parsing_size");
    bad("1.5", "int_from_float");
    bad("-0.5", "int_from_float");
    bad("NaN", "finite_number");
    bad("-Infinity", "finite_number");
    bad("null", "int_type");
    bad("[]", "int_type");
    ok(r#"" 12 ""#, "12");
    ok(r#"" 12　""#, "12");
    ok(r#""1_000""#, "1000");
    ok(r#""-00012""#, "-12");
    ok(r#""-0""#, "0");
    ok(r#""0-1""#, "-1");
    ok(r#""1.00""#, "1");
    ok(r#""00.0""#, "0");
    ok(r#""+5""#, "5");
    bad(r#""1.""#, "int_parsing");
    bad(r#""0_.0""#, "int_parsing");
    bad(r#""1_0.0_0""#, "int_parsing");
    bad(r#""1__0""#, "int_parsing");
    bad(r#""_1""#, "int_parsing");
    bad(r#""+-1""#, "int_parsing");
    bad(r#""-+1""#, "int_parsing");
    bad(r#""0x10""#, "int_parsing");
    bad(r#""١""#, "int_parsing");
    bad(r#""""#, "int_parsing");
    let ones = |n: usize| "1".repeat(n);
    ok(&format!("\"{}\"", ones(4300)), &ones(4300));
    bad(&format!("\"{}\"", ones(4301)), "int_parsing_size");
    bad(&format!("\"-{}\"", ones(4300)), "int_parsing_size");
    ok(&format!("\"-{}\"", ones(4299)), &format!("-{}", ones(4299)));
    bad(&format!("\"{}x\"", ones(4301)), "int_parsing_size");
    bad(&format!("\"{}x\"", ones(4299)), "int_parsing");
    // Cleaned first, read past the limit second: int_parsing.
    bad(&format!("\" {}\"", ones(4301)), "int_parsing");
    bad(&format!("\"+{}\"", ones(4301)), "int_parsing");
}

#[test]
fn the_int_readers_alone() {
    assert_eq!(number_int(b"0"), Ok("0".into()));
    assert_eq!(number_int(b"-0"), Ok("0".into()));
    assert_eq!(number_int(b"01"), Err(NotInt::Invalid));
    assert_eq!(number_int(b"0.0"), Err(NotInt::Invalid));
    assert_eq!(number_int(b"-"), Err(NotInt::Invalid));
    assert_eq!(number_int(b"12 "), Err(NotInt::Invalid));
    assert_eq!(number_int(b"N"), Err(NotInt::Invalid));
    assert_eq!(clean_int_str("12"), None);
    assert_eq!(clean_int_str(" 12"), Some("12".into()));
    assert_eq!(clean_int_str("0_"), Some("_".into()));
    assert_eq!(clean_int_str("000"), Some("0".into()));
    assert_eq!(clean_int_str("--1"), None);
    assert_eq!(str_as_int("-0"), Ok("0".into()));
    assert_eq!(float_as_int(4.0), Ok("4".into()));
    assert_eq!(float_as_int(f64::INFINITY), Err(ErrorType::FiniteNumber));
}

#[test]
fn the_error_text_is_pydantic_core_s() {
    let t = error_text("[]");
    assert!(t.starts_with(
        "4 validation errors for union[JSONRPCRequest,JSONRPCNotification,JSONRPCResponse,JSONRPCError]\nJSONRPCRequest\n  Input should be a valid dictionary or instance of JSONRPCRequest [type=model_type, input_value=[], input_type=list]\n    For further information visit https://errors.pydantic.dev/2.14/v/model_type\nJSONRPCNotification\n"
    ));
    assert!(t.ends_with("JSONRPCError [type=model_type, input_value=[], input_type=list]\n    For further information visit https://errors.pydantic.dev/2.14/v/model_type"));
    let t = error_text(r#"{"jsonrpc": "1.0", "id": [1], "error": null}"#);
    for line in [
        "JSONRPCRequest.jsonrpc\n  Input should be '2.0' [type=literal_error, input_value='1.0', input_type=str]",
        "JSONRPCRequest.id.int\n  Input should be a valid integer [type=int_type, input_value=[1], input_type=list]",
        "JSONRPCRequest.id.str\n  Input should be a valid string [type=string_type, input_value=[1], input_type=list]",
        "JSONRPCRequest.method\n  Field required [type=missing, input_value={'jsonrpc': '1.0', 'id': [1], 'error': None}, input_type=dict]",
        "JSONRPCError.error\n  Input should be a valid dictionary or instance of ErrorData [type=model_type, input_value=None, input_type=NoneType]",
    ] {
        assert!(t.contains(line), "{line}\n{t}");
    }
    assert!(t.starts_with("14 validation errors for "), "{t}");
    let t = error_text(r#"{"jsonrpc": "2.0", "id": 1, "error": {"code": 1}}"#);
    assert!(t.contains("JSONRPCError.error.message\n  Field required [type=missing, input_value={'code': 1}, input_type=dict]"));
    let t = error_text(r#"{"jsonrpc": "2.0", "id": 1, "method": "m", "params": 5}"#);
    assert!(t.contains("JSONRPCRequest.params\n  Input should be a valid dictionary [type=dict_type, input_value=5, input_type=int]"));
    // One error alone is singular.
    let v = PyValue::None;
    let one = [LineError {
        loc: vec!["a", "b"],
        kind: ErrorType::Missing,
        input: &v,
    }];
    assert_eq!(
        to_string(&render(&one)).unwrap(),
        "1 validation error for union[JSONRPCRequest,JSONRPCNotification,JSONRPCResponse,JSONRPCError]\na.b\n  Field required [type=missing, input_value=None, input_type=NoneType]\n    For further information visit https://errors.pydantic.dev/2.14/v/missing"
    );
}

#[test]
fn the_input_is_cut_at_fifty_bytes_on_a_character_s_edge() {
    assert_eq!(truncated(&"a".repeat(50)), "a".repeat(50));
    assert_eq!(
        truncated(&"a".repeat(51)),
        format!("{}...{}", "a".repeat(25), "a".repeat(24))
    );
    // 'é' is two bytes: the head stops before the one straddling byte 25,
    // the tail starts after the one straddling its first byte.
    let s = format!("'{}'", "é".repeat(40));
    assert_eq!(
        truncated(&s),
        format!("'{}...{}'", "é".repeat(12), "é".repeat(11))
    );
    let s = format!("ab{}c", "😀".repeat(20));
    assert_eq!(
        truncated(&s),
        format!("ab{}...{}c", "😀".repeat(5), "😀".repeat(5))
    );
    assert_eq!(safe_repr(&value(r#""it's""#)), r#""it's""#);
    assert_eq!(safe_repr(&value("[1e20, -0.0, NaN]")), "[1e+20, -0.0, nan]");
    // A backslash doubled (the fixture holds none: see its generator).
    assert_eq!(safe_repr(&PyValue::Str(cps("a\\b"))), "'a\\\\b'");
}

#[test]
fn safe_repr_falls_back_where_repr_raises() {
    let huge = PyValue::Int("1".repeat(4301));
    assert_eq!(safe_repr(&huge), "<unprintable int object>");
    let inside = PyValue::List(vec![huge.clone()]);
    assert_eq!(safe_repr(&inside), "<unprintable list object>");
    let mut deep = PyValue::List(vec![]);
    for _ in 0..20_000 {
        deep = PyValue::List(vec![deep]);
    }
    assert_eq!(safe_repr(&deep), "<unprintable list object>");
    // Through the union too: nesting is not declined, and CPython 3.13's
    // repr gives up on it.
    let Err(Refused::Invalid(text)) = validate(&deep) else {
        panic!("a list is no message");
    };
    let text = to_string(&text).unwrap();
    assert!(text.contains("input_value=<unprintable list object>, input_type=list"));
}

#[test]
fn values_from_json_never_gives_are_declined() {
    let ok = value(r#"{"jsonrpc": "2.0", "method": "m"}"#);
    assert!(validate(&ok).is_ok());
    let with = |v: PyValue| {
        PyValue::Dict(vec![
            (PyValue::str("jsonrpc"), PyValue::str("2.0")),
            (PyValue::str("method"), PyValue::str("m")),
            (
                PyValue::str("params"),
                PyValue::Dict(vec![(PyValue::str("k"), v)]),
            ),
        ])
    };
    let declined = |v: &PyValue| matches!(validate(v), Err(Refused::NotPorted(_)));
    assert!(declined(&with(PyValue::Tuple(vec![]))));
    assert!(declined(&with(PyValue::Str(vec![0xD800]))));
    assert!(declined(&with(PyValue::Int("1".repeat(4301)))));
    assert!(!declined(&with(PyValue::Int("1".repeat(4300)))));
    assert!(!declined(&with(PyValue::Int(format!(
        "-{}",
        "1".repeat(4299)
    )))));
    assert!(declined(&with(PyValue::Int(format!(
        "-{}",
        "1".repeat(4300)
    )))));
    assert!(declined(&with(PyValue::List(vec![PyValue::Path(cps(
        "p"
    ))]))));
    let key = PyValue::Dict(vec![(PyValue::int(1), PyValue::None)]);
    assert!(declined(&with(key.clone())));
    assert_eq!(
        validate(&with(key)),
        Err(Refused::NotPorted("a key that is not a str"))
    );
    let key = PyValue::Dict(vec![(PyValue::Str(vec![0xDC00]), PyValue::None)]);
    assert!(declined(&with(key.clone())));
    // A surrogate key is named as a surrogate, not as a key of another type.
    assert_eq!(
        validate(&with(key)),
        Err(Refused::NotPorted("a lone surrogate"))
    );
    // A key given twice, which no Python dict holds: at the top, where the
    // last pair would otherwise be read, and nested, where the input's
    // repr and the dump would otherwise print both.
    let twice = PyValue::Dict(vec![
        (PyValue::str("jsonrpc"), PyValue::str("2.0")),
        (PyValue::str("x"), PyValue::int(1)),
        (PyValue::str("x"), PyValue::int(2)),
    ]);
    assert_eq!(
        validate(&twice),
        Err(Refused::NotPorted("a key given twice"))
    );
    let key = PyValue::Dict(vec![
        (PyValue::str("k"), PyValue::None),
        (PyValue::str("k"), PyValue::None),
    ]);
    assert_eq!(
        validate(&with(key)),
        Err(Refused::NotPorted("a key given twice"))
    );
    // The same key text in two dicts is no repeat.
    let apart = PyValue::Dict(vec![(
        PyValue::str("k"),
        PyValue::Dict(vec![(PyValue::str("k"), PyValue::None)]),
    )]);
    assert!(validate(&with(apart)).is_ok());
    // A code holding a lone surrogate is declined before the lax int reads it.
    let top = PyValue::Dict(vec![
        (PyValue::str("jsonrpc"), PyValue::str("2.0")),
        (PyValue::str("id"), PyValue::int(1)),
        (
            PyValue::str("error"),
            PyValue::Dict(vec![
                (PyValue::str("code"), PyValue::Str(vec![0xD800])),
                (PyValue::str("message"), PyValue::str("m")),
            ]),
        ),
    ]);
    assert_eq!(validate(&top), Err(Refused::NotPorted("a lone surrogate")));
    // A code point past U+10FFFF, which no Python str holds, is declined
    // too, in a value and in a key, and names itself before a surrogate
    // beside it; the code holding one never reaches the lax int.
    let past = |code: PyValue| {
        PyValue::Dict(vec![
            (PyValue::str("jsonrpc"), PyValue::str("2.0")),
            (PyValue::str("id"), PyValue::int(1)),
            (
                PyValue::str("error"),
                PyValue::Dict(vec![
                    (PyValue::str("code"), code),
                    (PyValue::str("message"), PyValue::str("m")),
                ]),
            ),
        ])
    };
    for text in [
        vec![0x110000],
        vec![0x31, 0xFFFF_FFFF],
        vec![0xD800, 0x110000],
    ] {
        assert_eq!(
            validate(&past(PyValue::Str(text))),
            Err(Refused::NotPorted("a code point past U+10FFFF"))
        );
    }
    assert!(validate(&past(PyValue::Str(vec![0x10FFFF])))
        .is_err_and(|e| matches!(e, Refused::Invalid(_))));
    let key = PyValue::Dict(vec![(PyValue::Str(vec![0x110000]), PyValue::None)]);
    assert!(declined(&with(key.clone())));
    assert_eq!(
        validate(&with(key)),
        Err(Refused::NotPorted("a code point past U+10FFFF"))
    );
}
