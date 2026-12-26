//! Random histories in which an owner removes, restores, labels and files the
//! same few memories on several devices, each a real store, edits them apart,
//! and forgets what they link to. The devices exchange two at a time, some over
//! a line that breaks first.
//!
//! The test keeps an account of its own, by the words of each text and not
//! by its versions: how often each device has heard that it was removed or
//! restored. At the end every text stands as the most of these say. What was
//! done last to it is never undone by a sync, wherever it was meanwhile: it
//! can have lost to another text, be kept as a copy, or have been settled by
//! two other devices. And a text that was labelled as outside input is.
//!
//! Two kinds of text are left out. One that two memories came to have at once,
//! by devices that settled the same edits apart: then a removal is of the one.
//! And one that a device removed or restored and then replaced, before any
//! other had heard of the first: a copy of it elsewhere keeps what that was.
//! The same goes for one that a device replaced while another, which did not
//! know, removed or restored it. A label is left out for these last reasons
//! alone.
//!
//! The memories are moved from project to project meanwhile, these are renamed
//! and joined, and the memories are opened. None of that is a change of a text,
//! and after each exchange the two devices say the same of it.
//!
//! `BM_STATE_HISTORIES` sets how many histories, `BM_STATE_FROM` the first
//! one, and `BM_STATE_HISTORY` the one to run alone, with its steps printed.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::store::used::days;
use bettermemory_core::store::writers::{Put, Relink};
use common::moves::{ALL, ORCHARD, QUARRY};
use common::owner::{exchange, in_batches, owner, sync, two};
use common::paired::{m, provider, Paired};
use serde_json::{json, Value};

const DEVICES: usize = 4;
const STEPS: usize = 40;
/// The memories, and as many more that only are linked to.
const MEMORIES: usize = 2;

