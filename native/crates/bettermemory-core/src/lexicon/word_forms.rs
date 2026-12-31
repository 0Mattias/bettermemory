//! `word_forms`: the other spellings a memory may hold a query's word under,
//! which the index's match ([`super::fts_match_query`]) and the rankers
//! ([`crate::search`]) read alike. The module of the reference says why each
//! rule is there.

use std::collections::HashMap;

use super::{is_stopword, stem_segment};
use crate::unicode;

/// `FORM_WEIGHT`.
pub const FORM_WEIGHT: f64 = 0.75;
const MAX_WORDS: usize = 24;
const MAX_JOINED: usize = 4;

/// `_WHOLE`, sorted.
#[rustfmt::skip]
const WHOLE: &[&str] = &[
    "apartment", "basement", "comment", "commitment", "compartment", "department",
    "direction", "during", "evening", "exception", "fraction", "heading",
    "last", "long", "morning", "past", "position", "procession", "production",
    "question", "reaction", "setting", "statement", "succession", "tim",
    "united",
];

/// `_IRREGULAR`.
#[rustfmt::skip]
const IRREGULAR: &[(&str, &[&str])] = &[
    ("appendix", &["appendices"]),
    ("approve", &["approval"]),
    ("arrive", &["arrival"]),
    ("begin", &["began", "begun"]),
    ("break", &["broke", "broken"]),
    ("bring", &["brought"]),
    ("build", &["built"]),
    ("buy", &["bought"]),
    ("choose", &["chose", "chosen"]),
    ("decide", &["decision"]),
    ("deliver", &["delivery"]),
    ("deny", &["denial"]),
    ("draw", &["drawn", "drew"]),
    ("drive", &["driven", "drove"]),
    ("freeze", &["froze", "frozen"]),
    ("give", &["gave", "given"]),
    ("grow", &["grew", "grown"]),
    ("hide", &["hid", "hidden"]),
    ("hold", &["held"]),
    ("index", &["indices"]),
    ("keep", &["kept"]),
    ("license", &["licence"]),
    ("lose", &["lost"]),
    ("matrix", &["matrices"]),
    ("meet", &["met"]),
    ("pay", &["paid"]),
    ("propose", &["proposal"]),
    ("recover", &["recovery"]),
    ("refuse", &["refusal"]),
    ("remove", &["removal"]),
    ("renew", &["renewal"]),
    ("retrieve", &["retrieval"]),
    ("run", &["ran"]),
    ("sell", &["sold"]),
    ("send", &["sent"]),
    ("spend", &["spent"]),
    ("take", &["taken", "took"]),
    ("teach", &["taught"]),
    ("throw", &["threw", "thrown"]),
    ("try", &["tried"]),
    ("vertex", &["vertices"]),
    ("withdraw", &["withdrawal", "withdrew"]),
    ("write", &["written", "wrote"]),
];

/// `_GERMAN`, sorted.
#[rustfmt::skip]
const GERMAN: &[&str] = &[
    "beim", "das", "dem", "der", "ein", "eine", "einem", "einen",
    "einer", "fur", "gibt", "haben", "ich", "kein", "keine", "nicht",
    "oder", "und", "unser", "unsere", "vom", "von", "wann", "warum",
    "welche", "welchen", "welcher", "welches", "wenn", "wer", "werden", "wie",
    "wieso", "wir", "wird", "wo", "zum", "zur",
];
const GERMAN_ENDINGS: [&str; 8] = ["ungen", "ung", "en", "em", "er", "es", "n", "t"];

/// `Reading`: the spellings each token of a query is looked for under,
/// beside its own, by the token.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub forms: HashMap<String, Vec<String>>,
    pub names: HashMap<String, Vec<String>>,
    pub parts: HashMap<String, Vec<String>>,
}

impl Reading {
    /// `Reading.others`, each with what an occurrence counts for.
    pub fn others<'a>(&'a self, token: &str) -> impl Iterator<Item = (&'a String, f64)> {
        let of = |kind: &'a HashMap<String, Vec<String>>, weight: f64| {
            let words = kind.get(token).map_or(&[][..], Vec::as_slice);
            words.iter().map(move |word| (word, weight))
        };
        of(&self.forms, FORM_WEIGHT).chain(of(&self.names, 1.0))
    }

    fn parts_of(&self, token: &str) -> &[String] {
        self.parts.get(token).map_or(&[], Vec::as_slice)
    }

    /// `Reading.shown_by`: `tokens` and all that counts as one of them.
    pub fn shown_by(&self, tokens: &[String]) -> Vec<String> {
        let mut shown = tokens.to_vec();
        for token in tokens {
            let others = self.others(token).map(|(word, _)| word);
            for word in others.chain(self.parts_of(token)) {
                push_new(&mut shown, word.clone());
            }
        }
        shown
    }
}

fn push_new(list: &mut Vec<String>, word: String) {
    if !list.contains(&word) {
        list.push(word);
    }
}

