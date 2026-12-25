//! What other devices may take from this store before its owner is asked.
//!
//! A forget leaves nothing to go back to, and it is obeyed everywhere, so
//! one mistake on one device would empty all of them. In a day the other
//! devices touch [`MOST_FORGOTTEN`] memories of this store at most by what
//! they erase. Past that nothing more goes until the owner allows it.
//!
//! What counts is which memories a forget reaches ([`Losses`]), not how much
//! of each is there to lose: a memory that goes, and one that stays and
//! loses its earlier texts, with the checks, events, conflicts and salts
//! that quote them. One that stands at a forgotten text loses it with its
//! next edit, whoever makes that, so it counts when it comes to stand there.
//! The code that erases names them as it does so. A change
//! that reaches too many is undone ([`Brake::charge`]), and refused before
//! that where it can be seen to ([`Brake::may`]).
//!
//! Before it sends any, the other device names all it forgot, and what those
//! forgets reach is looked up ([`Brake::hold`]). Where it is too much, every
//! one that reaches a memory is held back, so a mistake there costs nothing
//! here. The memories concerned wait for the owner, also when a day has
//! passed, or fewer are left.
//!
//! A forget that a prune made is held back alone where it would take a memory
//! that stands here, however few they are: the removal it goes by is not known
//! here, or was undone. Nobody on the other device named the memory.
//!
//! The memories that wait, and those touched lately, stand in `meta`
//! ([`BRAKE_KEY`]), written in the transaction that touches them. They are
//! this store's own and in no log. Without them, as in a store folded again
//! from its log, it starts over.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension};

use super::fold::unknown_record_fields;
use super::forget::is_held;
use super::paired::{self, id_list};
use super::writers::RecordWriteError;
use crate::datetime::DateTime;
use crate::json;
use crate::pyvalue::PyValue;
use crate::unicode;

/// How many memories of a store the other devices touch in a day by what they
/// erase, before its owner is asked. A person forgets a few. More is a clean-up
/// they can say yes to, or a mistake.
pub const MOST_FORGOTTEN: i64 = 20;

/// The key of the brake's row in `meta`.
pub const BRAKE_KEY: &str = "sync_brake";

/// How many times one message of memories may have the store look for what
/// goes with one of them. Each is a look at every version it keeps, and most
/// are a pass over the log, while nobody else can write to the store.
const MOST_PASSES: usize = 100;

/// How many versions one message of memories may have the store read that it
/// does not bring itself, past those of the first memory that needs any.
const MOST_READ: usize = 20_000;

/// A day in microseconds.
const DAY: i128 = 86_400_000_000;

/// How many forgets that take nothing here are kept in mind with those that
/// wait, as many as one message names. More are held back each time, and only
/// not known again once what they name has arrived.
const MOST_OTHERS: usize = 50_000;

/// What a memory loses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Loss {
    /// What it said before the text it stands at, which stays.
    Earlier,
    /// That text too, once it moves on from it. The memory stays.
    Current,
    /// All of it: the memory goes.
    Whole,
}

impl Loss {
    pub fn name(self) -> &'static str {
        match self {
            Loss::Earlier => "earlier",
            Loss::Current => "current",
            Loss::Whole => "whole",
        }
    }

    pub fn named(name: &str) -> Option<Loss> {
        [Loss::Earlier, Loss::Current, Loss::Whole]
            .into_iter()
            .find(|loss| loss.name() == name)
    }
}

/// The memories of a store that something takes from, and what of each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Losses(BTreeMap<String, Loss>);

