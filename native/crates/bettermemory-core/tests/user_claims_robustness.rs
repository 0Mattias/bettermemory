//! Hostile input for the user-claim detector: long runs of each pattern's
//! repeated shape (quoted claims, stacked list markers, `e.g.` runs,
//! newlines, quotes, capitalised words before a verb), lone surrogates and
//! a megabyte body. Every body answers without a panic, the reference's
//! answer where the golden file pins its short form, and ten times the
//! body within thirty times the time. The patterns' steps per code point
//! stay within a pinned bound, and twice the text within 2.2 times the
//! steps.

mod timing;

use bettermemory_core::pyre::memo;
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::unicode::cps;
use bettermemory_core::user_claims::{find_user_claims, first_unquoted_preference, PATTERNS};

/// `head + unit * (len / unit's length) + tail`.
fn body(head: &str, unit: &str, len: usize, tail: &str) -> Vec<u32> {
    let unit_len = unit.chars().count();
    cps(&format!("{head}{}{tail}", unit.repeat(len / unit_len)))
}

fn count(text: &[u32]) -> usize {
    find_user_claims(text).expect("every pattern builds").len()
}

const FAMILIES: [(&str, &str, &str, &str); 11] = [
    ("first person", "", "I prefer ", ""),
    ("quoted first person", "", "\"I prefer x\" ", ""),
    ("long possessive", "my ", "a ", "is"),
    ("long user's", "the user's ", "a ", " is"),
    ("capitals before the verb", "", "James ", "prefers"),
    ("e.g. run", "", "e.g. ", "I prefer"),
    ("newlines", "", "\n", ""),
    ("soft wraps", "", "x\n", ""),
    ("stacked list markers", "", "- ", "my x is y"),
    ("numbered markers", "", "1. ", "my x is y"),
    ("quotes", "", "\"", ""),
];

#[test]
fn every_family_is_linear_in_time() {
    for (name, head, unit, tail) in FAMILIES {
        let small = body(head, unit, 10_000, tail);
        let large = body(head, unit, 100_000, tail);
        timing::grows_within(
            name,
            30,
            &mut || timing::once(|| count(&small)),
            &mut || timing::once(|| count(&large)),
        );
    }
}

/// The answers at a megabyte, as the golden file pins them at 2,000
/// characters: a claim per sentence, none where every claim is quoted or
/// no sentence opens with the anchored shape.
#[test]
fn a_megabyte_of_each_family_answers() {
    const MB: usize = 1 << 20;
    let at = |head, unit, tail| count(&body(head, unit, MB, tail));
    assert_eq!(at("", "I prefer ", ""), 1);
    assert_eq!(at("", "\"I prefer x\" ", ""), 0);
    assert_eq!(at("my ", "a ", "is"), 0);
    assert_eq!(at("", "James ", "prefers"), 1);
    assert_eq!(at("", "\n", ""), 0);
    assert_eq!(at("", "- ", "my x is y"), 1);
    assert_eq!(at("", ". I like x", ""), MB / 10);
}

#[test]
fn surrogates_and_empty_bodies_answer() {
    assert_eq!(count(&[]), 0);
    assert_eq!(count(&[0xD800]), 0);
    assert_eq!(count(&[0xDFFF, 0x22, 0xD800, 0x22]), 0);
    let mut t = vec![0xD800, 0x20];
    t.extend(cps("I prefer tabs"));
    assert_eq!(count(&t), 1);
    let noise: Vec<u32> = [0x61, 0xD800, 0x2E, 0x20, 0xDFFF, 0x0A].repeat(100_000);
    assert_eq!(count(&noise), 0);
}

/// Steps per code point of each pattern's `finditer` over these runs, at
/// most (24.007 measured, `_PREFERENCE_RE` over the long possessive).
const STEPS_PER_CHAR: u64 = 25;

#[test]
fn the_patterns_take_linear_steps() {
    for (id, pattern, flags) in PATTERNS {
        let re = Regex::new_str(pattern, flags).expect("the engine builds it");
        for (name, head, unit, tail) in FAMILIES {
            let mut seen = Vec::new();
            for n in [20_000, 40_000] {
                let text = body(head, unit, n, tail);
                re.finditer(text.as_slice(), 0, isize::MAX)
                    .expect("no budget");
                let steps = memo::last_call().steps;
                println!("{id} over {name} at {}: {steps}", text.len());
                assert!(
                    steps <= STEPS_PER_CHAR * text.len() as u64,
                    "{id} over {name}: {steps} steps at {}",
                    text.len()
                );
                seen.push(steps);
            }
            assert!(
                seen[1] * 10 <= seen[0] * 22 + 10,
                "{id} over {name}: {seen:?}"
            );
        }
    }
}

/// A base near `usize::MAX` puts the match past every span, so it is
/// unquoted, as the reference's unbounded ints answer, in debug and
/// release alike: no add overflow, no wrap into a quoted span.
#[test]
fn a_base_past_usize_answers_unquoted() {
    let sentence = cps("I like x");
    for base in [usize::MAX, usize::MAX - 3, usize::MAX - 6] {
        assert_eq!(
            first_unquoted_preference(&sentence, base, &[(0, 20)]).expect("builds"),
            Some((0, 6)),
            "base {base}"
        );
    }
    assert_eq!(
        first_unquoted_preference(&sentence, usize::MAX - 6, &[(usize::MAX - 6, usize::MAX)])
            .expect("builds"),
        None
    );
}
