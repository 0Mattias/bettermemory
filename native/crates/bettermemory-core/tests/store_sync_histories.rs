//! Random histories of one owner's devices, each a real store. They write,
//! edit, link, label, check, remove, restore, prune and forget apart, and
//! exchange two at a time, most of them through `store::exchange`, some over
//! a line that breaks first. An exchange can break off, bring only a part,
//! arrive late, or have writes in the middle of it, a device can be put back
//! to a backup, the devices can start a new list, and some held the same
//! memories before they were paired.
//!
//! A forget takes the memory it names and the copies of it, and a prune
//! nothing. After every full exchange the two hold the same, and a word of
//! what is forgotten only where a memory that was not still stands at it; at
//! the end no device holds any, and another exchange writes nothing. No
//! memory is gone that nobody forgot, and no text that nobody replaced or
//! forgot, unless a backup from before it was put back everywhere. Nor does
//! a device lose such a text to another: whoever else has it may never come.
//!
//! Any of them answers whether a memory is a rule, by clocks that differ.
//! After every full exchange the two have one answer about each text that
//! stands, and none is earlier than one that either had.
//!
//! They move the memories from project to project too, join and rename those,
//! and open memories on different days. After every full exchange each memory
//! is in one project on the two, of one name, and was used last on one day.
//!
//! Each text, link's note and reason has a word of its own, which the test
//! looks for in every file of a store, with the hash of its line.
//! `BM_STORE_HISTORIES` sets how many histories, `BM_STORE_FROM` the first
//! one, and `BM_STORE_HISTORY` the one to run alone, with its steps printed.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::standing::body_sha256;
use bettermemory_core::store::home::Answer;
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::used::{days, Days};
use bettermemory_core::store::writers::{Put, Relink, Verify};
use bettermemory_core::sync::content::line_hashes;
use bettermemory_core::unicode::cps;
use common::bulk::Replay;
use common::moves::{ALL, ORCHARD, QUARRY};
use common::owner::{exchange, in_batches, owner, sync, two, Sent};
use common::paired::{m, provider, unpaired, Paired};
use common::written::instant;
use serde_json::{json, Value};

const DEVICES: usize = 4;
const STEPS: usize = 40;
/// Everything removed is past its time.
const AT_ONCE: i128 = -1_000_000_000_000_000;

fn loud() -> bool {
    std::env::var_os("BM_STORE_HISTORY").is_some()
}
/// What happens in a history that is run alone.
macro_rules! say {
    ($($part:tt)*) => {
        if loud() {
            println!($($part)*);
        }
    };
}

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }
    fn one<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.roll(of.len())]
    }
}

/// The words of `text`, each `zqNNNNzq`.
fn words(text: &str) -> BTreeSet<String> {
    let b = text.as_bytes();
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i + 8 <= b.len() {
        if &b[i..i + 2] == b"zq" && &b[i + 6..i + 8] == b"zq" {
            out.insert(text[i..i + 8].to_owned());
            i += 8;
        } else {
            i += 1;
        }
    }
    out
}
fn body_word(content: &str) -> String {
    let v: Value = serde_json::from_str(content).expect("one");
    words(v["body"].as_str().expect("one"))
        .into_iter()
        .next()
        .expect("one")
}

#[derive(Default)]
struct Owner {
    n: usize,
    /// The words each memory was written or seen with: of its body, its
    /// links' notes and its reason.
    seen: BTreeMap<String, BTreeSet<String>>,
    /// The words of the notes on links to each.
    notes: BTreeMap<String, BTreeSet<String>>,
    /// The words of every body.
    bodies: BTreeSet<String>,
    /// Those of a body an edit replaced, on a device that showed it.
    replaced: BTreeSet<String>,
    /// The memories each copy was split from.
    split_from: BTreeMap<String, BTreeSet<String>>,
    /// What the owner named to be forgotten.
    named: BTreeSet<String>,
    /// The words and the memories no device had any more once one was put
    /// back to a backup.
    excused: BTreeSet<String>,
    /// Words two devices had apart before the pairing: each keeps its own.
    loose: BTreeSet<String>,
    excused_ids: BTreeSet<String>,
}