macro_rules! say {
    ($($part:tt)*) => {
        if std::env::var_os("BM_STATE_HISTORY").is_some() {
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

/// A memory as a device has it.
#[derive(Debug)]
struct Stands {
    id: String,
    text: String,
    removed: bool,
    outside: bool,
}

/// How often the text of the memory `id` was removed or restored, as its
/// newest version says, where that is of a text and not of two that met.
fn number(device: &Paired, id: &str) -> Option<u32> {
    let head = &device.heads()[id];
    let said = device.texts(&format!(
        "SELECT substr(commitment, 129) FROM versions WHERE id = '{head}' \
         AND commitment IS NOT NULL"
    ));
    said.first()
        .map(|said| u32::from_str_radix(said, 16).expect("a number"))
}

fn all(device: &mut Paired) -> Vec<Stands> {
    let of = |(id, content): (String, String)| {
        let v: Value = serde_json::from_str(&content).expect("one");
        Stands {
            id,
            text: v["body"].as_str().expect("a text").to_owned(),
            removed: !v["removed"].is_null(),
            outside: !v["outside"].is_null(),
        }
    };
    let mut all: Vec<Stands> = device.all().into_iter().map(of).collect();
    all.retain(|one| one.text.starts_with("the"));
    all
}

/// What the test knows.
#[derive(Default)]
struct Account {
    texts: usize,
    /// For each device, how often each text was removed or restored.
    heard: Vec<BTreeMap<String, u32>>,
    outside: BTreeSet<String>,
    /// Those that each device labelled since it last met another.
    labelled: Vec<BTreeSet<String>>,
    /// What each device had heard when it last met another.
    met: Vec<BTreeMap<String, u32>>,
    /// The texts that each device has heard were replaced.
    replaced: Vec<BTreeSet<String>>,
    /// Texts to leave out, and those of them that two memories had.
    left_out: BTreeSet<String>,
    twice: BTreeSet<String>,
}

impl Account {
    fn text(&mut self) -> String {
        self.texts += 1;
        format!("the kettle is on shelf {}", self.texts)
    }

    fn look(&mut self, device: &mut Paired) {
        let mut seen = BTreeSet::new();
        for one in all(device) {
            if !seen.insert(one.text.clone()) {
                self.left_out.insert(one.text.clone());
                self.twice.insert(one.text);
            }
        }
    }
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
    let memory = common::bulk::memory(&record);
    device
        .store
        .put_memory(&mut provider(), &memory, Put::default())
        .expect("put");
}

fn link(dice: &mut Dice) -> Value {
    let to = m((MEMORIES + 1 + dice.roll(MEMORIES)) as u64);
    json!([{"type": "extends", "target_id": to, "note": "see there"}])
}

/// Some time in the two days before the devices meet.
fn hour(dice: &mut Dice) -> String {
    let day = *dice.one(&["2001-02-01", "2001-02-02"]);
    format!("{day}T{:02}:{:02}:00+00:00", dice.roll(24), dice.roll(60))
}

fn act(d: &mut [Paired], at: usize, account: &mut Account, dice: &mut Dice) {
    let stands = all(&mut d[at]);
    if stands.is_empty() {
        return;
    }
    let one = dice.one(&stands);
    // Another replaced it, and this one does not know.
    let is_replaced = account.replaced.iter().any(|gone| gone.contains(&one.text));
    let is_unknown = is_replaced && !account.replaced[at].contains(&one.text);
    let device = &mut d[at];
    let before = account.heard[at].get(&one.text).copied().unwrap_or(0);
    match dice.roll(20) {
        15..=16 => {
            let (to, at_that) = (*dice.one(&[ALL, QUARRY, ORCHARD]), hour(dice));
            say!("  {at} moves {} to {to} at {at_that}", one.id);
            device.moves(&one.id, to, &at_that);
        }
        17 => {
            let (name, at_that) = (format!("name {}", dice.roll(3)), hour(dice));
            say!("  {at} calls the quarry {name} at {at_that}");
            device.renames(QUARRY, &name, &at_that);
        }
        18 => {
            let is_one = "SELECT id FROM projects WHERE merged_into IS NOT NULL";
            let into = device.texts(is_one).is_empty().then_some(ORCHARD);
            let at_that = hour(dice);
            say!("  {at} has the quarry in {into:?} at {at_that}");
            device.joins(QUARRY, into, &at_that);
        }
        19 if !one.removed => {
            device.event_at("show", &json!({"id": one.id}), &hour(dice));
        }
        19 => {}
        12..=14 if !one.removed => {
            // No edit of its words: nothing that is heard of them changes.
            let (scope, hour) = (*dice.one(&["shop", "billing", "ports"]), dice.roll(24));
            say!("  {at} files {} under {scope}", one.id);
            file(device, &one.id, &one.text, &link(dice), (scope, hour));
        }
        12..=14 => {}
        0..=2 if !one.removed => {
            let text = account.text();
            say!("  {at} edits {}: {text}", one.id);
            if account.heard[at].get(&one.text) != account.met[at].get(&one.text) {
                account.left_out.insert(one.text.clone());
            }
            if account.labelled[at].contains(&one.text) {
                account.outside.remove(&one.text);
            }
            // One that has not heard of it all can have its copy by then, and
            // this edit replaces what they would have told it.
            let own = account.heard[at].get(&one.text);
            if account
                .heard
                .iter()
                .any(|heard| heard.get(&one.text) != own)
            {
                account.left_out.insert(one.text.clone());
            }
            account.replaced[at].insert(one.text.clone());
            write(device, &one.id, &text, &link(dice));
        }
        3 => {
            // One memory that is linked to; the links to it go.
            let gone = m((MEMORIES + 1 + dice.roll(MEMORIES)) as u64);
            let held = format!("SELECT id FROM memories WHERE id = '{gone}'");
            if !device.texts(&held).is_empty() {
                say!("  {at} forgets {gone}");
                device
                    .store
                    .forget(&mut provider(), &[gone], Relink::default(), None)
                    .expect("forgotten");
            }
        }
        4 => {
            say!("  {at} labels {}", one.id);
            let door = json!({"id": one.id, "door": "memory_write", "tools": ["web"],
                "owner_lines": []});
            device.event("outside_input", &door);
            if !is_unknown && account.outside.insert(one.text.clone()) {
                account.labelled[at].insert(one.text.clone());
            }
        }
        _ => {
            if is_unknown {
                account.left_out.insert(one.text.clone());
            }
            let heard = account.heard[at].entry(one.text.clone()).or_default();
            let is_known = !account.left_out.contains(&one.text);
            assert!(
                !is_known || (*heard % 2 == 1) == one.removed,
                "{at} has {one:?} at {heard}"
            );
            *heard += 1;
            say!("  {at} removes or restores {}, now {heard}", one.id);
            if one.removed {
                device
                    .store
                    .restore(&mut provider(), &one.id, None, Relink::default())
                    .expect("restored");
            } else {
                device
                    .store
                    .tombstone(&mut provider(), &one.id, "stale", None, None)
                    .expect("removed");
            }
        }
    }
    // Each of these gets a version of its own.
    device.gives(&BTreeMap::new());
    // One that is left out can have stood otherwise than what was heard says.
    if account.left_out.contains(&one.text) && device.heads().contains_key(&one.id) {
        let is_same = all(device)
            .iter()
            .any(|now| now.id == one.id && now.text == one.text);
        if let Some(number) = number(device, &one.id).filter(|_| is_same) {
            account.heard[at].insert(one.text.clone(), number.max(before));
        }
    }
    account.look(device);
}

/// The two hold the same afterwards, however it went before.
fn meet(d: &mut [Paired], (a, b): (usize, usize), how: usize, account: &mut Account) {
    say!("{a} and {b} meet, {how}");
    match how {
        0..=3 => exchange(d, a, b),
        4..=5 => {
            let (left, right) = two(d, a, b);
            let _ = in_batches(left, right, 1500 + how * 900, 700);
        }
        _ => {}
    }
    let mut heard = account.heard[a].clone();
    for (text, n) in &account.heard[b] {
        let own = heard.entry(text.clone()).or_default();
        *own = (*own).max(*n);
    }
    // Those of the texts that are left out which stand as they are to.
    let mut stood = Vec::new();
    for at in [a, b] {
        let device = &mut d[at];
        let all = all(device);
        stood.extend(all.into_iter().filter(|one| {
            let heard = heard.get(&one.text).copied().unwrap_or(0);
            // What was done to the text in the memory that a copy was split
            // off is not known of the copy.
            let is_it = number(device, &one.id).is_none_or(|own| own == heard);
            is_it && one.removed == (heard % 2 == 1) && !account.twice.contains(&one.text)
        }));
    }
    let (caller, other) = if how.is_multiple_of(2) {
        (a, b)
    } else {
        (b, a)
    };
    // A memory whose last text lost its salt with a forget of another one has no
    // version that can be sent, until it gets one before the next exchange.
    if !sync(d, caller, other)[0].same {
        say!("  and again");
        assert!(sync(d, caller, other)[0].same);
    }
    let replaced = &account.replaced[a] | &account.replaced[b];
    for at in [a, b] {
        account.replaced[at].clone_from(&replaced);
        account.heard[at].clone_from(&heard);
        account.met[at].clone_from(&heard);
        account.labelled[at].clear();
        account.look(&mut d[at]);
        check(&mut d[at], at, account);
        for one in all(&mut d[at]) {
            let is_it = |was: &&Stands| was.id == one.id && was.text == one.text;
            if let Some(was) = stood.iter().find(is_it) {
                if !account.twice.contains(&one.text) {
                    assert_eq!(one.removed, was.removed, "{at} has {one:?}, which stood");
                }
            }
        }
    }
    assert_eq!(d[a].all(), d[b].all());
    let show = |at: usize| format!("{at}:\n{}\n", d[at].of_projects());
    assert_eq!(d[a].places(), d[b].places(), "{}{}", show(a), show(b));
    let used = |at: usize| days(d[at].store.connection(), "2001-02-03").expect("days");
    assert_eq!(used(a), used(b));
}

/// Every text on the device stands as what it heard says.
fn check(device: &mut Paired, at: usize, account: &Account) -> usize {
    let mut checked = 0;
    for one in all(device) {
        say!("    {at} has {one:?}");
        if account.left_out.contains(&one.text) {
            continue;
        }
        let heard = account.heard[at].get(&one.text).copied().unwrap_or(0);
        assert_eq!(one.removed, heard % 2 == 1, "{at} has {one:?} at {heard}");
        checked += usize::from(heard > 0);
    }
    checked
}

fn history(seed: u64) -> (usize, usize) {
    let mut dice = Dice(seed);
    let mut d = owner(&format!("states-{seed}"), DEVICES);
    let mut account = Account {
        heard: vec![BTreeMap::new(); DEVICES],
        met: vec![BTreeMap::new(); DEVICES],
        labelled: vec![BTreeSet::new(); DEVICES],
        replaced: vec![BTreeSet::new(); DEVICES],
        ..Account::default()
    };
    d.iter_mut().for_each(Paired::has_projects);
    for n in 1..=2 * MEMORIES {
        d[0].is_of(n as u64, [ALL, QUARRY, ORCHARD][n % 3]);
    }
    for n in MEMORIES + 1..=2 * MEMORIES {
        d[0].write(n as u64, "a ladder");
    }
    for n in 1..=MEMORIES {
        let text = account.text();
        write(&mut d[0], &m(n as u64), &text, &link(&mut dice));
    }
    for b in 1..DEVICES {
        meet(&mut d, (0, b), 9, &mut account);
    }
    for _ in 0..STEPS {
        if dice.roll(3) == 0 {
            let a = dice.roll(DEVICES - 1);
            let b = a + 1 + dice.roll(DEVICES - 1 - a);
            meet(&mut d, (a, b), dice.roll(10), &mut account);
        } else {
            let at = dice.roll(DEVICES);
            act(&mut d, at, &mut account, &mut dice);
        }
    }
    for _ in 0..2 {
        for b in 1..DEVICES {
            meet(&mut d, (0, b), 9, &mut account);
        }
    }
    for (at, device) in d.iter_mut().enumerate() {
        check(device, at, &account);
        device.sound();
        for one in all(device) {
            // Of two memories that have the text only one was labelled.
            let labelled =
                account.outside.contains(&one.text) && !account.twice.contains(&one.text);
            assert!(one.outside || !labelled, "{seed}: {one:?} lost its label");
        }
    }
    let checked = check(&mut d[0], 0, &account);
    (checked, account.left_out.len())
}

#[test]
fn what_was_done_last_to_a_text_stands_on_every_device() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    if let Some(seed) = number("BM_STATE_HISTORY") {
        history(seed);
        return;
    }
    let from = number("BM_STATE_FROM").unwrap_or(0);
    let many = number("BM_STATE_HISTORIES").unwrap_or(3);
    let (mut checked, mut left_out) = (0, 0);
    for seed in from..from + many {
        let done = std::panic::catch_unwind(|| history(seed));
        let (one, two) = done.unwrap_or_else(|_| panic!("history {seed}"));
        checked += one;
        left_out += two;
    }
    assert!(
        checked as u64 >= many / 2,
        "{checked} checked, {left_out} left out"
    );
    println!("{checked} checked, {left_out} left out");
}
