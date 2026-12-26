//! The conversational lane (`search_lane`): the query's temporal reading,
//! a record's anchor day, the scaffold class and its numerals.
//!
//! The reference reads the query with `re` patterns over `query.lower()`;
//! here each pattern is matched by hand, position by position, with `re`'s
//! Unicode classes (`\w`, `\d`, `\s`, `\b`) and its backtracking where it
//! changes the result. Dates are proleptic ordinals (0001-01-01 is 1), with
//! `datetime.date`'s range and its errors.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::datetime::{days_in_month, ord_to_ymd, ymd_to_ord, DateTime};
use crate::lexicon::stem_token;
use crate::unicode;

use super::SearchError;

/// The scaffold surface forms (`_CONV_SCAFFOLD_SURFACE`).
pub const SCAFFOLD_SURFACE: &[&str] = &[
    "day",
    "days",
    "week",
    "weeks",
    "weekend",
    "month",
    "months",
    "year",
    "years",
    "ago",
    "yesterday",
    "today",
    "last",
    "latest",
    "first",
    "earliest",
    "past",
    "recent",
    "recently",
    "current",
    "currently",
    "many",
    "much",
    "long",
    "total",
    "time",
    "times",
    "since",
    "between",
    "order",
    "passed",
    "once",
    "twice",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
];

/// `_CONV_TIME_UNIT_SURFACE`.
pub const TIME_UNIT_SURFACE: &[&str] = &[
    "day", "days", "week", "weeks", "weekend", "month", "months", "year", "years",
];

/// `_MONTH_NAMES`.
pub const MONTH_NAMES: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// `_CONV_MAY_CONTEXT_WORDS`.
pub const MAY_CONTEXT_WORDS: &[&str] = &[
    "in", "last", "during", "by", "until", "since", "for", "next", "this", "early", "late", "mid",
];

/// `_CONV_MAY_MODAL_FOLLOWERS`.
pub const MAY_MODAL_FOLLOWERS: &[&str] = &[
    "be", "have", "has", "not", "also", "still", "never", "just", "only", "even", "already",
    "well", "actually", "need", "needs", "want", "require", "requires", "cause", "take", "help",
    "seem", "seems", "work", "look", "get", "become", "make", "break", "fail", "mean", "differ",
    "vary", "change", "depend", "use", "include", "apply", "affect", "result", "lead", "contain",
    "involve", "run", "return", "throw", "raise", "crash", "hang", "conflict", "explain",
    "indicate", "suggest", "show", "appear", "exist", "occur", "happen", "come", "go", "do",
    "prove", "turn", "end", "start", "stop", "block", "prevent", "allow", "let", "keep", "hold",
    "lose", "miss", "skip", "ignore", "override", "expire", "drop", "leak", "matter", "sound",
    "feel",
];

/// `_CONV_ANCHOR_SCAN_CHARS`.
const ANCHOR_SCAN_CHARS: usize = 200;

struct Stems {
    scaffold: HashSet<String>,
    time_unit: HashSet<String>,
}

fn stems() -> &'static Stems {
    static STEMS: OnceLock<Stems> = OnceLock::new();
    STEMS.get_or_init(|| Stems {
        scaffold: SCAFFOLD_SURFACE.iter().map(|w| stem_token(w)).collect(),
        time_unit: TIME_UNIT_SURFACE.iter().map(|w| stem_token(w)).collect(),
    })
}

/// `_CONV_SCAFFOLD_STEMS`, sorted.
pub fn scaffold_stems() -> Vec<String> {
    let mut v: Vec<String> = stems().scaffold.iter().cloned().collect();
    v.sort();
    v
}

/// `_CONV_TIME_UNIT_STEMS`, sorted.
pub fn time_unit_stems() -> Vec<String> {
    let mut v: Vec<String> = stems().time_unit.iter().cloned().collect();
    v.sort();
    v
}

/// `str.isdigit()` of a token.
fn is_digit_token(t: &str) -> bool {
    !t.is_empty() && t.chars().all(|c| unicode::is_digit(c as u32))
}