impl Owner {
    fn word(&mut self) -> String {
        self.n += 1;
        format!("zq{:04}zq", self.n)
    }
    fn look(&mut self, device: &mut Paired) {
        for (id, content) in device.all() {
            let v: Value = serde_json::from_str(&content).expect("one");
            for l in v["links"].as_array().expect("one") {
                let to = l["target_id"].as_str().expect("one").to_owned();
                let w = words(l["note"].as_str().unwrap_or(""));
                self.notes.entry(to).or_default().extend(w);
            }
            // The words of its text, its reason; not its label's lines.
            let mut v = v;
            v["outside"] = Value::Null;
            self.seen
                .entry(id)
                .or_default()
                .extend(words(&v.to_string()));
        }
        for row in device.texts(
            "SELECT memory_id || ' ' || split_from_json FROM versions WHERE split_from_json != '[]'",
        ) {
            let (id, from) = row.split_once(' ').expect("one");
            let from: Vec<String> = serde_json::from_str(from).expect("one");
            self.split_from.entry(id.to_owned()).or_default().extend(from);
        }
    }
    /// The words that go with the forgotten `ids`.
    fn words_of(&self, ids: &BTreeSet<String>) -> BTreeSet<String> {
        ids.iter()
            .flat_map(|id| self.seen.get(id).into_iter().chain(self.notes.get(id)))
            .flatten()
            .filter(|w| !self.loose.contains(*w))
            .cloned()
            .collect()
    }
    /// Did the owner forget `id`, or a memory it is a copy of?
    fn meant(&self, id: &str) -> bool {
        self.named.contains(id)
            || self
                .split_from
                .get(id)
                .is_some_and(|f| f.iter().any(|id| self.meant(id)))
    }
    /// Nothing `device` said `before` it took something is gone from it but
    /// what an edit replaced or what is forgotten.
    fn check_kept(&self, device: &Paired, before: &BTreeSet<String>, what: &str) {
        let ids = device.forgotten();
        let seen = ids.iter().filter_map(|id| self.seen.get(id)).flatten();
        let gone: BTreeSet<String> = seen.cloned().collect();
        for word in before.difference(&bodies(device)) {
            let is_meant = [&self.replaced, &gone];
            assert!(
                is_meant.iter().any(|of| of.contains(word)),
                "{what}: {word} is lost on one device"
            );
        }
    }
    /// No file of `device` has a word of what it forgot, but where a memory
    /// it kept stands at it.
    fn check_words(&self, device: &mut Paired, what: &str) {
        let standing: BTreeSet<String> = device.all().values().flat_map(|c| words(c)).collect();
        let gone = self.words_of(&device.forgotten());
        let left = &left_in(&device.c, &gone) - &standing;
        assert!(left.is_empty(), "{what}: {left:?} of what is forgotten");
    }
}

/// The words of every text `device` has a memory of.
fn bodies(device: &Paired) -> BTreeSet<String> {
    let all = device.texts("SELECT body FROM memories UNION ALL SELECT body FROM tombstones");
    all.iter().flat_map(|body| words(body)).collect()
}

/// Those of `words` that stand in a file of `c`, or the hash of whose line
/// does. Each file is read through once: this is most of the test's time.
fn left_in(c: &Path, words: &BTreeSet<String>) -> BTreeSet<String> {
    let hashes: BTreeMap<String, &String> =
        words.iter().map(|w| (line_of(&text_of(w)), w)).collect();
    let mut left = BTreeSet::new();
    for entry in std::fs::read_dir(c).expect("the store's folder") {
        let path = entry.expect("an entry").path();
        if !path.is_file() {
            continue;
        }
        let bytes = std::fs::read(&path).expect("read");
        let text = |from: usize, len: usize| {
            let of = bytes.get(from..from + len)?;
            std::str::from_utf8(of).ok()
        };
        for (at, byte) in bytes.iter().enumerate() {
            let found = match byte {
                b'z' => text(at, 8).and_then(|word| words.get(word)),
                b'"' => text(at + 1, 64).and_then(|hash| hashes.get(hash).copied()),
                _ => None,
            };
            left.extend(found.cloned());
        }
    }
    left
}

fn text_of(word: &str) -> String {
    format!("the {word} is in the hall")
}

/// The hash a label has of the one line of `body`.
fn line_of(body: &str) -> String {
    let line = line_hashes(&cps(body)).pop_first().expect("a line");
    line.iter().filter_map(|c| char::from_u32(*c)).collect()
}

fn write(device: &mut Paired, id: &str, body: &str, links: &Value) {
    file(device, id, body, links, ("global", 0));
}

/// The same under `scope`, in that hour.
fn file(device: &mut Paired, id: &str, body: &str, links: &Value, (scope, hour): (&str, usize)) {
    let record = json!({"id": id, "body": body, "scopes": [scope], "confidence": "high",
        "source": "explicit-statement", "links": links,
        "created": "2001-01-01T00:00:00+00:00",
        "updated": format!("2001-01-01T{hour:02}:00:00+00:00")});
    device
        .store
        .put_memory(
            &mut provider(),
            &common::bulk::memory(&record),
            Put::default(),
        )
        .expect("put");
}

