//! Cases a plausible wrong `bettermemory eval` parser or plan fails: the
//! refusal order, the clock read after the flag checks, the span of an
//! absolute `--since` (not clamped to zero), `--until` equal to `--since`,
//! `type=int` (applied to a text default only, before the choices,
//! its refusal through `repr`), and the executable's clock in
//! microseconds (`root::utc_at`).

mod common;

use std::time::{Duration, UNIX_EPOCH};

use bettermemory_core::argparse::{Arg, ArgumentParser, Parsed, Type, Unfilled};
use bettermemory_core::cli::eval::{plan, ClockOverflow, EvalArgs, Mode, Refusal, Stop};
use bettermemory_core::cli::root::{timespec_of, utc_at, utc_of_timespec};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval_model::Bound;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::cli_eval::{answer, now, product, product_with, Ended};

fn words(argv: &[&str]) -> Vec<PyStr> {
    argv.iter().map(|a| cps(a)).collect()
}

fn refusal(argv: &[&str]) -> Refusal {
    match answer(&words(argv), 78, now()) {
        Ended::Exit(_, Some(r)) => r,
        other => panic!("{argv:?}: not a refusal: {other:?}"),
    }
}

fn args() -> EvalArgs {
    EvalArgs {
        since: cps("30d"),
        until: None,
        scope: None,
        min_retrievals: PyValue::None,
        silent_miss_limit: PyValue::int(20),
        json_out: false,
        tool_usage: false,
        threshold_sweep: false,
        widening_preview: false,
        detail: false,
        report: false,
        output: None,
    }
}

#[test]
fn each_refusal_comes_before_the_next() {
    use Refusal::*;
    let cases: [(&[&str], Refusal); 9] = [
        (&["--json", "--report", "--tool-usage"], ReportWithMode),
        (&["--report", "--detail", "--json"], ReportWithMode),
        (&["--json", "--report", "--until", "1d"], ReportWithJson),
        (
            &["--output", "f", "--tool-usage", "--threshold-sweep"],
            OutputWithoutReport,
        ),
        (
            &["--detail", "--tool-usage", "--threshold-sweep"],
            ModesExclusive,
        ),
        (&["--until", "1d", "--detail"], DetailWithoutWidening),
        (
            &["--since", "nonsense", "--until", "1d", "--tool-usage"],
            UntilOutsideRate,
        ),
        (&["--since", "1d", "--until", "2d"], UntilNotLater),
        (&["--since", "1d", "--until", "1d"], UntilNotLater),
    ];
    for (argv, want) in cases {
        assert_eq!(refusal(argv), want, "{argv:?}");
    }
    // `--since` is read before `--until`.
    let Refusal::Window(text) = refusal(&["--until", "bad", "--since", "worse"]) else {
        panic!("a window refusal");
    };
    assert!(to_string(&text).unwrap().starts_with("--since: "));
}

#[test]
fn the_clock_is_read_after_the_flag_checks() {
    let mut a = args();
    a.report = true;
    a.json_out = true;
    let got = plan(&a, || panic!("the clock is read after the flag checks"));
    assert_eq!(got, Err(Stop::Refused(Refusal::ReportWithJson)));
    let mut read = false;
    let got = plan(&args(), || {
        read = true;
        Ok(now())
    });
    assert!(read && got.is_ok());
}

fn utc(fields: (i64, u32, u32, u32, u32, u32, u32)) -> DateTime {
    let (y, mo, d, h, mi, s, us) = fields;
    DateTime::new(y, mo, d, h, mi, s, us, Some(0)).expect("a datetime")
}

#[test]
fn the_executables_clock_counts_microseconds_from_the_epoch() {
    // 2026-11-15T12:00:00.123456Z, the fixtures' now.
    let at = UNIX_EPOCH + Duration::from_micros(1_794_744_000_123_456);
    assert_eq!(utc_at(at), Ok(now()));
    let before = UNIX_EPOCH - Duration::from_micros(1);
    assert_eq!(utc_at(before), Ok(utc((1969, 12, 31, 23, 59, 59, 999_999))));
    // A reading the system clock's type cannot hold (Windows' stops in
    // the year 30828) is not built there.
    let years = Duration::from_secs(400_000 * 366 * 86_400);
    if let Some(beyond) = UNIX_EPOCH.checked_add(years) {
        assert_eq!(utc_at(beyond), Err(ClockOverflow));
    }
    // The edges in whole microseconds, which every system's clock holds.
    let last = Duration::from_micros(9_223_372_036_854_775);
    assert_eq!(
        utc_at(UNIX_EPOCH + last),
        Ok(utc((2262, 4, 11, 23, 47, 16, 854_775)))
    );
    let past = last + Duration::from_micros(1);
    assert_eq!(utc_at(UNIX_EPOCH + past), Err(ClockOverflow));
}

