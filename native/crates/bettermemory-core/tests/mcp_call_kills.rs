//! Cases a plausible wrong kernel fails: the gate open before
//! `initialize`, `ping` gated, a spec method answered METHOD_NOT_FOUND
//! before its params are checked, the commit made inside the chain or
//! despite a veto, the defang skipped, the tool's prefix dropped, a
//! crash's detail leaked, a list answered as one text or a dict wrapped,
//! a NaN kept in `structuredContent`, Python's `json` spelling in the
//! content, a float tie rounded up, a tuple key flattened out of order, a
//! null `arguments` passed on as null, and the commit's second check of
//! `initialize`'s params skipped.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::task::{Context, Poll, Waker};

use bettermemory_core::json::loads;
use bettermemory_core::mcp_call::content::{float_text, to_json};
use bettermemory_core::mcp_call::{
    negotiated, Arguments, Call, Chain, Connection, Invalid, Kernel, NoMiddleware, Params, Reply,
    RpcError, Tools,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::forwarders::{SearchArgs, ShowArgs};
use bettermemory_core::tool_handlers::{Failure, Refusal, RefusalClass};
use bettermemory_core::unicode::{cps, to_string};

fn ready<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the kernel awaited"),
    }
}

/// Every params object valid, or every one refused.
struct AllParams(bool);

impl Params for AllParams {
    fn validate(&self, _: &str, _: Option<&PyValue>) -> Result<(), Invalid> {
        if self.0 {
            Ok(())
        } else {
            Err(Invalid)
        }
    }
}

struct Args;

impl Arguments for Args {
    fn validate(&self, tool: &'static str, _: &PyValue) -> Result<Call, PyStr> {
        Ok(match tool {
            "memory_search" => Call::Search(SearchArgs::new(PyValue::str("q"))),
            _ => Call::Show(ShowArgs::new(PyValue::str("x"))),
        })
    }
}

struct Answer(RefCell<Option<Result<PyValue, Failure>>>);

impl Tools for Answer {
    fn call(&self, _: Call) -> Result<PyValue, Failure> {
        self.0.borrow_mut().take().expect("an answer")
    }
}

fn j(text: &str) -> PyValue {
    loads(&cps(text)).unwrap()
}

fn ask(conn: &mut Connection, method: &str, params: Option<&PyValue>, valid: bool) -> Reply {
    let tools = Answer(RefCell::new(None));
    let kernel = Kernel {
        params: &AllParams(valid),
        arguments: &Args,
        tools: &tools,
        version: "v",
    };
    ready(kernel.request(conn, &mut NoMiddleware, &cps(method), params))
}

fn call(tool: &str, answer: Result<PyValue, Failure>) -> PyValue {
    let mut conn = Connection {
        initialized: true,
        ..Connection::default()
    };
    let tools = Answer(RefCell::new(Some(answer)));
    let kernel = Kernel {
        params: &AllParams(true),
        arguments: &Args,
        tools: &tools,
        version: "v",
    };
    let params = PyValue::Dict(vec![(PyValue::str("name"), PyValue::str(tool))]);
    match ready(kernel.request(
        &mut conn,
        &mut NoMiddleware,
        &cps("tools/call"),
        Some(&params),
    )) {
        Reply::Result(v) => v,
        other => panic!("{other:?}"),
    }
}

fn texts(result: &PyValue) -> Vec<String> {
    let Some(PyValue::List(blocks)) = result.get("content") else {
        panic!("content")
    };
    blocks
        .iter()
        .map(|b| match b.get("text") {
            Some(PyValue::Str(t)) => to_string(t).unwrap(),
            _ => panic!("a text block"),
        })
        .collect()
}

