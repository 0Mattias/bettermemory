//! How a sentence states a change (`change_reading.py`): the dates, times,
//! weekdays, paths and dotted names it states ([`Unit`]), the values it
//! gives up ([`Gone`]), and what the words that lead to a value are about
//! ([`lead`], [`two_subjects`], [`one_claim`]), and what a body says that
//! another does not ([`own_words`]).
//!
//! A word keeps its text as code points; its lowered form is a `String`,
//! compared with the ASCII word lists alone (a code point that is no
//! scalar value becomes U+FFFD there, which no list holds).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use super::word_tokens;
use crate::pyvalue::PyStr;
use crate::unicode;

/// `MAX_WORDS`: a body of more words is not read.
pub const MAX_WORDS: usize = 400;

/// The clause marks a word can end with: a comma or a colon, and the rest.
const COMMA: u8 = 1;
const CLAUSE_END: u8 = 2;

const OPENERS: &str = "([{\"'`*_<\u{201c}\u{2018}";
const CLOSERS: &str = ")]}\"'`*_>\u{201d}\u{2019}";
const MARKS: &str = ".,;:!?";
const DASHES: &str = "-\u{2013}\u{2014}";

const MONTHS: [&str; 12] = [
    "january jan",
    "february feb",
    "march mar",
    "april apr",
    "may",
    "june jun",
    "july jul",
    "august aug",
    "september sep sept",
    "october oct",
    "november nov",
    "december dec",
];
/// `_WHOLE`: the months as short as a shortened one.
const WHOLE: &str = "may june july";
const WEEKDAYS: [&str; 7] = [
    "monday mon",
    "tuesday tue tues",
    "wednesday wed",
    "thursday thu thurs",
    "friday fri",
    "saturday sat",
    "sunday sun",
];

const SMALL: &str = "a an the its our their his her my your this that on at in by to until till \
     for of be been being is are was were had have has it as using use via \
     through with called named should will would must may might could can";
const STOPS: &str = "to into onto and but or because so when while after before since with for \
     as by in on at until till now anymore which that who -> if where due";
/// `_AFTER_DAY` less `_STOPS`.
const AFTER_DAY: &str = "instead rather not from at of this next";
const COUNTS: &str = "one two three four five six seven eight nine ten twelve";
const SPANS: &str = "minute minutes hour hours day days week weeks month months year years";
const WENT: &str = "went grew grown shrank shrunk rose risen fell fallen dropped cut took taken \
     brought put rewrote rewritten sank sunk moved switched migrated changed \
     renamed swapped shifted relocated raised lowered bumped trimmed increased \
     decreased reduced upgraded downgraded updated extended shortened postponed \
     rescheduled rebooked delayed pushed slipped slid jumped climbed \
     rebranded renumbered repointed converted transferred ported transitioned \
     adjusted revised corrected amended doubled halved tripled expanded promoted \
     reassigned";
/// `_NO_MOVE`.
const NO_MOVE: &str = "now from as of instead rather than no longer not any more anymore";
const DID: &str = "sent met paid bought sold wrote spoke told gave found saw heard came began \
     won lost made did had ran built left";
const PERSONS: &str = "i we they he she you it";
const STARTS: &str = "start starts started begin begins began open opens opened";
const ENDS: &str = "end ends ended finish finishes finished close closes closed expire expires \
     expired stop stops";
const MODALS: &str = "will would should must may might could can to";
const BACK: &str = "it they them";
/// `TITLES`.
pub const TITLES: &str = "mr mrs ms dr prof st";
const JOINS: &str = "and but while";
const ON: &str = "on to until till by every each next this from last but";
/// `_THE`.
const THE: &str = "the a an our my your his her their its this that";
const HAS: &str = "has have had";
const BE: &str = "is are was were been be being got gets";
const DROPS: &str = "replaces replaced replacing renamed renames renaming swapped swaps \
     swapping superseded supersedes";
const DROPPED: &str = "deleted removed retired decommissioned dropped";
const NOT_YET: &str = "until till before only just yet later";
/// `LIGHT_WORDS`.
const LIGHT_WORDS: &str = "happen happens happening happened takes taking took place start starts \
     starting started begin begins beginning began end ends ending ended open \
     opens opened close closes closing closed hold holds held schedule scheduled \
     plans planned set due booked fixed finish finishes finished runs running ran \
     go goes going went gone get gets come comes stay stays remain remains lands \
     leaves arrive arrives ships falls sit sits listen listens listening use uses \
     using used accept accepts allow allows reads writes lives needs require \
     requires serve serves served keep keeps kept stores stored sends sent have \
     make makes expect expected slated currently current still officially \
     tentatively confirmed latest date dates day days time times deadline today \
     tomorrow yesterday week weeks month months year years actually morning \
     afternoon evening night also only just early earlier later back cuts fails \
     calls job event slot out up down off over through want wants there expire \
     expires expiry expiration depart departs departure lasts pay pays paid name \
     names called named version address number length required file folder \
     directory location every each different another";
/// `_OPPOSITES`: a group a row, and its sides.
const OPPOSITES: [&[&str]; 5] = [
    &["read reads", "write writes wrote written"],
    &[
        "send sends sent",
        "store stores stored receives received",
        "due",
    ],
    &["file", "directory folder"],
    &["depart departs departure leaves", "arrive arrives arrival"],
    &["morning", "afternoon", "evening", "night"],
];

/// `_PLAIN`: words of `own_words` that say nothing of what a claim is
/// about, besides `LIGHT_WORDS`.
const PLAIN: &str = "been being came did far got land live made our rebuilt run sets";
/// `_HEDGES`.
const HEDGES: &str = "additionally already also another asked besides both can considered \
     could different either else except if may maybe mean might once only other own \
     perhaps plan planned plans proposal proposed rejected reverted rolled should temporarily \
     today tomorrow tonight too tried unchanged unless until want wanted wants when while would yet";
const WHY: &str = "because since so";
const AIMS: &str = "allow avoid cut ease enable fit fix free get give handle help improve \
     increase keep let make match meet prevent reduce save simplify stop suit support";
const EVENTS: &str = "change migration move redesign refactor release rewrite rollout switch \
     update upgrade";
const REASONS: &str = "good reason reasons";
const PLACES: &str = "at behind by during for from in inside of on per under via with within";
const OWNERS: &str = "her his its their";
/// `_NAMES`: as they are written.
const NAMES: [&str; 3] = ["IT", "US", "WHO"];
/// `_WHOSE`: the words of each owner or doer, a row an owner.
const WHOSE: [&str; 5] = ["i we my our", "you your", "he his", "she her", "they their"];
/// `_TURNED`.
const TURNED: [[&str; 2]; 6] = [
    ["from", "to"],
    ["with", "without"],
    ["in", "out"],
    ["on", "off"],
    ["before", "after"],
    ["above", "below"],
];
/// `_SIDES`: the ones that follow a noun as well, by their place in `TURNED`.
const SIDES: [(&str, (usize, usize)); 4] = [
    ("in", (2, 0)),
    ("out", (2, 1)),
    ("on", (3, 0)),
    ("off", (3, 1)),
];
/// `_TAKES`.
const TAKES: &str = "accept accepts allow allows available can check checks contain contains \
     filter filters has have include includes may need needs open opens post posts read reads \
     require requires return returns send sends speak speaks support supports take takes \
     translated work works write writes";
/// `_REACHES`.
const REACHES: &str = "broadened expanded extended widened";
/// `_MEASURED`: light words that say what is counted or named.
const MEASURED: &str = "address addresses calls current day days directory event events file \
     files folder job jobs length month months name names next number slot slots week weeks \
     year years";
/// `_AGED`: words of a change that before a noun say which one, and
/// `_NEW_VALUES`, the nouns a "new" before them says the value of.
const AGED: &str = "delayed deprecated extended former legacy migrated new old postponed previous \
     prior reduced renamed replaced rescheduled retired revised stopped upgraded";
const NEW_VALUES: &str = "address date day deadline number price rate time version";
/// `_VERBS` less `_BE` and `_HAS`.
const VERBS: &str = "no now stopped";
const ARTICLES: &str = "a an her his its my our the their";
/// `_WHILES` less `_SPANS`.
const WHILES: &str = "afternoon autumn evening fall morning night spring sprint summer term \
     winter";
const WHEN: &str = "by in last next over that this";
const ENDINGS: &str = "al ation d ed er es ing ion ly ment or r s";
const VERB_ENDINGS: &str = "ed ing ion";