/// `read_query`: `words` is the query folded and not stemmed, in order, and
/// `tokens` its content tokens.
pub fn read_query(query: &[u32], words: &[String], tokens: &[String]) -> Reading {
    let mut asked: Vec<&String> = Vec::new();
    for token in tokens {
        if !asked.contains(&token) {
            asked.push(token);
        }
    }
    let mut reading = Reading::default();
    if asked.len() > MAX_WORDS {
        return reading;
    }
    let german = is_german(query, words);
    for token in &asked {
        let mut kin = english(token);
        if german {
            kin.extend(german_forms(token));
        }
        let mut found = Vec::new();
        for form in kin {
            if form != **token && !is_stopword(&form) {
                push_new(&mut found, form);
            }
        }
        if !found.is_empty() {
            reading.forms.insert((*token).clone(), found);
        }
    }
    joined(words, |name, members| {
        for member in members {
            if asked.contains(&member) && *member != name {
                push_new(
                    reading.names.entry(member.clone()).or_default(),
                    name.clone(),
                );
            }
        }
    });
    for name in names(query) {
        let pieces = name_parts(&name);
        let token = stem_segment(&name.to_ascii_lowercase());
        if asked.contains(&&token) && pieces.len() > 1 && pieces.iter().all(|p| p.len() > 1) {
            let parts = pieces
                .iter()
                .map(|p| stem_segment(&p.to_ascii_lowercase()))
                .collect();
            reading.parts.insert(token, parts);
        }
    }
    reading
}

/// `_joined`, each name and the tokens it stands for handed to `found`.
fn joined(words: &[String], mut found: impl FnMut(String, &[String])) {
    let spelled: Vec<String> = words
        .iter()
        .map(|word| {
            word.split('-')
                .map(stem_segment)
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect();
    for (start, first) in words.iter().enumerate() {
        if first.contains('-') {
            found(
                stem_segment(&first.replace('-', "")),
                &spelled[start..=start],
            );
            continue;
        }
        let begins = first.is_ascii() && first.starts_with(|c: char| c.is_ascii_alphabetic());
        if !begins || is_stopword(first) {
            continue;
        }
        for end in start + 2..=(start + MAX_JOINED).min(words.len()) {
            let last = &words[end - 1];
            if !last.bytes().all(|b| b.is_ascii_alphanumeric()) {
                break;
            }
            let name = words[start..end].concat();
            if !is_stopword(last) && name.len() >= 5 {
                let members = &spelled[start..end];
                found(stem_segment(&name), members);
                found(members.join("-"), members);
            }
        }
    }
}

/// `_NAME.finditer(query)`: each whole word of ASCII letters and digits that
/// begins with a letter and holds a capital after its first character.
fn names(query: &[u32]) -> Vec<String> {
    query
        .split(|&c| !unicode::is_word(c))
        .filter(|run| run.iter().all(|&c| c < 0x80 && c != u32::from(b'_')))
        .map(|run| run.iter().map(|&c| c as u8 as char).collect::<String>())
        .filter(|name| {
            name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.bytes().skip(1).any(|b| b.is_ascii_uppercase())
        })
        .collect()
}

/// `_NAME_PART.findall(name)`: runs of capitals that no small letter
/// follows, or with a plural's "s", words with or without a capital, and
/// runs of digits.
fn name_parts(name: &str) -> Vec<&str> {
    let bytes = name.as_bytes();
    let run = |from: usize, is: fn(&u8) -> bool| -> usize {
        from + bytes[from..].iter().take_while(|b| is(b)).count()
    };
    let mut parts = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let capitals = run(at, u8::is_ascii_uppercase);
        let small_next = bytes.get(capitals).is_some_and(u8::is_ascii_lowercase);
        let plural = capitals > at + 1
            && bytes.get(capitals) == Some(&b's')
            && !bytes.get(capitals + 1).is_some_and(u8::is_ascii_lowercase);
        let end = if plural {
            capitals + 1
        } else if capitals > at + usize::from(small_next) {
            capitals - usize::from(small_next)
        } else if bytes[at].is_ascii_digit() {
            run(at, u8::is_ascii_digit)
        } else {
            run(capitals, u8::is_ascii_lowercase)
        };
        parts.push(&name[at..end]);
        at = end;
    }
    parts
}

fn holds(sorted: &[&str], word: &str) -> bool {
    sorted.binary_search(&word).is_ok()
}

fn plain(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphabetic())
}

/// `_kin(stem)[0].get(word, ())`: an irregular word's forms.
fn irregular_forms(word: &str) -> impl Iterator<Item = String> + '_ {
    let of = IRREGULAR
        .iter()
        .find(|(head, _)| stem_segment(head) == word);
    of.into_iter()
        .flat_map(|(_, others)| others.iter().map(|other| stem_segment(other)))
}

/// `_kin(stem)[1].get(form)`: the word an irregular form belongs to.
fn word_of(form: &str) -> Option<String> {
    IRREGULAR
        .iter()
        .find(|(_, others)| others.iter().any(|other| stem_segment(other) == form))
        .map(|(head, _)| stem_segment(head))
}