impl Losses {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub(super) fn has(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    pub(super) fn add(&mut self, id: &str, loss: Loss) {
        let held = self.0.entry(id.to_owned()).or_insert(loss);
        *held = loss.max(*held);
    }

    /// `id` loses the text it stood at, where it loses anything.
    pub(super) fn raise(&mut self, id: &str) {
        if self.0.contains_key(id) {
            self.add(id, Loss::Current);
        }
    }

    pub(super) fn remove(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub(super) fn extend(&mut self, more: &Losses) {
        for (id, loss) in &more.0 {
            self.add(id, *loss);
        }
    }

    /// What of it `allowed` does not cover.
    pub(super) fn beyond(&self, allowed: &Losses) -> Losses {
        let covered = |id: &String| allowed.0.get(id).copied();
        let beyond = self
            .0
            .iter()
            .filter(|(id, loss)| covered(id) < Some(**loss));
        Losses(beyond.map(|(id, loss)| (id.clone(), *loss)).collect())
    }

    /// With how each memory stands now, for its owner to be shown.
    pub(super) fn shown(&self, conn: &Connection) -> rusqlite::Result<Shown> {
        let mut out = Shown::default();
        for (id, loss) in &self.0 {
            out.0.insert(id.clone(), (*loss, stands(conn, id)?));
        }
        Ok(out)
    }
}

/// What the row the memory `id` stands on is called in the log: another once
/// it was edited, removed, restored or checked. Nothing where it is not held.
pub(super) fn stands(conn: &Connection, id: &str) -> rusqlite::Result<String> {
    let mac: Option<Option<String>> = conn
        .prepare_cached(
            "SELECT log_mac FROM memories WHERE id = ?1 UNION ALL \
             SELECT log_mac FROM tombstones WHERE id = ?1",
        )?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(mac.flatten().unwrap_or_default())
}

/// Does the memory `id` stand here, and is not removed?
fn is_active(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM memories WHERE id = ?")?
        .exists([id])
}

/// Losses as an owner is shown them, each with how the memory stood then. A
/// yes to them covers a memory as long as it stands so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown(BTreeMap<String, (Loss, String)>);

impl Shown {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each memory, what it loses, and how it stood.
    pub fn iter(&self) -> impl Iterator<Item = (&String, Loss, &String)> {
        self.0.iter().map(|(id, (loss, at))| (id, *loss, at))
    }

    pub fn insert(&mut self, id: String, loss: Loss, at: String) {
        self.0.insert(id, (loss, at));
    }

    /// Of a memory that is in both the larger loss, and how it stood later:
    /// what would take all of it may wait still.
    pub fn extend(&mut self, more: Shown) {
        for (id, (mut loss, at)) in more.0 {
            if let Some((shown, _)) = self.0.get(&id) {
                loss = loss.max(*shown);
            }
            self.0.insert(id, (loss, at));
        }
    }

    pub fn memories(&self) -> BTreeSet<String> {
        self.0.keys().cloned().collect()
    }

    /// Those of them that go.
    pub fn whole(&self) -> BTreeSet<String> {
        let some = self.iter().filter(|(_, loss, _)| *loss == Loss::Whole);
        some.map(|(id, _, _)| id.clone()).collect()
    }

    /// The same, with how each memory stands now.
    pub(super) fn now(&self, conn: &Connection) -> rusqlite::Result<Shown> {
        let mut out = Shown::default();
        for (id, loss, _) in self.iter() {
            out.insert(id.clone(), loss, stands(conn, id)?);
        }
        Ok(out)
    }

    /// Those of them that stand as they were shown, which a yes covers now.
    pub(super) fn still(&self, conn: &Connection) -> rusqlite::Result<Shown> {
        let mut out = Shown::default();
        for (id, loss, at) in self.iter() {
            if stands(conn, id)? == *at {
                out.insert(id.clone(), loss, at.clone());
            }
        }
        Ok(out)
    }

    fn losses(&self) -> Losses {
        Losses(
            self.iter()
                .map(|(id, loss, _)| (id.clone(), loss))
                .collect(),
        )
    }
}

/// What is held back of the forgets another device named.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldBack {
    /// Those forgets, by the id each names. Where some are held back, those
    /// that came with them and take nothing here are too: a mistake is not
    /// passed on in part, to a device that has what this one has not.
    pub forgets: BTreeSet<String>,
    /// What they would take: what the owner is shown, and says yes to.
    pub losses: Shown,
}

/// Something that may not be taken now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Past {
    /// All it would take.
    pub(super) losses: Losses,
    /// One of them waits for the owner already.
    pub(super) waits: bool,
}

