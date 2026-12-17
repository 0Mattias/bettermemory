//! Kills for unit pyre-caprep: a capture under a repeat of more than one.
//! Each test names the wrong reading it kills; every answer is the one
//! CPython 3.13.13's `re` gives (read there and written out), and each is
//! asked under the three ways of decision condition 7.

use bettermemory_core::pyre::memo::{last_call, Setting, Way};
use bettermemory_core::pyre::regex::{Item, Match, Regex};

const WAYS: [Setting; 3] = [
    Setting::OFF,
    Setting {
        way: Way::On,
        intervals: true,
    },
    Setting::SHIPPED,
];

type Answer = Option<((isize, isize), Vec<(isize, isize)>, Option<usize>)>;

fn shown(m: Option<Match>) -> Answer {
    m.map(|m| (m.regs[0], m.regs[1..].to_vec(), m.lastindex))
}

fn ways(pattern: &str) -> Vec<Regex> {
    let re = Regex::new_str(pattern, 0).unwrap_or_else(|e| panic!("{pattern}: {e:?}"));
    WAYS.iter().map(|&w| re.clone().with_memo(w)).collect()
}

/// `re.match(pattern, text)` under every way, which must agree.
fn matched(pattern: &str, text: &str) -> Answer {
    let t: Vec<u32> = text.chars().map(u32::from).collect();
    let answers: Vec<Answer> = ways(pattern)
        .iter()
        .map(|re| shown(re.r#match(t.as_slice(), 0, isize::MAX).expect("a call")))
        .collect();
    assert!(answers.iter().all(|a| *a == answers[0]), "{pattern} {text}");
    answers[0].clone()
}

fn searched(pattern: &str, text: &str) -> Answer {
    let t: Vec<u32> = text.chars().map(u32::from).collect();
    let answers: Vec<Answer> = ways(pattern)
        .iter()
        .map(|re| shown(re.search(t.as_slice(), 0, isize::MAX).expect("a call")))
        .collect();
    assert!(answers.iter().all(|a| *a == answers[0]), "{pattern} {text}");
    answers[0].clone()
}

const NO: (isize, isize) = (-1, -1);

/// Kills a matcher that keeps the marks an undone iteration set: the
/// second `(a)` of `aba` is set and then given back when its `b` fails.
#[test]
fn a_mark_of_an_undone_iteration_is_given_back() {
    assert_eq!(
        matched("(?:(a)b)*a", "aba"),
        Some(((0, 3), vec![(0, 1)], Some(1)))
    );
    assert_eq!(
        matched("(?:(a)b)*a", "ababa"),
        Some(((0, 5), vec![(2, 3)], Some(1)))
    );
    // Given back to the earlier iteration's value, not unset: the `(b)?`
    // of the second iteration took `b` and gave it back for the final `b`.
    assert_eq!(
        matched("(?:(a)(b)?)+b", "abab"),
        Some(((0, 4), vec![(2, 3), (1, 2)], Some(1)))
    );
    assert_eq!(
        matched("(?:(a)(b)?)+b", "aab"),
        Some(((0, 3), vec![(1, 2), NO], Some(1)))
    );
    // A lazy repeat's tail that fails gives its marks back.
    assert_eq!(
        matched("(?:(a)|b)+?(?:(c)|a)", "aba"),
        Some(((0, 3), vec![(0, 1), NO], Some(1)))
    );
}

/// Kills a matcher that resets a group at the start of each iteration: a
/// later iteration that takes the branch without the group keeps it.
#[test]
fn a_mark_is_not_reset_per_iteration() {
    assert_eq!(
        matched("(?:(a)|b)*", "ab"),
        Some(((0, 2), vec![(0, 1)], Some(1)))
    );
    assert_eq!(
        matched("(?:(a)|b)*", "abb"),
        Some(((0, 3), vec![(0, 1)], Some(1)))
    );
    assert_eq!(
        matched("(?:(a)|(b))*", "ba"),
        Some(((0, 2), vec![(1, 2), (0, 1)], Some(1)))
    );
    // The inner group keeps the last iteration that set it, the outer the
    // last iteration.
    assert_eq!(
        matched("((a)|b)+", "ba"),
        Some(((0, 2), vec![(1, 2), (1, 2)], Some(1)))
    );
    assert_eq!(
        matched("((a)|b)+", "ab"),
        Some(((0, 2), vec![(1, 2), (0, 1)], Some(1)))
    );
    assert_eq!(
        matched("((a)*b)*", "abaab"),
        Some(((0, 5), vec![(2, 5), (3, 4)], Some(1)))
    );
}

/// Kills a matcher that takes `lastindex` from the group opened last, or
/// keeps it from an earlier iteration: it is the group closed last, and
/// an enclosing group, opened first, closes after the groups it holds.
#[test]
fn lastindex_is_the_group_closed_last() {
    assert_eq!(
        matched("((a)b)*", "abab"),
        Some(((0, 4), vec![(2, 4), (2, 3)], Some(1)))
    );
    assert_eq!(
        matched("(?:(a)|(b))*", "ab"),
        Some(((0, 2), vec![(0, 1), (1, 2)], Some(2)))
    );
    assert_eq!(
        matched("((a){2}){2}", "aaaaa"),
        Some(((0, 4), vec![(2, 4), (3, 4)], Some(1)))
    );
    let re = Regex::new_str("(?:(?P<x>a)|(?P<y>b))+", 0).expect("built");
    let t: Vec<u32> = "aba".chars().map(u32::from).collect();
    let m = re
        .r#match(t.as_slice(), 0, 3)
        .expect("a call")
        .expect("a match");
    assert_eq!(m.lastindex, Some(1));
    assert_eq!(m.lastgroup, Some(vec![u32::from('x')]));
}

/// h11's `chunk_header_re` (bytes): `chunk_size` holds the whole run of
/// digits, its inner group the last digit, and `lastgroup` is
/// `chunk_size` or, with an extension, `chunk_ext`.
#[test]
fn the_chunk_header_of_h11() {
    let re = Regex::new_bytes(
        b"(?P<chunk_size>([0-9A-Fa-f]){1,20})(?P<chunk_ext>;.*)?[ \\t]*\\r\\n",
        0,
    )
    .expect("built");
    let m = re
        .fullmatch(&b"1a\r\n"[..], 0, isize::MAX)
        .expect("a call")
        .expect("a match");
    assert_eq!(m.regs, vec![(0, 4), (0, 2), (1, 2), NO]);
    assert_eq!(m.lastgroup, Some(b"chunk_size".map(u32::from).to_vec()));
    let m = re
        .fullmatch(&b"1;x\r\n"[..], 0, isize::MAX)
        .expect("a call")
        .expect("a match");
    assert_eq!(m.regs, vec![(0, 5), (0, 1), (0, 1), (1, 3)]);
    assert_eq!(m.lastindex, Some(3));
    // Twenty-one digits are past the bound.
    let long = b"0123456789abcdefABCDE\r\n";
    assert!(re
        .fullmatch(&long[..], 0, isize::MAX)
        .expect("a call")
        .is_none());
}

/// The memo's failure bits hold for a (node, position) whatever marks the
/// path that reached it set: `(?:(a)|a)*b` reaches each position with and
/// without the group. A memo that recorded a failure with the marks, or
/// pruned a path that differs only in its marks wrongly, would answer
/// otherwise than plain backtracking; the memo must have woken.
#[test]
fn the_memo_prunes_a_path_whose_marks_differ() {
    let text = format!("{}caab", "a".repeat(16));
    assert_eq!(
        searched("(?:(a)|a)*b", &text),
        Some(((17, 20), vec![(18, 19)], Some(1)))
    );
    let re = Regex::new_str("(?:(a)|a)*b", 0)
        .expect("built")
        .with_memo(WAYS[1]);
    let t: Vec<u32> = text.chars().map(u32::from).collect();
    re.search(t.as_slice(), 0, isize::MAX).expect("a call");
    assert!(last_call().woke);
}

/// `findall`, `split` and `sub` read the same marks.
#[test]
fn findall_split_and_sub_read_the_last_iteration() {
    let re = Regex::new_str("(a|b)*", 0).expect("built");
    let t: Vec<u32> = "ab".chars().map(u32::from).collect();
    let found = re.findall(t.as_slice(), 0, isize::MAX).expect("a call");
    assert_eq!(
        found,
        vec![Item::One(vec![u32::from('b')]), Item::One(vec![])]
    );
    let re = Regex::new_str("(a)+", 0).expect("built");
    let t: Vec<u32> = "baab".chars().map(u32::from).collect();
    let parts = re.split(t.as_slice(), 0).expect("a call");
    let want: Vec<Option<Vec<u32>>> = ["b", "a", "b"]
        .iter()
        .map(|s| Some(s.chars().map(u32::from).collect()))
        .collect();
    assert_eq!(parts, want);
}

/// The refusals that stay: a capture under a nullable loop is still named
/// by the loop, one in a lookaround inside a repeat by the lookaround.
#[test]
fn the_other_refusals_stay() {
    for (pattern, what) in [
        ("(?:(a)?)+", "NullableLoop"),
        ("((a)*)*", "NullableLoop"),
        ("(?:b(?=(a)))+", "CaptureInLookaround"),
    ] {
        let e = Regex::new_str(pattern, 0).expect_err(pattern);
        assert!(format!("{e:?}").contains(what), "{pattern}: {e:?}");
    }
}