/// Whether `low` is one of the words of `list`.
pub fn among(low: &str, list: &str) -> bool {
    list.split_ascii_whitespace().any(|w| w == low)
}

/// Which of `rows` (each a list of names) holds `low`, from 0.
fn row_of(low: &str, rows: &[&str]) -> Option<usize> {
    rows.iter().position(|names| among(low, names))
}

fn month_of(low: &str) -> Option<i64> {
    row_of(low, &MONTHS).map(|i| i as i64 + 1)
}

fn weekday_of(low: &str) -> Option<i64> {
    let single = low.strip_suffix('s').filter(|w| w.ends_with("day"));
    row_of(low, &WEEKDAYS)
        .or_else(|| single.and_then(|w| row_of(w, &WEEKDAYS)))
        .map(|i| i as i64)
}

/// `Word`.
#[derive(Clone, Debug)]
pub struct Word {
    pub text: PyStr,
    pub low: String,
    pub tokens: Arc<[String]>,
    pub closes: u8,
    pub aside: bool,
    /// `word.text == word.low`.
    pub lowered: bool,
}

/// `Unit.kind`, in the order `_dated` reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Path,
    Dotted,
    Time,
    Date,
    Weekday,
}

pub const KINDS: [Kind; 5] = [
    Kind::Path,
    Kind::Dotted,
    Kind::Time,
    Kind::Date,
    Kind::Weekday,
];

/// `Unit`. A key's parts not used by its kind are 0; a path and a dotted
/// name have none.
#[derive(Clone, Debug)]
pub struct Unit {
    pub kind: Kind,
    pub key: [i64; 3],
    pub start: usize,
    pub end: usize,
    pub surface: PyStr,
}

impl Unit {
    /// `same(other)`.
    pub fn same(&self, other: &Unit) -> bool {
        if self.kind != other.kind {
            return false;
        }
        let (a, b) = (&self.key, &other.key);
        match self.kind {
            Kind::Path | Kind::Dotted => {
                unicode::lower(&self.surface) == unicode::lower(&other.surface)
            }
            Kind::Date => a[2] == b[2] && (0..2).all(|i| a[i] == b[i] || a[i] == 0 || b[i] == 0),
            Kind::Weekday => a == b,
            Kind::Time if a[1] != 0 && b[1] != 0 => a[0] == b[0],
            Kind::Time => a[0] == b[0] || (a[0] % 720 == b[0] % 720 && (a[0] < 780 || b[0] < 780)),
        }
    }
}

/// `Gone`.
#[derive(Clone, Debug)]
pub struct Gone {
    pub marker: String,
    pub start: usize,
    pub end: usize,
    pub loose: bool,
    pub before: bool,
}

impl Gone {
    /// `distance(at)`.
    pub fn distance(&self, at: usize) -> (bool, i64) {
        let after = at >= self.end;
        let far = if after {
            at as i64 - self.end as i64
        } else {
            self.start as i64 - at as i64
        };
        (after == self.before, far)
    }
}

/// `Reading`.
#[derive(Clone, Debug)]
pub struct Reading {
    pub words: Vec<Word>,
    pub units: Vec<Unit>,
    pub gone: Vec<Gone>,
    pub gone_tokens: BTreeSet<String>,
    pub unit_tokens: BTreeSet<String>,
    beside: OnceLock<BTreeMap<String, Near>>,
}

/// What stands round a number, by side.
pub type Near = BTreeSet<(Side, PyStr)>;

impl Reading {
    /// `given_up(index)`.
    pub fn given_up(&self, index: usize) -> Option<&Gone> {
        self.gone.iter().find(|g| g.start <= index && index < g.end)
    }

    /// `kept_units()`.
    pub fn kept_units(&self) -> Vec<&Unit> {
        self.units
            .iter()
            .filter(|u| self.given_up(u.start).is_none())
            .collect()
    }

    /// `gone_units()`.
    pub fn gone_units(&self) -> Vec<(&Unit, &Gone)> {
        let kept = self.kept_units();
        self.units
            .iter()
            .filter_map(|u| self.given_up(u.start).map(|g| (u, g)))
            .filter(|(u, _)| !kept.iter().any(|k| u.same(k)))
            .collect()
    }

    /// `beside.get(token, frozenset())`.
    pub fn beside(&self, token: &str) -> &Near {
        static NONE: Near = BTreeSet::new();
        self.beside
            .get_or_init(|| neighbours(&self.words))
            .get(token)
            .unwrap_or(&NONE)
    }
}

/// `beside`: what each word with a figure in it counts, by its tokens.
fn neighbours(words: &[Word]) -> BTreeMap<String, Near> {
    let mut out: BTreeMap<String, Near> = BTreeMap::new();
    for (i, word) in words.iter().enumerate() {
        if !word.text.iter().any(|&c| numeral(c)) {
            continue;
        }
        let mut near = Near::new();
        let plain = |c: &u32| numeral(*c) || one_of(*c, ".,");
        let from = word.text.iter().position(|c| !plain(c));
        let to = word.text.iter().rposition(|c| !plain(c));
        if let (Some(from), Some(to)) = (from, to) {
            near.insert((Side::Sign, word.text[from..=to].to_vec()));
        }
        let mut look = |side: Side, at: usize| {
            if let Some(w) = words.get(at) {
                if !among(&w.low, SMALL) && !among(&w.low, STOPS) {
                    near.extend(w.tokens.iter().map(|t| (side, unicode::cps(t))));
                }
            }
        };
        if word.closes == 0 {
            look(Side::After, i + 1);
        }
        if i > 0 && words[i - 1].closes == 0 {
            look(Side::Before, i - 1);
        }
        for token in word.tokens.iter() {
            out.entry(token.clone())
                .or_default()
                .extend(near.iter().cloned());
        }
    }
    out
}

// Words, dates and times.

fn one_of(c: u32, set: &str) -> bool {
    set.chars().any(|s| u32::from(s) == c)
}

/// A lowered word for the lists.
pub fn plain(text: &[u32]) -> String {
    text.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn word(text: &[u32], closes: u8) -> Word {
    let low = unicode::lower(text);
    Word {
        text: text.to_vec(),
        low: plain(&low),
        tokens: word_tokens(text),
        closes,
        aside: false,
        lowered: low == text,
    }
}

fn close(out: &mut [Word]) {
    if let Some(last) = out.last_mut() {
        last.closes = CLAUSE_END;
    }
}

/// `words_of(body, tokens)`, with `_word_tokens` for `tokens`.
fn words_of(body: &[u32]) -> Vec<Word> {
    let arrow: PyStr = unicode::cps(" -> ");
    let mut spaced: PyStr = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] == 0x2192 {
            spaced.extend_from_slice(&arrow);
            i += 1;
        } else if body[i] == u32::from('-') && body.get(i + 1) == Some(&u32::from('>')) {
            spaced.extend_from_slice(&arrow);
            i += 2;
        } else {
            spaced.push(body[i]);
            i += 1;
        }
    }
    let mut out: Vec<Word> = Vec::new();
    for line in spaced.split(|&c| c == u32::from('\n')) {
        for raw in line
            .split(|&c| unicode::is_space(c))
            .filter(|w| !w.is_empty())
        {
            if raw == [u32::from('-'), u32::from('>')] {
                out.push(Word {
                    text: raw.to_vec(),
                    low: "->".to_string(),
                    tokens: Arc::from([]),
                    closes: 0,
                    aside: false,
                    lowered: true,
                });
                continue;
            }
            let first = raw
                .iter()
                .position(|&c| !one_of(c, OPENERS))
                .unwrap_or(raw.len());
            let text = &raw[first..];
            let last = text
                .iter()
                .rposition(|&c| !one_of(c, CLOSERS) && !one_of(c, MARKS))
                .map_or(0, |at| at + 1);
            let kept = &text[..last];
            let mut closes = 0;
            for &mark in &text[last..] {
                if one_of(mark, ",:") {
                    closes = closes.max(COMMA);
                } else if one_of(mark, MARKS) {
                    closes = CLAUSE_END;
                }
            }
            if kept.iter().all(|&c| one_of(c, DASHES)) {
                close(&mut out);
                continue;
            }
            let mut found = word(kept, closes);
            found.aside = one_of(raw[0], "([");
            if closes == CLAUSE_END
                && (among(&found.low, TITLES)
                    || (found.low.len() <= 4
                        && !among(&found.low, WHOLE)
                        && month_of(&found.low).is_some()))
            {
                found.closes = 0;
            }
            out.push(found);
        }
        close(&mut out);
    }
    out
}