/// `_conv_scaffold_terms`: the query tokens, in order, the scaffold floor
/// reprices.
pub fn scaffold_terms(tokens: &[String]) -> Vec<&str> {
    let s = stems();
    let mut out = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        if s.scaffold.contains(t) {
            out.push(t.as_str());
        } else if is_digit_token(t) && t.chars().count() <= 2 {
            if let Some(next) = tokens.get(i + 1) {
                if s.time_unit.contains(next) {
                    out.push(t.as_str());
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Dates: `datetime.date` as an ordinal.

const MAX_ORDINAL: i64 = 3_652_059; // 9999-12-31

/// `date(y, m, d)`: ValueError outside the calendar or years 1 to 9999.
fn date(y: i64, m: u32, d: u32) -> Result<i64, SearchError> {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return Err(SearchError::ValueError);
    }
    Ok(ymd_to_ord(y, m, d))
}

/// `day + timedelta(days=n)`: OverflowError outside years 1 to 9999.
fn add_days(day: i64, n: i64) -> Result<i64, SearchError> {
    let r = day + n;
    if !(1..=MAX_ORDINAL).contains(&r) {
        return Err(SearchError::OverflowError);
    }
    Ok(r)
}

fn month_window(month: u32, year: i64) -> Result<(i64, i64), SearchError> {
    let start = date(year, month, 1)?;
    let next = if month == 12 {
        date(year + 1, 1, 1)?
    } else {
        date(year, month + 1, 1)?
    };
    Ok((start, add_days(next, -1)?))
}

/// The date of a datetime, in its own offset (naive: its fields).
pub fn local_date(dt: &DateTime) -> i64 {
    ymd_to_ord(i64::from(dt.year), dt.month, dt.day)
}

// ---------------------------------------------------------------------------
// `re` over code points.

fn word(t: &[u32], i: usize) -> bool {
    t.get(i).is_some_and(|&c| unicode::is_word(c))
}

/// `\b` at `i`.
fn boundary(t: &[u32], i: usize) -> bool {
    let before = i > 0 && word(t, i - 1);
    before != word(t, i)
}

fn space(t: &[u32], i: usize) -> bool {
    t.get(i).is_some_and(|&c| unicode::is_space(c))
}

fn digit(t: &[u32], i: usize) -> bool {
    t.get(i).is_some_and(|&c| unicode::is_re_digit(c))
}

/// The literal (ASCII) `lit` at `i`.
fn lit(t: &[u32], i: usize, lit: &str) -> bool {
    t.len() >= i + lit.len() && lit.bytes().zip(&t[i..]).all(|(b, &c)| u32::from(b) == c)
}

/// `\s+` at `i`, greedy: the end of the run, or None.
fn spaces(t: &[u32], i: usize) -> Option<usize> {
    let mut j = i;
    while space(t, j) {
        j += 1;
    }
    (j > i).then_some(j)
}

/// The decimal value of a `\d` code point: Unicode encodes each decimal
/// digit set as ten contiguous code points from zero, so the value is the
/// count of decimal digits just below it, modulo ten.
fn digit_value(cp: u32) -> i64 {
    let mut k = 0;
    let mut c = cp;
    while c > 0 && unicode::is_re_digit(c - 1) {
        k += 1;
        c -= 1;
    }
    k % 10
}

/// `int()` of a run of `\d` code points.
fn int_of(t: &[u32]) -> i64 {
    t.iter().fold(0i64, |acc, &c| acc * 10 + digit_value(c))
}

/// `\d{n}` at `i`.
fn digits(t: &[u32], i: usize, n: usize) -> bool {
    (i..i + n).all(|j| digit(t, j))
}

fn sep(t: &[u32], i: usize) -> bool {
    matches!(t.get(i), Some(&0x2F) | Some(&0x2D))
}

/// `(\d{4})[/-](\d{2})[/-](\d{2})` at `i` (no boundaries): the groups and
/// the end.
fn ymd_at(t: &[u32], i: usize) -> Option<((i64, i64, i64), usize)> {
    if digits(t, i, 4)
        && sep(t, i + 4)
        && digits(t, i + 5, 2)
        && sep(t, i + 7)
        && digits(t, i + 8, 2)
    {
        let g = (
            int_of(&t[i..i + 4]),
            int_of(&t[i + 5..i + 7]),
            int_of(&t[i + 8..i + 10]),
        );
        return Some((g, i + 10));
    }
    None
}

/// `_CONV_DATE_RE` at `i`.
fn date_re_at(t: &[u32], i: usize) -> Option<((i64, i64, i64), usize)> {
    if !boundary(t, i) {
        return None;
    }
    let (g, end) = ymd_at(t, i)?;
    boundary(t, end).then_some((g, end))
}

/// Every non-overlapping match of a pattern, left to right.
fn find_all<T>(t: &[u32], mut at: impl FnMut(&[u32], usize) -> Option<(T, usize)>) -> Vec<T> {
    let mut out = Vec::new();
    let mut i = 0;
    while i <= t.len() {
        match at(t, i) {
            Some((v, end)) => {
                out.push(v);
                i = if end > i { end } else { i + 1 };
            }
            None => i += 1,
        }
    }
    out
}

/// A match at `i`, with where it begins.
fn placed<T>(i: usize, found: Option<(T, usize)>) -> Option<((usize, T), usize)> {
    found.map(|(v, end)| ((i, v), end))
}

fn search(t: &[u32], at: impl Fn(&[u32], usize) -> bool) -> bool {
    (0..=t.len()).any(|i| at(t, i))
}

/// One of `words`, then `\b`, at `i` (alternation in order): its end.
fn one_of(t: &[u32], i: usize, words: &[&str]) -> Option<usize> {
    words
        .iter()
        .find(|w| lit(t, i, w) && boundary(t, i + w.len()))
        .map(|w| i + w.len())
}

/// `_CONV_BEFORE_CHARS`.
const BEFORE_CHARS: usize = 40;

/// The text `_follows` reads.
fn before(t: &[u32], start: usize) -> &[u32] {
    &t[start.saturating_sub(BEFORE_CHARS)..start]
}

/// `_less_word(text, w)` of the text up to `end`: where the word begins.
fn ends_with(t: &[u32], end: usize, w: &str) -> Option<usize> {
    let mut k = end;
    while k > 0 && space(t, k - 1) {
        k -= 1;
    }
    let from = k.checked_sub(w.len())?;
    (k < end && lit(t, from, w)).then_some(from)
}

/// `_follows(lower, start, words)`: one of `words`, whole, then "last" or
/// not, before `start`.
fn follows(t: &[u32], start: usize, words: &[&str]) -> bool {
    let b = before(t, start);
    let ends = [Some(b.len()), ends_with(b, b.len(), "last")];
    ends.into_iter().flatten().any(|end| {
        words
            .iter()
            .any(|w| ends_with(b, end, w).is_some_and(|i| boundary(b, i)))
    })
}

fn follows_last(t: &[u32], start: usize) -> bool {
    let b = before(t, start);
    ends_with(b, b.len(), "last").is_some_and(|i| boundary(b, i))
}

/// `_joins_range(lower[end:start])`.
fn joins_range(t: &[u32], end: usize, start: usize) -> bool {
    let Some(j) = spaces(t, end) else {
        return false;
    };
    ["and", "to", "until", "till", "through"]
        .iter()
        .any(|w| lit(t, j, w) && spaces(t, j + w.len()) == Some(start))
}

/// `_CONV_MONTH_RE` at `i`: (month number, year group, end).
fn month_at(t: &[u32], i: usize) -> Option<((u32, Option<i64>), usize)> {
    if !boundary(t, i) {
        return None;
    }
    let mut found = None;
    for (k, name) in MONTH_NAMES.iter().enumerate() {
        if *name == "may" {
            continue;
        }
        if lit(t, i, name) && boundary(t, i + name.len()) {
            found = Some((k as u32 + 1, i + name.len()));
            break;
        }
    }
    if found.is_none() && may_at(t, i) {
        found = Some((5, i + 3));
    }
    let (month, end) = found?;
    // `(?:\s+(\d{4}))?`
    if let Some(j) = spaces(t, end) {
        if digits(t, j, 4) {
            return Some(((month, Some(int_of(&t[j..j + 4]))), j + 4));
        }
    }
    Some(((month, None), end))
}

/// `_CONV_RANGE_TO_MAY_RE` at `i`: where its "may" begins, and the end of
/// the match, which is the same place.
fn range_to_may_at(t: &[u32], i: usize) -> Option<(usize, usize)> {
    if !boundary(t, i) {
        return None;
    }
    let mut j = ["between", "from"]
        .iter()
        .find(|w| lit(t, i, w))
        .and_then(|w| spaces(t, i + w.len()))?;
    if lit(t, j, "last") {
        if let Some(k) = spaces(t, j + 4) {
            j = k;
        }
    }
    let month = MONTH_NAMES.iter().find(|m| lit(t, j, m))?;
    let mut k = spaces(t, j + month.len())?;
    if digits(t, k, 4) {
        k = spaces(t, k + 4)?;
    }
    let may = ["and", "to", "until", "till", "through"]
        .iter()
        .find(|w| lit(t, k, w))
        .and_then(|w| spaces(t, k + w.len()))?;
    (lit(t, may, "may") && boundary(t, may + 3) && !modal_follows(t, may)).then_some((may, may))
}

/// `(?!\s+(?:followers)\b)` after the "may" at `i`, inverted.
fn modal_follows(t: &[u32], i: usize) -> bool {
    spaces(t, i + 3).is_some_and(|j| one_of(t, j, MAY_MODAL_FOLLOWERS).is_some())
}

/// The may branch at `i`: its guard, `may`, the modal lookahead and `\b`.
fn may_at(t: &[u32], i: usize) -> bool {
    if !lit(t, i, "may") {
        return false;
    }
    let behind = MAY_CONTEXT_WORDS.iter().any(|w| {
        let n = w.len();
        i > n
            && (space(t, i - 1) || t[i - 1] == 0x2D)
            && lit(t, i - 1 - n, w)
            && boundary(t, i - 1 - n)
    });
    let ahead = spaces(t, i + 3).is_some_and(|j| digits(t, j, 4));
    (behind || ahead) && !modal_follows(t, i) && boundary(t, i + 3)
}

/// `\b<first>\s+(<units>)\b` at `i`: the unit's index.
fn period_at(t: &[u32], i: usize, first: &str) -> Option<(usize, usize)> {
    if !boundary(t, i) || !lit(t, i, first) {
        return None;
    }
    let j = spaces(t, i + first.len())?;
    for (k, unit) in ["week", "month", "year"].iter().enumerate() {
        if lit(t, j, unit) && boundary(t, j + unit.len()) {
            return Some((k, j + unit.len()));
        }
    }
    None
}

const AGO_WORDS: [(&str, i64); 12] = [
    ("a", 1),
    ("an", 1),
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
];
const AGO_UNITS: [(&str, i64); 4] = [("day", 1), ("week", 7), ("month", 30), ("year", 365)];

/// After the count, at `j`: `\s+(day|week|month|year)s?\s+ago\b`.
fn ago_tail(t: &[u32], j: usize) -> Option<(i64, usize)> {
    let k = spaces(t, j)?;
    let &(unit, days) = AGO_UNITS.iter().find(|(u, _)| lit(t, k, u))?;
    let after = k + unit.len();
    for end in [after + 1, after] {
        if end == after + 1 && t.get(after) != Some(&0x73) {
            continue;
        }
        if let Some(m) = spaces(t, end) {
            if lit(t, m, "ago") && boundary(t, m + 3) {
                return Some((days, m + 3));
            }
        }
    }
    None
}

/// `_CONV_AGO_RE` at `i`: (count, unit days, end).
fn ago_at(t: &[u32], i: usize) -> Option<((i64, i64), usize)> {
    if !boundary(t, i) {
        return None;
    }
    if i >= 9 && (lit(t, i - 9, "how many ") || lit(t, i - 9, "how much ")) {
        return None;
    }
    for (w, n) in AGO_WORDS {
        if lit(t, i, w) {
            if let Some((days, end)) = ago_tail(t, i + w.len()) {
                return Some(((n, days), end));
            }
        }
    }
    for len in [2, 1] {
        if digits(t, i, len) {
            if let Some((days, end)) = ago_tail(t, i + len) {
                // `_CONV_AGO_NUMBERS.get(g) or int(g)`: digits are never
                // in the word table.
                return Some(((int_of(&t[i..i + len]), days), end));
            }
        }
    }
    None
}

/// `\bhow\s+(?:many|much)\s+(?:days?|weeks?|months?|years?|time)\b|\bhow\s+long\b`
fn elapsed(t: &[u32]) -> bool {
    search(t, |t, i| {
        if !boundary(t, i) || !lit(t, i, "how") {
            return false;
        }
        let Some(j) = spaces(t, i + 3) else {
            return false;
        };
        if lit(t, j, "long") && boundary(t, j + 4) {
            return true;
        }
        for q in ["many", "much"] {
            if !lit(t, j, q) {
                continue;
            }
            let Some(k) = spaces(t, j + 4) else {
                continue;
            };
            for unit in ["day", "week", "month", "year"] {
                if lit(t, k, unit) {
                    let e = k + unit.len();
                    if (t.get(e) == Some(&0x73) && boundary(t, e + 1)) || boundary(t, e) {
                        return true;
                    }
                }
            }
            if lit(t, k, "time") && boundary(t, k + 4) {
                return true;
            }
        }
        false
    })
}

/// `_CONV_ORDER_RE`.
fn order(t: &[u32]) -> bool {
    search(t, |t, i| {
        if !boundary(t, i) {
            return false;
        }
        // `(?:the\s+)?order\s+(?:of|from)\b`: where it matches after
        // "the ", it matches at "order" too.
        if lit(t, i, "order") {
            if let Some(j) = spaces(t, i + 5) {
                if one_of(t, j, &["of", "from"]).is_some() {
                    return true;
                }
            }
        }
        for (a, b) in [("earliest", "latest"), ("first", "last")] {
            if lit(t, i, a) {
                if let Some(j) = spaces(t, i + a.len()) {
                    if lit(t, j, "to") {
                        if let Some(k) = spaces(t, j + 2) {
                            if lit(t, k, b) && boundary(t, k + b.len()) {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        if lit(t, i, "chronolog") {
            return true;
        }
        if lit(t, i, "which") && space(t, i + 5) {
            return which_at(t, i + 5);
        }
        false
    })
}

/// `\s+.{0,80}?(?:first|last)\b` from `start`, a `\s` code point: `\s+`
/// takes one to all of the run there, and `.` any code point but `\n`.
fn which_at(t: &[u32], start: usize) -> bool {
    let run_end = spaces(t, start).unwrap_or(start);
    let hit = |p: usize| {
        (lit(t, p, "first") && boundary(t, p + 5)) || (lit(t, p, "last") && boundary(t, p + 4))
    };
    // Inside the run: `\s+` stops short and `.` takes nothing.
    if (start + 1..=run_end).any(hit) {
        return true;
    }
    // Past the run: `\s+` takes it all and `.{0,80}` the rest, no `\n`.
    let mut p = run_end;
    for k in 0..=80 {
        if k > 0 {
            if t.get(p) == Some(&0x0A) || p >= t.len() {
                return false;
            }
            p += 1;
        }
        if k > 0 && hit(p) {
            return true;
        }
    }
    false
}

/// `_CONV_WHEN_RE`.
fn when(t: &[u32]) -> bool {
    if lit(t, 0, "when") && boundary(t, 4) {
        return true;
    }
    search(t, |t, i| {
        if !boundary(t, i) {
            return false;
        }
        if lit(t, i, "when") {
            if let Some(j) = spaces(t, i + 4) {
                if lit(t, j, "did") && boundary(t, j + 3) {
                    return true;
                }
            }
        }
        if lit(t, i, "what") {
            if let Some(j) = spaces(t, i + 4) {
                if one_of(t, j, &["day", "date", "month"]).is_some() {
                    return true;
                }
            }
        }
        false
    })
}

/// `_CONV_LATEST_RE`.
fn latest(t: &[u32]) -> bool {
    search(t, |t, i| {
        if !boundary(t, i) {
            return false;
        }
        for who in ["i", "we"] {
            if lit(t, i, who) {
                if let Some(j) = spaces(t, i + who.len()) {
                    if lit(t, j, "last") && boundary(t, j + 4) {
                        return true;
                    }
                }
            }
        }
        if lit(t, i, "last") {
            if let Some(j) = spaces(t, i + 4) {
                if lit(t, j, "time") && boundary(t, j + 4) {
                    return true;
                }
            }
        }
        if lit(t, i, "most") {
            if let Some(j) = spaces(t, i + 4) {
                if lit(t, j, "recent") {
                    let e = j + 6;
                    if (lit(t, e, "ly") && boundary(t, e + 2)) || boundary(t, e) {
                        return true;
                    }
                }
            }
        }
        false
    })
}

/// Which narration a query's shape selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selector {
    Earliest,
    Latest,
}

/// `_TemporalReading`: a closed window of ordinals, a selector, both, or
/// neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemporalReading {
    pub window: Option<(i64, i64)>,
    pub selector: Option<Selector>,
}

impl TemporalReading {
    pub fn is_temporal(&self) -> bool {
        self.window.is_some() || self.selector.is_some()
    }
}

/// A month `month_at` found: (start, end, month, year group).
type NamedMonth = (usize, usize, u32, Option<i64>);

/// `_month_windows(lower, today)`: the window of every month named, with
/// where it is named.
fn month_windows(t: &[u32], ty: i64, tm: u32) -> Vec<(usize, (i64, i64))> {
    let mut named: Vec<NamedMonth> = find_all(t, |t, i| {
        month_at(t, i).map(|((month, year), end)| ((i, end, month, year), end))
    });
    for may in find_all(t, range_to_may_at) {
        if named.iter().all(|&(start, ..)| start != may) {
            named.push((may, may + 3, 5, None));
        }
    }
    named.sort_unstable();
    let mut years: Vec<i64> = named
        .iter()
        .map(|&(start, _, month, year)| match year {
            Some(y) => y,
            None if month > tm || (month == tm && follows_last(t, start)) => ty - 1,
            None => ty,
        })
        .collect();
    for i in 1..named.len() {
        let (start, end, month, year) = named[i - 1];
        let (next, _, second, _) = named[i];
        if year.is_none() && joins_range(t, end, next) && follows(t, start, &["between", "from"]) {
            years[i - 1] = years[i] - i64::from(month > second);
        }
    }
    named
        .iter()
        .zip(years)
        .filter_map(|(&(start, _, month, _), year)| Some((start, month_window(month, year).ok()?)))
        .collect()
}

/// `_temporal_reading(query, now)`, with the errors it raises.
pub fn temporal_reading(query: &[u32], now: &DateTime) -> Result<TemporalReading, SearchError> {
    let t = unicode::lower(query);
    let t = t.as_slice();
    let today = local_date(now);
    let (ty, tm, _) = ord_to_ymd(today);
    let weekday = (today + 6) % 7;
    let mut windows: Vec<(i64, i64)> = Vec::new();

    // "since october" runs from there to today, not to October's end.
    let since = |start: usize, w: (i64, i64)| {
        if w.1 < today && follows(t, start, &["since"]) {
            (w.0, today)
        } else {
            w
        }
    };

    for (start, (y, mo, d)) in find_all(t, |t, i| placed(i, date_re_at(t, i))) {
        if (1..=12).contains(&mo) && (1..=31).contains(&d) {
            if let Ok(day) = date(y, mo as u32, d as u32) {
                windows.push(since(start, (day, day)));
            }
        }
    }
    for (start, w) in month_windows(t, ty, tm) {
        windows.push(since(start, w));
    }
    for (start, unit) in find_all(t, |t, i| placed(i, period_at(t, i, "last"))) {
        let w = match unit {
            0 => {
                let start_this = add_days(today, -weekday)?;
                (add_days(start_this, -7)?, add_days(start_this, -1)?)
            }
            1 => {
                let prev_last = add_days(date(ty, tm, 1)?, -1)?;
                let (py, pm, _) = ord_to_ymd(prev_last);
                month_window(pm, py)?
            }
            _ => (date(ty - 1, 1, 1)?, date(ty - 1, 12, 31)?),
        };
        windows.push(since(start, w));
    }
    for unit in find_all(t, |t, i| period_at(t, i, "this")) {
        match unit {
            0 => {
                let start_this = add_days(today, -weekday)?;
                windows.push((start_this, add_days(start_this, 6)?));
            }
            1 => windows.push(month_window(tm, ty)?),
            _ => windows.push((date(ty, 1, 1)?, date(ty, 12, 31)?)),
        }
    }
    if let Some(start) =
        (0..=t.len()).find(|&i| boundary(t, i) && lit(t, i, "yesterday") && boundary(t, i + 9))
    {
        let yday = add_days(today, -1)?;
        windows.push(since(start, (yday, yday)));
    }
    for (start, (count, unit_days)) in find_all(t, |t, i| placed(i, ago_at(t, i))) {
        let target = add_days(today, -(count * unit_days))?;
        let half = (unit_days / 2).max(1);
        let w = (add_days(target, -half)?, add_days(target, half)?);
        windows.push(since(start, w));
    }

    let window = if windows.is_empty() {
        None
    } else {
        Some((
            windows.iter().map(|w| w.0).min().unwrap_or(0),
            windows.iter().map(|w| w.1).max().unwrap_or(0),
        ))
    };
    let selector = if order(t) {
        Some(Selector::Earliest)
    } else if elapsed(t) || when(t) {
        Some(if latest(t) {
            Selector::Latest
        } else {
            Selector::Earliest
        })
    } else if latest(t) {
        Some(Selector::Latest)
    } else {
        None
    };
    Ok(TemporalReading { window, selector })
}

/// `_memory_anchor_day` as far as the body says: the leading bracketed date,
/// else the first date in the first 200 code points. A body that names none
/// is anchored to the day it was written ([`written_day`]).
pub fn dated_day(body: &[u32]) -> Option<i64> {
    let head = if body.first() == Some(&0x5B) {
        ymd_at(body, 1).map(|(g, _)| g)
    } else {
        None
    };
    let m = match head {
        Some(g) => Some(g),
        None => {
            let scan = &body[..body.len().min(ANCHOR_SCAN_CHARS)];
            (0..=scan.len()).find_map(|i| date_re_at(scan, i).map(|(g, _)| g))
        }
    };
    if let Some((y, mo, d)) = m {
        if (1..=12).contains(&mo) && (1..=31).contains(&d) {
            return date(y, mo as u32, d as u32).ok();
        }
    }
    None
}

/// The day of `created`, an instant in microseconds, in the zone of `now`:
/// `created.astimezone(now.tzinfo).date()`.
pub fn written_day(created_us: i128, now: &DateTime) -> i64 {
    let local = created_us + i128::from(now.offset_us.unwrap_or(0));
    // An instant counts from the start of day 1.
    let day = 1 + local.div_euclid(86_400_000_000) as i64;
    // The first or last day there is has no day before or after it.
    day.clamp(1, MAX_ORDINAL)
}

/// `_V2_HIGH_MATCHED_FLOOR`.
pub const V2_HIGH_MATCHED_FLOOR: i64 = 4;

/// `_relevance_label_v2`: the coverage label with an absolute floor of
/// matched tokens on its "high" arm.
pub fn relevance_label_v2(matched_unique: i64, query_unique: i64) -> &'static str {
    if query_unique <= 0 {
        return "low";
    }
    let coverage = super::num::int_true_div(i128::from(matched_unique), i128::from(query_unique));
    if coverage >= 0.75 || matched_unique >= V2_HIGH_MATCHED_FLOOR {
        "high"
    } else if coverage >= 0.40 {
        "medium"
    } else {
        "low"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(q: &str) -> TemporalReading {
        let now = DateTime::new(2026, 6, 1, 12, 0, 0, 0, Some(0)).unwrap();
        temporal_reading(&unicode::cps(q), &now).unwrap()
    }

    #[test]
    fn decimal_digits_have_their_values() {
        assert_eq!(digit_value(u32::from(b'7')), 7);
        assert_eq!(digit_value(0x0663), 3); // ARABIC-INDIC DIGIT THREE
        assert_eq!(digit_value(0x1D7D8), 0); // MATHEMATICAL DOUBLE-STRUCK ZERO
        assert_eq!(digit_value(0x1D7E1), 9);
    }

    #[test]
    fn shapes() {
        assert!(read("this may need sudo").window.is_none());
        assert!(read("in may we migrated").window.is_some());
        assert!(read("may 2026").window.is_some());
        assert_eq!(read("which atlast").selector, Some(Selector::Earliest));
        assert!(read("which\nfirst").selector.is_some());
        assert_eq!(read("the last time i").selector, Some(Selector::Latest));
        assert!(!read("docker compose").is_temporal());
    }

    /// 02:30 UTC on March 4 is still March 3 in New York.
    #[test]
    fn a_record_was_written_on_the_askers_day() {
        let at = |offset: i64| DateTime::new(2026, 3, 4, 12, 0, 0, 0, Some(offset)).unwrap();
        let written = DateTime::new(2026, 3, 4, 2, 30, 0, 0, Some(0)).unwrap();
        let us = written.wall_us();
        assert_eq!(written_day(us, &at(0)), ymd_to_ord(2026, 3, 4));
        assert_eq!(
            written_day(us, &at(-5 * 3_600_000_000)),
            ymd_to_ord(2026, 3, 3)
        );
        assert_eq!(written_day(0, &at(-5 * 3_600_000_000)), 1);
    }

    /// The table of `test_since_ranges_and_last_month_names`
    /// (tests/test_conversational_lane.py), on 2026-12-25.
    #[test]
    fn since_ranges_and_last_month_names() {
        let now = DateTime::new(2026, 12, 25, 12, 0, 0, 0, Some(0)).unwrap();
        let today = (2026, 12, 25);
        for (query, from, to) in [
            ("what changed since october", (2026, 10, 1), today),
            ("since last october", (2026, 10, 1), today),
            ("since october 2024", (2024, 10, 1), today),
            ("since 2026-10-05", (2026, 10, 5), today),
            ("since last week", (2026, 12, 14), today),
            ("since yesterday", (2026, 12, 24), today),
            ("since three days ago", (2026, 12, 21), today),
            ("since december", (2026, 12, 1), (2026, 12, 31)),
            ("between november and january", (2025, 11, 1), (2026, 1, 31)),
            (
                "from november to january 2025",
                (2024, 11, 1),
                (2025, 1, 31),
            ),
            ("from october until december", (2026, 10, 1), (2026, 12, 31)),
            (
                "from november 2024 to january",
                (2024, 11, 1),
                (2026, 1, 31),
            ),
            ("between march and may", (2026, 3, 1), (2026, 5, 31)),
            ("from march 2025 to may", (2025, 3, 1), (2026, 5, 31)),
            (
                "from last november through may",
                (2025, 11, 1),
                (2026, 5, 31),
            ),
            ("between march and may 2024", (2024, 3, 1), (2024, 5, 31)),
            (
                "between march and may need a restart",
                (2026, 3, 1),
                (2026, 3, 31),
            ),
            ("since march and may need a restart", (2026, 3, 1), today),
            ("november and january", (2026, 1, 1), (2026, 11, 30)),
            (
                "what did we ship last december",
                (2025, 12, 1),
                (2025, 12, 31),
            ),
            ("what did we ship last march", (2026, 3, 1), (2026, 3, 31)),
        ] {
            let read = temporal_reading(&unicode::cps(query), &now).unwrap();
            let day = |(y, m, d)| ymd_to_ord(y, m, d);
            assert_eq!(read.window, Some((day(from), day(to))), "{query}");
        }
    }
}
