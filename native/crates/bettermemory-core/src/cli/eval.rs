//! `bettermemory eval`'s parser, flag checks and window plan
//! (`cli/eval.py`, unit cli_eval-1a): `_add_rate_args`, `_add_mode_args`
//! and `add_subparser`'s arguments ([`add_arguments`]), `run`'s mapping of
//! the namespace ([`EvalArgs::from_namespace`]), `_reject_eval_flags`
//! ([`reject_eval_flags`]) and `_cli_eval` up to the store's open
//! ([`plan`]). The clock is an argument, read after the flag checks as
//! the reference reads it. The five runners are unit cli_eval-1b's.

use super::root::Formatted;
use crate::argparse::{Arg, ArgumentParser, Kind, Namespace, NotPorted, Outcome, SpecError, Type};
use crate::datetime::DateTime;
use crate::eval_model::{parse_window_bound, resolve_window, Bound, EvalModelError};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

const SINCE_HELP: &str = concat!(
    "Window for events to include. Accepts 'Ns'/'Nm'/'Nh'/'Nd', ",
    "'all', or an absolute ISO-8601 UTC timestamp such as ",
    "2026-10-01T00:00:00Z. Default: 30d, mirroring the ",
    "verification-staleness default so the eval window and ",
    "freshness threshold tell a consistent story.",
);
const UNTIL_HELP: &str = concat!(
    "End of the window, exclusive, in the same forms as --since. ",
    "Default: now. Review chains issued inside the window are ",
    "judged from rows up to 30 minutes after it. Rate mode only.",
);
const SCOPE_HELP: &str = concat!(
    "Filter to events that reference memories tagged with this ",
    "scope. The silent-miss rate is NOT filtered (it's per-turn, ",
    "not per-memory) and stays global regardless.",
);
const MIN_RETRIEVALS_HELP: &str = concat!(
    "Floor for cold-endorsement row inclusion. Default 30; below ",
    "this, the absence of explicit endorsement is treated as ",
    "insufficient signal rather than debt.",
);
const SILENT_MISS_LIMIT_HELP: &str = concat!(
    "How many recent silent-miss events to surface inline. ",
    "The full series stays in the event log. Default: 20.",
);
const TOOL_USAGE_HELP: &str = concat!(
    "Switch to the per-MCP-tool call-count rollup instead of the ",
    "rate trio. One row per tool with absolute counts and share ",
    "of total, plus a tally of any unmapped event kinds. Use to ",
    "answer 'which tools is the model actually reaching for?' ",
    "without running compute_health. Honours `--since` and ",
    "`--json`; ignores `--scope`, `--min-retrievals`, and ",
    "`--silent-miss-limit` (those are rate-mode knobs).",
);
const THRESHOLD_SWEEP_HELP: &str = concat!(
    "Switch to a counterfactual replay of logged search_miss ",
    "events against alternative threshold rules. Reports how ",
    "many misses each rule (v1_top1_high, v2_top1_high_score_50, ",
    "v3_top1_high_dominant, v4_top1_high_strict_combined) would ",
    "have flagged. Honours `--since` and `--json`; ignores ",
    "the rate-mode knobs. Useful for calibrating whether v1 is ",
    "over-firing on borderline hits \u{2014} see docs/eval.md for the ",
    "caveat about absolute-vs-relative miss rates under ",
    "differently-strict rules.",
);
const WIDENING_PREVIEW_HELP: &str = concat!(
    "Switch to a replay of candidate LOOSER threshold rules over ",
    "the turn_audited stream (3.14+ events carry per-turn ",
    "top_hits with the raw coverage features). Reports how many ",
    "audited turns each widening candidate (w1_top1_v2_high, ",
    "w2_top1_v2_high_from_medium \u{2014} the shadow relevance label) ",
    "would flag beyond the replayed v1 baseline. The ",
    "forward-looking counterpart to --threshold-sweep, which ",
    "can only compare rules at least as strict as v1. Honours ",
    "`--since` and `--json`; add --detail for the per-turn ",
    "labeling surface.",
);
const DETAIL_HELP: &str = concat!(
    "With --widening-preview: dump each flagged turn's evidence ",
    "(redacted probe-query preview, top-hit coverage features, ",
    "both relevance labels, the hit's memory summary) plus a ",
    "per-memory concentration rollup, instead of just counts. ",
    "This is the precision-labeling surface the relevance-v2 ",
    "flip decision reads. Errors when used without ",
    "--widening-preview.",
);
const REPORT_HELP: &str = concat!(
    "Switch to a publishable, self-contained markdown report: the ",
    "rate trio over the `--since` window AND all time side by side ",
    "(Wilson 95%% CIs), per-model audit telemetry, the ",
    "threshold-sweep counterfactual, and the tool-usage top 10, ",
    "plus a reading guide and methodology footer. Aggregates only ",
    "by tested contract \u{2014} no memory bodies, queries, scopes, ",
    "paths, or session ids ever land in the output, so it is safe ",
    "to publish as-is. Honours `--since` (the window column); ",
    "errors when combined with `--json` or any other mode flag. ",
    "`--output FILE` writes it to a file instead of stdout.",
);
const OUTPUT_HELP: &str = concat!(
    "With --report: write the markdown to FILE instead of stdout. ",
    "Errors when used without --report.",
);