/// `_digits(text)` with its value; None for a text that is no run of ASCII
/// digits. No caller passes one longer than four.
fn number(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// `_day(low)`.
fn day(low: &str) -> Option<(i64, bool)> {
    let bare = ["st", "nd", "rd", "th"]
        .iter()
        .find_map(|end| low.strip_suffix(end));
    let digits = bare.unwrap_or(low);
    if digits.len() > 2 {
        return None;
    }
    number(digits)
        .filter(|n| (1..=31).contains(n))
        .map(|n| (n, bare.is_some()))
}

/// `_year(low)`.
fn year(low: &str) -> i64 {
    if low.len() == 4 && (low.starts_with("19") || low.starts_with("20")) {
        number(low).unwrap_or(0)
    } else {
        0
    }
}

/// `_iso(low)`.
fn iso(low: &str) -> Option<[i64; 3]> {
    let parts: Vec<&str> = low.split('-').collect();
    let [y, m, d] = parts[..] else {
        return None;
    };
    if (y.len(), m.len(), d.len()) != (4, 2, 2) {
        return None;
    }
    let (y, m, d) = (number(y)?, number(m)?, number(d)?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some([y, m, d])
}

/// `_HALVES`.
fn half_of(low: &str) -> Option<i64> {
    match low {
        "am" | "a.m" => Some(0),
        "pm" | "p.m" => Some(720),
        _ => None,
    }
}

/// `_clock(low, after)`.
fn clock(low: &str, after: &str) -> Option<(i64, i64, usize)> {
    match low {
        "noon" => return Some((720, 1, 1)),
        "midnight" => return Some((0, 1, 1)),
        _ => {}
    }
    if low.len() == 5 {
        if let Some(four) = low.strip_prefix('t').filter(|d| number(d).is_some()) {
            let (hour, minute) = (number(&four[..2])?, number(&four[2..])?);
            return (hour < 24 && minute < 60).then_some((hour * 60 + minute, 1, 1));
        }
    }
    let end = ["am", "pm"].into_iter().find(|h| low.ends_with(h));
    let digits = end.map_or(low, |h| &low[..low.len() - h.len()]);
    let mut half = end.and_then(half_of);
    let mut used = 1;
    if half.is_none() {
        half = half_of(after);
        if half.is_some() {
            used = 2;
        }
    }
    let parts: Vec<&str> = digits.split(':').collect();
    if parts.len() > 3 || parts.iter().any(|p| p.len() > 2 || number(p).is_none()) {
        return None;
    }
    if parts.len() == 1 && half.is_none() {
        return None;
    }
    let hour = number(parts[0])?;
    let minute = parts.get(1).map_or(Some(0), |p| number(p))?;
    if minute > 59 || hour > 23 || parts.get(1).is_some_and(|p| p.len() != 2) {
        return None;
    }
    let Some(half) = half else {
        return Some((hour * 60 + minute, i64::from(hour > 12 || hour == 0), used));
    };
    (1..=12)
        .contains(&hour)
        .then_some((hour % 12 * 60 + half + minute, 1, used))
}

/// `_written(low)`.
fn written(low: &str) -> Option<Kind> {
    let long = |text: &str, least: usize| text.chars().count() > least;
    if low.contains('/')
        && long(low, 2)
        && (low.starts_with('/') || low.starts_with('~') || low.contains('.'))
    {
        return Some(Kind::Path);
    }
    let mut parts = low.split('.');
    let named = |p: &str| {
        let mut letters = p.chars().filter(|&c| c != '-' && c != '_').peekable();
        long(p, 1)
            && !p.bytes().all(|b| b.is_ascii_digit())
            && letters.peek().is_some()
            && letters.all(|c| unicode::is_alnum(u32::from(c)))
    };
    (low.contains('.') && parts.all(named)).then_some(Kind::Dotted)
}

/// `_unit_at(words, i)`.
fn unit_at(words: &[Word], i: usize) -> Option<Unit> {
    let low = |at: usize| -> &str {
        if at >= words.len() || words[i..at].iter().any(|w| w.closes == CLAUSE_END) {
            ""
        } else {
            &words[at].low
        }
    };
    let unit = |kind: Kind, key: [i64; 3], end: usize| -> Option<Unit> {
        let mut surface: PyStr = Vec::new();
        for (at, w) in words.iter().enumerate().take(end).skip(i) {
            if at > i {
                surface.push(u32::from(' '));
            }
            surface.extend_from_slice(&w.text);
            if w.closes == COMMA && at + 1 < end {
                surface.push(u32::from(','));
            }
        }
        Some(Unit {
            kind,
            key,
            start: i,
            end,
            surface,
        })
    };

    let first = words[i].low.as_str();
    if let Some(kind) = written(first) {
        return unit(kind, [0; 3], i + 1);
    }
    if let Some(key) = iso(first) {
        return unit(Kind::Date, key, i + 1);
    }
    if let Some(month) = month_of(first) {
        let (n, _) = day(low(i + 1))?;
        if words[i].closes != 0 {
            return None;
        }
        let y = year(low(i + 2));
        return unit(Kind::Date, [y, month, n], i + 2 + usize::from(y != 0));
    }
    if let Some((minute, known, used)) = clock(first, low(i + 1)) {
        return unit(Kind::Time, [minute, known, 0], i + used);
    }
    if let Some(weekday) = weekday_of(first) {
        let before = if i > 0 { words[i - 1].low.as_str() } else { "" };
        if among(before, ON) || among(before, BE) || words[i].closes != 0 {
            return unit(Kind::Weekday, [weekday, 0, 0], i + 1);
        }
        return None;
    }
    let (n, ordinal) = day(first)?;
    let at = i + 1 + usize::from(low(i + 1) == "of");
    let month = if words[i].closes == 0 {
        month_of(low(at))
    } else {
        None
    };
    if let Some(month) = month {
        if ordinal || low(at) != "may" || low(at + 1) != "be" {
            let y = if words[at].closes == 0 {
                year(low(at + 1))
            } else {
                0
            };
            return unit(Kind::Date, [y, month, n], at + 1 + usize::from(y != 0));
        }
    }
    if ordinal && i > 0 && words[i - 1].low == "the" && words[i - 1].closes == 0 {
        let next = low(i + 1);
        if words[i].closes != 0 || among(next, STOPS) || among(next, AFTER_DAY) {
            return unit(Kind::Date, [0, 0, n], i + 1);
        }
    }
    None
}

fn units_of(words: &[Word]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        match unit_at(words, i) {
            Some(found) => {
                i = found.end;
                out.push(found);
            }
            None => i += 1,
        }
    }
    out
}

// What a sentence gives up.

/// `_capital(text)`.
pub fn capital(text: &[u32]) -> bool {
    text.first().is_some_and(|c| unicode::lower(&[*c]) != [*c])
}

fn numeral(c: u32) -> bool {
    (0x30..=0x39).contains(&c)
}

/// `_figured(word)`.
fn figured(text: &[u32]) -> bool {
    text.iter().any(|&c| numeral(c))
}

/// `shaped(word)`.
pub fn shaped(word: &Word) -> bool {
    word.text.iter().any(|&c| numeral(c) || c == u32::from('-')) || capital(&word.text)
}

/// `names_value(words, at, gone)`.
pub fn names_value(words: &[Word], at: usize, gone: &Gone) -> bool {
    if !shaped(&words[at]) {
        return false;
    }
    let opens = at == 0 || words[at - 1].closes != 0;
    let marked = among(&gone.marker, DROPS) || gone.marker == "no longer";
    marked || !opens || words[at].text.iter().any(|&c| numeral(c))
}

/// `_span(words, units, i, loose)`.
fn span(words: &[Word], units: &[Unit], mut i: usize, loose: bool) -> Option<(usize, usize)> {
    let stopped = |at: usize| at >= words.len() || (at > 0 && words[at - 1].closes == CLAUSE_END);
    while !stopped(i) && among(&words[i].low, SMALL) {
        if words[i].closes != 0 {
            return None;
        }
        i += 1;
    }
    if stopped(i) {
        return None;
    }
    if let Some(unit) = units.iter().find(|u| u.start == i) {
        return Some((unit.start, unit.end));
    }
    if !loose {
        // "Node 20"
        let number = words[i].closes == 0
            && !figured(&words[i].text)
            && words.get(i + 1).is_some_and(|w| figured(&w.text));
        return shaped(&words[i]).then_some((i, i + 1 + usize::from(number)));
    }
    let mut end = i;
    while end < words.len() && end - i < 4 {
        if among(&words[end].low, STOPS) || (end > i && among(&words[end].low, BE)) {
            break;
        }
        end += 1;
        if words[end - 1].closes != 0 {
            break;
        }
    }
    (end > i).then_some((i, end))
}

/// `_denied(words, units, at)`.
fn denied(words: &[Word], units: &[Unit], at: usize) -> (usize, bool) {
    let mut end = at;
    while end < words.len() && words[end].closes == 0 {
        end += 1;
    }
    let last = (end + 1).min(words.len()).min(at + 7);
    let stated = (at..last).find(|&i| {
        units.iter().any(|u| u.start == i) || words[i].low.bytes().any(|b| b.is_ascii_digit())
    });
    if let Some(i) = stated {
        return (i, false);
    }
    let loose = end < words.len() && end - at <= 3 && words[end].low == "anymore";
    (at, loose)
}

/// `_went(words, at)`.
fn went(words: &[Word], at: usize) -> bool {
    let mut start = at;
    while start > 0 && at - start < 6 && words[start - 1].closes == 0 {
        start -= 1;
    }
    if !words[start..at].iter().any(|w| among(&w.low, WENT)) {
        return false;
    }
    for word in words.iter().skip(at + 1).take(5) {
        if ["to", "into", "->"].contains(&word.low.as_str()) {
            return true;
        }
        if word.closes == CLAUSE_END {
            return false;
        }
    }
    false
}

/// `_moves(words, at, cues)`.
fn moves(words: &[Word], at: usize, cues: &BTreeSet<String>) -> bool {
    if at > 0 && among(&words[at - 1].low, "up down") && words[at - 1].closes == 0 {
        return !cues.is_empty();
    }
    let mut start = clause_start(words, at);
    if start == at && at > 0 && words[at - 1].closes == COMMA {
        start = clause_start(words, at - 1);
    }
    for (i, word) in words.iter().enumerate().skip(start) {
        if cues.contains(&word.low) && !among(&word.low, NO_MOVE) {
            return true;
        }
        if word.closes != 0 && i >= at {
            break;
        }
    }
    false
}

/// `_gone(words, units, cues)`.
fn gone_of(words: &[Word], units: &[Unit], cues: &BTreeSet<String>) -> Vec<Gone> {
    let changed = !cues.is_empty();
    let mut out = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if word.closes != 0 {
            continue;
        }
        let low = word.low.as_str();
        let at_word = |at: usize| words.get(at).map_or("", |w| w.low.as_str());
        let after = at_word(i + 1);
        let to = at_word(i + 2);
        if among(low, BE)
            && (among(after, DROPS) || among(after, DROPPED) || (after, to) == ("no", "longer"))
        {
            let mut start = i;
            while start > 0 && among(&words[start - 1].low, HAS) {
                start -= 1;
            }
            let end = start;
            while start > 0
                && shaped(&words[start - 1])
                && words[start - 1].closes == 0
                && !among(&words[start - 1].low, SMALL)
            {
                start -= 1;
            }
            if start < end && to != "from" {
                let marker = if after == "no" { "no longer" } else { after };
                out.push(Gone {
                    marker: marker.to_string(),
                    start,
                    end,
                    loose: false,
                    before: false,
                });
            }
            if after != "no" {
                continue;
            }
        }
        let two = || format!("{low} {after}");
        let denies = |marker: &str, at: usize| {
            let (at, loose) = denied(words, units, at);
            Some((marker.to_string(), at, loose))
        };
        let found: Option<(String, usize, bool)> = match (low, after) {
            ("instead", "of") | ("rather", "than") | ("no", "more") | ("stopped", "using") => {
                Some((two(), i + 2, true))
            }
            ("no", "longer") => denies("no longer", i + 2),
            ("used", "to") => Some((two(), i + 2, false)),
            ("off", _) if changed && !among(after, SMALL) => Some((low.to_string(), i + 1, false)),
            ("from", _) if moves(words, i, cues) || went(words, i) => {
                Some((low.to_string(), i + 1, true))
            }
            _ if (low == "not"
                || low.ends_with("n't")
                || (low == "stopped" && after.ends_with("ing")))
                && !among(after, NOT_YET) =>
            {
                denies("not", i + 1)
            }
            ("previously" | "formerly" | "originally", _) => Some((low.to_string(), i + 1, false)),
            ("was" | "were", _) if changed || word.aside => Some((low.to_string(), i + 1, false)),
            _ if among(low, DROPS) && !among(after, STOPS) => Some((low.to_string(), i + 1, true)),
            _ => None,
        };
        let Some((marker, at, loose)) = found else {
            continue;
        };
        if let Some((start, end)) = span(words, units, at, loose) {
            let to = at_word(end);
            if low == "from" && among(to, BE) && words[end - 1].closes == 0 {
                continue;
            }
            let before = ["instead of", "rather than", "not"].contains(&marker.as_str())
                || (among(&marker, DROPS)
                    && !["with", "to", "->"].contains(&to)
                    && !(to == "for" && marker.starts_with("swap")));
            out.push(Gone {
                marker,
                start,
                end,
                loose,
                before,
            });
        }
    }
    out
}