#[test]
fn a_reading_before_the_epoch_floors_to_the_microsecond() {
    // As CPython reads `clock_gettime`: (seconds floored, nanoseconds).
    let cases: [((i128, u32), Result<DateTime, ClockOverflow>); 9] = [
        ((0, 123_456_789), Ok(utc((1970, 1, 1, 0, 0, 0, 123_456)))),
        (
            (-1, 999_999_999),
            Ok(utc((1969, 12, 31, 23, 59, 59, 999_999))),
        ),
        (
            (-1, 999_999_000),
            Ok(utc((1969, 12, 31, 23, 59, 59, 999_999))),
        ),
        (
            (-1, 999_999_001),
            Ok(utc((1969, 12, 31, 23, 59, 59, 999_999))),
        ),
        (
            (-1, 999_998_999),
            Ok(utc((1969, 12, 31, 23, 59, 59, 999_998))),
        ),
        // The first reading held, and every reading before it raises.
        ((-9_223_372_036, 0), Ok(utc((1677, 9, 21, 0, 12, 44, 0)))),
        ((-9_223_372_037, 999_999_999), Err(ClockOverflow)),
        // 0472-12-29T08:19:03.804472Z, where a count floored from the
        // epoch would land, raises: the clock's type cannot hold it.
        ((-47_240_898_057, 804_472_576), Err(ClockOverflow)),
        // 0001-01-01T00:00:00Z.
        ((-62_135_596_800, 0), Err(ClockOverflow)),
    ];
    for ((sec, nsec), want) in cases {
        assert_eq!(utc_of_timespec(sec, nsec), want, "{sec} {nsec}");
    }
    let one = UNIX_EPOCH - Duration::from_nanos(1);
    // Windows' clock counts 100 ns ticks and has no reading 1 ns early.
    if timespec_of(one) == (-1, 999_999_999) {
        assert_eq!(utc_at(one), Ok(utc((1969, 12, 31, 23, 59, 59, 999_999))));
    }
    assert_eq!(timespec_of(UNIX_EPOCH - Duration::from_secs(2)), (-2, 0));
    assert_eq!(
        timespec_of(UNIX_EPOCH - Duration::from_micros(1_500_000)),
        (-2, 500_000_000)
    );
}

#[test]
fn the_last_readings_held_and_the_first_past_them() {
    let last = 9_223_372_036_854_775_807_i64;
    let (sec, nsec) = (
        i128::from(last / 1_000_000_000),
        (last % 1_000_000_000) as u32,
    );
    assert_eq!(
        utc_of_timespec(sec, nsec),
        Ok(utc((2262, 4, 11, 23, 47, 16, 854_775)))
    );
    assert_eq!(utc_of_timespec(sec, nsec + 1), Err(ClockOverflow));
    // 9999-12-31T23:59:59.999999Z and the microsecond past it are both
    // past the clock's type: CPython raises before it builds a datetime.
    assert_eq!(
        utc_of_timespec(253_402_300_799, 999_999_000),
        Err(ClockOverflow)
    );
    assert_eq!(utc_of_timespec(253_402_300_800, 0), Err(ClockOverflow));
    assert_eq!(
        utc_of_timespec(i128::from(i64::MAX) + 1, 0),
        Err(ClockOverflow)
    );
}

#[test]
fn a_clock_that_raises_stops_eval_after_the_flag_checks() {
    let stop = || Err(ClockOverflow);
    let got = product_with(&words(&["--tool-usage"]), stop);
    assert_eq!(got.code, 1);
    assert!(got.stdout.is_empty());
    assert_eq!(
        to_string(&got.stderr).unwrap(),
        "bettermemory: eval stopped: OverflowError: timestamp too large to convert to C PyTime_t\n"
    );
    // A refusal comes first: the clock is not read.
    let got = product_with(&words(&["--report", "--json"]), stop);
    assert_eq!(got.code, 2);
    assert_eq!(plan(&args(), stop), Err(Stop::Clock(ClockOverflow)));
}

#[test]
fn the_span_of_an_absolute_since_is_now_less_it() {
    for (since, want) in [
        ("2026-11-15T12:00:00.123455Z", 1),
        ("2026-11-14T12:00:00.123456Z", 86_400_000_000),
        ("2026-11-15T12:00:00.123456Z", 0),
        ("2026-11-15T13:00:00.123455+01:00", 1),
    ] {
        let Ended::Plan(p) = answer(&words(&["--tool-usage", "--since", since]), 78, now()) else {
            panic!("{since}: a plan");
        };
        assert_eq!(p.since, Some(want), "{since}");
        assert_eq!(p.mode, Mode::ToolUsage);
        assert!(matches!(p.window_since, Some(Bound::At(_))));
    }
    let Ended::Plan(p) = answer(&words(&["--since", "12h"]), 78, now()) else {
        panic!("a plan");
    };
    assert_eq!(p.since, Some(43_200_000_000));
    assert_eq!(p.window_since, Some(Bound::Span(43_200_000_000)));
}