/// The brake of one store, read in the transaction that asks it.
pub(super) struct Brake {
    /// None is no limit.
    most: Option<usize>,
    /// In microseconds.
    now: i128,
    /// The memories that wait for the owner, and for a yes to what.
    held: Losses,
    /// The forgets that were held back with those and took nothing here. What
    /// they name may arrive, and there are too few of them then.
    others: BTreeSet<String>,
    /// The memories touched, and when last.
    taken: BTreeMap<String, i128>,
    /// What the owner allowed, of the memories that stand as they were shown
    /// them. One that is written since is none of these ([`Brake::wrote`]):
    /// what it said when it was shown is an earlier text by now.
    allowed: Shown,
    covers: Losses,
    /// The last row of the log when that was looked at.
    seq: i64,
    /// Of [`MOST_PASSES`], in this transaction.
    passes: usize,
    /// Of [`MOST_READ`].
    read: usize,
    /// Is this the first memory of the message that has any read?
    is_first: bool,
    kept: Option<String>,
}

/// The versions and copies a store knows of, by which a forget reaches a
/// memory that it does not name. Read once for all the forgets that are
/// asked about, and each id a number: a device can send copies and ask so
/// that all of them are looked at for each.
struct Reach {
    ids: Vec<String>,
    numbers: HashMap<String, u32>,
    /// By the number of a memory, of its copies.
    copies: HashMap<u32, Vec<u32>>,
    /// By the number of a copy, of what it was split off.
    origins: HashMap<u32, Vec<u32>>,
    /// By the number of a version, of the memories it is one of.
    versions: HashMap<u32, Vec<u32>>,
    held: HashSet<u32>,
    /// How many versions each memory has.
    counts: HashMap<u32, usize>,
    /// How many of them were read to say where their memories stand.
    read: usize,
    /// The texts the memories stand at, of those looked at. None for one that
    /// would be past [`MOST_READ`].
    stands: HashMap<u32, Option<HashSet<u32>>>,
}

impl Reach {
    fn read(conn: &Connection) -> rusqlite::Result<Reach> {
        let mut out = Reach {
            ids: Vec::new(),
            numbers: HashMap::new(),
            copies: HashMap::new(),
            origins: HashMap::new(),
            versions: HashMap::new(),
            held: HashSet::new(),
            counts: HashMap::new(),
            read: 0,
            stands: HashMap::new(),
        };
        let mut all = conn.prepare_cached("SELECT memory_id, id, split_from_json FROM versions")?;
        let mut rows = all.query([])?;
        while let Some(row) = rows.next()? {
            let memory = out.number(&row.get::<_, String>(0)?);
            let version = out.number(&row.get::<_, String>(1)?);
            let from: String = row.get(2)?;
            for origin in id_list(&from) {
                let origin = out.number(&origin);
                out.copies.entry(origin).or_default().push(memory);
                out.origins.entry(memory).or_default().push(origin);
            }
            out.versions.entry(version).or_default().push(memory);
            *out.counts.entry(memory).or_default() += 1;
        }
        // A copy can have thousands of versions that each name the same.
        for list in [&mut out.copies, &mut out.origins, &mut out.versions] {
            for of in list.values_mut() {
                of.sort_unstable();
                of.dedup();
            }
        }
        let mut held =
            conn.prepare_cached("SELECT id FROM memories UNION SELECT id FROM tombstones")?;
        for id in held.query_map([], |row| row.get::<_, String>(0))? {
            let id = out.number(&id?);
            out.held.insert(id);
        }
        Ok(out)
    }