/// `read(body, _word_tokens, cues=cues)`.
pub fn read(body: &[u32], cues: &[PyStr]) -> Reading {
    let mut words = words_of(body);
    if words.len() > MAX_WORDS {
        words.clear();
    }
    let units = units_of(&words);
    let said = cues
        .iter()
        .flat_map(|cue| cue.split(|&c| unicode::is_space(c)))
        .filter(|w| !w.is_empty())
        .map(plain)
        .collect();
    let gone = gone_of(&words, &units, &said);
    let (mut inside, mut outside) = (BTreeSet::new(), BTreeSet::new());
    for (i, word) in words.iter().enumerate() {
        let side = if gone.iter().any(|g| g.start <= i && i < g.end) {
            &mut inside
        } else {
            &mut outside
        };
        side.extend(word.tokens.iter().cloned());
    }
    let unit_tokens = units
        .iter()
        .filter(|u| matches!(u.kind, Kind::Date | Kind::Time))
        .flat_map(|u| &words[u.start..u.end])
        .flat_map(|w| w.tokens.iter().cloned())
        .collect();
    Reading {
        gone_tokens: inside.difference(&outside).cloned().collect(),
        unit_tokens,
        words,
        units,
        gone,
        beside: OnceLock::new(),
    }
}

/// `opens_with(reading, at)`.
pub fn opens_with(reading: &Reading, at: usize) -> bool {
    at <= 2
        && reading.words[..at]
            .iter()
            .all(|w| !among(&w.low, SMALL) && !among(&w.low, LIGHT_WORDS))
}

/// The side of a number a word of [`Near`] stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    After,
    Before,
    Sign,
}

// One subject or two.

/// `_verb_formed(words, i)`.
fn verb_formed(words: &[Word], i: usize) -> bool {
    let low = &words[i].low;
    if low.chars().count() < 5 || !(low.ends_with("ed") || low.ends_with("ing")) {
        return false;
    }
    let held = if low.ends_with("ing") { HAS } else { THE };
    if i > 0 && among(&words[i - 1].low, held) {
        return false;
    }
    if low.ends_with("ed") || words[i].closes != 0 || i + 1 >= words.len() {
        return true;
    }
    let after = &words[i + 1].low;
    after.ends_with("ed")
        || [SMALL, STOPS, BE, LIGHT_WORDS]
            .iter()
            .any(|list| among(after, list))
}

/// `_clause_start(words, at)`.
fn clause_start(words: &[Word], mut at: usize) -> usize {
    while at > 0 && words[at - 1].closes == 0 {
        at -= 1;
    }
    at
}

/// `speaks_back(reading, at)`.
pub fn speaks_back(reading: &Reading, at: usize) -> bool {
    let words = &reading.words;
    for (i, word) in words.iter().enumerate().skip(clause_start(words, at)) {
        if among(&word.low, BACK) || word.low == "us" {
            return true;
        }
        if i >= at && word.closes != 0 {
            break;
        }
    }
    false
}

/// `one_clause(reading, a, b)`.
pub fn one_clause(reading: &Reading, a: usize, b: usize) -> bool {
    clause_start(&reading.words, a) == clause_start(&reading.words, b)
}

/// `_unowned(low)`.
fn unowned(low: &str) -> &str {
    low.strip_suffix("'s")
        .or_else(|| low.strip_suffix("\u{2019}s"))
        .unwrap_or(low)
}

/// `_STEM`.
const STEM: usize = 3;

