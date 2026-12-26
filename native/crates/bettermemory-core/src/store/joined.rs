//! What the owner said of a project after the others had heard of it: that it
//! has another name, that it is one with another project, or that it is not any
//! more (`project merge`, `project join`, `project unjoin`).
//!
//! The rows of the log show each such change, whichever build wrote it: a
//! `project_put` that names another project it is merged into, or another name.
//! Before an exchange each one is written down as a word of this device
//! ([`track`]), a `project_said` row, as of the time of the change, and a moment
//! after what was known of the project then. Of two words on one thing the later
//! one stands, as beside a memory ([`super::homes::Said`]).
//!
//! A project has another id in every store, so a word names it as the devices
//! know it ([`super::projects`]): first as the one that said it does, and that
//! name is what the word is kept by. Two devices compare all the words they have
//! as one hash, and send them where that differs. A word whose project is not
//! known here is kept and passed on.
//!
//! A project that no memory is in, that nothing was said of so far, and that no
//! other device has a name for, is none of their concern until a memory is in it.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use super::create::Provider;
use super::homes::Said;
use super::open::WritableStore;
use super::paired::{self, dict, told, told_of};
use super::projects::{Arriving, Names};
use super::received::Terms;
use super::tx::{Committed, Transaction};
use super::writers::RecordWriteError;
use crate::control_tokens::find_control_tokens;
use crate::credentials::spans::find_credential_markers;
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::{PyStr, PyValue};
use crate::sync::device::PublicKey;
use crate::sync::ssh::unseen;
use crate::unicode::{cps, to_string};

/// The row of the log that keeps a word.
pub(super) const PROJECT_SAID: &str = "project_said";

/// The project here that a word was said of, in its row. It is not sent.
const HERE: &str = "here";

/// The most words that are kept. An owner says some in a year.
pub const MOST_SAID: usize = 1_000;

/// The most characters of a name.
const MOST_CHARS: usize = 1_000;

/// What is said of a project.
#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    Named(PyStr),
    /// It is one with the project of these names, or is one with it no more.
    With(bool, Vec<PyStr>),
}

/// What was said of a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Word {
    /// The names of the project, first that of the device that said it.
    known: Vec<PyStr>,
    what: What,
    said: Said,
}

/// What a word is kept by: the first name, and whether it is on that project's
/// name.
type About = (PyStr, bool);

fn is_fit(name: &[u32]) -> bool {
    let text = to_string(name);
    (1..=MOST_CHARS).contains(&name.len())
        && text.is_some_and(|text| !text.chars().any(unseen))
        && find_credential_markers(name).is_empty()
        && find_control_tokens(name).is_empty()
}

impl Word {
    fn about(&self) -> About {
        (self.known[0].clone(), matches!(self.what, What::Named(_)))
    }

    fn sent(&self) -> PyValue {
        let list =
            |names: &[PyStr]| PyValue::List(names.iter().cloned().map(PyValue::Str).collect());
        let mut fields = vec![("known", list(&self.known))];
        match &self.what {
            What::Named(name) => fields.push(("name", PyValue::Str(name.clone()))),
            What::With(is_one, with) => {
                fields.push(("one", PyValue::Bool(*is_one)));
                fields.push(("with", list(with)));
            }
        }
        fields.extend(self.said.fields());
        dict(fields)
    }

    /// None for what [`Word::sent`] does not spell so.
    fn read(sent: &PyValue) -> Option<Word> {
        let names = |field: &str| super::projects::names(sent.get(field)?);
        let what = match (sent.get("name"), sent.get("one")) {
            (Some(PyValue::Str(name)), None) if is_fit(name) => What::Named(name.clone()),
            (None, Some(PyValue::Bool(is_one))) => What::With(*is_one, names("with")?),
            _ => return None,
        };
        let word = Word {
            known: names("known")?,
            what,
            said: Said::read(sent)?,
        };
        let text = |of: &PyValue| json::canonical_payload(of).ok();
        (text(&word.sent()) == text(sent)).then_some(word)
    }
}

/// A word as it is kept.
#[derive(Clone, Debug)]
struct Kept {
    word: Word,
    /// The project it was said of here.
    here: Option<PyStr>,
}

/// The words that the log keeps, the last one about each thing, and the last
/// row that says anything of a project here. A row that this store did not
/// write says nothing.
struct Held {
    words: BTreeMap<About, Kept>,
    told: BTreeMap<(PyStr, bool), i64>,
    /// The projects that were changed here, and of which nothing is said so far.
    unsaid: BTreeSet<PyStr>,
}

