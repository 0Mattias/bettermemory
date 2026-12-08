//! Hostile input to the kernel: a tool value nested 100,000 deep (refused
//! at pydantic-core's depth of 255, never walked to the bottom), a tuple
//! key nested 1,000,000 deep (flattened without recursing), a text of
//! 10 MB, a dict of 100,000 keys that fold to one text, and 100,000
//! requests on one connection, each in time linear in its size; no panic
//! in debug or release.

mod timing;

use std::cell::RefCell;
use std::future::Future;
use std::task::{Context, Poll, Waker};

use bettermemory_core::mcp_call::{
    Arguments, Call, Connection, Invalid, Kernel, NoMiddleware, Params, Reply, Tools,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::forwarders::{SearchArgs, ShowArgs};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;

fn ready<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the kernel awaited"),
    }
}

struct Valid;

impl Params for Valid {
    fn validate(&self, _: &str, _: Option<&PyValue>) -> Result<(), Invalid> {
        Ok(())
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

struct Answer(RefCell<Option<PyValue>>);

impl Tools for Answer {
    fn call(&self, _: Call) -> Result<PyValue, Failure> {
        Ok(self.0.borrow_mut().take().expect("an answer"))
    }
}

fn call(tool: &str, value: PyValue) -> Reply {
    let mut conn = Connection {
        initialized: true,
        ..Connection::default()
    };
    let tools = Answer(RefCell::new(Some(value)));
    let kernel = Kernel {
        params: &Valid,
        arguments: &Args,
        tools: &tools,
        version: "v",
    };
    let params = PyValue::Dict(vec![(PyValue::str("name"), PyValue::str(tool))]);
    ready(kernel.request(
        &mut conn,
        &mut NoMiddleware,
        &cps("tools/call"),
        Some(&params),
    ))
}

fn first_text(reply: &Reply) -> PyStr {
    let Reply::Result(r) = reply else {
        panic!("{reply:?}")
    };
    match r.get("content") {
        Some(PyValue::List(blocks)) => match blocks[0].get("text") {
            Some(PyValue::Str(t)) => t.clone(),
            _ => panic!("a text"),
        },
        _ => panic!("content"),
    }
}

fn nested(depth: usize) -> PyValue {
    let mut v = PyValue::int(0);
    for _ in 0..depth {
        v = PyValue::List(vec![v]);
    }
    PyValue::Dict(vec![(PyValue::str("a"), v)])
}

#[test]
fn a_value_nested_100000_deep_is_a_crash_answered_at_once() {
    let reply = call("memory_show", nested(100_000));
    assert_eq!(first_text(&reply), cps("Error executing tool memory_show"));
    let reply = call("memory_search", PyValue::List(vec![nested(100_000)]));
    assert_eq!(
        first_text(&reply),
        cps("Error executing tool memory_search")
    );
    timing::grows_within(
        "deep: 10,000 and 100,000 levels",
        timing::TENFOLD,
        &mut || {
            let v = nested(10_000);
            timing::once(|| call("memory_show", v))
        },
        &mut || {
            let v = nested(100_000);
            timing::once(|| call("memory_show", v))
        },
    );
}

/// `{"m": {key: 1}}` with the key `((...(0,),...),)` nested `depth` deep.
fn deep_key(depth: usize) -> PyValue {
    let mut key = PyValue::int(0);
    for _ in 0..depth {
        key = PyValue::Tuple(vec![key]);
    }
    let inner = PyValue::Dict(vec![(key, PyValue::int(1))]);
    PyValue::Dict(vec![(PyValue::str("m"), inner)])
}

#[test]
fn a_tuple_key_nested_1000000_deep_is_flattened_without_recursing() {
    // pydantic-core flattens a tuple key at any depth (`"0"` here); its
    // own walk recurses, so the reference crashes long before this depth.
    let reply = call("memory_show", deep_key(1_000_000));
    assert_eq!(
        first_text(&reply),
        cps("{\n  \"m\": {\n    \"0\": 1\n  }\n}")
    );
    let Reply::Result(r) = &reply else {
        unreachable!()
    };
    let structured = r.get("structuredContent").and_then(|s| s.get("m"));
    assert_eq!(
        structured,
        Some(&PyValue::Dict(vec![(PyValue::str("0"), PyValue::int(1))]))
    );
    timing::grows_within(
        "deep key: 100,000 and 1,000,000 levels",
        timing::TENFOLD,
        &mut || {
            let v = deep_key(100_000);
            timing::once(|| call("memory_show", v))
        },
        &mut || {
            let v = deep_key(1_000_000);
            timing::once(|| call("memory_show", v))
        },
    );
}

fn text_of(n: usize) -> PyValue {
    let unit: Vec<u32> = cps("ab\"\\\n\u{e9}\u{1f600}\u{1}");
    let text: PyStr = unit.iter().copied().cycle().take(n).collect();
    PyValue::Dict(vec![(PyValue::str("t"), PyValue::Str(text))])
}

#[test]
fn a_text_of_10_mb_is_converted_in_linear_time() {
    let reply = call("memory_show", text_of(10_000_000));
    assert!(first_text(&reply).len() > 10_000_000);
    timing::grows_within(
        "text: 1 and 10 million code points",
        timing::TENFOLD,
        &mut || {
            let v = text_of(1_000_000);
            timing::once(|| call("memory_show", v))
        },
        &mut || {
            let v = text_of(10_000_000);
            timing::once(|| call("memory_show", v))
        },
    );
}

fn keys_of(n: usize) -> PyValue {
    let inner = (0..n)
        .map(|i| {
            let k = if i % 2 == 0 {
                PyValue::int(i as i128 / 2)
            } else {
                PyValue::str(&(i / 2).to_string())
            };
            (k, PyValue::int(i as i128))
        })
        .collect();
    PyValue::Dict(vec![(PyValue::str("m"), PyValue::Dict(inner))])
}

#[test]
fn a_dict_of_100000_keys_folds_in_linear_time() {
    let Reply::Result(r) = call("memory_show", keys_of(100_000)) else {
        panic!()
    };
    let Some(PyValue::Dict(m)) = r.get("structuredContent").and_then(|s| s.get("m")) else {
        panic!()
    };
    assert_eq!(m.len(), 50_000);
    timing::grows_within(
        "keys: 10,000 and 100,000",
        timing::TENFOLD,
        &mut || {
            let v = keys_of(10_000);
            timing::once(|| call("memory_show", v))
        },
        &mut || {
            let v = keys_of(100_000);
            timing::once(|| call("memory_show", v))
        },
    );
}

fn requests(n: usize) -> usize {
    let tools = Answer(RefCell::new(None));
    let kernel = Kernel {
        params: &Valid,
        arguments: &Args,
        tools: &tools,
        version: "v",
    };
    let mut conn = Connection::default();
    let mut answered = 0;
    for i in 0..n {
        let method = cps(if i % 3 == 0 { "ping" } else { "custom/method" });
        let reply = ready(kernel.request(&mut conn, &mut NoMiddleware, &method, None));
        answered += usize::from(matches!(reply, Reply::Result(_) | Reply::Error(_)));
        ready(kernel.notify(&mut conn, &mut NoMiddleware, &cps("notifications/x"), None));
    }
    answered
}

#[test]
fn requests_on_one_connection_take_linear_time() {
    assert_eq!(requests(100_000), 100_000);
    timing::grows_within(
        "requests: 10,000 and 100,000 on one connection",
        timing::TENFOLD,
        &mut || timing::once(|| requests(10_000)),
        &mut || timing::once(|| requests(100_000)),
    );
}
