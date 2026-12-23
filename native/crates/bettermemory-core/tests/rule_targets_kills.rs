//! The branches of `rule_targets` one at a time, each answer the
//! reference's (`_rule_targets` under CPython 3.13): the lexer's comment,
//! quote, escape and punctuation states, the heredoc cut's delimiter
//! forms and ends, the redirection and `tee` reads, and the suffix and
//! worktree tests of `needs_check`.

use bettermemory_core::rule_targets::{
    bash_authored_targets, needs_check, strip_heredoc_bodies, tokens,
};
use bettermemory_core::unicode::{cps, to_string};

fn toks(text: &str) -> Option<Vec<String>> {
    tokens(&cps(text)).map(|t| t.iter().map(|w| to_string(w).unwrap()).collect())
}

fn targets(text: &str) -> Vec<String> {
    bash_authored_targets(&cps(text))
        .iter()
        .map(|w| to_string(w).unwrap())
        .collect()
}

fn strip(text: &str) -> (String, bool) {
    let (s, found) = strip_heredoc_bodies(&cps(text));
    (to_string(&s).unwrap(), found)
}

fn v(words: &[&str]) -> Option<Vec<String>> {
    Some(words.iter().map(|w| (*w).to_owned()).collect())
}

#[test]
fn a_comment_ends_a_word_and_the_command() {
    assert_eq!(toks("a#b"), v(&["a"]));
    assert_eq!(toks("a #b"), v(&["a"]));
}

#[test]
fn quotes_and_escapes() {
    assert_eq!(toks("\"a\\\"b\""), v(&["a\"b"]));
    assert_eq!(toks("'a\\'"), v(&["a\\"]));
    assert_eq!(toks("a\\ b"), v(&["a b"]));
    assert_eq!(toks("\"a\\nb\""), v(&["a\\nb"]));
    assert_eq!(toks("''"), v(&[""]));
    assert_eq!(toks("\"\"x"), v(&["x"]));
    assert_eq!(toks("'open"), None);
    assert_eq!(toks("a\\"), None);
}

#[test]
fn punctuation_runs_are_one_token() {
    assert_eq!(toks("a;;b"), v(&["a", ";;", "b"]));
    assert_eq!(toks("a&&|b"), v(&["a", "&&|", "b"]));
    assert_eq!(toks("x>>y"), v(&["x", ">>", "y"]));
    assert_eq!(toks("a(b)c"), v(&["a", "(", "b", ")", "c"]));
}

#[test]
fn a_newline_is_not_whitespace_but_tab_and_return_are() {
    assert_eq!(toks("a\nb"), v(&["a\nb"]));
    assert_eq!(toks("a\tb\rc"), v(&["a", "b", "c"]));
}

#[test]
fn heredoc_bodies_end_at_their_own_delimiter_line() {
    assert_eq!(
        strip("cat <<EOF >a.md\nx\nEOF"),
        ("cat <<EOF >a.md".to_owned(), true)
    );
    assert_eq!(
        strip("cat <<'EOF'\nx\nEOFX\nEOF\ny > b.md"),
        ("cat <<'EOF'\ny > b.md".to_owned(), true)
    );
    assert_eq!(
        strip("cat <<\"E\"\nEND\n"),
        ("cat <<\"E\"".to_owned(), true)
    );
    assert_eq!(strip("x <<-Q\nQ"), ("x <<-Q".to_owned(), true));
    assert_eq!(strip("cat <<EOF"), ("cat <<EOF".to_owned(), true));
    assert_eq!(strip("<< EOF\n EOF\nEOF"), ("<< EOF\nEOF".to_owned(), true));
    assert_eq!(strip("echo a > b"), ("echo a > b".to_owned(), false));
}

#[test]
fn redirections_and_tee() {
    assert_eq!(targets("echo a | tee -a -i x.md"), ["x.md"]);
    assert!(targets("tee -- -x.md").is_empty());
    assert_eq!(targets("echo > >(cat)"), [">("]);
    assert!(targets("echo a >&1 x.md").is_empty());
    assert_eq!(targets("echo 1>x.md"), ["x.md"]);
    assert_eq!(targets("echo a > b > c.md"), ["b", "c.md"]);
    assert!(targets("echo a >").is_empty());
    assert!(targets("echo a > /dev/null").is_empty());
}

#[test]
fn prose_suffixes_and_the_worktree() {
    let n = |p: &str, w: Option<&str>| needs_check(&cps(p), w.map(cps).as_deref());
    assert!(!n("/dev/null", None));
    assert!(n("/a/notes.MD", None));
    assert!(!n("/a/.md", None));
    assert!(!n("/a/x.", None));
    assert!(!n("/a/x.json", Some("/a")));
    assert!(n("/ab/x.json", Some("/a")));
    assert!(!n("/a", Some("/a/")));
    assert!(n("/a/../b/x.py", Some("/a")));
    assert!(!n("/x.py", Some("/")));
}