impl Held {
    fn of(tx: &mut Transaction<'_>) -> Result<Held, RecordWriteError> {
        let (mut words, mut last) = (BTreeMap::new(), BTreeMap::new());
        for (row, is_ours) in told(tx, PROJECT_SAID)? {
            let payload = json::loads(&cps(&row.payload)).ok();
            let Some(payload) = payload.filter(|_| is_ours != Some(false)) else {
                continue;
            };
            let here = match payload.get(HERE) {
                Some(PyValue::Str(id)) => Some(id.clone()),
                _ => None,
            };
            let PyValue::Dict(fields) = &payload else {
                continue;
            };
            let sent = fields
                .iter()
                .filter(|(name, _)| *name != PyValue::str(HERE));
            let sent: Vec<_> = sent.cloned().collect();
            if let Some(here) = here.as_ref().filter(|_| sent.is_empty()) {
                last.insert((here.clone(), false), row.seq);
            }
            let Some(word) = Word::read(&PyValue::Dict(sent)) else {
                continue;
            };
            let about = word.about();
            if let Some(here) = &here {
                last.insert((here.clone(), about.1), row.seq);
            }
            words.insert(about, Kept { word, here });
        }
        Ok(Held {
            words,
            told: last,
            unsaid: BTreeSet::new(),
        })
    }

    /// Another device speaks of the project `id`: so what was changed of it here
    /// is said first.
    fn say_all(
        &mut self,
        tx: &mut Transaction<'_>,
        own: PublicKey,
        id: &PyStr,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        match self.unsaid.contains(id) {
            true => track(tx, own, self, (Some(id), session)),
            false => Ok(()),
        }
    }

    fn keep(
        &mut self,
        tx: &mut Transaction<'_>,
        word: Word,
        here: Option<PyStr>,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        let id = here.clone().map_or(PyValue::None, PyValue::Str);
        let row = crate::erasure::with_field(&word.sent(), HERE, id);
        let row = tx.append_control(PROJECT_SAID, &row, session)?;
        if let Some(here) = &here {
            self.told.insert((here.clone(), word.about().1), row.seq);
        }
        self.words.insert(word.about(), Kept { word, here });
        Ok(())
    }

    /// Say the last word on what the project `id` is one with once more: its row
    /// was written for a word on another one, and is no word of this device. A
    /// row without a word says that where there is none.
    fn keep_again(
        &mut self,
        tx: &mut Transaction<'_>,
        id: &PyStr,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        let is_on_it = |kept: &&Kept| kept.here.as_ref() == Some(id) && !kept.word.about().1;
        let on_it = self.words.values().filter(is_on_it);
        let last = on_it.max_by(|a, b| a.word.said.order(&b.word.said));
        match last.map(|kept| kept.word.clone()) {
            Some(word) => self.keep(tx, word, Some(id.clone()), session),
            None => {
                let row = dict(vec![(HERE, PyValue::Str(id.clone()))]);
                let row = tx.append_control(PROJECT_SAID, &row, session)?;
                self.told.insert((id.clone(), false), row.seq);
                Ok(())
            }
        }
    }

    /// The last word of its kind that was done to the project `id`, as `names`
    /// finds it.
    fn last_on(&self, names: &Names, (id, is_name): (&PyStr, bool)) -> Option<&Said> {
        let is_done = |of: &(&About, &Kept)| of.0 .1 == is_name && of.1.here.is_some();
        let kept = self.words.iter().filter(is_done);
        let on_it = kept.filter(|(_, kept)| {
            kept.here.as_ref() == Some(id) || names.find(&kept.word.known).as_ref() == Some(id)
        });
        on_it
            .map(|(_, kept)| &kept.word.said)
            .max_by(|a, b| a.order(b))
    }

    /// The last word that was said of the project `other` and says whether it is
    /// one with `id`. One can be said of either of the two.
    fn last_of(&self, names: &Names, (other, id): (&PyStr, &PyStr)) -> Option<&Said> {
        let is_it = |kept: &&Kept| match &kept.word.what {
            What::With(_, with) => {
                kept.here.as_ref() == Some(other) && names.find(with).as_ref() == Some(id)
            }
            What::Named(_) => false,
        };
        let on_it = self.words.values().filter(is_it);
        on_it.map(|kept| &kept.word.said).max_by(|a, b| a.order(b))
    }