fn links(device: &Paired, owner: &mut Owner, dice: &mut Dice, id: &str) -> Value {
    if dice.roll(2) == 0 {
        return json!([]);
    }
    let any = device.texts(&format!(
        "SELECT id FROM memories WHERE id != '{id}' UNION SELECT id FROM tombstones WHERE id != '{id}'"
    ));
    if any.is_empty() {
        return json!([]);
    }
    let to = dice.one(&any).clone();
    let w = owner.word();
    owner.notes.entry(to.clone()).or_default().insert(w.clone());
    json!([{"type": "extends", "target_id": to, "note": format!("see {w} there")}])
}

/// `content` as it is without its links to `gone`, and its label's lines.
fn less(content: &str, gone: &BTreeSet<String>) -> Value {
    let mut v: Value = serde_json::from_str(content).expect("one");
    v["links"]
        .as_array_mut()
        .expect("one")
        .retain(|l| !gone.contains(l["target_id"].as_str().expect("one")));
    if v["outside"].is_object() {
        v["outside"]["owner_lines"] = json!([]);
    }
    v
}

/// Some time in the three days before the devices meet.
fn when(dice: &mut Dice) -> String {
    let (day, hour, minute) = (dice.roll(3), dice.roll(24), dice.roll(60));
    let day = ["2001-01-31", "2001-02-01", "2001-02-02"][day];
    format!("{day}T{hour:02}:{minute:02}:00+00:00")
}

