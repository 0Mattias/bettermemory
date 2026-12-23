//! Hostile commands through `rule_targets`: a command of 1,000,000 code
//! points through the lexer, an unclosed quote as long, 10,000 heredocs,
//! a run of `<<` the heredoc pattern backtracks over, lone surrogates and
//! NUL, and time linear in the command's length.

mod timing;

use bettermemory_core::rule_targets::{
    bash_authored_targets, needs_check, strip_heredoc_bodies, tokens,
};
use bettermemory_core::unicode::cps;

#[test]
fn a_command_of_a_million_code_points() {
    let long = cps(&"echo a > b.md; ".repeat(70_000));
    let got = bash_authored_targets(&long);
    assert_eq!(got.len(), 70_000);
    assert!(got.iter().all(|t| *t == cps("b.md")));
    let mut open = cps("echo '");
    open.extend(std::iter::repeat_n(u32::from('x'), 1_000_000));
    assert_eq!(tokens(&open), None);
    assert!(bash_authored_targets(&open).is_empty());
}

#[test]
fn ten_thousand_heredocs() {
    let text = cps(&"cat <<EOF > a.md\nbody\nEOF\n".repeat(10_000));
    let (stripped, found) = strip_heredoc_bodies(&text);
    assert!(found);
    assert!(stripped.len() < text.len());
    // Each target runs on to the next statement's first word, as the
    // reference's lexer reads a newline as part of a word.
    let got = bash_authored_targets(&text);
    assert_eq!(got.len(), 10_000);
    assert_eq!(got[0], cps("a.md\ncat"));
    assert_eq!(got[9_999], cps("a.md\n"));
}

#[test]
fn a_run_the_heredoc_pattern_backtracks_over() {
    let text = cps(&"<<".repeat(50_000));
    let _ = strip_heredoc_bodies(&text);
    let text = cps(&format!("cat <<{}", "E".repeat(200_000)));
    let (_, found) = strip_heredoc_bodies(&text);
    assert!(found);
}

#[test]
fn lone_surrogates_and_nul() {
    let mut text = cps("echo");
    text.extend([
        u32::from(' '),
        u32::from('>'),
        u32::from(' '),
        0xD800,
        0,
        u32::from('.'),
        u32::from('m'),
        u32::from('d'),
    ]);
    let got = bash_authored_targets(&text);
    assert_eq!(got.len(), 1);
    assert!(needs_check(&got[0], None));
}

#[test]
fn the_lexer_is_linear() {
    let run = |n: usize| {
        let text = cps(&"echo 'a b' \"c\\\"d\" | tee x.md >> y.txt; ".repeat(n));
        bash_authored_targets(&text)
    };
    timing::grows_within(
        "targets of 2,000 and 20,000 commands",
        timing::TENFOLD,
        &mut || timing::once(|| run(2_000)),
        &mut || timing::once(|| run(20_000)),
    );
}

#[test]
fn the_heredoc_cut_is_linear() {
    let run = |n: usize| {
        let text = cps(&"cat <<EOF > a.md\nbody line\nEOF\n".repeat(n));
        strip_heredoc_bodies(&text)
    };
    timing::grows_within(
        "heredocs: 1,000 and 10,000",
        timing::TENFOLD,
        &mut || timing::once(|| run(1_000)),
        &mut || timing::once(|| run(10_000)),
    );
}