#[test]
fn an_until_after_since_by_one_microsecond_is_a_window() {
    let argv = [
        "--since",
        "2026-11-15T12:00:00.123455Z",
        "--until",
        "2026-11-15T12:00:00.123456Z",
    ];
    assert!(matches!(answer(&words(&argv), 78, now()), Ended::Plan(_)));
    // A future `--until` is a bound; a future `--since` is refused.
    assert!(matches!(
        answer(&words(&["--until", "2027-01-01T00:00:00Z"]), 78, now()),
        Ended::Plan(_)
    ));
    assert!(matches!(
        refusal(&["--since", "2026-11-15T12:00:00.123457Z"]),
        Refusal::Window(_)
    ));
}

#[test]
fn the_modes_are_dispatched_in_the_reference_order() {
    let mode = |argv: &[&str]| match answer(&words(argv), 78, now()) {
        Ended::Plan(p) => p.mode,
        other => panic!("{other:?}"),
    };
    assert_eq!(mode(&[]), Mode::Rate);
    assert_eq!(mode(&["--report"]), Mode::Report);
    assert_eq!(mode(&["--threshold-sweep"]), Mode::ThresholdSweep);
    assert_eq!(
        mode(&["--widening-preview"]),
        Mode::WideningPreview { detail: false }
    );
    assert_eq!(
        mode(&["--widening-preview", "--detail"]),
        Mode::WideningPreview { detail: true }
    );
}

#[test]
fn a_refusal_is_the_eval_parsers_exit_and_a_plan_is_not_ported() {
    let o = product(&words(&["--detail"]), 78, now()).expect("the parser's exit");
    assert_eq!(o.code, 2);
    let err = to_string(&o.stderr).unwrap();
    assert!(err.starts_with("usage: bettermemory eval [-h]"), "{err}");
    assert!(
        err.ends_with("bettermemory eval: error: --detail only applies to --widening-preview\n")
    );
    assert_eq!(product(&[], 78, now()), Err(()));
}

#[test]
fn int_refuses_with_the_texts_repr() {
    let o = match answer(&words(&["--min-retrievals", "it's"]), 78, now()) {
        Ended::Exit(o, None) => o,
        other => panic!("{other:?}"),
    };
    let err = to_string(&o.stderr).unwrap();
    assert!(
        err.ends_with("argument --min-retrievals: invalid int value: \"it's\"\n"),
        "{err}"
    );
    let Ended::Plan(p) = answer(&words(&["--min-retrievals", " \u{ff17}_0 "]), 78, now()) else {
        panic!("a plan");
    };
    assert_eq!(p.min_retrievals, PyValue::int(70));
    assert_eq!(p.silent_miss_limit, PyValue::int(20));
}

fn int_parser(default: PyValue) -> ArgumentParser {
    let mut p = ArgumentParser::new("prog", None, true);
    p.add_argument(
        &["--n"],
        Arg {
            ty: Some(Type::Int),
            default: Some(default),
            ..Arg::default()
        },
    )
    .unwrap();
    p
}

fn parsed(p: &ArgumentParser, argv: &[&str]) -> Parsed {
    p.parse_args(&words(argv), 78, &Unfilled).unwrap()
}

#[test]
fn the_type_is_applied_to_a_text_default_only() {
    let n = |parsed: Parsed| match parsed {
        Parsed::Namespace(ns) => ns.into_iter().find(|(k, _)| *k == cps("n")).unwrap().1,
        Parsed::Exit(o) => panic!("{o:?}"),
    };
    // A text default is converted when no value is given.
    assert_eq!(
        n(parsed(&int_parser(PyValue::str(" 7 ")), &[])),
        PyValue::int(7)
    );
    // A non-text default is kept as it is: never converted, never refused.
    assert_eq!(
        n(parsed(&int_parser(PyValue::Float(1.5)), &[])),
        PyValue::Float(1.5)
    );
    assert_eq!(n(parsed(&int_parser(PyValue::None), &[])), PyValue::None);
    // A given value is converted, and the text default is not read.
    assert_eq!(
        n(parsed(&int_parser(PyValue::str("x")), &["--n", "3"])),
        PyValue::int(3)
    );
    // A text default int() refuses is refused when it is used.
    let Parsed::Exit(o) = parsed(&int_parser(PyValue::str("x")), &[]) else {
        panic!("a refusal");
    };
    assert_eq!(o.code, 2);
    let err = to_string(&o.stderr).unwrap();
    assert!(
        err.ends_with("prog: error: argument --n: invalid int value: 'x'\n"),
        "{err}"
    );
}
