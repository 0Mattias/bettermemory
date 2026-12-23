//! The branches of `capture_hook`'s pure parts one at a time, each answer
//! the reference's (`capture_hook` under CPython 3.13): the suffix rule of
//! `stem`, the substring test of `unflushed_reply` across whitespace and
//! repeated prefixes, the rows `read_stretch` skips or counts, and the
//! envelope cut of `owner_probe::probe_text`.

use bettermemory_core::capture_hook::{read_stretch, stem, unflushed_reply, Stretch};
use bettermemory_core::owner_probe::{probe, probe_text};
use bettermemory_core::unicode::{cps, to_string};

fn stemmed(p: &str) -> String {
    to_string(stem(&cps(p))).unwrap()
}

#[test]
fn stem_drops_only_a_last_inner_suffix() {
    assert_eq!(stemmed("/d/x.tar.gz"), "x.tar");
    assert_eq!(stemmed("/d/.b"), ".b");
    assert_eq!(stemmed("a."), "a.");
    assert_eq!(stemmed("/d/s1.jsonl"), "s1");
}

fn tail(t: &str) -> Stretch {
    Stretch {
        tail: cps(t),
        ..Stretch::default()
    }
}

#[test]
fn a_reply_already_in_the_tail_is_flushed() {
    assert_eq!(unflushed_reply(&tail("x"), &cps("  \n ")), 0);
    assert_eq!(unflushed_reply(&tail("a  b\nc"), &cps("a b c")), 0);
    assert_eq!(unflushed_reply(&tail("aaab"), &cps("aab")), 0);
    assert_eq!(unflushed_reply(&tail("abacabab"), &cps("abab")), 0);
    assert_eq!(unflushed_reply(&tail("abacaba"), &cps("abab")), 4);
    // Code points, not bytes.
    assert_eq!(unflushed_reply(&tail(""), &cps("\u{e9} x")), 3);
}

fn stretch(lines: &[&str]) -> Stretch {
    let data = lines.join("\n");
    read_stretch(data.as_bytes(), &probe).unwrap()
}

#[test]
fn rows_the_stretch_skips() {
    let user = r#"{"type":"user","timestamp":"t1","message":{"role":"user","content":"hello"}}"#;
    let tool = r#"{"type":"user","timestamp":"t0","message":{"role":"user","content":"x"},"k":"tool_result"}"#;
    let got = stretch(&[tool, "  ", "[1]", "{bad", user]);
    assert_eq!(got.chars, 5);
    assert_eq!(got.since, Some(cps("t1")));
    assert_eq!(got.prompt_times, vec![cps("t1")]);
}

#[test]
fn the_tail_joins_replies_and_a_prompt_clears_it() {
    let reply = |t: &str| {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{t}"}}]}}}}"#
        )
    };
    let user = r#"{"type":"user","message":{"role":"user","content":"hey"}}"#;
    let (a, b, c) = (reply("one"), reply("two"), reply("three"));
    let got = stretch(&[&a, user, &b, &c]);
    assert_eq!(got.tail, cps("two\nthree"));
    assert_eq!(got.chars, 3 + 3 + 3 + 5);
    assert!(got.since.is_none());
}

#[test]
fn a_compaction_marks_the_stretch_by_either_field() {
    let a = r#"{"subtype":"compact_boundary","timestamp":"t9"}"#;
    let got = stretch(&[a]);
    assert!(got.compacted);
    assert_eq!(got.since, Some(cps("t9")));
}

#[test]
fn a_line_nested_past_the_decoder_raises_recursion() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let e = read_stretch(deep.as_bytes(), &probe).unwrap_err();
    assert_eq!(e.class, "RecursionError");
}

#[test]
fn the_probe_cuts_envelopes_in_any_case() {
    let p = |t: &str, cut: bool| to_string(&probe_text(&cps(t), cut).unwrap()).unwrap();
    assert_eq!(
        p(
            "<system-reminder>x</system-reminder> hi <command-name>/a</command-name>",
            false
        ),
        "  hi <command-name>/a</command-name>"
    );
    assert_eq!(p("<SYSTEM-REMINDER>\nx\n</System-Reminder>hi", true), " hi");
}
