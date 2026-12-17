//! Robustness of unit pyre-caprep: captures under repeats over hostile
//! input. Steps are claimed as decision rule 6 claims them (no panic, no
//! growth of the Rust call stack with the text, `steps <= c * (len + 64)`
//! with `c` pinned per shape, `steps(2n) <= 2.2 * steps(n)`), on one
//! megabyte in a release build and a sixteenth of it in a debug build;
//! one time claim goes through `tests/timing`.

mod timing;

use bettermemory_core::pyre::memo::{last_call, Stats};
use bettermemory_core::pyre::regex::{Regex, RegexError};

/// One megabyte, a sixteenth in debug.
const SCALE: usize = if cfg!(debug_assertions) {
    1 << 16
} else {
    1 << 20
};

fn cp(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn re(pattern: &str) -> Regex {
    Regex::new_str(pattern, 0).unwrap_or_else(|e| panic!("{pattern}: {e:?}"))
}

/// The hostile shapes: a name, a pattern, the method, the text at size
/// `n`, and pinned per shape the most steps per character (`c`) and the
/// most choice points held at once (`peak + per * len`). Measured in a
/// release build at one megabyte (`measure_shapes`) and written here, each
/// `c` the next integer above the measured steps per character and each
/// `per` above the larger share of the two sizes the test runs (the share
/// is higher at 64 KiB, before the memo wakes); a constant is never moved
/// to make a run pass.
type Shape = (
    &'static str,
    &'static str,
    &'static str,
    fn(usize) -> String,
    u64,
    usize,
    f64,
);

const SHAPES: [Shape; 6] = [
    (
        "bounded group, many matches",
        "(a){1,20}",
        "finditer",
        |n| "a".repeat(n),
        5,
        19,
        0.0,
    ),
    (
        "h11 chunk size, no line end",
        "(?P<chunk_size>([0-9A-Fa-f]){1,20})(?P<chunk_ext>;.*)?[ \\t]*\\r\\n",
        "search",
        |n| "f".repeat(n),
        185,
        40,
        0.0,
    ),
    (
        "chunk lines",
        "(?P<chunk_size>([0-9A-Fa-f]){1,20})(?P<chunk_ext>;.*)?[ \\t]*\\r\\n",
        "finditer",
        |n| "1f;x\r\n".repeat(n / 6),
        5,
        3,
        0.0,
    ),
    (
        "group in a loop, never ended",
        "(?:(a)|b)*c",
        "search",
        |n| "ab".repeat(n / 2),
        78,
        8,
        3.0,
    ),
    (
        "nested loops of a group",
        "((a)+)+b",
        "search",
        |n| "a".repeat(n),
        97,
        8,
        2.0,
    ),
    (
        "ambiguous group loop",
        "(?:(a)|a)*b",
        "search",
        |n| "a".repeat(n),
        83,
        8,
        2.0,
    ),
];

fn call(re: &Regex, method: &str, t: &[u32], budget: Option<u64>) -> (String, Stats) {
    let m = isize::MAX;
    let got = match method {
        "finditer" => format!("{:?}", re.try_finditer(t, 0, m, budget).map(|ms| ms.len())),
        "search" => format!(
            "{:?}",
            re.try_search(t, 0, m, budget).map(|m| m.map(|m| m.regs))
        ),
        other => panic!("a method: {other}"),
    };
    (got, last_call())
}

/// Prints each shape's steps per character and peak (`--ignored`).
#[test]
#[ignore = "a measurement, printed"]
fn measure_shapes() {
    for (name, pattern, method, text, ..) in SHAPES {
        let r = re(pattern);
        let t = cp(&text(SCALE));
        let (_, s) = call(&r, method, &t, None);
        let (_, h) = call(&r, method, &cp(&text(SCALE / 2)), None);
        eprintln!(
            "{name:32} steps/char {:6.2} growth {:.3} peak {} woke {}",
            s.steps as f64 / t.len() as f64,
            s.steps as f64 / h.steps as f64,
            s.peak,
            s.woke
        );
    }
}

/// Every shape within its pin as shipped, and `steps(2n) <= 2.2 *
/// steps(n)`. The budget of each call is its pin, so a shape turned
/// exponential fails instead of running for ever.
#[test]
fn shapes_are_linear_in_steps() {
    let mut failures = Vec::new();
    for (name, pattern, method, text, c, peak, per) in SHAPES {
        let r = re(pattern);
        let t = cp(&text(SCALE));
        let len = t.len() as u64;
        let budget = Some(c * (len + 64));
        let (got, s) = call(&r, method, &t, budget);
        if got.contains("Budget") {
            failures.push(format!("{name}: over the budget of {c} * ({len} + 64)"));
            continue;
        }
        let (_, h) = call(&r, method, &cp(&text(SCALE / 2)), budget);
        if s.steps as f64 > 2.2 * h.steps as f64 {
            failures.push(format!("{name}: {} steps after {}", s.steps, h.steps));
        }
        let most = peak + (per * len as f64) as usize;
        if s.peak > most {
            failures.push(format!("{name}: peak {} over {most}", s.peak));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The Rust call stack does not grow with the text: every shape at 200,000
/// code points, and a match whose loop of groups runs the whole text, on
/// a thread of 64 KiB.
#[test]
fn a_small_thread_suffices() {
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            for (_, pattern, method, text, ..) in SHAPES {
                call(&re(pattern), method, &cp(&text(200_000)), None);
            }
            let t = cp(&"ab".repeat(100_000));
            let m = re("((a)|b)+")
                .r#match(t.as_slice(), 0, isize::MAX)
                .expect("a call")
                .expect("a match");
            assert_eq!(
                m.regs,
                vec![(0, 200_000), (199_999, 200_000), (199_998, 199_999)]
            );
        })
        .expect("a thread");
    handle.join().expect("no overflow of the stack");
}

/// Counts at the bounds of `u32` and repeats nested to the depth bound:
/// each built within the arena's cap or refused by name, quickly.
#[test]
fn counts_at_the_bounds_are_refused_by_name() {
    let refused = |pattern: &str| match Regex::new_str(pattern, 0) {
        Ok(_) => panic!("{pattern} built"),
        Err(e) => format!("{e:?}"),
    };
    for pattern in [
        "(a){4294967294}",
        "(a){0,4294967294}",
        "(a){2,4294967294}?",
        "((a){1,100}){1,100}",
        "(?:(a)(b)){2048}",
    ] {
        assert!(refused(pattern).contains("Nodes"), "{pattern}");
    }
    assert!(matches!(
        Regex::new_str("(a){4294967295}", 0),
        Err(RegexError::Build(_))
    ));
    assert!(refused("(a){1,4294967296}").contains("Overflow"));
    // 4,096 nodes are the cap: four nodes per optional copy of `(a)`.
    re("(a){1,1000}");
    // A repeat over a repeat doubles the copies under `+`, so a deep one
    // is `Nodes`; under `*` each level is one copy. Groups each under a
    // repeat, 16 deep: a capture and a repeat are a level each, so the
    // innermost body is at 32.
    let nested = |k: usize, rep: &str| (0..k).fold("a".to_string(), |p, _| format!("({p}b){rep}"));
    assert!(refused(&nested(16, "+")).contains("Nodes"));
    let r = re(&nested(16, "*"));
    let t = cp(&"ab".repeat(100));
    let m = r.search(t.as_slice(), 0, isize::MAX).expect("a call");
    assert_eq!(m.expect("a match").regs[0], (0, 0));
    assert!(refused(&nested(17, "*")).contains("Nesting"));
}

/// A search over ten times the text takes at most thirty times as long,
/// by the thread's clock.
#[test]
fn a_failing_search_grows_linearly_in_time() {
    let r = re("(?:(a)|b)*c");
    let small = cp(&"ab".repeat(5_000));
    let large = cp(&"ab".repeat(50_000));
    let time = |t: &Vec<u32>| {
        let r = &r;
        timing::once(|| r.search(t.as_slice(), 0, isize::MAX).map(|m| m.is_some()))
    };
    timing::grows_within("(?:(a)|b)*c search", 30, &mut || time(&small), &mut || {
        time(&large)
    });
}