    fn all(&self, tx: &mut Transaction<'_>, own: PublicKey) -> Result<Words, RecordWriteError> {
        if self.words.is_empty() {
            return Ok(Words::default());
        }
        let names = Names::of(tx, own)?;
        let told = |kept: &Kept| Told {
            word: kept.word.clone(),
            here: kept.here.clone(),
            with: match &kept.word.what {
                What::With(_, with) => names.find(with),
                What::Named(_) => None,
            },
            waits: kept.here.is_none(),
        };
        let mut all: Vec<Told> = self.words.values().map(told).collect();
        if all.len() > MOST_SAID {
            all.sort_by(|a, b| b.word.said.order(&a.word.said));
            all.truncate(MOST_SAID);
            all.sort_by_key(|one| one.word.about());
        }
        Ok(Words(all))
    }
}

/// A word as an exchange has it.
#[derive(Clone, Debug)]
struct Told {
    word: Word,
    /// The project it was said of here, of a word of this store.
    here: Option<PyStr>,
    /// The one here that it says that is one with, or is no more.
    with: Option<PyStr>,
    /// The store that has it knows no such project so far.
    waits: bool,
}

impl Told {
    fn tag(&self) -> String {
        format!("{} {}", self.word.said.said, self.word.said.tag)
    }
}

/// The words of a store.
#[derive(Clone, Debug, Default)]
pub(super) struct Words(Vec<Told>);

/// Where the project that a word is of is described with it, and the one that it
/// says that is one with.
pub(super) type Places = [Option<usize>; 2];

impl Words {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// One text for all of them, the same on two devices that have the same.
    pub(super) fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for one in &self.0 {
            let (name, is_name) = one.word.about();
            let name = to_string(&name).unwrap_or_default();
            let flags = u8::from(is_name) + 2 * u8::from(one.waits);
            hash.update(format!("{name} {flags} {}\n", one.tag()).as_bytes());
        }
        hex(&hash.finalize())
    }

    /// Those that are later than what `theirs` has of them, and those that wait
    /// there for a project that is known here.
    pub(super) fn beyond(&self, theirs: &Words) -> Words {
        let known: BTreeMap<About, &Told> =
            theirs.0.iter().map(|one| (one.word.about(), one)).collect();
        let is_beyond = |one: &&Told| match known.get(&one.word.about()) {
            None => true,
            Some(known) if known.word.said == one.word.said => known.waits && !one.waits,
            Some(known) => one.word.said.is_after(Some(&known.word.said)),
        };
        Words(self.0.iter().filter(is_beyond).cloned().collect())
    }

    /// What tells each from any other, for an exchange that sends none twice.
    pub(super) fn tags(&self) -> BTreeSet<String> {
        self.0.iter().map(Told::tag).collect()
    }

    pub(super) fn without(mut self, tags: &BTreeSet<String>) -> Words {
        self.0.retain(|one| !tags.contains(&one.tag()));
        self
    }

    /// The project here that each of them is of, and the one that it says that is
    /// one with.
    pub(super) fn projects(&self) -> Vec<[Option<PyStr>; 2]> {
        let of = |one: &Told| [one.here.clone(), one.with.clone()];
        self.0.iter().map(of).collect()
    }

    /// They as they are sent, each with the places of its `projects`, where they
    /// are described with them.
    pub(super) fn sent(
        &self,
        projects: &[[Option<PyStr>; 2]],
        places: &BTreeMap<PyStr, usize>,
    ) -> PyValue {
        let of = |(one, projects): (&Told, &[Option<PyStr>; 2])| {
            let [of, with] = projects.each_ref().map(|id| {
                let at = id.as_ref().and_then(|id| places.get(id));
                at.map_or(PyValue::None, |at| PyValue::int(*at as i128))
            });
            dict(vec![
                ("of", of),
                ("waits", PyValue::Bool(one.waits)),
                ("with", with),
                ("word", one.word.sent()),
            ])
        };
        PyValue::List(self.0.iter().zip(projects).map(of).collect())
    }
}