fn store(ty: Type, default: PyValue, help: &str) -> Arg {
    Arg {
        ty: Some(ty),
        default: Some(default),
        help: Some(help.into()),
        ..Arg::default()
    }
}

fn store_true(help: &str) -> Arg {
    Arg {
        kind: Some(Kind::StoreTrue),
        help: Some(help.into()),
        ..Arg::default()
    }
}

/// `_add_rate_args` then `_add_mode_args`: what `add_subparser` adds to
/// the `eval` parser (`build_product_parser` makes the parser with the
/// registry's help as `help=` and `description=`).
pub fn add_arguments(p: &mut ArgumentParser) -> Result<(), SpecError> {
    p.add_argument(
        &["--since"],
        store(Type::Str, PyValue::str("30d"), SINCE_HELP),
    )?;
    p.add_argument(&["--until"], store(Type::Str, PyValue::None, UNTIL_HELP))?;
    p.add_argument(&["--scope"], store(Type::Str, PyValue::None, SCOPE_HELP))?;
    let floor = store(Type::Int, PyValue::None, MIN_RETRIEVALS_HELP);
    p.add_argument(&["--min-retrievals"], floor)?;
    let limit = store(Type::Int, PyValue::int(20), SILENT_MISS_LIMIT_HELP);
    p.add_argument(&["--silent-miss-limit"], limit)?;
    p.add_argument(&["--tool-usage"], store_true(TOOL_USAGE_HELP))?;
    p.add_argument(&["--threshold-sweep"], store_true(THRESHOLD_SWEEP_HELP))?;
    p.add_argument(&["--widening-preview"], store_true(WIDENING_PREVIEW_HELP))?;
    p.add_argument(&["--detail"], store_true(DETAIL_HELP))?;
    p.add_argument(&["--report"], store_true(REPORT_HELP))?;
    let output = Arg {
        metavar: Some("FILE".into()),
        ..store(Type::Str, PyValue::None, OUTPUT_HELP)
    };
    p.add_argument(&["--output"], output)?;
    p.add_argument(
        &["--json"],
        store_true("Emit JSON instead of human-readable text."),
    )
}

/// The keyword arguments `run` passes `_cli_eval`, read off the namespace.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalArgs {
    pub since: PyStr,
    pub until: Option<PyStr>,
    pub scope: Option<PyStr>,
    /// `--min-retrievals`: None or an int.
    pub min_retrievals: PyValue,
    /// `--silent-miss-limit`: an int.
    pub silent_miss_limit: PyValue,
    pub json_out: bool,
    pub tool_usage: bool,
    pub threshold_sweep: bool,
    pub widening_preview: bool,
    pub detail: bool,
    pub report: bool,
    pub output: Option<PyStr>,
}

impl EvalArgs {
    /// `run`'s mapping (177-202); a namespace the eval parser did not make
    /// is `NotPorted`.
    pub fn from_namespace(ns: &Namespace) -> Result<EvalArgs, NotPorted> {
        let get = |name: &str| {
            let key = cps(name);
            ns.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v)
                .ok_or(NotPorted)
        };
        let flag = |name: &str| match get(name)? {
            PyValue::Bool(b) => Ok(*b),
            _ => Err(NotPorted),
        };
        let text = |name: &str| match get(name)? {
            PyValue::None => Ok(None),
            PyValue::Str(s) => Ok(Some(s.clone())),
            _ => Err(NotPorted),
        };
        let int = |name: &str, none: bool| match get(name)? {
            v @ PyValue::Int(_) => Ok(v.clone()),
            PyValue::None if none => Ok(PyValue::None),
            _ => Err(NotPorted),
        };
        Ok(EvalArgs {
            since: text("since")?.ok_or(NotPorted)?,
            until: text("until")?,
            scope: text("scope")?,
            min_retrievals: int("min_retrievals", true)?,
            silent_miss_limit: int("silent_miss_limit", false)?,
            json_out: flag("json")?,
            tool_usage: flag("tool_usage")?,
            threshold_sweep: flag("threshold_sweep")?,
            widening_preview: flag("widening_preview")?,
            detail: flag("detail")?,
            report: flag("report")?,
            output: text("output")?,
        })
    }
}