/// `said_in(token, other)`.
pub fn said_in(token: &str, other: &BTreeSet<String>) -> bool {
    let long = |t: &str| t.chars().count() >= STEM;
    other.contains(token)
        || parts_in(token, other)
        || (long(token)
            && other
                .iter()
                .any(|o| long(o) && (token.starts_with(o.as_str()) || o.starts_with(token))))
}

/// `part_of(reading, at, other, skip)`.
pub fn part_of(
    reading: &Reading,
    at: usize,
    other: &BTreeSet<String>,
    skip: &BTreeSet<String>,
) -> bool {
    let words = &reading.words;
    let meets = |i: usize, set: &BTreeSet<String>| words[i].tokens.iter().any(|t| set.contains(t));
    let own = |i: usize| {
        let word = &words[i];
        let plain = unowned(&word.low);
        !word.tokens.is_empty()
            && !meets(i, skip)
            && !word.text.iter().any(|&c| numeral(c))
            && ![SMALL, STOPS, PERSONS, BE, WENT, LIGHT_WORDS]
                .iter()
                .any(|list| among(plain, list))
            && reading.given_up(i).is_none()
            && !verb_formed(words, i)
            && !word.tokens.iter().any(|t| said_in(t, other))
    };
    let ours = |i: usize| {
        meets(i, other) && !among(&words[i].low, LIGHT_WORDS) && reading.given_up(i).is_none()
    };
    let mut start = clause_start(words, at);
    if start > 0 && !(start..at).any(ours) {
        start = clause_start(words, start - 1);
    }
    let mut begun = false;
    for i in start..at {
        let before = (i > 0 && words[i - 1].closes == 0).then(|| words[i - 1].low.as_str());
        if !begun && ours(i) {
            begun = true;
            let again = (i + 1..at).any(|k| {
                words[k].tokens.iter().any(|t| words[i].tokens.contains(t)) && !own(k - 1)
            });
            if before.is_some() && unowned(&words[i].low) == words[i].low && !again && own(i - 1) {
                return true;
            }
        }
        if begun && before.is_some_and(|low| low == "for" || unowned(low) != low) && own(i) {
            return true;
        }
    }
    false
}

/// `turns(reading, at)`.
pub fn turns(reading: &Reading, at: usize) -> (bool, bool) {
    let words = &reading.words;
    let (mut starts, mut ends) = (false, false);
    for (i, word) in words.iter().enumerate().skip(clause_start(words, at)) {
        starts |= among(&word.low, STARTS);
        ends |= among(&word.low, ENDS);
        if i >= at && word.closes != 0 {
            break;
        }
    }
    (starts, ends)
}

/// `LeadWord`.
#[derive(Clone, Debug)]
pub struct LeadWord {
    pub token: String,
    pub light: bool,
    pub verb: bool,
    pub name: bool,
    pub listed: bool,
}

/// The part of a word before its first apostrophe.
fn stem(low: &str) -> &str {
    low.split('\'').next().unwrap_or(low)
}

fn says(found: &[LeadWord]) -> bool {
    found.iter().any(|w| !w.light)
}

/// `lead.<locals>.tokens_in(start, end)`.
fn tokens_in(
    reading: &Reading,
    at: usize,
    skip: &BTreeSet<String>,
    start: usize,
    end: usize,
) -> Vec<LeadWord> {
    let words = &reading.words;
    let mut out: Vec<LeadWord> = Vec::new();
    let mut be = false;
    for i in start..end {
        let word = &words[i];
        let low = word.low.as_str();
        if among(low, BE) {
            be = true;
            continue;
        }
        if reading.given_up(i).is_some() {
            continue;
        }
        if i > start && word.text.len() == 1 && capital(&word.text) {
            out.push(LeadWord {
                token: low.to_string(),
                light: false,
                verb: false,
                name: true,
                listed: false,
            });
            continue;
        }
        if among(low, SMALL) || low == "rather" || low == "instead" || low.ends_with("n't") {
            continue;
        }
        if out.last().is_some_and(|w| w.light) && low.ends_with("ly") {
            continue;
        }
        if weekday_of(low).is_some() && (i + 1 == at || (i > 0 && among(&words[i - 1].low, ON))) {
            continue;
        }
        let formed = verb_formed(words, i);
        let told = i > start && among(stem(&words[i - 1].low), PERSONS);
        let verb = (be && word.lowered) || ((formed || among(low, DID)) && (told || says(&out)));
        let asked = i > start && among(&words[i - 1].low, MODALS);
        let listed = among(low, LIGHT_WORDS)
            || (asked && word.lowered)
            || (among(low, COUNTS) && i + 1 < end && among(&words[i + 1].low, SPANS));
        let name = i > start && capital(&word.text);
        let before = out.len();
        out.extend(
            word.tokens
                .iter()
                .filter(|t| !skip.contains(*t) && !reading.unit_tokens.contains(*t))
                .map(|t| LeadWord {
                    token: t.clone(),
                    light: verb || listed || (told && word.lowered),
                    verb: verb || among(low, WENT),
                    name,
                    listed,
                }),
        );
        be = be && out.len() == before;
    }
    out
}

/// `lead(reading, at, skip)`.
pub fn lead(reading: &Reading, at: usize, skip: &BTreeSet<String>) -> Vec<LeadWord> {
    let words = &reading.words;
    let read = |start: usize, end: usize| tokens_in(reading, at, skip, start, end);
    let mut start = clause_start(words, at);
    if let Some(i) = (start + 1..at).rev().find(|&i| among(&words[i].low, JOINS)) {
        let own = read(i + 1, at);
        if says(&own) && words[i + 1..at].iter().any(|w| among(&w.low, BE)) {
            return own;
        }
    }
    let mut out = read(start, at);
    if says(&out) {
        if start > 0 && words[start..at].iter().any(|w| among(stem(&w.low), BACK)) {
            let mut whole = read(clause_start(words, start - 1), start);
            whole.append(&mut out);
            return whole;
        }
        let own = |w: &LeadWord| !w.light && !words[at - 1].tokens.contains(&w.token);
        if start > 0 && !out.iter().any(own) {
            let mut first = clause_start(words, start - 1);
            while first > 0 && words[first - 1].closes == COMMA {
                first = clause_start(words, first - 1);
            }
            let mut whole = read(first, start);
            whole.append(&mut out);
            return whole;
        }
        return out;
    }
    if out.is_empty() && start > 0 && words[start - 1].closes == COMMA {
        out = read(clause_start(words, start - 1), start);
    }
    if out.is_empty() {
        let mut end = at;
        while end < words.len() && words[end].closes == 0 {
            end += 1;
        }
        let mut past = at + 1;
        while past <= end
            && end < words.len()
            && capital(&words[past - 1].text)
            && capital(&words[past].text)
        {
            past += 1;
        }
        out = read(past, (end + 1).min(words.len()));
    }
    while !says(&out) && start > 0 {
        let end = start;
        start = clause_start(words, start - 1);
        out = read(start, end);
        while start > 0 && says(&out) && words[start - 1].closes == COMMA {
            start = clause_start(words, start - 1);
            out = read(start, end);
        }
    }
    out
}

/// `_NAME_WORDS`.
const NAME_WORDS: usize = 2;

/// `_Gap`.
struct Gap<'a> {
    token: Option<&'a str>,
    words: usize,
    name: bool,
}

/// `_gaps(tokens, shared)`.
fn gaps<'a>(tokens: &'a [LeadWord], shared: &BTreeSet<&str>) -> Vec<Gap<'a>> {
    let mut out = Vec::new();
    let (mut held, mut name) = (0, false);
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for word in tokens {
        let token = word.token.as_str();
        if !shared.contains(token) {
            held += usize::from(!word.light);
            name = name || (word.name && !word.light);
        } else if seen.insert(token) {
            out.push(Gap {
                token: Some(token),
                words: held,
                name,
            });
            (held, name) = (0, false);
        }
    }
    out.push(Gap {
        token: None,
        words: held,
        name,
    });
    out
}

