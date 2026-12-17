//! Cases a plausible wrong params model answers wrongly: a strict type
//! taken for pydantic's lax one, a missing `clientInfo.version` accepted,
//! extra keys refused, null taken for a missing key, the handler's model
//! skipped, params that are absent validated on the surface as if they
//! were `{}`, field names read where only aliases count, the bounds of
//! the lax readings, and the `FileUrl` host rules.

use bettermemory_core::json::loads;
use bettermemory_core::mcp_call::{
    Arguments, Call, Connection, Invalid, Judged, Kernel, NoMiddleware, Params, Reply, RpcError,
    Tools,
};
use bettermemory_core::mcp_params::{handler, surface, verdict, SdkParams, Verdict, IDNA_DECLINE};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;

use Verdict::{NotPorted, Refused, Valid};

fn p(text: &str) -> PyValue {
    loads(&cps(text)).unwrap()
}

fn v(method: &str, text: &str) -> Verdict {
    verdict(method, Some(&p(text)))
}

const INIT: &str =
    r#""protocolVersion":"v","capabilities":{},"clientInfo":{"name":"c","version":"1"}"#;

fn init(extra: &str) -> String {
    format!("{{{INIT}{extra}}}")
}

fn ttl(value: &str) -> Verdict {
    v(
        "tools/call",
        &format!(r#"{{"name":"t","task":{{"ttl":{value}}}}}"#),
    )
}

fn progress(value: &str) -> Verdict {
    v(
        "notifications/progress",
        &format!(r#"{{"progressToken":"t","progress":{value}}}"#),
    )
}

fn list_changed(value: &str) -> Verdict {
    v(
        "initialize",
        &format!(
            r#"{{"protocolVersion":"v","capabilities":{{"roots":{{"listChanged":{value}}}}},"clientInfo":{{"name":"c","version":"1"}}}}"#
        ),
    )
}

fn root(uri: &str) -> Verdict {
    v(
        "resources/read",
        &format!(r#"{{"uri":"u","inputResponses":{{"k":{{"roots":[{{"uri":{uri}}}]}}}}}}"#),
    )
}

#[test]
fn lax_not_strict() {
    // A strict int refuses a numeric text, a float with no fraction and a
    // bool; pydantic's lax int takes them.
    for value in [
        r#""5""#,
        r#"" 5 ""#,
        r#""1_000""#,
        r#""5.00""#,
        "5.0",
        "true",
        "-0.0",
    ] {
        assert_eq!(ttl(value), Valid, "{value}");
    }
    // A str is never coerced from a number, in lax mode too.
    assert_eq!(v("tools/call", r#"{"name":5}"#), Refused);
    assert_eq!(
        v(
            "initialize",
            r#"{"protocolVersion":1,"capabilities":{},"clientInfo":{"name":"c","version":"1"}}"#
        ),
        Refused
    );
    // A lax bool takes the words and 0 or 1, no other number.
    for value in ["0", "1", "1.0", r#""yes""#, r#""oN""#, r#""F""#] {
        assert_eq!(list_changed(value), Valid, "{value}");
    }
    for value in ["2", "0.5", r#""1.0""#, r#"" true""#, r#""tru""#] {
        assert_eq!(list_changed(value), Refused, "{value}");
    }
    // A lax float reads texts as Rust's parser does, and an int.
    for value in [r#""1.""#, r#""Infinity""#, r#""1_e5""#, "1", "true", "NaN"] {
        assert_eq!(progress(value), Valid, "{value}");
    }
    for value in [
        r#""1e""#,
        r#""0x1""#,
        r#"" 1_0 ""#,
        r#""_1""#,
        r#""\uff11""#,
    ] {
        assert_eq!(progress(value), Refused, "{value}");
    }
}

#[test]
fn the_int_bounds() {
    // A float is an int only strictly inside i64's range.
    assert_eq!(ttl("9223372036854774784.0"), Valid);
    assert_eq!(ttl("9223372036854775808.0"), Refused);
    assert_eq!(ttl("-9223372036854775808.0"), Refused);
    assert_eq!(ttl("5.5"), Refused);
    assert_eq!(ttl("NaN"), Refused);
    // A text: at most 4,300 characters once `+`, underscores and leading
    // zeros are gone, a `-` counted; any int itself is taken.
    let nines = |n: usize| "9".repeat(n);
    assert_eq!(ttl(&format!(r#""{}""#, nines(4300))), Valid);
    assert_eq!(ttl(&format!(r#""{}""#, nines(4301))), Refused);
    assert_eq!(ttl(&format!(r#""+{}""#, nines(4300))), Valid);
    assert_eq!(ttl(&format!(r#""-{}""#, nines(4300))), Refused);
    assert_eq!(
        ttl(&format!(r#""{}{}""#, "0".repeat(9000), nines(4300))),
        Valid
    );
    assert_eq!(ttl(&format!(r#""{}.000""#, nines(4300))), Valid);
    // json.loads reads at most 4,300 digits; the model takes any int.
    assert_eq!(ttl(&nines(4300)), Valid);
    // Python's rule for underscores, not a looser one.
    for text in [
        "1__0", "_1", "1_", "+_1", "1_.0", "5.0_0", "5.", ".0", "1e3", "0x10",
    ] {
        assert_eq!(ttl(&format!(r#""{text}""#)), Refused, "{text}");
    }
    // Rust's whitespace, not Python's.
    assert_eq!(ttl(r#""5\u2003""#), Valid);
    assert_eq!(ttl(r#""5\u001c""#), Refused);
    // An int too large for a float is no float.
    let big = format!("1{}", "0".repeat(400));
    assert_eq!(progress(&big), Refused);
    assert_eq!(progress(&format!(r#""{big}""#)), Valid);
}

#[test]
fn client_info_needs_its_version() {
    let text = r#"{"protocolVersion":"v","capabilities":{},"clientInfo":{"name":"c"}}"#;
    assert_eq!(v("initialize", text), Refused);
    assert_eq!(surface("initialize", Some(&p(text))), Some(Refused));
    assert_eq!(handler("initialize", Some(&p(text))), Some(Refused));
}

#[test]
fn extra_keys_pass() {
    assert_eq!(
        v("initialize", &init(r#","extra":[1],"_meta":{"x":1}"#)),
        Valid
    );
    assert_eq!(v("tools/call", r#"{"name":"t","zzz":{}}"#), Valid);
    assert_eq!(v("notifications/initialized", r#"{"x":1}"#), Valid);
    assert_eq!(
        v(
            "initialize",
            &init(r#","capabilities":{"zzz":1,"roots":{"x":2}}"#)
        ),
        Valid
    );
}

#[test]
fn null_is_not_missing() {
    // Missing takes the default; null is a value the type must take.
    assert_eq!(
        v(
            "notifications/progress",
            r#"{"progressToken":"t","progress":1,"total":null}"#
        ),
        Valid
    );
    assert_eq!(
        v(
            "notifications/progress",
            r#"{"progressToken":"t","progress":null}"#
        ),
        Refused
    );
    assert_eq!(
        v(
            "notifications/progress",
            r#"{"progressToken":null,"progress":1}"#
        ),
        Refused
    );
    let message = |content: &str| {
        v(
            "tools/call",
            &format!(
                r#"{{"name":"t","inputResponses":{{"k":{{"role":"user","model":"m","content":{content}}}}}}}"#
            ),
        )
    };
    assert_eq!(message(r#"{"text":"t"}"#), Valid);
    assert_eq!(message(r#"{"type":null,"text":"t"}"#), Refused);
    // The handler's `_meta.progressToken` takes no None; the surface's does.
    let meta = p(r#"{"_meta":{"progressToken":null}}"#);
    assert_eq!(surface("ping", Some(&meta)), Some(Valid));
    assert_eq!(handler("ping", Some(&meta)), Some(Refused));
}

#[test]
fn the_handler_side_counts() {
    // Only the handler's model reads these: each is -32602 all the same.
    for (method, text) in [
        ("ping", r#"{"_meta":{"progressToken":null}}"#),
        ("tools/call", r#"{"name":"t","requestState":1}"#),
        ("tools/call", r#"{"name":"t","inputResponses":{"k":{}}}"#),
        ("prompts/get", r#"{"name":"p","inputResponses":[]}"#),
        ("resources/read", r#"{"uri":"u","requestState":[]}"#),
        (
            "initialize",
            &init(r#","capabilities":{"extensions":{"e":1}}"#),
        ),
    ] {
        let params = p(text);
        assert_eq!(
            surface(method, Some(&params)),
            Some(Valid),
            "{method} {text}"
        );
        assert_eq!(
            handler(method, Some(&params)),
            Some(Refused),
            "{method} {text}"
        );
        assert_eq!(SdkParams.validate(method, Some(&params)), Err(Invalid));
    }
    // A method no handler serves answers on the surface alone.
    assert_eq!(handler("logging/setLevel", None), None);
    assert_eq!(handler("notifications/initialized", None), None);
}

#[test]
fn absent_params() {
    // The surface omits absent params: required ones are refused, optional
    // ones pass; the handler then reads `{}`.
    for method in [
        "ping",
        "tools/list",
        "prompts/list",
        "notifications/initialized",
    ] {
        assert_eq!(verdict(method, None), Valid, "{method}");
        assert_eq!(verdict(method, Some(&PyValue::None)), Valid, "{method}");
    }
    for method in [
        "initialize",
        "tools/call",
        "prompts/get",
        "logging/setLevel",
        "notifications/progress",
    ] {
        assert_eq!(surface(method, None), Some(Refused), "{method}");
    }
    assert_eq!(handler("initialize", None), Some(Refused));
    assert_eq!(handler("tools/list", None), Some(Valid));
    // `{}` is not absent on the surface.
    assert_eq!(surface("notifications/cancelled", None), Some(Refused));
    assert_eq!(
        surface("notifications/cancelled", Some(&p("{}"))),
        Some(Valid)
    );
    // Params that are no object are refused everywhere.
    for method in ["ping", "tools/list", "notifications/initialized"] {
        assert_eq!(verdict(method, Some(&p("[]"))), Refused, "{method}");
    }
}

#[test]
fn aliases_only() {
    let snake =
        r#"{"protocol_version":"v","capabilities":{},"client_info":{"name":"c","version":"1"}}"#;
    assert_eq!(v("initialize", snake), Refused);
    assert_eq!(v("notifications/cancelled", r#"{"request_id":[]}"#), Valid);
    assert_eq!(v("notifications/cancelled", r#"{"requestId":[]}"#), Refused);
    // The handler's `TypedDict` reads `progressToken`, not `progress_token`.
    assert_eq!(v("ping", r#"{"_meta":{"progress_token":null}}"#), Valid);
}

#[test]
fn the_unions() {
    let complete = |r: &str| {
        v(
            "completion/complete",
            &format!(r#"{{"ref":{r},"argument":{{"name":"a","value":"v"}}}}"#),
        )
    };
    assert_eq!(complete(r#"{"type":"ref/prompt","name":"p"}"#), Valid);
    assert_eq!(complete(r#"{"type":"ref/resource","uri":"u"}"#), Valid);
    assert_eq!(complete(r#"{"type":"ref/prompt","uri":"u"}"#), Refused);
    assert_eq!(complete(r#"{"name":"p","uri":"u"}"#), Refused);
    assert_eq!(v("logging/setLevel", r#"{"level":"INFO"}"#), Refused);
    // An elicitation's values: a text, a number, a bool, a list of texts.
    let content = |value: &str| {
        v(
            "tools/call",
            &format!(
                r#"{{"name":"t","inputResponses":{{"k":{{"action":"accept","content":{{"v":{value}}}}}}}}}"#
            ),
        )
    };
    for value in [r#""s""#, "1", "1.5", "true", "null", r#"["x"]"#] {
        assert_eq!(content(value), Valid, "{value}");
    }
    for value in ["[1]", "{}", r#"["x",null]"#] {
        assert_eq!(content(value), Refused, "{value}");
    }
    // The bounds of `priority`.
    let priority = |value: &str| {
        v(
            "tools/call",
            &format!(
                r#"{{"name":"t","inputResponses":{{"k":{{"role":"user","model":"m","content":{{"text":"t","annotations":{{"priority":{value}}}}}}}}}}}"#
            ),
        )
    };
    for value in ["0", "1", "-0.0", r#""0.5""#, "true"] {
        assert_eq!(priority(value), Valid, "{value}");
    }
    for value in ["NaN", "1.0000000000000002", "-1e-300", "Infinity"] {
        assert_eq!(priority(value), Refused, "{value}");
    }
}

#[test]
fn file_urls() {
    for uri in [
        r#""file:///x""#,
        r#""FILE:x""#,
        r#""file://localhost/x""#,
        r#""file://c:/x""#,
        r#""file://C|/x""#,
        r#""file://[::1]/""#,
        r#""file://[::ffff:1.2.3.4]/""#,
        r#""file://[1:2:3:4:5:6:7::]/""#,
        r#""file://0x7f.1/""#,
        r#""file://1.a/""#,
        r#""file://a%41/""#,
        r#""file://a_b/""#,
        r#""  fi\tle:///x  ""#,
    ] {
        assert_eq!(root(uri), Valid, "{uri}");
    }
    for uri in [
        r#""http://x/""#,
        r#""x""#,
        r#""""#,
        r#""file://a b/""#,
        r#""file://a%20b/""#,
        r#""file://a:80/""#,
        r#""file://[::1/""#,
        r#""file://[1::2::3]/""#,
        r#""file://[::1.02.3.4]/""#,
        r#""file://1.2.3.256/""#,
        r#""file://a.1/""#,
        r#""file://a.0x/""#,
        r#""file://4294967296/""#,
        r#""file://a%ff/""#,
        r#""file://\ud800/""#,
        "1",
    ] {
        assert_eq!(root(uri), Refused, "{uri}");
    }
    // A host past ASCII or a punycode label needs UTS 46: declined; the
    // kernel's `Params` judges it declined, and `validate` refuses it.
    for uri in [
        r#""file://\u00f1/""#,
        r#""file://xn--nxa/""#,
        r#""file://%c3%b1/""#,
    ] {
        assert_eq!(root(uri), NotPorted, "{uri}");
    }
    // A forbidden code point refuses before IDNA would run.
    assert_eq!(root(r#""file://\u00f1<x/""#), Refused);
    let declined = p(r#"{"uri":"u","inputResponses":{"k":{"roots":[{"uri":"file://\u00f1/"}]}}}"#);
    assert_eq!(
        SdkParams.validate("resources/read", Some(&declined)),
        Err(Invalid)
    );
    assert_eq!(
        SdkParams.judge("resources/read", Some(&declined)),
        Judged::NotPorted(IDNA_DECLINE)
    );
    // Another member of the union that accepts is enough.
    assert_eq!(
        v(
            "resources/read",
            r#"{"uri":"u","inputResponses":{"k":{"action":"accept","roots":[{"uri":"file://\u00f1/"}]}}}"#
        ),
        Valid
    );
}

fn ready<F: std::future::Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the kernel awaited"),
    }
}

/// No call reaches the tools in these cases.
struct Unused;

impl Arguments for Unused {
    fn validate(&self, tool: &'static str, _: &PyValue) -> Result<Call, PyStr> {
        panic!("arguments of {tool} validated")
    }
}

impl Tools for Unused {
    fn call(&self, _: Call) -> Result<PyValue, Failure> {
        panic!("a tool called")
    }
}

fn ask(params: &dyn Params, open: bool, method: &str, given: &PyValue) -> Reply {
    let mut conn = Connection {
        initialized: open,
        ..Connection::default()
    };
    let kernel = Kernel {
        params,
        arguments: &Unused,
        tools: &Unused,
        version: "v",
    };
    ready(kernel.request(&mut conn, &mut NoMiddleware, &cps(method), Some(given)))
}

#[test]
fn a_declined_root_reaches_the_wire_as_a_decline() {
    // The reference answers a result where the port cannot judge the
    // host; a refusal on the way (the surface, the gate) still answers
    // -32602 first.
    let root = r#"{"roots":[{"uri":"file://\u00f1/"}]}"#;
    let call = p(&format!(
        r#"{{"name":"t","inputResponses":{{"k":{root}}}}}"#
    ));
    let invalid = Reply::Error(RpcError::invalid_params());
    assert_eq!(
        ask(&SdkParams, true, "tools/call", &call),
        Reply::NotPorted(IDNA_DECLINE)
    );
    assert_eq!(ask(&SdkParams, false, "tools/call", &call), invalid);
    let nameless = p(&format!(r#"{{"inputResponses":{{"k":{root}}}}}"#));
    assert_eq!(ask(&SdkParams, true, "tools/call", &nameless), invalid);
    let refused = p(&format!(
        r#"{{"name":"t","task":{{"ttl":"x"}},"inputResponses":{{"k":{root}}}}}"#
    ));
    assert_eq!(ask(&SdkParams, true, "tools/call", &refused), invalid);
}

/// Every params object declined.
struct Declines;

impl Params for Declines {
    fn validate(&self, _: &str, _: Option<&PyValue>) -> Result<(), Invalid> {
        Err(Invalid)
    }

    fn judge(&self, _: &str, _: Option<&PyValue>) -> Judged {
        Judged::NotPorted("declines")
    }
}

#[test]
fn the_kernel_declines_where_the_handler_would_validate() {
    let empty = PyValue::Dict(vec![]);
    let declined = Reply::NotPorted("declines");
    assert_eq!(ask(&Declines, false, "initialize", &empty), declined);
    assert_eq!(ask(&Declines, false, "ping", &empty), declined);
    assert_eq!(ask(&Declines, true, "tools/list", &empty), declined);
    // Lookup and the gate answer before the decline.
    assert_eq!(
        ask(&Declines, true, "logging/setLevel", &empty),
        Reply::Error(RpcError::method_not_found(&cps("logging/setLevel")))
    );
    assert_eq!(
        ask(&Declines, false, "tools/list", &empty),
        Reply::Error(RpcError::invalid_params())
    );
    // A declined `notifications/initialized` does not open the gate.
    let mut conn = Connection::default();
    let kernel = Kernel {
        params: &Declines,
        arguments: &Unused,
        tools: &Unused,
        version: "v",
    };
    ready(kernel.notify(
        &mut conn,
        &mut NoMiddleware,
        &cps("notifications/initialized"),
        None,
    ));
    assert!(!conn.initialized);
}

#[test]
fn the_lax_int_strips_leading_zeros_as_pydantic_core_does() {
    // `strip_leading_zeros`: a leading 0 and the run of 0 and _ after it
    // go, and what follows, a `-` included, is read again.
    for text in [
        "0-1", "0__1", "0_-1", "+0-1", "-0__1", "0-1.0", "0__43", "0-_1", "0_-_1", "00__1", "0__0",
        "0-0", "0_0.00", "-0", "+00",
    ] {
        assert_eq!(ttl(&format!(r#""{text}""#)), Valid, "{text}");
    }
    for text in [
        "0__", "0-", "1__2", "0__1__2", "0__1_", "0+1", "-0-1", "0-01", "0-00", "+-1", "-_1",
        "0-__1", "0_.0", "0__.0", "0.", "0-.0", "--1", "0-+1", "0-1_",
    ] {
        assert_eq!(ttl(&format!(r#""{text}""#)), Refused, "{text}");
    }
    // The count after the strip: a `-` it reads counts.
    let nines = "9".repeat(4300);
    assert_eq!(ttl(&format!(r#""0-{}""#, &nines[1..])), Valid);
    assert_eq!(ttl(&format!(r#""0-{nines}""#)), Refused);
    assert_eq!(ttl(&format!(r#""0__{nines}.0""#)), Valid);
}