/// `_english`.
fn english(token: &str) -> Vec<String> {
    let mut out = Vec::new();
    if token.len() < 2 || holds(WHOLE, token) || !plain(token) {
        return out;
    }
    for base in bases(token) {
        for form in inflected(&base).into_iter().chain(irregular_forms(&base)) {
            if !holds(WHOLE, &form) {
                push_new(&mut out, form);
            }
        }
    }
    out
}

fn is_vowel(byte: u8) -> bool {
    b"aeiou".contains(&byte)
}

/// `_bases`.
fn bases(token: &str) -> Vec<String> {
    if let Some(word) = word_of(token) {
        return vec![word];
    }
    let n = token.len();
    let cut: Vec<&str> = if token.ends_with("ing") {
        undoubled(&token[..n - 3])
    } else if token.ends_with("eed") {
        if n > 5 {
            vec![&token[..n - 1]]
        } else {
            Vec::new()
        }
    } else if token.ends_with("ed") && token != "embed" {
        undoubled(&token[..n - 2])
    } else if token.ends_with("ion") && n >= 8 {
        let mut cut = vec![&token[..n - 3]];
        if token.ends_with("ification") {
            cut.push(&token[..n - 6]);
        } else if token.ends_with("ation") {
            cut.push(&token[..n - 5]);
        }
        cut
    } else if token.ends_with("ment") && n >= 7 {
        vec![&token[..n - 4]]
    } else {
        Vec::new()
    };
    let mut bases: Vec<String> = cut
        .into_iter()
        .filter(|rest| rest.len() >= 3 && rest.bytes().any(|b| is_vowel(b) || b == b'y'))
        // The index's spelling of a word whose last "e" the ending took.
        .map(|rest| match rest {
            _ if rest.ends_with('e') => stem_segment(rest),
            _ => stem_segment(&format!("{rest}e")),
        })
        .collect();
    if bases.is_empty() || token.ends_with("ion") || token.ends_with("ment") {
        bases.push(token.to_owned());
    }
    for base in bases.clone() {
        if base.len() > 5 && (base.ends_with("is") || base.ends_with("iz")) {
            let other = if base.ends_with('s') { "z" } else { "s" };
            bases.push(format!("{}{other}", &base[..base.len() - 1]));
        }
    }
    bases
}

/// `_undoubled`.
fn undoubled(rest: &str) -> Vec<&str> {
    let b = rest.as_bytes();
    let n = b.len();
    if n < 4 || b[n - 1] != b[n - 2] || !b"bdfgklmnprt".contains(&b[n - 1]) {
        return vec![rest];
    }
    if b"fl".contains(&b[n - 1]) {
        return vec![&rest[..n - 1], rest];
    }
    vec![&rest[..n - 1]]
}

/// `_ENDS_SHORT.search(base)`.
fn ends_short(base: &str) -> bool {
    let b = base.as_bytes();
    let n = b.len();
    n >= 2
        && b"bdgklmnprt".contains(&b[n - 1])
        && (is_vowel(b[n - 2]) || b[n - 2] == b'y')
        && (n == 2 || !is_vowel(b[n - 3]))
}

/// `_inflected`.
fn inflected(base: &str) -> Vec<String> {
    let mut out = vec![base.to_owned()];
    let mut base = base.to_owned();
    if let Some(head) = base.strip_suffix('i') {
        if !head.bytes().last().is_some_and(is_vowel) {
            out.push(format!("{base}ed"));
            out.push(format!("{head}ying"));
            if base.ends_with("ifi") {
                out.push(format!("{head}ication"));
            }
            return out;
        }
        base = format!("{head}y");
    } else if base.ends_with('e') && !base.ends_with("ee") {
        base.pop();
    }
    let last = base.bytes().last().unwrap_or(b' ');
    let mut add = |ending: &str| out.push(format!("{base}{ending}"));
    add(if base.ends_with('e') { "d" } else { "ed" });
    add("ing");
    if ends_short(&base) {
        let doubled = last as char;
        add(&format!("{doubled}ed"));
        add(&format!("{doubled}ing"));
    }
    add("ment");
    if b"cglrsv".contains(&last) {
        add("ement");
    }
    if b"st".contains(&last) && base.len() >= 5 {
        add("ion");
    }
    if b"lmnrtz".contains(&last) && !base.ends_with("at") {
        add("ation");
    }
    out
}

/// `_is_german`.
fn is_german(query: &[u32], words: &[String]) -> bool {
    let umlaut = |&c: &u32| [0xE4, 0xF6, 0xFC, 0xDF, 0xC4, 0xD6, 0xDC, 0x1E9E].contains(&c);
    words.iter().any(|word| holds(GERMAN, word))
        || (query.iter().any(umlaut) && !words.iter().any(|word| is_stopword(word)))
}

/// `_german`.
fn german_forms(token: &str) -> Vec<String> {
    if !plain(token) {
        return Vec::new();
    }
    let rest = GERMAN_ENDINGS
        .iter()
        .find(|end| token.ends_with(*end) && token.len() - end.len() >= 4)
        .map_or(token, |end| &token[..token.len() - end.len()]);
    if rest.len() < 4 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for ending in std::iter::once("").chain(GERMAN_ENDINGS) {
        push_new(&mut out, stem_segment(&format!("{rest}{ending}")));
    }
    out
}