/// A `parser.error` of `_cli_eval`, in the reference's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `--report` with a mode flag or `--detail`.
    ReportWithMode,
    ReportWithJson,
    OutputWithoutReport,
    ModesExclusive,
    DetailWithoutWidening,
    UntilOutsideRate,
    /// A bound `parse_window_bound` refuses: its ValueError's text.
    Window(PyStr),
    UntilNotLater,
}

impl Refusal {
    /// The message `parser.error` prints after `bettermemory eval: error: `.
    pub fn message(&self) -> PyStr {
        cps(match self {
            Refusal::ReportWithMode => {
                "--report cannot be combined with --tool-usage, --threshold-sweep, \
--widening-preview, or --detail (the report already composes the relevant rollups)"
            }
            Refusal::ReportWithJson => {
                "--report emits markdown, not JSON; --json only applies to the other modes"
            }
            Refusal::OutputWithoutReport => "--output only applies to --report",
            Refusal::ModesExclusive => {
                "--tool-usage, --threshold-sweep, and --widening-preview are mutually exclusive"
            }
            Refusal::DetailWithoutWidening => "--detail only applies to --widening-preview",
            Refusal::UntilOutsideRate => "--until only applies to the default rate mode",
            Refusal::Window(text) => return text.clone(),
            Refusal::UntilNotLater => "--until must be later than --since",
        })
    }
}

/// `_reject_eval_flags`: the first conflict, in the reference's order.
pub fn reject_eval_flags(a: &EvalArgs) -> Option<Refusal> {
    let modes = [a.tool_usage, a.threshold_sweep, a.widening_preview];
    if a.report && (modes.contains(&true) || a.detail) {
        return Some(Refusal::ReportWithMode);
    }
    if a.report && a.json_out {
        return Some(Refusal::ReportWithJson);
    }
    if a.output.is_some() && !a.report {
        return Some(Refusal::OutputWithoutReport);
    }
    if modes.iter().filter(|&&m| m).count() > 1 {
        return Some(Refusal::ModesExclusive);
    }
    if a.detail && !a.widening_preview {
        return Some(Refusal::DetailWithoutWidening);
    }
    if a.until.is_some() && (a.report || modes.contains(&true)) {
        return Some(Refusal::UntilOutsideRate);
    }
    None
}

/// The runner `_cli_eval` dispatches to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Report,
    ToolUsage,
    ThresholdSweep,
    WideningPreview { detail: bool },
    Rate,
}

/// What `_cli_eval` hands its runner after the checks: the mode, the
/// flags it reads, `now`, the two bounds as `parse_window_bound` read
/// them (rate mode's), and `since`, the span the other modes read back
/// from now, in microseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub mode: Mode,
    pub json_out: bool,
    pub output: Option<PyStr>,
    pub scope: Option<PyStr>,
    pub min_retrievals: PyValue,
    pub silent_miss_limit: PyValue,
    pub now: DateTime,
    pub window_since: Option<Bound>,
    pub window_until: Option<Bound>,
    pub since: Option<i128>,
}

/// `datetime.now(timezone.utc)`'s OverflowError: a reading of the system
/// clock that CPython's nanosecond count (`PyTime_t`, an i64) cannot
/// hold. [`super::root::utc_at`] answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockOverflow;

impl ClockOverflow {
    /// The exception's class.
    pub const CLASS: &'static str = "OverflowError";
    /// `str(exc)` under CPython 3.13 (3.12 and earlier name the type
    /// `_PyTime_t`).
    pub const MESSAGE: &'static str = "timestamp too large to convert to C PyTime_t";
}

/// How `_cli_eval` stops before a plan.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// `parser.error`: exit 2.
    Refused(Refusal),
    /// An exception the reference does not catch (a traceback): only a
    /// naive `now` meets one.
    Raised(EvalModelError),
    /// The clock's reading raised (a traceback).
    Clock(ClockOverflow),
}

/// How `run` ends without a plan.
#[derive(Debug, PartialEq)]
pub enum Exited {
    /// A refusal: the eval parser's exit, status 2.
    Refused(Outcome),
    /// An exception the reference lets escape, which Python reports in a
    /// traceback with status 1: status 1 and one line on stderr,
    /// `bettermemory: eval stopped: <class>: <message>`.
    Stopped(Outcome),
}

