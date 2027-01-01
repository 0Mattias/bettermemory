//! Cases a plausible wrong user-claim detector or gate fails, each with
//! the reference's answer (CPython 3.13.13, `handlers/write_gates.py` at
//! bdb2e35a): the sentence's offset counted with its lead, quotation
//! exempting the first-person leg only, the apostrophe translation and the
//! hard-wrap repair before the spans are measured, the split's two
//! exceptions, the legs' order, case where the claim pattern holds it and
//! not elsewhere, and the gate's three ways out.

use bettermemory_core::durability::{in_quoted_span, quoted_spans};
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::Category;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::user_claims::{
    find_user_claims, first_unquoted_preference, sentence_spans, translate_apostrophes,
    user_claim_gate, user_claim_hint, PREFERENCE_RE,
};

/// The hits as (phrase, sentence).
fn hits(body: &str) -> Vec<(String, String)> {
    find_user_claims(&cps(body))
        .expect("every pattern builds")
        .iter()
        .map(|h| {
            (
                to_string(&h.phrase).unwrap(),
                to_string(&h.sentence).unwrap(),
            )
        })
        .collect()
}

fn one(phrase: &str, sentence: &str) -> Vec<(String, String)> {
    vec![(phrase.to_owned(), sentence.to_owned())]
}

/// A quotation is measured on the whole text, so a match is tested at the
/// sentence's offset plus the lead the strips and the list marker cut. An
/// offset without the lead puts the match outside the quotation here.
#[test]
fn the_lead_counts_into_the_offset() {
    assert!(hits("- \"I prefer tabs\" x").is_empty());
    assert!(hits("   \"I prefer tabs\" x").is_empty());
    assert!(hits("x. 1.  > \"I prefer tabs\" x").is_empty());
    // A quotation the split cuts through still holds the later sentence.
    assert!(hits("He said \"the rule. I prefer tabs\" in the end.").is_empty());
    assert_eq!(
        hits("He said \"the rule. I prefer tabs in the end."),
        one("I prefer", "I prefer tabs in the end.")
    );
}

/// Only `_PREFERENCE_RE` is exempted inside a quotation; the first
/// unquoted match of it is taken, after quoted ones.
#[test]
fn quotation_exempts_the_first_person_leg_only() {
    assert!(hits("\"I prefer tabs\" said the owner.").is_empty());
    assert!(hits("\u{201c}I prefer tabs\u{201d} said the owner.").is_empty());
    assert_eq!(
        hits("\"The user prefers tabs\" said nobody."),
        one("The user prefers", "\"The user prefers tabs\" said nobody.")
    );
    assert_eq!(
        hits("\"I prefer tabs\" and I prefer spaces"),
        one("I prefer", "\"I prefer tabs\" and I prefer spaces")
    );
    assert_eq!(
        hits("\"I prefer tabs\" and the user prefers spaces"),
        one(
            "the user prefers",
            "\"I prefer tabs\" and the user prefers spaces"
        )
    );
    // A single curly pair is an apostrophe after the translation, never a
    // quotation.
    assert_eq!(
        hits("\u{2018}I prefer tabs\u{2019} said the owner."),
        one("I prefer", "'I prefer tabs' said the owner.")
    );
}

/// The apostrophes are translated before matching, and the phrase and the
/// sentence come from the translated text.
#[test]
fn the_apostrophes_are_translated_and_kept_translated() {
    assert_eq!(
        hits("I\u{2019}m using zsh"),
        one("I'm using", "I'm using zsh")
    );
    assert_eq!(
        hits("The user\u{2019}s editor is vim"),
        one("The user's editor is", "The user's editor is vim")
    );
    let t = cps("a\u{2018}b\u{2019}c\u{201c}");
    assert_eq!(translate_apostrophes(&t), cps("a'b'c\u{201c}"));
}

/// A soft wrap is joined before the sentences are cut and before the
/// quotations are measured; a hard break is not.
#[test]
fn the_hard_wrap_is_repaired_first() {
    assert!(hits("Notes on the build\nmy editor is vim").is_empty());
    assert_eq!(
        hits("Notes on the build.\nmy editor is vim"),
        one("my editor is", "my editor is vim")
    );
    assert_eq!(
        hits("Notes on the build:\nmy editor is vim"),
        one("my editor is", "my editor is vim")
    );
    assert_eq!(
        hits("x\n- my editor is vim"),
        one("my editor is", "my editor is vim")
    );
    assert!(hits("\"I prefer\ntabs\" said the owner.").is_empty());
    assert_eq!(
        hits("\"I prefer\n\ntabs\" said the owner."),
        one("I prefer", "\"I prefer")
    );
}

#[test]
fn the_split_keeps_e_g_and_i_e() {
    let spans = |t: &str| sentence_spans(&cps(t)).unwrap();
    assert_eq!(spans("e.g. one"), vec![(0, 8)]);
    assert_eq!(spans("i.e. one"), vec![(0, 8)]);
    assert_eq!(spans("free.g. one"), vec![(0, 7), (8, 11)]);
    assert_eq!(spans("One.  Two\n\nThree"), vec![(0, 4), (6, 9), (11, 16)]);
    assert_eq!(spans(""), vec![(0, 0)]);
    assert_eq!(
        hits("We saw it, e.g. I prefer tabs"),
        one("I prefer", "We saw it, e.g. I prefer tabs")
    );
}