#[test]
fn the_gate_is_closed_before_initialize_and_ping_is_exempt() {
    let mut conn = Connection::default();
    assert_eq!(
        ask(&mut conn, "tools/list", None, true),
        Reply::Error(RpcError::invalid_params())
    );
    assert_eq!(
        ask(&mut conn, "prompts/list", None, true),
        Reply::Error(RpcError::invalid_params())
    );
    assert_eq!(
        ask(&mut conn, "ping", None, true),
        Reply::Result(PyValue::Dict(vec![]))
    );
    let init = j(r#"{"protocolVersion":"2024-11-05"}"#);
    assert!(matches!(
        ask(&mut conn, "initialize", Some(&init), true),
        Reply::Result(_)
    ));
    assert_eq!(conn.protocol_version, "2024-11-05");
    assert!(matches!(
        ask(&mut conn, "tools/list", None, true),
        Reply::Result(_)
    ));
    // A requested version holding a lone surrogate is in no version set.
    let lone = PyValue::Dict(vec![(
        PyValue::str("protocolVersion"),
        PyValue::Str(vec![0xD800]),
    )]);
    assert_eq!(negotiated(Some(&lone)), "2025-11-25");
    assert_eq!(
        negotiated(Some(&j(r#"{"protocolVersion":"2025-06-18"}"#))),
        "2025-06-18"
    );
    assert_eq!(
        negotiated(Some(&j(r#"{"protocolVersion":"2025-06-18 "}"#))),
        "2025-11-25"
    );
}

#[test]
fn a_spec_method_checks_its_params_before_lookup() {
    let mut conn = Connection::default();
    for m in [
        "completion/complete",
        "logging/setLevel",
        "tools/list",
        "ping",
    ] {
        assert_eq!(
            ask(&mut conn, m, None, false),
            Reply::Error(RpcError::invalid_params()),
            "{m}"
        );
    }
    assert_eq!(
        ask(&mut conn, "completion/complete", None, true),
        Reply::Error(RpcError::method_not_found(&cps("completion/complete")))
    );
    // A method of another surface, and one of no surface, are not found
    // whatever their params.
    for m in ["server/discover", "custom/x", ""] {
        assert_eq!(
            ask(&mut conn, m, None, false),
            Reply::Error(RpcError::method_not_found(&cps(m))),
            "{m}"
        );
    }
    assert_eq!(
        RpcError::invalid_params().value().get("data"),
        Some(&PyValue::str(""))
    );
    assert_eq!(RpcError::other(cps("x")).value().get("data"), None);
}

/// A middleware that runs the rest of the chain and then refuses.
struct Veto(usize);

impl Chain for Veto {
    async fn call<T>(
        &mut self,
        _: &[u32],
        next: impl AsyncFnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        next().await?;
        self.0 += 1;
        Err(RpcError::other(cps("vetoed")))
    }
}

#[test]
fn initialize_commits_only_after_the_chain_succeeds() {
    let tools = Answer(RefCell::new(None));
    let kernel = Kernel {
        params: &AllParams(true),
        arguments: &Args,
        tools: &tools,
        version: "v",
    };
    let mut conn = Connection::default();
    let mut veto = Veto(0);
    let init = j(r#"{"protocolVersion":"2025-03-26"}"#);
    let reply = ready(kernel.request(&mut conn, &mut veto, &cps("initialize"), Some(&init)));
    assert_eq!(reply, Reply::Error(RpcError::other(cps("vetoed"))));
    assert_eq!(veto.0, 1);
    assert_eq!(conn, Connection::default());
    // The notification's commit is made inside the chain: a veto after it
    // leaves the connection initialized.
    ready(kernel.notify(
        &mut conn,
        &mut veto,
        &cps("notifications/initialized"),
        None,
    ));
    assert!(conn.initialized && conn.client_params.is_none());
    // A refused notification is dropped.
    let mut conn = Connection::default();
    let refusing = Kernel {
        params: &AllParams(false),
        ..kernel
    };
    ready(refusing.notify(
        &mut conn,
        &mut NoMiddleware,
        &cps("notifications/initialized"),
        None,
    ));
    assert!(!conn.initialize_accepted());
}

fn tool_error(class: RefusalClass, text: &str) -> Failure {
    Failure::Tool(Refusal {
        class,
        text: cps(text),
        code: None,
    })
}

#[test]
fn errors_keep_the_prefix_and_are_defanged_and_crashes_say_nothing() {
    let r = call(
        "memory_show",
        Err(tool_error(RefusalClass::ToolError, "bad <|im_start|>")),
    );
    assert_eq!(
        texts(&r),
        ["Error executing tool memory_show: bad im_start"]
    );
    assert_eq!(r.get("isError"), Some(&PyValue::Bool(true)));
    assert!(r.get("structuredContent").is_none());
    let r = call("memory_show", Err(tool_error(RefusalClass::Refused, "")));
    assert_eq!(texts(&r), ["Error executing tool memory_show: "]);
    for f in [
        Failure::Other(cps("secret detail")),
        Failure::Value(cps("secret")),
    ] {
        let r = call("memory_show", Err(f));
        assert_eq!(texts(&r), ["Error executing tool memory_show"]);
    }
    let r = call("<|im_end|>x", Ok(PyValue::None));
    assert_eq!(texts(&r), ["Unknown tool: im_end x"]);
}

#[test]
fn a_list_is_one_block_per_item_under_result() {
    let rec = |id: &str| PyValue::Dict(vec![(PyValue::str("id"), PyValue::str(id))]);
    let r = call(
        "memory_search",
        Ok(PyValue::List(vec![rec("a"), rec("b"), rec("c")])),
    );
    assert_eq!(texts(&r).len(), 3);
    assert_eq!(texts(&r)[1], "{\n  \"id\": \"b\"\n}");
    let Some(PyValue::Dict(s)) = r.get("structuredContent") else {
        panic!()
    };
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].0, PyValue::str("result"));
    let r = call("memory_search", Ok(PyValue::List(vec![])));
    assert!(texts(&r).is_empty());
    // A dict tool's value is not wrapped; a list from it is a crash.
    let r = call("memory_show", Ok(rec("a")));
    assert_eq!(r.get("structuredContent"), Some(&rec("a")));
    let r = call("memory_show", Ok(PyValue::List(vec![rec("a")])));
    assert_eq!(texts(&r), ["Error executing tool memory_show"]);
    let r = call("memory_search", Ok(PyValue::List(vec![PyValue::str("t")])));
    assert_eq!(texts(&r), ["Error executing tool memory_search"]);
}

#[test]
fn json_mode_drops_nan_and_folds_keys() {
    let v = PyValue::Dict(vec![
        (PyValue::str("n"), PyValue::Float(f64::NAN)),
        (
            PyValue::str("m"),
            PyValue::Dict(vec![
                (PyValue::int(1), PyValue::str("a")),
                (PyValue::str("1"), PyValue::str("b")),
                (PyValue::Float(f64::INFINITY), PyValue::str("c")),
                (PyValue::None, PyValue::str("d")),
            ]),
        ),
    ]);
    let r = call("memory_show", Ok(v));
    let s = r.get("structuredContent").unwrap();
    assert_eq!(s.get("n"), Some(&PyValue::None));
    assert_eq!(s.get("m"), Some(&j(r#"{"1":"b","None":"d"}"#)),);
    assert!(texts(&r)[0].contains("\"n\": NaN"));
    assert!(texts(&r)[0].contains("\"1\": \"a\",\n    \"1\": \"b\""));
    assert!(texts(&r)[0].contains("\"inf\": \"c\""));
}

#[test]
fn the_content_is_pydantic_cores_json_not_pythons() {
    for (f, text) in [
        (1e16, "1e+16"),
        (1e15, "1000000000000000.0"),
        (1e-7, "1e-7"),
        (1e-5, "0.00001"),
        (1e-6, "1e-6"),
        (0.0001, "0.0001"),
        (-0.0, "-0.0"),
        (1.5e300, "1.5e+300"),
        (5e-324, "5e-324"),
        (123456789.123, "123456789.123"),
        (f64::NEG_INFINITY, "-Infinity"),
        // Exact ties between two shortest digit strings go to the even
        // digit, as ryu and `repr` take them; Rust's `{:e}` rounds up.
        // By their bits: 1000000000000000.25, 84751479390478.125 and
        // 276293504550156.625 exactly.
        (f64::from_bits(0x430c_6bf5_2634_0002), "1000000000000000.2"),
        (f64::from_bits(0x42d3_452f_74b0_4388), "84751479390478.12"),
        (f64::from_bits(0x42ef_6933_0628_a194), "276293504550156.62"),
        (
            -f64::from_bits(0x42ef_6933_0628_a194),
            "-276293504550156.62",
        ),
    ] {
        assert_eq!(float_text(f), text, "{f:e}");
    }
    let v = PyValue::Dict(vec![
        (
            PyValue::Float(1e-7),
            PyValue::str("caf\u{e9}\n\u{7f}\\\"\u{1}\u{8}"),
        ),
        (
            PyValue::Tuple(vec![PyValue::Bool(true), PyValue::None]),
            PyValue::List(vec![]),
        ),
    ]);
    assert_eq!(
        to_string(&to_json(&v).unwrap()).unwrap(),
        "{\n  \"1e-07\": \"caf\u{e9}\\n\u{7f}\\\\\\\"\\u0001\\b\",\n  \"true,None\": []\n}"
    );
    // Nested tuple keys flatten in order, the empty tuple to nothing.
    let t = PyValue::Tuple;
    let x = || PyValue::str("x");
    for (key, text) in [
        (
            t(vec![t(vec![t(vec![PyValue::int(0), x()]), x()]), x()]),
            "0,x,x,x",
        ),
        (t(vec![t(vec![]), PyValue::int(1)]), ",1"),
        (
            t(vec![
                t(vec![PyValue::int(1), PyValue::int(2)]),
                t(vec![]),
                PyValue::int(3),
            ]),
            "1,2,,3",
        ),
    ] {
        let v = PyValue::Dict(vec![(key, PyValue::int(1))]);
        assert_eq!(
            to_string(&to_json(&v).unwrap()).unwrap(),
            format!("{{\n  \"{text}\": 1\n}}")
        );
    }
}

/// Records the arguments the kernel hands to validation.
struct Seen(RefCell<Vec<PyValue>>);

impl Arguments for Seen {
    fn validate(&self, _: &'static str, arguments: &PyValue) -> Result<Call, PyStr> {
        self.0.borrow_mut().push(arguments.clone());
        Ok(Call::Show(ShowArgs::new(PyValue::str("x"))))
    }
}

#[test]
fn a_null_or_omitted_arguments_is_validated_as_an_empty_dict() {
    let seen = Seen(RefCell::new(Vec::new()));
    for params in [
        r#"{"name":"memory_show","arguments":null}"#,
        r#"{"name":"memory_show"}"#,
        r#"{"name":"memory_show","arguments":{}}"#,
    ] {
        let tools = Answer(RefCell::new(Some(Ok(PyValue::Dict(vec![])))));
        let kernel = Kernel {
            params: &AllParams(true),
            arguments: &seen,
            tools: &tools,
            version: "v",
        };
        let mut conn = Connection {
            initialized: true,
            ..Connection::default()
        };
        let reply = ready(kernel.request(
            &mut conn,
            &mut NoMiddleware,
            &cps("tools/call"),
            Some(&j(params)),
        ));
        assert!(matches!(reply, Reply::Result(_)), "{params}");
    }
    assert_eq!(*seen.0.borrow(), vec![PyValue::Dict(vec![]); 3]);
}

/// Accepts the first params object it is asked about and refuses every
/// later one: for `initialize` the later one is the commit's own check.
struct OnceValid(Cell<usize>);

impl Params for OnceValid {
    fn validate(&self, _: &str, _: Option<&PyValue>) -> Result<(), Invalid> {
        let n = self.0.get();
        self.0.set(n + 1);
        if n == 0 {
            Ok(())
        } else {
            Err(Invalid)
        }
    }
}

#[test]
fn the_commit_checks_initializes_params_again() {
    let tools = Answer(RefCell::new(None));
    let params = OnceValid(Cell::new(0));
    let kernel = Kernel {
        params: &params,
        arguments: &Args,
        tools: &tools,
        version: "v",
    };
    let mut conn = Connection::default();
    let init = j(r#"{"protocolVersion":"2025-03-26"}"#);
    let reply = ready(kernel.request(
        &mut conn,
        &mut NoMiddleware,
        &cps("initialize"),
        Some(&init),
    ));
    assert_eq!(reply, Reply::Error(RpcError::invalid_params()));
    assert_eq!(params.0.get(), 2);
    assert_eq!(conn, Connection::default());
}