/// The words in `sent`, and the places of the projects that are described with
/// each. None for what [`Words::sent`] does not spell so.
pub(super) fn read(sent: &PyValue) -> Option<(Words, Vec<Places>)> {
    let PyValue::List(all) = sent else {
        return None;
    };
    if all.len() > MOST_SAID {
        return None;
    }
    let place = |at: &PyValue| match at {
        PyValue::None => Some(None),
        PyValue::Int(at) => at.parse().ok().map(Some),
        _ => None,
    };
    let (mut words, mut places) = (Vec::new(), Vec::new());
    for one in all {
        let Some(PyValue::Bool(waits)) = one.get("waits") else {
            return None;
        };
        words.push(Told {
            word: Word::read(one.get("word")?)?,
            here: None,
            with: None,
            waits: *waits,
        });
        places.push([place(one.get("of")?)?, place(one.get("with")?)?]);
        if !matches!(one, PyValue::Dict(fields) if fields.len() == 4) {
            return None;
        }
    }
    let about: BTreeSet<About> = words.iter().map(|one| one.word.about()).collect();
    (about.len() == words.len()).then_some((Words(words), places))
}

/// A change that the rows of a project show: its row, time and MAC, and what it
/// was merged into before.
struct Change {
    seq: i64,
    ts: String,
    mac: String,
    was: Option<PyStr>,
}

/// What the log says of a project: its name and what it is merged into, and the
/// last change of either.
#[derive(Default)]
struct Shown {
    now: Option<(PyStr, Option<PyStr>)>,
    changes: [Option<Change>; 2],
}

fn shown(conn: &Connection) -> rusqlite::Result<BTreeMap<PyStr, Shown>> {
    let mut statement = conn.prepare_cached(
        "SELECT seq, ts, mac, json_extract(payload, '$.project.id'), \
         json_extract(payload, '$.project.name'), json_extract(payload, '$.project.merged_into') \
         FROM log WHERE kind = 'project_put' AND seq > 0 AND json_valid(payload) ORDER BY seq",
    )?;
    let mut rows = statement.query([])?;
    let mut out: BTreeMap<PyStr, Shown> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let text = |i: usize| row.get::<_, String>(i).ok();
        let (Some(id), Some(name)) = (text(3), text(4)) else {
            continue;
        };
        let into = text(5).map(|id| cps(&id));
        let now = (cps(&name), into);
        let one = out.entry(cps(&id)).or_default();
        let was = one.now.replace(now.clone());
        let Some(was) = was else { continue };
        for (at, is_changed) in [was.0 != now.0, was.1 != now.1].into_iter().enumerate() {
            if is_changed {
                one.changes[at] = Some(Change {
                    seq: row.get(0)?,
                    ts: row.get(1)?,
                    mac: row.get(2)?,
                    was: was.1.clone(),
                });
            }
        }
    }
    Ok(out)
}

/// The projects that a memory is in, by themselves or by one merged into them.
fn with_memories(
    conn: &Connection,
    shown: &BTreeMap<PyStr, Shown>,
) -> rusqlite::Result<BTreeSet<PyStr>> {
    let mut statement =
        conn.prepare_cached("SELECT DISTINCT project FROM homes WHERE kind = 'memory'")?;
    let rows = statement.query_map([], |row| row.get::<_, Option<String>>(0))?;
    let mut out = BTreeSet::new();
    for id in rows {
        let mut at = id?.map(|id| cps(&id));
        while let Some(id) = at.filter(|id| out.insert(id.clone())) {
            let now = shown.get(&id).and_then(|one| one.now.as_ref());
            at = now.and_then(|(_, into)| into.clone());
        }
    }
    Ok(out)
}