    fn number(&mut self, id: &str) -> u32 {
        if let Some(number) = self.numbers.get(id) {
            return *number;
        }
        let number = u32::try_from(self.ids.len()).unwrap_or(u32::MAX);
        self.ids.push(id.to_owned());
        self.numbers.insert(id.to_owned(), number);
        number
    }

    /// Is the text that `memory` stands at one of `gone`? Yes as well where too
    /// much was read already to say: a few ids can ask that of many memories
    /// with thousands of versions each.
    fn stands_at(
        &mut self,
        conn: &Connection,
        memory: u32,
        gone: &HashSet<u32>,
    ) -> rusqlite::Result<bool> {
        if !self.stands.contains_key(&memory) {
            let count = self.counts.get(&memory).copied().unwrap_or(0);
            let may = self.read == 0 || self.read + count <= MOST_READ;
            let texts = if may {
                self.read += count;
                let texts = paired::stands_at(conn, &self.ids[memory as usize])?;
                Some(texts.iter().map(|text| self.number(text)).collect())
            } else {
                None
            };
            self.stands.insert(memory, texts);
        }
        // Both can be long, where the other is not.
        Ok(match &self.stands[&memory] {
            None => true,
            Some(texts) if texts.len() < gone.len() => texts.iter().any(|one| gone.contains(one)),
            Some(texts) => gone.iter().any(|one| texts.contains(one)),
        })
    }

    /// What a forget of `id` takes ([`super::forget::reached`], from what
    /// was read once).
    fn of(&mut self, conn: &Connection, id: &str) -> rusqlite::Result<Vec<(u32, Loss)>> {
        let Some(id) = self.numbers.get(id).copied() else {
            return Ok(Vec::new());
        };
        let list = |of: &HashMap<u32, Vec<u32>>, at: &u32| of.get(at).cloned().unwrap_or_default();
        let gone: HashSet<u32> = list(&self.copies, &id).into_iter().chain([id]).collect();
        let mut kept = HashSet::new();
        for one in &gone {
            kept.extend(list(&self.origins, one));
            for memory in list(&self.versions, one) {
                kept.insert(memory);
                kept.extend(list(&self.origins, &memory));
            }
        }
        let is_held = |id: &&u32| self.held.contains(*id);
        let mut out: Vec<(u32, Loss)> = gone
            .iter()
            .filter(is_held)
            .map(|id| (*id, Loss::Whole))
            .collect();
        let kept: Vec<u32> = kept.difference(&gone).filter(is_held).copied().collect();
        for memory in kept {
            let goes = self.stands_at(conn, memory, &gone)?;
            out.push((memory, if goes { Loss::Current } else { Loss::Earlier }));
        }
        Ok(out)
    }

    fn losses(&self, of: &[(u32, Loss)]) -> Losses {
        let mut out = Losses::default();
        for (id, loss) in of {
            out.add(&self.ids[*id as usize], *loss);
        }
        out
    }
}