/// `two_subjects(new, old, strict=strict, stated=stated)`.
pub fn two_subjects(new: &[LeadWord], old: &[LeadWord], strict: bool, stated: bool) -> bool {
    let theirs: BTreeSet<&str> = old.iter().map(|w| w.token.as_str()).collect();
    let shared: BTreeSet<&str> = new
        .iter()
        .map(|w| w.token.as_str())
        .filter(|t| theirs.contains(t))
        .collect();
    let (mut ours, mut others) = (gaps(new, &shared), gaps(old, &shared));
    if shared.is_empty() {
        return ours[0].words > 0 && others[0].words > 0;
    }
    if !stated && ours[0].words > 0 && others[0].words > 0 {
        return true;
    }
    let names = |gaps: &[Gap]| {
        let all: usize = gaps.iter().map(|g| g.words).sum();
        (1..=NAME_WORDS).contains(&all)
    };
    if strict && names(&ours) && names(&others) {
        return true;
    }
    let order = |gaps: &[Gap]| {
        gaps.iter()
            .map(|g| g.token.map(str::to_owned))
            .collect::<Vec<_>>()
    };
    if order(&ours) != order(&others) {
        if ours[0].token != others[0].token {
            return false;
        }
        ours.truncate(1);
        others.truncate(1);
    }
    ours.iter().zip(&others).any(|(a, b)| {
        (a.words == b.words && (1..=NAME_WORDS).contains(&a.words)) || (a.name && b.name)
    })
}

/// `Own`: what a body says that another does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    pub words: BTreeSet<String>,
    pub said_of: bool,
    pub hedged: bool,
}

/// `_small_name(words, i)`.
fn small_name(words: &[Word], i: usize) -> bool {
    let text = &words[i].text;
    NAMES.iter().any(|name| *text == unicode::cps(name))
        || (*text == [u32::from('A')] && i > 0 && words[i - 1].closes == 0)
}

/// `_WHILES`.
fn a_while(low: &str) -> bool {
    among(low, WHILES) || among(low, SPANS)
}

/// `low in _SMALL | _STOPS | _BE`.
fn a_small_word(low: &str) -> bool {
    [SMALL, STOPS, BE].iter().any(|list| among(low, list))
}

/// Whether two sets of tokens meet.
fn meets(tokens: &[String], set: &BTreeSet<String>) -> bool {
    tokens.iter().any(|t| set.contains(t))
}

/// `_spelled_in(token, other)`. Lengths and prefixes count code points.
fn spelled_in(token: &str, other: &BTreeSet<String>) -> bool {
    let alpha = |t: &str| !t.is_empty() && t.chars().all(|c| unicode::is_alpha(u32::from(c)));
    if other.contains(token) || parts_in(token, other) {
        return true;
    }
    if !alpha(token) {
        return false;
    }
    let size = token.chars().count();
    other.iter().any(|word| {
        let length = word.chars().count();
        let (short, long) = if length < size {
            (word.as_str(), token)
        } else {
            (token, word.as_str())
        };
        if size.min(length) >= STEM
            && long
                .strip_prefix(short)
                .is_some_and(|end| among(end, ENDINGS))
            && alpha(long)
        {
            return true;
        }
        let (mut cut, mut bytes) = (0, 0);
        for (a, b) in token.chars().zip(word.chars()) {
            if a != b {
                break;
            }
            cut += 1;
            bytes += a.len_utf8();
        }
        cut > STEM && among(&token[bytes..], VERB_ENDINGS) && among(&word[bytes..], VERB_ENDINGS)
    })
}

/// `_says_why(words, i, past)`: 0 where the phrase says something else.
fn says_why(words: &[Word], i: usize, past: bool) -> u8 {
    let low = words[i].low.as_str();
    if !past || words[i].closes != 0 || i + 1 == words.len() {
        return 0;
    }
    let mark = |found: bool| if found { COMMA } else { 0 };
    let opens = i == 0 || words[i - 1].closes != 0;
    let after = words[i + 1].low.as_str();
    if among(low, WHY) || (low, after) == ("as", "part") {
        return CLAUSE_END;
    }
    if after == "the" && (low == "after" || low == "with") {
        return mark(among(phrase_end(words, i), EVENTS));
    }
    if low == "for" {
        return mark(among(phrase_end(words, i), REASONS));
    }
    if low == "to" && among(after, AIMS) {
        return if opens { COMMA } else { CLAUSE_END };
    }
    0
}

/// `_phrase_end(words, i)`.
fn phrase_end(words: &[Word], i: usize) -> &str {
    let mut end = i + 1;
    while end < words.len() && among(&words[end].low, ARTICLES) {
        end += 1;
    }
    while end + 1 < words.len() && words[end].closes == 0 {
        if a_small_word(&words[end + 1].low) {
            break;
        }
        end += 1;
    }
    words.get(end).map_or("", |w| w.low.as_str())
}

/// `_timed(reading, value, other, moved=moved)`.
fn timed(reading: &Reading, value: &Range<usize>, other: &Reading, moved: bool) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for unit in &reading.units {
        if !matches!(unit.kind, Kind::Date | Kind::Time | Kind::Weekday) {
            continue;
        }
        let before = match unit.start {
            0 => "",
            start => reading.words[start - 1].low.as_str(),
        };
        if unit.start == value.start
            || before == "of"
            || before == "since"
            || other.units.iter().any(|held| unit.same(held))
            || (moved && other.units.iter().any(|held| unit.kind == held.kind))
        {
            out.extend(unit.start..unit.end);
        }
    }
    out
}

/// `own_words(reading, value, other, tokens, skip)`. An empty `value` is
/// the reference's `range(0)`.
pub fn own_words(
    reading: &Reading,
    value: &Range<usize>,
    other: &Reading,
    tokens: &BTreeSet<String>,
    skip: &BTreeSet<String>,
) -> Own {
    let words = &reading.words;
    let mut theirs = tokens.clone();
    theirs.extend(other.words.iter().flat_map(|w| w.tokens.iter().cloned()));
    let lows: BTreeSet<&str> = other.words.iter().map(|w| w.low.as_str()).collect();
    let moved = words.iter().any(|w| among(&w.low, WENT));
    let timed = timed(reading, value, other, moved);
    let label = label(words, value, &theirs);
    let ours: BTreeSet<&str> = words.iter().map(|w| w.low.as_str()).collect();
    let measured = (0..other.words.len())
        .any(|i| measures(&other.words, i) && !ours.contains(other.words[i].low.as_str()));
    let mut own = Own {
        words: BTreeSet::new(),
        said_of: false,
        hedged: words.is_empty(),
    };
    let mut ends = 0; // The clause mark that ends the phrase being passed over.
    for (i, word) in words.iter().enumerate() {
        let low = word.low.as_str();
        let opens = i == 0 || words[i - 1].closes != 0;
        let before = if opens { "" } else { &words[i - 1].low };
        let why = says_why(words, i, opens || i >= value.end);
        if why != 0 {
            ends = why;
        }
        if !(value.contains(&i) || timed.contains(&i) || reading.given_up(i).is_some()) {
            let named = opens_the_name(words, i, &theirs);
            own.hedged |= !lows.contains(low)
                && (among(low, HEDGES)
                    || which_ones(words, i, &theirs)
                    || (measured && measures(words, i))
                    || (among(low, WENT) && before == "be")
                    || (a_while(low)
                        && (before == "next" || before == "this" || (before == "in" && !moved)))
                    || (low == "back"
                        && !among(before, WENT)
                        && !opens
                        && meets(&words[i - 1].tokens, &theirs))
                    || (low == "back" && named));
            let mut fresh: Vec<&String> = word
                .tokens
                .iter()
                .filter(|t| !skip.contains(*t) && !spelled_in(t, &theirs))
                .collect();
            if small_name(words, i) && other.words.iter().all(|w| w.text != word.text) {
                fresh.push(&word.low);
            }
            if !fresh.is_empty() && ends == 0 && (named || !says_nothing(words, i)) {
                own.words.extend(fresh.into_iter().cloned());
                own.said_of = own.said_of
                    || named
                    || i >= value.end
                    || i < label
                    || in_the_name(words, i, &theirs)
                    || behind(words, i);
            }
        }
        if ends != 0 && word.closes >= ends {
            ends = 0;
        }
    }
    own
}

/// `_measures(words, i)`.
fn measures(words: &[Word], i: usize) -> bool {
    if !among(&words[i].low, MEASURED) {
        return false;
    }
    if i == 0 || words[i - 1].closes != 0 {
        return true;
    }
    let before = words[i - 1].low.as_str();
    let digits = !before.is_empty() && before.chars().all(|c| unicode::is_digit(u32::from(c)));
    !among(before, WHEN) && !among(before, COUNTS) && !digits
}