/// The first-person leg is tried first, whatever comes first in the
/// sentence; one hit per sentence at most.
#[test]
fn the_legs_are_tried_in_order() {
    assert_eq!(
        hits("The user prefers x and I like y"),
        one("I like", "The user prefers x and I like y")
    );
    assert_eq!(
        hits("Fine. I prefer tabs. James prefers spaces."),
        vec![
            ("I prefer".to_owned(), "I prefer tabs.".to_owned()),
            (
                "James prefers".to_owned(),
                "James prefers spaces.".to_owned()
            ),
        ]
    );
    assert_eq!(hits("I prefer a and I like b").len(), 1);
}

/// `_USER_CLAIM_RE` holds case only where its scoped groups say so;
/// `_PREFERENCE_RE` folds case everywhere.
#[test]
fn case_is_held_where_the_pattern_holds_it() {
    assert!(hits("james prefers tabs").is_empty());
    assert!(hits("JAMES prefers tabs").is_empty());
    assert!(hits("CI prefers it").is_empty());
    assert!(hits("Holly likes dark mode").is_empty());
    assert!(hits("Allegedly hates dark mode").is_empty());
    assert_eq!(
        hits("James PREFERS tabs"),
        one("James PREFERS", "James PREFERS tabs")
    );
    assert_eq!(
        hits("THE USER IS here"),
        one("THE USER IS", "THE USER IS here")
    );
    assert_eq!(
        hits("MY EDITOR IS VIM"),
        one("MY EDITOR IS", "MY EDITOR IS VIM")
    );
    // The anchored branch holds only at the sentence's start, after the
    // list marker is cut.
    assert!(hits("The note says my editor is vim").is_empty());
    assert!(hits("my a b c d e is x").is_empty());
    assert!(hits("I want you to stop").is_empty());
    assert_eq!(hits("I want yourself"), one("I want", "I want yourself"));
}

/// `first_unquoted_preference` tests each match as `in_quoted_span`
/// does, over every offset a sentence could start at.
#[test]
fn the_quotation_test_answers_as_the_scan() {
    let text = cps("\"I like a\" I like b \"I like c\" \"\" I like d \u{201c}I like e\u{201d}");
    let spans = quoted_spans(&text);
    let (pattern, flags) = PREFERENCE_RE;
    let re = Regex::new_str(pattern, flags).unwrap();
    for base in 0..=text.len() {
        let sentence = &text[base..];
        let got = first_unquoted_preference(sentence, base, &spans).unwrap();
        let want = re
            .finditer(sentence, 0, isize::MAX)
            .unwrap()
            .iter()
            .map(|m| {
                let (a, b) = m.span(0).unwrap();
                (a as usize, b as usize)
            })
            .find(|&(a, b)| !in_quoted_span(&spans, base + a, base + b));
        assert_eq!(got, want, "{base}");
    }
    assert_eq!(
        first_unquoted_preference(&text, 0, &spans).unwrap(),
        Some((11, 17))
    );
}

fn scopes() -> PyValue {
    PyValue::List(vec![PyValue::str("projects:demo"), PyValue::str("global")])
}

#[test]
fn the_gate_s_three_ways_out() {
    let body = cps("James prefers tabs.");
    // user-inference passes before the detector and leaves the list.
    let v = user_claim_gate(Category::UserInference, &body, &scopes(), false).unwrap();
    assert!(v.hits.is_none() && v.reject.is_none());
    // Acknowledged: the hits are stored, and it passes.
    let v = user_claim_gate(Category::Fact, &body, &scopes(), true).unwrap();
    assert_eq!(v.hits.as_ref().map(Vec::len), Some(1));
    assert!(v.reject.is_none());
    // No hit: an empty list is stored, and it passes.
    let v = user_claim_gate(Category::Ambient, &cps("A fact."), &scopes(), false).unwrap();
    assert_eq!(v.hits, Some(vec![]));
    assert!(v.reject.is_none());
    // Else a refusal naming the category, the scopes as given.
    let v = user_claim_gate(Category::Ambient, &body, &scopes(), false).unwrap();
    let reject = v.reject.expect("a refusal");
    let keys: Vec<&str> = reject.event_kwargs.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        keys,
        ["status", "scopes", "forced", "category", "claim_phrases"]
    );
    assert_eq!(reject.event_kwargs[1].1, scopes());
    assert_eq!(reject.event_kwargs[2].1, PyValue::Bool(false));
    assert_eq!(reject.event_kwargs[3].1, PyValue::str("ambient"));
    let PyValue::Dict(response) = &reject.response else {
        panic!("a dict");
    };
    assert_eq!(
        response[2].1,
        PyValue::Str(user_claim_hint(Category::Ambient))
    );
    let hint = to_string(&user_claim_hint(Category::Fact)).unwrap();
    assert!(hint
        .starts_with("Not written. The body reads as a claim about a person, and `fact` would "));
    assert!(hint.contains("category='user-inference', which keeps it as an inference"));
}