fn act(device: &mut Paired, owner: &mut Owner, dice: &mut Dice, next: &mut u64, at: usize) {
    let active = device.texts("SELECT id FROM memories ORDER BY id");
    let removed = device.texts("SELECT id FROM tombstones ORDER BY id");
    let any: Vec<String> = active.iter().chain(&removed).cloned().collect();
    match dice.roll(33) {
        26..=28 => {
            let homed = device.texts("SELECT record_id FROM homes ORDER BY record_id");
            let homed: Vec<&String> = any.iter().filter(|id| homed.contains(id)).collect();
            let to = *dice.one(&[ALL, QUARRY, ORCHARD]);
            let at_that = when(dice);
            if !homed.is_empty() {
                let id = *dice.one(&homed);
                say!("  {at} moves {id} to {to} at {at_that}");
                device.moves(id, to, &at_that);
            }
        }
        29 => {
            let (id, name) = (
                *dice.one(&[QUARRY, ORCHARD]),
                format!("name {}", dice.roll(4)),
            );
            say!("  {at} calls {id} {name}");
            device.renames(id, &name, &when(dice));
        }
        30 => {
            let joined = device.texts("SELECT id FROM projects WHERE merged_into IS NOT NULL");
            let ways = [[QUARRY, ORCHARD], [ORCHARD, QUARRY]];
            let [one, other] = *dice.one(&ways);
            let at_that = when(dice);
            say!("  {at} joins {one} with {other}, or parts {joined:?}, at {at_that}");
            match joined.first() {
                Some(id) => device.joins(id, None, &at_that),
                None => device.joins(one, Some(other), &at_that),
            }
        }
        31..=32 if !active.is_empty() => {
            let (id, at_that) = (dice.one(&active).clone(), when(dice));
            say!("  {at} opens {id} at {at_that}");
            device.event_at("show", &json!({"id": id}), &at_that);
        }
        23..=25 if !active.is_empty() => {
            let id = dice.one(&active).clone();
            let body = device.texts(&format!("SELECT body FROM memories WHERE id = '{id}'"));
            let l = links(device, owner, dice, &id);
            let (scope, hour) = (*dice.one(&["shop", "billing", "ports"]), dice.roll(24));
            say!("  {at} files {id} under {scope}: {l}");
            file(device, &id, &body[0], &l, (scope, hour));
        }
        21..=22 if !active.is_empty() => {
            // Whether it is a rule of its owner's, said by any of four
            // clocks, of which one is years ahead.
            let id = dice.one(&active).clone();
            let answer = Answer {
                probability: PyValue::Float(dice.roll(11) as f64 / 10.0),
                source: PyValue::str("asked"),
                answered_by: PyValue::str(&format!("d{at}/x")),
            };
            let hour = [
                "2001-02-03T01",
                "2001-02-03T02",
                "2001-02-03T03",
                "2031-02-03T01",
            ];
            let when = instant(&format!("{}:00:00+00:00", dice.one(&hour)));
            let (row, _) = device
                .store
                .put_standing(&id, &answer, None, &mut Replay::setup(when))
                .expect("answered");
            say!("  {at} answers {id}: {row:?}");
        }
        0..=1 => {
            *next += 1;
            let id = m(*next);
            let l = links(device, owner, dice, &id);
            let w = owner.word();
            owner.bodies.insert(w.clone());
            owner.seen.entry(id.clone()).or_default().insert(w.clone());
            say!("  {at} writes {id}: {w} {l}");
            let homes = [None, Some(ALL), Some(QUARRY), Some(ORCHARD)];
            if let Some(home) = dice.one(&homes) {
                device.is_of(*next, home);
            }
            write(device, &id, &text_of(&w), &l);
        }
        2..=7 if !active.is_empty() => {
            let id = dice.one(&active).clone();
            let old = device.texts(&format!("SELECT body FROM memories WHERE id = '{id}'"));
            owner.replaced.extend(words(&old[0]));
            let l = links(device, owner, dice, &id);
            let w = owner.word();
            owner.bodies.insert(w.clone());
            owner.seen.entry(id.clone()).or_default().insert(w.clone());
            say!("  {at} edits {id}: {w} {l}");
            write(device, &id, &text_of(&w), &l);
        }
        8..=9 if !active.is_empty() => {
            let id = dice.one(&active).clone();
            let w = owner.word();
            say!("  {at} removes {id}: {w}");
            device
                .store
                .tombstone(&mut provider(), &id, &format!("stale {w}"), None, None)
                .expect("removed");
        }
        10..=11 if !removed.is_empty() => {
            let id = dice.one(&removed).clone();
            say!("  {at} restores {id}");
            device
                .store
                .restore(&mut provider(), &id, None, Relink::default())
                .expect("restored");
        }
        12..=14 if !any.is_empty() => {
            let id = dice.one(&any).clone();
            say!("  {at} forgets {id}");
            let unsaid = dice.roll(2) == 0;
            if !unsaid {
                device.gives(&BTreeMap::new());
            }
            owner.look(device);
            // What stands unsaid is the id's too.
            for row in device.texts(&format!(
                "SELECT body FROM memories WHERE id = '{id}' UNION ALL SELECT body FROM tombstones WHERE id = '{id}'"
            )) {
                owner.seen.entry(id.clone()).or_default().extend(words(&row));
            }
            let (before, already) = (device.all(), device.forgotten());
            let ids = |d: &Paired| -> BTreeSet<String> {
                d.texts("SELECT id FROM memories UNION SELECT id FROM tombstones")
                    .into_iter()
                    .collect()
            };
            let had = ids(device);
            let takes: BTreeSet<String> = device
                .texts(&format!(
                    "SELECT memory_id FROM versions WHERE split_from_json LIKE '%{id}%'"
                ))
                .into_iter()
                .chain([id.clone()])
                .collect();
            let both = device.with_copies(std::slice::from_ref(&id));
            device
                .store
                .forget(&mut provider(), &both, Relink::default(), None)
                .expect("forgotten");
            owner.named.insert(id.clone());
            let new: BTreeSet<String> = &device.forgotten() - &already;
            say!("    gone {new:?}{}", if unsaid { " (unsaid)" } else { "" });
            assert_eq!(new, takes);
            assert_eq!(ids(device), &had - &new);
            if unsaid {
                device.gives(&BTreeMap::new());
                owner.look(device);
            } else {
                let less_all = |all: BTreeMap<String, String>| -> BTreeMap<String, Value> {
                    all.iter()
                        .filter(|(id, _)| !new.contains(*id))
                        .map(|(id, c)| (id.clone(), less(c, &new)))
                        .collect()
                };
                device.gives(&BTreeMap::new());
                assert_eq!(
                    less_all(device.all()),
                    less_all(before),
                    "went with {new:?}"
                );
            }
            owner.check_words(device, "a forget");
        }
        15 if !any.is_empty() => {
            let id = dice.one(&any).clone();
            let t = dice.roll(3);
            let body = device.texts(&format!(
                "SELECT body FROM memories WHERE id = '{id}' \
                 UNION ALL SELECT body FROM tombstones WHERE id = '{id}'"
            ));
            say!("  {at} labels {id}");
            device.event(
                "outside_input",
                &json!({"id": id, "door": "memory_write", "tools": [format!("tool{t}")],
                    "owner_lines": [line_of(&body[0])]}),
            );
        }
        16 if !any.is_empty() => {
            let id = dice.one(&any).clone();
            say!("  {at} confirms {id}");
            device.event("outside_confirmed", &json!({"id": id}));
        }
        17..=18 if !active.is_empty() => {
            // An event that quotes the memory's text, alone or with another.
            let id = dice.one(&active).clone();
            let other = dice.one(&active).clone();
            let body = device.texts(&format!("SELECT body FROM memories WHERE id = '{id}'"));
            if dice.roll(2) == 0 {
                device.event("show", &json!({"id": id, "snippet": body[0]}));
            } else {
                device.event(
                    "recall_held",
                    &json!({"ids": [id, other], "top": [{"id": id, "snippet": body[0]}]}),
                );
            }
        }
        19 if !active.is_empty() => {
            let id = dice.one(&active).clone();
            let body = device.texts(&format!("SELECT body FROM memories WHERE id = '{id}'"));
            let w = words(&body[0]).into_iter().next().expect("one");
            let paths = PyValue::List(vec![PyValue::str(&format!("src/{w}.rs"))]);
            let check = Verify {
                verified_paths: Some(&paths),
                ..Verify::default()
            };
            device
                .store
                .mark_verified(&mut provider(), &id, check)
                .expect("verified");
        }
        20 if !removed.is_empty() => {
            say!("  {at} prunes");
            let (before, already) = (device.all(), device.forgotten());
            let mut clocks = provider();
            clocks.mono = std::iter::repeat_n(0.0, 100).collect();
            device
                .store
                .prune_tombstones(&mut clocks, AT_ONCE, None, Relink::default(), None)
                .expect("pruned");
            assert_eq!(device.all(), before);
            assert_eq!(device.forgotten(), already);
        }
        _ => {}
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("one");
    for e in std::fs::read_dir(from).expect("one") {
        let p = e.expect("one").path();
        let q = to.join(p.file_name().expect("one"));
        if p.is_dir() {
            copy_dir(&p, &q);
        } else {
            std::fs::copy(&p, &q).expect("one");
        }
    }
}

/// Put `p` back to `backup`.
fn back_to(p: &mut Paired, backup: &Path, name: &str) {
    let mut dummy = unpaired(name);
    std::mem::swap(&mut p.store, &mut dummy.store);
    drop(dummy);
    std::fs::remove_dir_all(&p.c).expect("one");
    copy_dir(backup, &p.c);
    p.store = open_for_writing(
        &p.file,
        &p.c.join("keys"),
        &common::opened::engine_provider(),
    )
    .expect("open");
}

/// The answer about the text each memory stands at: the text, and when and
/// how sure it was given.
fn answers(d: &Paired) -> BTreeMap<String, (String, DateTime, String)> {
    let rows = d.texts(
        "SELECT s.record_id || '|' || s.body_sha256 || '|' || s.answered || '|' || s.probability \
         || '|' || r.body FROM standing s JOIN (SELECT id, body FROM memories UNION ALL \
         SELECT id, body FROM tombstones) r ON r.id = s.record_id",
    );
    let mut out = BTreeMap::new();
    for row in rows {
        let parts: Vec<&str> = row.splitn(5, '|').collect();
        if body_sha256(&cps(parts[4])).expect("a hash") == parts[1] {
            let what = (parts[1].to_owned(), instant(parts[2]), parts[3].to_owned());
            out.insert(parts[0].to_owned(), what);
        }
    }
    out
}

/// No answer about a text that still stands gave way to an earlier one.
fn check_answers(d: &Paired, before: &[BTreeMap<String, (String, DateTime, String)>], what: &str) {
    let now = answers(d);
    let bodies = d.texts(
        "SELECT id || '|' || body FROM memories UNION ALL SELECT id || '|' || body FROM tombstones",
    );
    let bodies: BTreeMap<&str, String> = bodies
        .iter()
        .filter_map(|row| row.split_once('|'))
        .map(|(id, body)| (id, body_sha256(&cps(body)).expect("a hash")))
        .collect();
    let mut was = before.iter().flatten();
    let stays = was.all(|(id, (about, at, sure))| {
        bodies.get(id.as_str()) != Some(about)
            || now.get(id).is_some_and(|(_, now_at, now_sure)| {
                let is = (
                    now_at.instant_us(),
                    now_sure.parse::<f64>().expect("a number"),
                );
                is >= (at.instant_us(), sure.parse::<f64>().expect("a number"))
            })
    });
    assert!(stays, "{what}: {before:?} gave way to {now:?}");
}

fn only_forgets(sent: &Sent) -> Sent {
    Sent {
        forgets: sent.forgets.clone(),
        ..Sent::default()
    }
}

fn show(d: &mut Paired) {
    if loud() {
        for (id, c) in d.all() {
            let v: Value = serde_json::from_str(&c).expect("one");
            println!(
                "    {id} {}{}{}{}",
                body_word(&c),
                if v["removed"].is_null() {
                    ""
                } else {
                    " (removed)"
                },
                if v["outside"].is_null() {
                    ""
                } else {
                    " (outside)"
                },
                if v["links"] == json!([]) {
                    "".to_owned()
                } else {
                    format!(" -> {}", v["links"][0]["target_id"])
                }
            );
        }
    }
}

/// The day on which each memory was used last.
fn used(d: &Paired) -> Days {
    days(d.store.connection(), "2001-02-03").expect("days")
}

fn log_len(d: &Paired) -> Vec<String> {
    d.texts("SELECT CAST(COUNT(*) AS TEXT) FROM log")
}

/// `a` and `b` hold the same afterwards. `how` says by which way: with
/// nothing between them, over a line that breaks first, or over a whole one.
fn meet(d: &mut [Paired], owner: &mut Owner, (a, b): (usize, usize), how: usize, what: &str) {
    // As the exchange itself does it, half the time: nothing tracked before.
    if how % 4 < 2 || how < 10 {
        for at in [a, b] {
            d[at].gives(&BTreeMap::new());
            owner.look(&mut d[at]);
        }
    }
    say!("{what}: {a} and {b} meet, {how}");
    let before = [a, b].map(|at| bodies(&d[at]));
    let answered = [a, b].map(|at| answers(&d[at]));
    match how {
        0..=9 => exchange(d, a, b),
        10..=19 => {
            // Broken several times, either calling, with small messages.
            for i in 0..3 {
                let (left, right) = two(d, a, b);
                let (x, y) = if (how + i).is_multiple_of(2) {
                    (left, right)
                } else {
                    (right, left)
                };
                let _ = in_batches(x, y, (how - 9) * 700 + i * 1900, 300 << (how % 4));
                for at in [a, b] {
                    owner.look(&mut d[at]);
                }
            }
            sync(d, b, a);
        }
        _ => {
            let (caller, other) = if how.is_multiple_of(2) {
                (a, b)
            } else {
                (b, a)
            };
            let (left, right) = two(d, a, b);
            let (x, y) = if caller == a {
                (left, right)
            } else {
                (right, left)
            };
            let size = [1, 400, 3000, 1 << 20][how % 4];
            let ends = in_batches(x, y, usize::MAX, size).map(|(e, _)| e.expect("well"));
            assert!(ends[0].cleared && ends[1].cleared, "{what}: {ends:?}");
            // A text that lost its salt with a forget of another memory cannot
            // be sent until it gets one before the next exchange.
            if !(ends[0].same && ends[1].same) {
                let ends = sync(d, caller, other);
                assert!(ends[0].same && ends[1].same, "{what}: {ends:?}");
            }
        }
    }
    for at in [a, b] {
        owner.look(&mut d[at]);
    }
    show(&mut d[a]);
    assert_eq!(d[a].forgotten(), d[b].forgotten(), "{what}: forgets");
    let (x, y) = (d[a].all(), d[b].all());
    assert_eq!(x, y, "{what}: memories");
    assert_eq!(d[a].heads(), d[b].heads(), "{what}: versions and answers");
    assert_eq!(answers(&d[a]), answers(&d[b]), "{what}: answers");
    if how >= 10 {
        let show = |at: usize| format!("{at}:\n{}\n", d[at].of_projects());
        let of = format!("{}{}", show(a), show(b));
        assert_eq!(d[a].places(), d[b].places(), "{what}: projects: {of}");
        assert_eq!(used(&d[a]), used(&d[b]), "{what}: days");
    }
    check_answers(&d[a], &answered, what);
    for (at, before) in [a, b].into_iter().zip(&before) {
        owner.check_words(&mut d[at], what);
        owner.check_kept(&d[at], before, what);
    }
}

fn history(seed: u64) {
    let mut dice = Dice(seed);
    let mut d = owner(&format!("history-{seed}"), DEVICES);
    d.iter_mut().for_each(Paired::has_projects);
    let mut owner = Owner::default();
    let mut next = 0;
    for _ in 0..2 {
        next += 1;
        let w = owner.word();
        owner.bodies.insert(w.clone());
        write(&mut d[0], &m(next), &text_of(&w), &json!([]));
    }
    if dice.roll(2) == 0 {
        // The others had them before the pairing: as they are, edited,
        // removed or forgotten there.
        owner.loose = ["zq0001zq".to_owned(), "zq0002zq".to_owned()].into();
        for at in 1..DEVICES {
            for n in 1..=2 {
                let id = m(n);
                let body =
                    d[0].texts(&format!("SELECT body FROM memories WHERE id = '{id}'"))[0].clone();
                match dice.roll(6) {
                    0 => {}
                    1 => {
                        let w = owner.word();
                        owner.bodies.insert(w.clone());
                        owner.seen.entry(id.clone()).or_default().insert(w.clone());
                        write(&mut d[at], &id, &text_of(&w), &json!([]));
                        say!("  {at} had {id} as {w}");
                    }
                    2 => {
                        write(&mut d[at], &id, &body, &json!([]));
                        let w = owner.word();
                        d[at]
                            .store
                            .tombstone(&mut provider(), &id, &format!("stale {w}"), None, None)
                            .expect("one");
                        say!("  {at} had {id} removed");
                    }
                    3 if dice.roll(3) == 0 => {
                        write(&mut d[at], &id, &body, &json!([]));
                        d[at]
                            .store
                            .forget(
                                &mut provider(),
                                std::slice::from_ref(&id),
                                Relink::default(),
                                None,
                            )
                            .expect("one");
                        owner.named.insert(id.clone());
                        say!("  {at} had {id} forgotten");
                    }
                    _ => write(&mut d[at], &id, &body, &json!([])),
                }
            }
        }
    }
    for b in 1..DEVICES {
        meet(&mut d, &mut owner, (0, b), 20, &format!("{seed} start"));
    }
    let backs = unpaired(&format!("backups-{seed}"));
    let mut backups: Vec<(usize, PathBuf)> = Vec::new();
    // Packets on their way: to whom, and what.
    let mut late: Vec<(usize, Sent)> = Vec::new();
    for step in 0..STEPS {
        let what = format!("{seed} step {step}");
        match dice.roll(24) {
            0..=5 => {
                let a = dice.roll(DEVICES - 1);
                let b = a + 1 + dice.roll(DEVICES - 1 - a);
                let how = dice.roll(40);
                meet(&mut d, &mut owner, (a, b), how, &what);
            }
            6..=7 => {
                // An exchange with things happening in the middle of it.
                let a = dice.roll(DEVICES - 1);
                let b = a + 1 + dice.roll(DEVICES - 1 - a);
                say!("{what}: {a} and {b} meet, busy");
                let before = [a, b].map(|at| bodies(&d[at]));
                macro_rules! busy {
                    () => {
                        for at in [a, b] {
                            if dice.roll(2) == 0 {
                                act(&mut d[at], &mut owner, &mut dice, &mut next, at);
                            }
                        }
                    };
                }
                let (from_a, from_b) = {
                    let (x, y) = two(&mut d, a, b);
                    (x.gives(&y.heads()), y.gives(&x.heads()))
                };
                for at in [a, b] {
                    owner.look(&mut d[at]);
                }
                busy!();
                d[a].takes(&only_forgets(&from_b));
                busy!();
                d[b].takes(&only_forgets(&from_a));
                let (from_a, from_b) = {
                    let (x, y) = two(&mut d, a, b);
                    (x.gives(&y.heads()), y.gives(&x.heads()))
                };
                for at in [a, b] {
                    owner.look(&mut d[at]);
                }
                busy!();
                d[a].takes(&from_b);
                busy!();
                d[b].takes(&from_a);
                for (at, before) in [a, b].into_iter().zip(&before) {
                    d[at].gives(&BTreeMap::new());
                    owner.look(&mut d[at]);
                    owner.check_words(&mut d[at], &what);
                    owner.check_kept(&d[at], before, &what);
                }
            }
            8..=10 => {
                let to = dice.roll(DEVICES);
                let from = (to + 1 + dice.roll(DEVICES - 1)) % DEVICES;
                let has = d[to].heads();
                let mut sent = d[from].gives(&has);
                owner.look(&mut d[from]);
                match dice.roll(3) {
                    0 => sent.memories.retain(|_| dice.roll(2) == 0),
                    1 => sent.memories.clear(),
                    _ => {}
                }
                if dice.roll(3) == 0 {
                    say!("{what}: {from} sends to {to}, later");
                    late.push((to, sent));
                } else {
                    say!("{what}: {from} sends to {to}: {}", sent.memories.len());
                    let before = bodies(&d[to]);
                    d[to].takes(&sent);
                    d[to].gives(&BTreeMap::new());
                    owner.look(&mut d[to]);
                    show(&mut d[to]);
                    owner.check_words(&mut d[to], &what);
                    owner.check_kept(&d[to], &before, &what);
                }
            }
            11 if !late.is_empty() => {
                let (to, sent) = late.remove(0);
                say!("{what}: a late one reaches {to}");
                let before = bodies(&d[to]);
                d[to].takes(&sent);
                d[to].gives(&BTreeMap::new());
                owner.look(&mut d[to]);
                show(&mut d[to]);
                owner.check_words(&mut d[to], &what);
                owner.check_kept(&d[to], &before, &what);
            }
            12 => {
                let at = dice.roll(DEVICES);
                say!("{what}: {at} backs up");
                d[at].gives(&BTreeMap::new());
                owner.look(&mut d[at]);
                d[at].store.clear_residue();
                let to = backs.c.join(format!("b{step}"));
                copy_dir(&d[at].c, &to);
                backups.push((at, to));
            }
            13 if !backups.is_empty() => {
                let (at, from) = backups[dice.roll(backups.len())].clone();
                let others: BTreeSet<String> = (0..DEVICES)
                    .filter(|i| *i != at)
                    .flat_map(|i| d[i].forgotten())
                    .collect();
                if !d[at].forgotten().is_subset(&others) {
                    continue;
                }
                say!("{what}: {at} is put back to a backup");
                let had: BTreeSet<String> = d[at]
                    .texts("SELECT body FROM memories UNION ALL SELECT body FROM tombstones")
                    .iter()
                    .flat_map(|t| words(t))
                    .collect();
                let had_ids: BTreeSet<String> = d[at]
                    .texts("SELECT id FROM memories UNION ALL SELECT id FROM tombstones")
                    .into_iter()
                    .collect();
                back_to(&mut d[at], &from, &format!("back-{seed}-{step}"));
                late.retain(|(to, _)| *to != at);
                let mut still = BTreeSet::new();
                let mut still_ids = BTreeSet::new();
                for one in &d {
                    still.extend(
                        one.texts(
                            "SELECT body FROM memories UNION ALL SELECT body FROM tombstones",
                        )
                        .iter()
                        .flat_map(|t| words(t)),
                    );
                    still_ids.extend(
                        one.texts("SELECT id FROM memories UNION ALL SELECT id FROM tombstones"),
                    );
                }
                owner.excused.extend(&had - &still);
                owner.excused_ids.extend(&had_ids - &still_ids);
                d[at].gives(&BTreeMap::new());
            }
            14 if dice.roll(3) == 0 => {
                let admin = dice.roll(DEVICES);
                say!("{what}: {admin} starts a new list");
                let mut list =
                    bettermemory_core::sync::devices::Devices::started(&d[admin].key, "x")
                        .expect("one");
                for i in 0..DEVICES {
                    if i != admin {
                        list = list
                            .with(&d[admin].key, &format!("e{i}"), d[i].key.public())
                            .expect("one");
                    }
                }
                for one in &mut d {
                    one.store
                        .keep_devices(&mut provider(), &list, None)
                        .expect("one");
                }
                late.clear();
                backups.clear();
            }
            _ => {
                let at = dice.roll(DEVICES);
                say!("{what}");
                act(&mut d[at], &mut owner, &mut dice, &mut next, at);
            }
        }
    }
    for (to, sent) in late {
        let before = bodies(&d[to]);
        d[to].takes(&sent);
        d[to].gives(&BTreeMap::new());
        owner.look(&mut d[to]);
        owner.check_kept(&d[to], &before, &format!("{seed}: a late one"));
    }
    for round in 0..3 {
        for b in 1..DEVICES {
            let how = dice.roll(40);
            meet(
                &mut d,
                &mut owner,
                (0, b),
                how,
                &format!("{seed} round {round}"),
            );
        }
    }
    for b in [1, 2, 3, 1, 2, 3] {
        meet(&mut d, &mut owner, (0, b), 20, &format!("{seed} end"));
    }
    let before: Vec<_> = d.iter().map(log_len).collect();
    for b in 1..DEVICES {
        common::owner::exchange(&mut d, 0, b);
        sync(&mut d, b, 0);
    }
    assert_eq!(
        before,
        d.iter().map(log_len).collect::<Vec<_>>(),
        "{seed}: idle"
    );
    let all = d[0].all();
    let forgotten = d[0].forgotten();
    let gone = owner.words_of(&forgotten);
    let held: BTreeSet<String> = all.values().flat_map(|c| words(c)).collect();
    for (i, device) in d.iter_mut().enumerate() {
        assert_eq!(device.all(), all, "{seed}");
        let left = &left_in(&device.c, &gone) - &held;
        assert!(left.is_empty(), "{seed}: {i} has {left:?}");
        device.sound();
    }
    for id in owner.seen.keys() {
        let is_gone = !all.contains_key(id);
        if is_gone && !forgotten.contains(id) {
            assert!(owner.excused_ids.contains(id), "{seed}: {id} is lost");
        }
    }
    for id in &forgotten {
        assert!(owner.meant(id), "{seed}: nobody forgot {id}");
    }
    for word in &owner.bodies {
        assert!(
            held.contains(word)
                || owner.loose.contains(word)
                || owner.replaced.contains(word)
                || gone.contains(word)
                || owner.excused.contains(word),
            "{seed}: {word} is lost"
        );
    }
}

#[test]
fn devices_that_meet_hold_the_same_and_nothing_forgotten() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    if let Some(seed) = number("BM_STORE_HISTORY") {
        return history(seed);
    }
    let from = number("BM_STORE_FROM").unwrap_or(0);
    for seed in from..from + number("BM_STORE_HISTORIES").unwrap_or(2) {
        history(seed);
    }
}