/// `_which_ones(words, i, other)`.
fn which_ones(words: &[Word], i: usize, other: &BTreeSet<String>) -> bool {
    let word = &words[i];
    if word.closes != 0 || i + 1 == words.len() {
        return false;
    }
    let low = word.low.as_str();
    let before = (i > 0 && words[i - 1].closes == 0).then(|| words[i - 1].low.as_str());
    let after = &words[i + 1];
    let next = after.low.as_str();
    let is = |lists: &[&str]| before.is_some_and(|b| lists.iter().any(|list| among(b, list)));
    let leads = before.is_none_or(str::is_empty) || is(&[ARTICLES, PLACES]);
    if among(low, AGED) {
        let named = low == "new" && among(next, NEW_VALUES);
        return leads && !named && meets(&after.tokens, other);
    }
    if !low.ends_with("ed") || among(low, WENT) || spelled_in(low, other) {
        return false;
    }
    if among(next, BE) || next == "now" {
        return !is(&[BE, HAS, PERSONS, "now longer not"]);
    }
    leads && !among(next, SMALL) && !among(next, STOPS)
}

/// `names_what_changed(reading, value)`.
pub fn names_what_changed(reading: &Reading, value: &Range<usize>) -> bool {
    if value.is_empty() {
        return false;
    }
    let words = &reading.words;
    for i in value.end..words.len() {
        if words[i - 1].closes != 0 || words[i].closes != 0 {
            return false;
        }
        let low = words[i].low.as_str();
        if [VERBS, BE, HAS, WENT].iter().any(|list| among(low, list)) {
            return words[i - 1].low != "from";
        }
    }
    false
}

/// `_label(words, value, other)`: the words of the clause that opens the
/// body, 0 where it is no label.
fn label(words: &[Word], value: &Range<usize>, other: &BTreeSet<String>) -> usize {
    let mut end = 0;
    while end < words.len() && words[end].closes == 0 {
        end += 1;
    }
    if end + 1 > value.start || words.iter().take(end + 1).any(|w| meets(&w.tokens, other)) {
        return 0;
    }
    end + 1
}

/// `opens(reading, at, marker)`.
pub fn opens(reading: &Reading, at: usize, marker: Option<&str>) -> bool {
    !marker.is_some_and(|m| among(m, DROPS)) && (at == 0 || reading.words[at - 1].closes != 0)
}

/// `asks(body)`.
pub fn asks(body: &[u32]) -> bool {
    body.iter().rfind(|&&c| !unicode::is_space(c)) == Some(&u32::from('?'))
}

/// `turned(new, old)`.
pub fn turned(new: &Reading, old: &Reading) -> bool {
    type Ways<'a> = BTreeSet<(&'a String, usize, usize)>;
    fn sides(reading: &Reading) -> (Ways<'_>, BTreeSet<usize>) {
        let words = &reading.words;
        let mut found = Ways::new();
        for i in 1..words.len() {
            let mut before = &words[i - 1];
            if before.closes != 0 || reading.given_up(i).is_some() {
                continue;
            }
            if among(&before.low, ARTICLES) && i > 1 && words[i - 2].closes == 0 {
                before = &words[i - 2];
            }
            if let Some((_, (pair, way))) = SIDES.iter().find(|(side, _)| *side == words[i].low) {
                if !among(&before.low, WENT) {
                    found.extend(before.tokens.iter().map(|t| (t, *pair, *way)));
                }
            }
            for (pair, ways) in TURNED.iter().enumerate() {
                if let Some(way) = ways.iter().position(|w| *w == before.low) {
                    found.extend(words[i].tokens.iter().map(|t| (t, pair, way)));
                }
            }
        }
        let owners = words.iter().filter_map(|w| row_of(&w.low, &WHOSE));
        (found, owners.collect())
    }
    let ((ours, my), (theirs, your)) = (sides(new), sides(old));
    if !my.is_empty() && !your.is_empty() && my.is_disjoint(&your) {
        return true;
    }
    ours.iter()
        .any(|&(token, pair, way)| theirs.contains(&(token, pair, 1 - way)))
}

/// `takes_another(reading, at)`.
pub fn takes_another(reading: &Reading, at: usize) -> bool {
    let words = &reading.words;
    words[clause_start(words, at)..at]
        .iter()
        .any(|w| among(&w.low, TAKES))
}

/// `reaches_further(reading, value)`.
pub fn reaches_further(reading: &Reading, value: &Range<usize>) -> bool {
    if value.is_empty() {
        return false;
    }
    let words = &reading.words;
    let lead = &words[clause_start(words, value.start)..value.start];
    lead.iter().any(|w| among(&w.low, REACHES))
        && (lead.last().is_some_and(|w| capital(&w.text)) || amount(reading, value.start).is_none())
}

/// `gives_up_another(reading, at, other)`.
pub fn gives_up_another(reading: &Reading, at: Option<usize>, other: &BTreeSet<String>) -> bool {
    let Some(gone) = at.and_then(|at| reading.given_up(at)) else {
        return false;
    };
    if reading.units.iter().any(|u| u.start == gone.start) {
        return false;
    }
    reading.words[gone.start..gone.end]
        .iter()
        .any(|w| !w.tokens.is_empty() && !w.tokens.iter().any(|t| spelled_in(t, other)))
}

/// `_says_nothing(words, i)`.
fn says_nothing(words: &[Word], i: usize) -> bool {
    let low = unowned(&words[i].low);
    let before = (i > 0 && words[i - 1].closes == 0).then(|| words[i - 1].low.as_str());
    let after = words.get(i + 1).map_or("", |w| w.low.as_str());
    let opposite = || OPPOSITES.iter().any(|row| row_of(low, row).is_some());
    if among(low, PLAIN) || among(low, WENT) || low.ends_with("n't") {
        return true;
    }
    if among(low, LIGHT_WORDS) && !opposite() {
        return true;
    }
    if among(low, COUNTS) && among(after, SPANS) {
        return true;
    }
    if (low == "last" || low == "next") && a_while(after) {
        return true;
    }
    if weekday_of(low).is_some() {
        return false;
    }
    if low.ends_with("ed") && verb_formed(words, i) {
        return true;
    }
    let Some(before) = before else {
        return false;
    };
    if a_while(low) && among(before, WHEN) {
        return true;
    }
    low.ends_with("ing") && among(before, BE) && verb_formed(words, i)
}

/// `_opens_the_name(words, i, other)`.
fn opens_the_name(words: &[Word], i: usize, other: &BTreeSet<String>) -> bool {
    let word = &words[i];
    if word.closes != 0 || i + 1 == words.len() {
        return false;
    }
    if among(&word.low, ARTICLES) || word.low == "current" || word.low == "latest" {
        return false;
    }
    let after = &words[i + 1];
    if among(&after.low, LIGHT_WORDS) || !meets(&after.tokens, other) {
        return false;
    }
    let start = clause_start(words, i);
    if words[start..i].iter().any(|w| !among(&w.low, ARTICLES)) {
        return false;
    }
    start < i || !among(&word.low, WENT)
}

/// `_in_the_name(words, i, other)`.
fn in_the_name(words: &[Word], i: usize, other: &BTreeSet<String>) -> bool {
    if words[i].closes != 0 || i + 1 == words.len() {
        return false;
    }
    let after = &words[i + 1];
    if !among(&after.low, LIGHT_WORDS) && meets(&after.tokens, other) {
        return true;
    }
    if i > 0 && words[i - 1].closes == 0 && after.closes == 0 {
        let before = &words[i - 1];
        let verb = [WENT, VERBS, BE, HAS]
            .iter()
            .any(|list| among(&after.low, list));
        if verb && !among(&before.low, LIGHT_WORDS) && meets(&before.tokens, other) {
            return true;
        }
    }
    for word in &words[i + 1..] {
        if among(&word.low, OWNERS) {
            return true;
        }
        if word.closes != 0 {
            break;
        }
    }
    false
}

/// `_behind(words, i)`.
fn behind(words: &[Word], i: usize) -> bool {
    let goes_on = |at: usize| at > 0 && words[at - 1].closes == 0;
    let mut start = i;
    while goes_on(start) && !a_small_word(&words[start - 1].low) {
        start -= 1;
    }
    if goes_on(start) && among(&words[start - 1].low, ARTICLES) {
        start -= 1;
    }
    goes_on(start) && among(&words[start - 1].low, PLACES)
}

/// `opposed(new, at_new, old, at_old)`.
pub fn opposed(new: &Reading, at_new: usize, old: &Reading, at_old: usize) -> bool {
    let sides = |reading: &Reading, at: usize| {
        let words = &reading.words;
        let mut out: BTreeSet<(usize, usize)> = BTreeSet::new();
        for word in &words[clause_start(words, at)..at] {
            for (group, row) in OPPOSITES.iter().enumerate() {
                out.extend(row_of(&word.low, row).map(|side| (group, side)));
            }
        }
        out
    };
    let theirs = sides(old, at_old);
    sides(new, at_new)
        .iter()
        .any(|a| theirs.iter().any(|b| a.0 == b.0 && a != b))
}