/// Did a newer build write one of `memories`? Then a forget of it is refused,
/// and takes nothing.
fn is_newer(conn: &Connection, memories: &Losses) -> rusqlite::Result<bool> {
    for id in memories.ids() {
        if !unknown_record_fields(conn, &PyValue::str(id))?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn list(value: Option<&PyValue>) -> Vec<&PyValue> {
    match value {
        Some(PyValue::List(items)) => items.iter().collect(),
        _ => Vec::new(),
    }
}

fn text(value: &PyValue) -> Option<String> {
    match value {
        PyValue::Str(s) => unicode::to_string(s),
        _ => None,
    }
}

/// `at` in microseconds.
fn micros(at: &DateTime) -> Option<i128> {
    let utc = DateTime::from_isoformat(&unicode::cps(&at.isoformat_utc())).ok()?;
    Some(utc.wall_micros())
}

/// Is `at` within a day of `now`? A clock that was set back a little makes it
/// a time to come. One further off is of a clock that was wrong.
fn is_lately(at: i128, now: i128) -> bool {
    at.saturating_sub(now).saturating_abs() < DAY
}

fn last_row(conn: &Connection) -> rusqlite::Result<i64> {
    let last: Option<i64> = conn
        .prepare_cached("SELECT max(seq) FROM log")?
        .query_row([], |row| row.get(0))?;
    Ok(last.unwrap_or(0))
}

impl Brake {
    pub(super) fn read(
        conn: &Connection,
        now: &DateTime,
        most: i64,
        allowed: Option<&Shown>,
    ) -> Result<Brake, RecordWriteError> {
        let kept: Option<String> = conn
            .prepare_cached("SELECT value FROM meta WHERE key = ?")?
            .query_row([BRAKE_KEY], |row| row.get(0))
            .optional()?;
        let row = kept
            .as_deref()
            .and_then(|kept| json::loads(&unicode::cps(kept)).ok());
        let pairs = |name| {
            let all = list(row.as_ref().and_then(|row| row.get(name)));
            all.into_iter().filter_map(|one| match one {
                PyValue::List(pair) => match pair.as_slice() {
                    [id, of] => Some((text(id)?, of.clone())),
                    _ => None,
                },
                _ => None,
            })
        };
        let mut held = Losses::default();
        for (id, loss) in pairs("held") {
            if let Some(loss) = text(&loss).and_then(|name| Loss::named(&name)) {
                held.add(&id, loss);
            }
        }
        let others = list(row.as_ref().and_then(|row| row.get("others")));
        let others = others.into_iter().filter_map(text).collect();
        let taken = pairs("taken").filter_map(|(id, at)| match &at {
            PyValue::Int(at) => Some((id, at.parse().ok()?)),
            _ => None,
        });
        let allowed = match allowed {
            Some(shown) => shown.still(conn)?,
            None => Shown::default(),
        };
        Ok(Brake {
            covers: allowed.losses(),
            allowed,
            seq: last_row(conn)?,
            most: usize::try_from(most).ok().filter(|most| *most > 0),
            now: micros(now).ok_or_else(|| paired::raised("ValueError", "no time"))?,
            held,
            others,
            taken: taken.collect(),
            passes: 0,
            read: 0,
            is_first: true,
            kept,
        })
    }

    /// A memory of another device was taken. What it wrote, and what was
    /// written with it, the owner was not shown.
    pub(super) fn wrote(&mut self, conn: &Connection) -> rusqlite::Result<()> {
        if self.allowed.is_empty() {
            return Ok(());
        }
        let mut written = conn.prepare_cached(
            "SELECT coalesce(json_extract(payload, '$.memory.id'), \
             json_extract(payload, '$.tombstone.id')) FROM log \
             WHERE seq > ? AND kind IN ('memory_put', 'tombstone_put')",
        )?;
        for id in written.query_map([self.seq], |row| row.get::<_, Option<String>>(0))? {
            if let Some(id) = id? {
                self.allowed.0.remove(&id);
                self.covers.remove(&id);
            }
        }
        self.seq = last_row(conn)?;
        Ok(())
    }

    /// What the owner allowed, each memory as it stands after forgets they
    /// said yes to were taken: only that was written.
    pub(super) fn allowed(&self, conn: &Connection) -> rusqlite::Result<Shown> {
        self.allowed.now(conn)
    }

    /// One more of [`MOST_PASSES`], where there is one.
    pub(super) fn pass(&mut self) -> bool {
        self.passes += 1;
        self.passes <= MOST_PASSES
    }

    /// The next memory of a message.
    pub(super) fn next(&mut self) {
        self.is_first = self.read == 0;
    }

    /// The same for a forget: `versions` more, or as many as it takes for the
    /// first that needs any.
    pub(super) fn reads_all(&mut self, versions: usize) -> bool {
        self.is_first = self.read == 0;
        self.reads(versions)
    }

    /// `versions` more of [`MOST_READ`], where there are as many. The first
    /// memory that needs any has all it needs, or no message could bring it.
    pub(super) fn reads(&mut self, versions: usize) -> bool {
        let read = self.read.saturating_add(versions);
        let may = self.is_first || versions == 0 || read <= MOST_READ;
        if may {
            self.read = read;
        }
        may
    }

    /// Would more memories than may be be touched, with those of the last
    /// day and `more`?
    fn is_past(&self, more: &BTreeSet<&String>) -> bool {
        let lately = self
            .taken
            .iter()
            .filter(|(_, at)| is_lately(**at, self.now));
        let others = lately.filter(|(id, _)| !more.contains(id)).count();
        !more.is_empty() && self.most.is_some_and(|most| others + more.len() > most)
    }

    /// May `losses` be, with what went lately and the owner allowed? What of
    /// it counts.
    pub(super) fn may(&self, losses: &Losses) -> Result<Losses, Past> {
        if self.most.is_none() {
            return Ok(Losses::default());
        }
        let counts = losses.beyond(&self.covers);
        let waits = counts.ids().any(|id| self.held.0.contains_key(id));
        if waits || self.is_past(&counts.ids().collect()) {
            let losses = losses.clone();
            return Err(Past { losses, waits });
        }
        Ok(counts)
    }

    /// `losses` were, by another device's word, in this transaction. Counted
    /// where they [`Brake::may`] be. Otherwise the caller undoes them.
    pub(super) fn charge(&mut self, losses: &Losses) -> Result<(), Past> {
        let counts = self.may(losses)?;
        if !counts.is_empty() {
            let now = self.now;
            self.taken.retain(|_, at| is_lately(*at, now));
            self.taken.extend(counts.ids().map(|id| (id.clone(), now)));
        }
        Ok(())
    }

    /// Have the memories that `losses` takes from wait until the owner
    /// allows it.
    pub(super) fn wait(&mut self, losses: &Losses) {
        self.held.extend(losses);
    }

    /// What the owner allowed waits no more, and neither does a memory that is
    /// gone.
    pub(super) fn allow(&mut self, conn: &Connection) -> Result<(), RecordWriteError> {
        let mut waits = Losses::default();
        for (id, loss) in self.held.beyond(&self.covers).0 {
            if is_held(conn, &id)? {
                waits.add(&id, loss);
            }
        }
        self.held = waits;
        if self.held.is_empty() {
            self.others.clear();
        }
        Ok(())
    }

    /// Which to hold back of the forgets of `ids`, all that another device
    /// has and this store does not, and what those would take. If any is held
    /// back, so is each that takes nothing here, but not for one of `pruned`,
    /// which a prune made, that would take a memory which stands.
    pub(super) fn hold(
        &mut self,
        conn: &Connection,
        ids: &[String],
        pruned: &BTreeSet<String>,
    ) -> Result<(BTreeSet<String>, Losses), RecordWriteError> {
        self.allow(conn)?;
        let (mut forgets, mut all) = (BTreeSet::new(), Losses::default());
        if self.most.is_none() && pruned.is_empty() {
            return Ok((forgets, all));
        }
        let mut reach = Reach::read(conn)?;
        let known = paired::forgotten_of(conn, ids.iter().map(String::as_str))?;
        self.others.retain(|id| !known.contains(id));
        let (mut takes, mut nothing) = (Vec::new(), Vec::new());
        let mut looked: HashMap<u32, bool> = HashMap::new();
        for id in ids {
            if known.contains(id) {
                continue;
            }
            let of = reach.of(conn, id)?;
            if of.is_empty() {
                nothing.push(id.clone());
                continue;
            }
            let mut newer = false;
            for (memory, loss) in of.iter().filter(|(_, loss)| *loss == Loss::Whole) {
                if !looked.contains_key(memory) {
                    let one = reach.losses(&[(*memory, *loss)]);
                    looked.insert(*memory, is_newer(conn, &one)?);
                }
                newer |= looked[memory];
            }
            if !newer {
                takes.push((id, of));
            }
        }
        // What would go for the first time. What waits already is no reason
        // to hold up another.
        let mut fresh = HashSet::new();
        let mut waiting = Vec::new();
        let mut alone = BTreeSet::new();
        for (id, of) in takes {
            let counts = |(memory, loss): &&(u32, Loss)| {
                let id = &reach.ids[*memory as usize];
                self.covers.0.get(id) < Some(loss)
            };
            let is_waiting =
                |(memory, _): &(u32, Loss)| self.held.0.contains_key(&reach.ids[*memory as usize]);
            let unasked: Vec<(u32, Loss)> = of.iter().filter(counts).copied().collect();
            if unasked.is_empty() {
                continue;
            }
            // It waits by itself, and is no reason to hold up another.
            if pruned.contains(id) {
                let mut stands = false;
                // A copy's text can stand here as the memory's own, where the
                // device has not heard of the split.
                for (memory, _) in unasked.iter().filter(|(_, loss)| *loss >= Loss::Current) {
                    stands |= is_active(conn, &reach.ids[*memory as usize])?;
                }
                if stands {
                    alone.insert(id.clone());
                    waiting.push((id, of, true));
                    continue;
                }
            }
            let waits = self.others.contains(id) || unasked.iter().any(is_waiting);
            if !waits {
                fresh.extend(unasked.iter().map(|(memory, _)| *memory));
            }
            waiting.push((id, of, waits));
        }
        let names = fresh.iter().map(|memory| &reach.ids[*memory as usize]);
        let too_many = self.is_past(&names.collect());
        let mut taken: HashMap<u32, Loss> = HashMap::new();
        // What a prune would take waits as long as it stands, and is asked for
        // anew each time: it says nothing about a forget by the memory's id.
        let mut by_a_prune: HashMap<u32, Loss> = HashMap::new();
        for (id, of, waits) in waiting {
            if too_many || waits {
                let taken = match alone.contains(id) {
                    true => &mut by_a_prune,
                    false => &mut taken,
                };
                forgets.insert(id.clone());
                for (memory, loss) in of {
                    let held = taken.entry(memory).or_insert(loss);
                    *held = loss.max(*held);
                }
            }
        }
        // Only with some of which the owner is shown what they take: else there
        // would be nothing to say yes to.
        if forgets.len() > alone.len() {
            let room = MOST_OTHERS.saturating_sub(self.others.len());
            self.others.extend(nothing.iter().take(room).cloned());
            forgets.extend(nothing);
        }
        all.extend(&reach.losses(&taken.into_iter().collect::<Vec<_>>()));
        self.wait(&all);
        all.extend(&reach.losses(&by_a_prune.into_iter().collect::<Vec<_>>()));
        Ok((forgets, all))
    }

    /// Keep it with the rest of the transaction, where it changed.
    pub(super) fn keep(&self, conn: &Connection) -> Result<(), RecordWriteError> {
        let pair = |id: &String, of| PyValue::List(vec![PyValue::str(id), of]);
        let held = self.held.0.iter();
        let taken = self.taken.iter();
        let row = paired::dict(vec![
            (
                "held",
                PyValue::List(
                    held.map(|(id, of)| pair(id, PyValue::str(of.name())))
                        .collect(),
                ),
            ),
            (
                "taken",
                PyValue::List(taken.map(|(id, at)| pair(id, PyValue::int(*at))).collect()),
            ),
            (
                "others",
                PyValue::List(self.others.iter().map(|id| PyValue::str(id)).collect()),
            ),
        ]);
        let row = json::canonical_payload(&row)
            .map_err(|_| paired::raised("ValueError", "the brake is not JSON"))?;
        let empty = self.held.is_empty() && self.taken.is_empty() && self.kept.is_none();
        if !empty && self.kept.as_ref() != Some(&row) {
            conn.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES (?, ?)",
                [BRAKE_KEY, &row],
            )?;
        }
        Ok(())
    }
}