/// Write down each change made here that no word says yet, of a project that is
/// another device's concern, or is `one`.
fn track(
    tx: &mut Transaction<'_>,
    own: PublicKey,
    held: &mut Held,
    (one, session): (Option<&PyStr>, Option<&str>),
) -> Result<(), RecordWriteError> {
    let shown = shown(tx.connection())?;
    let mut changes = Vec::new();
    for (id, one) in &shown {
        for (at, change) in one.changes.iter().enumerate() {
            let is_name = at == 0;
            let last = held.told.get(&(id.clone(), is_name));
            if let Some(change) = change
                .as_ref()
                .filter(|of| last.is_none_or(|last| *last < of.seq))
            {
                changes.push((change, id, is_name));
            }
        }
    }
    if changes.is_empty() {
        return Ok(());
    }
    let of_memories = with_memories(tx.connection(), &shown)?;
    let names = Names::of(tx, own)?;
    // Or one that something was said of already.
    let is_told =
        |id: &PyStr| [true, false].map(|is_name| held.told.contains_key(&(id.clone(), is_name)));
    let is_theirs = |id: &PyStr| {
        let is_known = names.is_known(id) || is_told(id).contains(&true);
        is_known || of_memories.contains(id) || one == Some(id)
    };
    let unsaid = changes.iter().map(|(_, id, _)| *id);
    let unsaid = unsaid.filter(|id| !is_theirs(id)).cloned().collect();
    changes.retain(|(_, id, _)| is_theirs(id));
    held.unsaid = unsaid;
    // In the order they were made, so each is said knowing the last.
    changes.sort_by_key(|(change, ..)| change.seq);
    let seqs: Vec<i64> = changes.iter().map(|(change, ..)| change.seq).collect();
    let is_ours = told_of(tx, &seqs)?;
    for ((change, id, is_name), is_ours) in changes.into_iter().zip(is_ours) {
        let Some((name, into)) = shown[id].now.clone().filter(|_| is_ours != Some(false)) else {
            continue;
        };
        let what = match (is_name, &into, &change.was) {
            (true, _, _) if !is_fit(&name) => continue,
            (true, _, _) => What::Named(name),
            (false, Some(with), _) => What::With(true, names.of_project(with)),
            (false, None, Some(with)) => What::With(false, names.of_project(with)),
            (false, None, None) => continue,
        };
        // What it is one with can have been said of the other one before.
        let other = into.as_ref().or(change.was.as_ref()).filter(|_| !is_name);
        let of_both = other.and_then(|other| held.last_of(&names, (other, id)));
        let known = [held.last_on(&names, (id, is_name)), of_both];
        let known = known.into_iter().flatten().max_by(|a, b| a.order(b));
        let Some(said) = Said::in_row(&change.ts, &change.mac, known) else {
            continue;
        };
        let known = names.of_project(id);
        let is_whole = |names: &[PyStr]| !names.is_empty();
        if !is_whole(&known) || matches!(&what, What::With(_, with) if !is_whole(with)) {
            continue;
        }
        held.keep(tx, Word { known, what, said }, Some(id.clone()), session)?;
    }
    Ok(())
}

impl WritableStore {
    /// Write down what was said of the projects here since the last exchange,
    /// and do what was said elsewhere of one that is known here only now. All
    /// that is known of them.
    pub(super) fn track_projects(
        &mut self,
        provider: &mut dyn Provider,
        session: Option<&str>,
    ) -> Result<(Words, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let own = paired::device_key(&mut tx)?.public();
        let mut held = Held::of(&mut tx)?;
        track(&mut tx, own, &mut held, (None, session))?;
        let waits = held.words.values().filter(|kept| kept.here.is_none());
        let mut waiting: Vec<Word> = waits.map(|kept| kept.word.clone()).collect();
        waiting.sort_by(|a, b| a.said.order(&b.said));
        let mut arriving = Arriving::of(own, None, None);
        for word in waiting {
            let names = Names::of(&mut tx, own)?;
            if names.find(&word.known).is_some() {
                let by = ("another device", session);
                settle(
                    &mut tx,
                    &mut held,
                    (&mut arriving, &names, own),
                    (&word, [None; 2]),
                    by,
                )?;
            }
        }
        let all = held.all(&mut tx, own)?;
        Ok((all, tx.commit()?))
    }

    /// Take the words in `sent`, where they are later than what is known here,
    /// and do to the projects what they say. `terms.projects` describes those at
    /// `places`. All that is known by now.
    pub(super) fn take_projects(
        &mut self,
        provider: &mut dyn Provider,
        (sent, places): (&Words, &[Places]),
        terms: Terms<'_>,
    ) -> Result<(Words, Committed), RecordWriteError> {
        let session = terms.session;
        let mut tx = self.begin(provider)?;
        super::received::paired_with(&tx, terms.from)?;
        let own = paired::device_key(&mut tx)?.public();
        let mut held = Held::of(&mut tx)?;
        // What was said here since comes after what was known, not after these.
        track(&mut tx, own, &mut held, (None, session))?;
        let mut arriving = Arriving::of(own, terms.from, terms.projects);
        let mut order: Vec<usize> = (0..sent.0.len()).collect();
        order.sort_by(|a, b| sent.0[*a].word.said.order(&sent.0[*b].word.said));
        for at in order {
            let word = &sent.0[at].word;
            let is_news = match held.words.get(&word.about()) {
                None => held.words.len() < MOST_SAID,
                Some(kept) if kept.word.said == word.said => kept.here.is_none(),
                Some(kept) => word.said.is_after(Some(&kept.word.said)),
            };
            if is_news {
                let names = Names::of(&mut tx, own)?;
                let of = (word, places[at]);
                let by = (terms.projects.map_or("it", |sent| sent.from), session);
                settle(&mut tx, &mut held, (&mut arriving, &names, own), of, by)?;
            }
        }
        let all = held.all(&mut tx, own)?;
        Ok((all, tx.commit()?))
    }
}

