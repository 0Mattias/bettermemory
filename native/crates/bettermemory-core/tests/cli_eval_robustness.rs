//! Hostile input to `bettermemory eval`'s parser and plan: integers at
//! and past `int()`'s digit limit, bounds of every length and at the
//! calendar's ends, the clock at both ends of the calendar, and long
//! argvs; no panic, and time linear in the input.

mod common;

mod timing;

use bettermemory_core::cli::eval::{plan, EvalArgs, Refusal, Stop};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::cli_eval::{answer, now, Ended};

fn words(argv: &[String]) -> Vec<PyStr> {
    argv.iter().map(|a| cps(a)).collect()
}

fn ended(argv: &[String], at: DateTime) -> Ended {
    answer(&words(argv), 78, at)
}

#[test]
fn integers_at_and_past_the_digit_limit() {
    let at = |n: usize| vec!["--min-retrievals".to_owned(), "9".repeat(n)];
    let Ended::Plan(p) = ended(&at(4300), now()) else {
        panic!("4,300 digits are an int");
    };
    assert_eq!(p.min_retrievals, PyValue::Int("9".repeat(4300)));
    for n in [4301, 100_000] {
        assert!(matches!(ended(&at(n), now()), Ended::Exit(o, None) if o.code == 2));
    }
    for text in ["-9223372036854775809", "18446744073709551616", "-0", "+0"] {
        let argv = vec!["--silent-miss-limit".to_owned(), text.to_owned()];
        assert!(matches!(ended(&argv, now()), Ended::Plan(_)), "{text}");
    }
}

#[test]
fn bounds_of_every_length_and_at_the_ends() {
    let cases = [
        "9223372036854775807s".to_owned(),
        "106751991167d".to_owned(),
        "739935d".to_owned(),
        format!("{}d", "9".repeat(10_000)),
        format!("{}s", "0".repeat(5000)),
        "-".repeat(50_000),
        "1-".repeat(50_000),
        format!("2026-10-01T00:00:00{}Z", "0".repeat(50_000)),
        "0001-01-01T00:00:00Z".to_owned(),
        "0001-01-01T00:00:00-23:59".to_owned(),
        "9999-12-31T23:59:59.999999Z".to_owned(),
        "9999-12-31T23:59:59.999999-23:59".to_owned(),
        "\u{0}".to_owned(),
        "\u{1F600}d".to_owned(),
    ];
    for since in &cases {
        for flag in ["--since", "--until"] {
            let argv = vec![flag.to_owned(), since.clone()];
            match ended(&argv, now()) {
                Ended::Plan(_) => {}
                Ended::Exit(o, _) => assert_eq!(o.code, 2),
            }
        }
    }
}

#[test]
fn the_clock_at_the_calendars_ends() {
    let first = DateTime::new(1, 1, 1, 0, 0, 0, 0, Some(0)).unwrap();
    let last = DateTime::new(9999, 12, 31, 23, 59, 59, 999_999, Some(0)).unwrap();
    for at in [first, last] {
        for argv in [
            &["--since", "1s"][..],
            &["--since", "all", "--until", "1d"],
            &["--since", "0001-01-01T00:00:00Z", "--until", "1s"],
            &["--since", "0001-01-01T00:00:00Z", "--tool-usage"],
            &["--until", "9999-12-31T23:59:59.999999Z"],
        ] {
            let argv: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
            match ended(&argv, at) {
                Ended::Plan(p) => assert!(p.since.is_none_or(|s| s >= 0)),
                Ended::Exit(o, _) => assert_eq!(o.code, 2),
            }
        }
    }
    // A naive clock is a caller's error the reference would raise on, not
    // a panic.
    let naive = DateTime::new(2026, 11, 15, 12, 0, 0, 0, None).unwrap();
    let args = EvalArgs {
        since: cps("2026-10-01T00:00:00Z"),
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
    };
    assert!(matches!(plan(&args, || Ok(naive)), Err(Stop::Raised(_))));
    let mut both = args.clone();
    both.since = cps("1d");
    both.until = Some(cps("2026-11-15T00:00:00Z"));
    assert!(matches!(plan(&both, || Ok(naive)), Err(Stop::Raised(_))));
    // A span is checked against the year 1, an aware bound: TypeError.
    both.until = Some(cps("2d"));
    assert!(matches!(plan(&both, || Ok(naive)), Err(Stop::Raised(_))));
    // A refusal before the clock is read stays a refusal.
    both.report = true;
    assert_eq!(
        plan(&both, || Ok(naive)),
        Err(Stop::Refused(Refusal::UntilOutsideRate))
    );
}

#[test]
fn time_grows_linearly_with_the_input() {
    let since = |n: usize| vec!["--since".to_owned(), format!("{}d", "1".repeat(n))];
    let (small, large) = (since(4_000), since(40_000));
    timing::grows_within(
        "eval_since_digits",
        timing::TENFOLD,
        &mut || timing::once(|| ended(&small, now())),
        &mut || timing::once(|| ended(&large, now())),
    );
    let scopes = |n: usize| {
        let mut argv = Vec::new();
        for i in 0..n {
            argv.push("--scope".to_owned());
            argv.push(format!("s{i}"));
        }
        words(&argv)
    };
    let (small, large) = (scopes(300), scopes(3000));
    timing::grows_within(
        "eval_repeated_scopes",
        timing::TENFOLD,
        &mut || timing::once(|| answer(&small, 78, now())),
        &mut || timing::once(|| answer(&large, 78, now())),
    );
}