/// [`Exited::Stopped`]'s outcome for an exception of `class` with the
/// text `message` (left out when empty).
pub fn stopped(class: &str, message: &[u32]) -> Outcome {
    let mut stderr = cps("bettermemory: eval stopped: ");
    stderr.extend(cps(class));
    if !message.is_empty() {
        stderr.extend(cps(": "));
        stderr.extend_from_slice(message);
    }
    stderr.push(u32::from(b'\n'));
    Outcome {
        code: 1,
        stdout: Vec::new(),
        stderr,
    }
}

const COMPARE: &str = "can't compare offset-naive and offset-aware datetimes";
const SUBTRACT: &str = "can't subtract offset-naive and offset-aware datetimes";

/// `a <= b` as Python orders two datetimes (instants when both are aware,
/// wall clocks when both are naive); TypeError for one of each.
fn not_after(a: &DateTime, b: &DateTime) -> Result<bool, Stop> {
    match (a.instant_us(), b.instant_us()) {
        (Some(x), Some(y)) => Ok(x <= y),
        (None, None) => Ok(a.wall_micros() <= b.wall_micros()),
        _ => Err(Stop::Raised(EvalModelError::TypeError(COMPARE))),
    }
}

/// `_cli_eval` (436-519) up to `cli_context()`: the flag checks, then
/// `now`, both bounds (a ValueError is a refusal with its text; the
/// reference's OverflowError arm is unreachable, since
/// `parse_window_bound` maps every bound it cannot hold to ValueError),
/// the resolved window's order, and the span of an absolute `--since`
/// (`max(now - since, 0)`). A clock that raises stops the plan
/// ([`Stop::Clock`]).
pub fn plan(
    a: &EvalArgs,
    now: impl FnOnce() -> Result<DateTime, ClockOverflow>,
) -> Result<Plan, Stop> {
    if let Some(r) = reject_eval_flags(a) {
        return Err(Stop::Refused(r));
    }
    let now = now().map_err(Stop::Clock)?;
    let bound = |spec: Option<&PyStr>, flag: &str| {
        parse_window_bound(spec.map(Vec::as_slice), flag, &now).map_err(|e| match e {
            EvalModelError::ValueError(text) => Stop::Refused(Refusal::Window(text)),
            other => Stop::Raised(other),
        })
    };
    let window_since = bound(Some(&a.since), "--since")?;
    let window_until = bound(a.until.as_ref(), "--until")?;
    let (start, end) =
        resolve_window(window_since.as_ref(), window_until.as_ref(), &now).map_err(Stop::Raised)?;
    if let (Some(start), Some(end)) = (start, end) {
        if not_after(&end, &start)? {
            return Err(Stop::Refused(Refusal::UntilNotLater));
        }
    }
    let since = match window_since {
        Some(Bound::At(at)) => {
            let raised = Stop::Raised(EvalModelError::TypeError(SUBTRACT));
            let current = now.instant_us().ok_or(raised)?;
            let at = at
                .instant_us()
                .expect("parse_timestamp_utc answers an aware value");
            Some((current - at).max(0))
        }
        Some(Bound::Span(us)) => Some(us),
        None => None,
    };
    let mode = if a.report {
        Mode::Report
    } else if a.tool_usage {
        Mode::ToolUsage
    } else if a.threshold_sweep {
        Mode::ThresholdSweep
    } else if a.widening_preview {
        Mode::WideningPreview { detail: a.detail }
    } else {
        Mode::Rate
    };
    Ok(Plan {
        mode,
        json_out: a.json_out,
        output: a.output.clone(),
        scope: a.scope.clone(),
        min_retrievals: a.min_retrievals.clone(),
        silent_miss_limit: a.silent_miss_limit.clone(),
        now,
        window_since,
        window_until,
        since,
    })
}

/// `run(args, sub_parser=)` up to the store's open: the plan, the eval
/// parser's exit for a refusal, or [`stopped`] for an exception the
/// reference lets through (the clock's, or a naive `now`'s). A namespace
/// the eval parser did not make is `NotPorted`.
pub fn run(
    ns: &Namespace,
    sub: &Formatted<'_>,
    now: impl FnOnce() -> Result<DateTime, ClockOverflow>,
) -> Result<Result<Plan, Exited>, NotPorted> {
    let args = EvalArgs::from_namespace(ns)?;
    Ok(match plan(&args, now) {
        Ok(p) => Ok(p),
        Err(Stop::Refused(r)) => Err(Exited::Refused(sub.parser.error(&r.message(), sub.width))),
        Err(Stop::Raised(e)) => Err(Exited::Stopped(stopped(e.name(), &e.message()))),
        Err(Stop::Clock(_)) => Err(Exited::Stopped(stopped(
            ClockOverflow::CLASS,
            &cps(ClockOverflow::MESSAGE),
        ))),
    })
}