/// Keep `word` and do what it says, where nothing later is known of its project
/// and that is one here, by its names or by what the message shows of it. Where
/// it is not, it waits.
fn settle(
    tx: &mut Transaction<'_>,
    held: &mut Held,
    (arriving, names, own): (&mut Arriving<'_>, &Names, PublicKey),
    (word, [of, with]): (&Word, Places),
    by: (&str, Option<&str>),
) -> Result<(), RecordWriteError> {
    let here = match (names.find(&word.known), of) {
        (None, Some(of)) => arriving.described(tx, (of, false), by.1)?,
        (here, _) => here,
    };
    let Some(id) = &here else {
        // It can be kept already.
        if held.words.get(&word.about()).map(|kept| &kept.word) == Some(word) {
            return Ok(());
        }
        return held.keep(tx, word.clone(), here, by.1);
    };
    held.say_all(tx, own, id, by.1)?;
    if word
        .said
        .is_after(held.last_on(names, (id, word.about().1)))
    {
        let mut now = None;
        let other = match (&word.what, with) {
            (What::Named(_), _) => None,
            (What::With(is_one, names_of), Some(at)) if names.find(names_of).is_none() => {
                let found = arriving.described(tx, (at, *is_one), by.1)?;
                now = Some(Names::of(tx, own)?);
                found
            }
            (What::With(_, names_of), _) => names.find(names_of),
        };
        let names = now.as_ref().unwrap_or(names);
        let other = other.filter(|other| other != id);
        if let Some(other) = &other {
            held.say_all(tx, own, other, by.1)?;
        }
        tx.arriving(word.said.time());
        let done = apply(tx, arriving, (held, names), (word, id, other), by);
        tx.arriving(None);
        if let Some(other) = done? {
            held.keep_again(tx, &other, by.1)?;
        }
    }
    held.keep(tx, word.clone(), here, by.1)
}

/// Do to the project `id` what `word` says: the project `other` that it is about
/// besides that one, where the row of that was written for it.
fn apply(
    tx: &mut Transaction<'_>,
    arriving: &Arriving<'_>,
    (held, names): (&Held, &Names),
    (word, id, other): (&Word, &PyStr, Option<PyStr>),
    by: (&str, Option<&str>),
) -> Result<Option<PyStr>, RecordWriteError> {
    if let What::Named(name) = &word.what {
        arriving.rename(tx, id, name, by.1)?;
    }
    let is_last = |other: &PyStr| word.said.is_after(held.last_of(names, (other, id)));
    let Some(other) = other.filter(is_last) else {
        return Ok(None);
    };
    let is_written = match &word.what {
        What::With(true, _) => arriving.join(tx, (id, &other), by)?,
        _ => arriving.part(tx, (id, &other), by)?,
    };
    Ok(is_written.then_some(other))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::membership::portable::TAG;

    #[test]
    fn a_word_is_read_as_it_is_spelled_and_no_other_way() {
        let name = cps(&format!(
            "sync:{}:{}",
            "ab".repeat(32),
            "cd".repeat(TAG / 2)
        ));
        let said = Said::of("2001-02-03T04:00:00Z", &"0f".repeat(8)).expect("a time");
        for what in [
            What::Named(cps("kettle")),
            What::With(true, vec![name.clone()]),
            What::With(false, vec![name.clone()]),
        ] {
            let word = Word {
                known: vec![name.clone()],
                what,
                said: said.clone(),
            };
            assert_eq!(Word::read(&word.sent()), Some(word.clone()));
            let more = crate::erasure::with_field(&word.sent(), "more", PyValue::None);
            assert_eq!(Word::read(&more), None);
        }
        assert_eq!(said.order(&said), std::cmp::Ordering::Equal);
    }
}