/// `_of_what(reading, at)`.
fn of_what(reading: &Reading, at: usize) -> BTreeSet<&String> {
    let words = &reading.words;
    let mut out = BTreeSet::new();
    for i in at + 1..(at + 3).min(words.len()) {
        if words[i - 1].closes != 0 {
            break;
        }
        if words[i].low == "of" {
            for word in words.iter().skip(i + 1).take(4) {
                if among(&word.low, STOPS) {
                    break;
                }
                out.extend(word.tokens.iter());
                if word.closes != 0 {
                    break;
                }
            }
            break;
        }
    }
    out
}

/// `_ALIKE`.
const ALIKE: &str = "such same other";

/// `_described(reading, at, skip)`.
fn described<'a>(
    reading: &'a Reading,
    at: usize,
    skip: &BTreeSet<String>,
) -> BTreeMap<&'a String, Vec<&'a String>> {
    let words = &reading.words;
    let skipped = |t: &String| skip.contains(t) || reading.unit_tokens.contains(t);
    let mut end = at;
    while end < words.len() && words[end].closes == 0 {
        end += 1;
    }
    let mut out: BTreeMap<&String, Vec<&String>> = BTreeMap::new();
    for i in clause_start(words, at) + 1..(end + 1).min(words.len()) {
        let before = &words[i - 1];
        if i == at
            || i == at + 1
            || before.tokens.is_empty()
            || among(&words[i].low, ALIKE)
            || [LIGHT_WORDS, DID].iter().any(|l| among(&before.low, l))
            || before.text.iter().any(|&c| numeral(c))
            || verb_formed(words, i - 1)
            || before.tokens.iter().any(skipped)
        {
            continue;
        }
        for token in words[i].tokens.iter().filter(|t| !skipped(t)) {
            out.entry(token).or_default().extend(before.tokens.iter());
        }
    }
    out
}

/// `_whose(reading, at)`.
fn whose(reading: &Reading, at: usize) -> Vec<&String> {
    let words = &reading.words;
    let mut out = Vec::new();
    let mut held = false;
    for word in &words[clause_start(words, at)..at] {
        let low = word.low.as_str();
        if low == "for" || low == "of" {
            held = true;
        } else if (among(low, SMALL) && !among(low, THE))
            || [BE, WENT, LIGHT_WORDS].iter().any(|l| among(low, l))
        {
            held = false;
        } else if held {
            out.extend(
                word.tokens
                    .iter()
                    .filter(|t| !reading.unit_tokens.contains(*t)),
            );
        }
    }
    out
}

/// `described_apart(new, at_new, old, at_old, raw, skip)`.
pub fn described_apart(
    new: &Reading,
    at_new: usize,
    old: &Reading,
    at_old: usize,
    raw: (&BTreeSet<String>, &BTreeSet<String>),
    skip: &BTreeSet<String>,
) -> bool {
    let (ours, theirs) = (described(new, at_new, skip), described(old, at_old, skip));
    let own = |said: &[&String], other: &BTreeSet<String>| !said.iter().any(|t| said_in(t, other));
    if ours.iter().any(|(word, said)| {
        theirs
            .get(word)
            .is_some_and(|held| own(said, raw.1) && own(held, raw.0))
    }) {
        return true;
    }
    let (ours, theirs) = (whose(new, at_new), whose(old, at_old));
    !ours.is_empty() && !theirs.is_empty() && own(&ours, raw.1) && own(&theirs, raw.0)
}

/// `_label_at(words, at)`; None where the reference's is below 0.
fn label_at(words: &[Word], at: usize) -> Option<usize> {
    let mut i = at.checked_sub(1)?;
    while i > 0
        && (words[i].tokens.is_empty()
            || among(&words[i].low, LIGHT_WORDS)
            || among(&words[i].low, ALIKE))
    {
        i -= 1;
    }
    Some(i)
}

/// `_closer(reading, at)`.
fn closer(reading: &Reading, at: usize) -> Option<(&Word, &Word)> {
    let words = &reading.words;
    let i = label_at(words, at)?;
    if i > 1
        && [MODALS, PERSONS]
            .iter()
            .any(|l| among(&words[i - 2].low, l))
    {
        return None;
    }
    let before = &words[i.checked_sub(1)?];
    let named = before.closes == 0
        && !before.tokens.is_empty()
        && !among(&before.low, LIGHT_WORDS)
        && !before.text.iter().any(|&c| numeral(c))
        && !verb_formed(words, i - 1);
    named.then(|| (before, &words[i]))
}

/// `labelled_apart(new, at_new, old, at_old, raw)`.
pub fn labelled_apart(
    new: &Reading,
    at_new: usize,
    old: &Reading,
    at_old: usize,
    raw: (&BTreeSet<String>, &BTreeSet<String>),
) -> bool {
    [
        (new, at_new, old, at_old, raw.1),
        (old, at_old, new, at_new, raw.0),
    ]
    .into_iter()
    .any(|(reading, at, there, there_at, other)| {
        closer(reading, at).is_some_and(|(before, label)| {
            !before.tokens.iter().any(|t| said_in(t, other))
                && label_at(&there.words, there_at).is_some_and(|i| {
                    label
                        .tokens
                        .iter()
                        .any(|t| there.words[i].tokens.contains(t))
                })
        })
    })
}

/// `gives_up_elsewhere(new, other)`.
pub fn gives_up_elsewhere(new: &Reading, other: &BTreeSet<String>) -> bool {
    new.gone.iter().filter(|g| g.marker != "from").any(|gone| {
        let mut said = new.words[gone.start..gone.end]
            .iter()
            .filter(|w| {
                !w.tokens.is_empty() && (w.text.iter().any(|&c| numeral(c)) || capital(&w.text))
            })
            .peekable();
        said.peek().is_some() && !said.any(|w| w.tokens.iter().any(|t| other.contains(t)))
    })
}

/// `one_amount(new, at_new, old, at_old)`.
pub fn one_amount(new: &Reading, at_new: usize, old: &Reading, at_old: usize) -> bool {
    let ours = amount(new, at_new);
    ours.is_some() && ours == amount(old, at_old)
}

/// `_amount(reading, at)`.
fn amount(reading: &Reading, at: usize) -> Option<(String, Option<char>)> {
    let word = &reading.words[at];
    let low = word.low.replace([',', '_'], "");
    let figure = low.trim_end_matches(|c: char| c.is_ascii_lowercase());
    if figure.is_empty() || !figure.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let unit = match low[figure.len()..].chars().next() {
        None if word.closes == 0 => reading
            .words
            .get(at + 1)
            .and_then(|next| next.low.chars().next()),
        unit => unit,
    };
    Some((figure.to_string(), unit))
}

/// `of_two_things(new, at_new, old, at_old)`.
pub fn of_two_things(new: &Reading, at_new: usize, old: &Reading, at_old: usize) -> bool {
    let (ours, theirs) = (of_what(new, at_new), of_what(old, at_old));
    !ours.is_subset(&theirs) && !theirs.is_subset(&ours)
}

/// `_parts_in(token, other)`.
fn parts_in(token: &str, other: &BTreeSet<String>) -> bool {
    token.contains('-') && token.split('-').all(|part| other.contains(part))
}

/// `_shared_at(tokens, other)`.
fn shared_at(tokens: &[LeadWord], other: &BTreeSet<String>) -> Vec<usize> {
    tokens
        .iter()
        .enumerate()
        .filter(|(_, w)| other.contains(&w.token) || parts_in(&w.token, other))
        .map(|(i, _)| i)
        .collect()
}

/// `tells_an_act(tokens, other)`.
pub fn tells_an_act(tokens: &[LeadWord], other: &BTreeSet<String>) -> bool {
    let shared = shared_at(tokens, other);
    shared.last().is_some_and(|&last| {
        tokens[..last]
            .iter()
            .enumerate()
            .any(|(i, w)| w.verb && !shared.contains(&i))
    })
}

/// `one_claim(tokens, other, changes=changes)`.
pub fn one_claim(tokens: &[LeadWord], other: &BTreeSet<String>, changes: bool) -> bool {
    let Some(&last) = shared_at(tokens, other).last() else {
        return false;
    };
    if !changes && tells_an_act(tokens, other) {
        return false;
    }
    tokens[last + 1..]
        .iter()
        .all(|w| w.listed || (changes && w.verb))
}
