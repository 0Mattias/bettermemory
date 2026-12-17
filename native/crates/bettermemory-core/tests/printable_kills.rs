//! `printable::quoted_name` (stated difference D1 of the membership
//! lines, ENG-335) against the implementations that would pass a shallow
//! test: one that escapes before JSON (not injective), one that misses a
//! lookalike or an invisible character, one that escapes a plain name or
//! a mark on a letter (overdone), one that writes a lone surrogate as
//! half of a pair, and one that leaks into `quoted`, whose other callers
//! keep the reference's bytes.

use bettermemory_core::json;
use bettermemory_core::membership_lines as ml;
use bettermemory_core::printable::{
    default_ignorable, quoted, quoted_name, quoted_name_into, unprintable, DEFAULT_IGNORABLE,
    NAME_INVISIBLE, NAME_QUOTE_LIKE, QUOTE_LIKE,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode;
use std::collections::HashSet;

fn cps(text: &str) -> PyStr {
    unicode::cps(text)
}

fn s(text: &[u32]) -> String {
    text.iter()
        .map(|&c| char::from_u32(c).map_or_else(|| format!("<{c:04X}>"), String::from))
        .collect()
}

/// The value `quoted_name`'s text decodes to under JSON.
fn decoded(text: &[u32]) -> PyStr {
    match json::loads(text) {
        Ok(PyValue::Str(ref v)) => v.clone(),
        other => panic!("{} does not decode to a str: {other:?}", s(text)),
    }
}

/// Whether `quoted_name` may leave `cp` raw at all, whatever precedes it.
fn never_raw(cp: u32) -> bool {
    unprintable(cp)
        || default_ignorable(cp)
        || NAME_QUOTE_LIKE.contains(&cp)
        || NAME_INVISIBLE.contains(&cp)
        || QUOTE_LIKE.contains(&cp)
        || matches!(unicode::category(cp), "Pi" | "Pf")
        || (0xD800..0xE000).contains(&cp)
}

/// The sweep's alphabet: what the escapes spell, controls, quote marks,
/// lookalikes, invisible characters, surrogates, astral characters, marks.
const ALPHABET: [u32; 38] = [
    0x61, 0x30, 0x20, 0x44, 0x22, 0x5C, 0x09, 0x6E, 0x75, 0x78, 0x31, 0x62, 0x0A, 0x1B, 0x7F, 0x85,
    0xAD, 0xE9, 0x301, 0x30B, 0x34F, 0x2033, 0x201D, 0x200B, 0x2028, 0x202E, 0x275D, 0x2800,
    0x3164, 0xE000, 0xFE0F, 0xD800, 0xDBFF, 0xDC00, 0xDFFF, 0x10000, 0x1F676, 0xE0001,
];

fn sweep() -> Vec<PyStr> {
    let mut out: Vec<PyStr> = vec![Vec::new()];
    for &a in &ALPHABET {
        out.push(vec![a]);
        for &b in &ALPHABET {
            out.push(vec![a, b]);
            for &c in &[0x5C, 0x6E, 0x22, 0x30B, 0xDC00] {
                out.push(vec![a, b, c]);
            }
        }
    }
    out
}

/// A lone high surrogate directly before a lone low one: JSON decoding
/// joins the two escapes into one astral character.
fn joins(text: &[u32]) -> bool {
    text.windows(2)
        .any(|w| (0xD800..0xDC00).contains(&w[0]) && (0xDC00..0xE000).contains(&w[1]))
}

#[test]
fn default_ignorable_table_is_sorted_disjoint_and_merged() {
    for w in DEFAULT_IGNORABLE.windows(2) {
        assert!(w[0].0 <= w[0].1, "{:X?}", w[0]);
        assert!(
            w[0].1 + 1 < w[1].0,
            "{:X?} and {:X?} touch or overlap",
            w[0],
            w[1]
        );
    }
    let count: u32 = DEFAULT_IGNORABLE.iter().map(|&(lo, hi)| hi - lo + 1).sum();
    assert_eq!(
        count, 4_174,
        "Default_Ignorable_Code_Point of 15.1.0 holds 4,174"
    );
    for cp in 0..0x11_0000 {
        let listed = DEFAULT_IGNORABLE
            .iter()
            .any(|&(lo, hi)| lo <= cp && cp <= hi);
        assert_eq!(default_ignorable(cp), listed, "U+{cp:04X}");
    }
}

/// Default_Ignorable_Code_Point is Other_Default_Ignorable_Code_Point,
/// Cf and Variation_Selector, less White_Space, U+FFF9 to U+FFFB, U+13430
/// to U+1343F and Prepended_Concatenation_Mark (DerivedCoreProperties):
/// every Cf of the crate's tables outside those is in the table.
#[test]
fn every_format_character_is_ignorable_but_the_excepted() {
    let excepted = |cp: u32| {
        matches!(cp, 0x600..=0x605 | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x110BD | 0x110CD)
            || (0xFFF9..=0xFFFB).contains(&cp)
            || (0x13430..=0x1343F).contains(&cp)
    };
    for cp in 0..0x11_0000 {
        if unicode::category(cp) == "Cf" {
            assert_eq!(default_ignorable(cp), !excepted(cp), "U+{cp:04X}");
        }
    }
}

#[test]
fn the_named_characters_are_escaped() {
    for cp in [
        0x275D, 0x275E, 0x1F676, 0x1F677, 0x1F678, 0x2057, 0x2034, 0x05F3, 0x3164, 0x115F, 0xFFA0,
        0x2800, 0x034F, 0x17B4,
    ] {
        for text in [vec![cp], vec![0x61, cp, 0x62], vec![0x20, cp]] {
            let q = quoted_name(&text);
            assert!(!q.contains(&cp), "U+{cp:04X} raw in {}", s(&q));
            assert_eq!(decoded(&q), text);
        }
    }
    assert_eq!(s(&quoted_name(&[0x1F676])), "\"\\ud83d\\ude76\"");
    assert_eq!(s(&quoted_name(&[0x2800])), "\"\\u2800\"");
}

/// Escaping after JSON, never before: a control and its escape's ASCII
/// spelling print apart (the reference's `quoted` prints them alike).
#[test]
fn the_three_pairs_print_apart() {
    for (a, b) in [
        ("a\nb", "a\\nb"),
        ("\u{1b}", "\\x1b"),
        ("\u{202e}", "\\u202e"),
    ] {
        assert_eq!(quoted(&cps(a)), quoted(&cps(b)), "the reference's pair");
        assert_ne!(quoted_name(&cps(a)), quoted_name(&cps(b)), "{a:?}");
    }
    assert_eq!(s(&quoted_name(&cps("a\nb"))), "\"a\\nb\"");
    assert_eq!(s(&quoted_name(&cps("a\\nb"))), "\"a\\\\nb\"");
    assert_eq!(s(&quoted_name(&cps("\u{1b}"))), "\"\\u001b\"");
    assert_eq!(s(&quoted_name(&cps("\u{7f}\u{85}"))), "\"\\u007f\\u0085\"");
}

/// A lone surrogate is written in uppercase hex, so a pair of lone ones
/// prints apart from the astral character whose pair they spell.
#[test]
fn a_lone_surrogate_is_not_half_a_pair() {
    assert_eq!(s(&quoted_name(&[0xD800])), "\"\\uD800\"");
    assert_eq!(s(&quoted_name(&[0xDB40, 0xDC01])), "\"\\uDB40\\uDC01\"");
    assert_eq!(s(&quoted_name(&[0xE0001])), "\"\\udb40\\udc01\"");
    assert_eq!(decoded(&quoted_name(&[0xDC80])), vec![0xDC80]);
}

/// Every code point alone decodes back to itself, and nothing a reader
/// could take for a quote or miss as invisible comes through raw.
#[test]
fn every_code_point_round_trips() {
    for cp in 0..0x11_0000u32 {
        let q = quoted_name(&[cp]);
        assert_eq!(decoded(&q), vec![cp], "U+{cp:04X}: {}", s(&q));
        let inner = &q[1..q.len() - 1];
        if never_raw(cp) || cp < 0x20 || cp == 0x22 || cp == 0x5C {
            assert!(inner[0] == u32::from(b'\\'), "U+{cp:04X} raw");
        } else {
            assert_eq!(
                q,
                quoted(&[cp]),
                "U+{cp:04X}: a plain character as the reference"
            );
        }
    }
}

/// Distinct values print distinct texts, each decoding to its value, over
/// the sweep; `quoted` prints some of them alike.
#[test]
fn injective_over_the_sweep() {
    let texts = sweep();
    let mut seen: HashSet<PyStr> = HashSet::new();
    let mut alike = HashSet::new();
    for t in &texts {
        let q = quoted_name(t);
        assert!(seen.insert(q.clone()), "{} prints like another value", s(t));
        alike.insert(quoted(t));
        if !joins(t) {
            assert_eq!(decoded(&q), *t, "{}", s(t));
        }
    }
    assert_eq!(seen.len(), texts.len());
    assert!(
        alike.len() < texts.len(),
        "the reference's `quoted` is not injective here"
    );
}

/// A text with no character `quoted_name` adds an escape for prints as
/// the reference's `quoted` prints it.
#[test]
fn a_plain_text_prints_as_the_reference() {
    for t in sweep() {
        // A double mark after an escape is escaped too (the base fix), so
        // texts holding one are compared in the base rule's own test.
        let added = t.iter().any(|&c| {
            c == 0x030B
                || c == 0x030E
                || unprintable(c)
                || default_ignorable(c)
                || NAME_QUOTE_LIKE.contains(&c)
                || NAME_INVISIBLE.contains(&c)
        });
        if !added {
            assert_eq!(quoted_name(&t), quoted(&t), "{}", s(&t));
        }
    }
    for name in [
        "alpha",
        "caf\u{e9} \u{4e00}",
        "C:\\work\\alpha",
        "o\u{30b}",
        "tab\there",
    ] {
        assert_eq!(quoted_name(&cps(name)), quoted(&cps(name)), "{name:?}");
    }
}

/// U+030B and U+030E stand raw only on a letter or a digit of the
/// value: kept there, escaped at the start, on a space or a quote, and
/// after any escape, where `quoted` keeps them raw on the escape's last
/// hex digit (drawn as a double quote over it).
#[test]
fn the_combining_base_rule() {
    assert_eq!(s(&quoted_name(&cps("o\u{30b}"))), "\"o\u{30b}\"");
    assert_eq!(s(&quoted_name(&cps("5\u{30e}"))), "\"5\u{30e}\"");
    assert_eq!(
        s(&quoted_name(&cps("e\u{301}\u{30b}"))),
        "\"e\u{301}\u{30b}\""
    );
    assert_eq!(s(&quoted_name(&cps("\u{30b}"))), "\"\\u030b\"");
    assert_eq!(s(&quoted_name(&cps(" \u{30b}"))), "\" \\u030b\"");
    assert_eq!(s(&quoted_name(&cps("\"\u{30b}"))), "\"\\\"\\u030b\"");
    for (text, want) in [
        ("\u{201d}\u{30b}", "\"\\u201d\\u030b\""),
        ("\u{1b}\u{30e}", "\"\\u001b\\u030e\""),
        ("\t\u{30b}", "\"\\t\\u030b\""),
        ("o\u{fe0f}\u{30b}", "\"o\\ufe0f\\u030b\""),
        ("\u{30b}\u{30b}", "\"\\u030b\\u030b\""),
    ] {
        let q = quoted_name(&cps(text));
        assert_eq!(s(&q), want, "{text:?}");
        assert_ne!(
            q,
            quoted(&cps(text)),
            "{text:?}: the reference keeps the mark raw"
        );
    }
}

/// `quoted` is untouched: its other callers (the tally's evidence line,
/// the store's refusals, the project file) keep the reference's bytes.
#[test]
fn quoted_keeps_the_reference() {
    assert_eq!(s(&quoted(&cps("a\nb"))), "\"a\\\\nb\"");
    assert_eq!(
        s(&quoted(&[0x275D, 0x2800, 0xD800])),
        "\"\u{275d}\u{2800}\\\\ud800\""
    );
    assert_eq!(s(&quoted(&[0x1B])), "\"\\\\x1b\"");
}

/// The membership lines quote through `quoted_name`, ids still through
/// `printable` alone.
#[test]
fn the_lines_use_the_corrected_quoting() {
    let name = cps("x\ny\u{275d}");
    let named = ml::named(&name, &cps("P\n1"));
    let mut want = quoted_name(&name);
    want.extend(cps(" (P\\n1)"));
    assert_eq!(named, want);
    let mut buf = cps("> ");
    quoted_name_into(&name, &mut buf);
    assert_eq!(buf[2..], quoted_name(&name)[..]);
}
