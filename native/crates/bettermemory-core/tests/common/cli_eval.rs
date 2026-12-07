//! `bettermemory eval` as `gen_cli_eval` runs it: the product parser over
//! `eval` and an argv, then the flag checks and the window plan with the
//! clock fixed at the generator's `NOW`.

use bettermemory_core::argparse::help::DefaultHelp;
use bettermemory_core::argparse::{Outcome, Parsed};
use bettermemory_core::cli::eval::{plan, ClockOverflow, EvalArgs, Mode, Plan, Refusal, Stop};
use bettermemory_core::cli::root::{build_product_parser, product_main, subparser, ProductEnded};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval_model::Bound;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Map, Value};

/// The generator's `NOW`: 2026-11-15T12:00:00.123456+00:00.
pub fn now() -> DateTime {
    DateTime::new(2026, 11, 15, 12, 0, 0, 123_456, Some(0)).expect("a datetime")
}

/// How `eval` ended: the plan, or the exit with the refusal it was (None
/// for the parser's own exits).
#[derive(Debug)]
pub enum Ended {
    Plan(Box<Plan>),
    Exit(Outcome, Option<Refusal>),
}

/// `eval` over `argv` at the formatter's `width`, the clock `now`.
pub fn answer(argv: &[PyStr], width: i64, now: DateTime) -> Ended {
    let mut full = vec![cps("eval")];
    full.extend_from_slice(argv);
    let root = build_product_parser("0.0.test", width).expect("the product parser");
    let ns = match root.parse_args(&full, width, &DefaultHelp).expect("ported") {
        Parsed::Namespace(ns) => ns,
        Parsed::Exit(o) => return Ended::Exit(o, None),
    };
    let sub = subparser(&root, &cps("eval")).expect("the eval parser");
    let args = EvalArgs::from_namespace(&ns).expect("the eval namespace");
    match plan(&args, || Ok(now)) {
        Ok(p) => Ended::Plan(Box::new(p)),
        Err(Stop::Refused(r)) => Ended::Exit(sub.error(&r.message(), width), Some(r)),
        Err(e @ (Stop::Raised(_) | Stop::Clock(_))) => panic!("raised {e:?}"),
    }
}

/// The product's `main` over `eval` and `argv`: what it ended with.
pub fn product(argv: &[PyStr], width: i64, now: DateTime) -> Result<Outcome, ()> {
    let mut full = vec![cps("eval")];
    full.extend_from_slice(argv);
    match product_main(
        &full,
        "0.0.test",
        width,
        &DefaultHelp,
        |_| panic!("no hook word"),
        || panic!("no shim"),
        |_, _| panic!("not log verify"),
        || panic!("not index"),
        move || Ok(now),
    ) {
        Ok(ProductEnded::Parser(o)) => Ok(o),
        Ok(other) => panic!("not the parser's exit: {other:?}"),
        Err(_) => Err(()),
    }
}

/// The product's `main` over `eval` and `argv` with the clock `now`: the
/// parser's exit or the stop of an exception the reference lets escape.
pub fn product_with(
    argv: &[PyStr],
    now: impl FnOnce() -> Result<DateTime, ClockOverflow>,
) -> Outcome {
    let mut full = vec![cps("eval")];
    full.extend_from_slice(argv);
    match product_main(
        &full,
        "0.0.test",
        78,
        &DefaultHelp,
        |_| panic!("no hook word"),
        || panic!("no shim"),
        |_, _| panic!("not log verify"),
        || panic!("not index"),
        now,
    ) {
        Ok(ProductEnded::Parser(o) | ProductEnded::Eval(o)) => o,
        other => panic!("not an exit: {other:?}"),
    }
}

/// The kind `gen_cli_eval._kind` gives an exit.
pub fn kind(o: &Outcome, refusal: &Option<Refusal>) -> &'static str {
    match refusal {
        Some(Refusal::ReportWithMode) => "report_mode",
        Some(Refusal::ReportWithJson) => "report_json",
        Some(Refusal::OutputWithoutReport) => "output",
        Some(Refusal::ModesExclusive) => "modes",
        Some(Refusal::DetailWithoutWidening) => "detail",
        Some(Refusal::UntilOutsideRate) => "until",
        Some(Refusal::Window(_)) => "window",
        Some(Refusal::UntilNotLater) => "until_order",
        None => {
            let err = to_string(&o.stderr).expect("UTF-8");
            if err.contains("error: unrecognized arguments: ") {
                "unrecognized"
            } else {
                "argument"
            }
        }
    }
}

fn int(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Int(t) => json!(t),
        other => panic!("not an int: {other:?}"),
    }
}

fn text(map: &mut Map<String, Value>, name: &str, t: &Option<PyStr>) {
    match t {
        None => map.insert(name.into(), Value::Null),
        Some(t) => match to_string(t) {
            Some(s) => map.insert(name.into(), json!(s)),
            None => map.insert(format!("{name}_cps"), json!(t)),
        },
    };
}

fn bound(b: &Option<Bound>) -> Value {
    match b {
        None => Value::Null,
        Some(Bound::Span(us)) => json!({ "span": i64::try_from(*us).expect("a span") }),
        Some(Bound::At(at)) => json!({ "at": at.isoformat() }),
    }
}

/// A plan as the generator's recorders write the runner's call.
pub fn row_of(p: &Plan) -> Value {
    let since = p.since.map(|us| i64::try_from(us).expect("a span"));
    let mut call = Map::new();
    let mode = match &p.mode {
        Mode::Report => {
            call.insert("since".into(), json!(since));
            text(&mut call, "output", &p.output);
            "report"
        }
        Mode::ToolUsage | Mode::ThresholdSweep => {
            call.insert("since".into(), json!(since));
            call.insert("json".into(), json!(p.json_out));
            if p.mode == Mode::ToolUsage {
                "tool_usage"
            } else {
                "threshold_sweep"
            }
        }
        Mode::WideningPreview { detail } => {
            call.insert("since".into(), json!(since));
            call.insert("detail".into(), json!(detail));
            call.insert("json".into(), json!(p.json_out));
            "widening_preview"
        }
        Mode::Rate => {
            call.insert("window_since".into(), bound(&p.window_since));
            call.insert("window_until".into(), bound(&p.window_until));
            text(&mut call, "scope", &p.scope);
            call.insert("min_retrievals".into(), int(&p.min_retrievals));
            call.insert("silent_miss_limit".into(), int(&p.silent_miss_limit));
            call.insert("json".into(), json!(p.json_out));
            "rate"
        }
    };
    json!({ "mode": mode, "call": call })
}

/// `gen_cli_eval._squeeze` undone: each `<run:C*N>` back to N of C.
pub fn unsqueeze(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find("<run:") {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 5..];
        let mut chars = tail.chars();
        let c = chars.next().expect("a run's character");
        let tail = chars.as_str().strip_prefix('*').expect("a run's '*'");
        let end = tail.find('>').expect("a run's end");
        let n: usize = tail[..end].parse().expect("a run's length");
        out.extend(std::iter::repeat_n(c, n));
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Every text of a row with its runs spelled out.
pub fn unsqueezed(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(unsqueeze(s)),
        Value::Array(a) => Value::Array(a.iter().map(unsqueezed).collect()),
        Value::Object(m) => {
            Value::Object(m.iter().map(|(k, v)| (k.clone(), unsqueezed(v))).collect())
        }
        other => other.clone(),
    }
}

/// A row's argv: `argv`, or `argv_cps` where one holds a surrogate.
pub fn argv(row: &Value) -> Vec<PyStr> {
    if let Some(a) = row.get("argv_cps") {
        return a
            .as_array()
            .expect("argv_cps")
            .iter()
            .map(|w| {
                w.as_array()
                    .expect("code points")
                    .iter()
                    .map(|c| u32::try_from(c.as_u64().expect("a code point")).expect("u32"))
                    .collect()
            })
            .collect();
    }
    row["argv"]
        .as_array()
        .expect("argv")
        .iter()
        .map(|a| cps(a.as_str().expect("an argument")))
        .collect()
}
