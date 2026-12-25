//! What a paired store does with what another of its owner's devices sends.
//!
//! Forgets first ([`WritableStore::take_forgets`]), then memories
//! ([`WritableStore::take_memories`]). Both are given what the other device
//! sent, as [`super::given`] spells it, and believe none of it: each row's
//! signature is checked against the device list, a memory's text against
//! what was signed for it, and the text passes the checks a new memory
//! does. What is refused is named with its reason, and holds up nothing
//! else.
//!
//! A memory is then settled with the one the store has
//! ([`crate::sync::merge`]). An edit of this device that no version says yet
//! gets its version first, so it is never overwritten unseen. Of two edits
//! made apart one stands, the other becomes a memory of its own beside it,
//! and the pair is listed as a conflict.
//!
//! What a memory that comes in does not touch: this store's own log and
//! key, where the memory's project is, and the checks of it against this
//! device's files, which are dropped only when the text they were made for
//! is.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use super::arrival::{check_arrival, Own};
use super::beside;
use super::brake::{stands, Brake, HeldBack, Losses, Past, Shown};
use super::create::Provider;
use super::forget::{forget_again, is_forgotten, is_held, reached, FORGET_BATCH};
use super::given::{held, Held};
use super::open::WritableStore;
use super::paired::{self, forgotten_of};
use super::projects::{Arriving, Sent};
use super::tracked::{
    self, erase, forgotten_at, is_newer, list_restored, moved_on, next, outside_labels,
    unlinked_version, Said,
};
use super::tx::{Committed, Transaction};
use super::write::WriteError;
use super::writers::{relink, Put, PutTombstone, RecordWriteError, Relink};
use crate::conflicts::{pair_id, ConflictCandidate};
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::json;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Memory, Tombstone};
use crate::sync::content::{self, Outside, Record};
use crate::sync::device::{DeviceKey, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::filing::{self, Of};
use crate::sync::history::{Fault, History};
use crate::sync::merge::{asked, is_taken, merge, Restate, Side, Split, Whose};
use crate::sync::rows::{apart, Forget, Row, Rows, Salt};
use crate::unicode;

/// `SYNCED`: a memory's label when its text came from another device. One that
/// was only removed there, or restored, keeps the label it has here.
const SYNCED: &str = "synced";

/// Why a memory a later build wrote here is not changed by this one.
const NEWER: &str = "a newer bettermemory wrote it on this device; update this device";

/// The reason of a removal that is known to have been made, and not why
/// ([`Restate::removed`]).
const REMOVED: &str = "removed on another device";

/// The most versions of one memory that are read. A device makes one for all
/// the edits between two exchanges, so this is years of a memory that changes
/// every time. Each is a signature to check, before anything else is.
pub const MOST_VERSIONS: usize = 10_000;

/// The most scopes that a memory gets by the default settings.
const MOST_SCOPES: i64 = 64;

/// How a conflict that sync found is named in the queue.
const METHOD: &str = "sync";

/// What a memory that arrives may be, as `[behavior]` sets it for one that
/// is written here, and how much the other devices may take. Zero is no
/// limit.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_content_bytes: i64,
    pub max_scopes: i64,
    /// [`super::brake::MOST_FORGOTTEN`], but in a test.
    pub max_forgotten: i64,
}

/// How what another device sends is taken.
#[derive(Clone, Copy, Debug)]
pub struct Terms<'a> {
    /// The device it came from, which has to be on the list still when it is
    /// taken: the owner can have removed it since. None where the caller
    /// has none to name.
    pub from: Option<PublicKey>,
    pub limits: Limits,
    /// What the owner said the memories here may lose, each as long as it
    /// stands as it was shown them. That is asked whenever something is
    /// taken.
    pub allowed: Option<&'a Shown>,
    /// Where the memories of the message belong. None where nothing is said
    /// of it: they are in no project then, until one is said.
    pub projects: Option<Sent<'a>>,
    /// What the log calls it.
    pub session: Option<&'a str>,
    /// Is this one message of an exchange? The store's files are cleared
    /// once, at its end, and not after each.
    pub in_exchange: bool,
}

impl<'a> Terms<'a> {
    pub fn of(limits: Limits, session: Option<&'a str>) -> Terms<'a> {
        Terms {
            from: None,
            limits,
            allowed: None,
            projects: None,
            session,
            in_exchange: false,
        }
    }
}

/// What became of a memory another device sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Took {
    /// The store had it.
    Known,
    /// It is new here, or newer than the one that was.
    Stored,
    /// Both had changed it, or this device had and another settled it.
    /// `copies` are the memories that keep the text that does not stand:
    /// one, or more where devices that typed the same words lost them apart,
    /// and none when nothing was lost.
    Settled { copies: Vec<String> },
    /// It is forgotten, or its text is.
    Forgotten,
    /// It is not taken, and why.
    Refused(String),
}

impl Took {
    fn copies(&self) -> &[String] {
        match self {
            Took::Settled { copies } => copies,
            _ => &[],
        }
    }
}

/// What [`WritableStore::take_forgets`] did.
#[derive(Clone, Debug, Default)]
pub struct Forgotten {
    /// The memories forgotten here now, whether the store had them or not.
    pub ids: Vec<String>,
    /// Why each of the rest was not taken.
    pub refused: Vec<String>,
    /// What is held back for the owner to allow ([`super::brake`]).
    pub held_back: HeldBack,
    /// What the owner allowed and still covers, each memory as it stands now
    /// that these are taken.
    pub allowed: Shown,
    /// Is nothing left in the store's files of what was erased? False while
    /// another connection keeps the freed pages, which the next forget
    /// clears, and in an exchange, which clears them at its end. A memory
    /// nobody forgot can still stand at a forgotten text:
    /// that is not erased yet, and not counted here.
    pub cleared: bool,
}

/// What [`WritableStore::take_memories`] did.
#[derive(Clone, Debug, Default)]
pub struct Received {
    /// What became of each memory, in the order they were sent.
    pub memories: Vec<Took>,
    /// What the refused ones would have taken from the memories here, for the
    /// owner to allow.
    pub held_back: Shown,
    /// The memories of which the project that came with them could not be
    /// read, and why. They were taken all the same, new ones into a project
    /// for what is from there.
    pub no_project: BTreeMap<String, String>,
    /// As [`Forgotten::cleared`], of what was erased with them.
    pub cleared: bool,
}

/// Why one memory was not taken, or why nothing more can be.
pub(super) enum Stop {
    Refused(String),
    /// More would go than other devices may take.
    Held(Past),
    Failed(RecordWriteError),
}

impl From<WriteError> for Stop {
    fn from(e: WriteError) -> Self {
        Stop::Failed(e.into())
    }
}

impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Stop::Failed(e.into())
    }
}

impl From<Fault> for Stop {
    fn from(e: Fault) -> Self {
        refused(e)
    }
}

/// Is `class` what SQLite raises where the disk or the file is at fault, or
/// SQLite is? A constraint that a record breaks is about the record.
fn is_of_the_store(class: &str) -> bool {
    [
        "DatabaseError",
        "InterfaceError",
        "InternalError",
        "MemoryError",
        "OperationalError",
    ]
    .contains(&class)
}

impl From<RecordWriteError> for Stop {
    /// A record this store's writers refuse is refused. The disk and the
    /// store failing are not about the record.
    fn from(e: RecordWriteError) -> Self {
        match e {
            e if is_newer(&e) => refused(NEWER),
            RecordWriteError::Raised { class, message }
                if class != "RuntimeError" && !is_of_the_store(class) =>
            {
                Stop::Refused(unicode::to_string(&message).unwrap_or_else(|| class.to_owned()))
            }
            RecordWriteError::Write(WriteError::Refused { class, text })
                if !is_of_the_store(class) =>
            {
                Stop::Refused(text.unwrap_or_else(|| class.to_owned()))
            }
            other => Stop::Failed(other),
        }
    }
}

pub(super) fn refused(why: impl ToString) -> Stop {
    Stop::Refused(why.to_string())
}

fn text(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(s)) => unicode::to_string(s),
        _ => None,
    }
}

fn paired_with(tx: &Transaction<'_>, from: Option<PublicKey>) -> Result<Devices, RecordWriteError> {
    let failed = |why| paired::raised("RuntimeError", why);
    let devices = paired::devices(tx.connection())?
        .ok_or_else(|| failed("this store is not paired with another device"))?;
    if from.is_some_and(|from| devices.named(from).is_none()) {
        return Err(failed("that device is not on the device list any more"));
    }
    Ok(devices)
}

/// A memory another device sent, read and checked against what was signed.
struct Theirs {
    record: Record,
    outside: Option<Outside>,
    rows: Rows,
    salt: Salt,
    content: PyValue,
}

/// What it costs to read a memory, as that many versions.
const A_MEMORY: usize = 20;

/// The held copies of one text that are settled with what was done to it
/// since. No more are made of one edit than where its devices settled apart.
const MOST_COPIES: usize = 8;

/// How many of them are looked at for those.
const MOST_LOOKED_AT: usize = 64;

/// How `content` is filed: its state, whether or not it is removed or
/// labelled as outside input.
fn filed(content: &PyValue) -> Option<String> {
    let less = with_field(&apart(content).1, "removed", PyValue::None);
    json::canonical_payload(&with_field(&less, "outside", PyValue::None)).ok()
}

/// Does one of the memories `from`, which a copy with `content` was split
/// off, stand at that text here? Then it is this store's own, whatever the
/// limits are now: refused, it would be gone when the memory moves on.
fn stands_here(
    conn: &Connection,
    brake: &mut Brake,
    from: &[String],
    content: &PyValue,
) -> Result<Own, Stop> {
    let mut found = Own::Nothing;
    let body = text(content.get("body"));
    for origin in from {
        // Few say the same, and all versions of those that do are read.
        if paired::body_of(conn, origin)? != body {
            continue;
        }
        if !brake.reads(A_MEMORY) {
            return Err(refused(TOO_MUCH));
        }
        read_versions(conn, brake, origin, 0)?;
        let Some(Ok(held)) = held(conn, origin)? else {
            continue;
        };
        let own = content::of(&held.record, held.outside.as_ref());
        if digest(&own)? != digest(content)? {
            continue;
        }
        let all = |of: &PyValue| json::canonical_payload(of).ok();
        if all(&own) == all(content) {
            return Ok(Own::All);
        }
        if filed(&own) == filed(content) {
            found = Own::Filed;
        } else if found == Own::Nothing {
            found = Own::Text;
        }
    }
    Ok(found)
}

/// Why a memory that would erase something here is not taken today.
const PAST_THE_DAY: &str = "with it something here would be erased, and other devices took as \
                            much today as they may; its owner can allow it";

/// Why it is not taken on any day.
const WAITS: &str = "with it something here would be erased that waits for its owner's word";

fn brake_of(tx: &mut Transaction<'_>, terms: Terms<'_>) -> Result<Brake, RecordWriteError> {
    let now = tx.log_now()?;
    Brake::read(
        tx.connection(),
        &now,
        terms.limits.max_forgotten,
        terms.allowed,
    )
}

/// Why it is not taken with this message.
const TOO_MUCH: &str = "too much goes with the memories that came with it; another exchange \
                        can take it";

/// The same of a forget.
const TOO_MUCH_FORGOTTEN: &str = "too much goes with the forgets that came with it; another \
                                  exchange can take it";

/// One more look for what goes with the forgotten `ids`, or a device could
/// have as many as the memories it sends made and undone. All versions are
/// read of each memory that they were split off.
fn look(conn: &Connection, brake: &mut Brake, ids: &[String]) -> Result<(), Stop> {
    if !brake.pass() {
        return Err(refused(TOO_MUCH));
    }
    for memory in paired::sources_of(conn, &paired::copies_of(conn, ids)?)? {
        read_versions(conn, brake, &memory, 0)?;
    }
    Ok(())
}

fn count_versions(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    let held: i64 = conn
        .prepare_cached("SELECT count(*) FROM versions WHERE memory_id = ?")?
        .query_row([id], |row| row.get(0))?;
    Ok(usize::try_from(held).unwrap_or(usize::MAX))
}

/// Before all versions of the memory `id` are read, of which `came` are in the
/// message. A few bytes for each of many long ones, or many times for one,
/// would hold the store up for minutes.
fn read_versions(conn: &Connection, brake: &mut Brake, id: &str, came: usize) -> Result<(), Stop> {
    let held = count_versions(conn, id)?;
    if brake.reads(held.saturating_sub(came)) {
        Ok(())
    } else {
        Err(refused(TOO_MUCH))
    }
}

/// The losses that `gone`, the forgotten texts that the memories `ids` stand
/// at, make when they move on from them. Whoever edits one, and also its
/// owner, does that.
fn pending(
    conn: &Connection,
    brake: &mut Brake,
    ids: &[&String],
    gone: &[String],
) -> Result<Losses, Stop> {
    if gone.is_empty() {
        return Ok(Losses::default());
    }
    look(conn, brake, gone)?;
    let mut losses = reached(conn, gone, None)?;
    for id in ids {
        losses.raise(id);
    }
    Ok(losses)
}

/// Erase the texts `gone` that the memory `id` moved on from, and what goes
/// with them, where it may. What the store lost, and that counts.
///
/// `stood` are the forgotten texts it stood at when the message came. Whoever
/// forgot one, that the memory loses it was counted, or was its owner's doing
/// here, when it came to be so, and what goes with it went then. Nothing
/// counts of a memory that is new with the message either (`had`).
fn erase_moved(
    tx: &mut Transaction<'_>,
    brake: &mut Brake,
    id: &str,
    gone: &[String],
    (had, stood): (bool, &[String]),
    terms: Terms<'_>,
) -> Result<Losses, Stop> {
    if gone.is_empty() {
        return Ok(Losses::default());
    }
    look(tx.connection(), brake, gone)?;
    if gone.iter().all(|text| stood.contains(text)) {
        let from = BTreeSet::from([id.to_owned()]);
        let mut losses = reached(tx.connection(), gone, Some(&from))?;
        losses.remove(id);
        brake.may(&losses).map_err(Stop::Held)?;
        let mut losses = erase(tx, gone, &from, terms.session)?.1;
        losses.remove(id);
        return Ok(losses);
    }
    let own = |losses: &mut Losses| {
        if had {
            losses.raise(id);
        } else {
            losses.remove(id);
        }
    };
    // Before the pass over the log, which would be undone.
    let mut losses = reached(tx.connection(), gone, None)?;
    own(&mut losses);
    brake.may(&losses).map_err(Stop::Held)?;
    let mut losses = erase_all(tx, gone, None, terms.session)?;
    own(&mut losses);
    Ok(losses)
}

/// Erase what goes with the forgotten texts `gone`, which the store learns
/// now, or with those of its memories that are among `only`. A memory that
/// brings one waits where something of a newer build would go with it: once it
/// is taken, nothing asks for that again.
fn erase_all(
    tx: &mut Transaction<'_>,
    gone: &[String],
    only: Option<&BTreeSet<String>>,
    session: Option<&str>,
) -> Result<Losses, Stop> {
    match tx.scope(|tx| forget_again(tx, gone, only, session)) {
        Ok(done) => Ok(done.losses),
        Err(e) if is_newer(&e) => Err(refused(NEWER)),
        Err(e) => Err(e.into()),
    }
}

/// Read `sent`, down to what a forget leaves of it: None when that is
/// nothing.
fn read(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    id: &str,
    sent: &PyValue,
    terms: Terms<'_>,
    brake: &mut Brake,
    losses: &mut Losses,
) -> Result<Option<Theirs>, Stop> {
    let Some(PyValue::List(versions)) = sent.get("versions") else {
        return Err(refused("it came without its versions"));
    };
    if versions.len() > MOST_VERSIONS {
        return Err(refused(format!("it has {} versions", versions.len())));
    }
    let rows = versions
        .iter()
        .map(|row| Row::read(devices, row))
        .collect::<Result<Vec<_>, _>>()
        .map_err(refused)?;
    let rows = Rows::of(id, rows).map_err(refused)?;
    let history = rows.history();
    let forgotten = forgotten_of(tx.connection(), history.origins().chain([id]))?;
    if is_taken(history, &forgotten) {
        // A copy this store had not heard of goes with its memory, and the
        // other devices hear of it from here.
        if !forgotten.contains(id) {
            let ids = [id.to_owned()];
            look(tx.connection(), brake, &ids)?;
            let would = reached(tx.connection(), &ids, None)?;
            brake.may(&would).map_err(Stop::Held)?;
            losses.extend(&forget_again(tx, &ids, None, terms.session)?.losses);
        }
        return Ok(None);
    }
    let (Some(salt), Some(content)) = (
        text(sent.get("salt")).and_then(|hex| Salt::from_hex(&hex)),
        sent.get("content"),
    ) else {
        return Err(refused("it came without its text"));
    };
    if !rows.is_text(salt, content) {
        return Err(refused("its text is not the one that was signed"));
    }
    let (record, outside) = content::read(id, content).map_err(refused)?;
    let own = stands_here(tx.connection(), brake, history.split_from(), content)?;
    if let Err(why) = check_arrival(&record, outside.as_ref(), terms.limits, own) {
        // One that is here with that text can come for what stands beside
        // it, or as one that was removed, whatever the limits are now.
        let own = stands_here(tx.connection(), brake, &[id.to_owned()], content)?;
        // Nor is a scope that it has here already, or that a device put to
        // those which this one gave it.
        let has = match held(tx.connection(), id)? {
            Some(Ok(held)) => held.record.fields().scopes.len(),
            _ => return Err(why),
        };
        let has = i64::try_from(has).unwrap_or(i64::MAX);
        let mut limits = terms.limits;
        if limits.max_scopes > 0 {
            let most = if own == Own::Nothing {
                has
            } else {
                MOST_SCOPES
            };
            limits.max_scopes = limits.max_scopes.max(most);
        }
        check_arrival(&record, outside.as_ref(), limits, own)?;
    }
    Ok(Some(Theirs {
        record,
        outside,
        rows,
        salt,
        content: content.clone(),
    }))
}

/// This store's side: the memory as it stands, its versions with one for
/// any edit that had none, and the salts of the texts it has.
pub(super) struct Ours {
    held: Held,
    pub(super) rows: Rows,
    pub(super) salts: BTreeMap<String, Salt>,
    content: PyValue,
}

fn ours(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    session: Option<&str>,
) -> Result<Option<Ours>, Stop> {
    ours_knowing(tx, key, id, None, session)
}

/// The same where its text is `known` to have been removed or restored so
/// often ([`next`]).
fn ours_knowing(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    known: Option<u32>,
    session: Option<&str>,
) -> Result<Option<Ours>, Stop> {
    let Some(held) = held(tx.connection(), id)? else {
        return Ok(None);
    };
    let held = held.map_err(|why| refused(format!("this device's own versions of it: {why}")))?;
    let unknown = super::fold::unknown_record_fields(tx.connection(), &PyValue::str(id))?;
    if !unknown.is_empty() {
        return Err(refused(NEWER));
    }
    let content = content::of(&held.record, held.outside.as_ref());
    let (mut rows, mut salts) = match &held.kept {
        Some(kept) => (Some(kept.rows.clone()), kept.salts.clone()),
        None => (None, BTreeMap::new()),
    };
    if let Some((row, salt)) = next(
        tx.connection(),
        key,
        id,
        held.kept.as_ref(),
        &content,
        known,
    )
    .map_err(refused)?
    {
        let said = Said::of(tx, Some(id))?;
        if let Some(why) = said.is_altered(tx.connection(), &held.record)? {
            return Err(refused(why));
        }
        paired::put(tx, "version", &row.row(Some(salt)), session)?;
        // One that its owner restored since the last exchange. What a sync
        // restores is listed by whoever does it.
        let was = held.kept.as_ref().map(|kept| kept.rows.history().changes());
        if known.is_none() && was.is_some_and(|was| was % 2 == 1) && !held.record.is_removed() {
            list_restored(tx, &[id.to_owned()], session)?;
        }
        salts.insert(row.version().id.clone(), salt);
        let earlier: Vec<Row> = rows.iter().flat_map(Rows::rows).cloned().collect();
        rows = Some(Rows::of(id, earlier.into_iter().chain([row])).map_err(refused)?);
    }
    let rows = rows.ok_or_else(|| refused("no version of it was made"))?;
    Ok(Some(Ours {
        held,
        rows,
        salts,
        content,
    }))
}

/// The memory `id` as it stands here, where it has no version and says just
/// what `content` does.
fn unsigned(
    tx: &Transaction<'_>,
    id: &str,
    content: &PyValue,
) -> Result<Option<Record>, RecordWriteError> {
    let Some(Ok(held)) = held(tx.connection(), id)? else {
        return Ok(None);
    };
    let here = content::of(&held.record, held.outside.as_ref());
    let is_same = json::canonical_payload(&here)
        .is_ok_and(|here| Ok(here) == json::canonical_payload(content));
    Ok((held.kept.is_none() && is_same).then_some(held.record))
}

/// What two sides compare: the text apart from its state, which has all that
/// two devices give one edit apart.
fn digest(content: &PyValue) -> Result<[u8; 32], Stop> {
    let text = json::canonical_payload(&apart(content).0);
    let text = text.map_err(|_| refused("its text is not JSON"))?;
    Ok(Sha256::digest(text.as_bytes()).into())
}

/// `new` with what this device alone knows of the memory it replaces. The
/// checks against this device's files stay only with the text and the
/// claims they were made for.
fn with_local(mut new: Record, old: &Record) -> Record {
    let was = old.fields();
    let fields = match &mut new {
        Record::Active(memory) => &mut memory.fields,
        Record::Removed(dead, _) => &mut dead.fields,
    };
    fields.origin.clone_from(&was.origin);
    let writer = |a: &Option<crate::records::Actor>| {
        a.as_ref()
            .map(|a| (a.client.clone(), a.model.clone()))
            .unwrap_or_default()
    };
    if writer(&fields.actor) == writer(&was.actor) {
        fields.actor.clone_from(&was.actor);
    }
    if fields.body == was.body && fields.claims == was.claims {
        fields.last_verified_at = was.last_verified_at;
        fields.verified_paths.clone_from(&was.verified_paths);
        fields.verified_commits.clone_from(&was.verified_commits);
        fields.verified_versions.clone_from(&was.verified_versions);
        fields
            .verified_absent_paths
            .clone_from(&was.verified_absent_paths);
        fields
            .verified_path_targets
            .clone_from(&was.verified_path_targets);
        fields
            .verified_absent_path_targets
            .clone_from(&was.verified_absent_path_targets);
        fields.verified_head.clone_from(&was.verified_head);
    }
    new
}

/// Write `record` under its id in place of `old`, and its outside-input
/// label with it. A link to a forgotten memory is left out: its note could
/// quote it. So is one to itself, which no record may have. Whether the text
/// is written as it was signed: when it is not, the memory gets a version
/// that says so ([`unlinked_version`]).
fn write(
    tx: &mut Transaction<'_>,
    id: &str,
    mut record: Record,
    outside: Option<&Outside>,
    old: Option<&Record>,
    label: &str,
    session: Option<&str>,
) -> Result<bool, Stop> {
    let links = match &mut record {
        Record::Active(memory) => &mut memory.links,
        Record::Removed(_, links) => links,
    };
    let targets: Vec<String> = links
        .iter()
        .filter_map(|l| unicode::to_string(&l.target_id))
        .collect();
    let gone = forgotten_of(tx.connection(), targets.iter().map(String::as_str))?;
    let sent = links.len();
    // A copy has the id of an edit, which the text could name.
    links.retain(|l| {
        unicode::to_string(&l.target_id).is_some_and(|t| t != id && !gone.contains(&t))
    });
    let as_signed = links.len() == sent;

    let label = PyValue::str(label);
    let (corroborations, last_corroborated) = match old {
        Some(old) => corroborated(tx.connection(), id, old.is_removed())?,
        None => ("0".to_owned(), None),
    };
    if let (Record::Active(memory), Some(_)) = (&mut record, old) {
        memory.corroborations.clone_from(&corroborations);
        memory.last_corroborated = last_corroborated;
    }
    match (&record, old.map(Record::is_removed)) {
        (Record::Active(_), Some(true)) => tx.delete_tombstone(id, session)?,
        (Record::Removed(..), Some(false)) => {
            let gone = paired::dict(vec![("id", PyValue::str(id))]);
            tx.mutate("memory_delete", &gone, session)?;
        }
        _ => {}
    }
    match &record {
        Record::Active(memory) => {
            let put = Put {
                provenance: Some(&label),
                session,
                ..Put::default()
            };
            tx.put_memory(memory, put)?;
            // As a restore here does.
            if old.is_some_and(Record::is_removed) {
                let ring = tx.store_mut().ring();
                relink(tx, &ring, Relink::default(), id, session)?;
                tx.name_returned(id, id, session);
            }
        }
        Record::Removed(dead, links) => {
            let links = PyValue::List(links.iter().map(|l| l.dump(false)).collect());
            let args = PutTombstone {
                provenance: Some(&label),
                links: Some(&links),
                corroborations: Some(&PyValue::Int(corroborations)),
                last_corroborated,
                session,
                ..PutTombstone::default()
            };
            tx.put_tombstone(dead, args)?;
        }
    }

    let stands = outside_labels(tx.connection(), Some(id))?.remove(id);
    if stands.as_ref() == outside {
        return Ok(as_signed);
    }
    let strings = |of: Vec<PyStr>| PyValue::List(of.into_iter().map(PyValue::Str).collect());
    let (kind, event) = match outside {
        Some(outside) => (
            "outside_input",
            vec![
                ("door", PyValue::str("sync")),
                ("id", PyValue::str(id)),
                (
                    "owner_lines",
                    strings(outside.owner_lines.iter().cloned().collect()),
                ),
                ("tools", strings(outside.tools.clone())),
            ],
        ),
        None => ("outside_confirmed", vec![("id", PyValue::str(id))]),
    };
    let logged = session.map(unicode::cps);
    tx.append_at(
        &unicode::cps(kind),
        &paired::dict(event),
        logged.as_deref(),
        None,
    )?;
    Ok(as_signed)
}

/// How often `id` was corroborated on this device, and when last.
fn corroborated(
    conn: &Connection,
    id: &str,
    removed: bool,
) -> Result<(String, Option<DateTime>), Stop> {
    let table = if removed { "tombstones" } else { "memories" };
    let sql =
        format!("SELECT CAST(corroborations AS TEXT), last_corroborated FROM {table} WHERE id = ?");
    let (count, last): (String, Option<String>) =
        conn.query_row(&sql, [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let last = last.and_then(|at| DateTime::from_isoformat(&unicode::cps(&at)).ok());
    Ok((count, last))
}

/// Keep `rows`, each with its salt where the store has one.
fn keep_rows(
    tx: &mut Transaction<'_>,
    rows: &Rows,
    salts: &BTreeMap<String, Salt>,
    known: Option<(&Rows, &BTreeMap<String, Salt>)>,
    session: Option<&str>,
) -> Result<(), Stop> {
    for row in rows.rows() {
        let id = &row.version().id;
        let salt = salts.get(id).copied();
        let as_kept = known.is_some_and(|(rows, salts)| {
            rows.history().holds(id) && salts.contains_key(id) == salt.is_some()
        });
        if !as_kept {
            paired::put(tx, "version", &row.row(salt), session)?;
        }
    }
    Ok(())
}

/// `copy` is in the project its memory is in.
fn home_with(
    tx: &mut Transaction<'_>,
    copy: &str,
    memory: &str,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let home = |tx: &Transaction<'_>, id: &str| {
        let of = [(unicode::cps("record_id"), PyValue::str(id))];
        super::membership::membership_rows(tx.connection(), "homes", Some(&of), None, &[])
    };
    if !home(tx, copy)?.is_empty() {
        return Ok(());
    }
    for row in home(tx, memory)? {
        let row = with_field(&row, "record_id", PyValue::str(copy));
        paired::put(tx, "home", &row, session)?;
    }
    Ok(())
}

/// List `copy` and the memory it was split off as a conflict, once, while
/// both are in force.
fn list_pair(
    tx: &mut Transaction<'_>,
    memory: &str,
    copy: &str,
    session: Option<&str>,
) -> Result<(), Stop> {
    let (a, b) = (unicode::cps(memory), unicode::cps(copy));
    let pair = pair_id(&a, &b).map_err(|e| refused(e.name()))?;
    let listed = tx
        .connection()
        .prepare_cached("SELECT 1 FROM conflicts WHERE id = ?")?
        .exists([&pair])?;
    if listed {
        return Ok(());
    }
    let summary = |id: &str| paired::summary_of(tx.connection(), id);
    let (Some(summary_a), Some(summary_b)) = (summary(memory)?, summary(copy)?) else {
        return Ok(());
    };
    let conflict = ConflictCandidate {
        id: unicode::cps(&pair),
        summary_a,
        summary_b,
        a_id: a,
        b_id: b,
        similarity: 0.0,
        method: unicode::cps(METHOD),
        detector: unicode::cps(METHOD),
        created: unicode::cps(&tx.wall_now()?.isoformat()),
        status: unicode::cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    tx.put_conflict(&conflict.to_dict(), session)?;
    Ok(())
}

/// List the memory `id` with the one it was split off, if it was and both
/// are in force.
pub(super) fn list_with_source(
    tx: &mut Transaction<'_>,
    id: &str,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    match list_pairs(tx, id, &[], session) {
        Err(Stop::Failed(e)) => Err(e),
        // A pair that cannot be listed is no reason to stop.
        _ => Ok(()),
    }
}

/// List `id`, new to the store, with the memory it was split off and with
/// the `copies` split off it. Either may have come first.
fn list_pairs(
    tx: &mut Transaction<'_>,
    id: &str,
    copies: &[String],
    session: Option<&str>,
) -> Result<(), Stop> {
    if let Some(memory) = paired::split_from(tx.connection(), id)?.last() {
        home_with(tx, id, memory, session)?;
        list_pair(tx, memory, id, session)?;
    }
    for copy in copies {
        if copy != id
            && paired::split_from(tx.connection(), copy)?
                .last()
                .map(String::as_str)
                == Some(id)
        {
            home_with(tx, copy, id, session)?;
            list_pair(tx, id, copy, session)?;
        }
    }
    Ok(())
}

/// `record` under another id.
fn renamed(mut record: Record, id: &str) -> Record {
    match &mut record {
        Record::Active(Memory { fields, .. }) => fields.id = unicode::cps(id),
        Record::Removed(dead, _) => dead.fields.id = unicode::cps(id),
    }
    record
}

/// The memory that had the text of `split`, which lost only now.
fn kept_now(conn: &Connection, split: &Split) -> rusqlite::Result<Option<String>> {
    for lost in split.lost.iter().filter(|lost| !lost.before) {
        for id in &lost.kept_in {
            if is_held(conn, id)? {
                return Ok(Some(id.clone()));
            }
        }
    }
    Ok(None)
}

/// Keep the text that does not stand as a memory of its own.
fn split_off(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    (text, copy): (Whose, &History),
    ours: &Ours,
    theirs: &Theirs,
    session: Option<&str>,
) -> Result<String, Stop> {
    let id = copy.memory_id();
    let mine = text == Whose::Ours;
    let (record, outside, rows, salt) = if mine {
        let said = ours.rows.history().said_by(ours.rows.history().head());
        let salt = ours.salts.get(said).copied();
        (&ours.held.record, &ours.held.outside, &ours.rows, salt)
    } else {
        (
            &theirs.record,
            &theirs.outside,
            &theirs.rows,
            Some(theirs.salt),
        )
    };
    let label = if mine {
        label_of(tx, ours.rows.history().memory_id(), &ours.held.record)?
    } else {
        SYNCED.to_owned()
    };
    let record = renamed(record.clone(), id);
    let as_signed = write(tx, id, record, outside.as_ref(), None, &label, session)?;
    let rows = rows.split_off(copy, key).map_err(refused)?;
    let salts = salt
        .filter(|_| as_signed)
        .map(|salt| (copy.head().to_owned(), salt))
        .into_iter()
        .collect();
    keep_rows(tx, &rows, &salts, None, session)?;
    if !as_signed {
        unlinked_version(tx, key, id, None, session)?;
    }
    Ok(id.to_owned())
}

/// The provenance label of the memory `id`, which `is` as it stands. Another
/// one in the file than in the log is nobody's word, and is not signed for.
fn label_of(tx: &mut Transaction<'_>, id: &str, is: &Record) -> Result<String, Stop> {
    let is_removed = is.is_removed();
    let table = if is_removed { "tombstones" } else { "memories" };
    let sql = format!("SELECT provenance FROM {table} WHERE id = ?");
    let label: String = tx.connection().query_row(&sql, [id], |r| r.get(0))?;
    let logged = Said::of(tx, Some(id))?.label(tx.connection(), id, is_removed)?;
    Ok(match logged {
        Some(logged) if logged == label => label,
        _ => SYNCED.to_owned(),
    })
}

/// A memory to take.
enum Came<'a> {
    /// As another device sent it.
    Sent(&'a PyValue),
    /// What a copy of it would be now, that a held one is settled with.
    Copy(Box<Now>),
}

/// Each memory that changed, with its versions that are new here.
type News = Vec<(String, BTreeSet<String>)>;

/// What became of a memory that came.
struct Taken {
    took: Took,
    /// Its versions that are new here.
    new: BTreeSet<String>,
    /// The held copies of a text of it, as each would be made now.
    copies: Vec<Now>,
    /// The memories held that keep a text of it, whoever made them.
    keep: Vec<String>,
}

/// A copy as it would be made now ([`copies_now`]), and the last that is
/// known to have been done to its text ([`Split::last`]).
struct Now {
    copy: Theirs,
    last: u32,
    /// Was the text filed otherwise since, and not in the copy that is held?
    is_refiled: bool,
}

/// What became of the memory `id`, which `came`. The salt of a text is kept
/// only with the text as it was signed.
fn take(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    key: &DeviceKey,
    (id, came): (&str, Came<'_>),
    terms: Terms<'_>,
    brake: &mut Brake,
    losses: &mut Losses,
) -> Result<Taken, Stop> {
    let session = terms.session;
    let sent = match came {
        Came::Sent(sent) => sent,
        Came::Copy(now) => return take_copy(tx, key, id, *now, brake, terms),
    };
    let Some(theirs) = read(tx, devices, id, sent, terms, brake, losses)? else {
        return Ok(Taken {
            took: Took::Forgotten,
            new: BTreeSet::new(),
            copies: Vec::new(),
            keep: Vec::new(),
        });
    };
    let history = theirs.rows.history();
    let their_said = history.said_by(history.head()).to_owned();
    let (ours, old) = match ours(tx, key, id, session) {
        // Nothing shows that what it says here is this device's own, but it
        // is what they signed.
        Err(Stop::Refused(why)) => match unsigned(tx, id, &theirs.content)? {
            Some(old) => (None, Some(old)),
            None => return Err(Stop::Refused(why)),
        },
        ours => (ours?, None),
    };
    if let Some(ours) = ours {
        return join(tx, key, id, (ours, theirs), brake, terms);
    }
    let new = history.versions().map(|v| v.id.clone()).collect();
    let (mut record, outside, old) = (theirs.record, theirs.outside, old.as_ref());
    if let Some(old) = old {
        record = with_local(record, old);
    }
    let as_signed = write(tx, id, record, outside.as_ref(), old, SYNCED, session)?;
    let salt = as_signed.then_some((their_said, theirs.salt));
    keep_rows(tx, &theirs.rows, &salt.into_iter().collect(), None, session)?;
    if !as_signed {
        unlinked_version(tx, key, id, None, session)?;
    }
    Ok(Taken {
        took: Took::Stored,
        new,
        copies: Vec::new(),
        keep: Vec::new(),
    })
}

/// Settle the held copy `id` with `now`, what it would be if it were made
/// now: its text could have been removed or restored since, or labelled as
/// outside input. One that says something else by now stays as it is.
fn take_copy(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    now: Now,
    brake: &mut Brake,
    terms: Terms<'_>,
) -> Result<Taken, Stop> {
    let session = terms.session;
    let Now {
        copy: now,
        last,
        is_refiled,
    } = now;
    let Some(ours) = ours(tx, key, id, session)? else {
        return Err(refused("no copy of it is held"));
    };
    let (history, made) = (ours.rows.history(), now.rows.history());
    // An edit made here got its version just now, so the copy moved on.
    let kept = ours.held.kept.as_ref();
    let was = kept.map(|kept| kept.rows.history().head());
    let mut taken = Taken {
        took: Took::Known,
        new: BTreeSet::new(),
        copies: Vec::new(),
        keep: Vec::new(),
    };
    if was != Some(history.head()) {
        taken.new.insert(history.head().to_owned());
    }
    let is = (history, &ours.held.outside);
    if is_later(id, (made, last, &now.outside, is_refiled), is) {
        // The last change alone, where the copy knew all before it.
        if !history.holds(made.head()) {
            taken = join(tx, key, id, (ours, now), brake, terms)?;
        }
        taken.new.extend(do_last(tx, key, id, last, session)?);
    }
    Ok(taken)
}

/// Settle the memory `id` as it stands here with `theirs`, another device's
/// or what a copy would be.
fn join(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    (ours, theirs): (Ours, Theirs),
    brake: &mut Brake,
    terms: Terms<'_>,
) -> Result<Taken, Stop> {
    let session = terms.session;
    let history = theirs.rows.history();
    let their_said = history.said_by(history.head()).to_owned();
    let versions = history.versions().map(|v| v.id.clone());
    let mut new: BTreeSet<String> = versions.collect();
    new.retain(|version| !ours.rows.history().holds(version));
    // An edit made here got its version just now, so the memory moved on.
    let was = ours.held.kept.as_ref().map(|kept| kept.rows.history());
    let head = ours.rows.history().head();
    if was.is_none_or(|was| was.head() != head) {
        new.insert(head.to_owned());
    }

    let sides = [
        (
            &ours.rows,
            &ours.content,
            &ours.held.record,
            &ours.held.outside,
        ),
        (
            &theirs.rows,
            &theirs.content,
            &theirs.record,
            &theirs.outside,
        ),
    ];
    let mut read = Vec::with_capacity(2);
    for (rows, content, record, outside) in sides {
        read.push(Side {
            history: rows.history(),
            text: digest(content)?,
            removed: record.is_removed(),
            outside: outside.is_some(),
        });
    }
    let asked = asked(ours.rows.history(), theirs.rows.history());
    let forgotten = forgotten_of(tx.connection(), asked.iter().map(String::as_str))?;
    let merged = merge(&read[0], &read[1], &forgotten).map_err(refused)?;
    let same = json::canonical_payload(&ours.content).ok()
        == json::canonical_payload(&theirs.content).ok();
    let same_head = ours.rows.history() == &merged.history;
    let rows = ours
        .rows
        .settled(&theirs.rows, &merged.history, key)
        .map_err(refused)?;

    // The copy is written from what stands now, so before it is replaced.
    let mut copies = Vec::new();
    let mut now = Vec::new();
    let mut keep = Vec::new();
    if let Some(split) = &merged.split {
        for id in split.kept_in().into_iter().take(MOST_LOOKED_AT) {
            if is_held(tx.connection(), id)? {
                keep.push(id.to_owned());
            }
        }
        let conn = tx.connection();
        let kept = |id: &str| Ok::<_, Stop>(is_held(conn, id)? || is_forgotten(conn, id)?);
        for copy in split.copies(kept)? {
            let of = (split.text, &copy);
            let id = split_off(tx, key, of, &ours, &theirs, session)?;
            do_last(tx, key, &id, split.last(), session)?;
            copies.push(id);
        }
        now = copies_now(tx, key, (split, &copies), (&ours, &theirs), brake)?;
        if copies.is_empty() {
            copies.extend(kept_now(tx.connection(), split)?);
        }
    }
    let mut as_signed = true;
    if merged.text == Whose::Theirs && !same {
        let old = &ours.held.record;
        let taken = with_local(theirs.record.clone(), old);
        // Who removed or restored it did not write it. The words show that,
        // and the ids do not: a device can sign others under one that is
        // known. Nor is it this device's word where another one confirmed what
        // came from outside, or some lines of it.
        let is_confirmed = match (&ours.held.outside, &theirs.outside) {
            (None, _) => false,
            (Some(own), Some(other)) => !other.owner_lines.is_subset(&own.owner_lines),
            // It had not heard of that where the label is put back.
            (Some(_), None) => !merged.restate.outside,
        };
        let is_filed = filed(&ours.content) == filed(&theirs.content);
        let label = match read[0].text == read[1].text && is_filed && !is_confirmed {
            true => label_of(tx, id, old)?,
            false => SYNCED.to_owned(),
        };
        as_signed = write(
            tx,
            id,
            taken,
            theirs.outside.as_ref(),
            Some(old),
            &label,
            session,
        )?;
    }
    // Their salt is of no use where their text does not stand, and this
    // store may have erased it with a text it was to forget.
    let mut salts = ours.salts.clone();
    if !as_signed {
        salts.remove(&their_said);
    } else if merged.text == Whose::Theirs {
        salts.entry(their_said).or_insert(theirs.salt);
    }
    keep_rows(tx, &rows, &salts, Some((&ours.rows, &ours.salts)), session)?;
    if !as_signed {
        unlinked_version(tx, key, id, None, session)?;
    }
    let filed = match merged.is_filed_apart {
        true => filed_as_both(
            tx.connection(),
            id,
            &ours,
            &theirs,
            merged.text,
            terms.limits,
        )?,
        false => None,
    };
    if merged.restate != Restate::default() || filed.is_some() {
        let (stands, loser) = match merged.text {
            Whose::Ours => (ours.held.outside, theirs.outside),
            Whose::Theirs => (theirs.outside, ours.held.outside),
        };
        let mut says = merged.restate;
        // A link's note can be from outside as well as a text.
        says.outside |= filed.is_some() && loser.is_some() && stands.is_none();
        let said = (says, loser, filed);
        new.extend(restate(tx, key, id, said, session)?);
    }
    for copy in &copies {
        home_with(tx, copy, id, session)?;
        list_pair(tx, id, copy, session)?;
    }
    let settled = merged.history.head() != ours.rows.history().head()
        && merged.history.head() != theirs.rows.history().head();
    let took = if settled || !copies.is_empty() {
        Took::Settled { copies }
    } else if same_head || merged.text == Whose::Ours {
        Took::Known
    } else {
        Took::Stored
    };
    Ok(Taken {
        took,
        new,
        copies: now,
        keep,
    })
}

/// Remove the copy `id` or take it back, where that was done last to its text,
/// the `last`th time, and it does not say so. The version made for that.
fn do_last(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    last: u32,
    session: Option<&str>,
) -> Result<Option<String>, Stop> {
    let Some(old) = held(tx.connection(), id)? else {
        return Ok(None);
    };
    let old = old.map_err(|why| refused(format!("this device's own versions of it: {why}")))?;
    let known = old.kept.as_ref().map(|kept| kept.rows.history().changes());
    let is_removed = last % 2 == 1;
    if old.record.is_removed() == is_removed || known.is_none_or(|known| known >= last) {
        return Ok(None);
    }
    let record = match old.record.clone() {
        Record::Active(memory) => removed_now(tx, memory)?,
        Record::Removed(dead, links) => Record::Active(Memory {
            fields: dead.fields,
            links,
            corroborations: "0".to_owned(),
            last_corroborated: None,
        }),
    };
    let (outside, was) = (old.outside.as_ref(), Some(&old.record));
    let label = label_of(tx, id, &old.record)?;
    write(tx, id, record, outside, was, &label, session)?;
    let made = ours_knowing(tx, key, id, Some(last), session)?;
    Ok(made.map(|made| made.rows.history().head().to_owned()))
}

/// `memory` as this device removes it for another one.
fn removed_now(tx: &mut Transaction<'_>, memory: Memory) -> Result<Record, Stop> {
    let dead = Tombstone {
        fields: memory.fields,
        removed: tx.wall_now()?,
        removed_reason: unicode::cps(REMOVED),
        removed_session: None,
    };
    Ok(Record::Removed(dead, memory.links))
}

/// The memory `id`, whose `text` is to stand, as it is once it is filed as
/// both devices did it ([`filing::both`]). None where that is how it stands,
/// or where no device would take it so.
fn filed_as_both(
    conn: &Connection,
    id: &str,
    ours: &Ours,
    theirs: &Theirs,
    text: Whose,
    limits: Limits,
) -> Result<Option<Record>, Stop> {
    // As this build writes both, whatever order the keys came in.
    let came = content::of(&theirs.record, theirs.outside.as_ref());
    let (stands, other) = match text {
        Whose::Ours => (&ours.content, &came),
        Whose::Theirs => (&came, &ours.content),
    };
    let labels = [None, ours.held.outside.as_ref(), theirs.outside.as_ref()];
    let sides = [&ours.content, &came];
    let was = tracked::came_from(conn, id, (ours, &theirs.rows, sides), &labels)?;
    // What the two did together can be no memory: it has no scope left, or
    // too much. Then the side that was filed later is right.
    for of in [Of::Both, Of::BothScopes, Of::Later] {
        let filed = filing::both(was.as_ref(), stands, other, of);
        if filed == *stands {
            return Ok(None);
        }
        if let Ok((record, _)) = content::read(id, &filed) {
            if check_arrival(&record, None, limits, Own::Text).is_ok() {
                return Ok(Some(record));
            }
        }
    }
    Ok(None)
}

/// Say of the memory `id` what neither device does ([`Restate`]), and file it
/// so where that is given. The version that says it.
fn restate(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    (restate, outside, filed): (Restate, Option<Outside>, Option<Record>),
    session: Option<&str>,
) -> Result<Option<String>, Stop> {
    let Some(old) = held(tx.connection(), id)? else {
        return Ok(None);
    };
    let old = old.map_err(|why| refused(format!("this device's own versions of it: {why}")))?;
    let is_filed = filed.is_some();
    let record = match filed {
        Some(filed) => with_local(filed, &old.record),
        None => old.record.clone(),
    };
    let record = match record {
        Record::Active(memory) if restate.removed => removed_now(tx, memory)?,
        record => record,
    };
    let outside = match restate.outside {
        true => outside,
        false => old.outside.clone(),
    };
    let label = match is_filed {
        true => SYNCED.to_owned(),
        false => label_of(tx, id, &old.record)?,
    };
    write(
        tx,
        id,
        record,
        outside.as_ref(),
        Some(&old.record),
        &label,
        session,
    )?;
    let made = ours_knowing(tx, key, id, Some(0), session)?;
    Ok(made.map(|made| made.rows.history().head().to_owned()))
}

/// Does what the copy `id` would be, if it were `made` now, say more of its
/// text than the one that is held? Not where that says another text by now.
fn is_later(
    id: &str,
    (made, last, now, is_refiled): (&History, u32, &Option<Outside>, bool),
    (history, outside): (&History, &Option<Outside>),
) -> bool {
    let is_labelled = now.is_some() && outside.is_none();
    let is_later =
        last > history.changes() || (is_labelled || is_refiled) && !history.holds(made.head());
    is_later && history.text_id(history.head()) == id
}

/// The memories that keep the text of `split` here, but not those just `made`,
/// each as it would be made of that now, where that says more. Such a copy was
/// made of what the text was on some device: whoever removed it since, restored
/// it or labelled it as outside input had not heard of the copy, and the copy
/// not of that.
fn copies_now(
    tx: &Transaction<'_>,
    key: &DeviceKey,
    (split, made): (&Split, &[String]),
    (ours, theirs): (&Ours, &Theirs),
    brake: &mut Brake,
) -> Result<Vec<Now>, Stop> {
    let (record, outside, rows, salt, content) = match split.text {
        Whose::Ours => {
            let said = ours.rows.history().said_by(ours.rows.history().head());
            let salt = ours.salts.get(said).copied();
            let (held, rows) = (&ours.held, &ours.rows);
            (&held.record, &held.outside, rows, salt, &ours.content)
        }
        Whose::Theirs => (
            &theirs.record,
            &theirs.outside,
            &theirs.rows,
            Some(theirs.salt),
            &theirs.content,
        ),
    };
    let Some(salt) = salt else {
        return Ok(Vec::new());
    };
    // Was it filed otherwise since its words were written? The copy may not
    // have heard of that.
    let history = rows.history();
    let said = history.version(history.said_by(history.head()));
    let is_filed_since = said.is_some_and(|said| said.restates);
    let (mut out, mut looked_at) = (Vec::new(), 0);
    for id in split.kept_in() {
        let is_new = id == rows.history().memory_id() || made.iter().any(|made| made == id);
        if is_new || !is_held(tx.connection(), id)? {
            continue;
        }
        looked_at += 1;
        if looked_at > MOST_LOOKED_AT {
            break;
        }
        // One that no device would make is no reason to refuse the memory.
        let Ok(copy) = split.copy(id) else { continue };
        if !brake.reads(A_MEMORY) {
            return Err(refused(TOO_MUCH));
        }
        read_versions(tx.connection(), brake, id, 0)?;
        let mut is_refiled = false;
        if let Some(Ok(held)) = held(tx.connection(), id)? {
            let own = content::of(&held.record, held.outside.as_ref());
            is_refiled = is_filed_since && filed(&own) != filed(content);
            let now = (&copy, split.last(), outside, is_refiled);
            let kept = held.kept.as_ref().map(|kept| kept.rows.history());
            if kept.is_some_and(|kept| !is_later(id, now, (kept, &held.outside))) {
                continue;
            }
        }
        let Ok(rows) = rows.split_off(&copy, key) else {
            continue;
        };
        let copy = Theirs {
            record: renamed(record.clone(), id),
            outside: outside.clone(),
            rows,
            salt,
            content: content.clone(),
        };
        let last = split.last();
        out.push(Now {
            copy,
            last,
            is_refiled,
        });
    }
    Ok(out)
}

/// Those of `new` that one message may have taken. A forget has all versions
/// read of each memory that what it names was split off or is a version of,
/// once for the [`FORGET_BATCH`] that are taken together. Past what may be
/// read it is `refused`, and the next exchange brings it again. The first that
/// needs any is taken whatever it needs.
fn few_reads(
    conn: &Connection,
    brake: &mut Brake,
    new: &[Forget],
    refused: &mut Vec<String>,
) -> rusqlite::Result<Vec<Forget>> {
    let ids: Vec<&str> = new.iter().map(Forget::memory_id).collect();
    let mut reads = paired::read_for(conn, &ids)?;
    let mut long: BTreeMap<String, usize> = BTreeMap::new();
    let mut together = BTreeSet::new();
    let mut out = Vec::with_capacity(new.len());
    for forget in new {
        if out.len() % FORGET_BATCH == 0 {
            together.clear();
        }
        let mut more = reads.remove(forget.memory_id()).unwrap_or_default();
        more.retain(|memory| !together.contains(memory));
        let mut versions = 0;
        for memory in &more {
            if !long.contains_key(memory) {
                long.insert(memory.clone(), count_versions(conn, memory)?);
            }
            versions += long[memory];
        }
        if brake.reads_all(versions) {
            together.extend(more);
            out.push(forget.clone());
        } else {
            refused.push(format!("{}: {TOO_MUCH_FORGOTTEN}", forget.memory_id()));
        }
    }
    Ok(out)
}

/// Forget `new`, each with its row as it was signed, in one pass over the
/// log, or in halves when one of them cannot be. A memory with a field of a
/// newer build is named in `refused` and left as it was, its forget not kept
/// either, so it is asked for again. It holds up no other.
fn forget_each(
    tx: &mut Transaction<'_>,
    new: &[Forget],
    refused: &mut Vec<String>,
    session: Option<&str>,
) -> Result<(Vec<String>, Losses), RecordWriteError> {
    if new.is_empty() {
        return Ok(Default::default());
    }
    let ids: Vec<String> = new.iter().map(|f| f.memory_id().to_owned()).collect();
    let done = tx.scope(|tx| {
        for forget in new {
            paired::put(tx, "forget", &forget.row(), session)?;
        }
        forget_again(tx, &ids, None, session)
    });
    match done {
        Ok(done) => Ok((done.ids, done.losses)),
        Err(e) if !is_newer(&e) => Err(e),
        Err(_) if new.len() == 1 => {
            refused.push(format!("{}: {NEWER}", ids[0]));
            Ok(Default::default())
        }
        Err(_) => {
            let (some, others) = new.split_at(new.len() / 2);
            let (mut done, mut losses) = forget_each(tx, some, refused, session)?;
            let (more, theirs) = forget_each(tx, others, refused, session)?;
            done.extend(more);
            losses.extend(&theirs);
            Ok((done, losses))
        }
    }
}

/// Take the forgets `new` where no more goes than may, and otherwise those
/// of them that can be taken without the others. What the rest would take.
fn try_forgets(
    tx: &mut Transaction<'_>,
    new: &[Forget],
    brake: &mut Brake,
    terms: Terms<'_>,
    done: &mut Forgotten,
) -> Result<Losses, RecordWriteError> {
    let tried = tx.scope(|tx| {
        let mut refused = Vec::new();
        let (ids, losses) = forget_each(tx, new, &mut refused, terms.session)?;
        let charged = brake.charge(&losses);
        charged.map_err(Stop::Held)?;
        Ok((ids, refused))
    });
    match tried {
        Ok((ids, refused)) => {
            done.ids.extend(ids);
            done.refused.extend(refused);
            Ok(Losses::default())
        }
        // What they reach was not to be seen before they were tried.
        Err(Stop::Held(past)) if new.len() == 1 || !brake.pass() => {
            let ids = new.iter().map(|forget| forget.memory_id().to_owned());
            done.held_back.forgets.extend(ids);
            Ok(past.losses)
        }
        Err(Stop::Held(_)) => {
            let (some, others) = new.split_at(new.len() / 2);
            let mut losses = try_forgets(tx, some, brake, terms, done)?;
            losses.extend(&try_forgets(tx, others, brake, terms, done)?);
            Ok(losses)
        }
        Err(Stop::Failed(e)) => Err(e),
        Err(Stop::Refused(why)) => Err(paired::raised("RuntimeError", &why)),
    }
}

/// What the versions of all memories say, read once for each message: a
/// large store has too many to read them again for every memory in it.
struct Seen {
    /// Which memory each version is one of.
    memory_of: HashMap<String, String>,
    /// The copies split off each memory. One may be gone by now.
    copies: BTreeMap<String, Vec<String>>,
}

impl Seen {
    fn of(conn: &Connection) -> rusqlite::Result<Seen> {
        let mut all = conn.prepare_cached("SELECT id, memory_id FROM versions")?;
        let rows = all.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Seen {
            memory_of: rows.collect::<rusqlite::Result<_>>()?,
            copies: paired::copies(conn)?,
        })
    }

    /// `id` was taken with the versions `new`, and `copies` were made.
    fn add(
        &mut self,
        conn: &Connection,
        id: &str,
        new: BTreeSet<String>,
        copies: &[String],
    ) -> rusqlite::Result<()> {
        let of = new.into_iter().map(|version| (version, id.to_owned()));
        self.memory_of.extend(of);
        for copy in copies.iter().map(String::as_str).chain([id]) {
            for origin in paired::origins_of(conn, copy)? {
                let known = self.copies.entry(origin).or_default();
                if !known.iter().any(|one| one == copy) {
                    known.push(copy.to_owned());
                }
            }
        }
        Ok(())
    }

    fn copies_of(&self, id: &str) -> &[String] {
        self.copies.get(id).map_or(&[], Vec::as_slice)
    }
}

/// Take what another device `sent` as the memory `id`, and settle the copies
/// held of a text of it. What became of it, and the versions that are new here
/// by the memory they are of, its own first.
///
/// A copy that cannot be settled stays as it is, and holds up no memory. One
/// that is past what may go today, or for which this message has no more
/// room, holds this up: once the memory is taken nothing asks again.
fn take_all(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    key: &DeviceKey,
    (id, sent): (&str, &PyValue),
    terms: Terms<'_>,
    brake: &mut Brake,
    seen: &Seen,
) -> Result<(Took, News), Stop> {
    if id.is_empty() {
        return Err(refused("it came without its id"));
    }
    let mut losses = Losses::default();
    let came = (id, Came::Sent(sent));
    // The one of the text that stands, before another takes its place.
    let own = beside::answer(tx.connection(), id)?;
    let taken = take_one(tx, devices, key, came, terms, brake, (seen, &mut losses))?;
    if taken.took != Took::Forgotten {
        let theirs = beside::read(sent).map_err(refused)?;
        let known: Vec<_> = own.into_iter().chain(theirs).collect();
        let copies = [taken.took.copies(), &taken.keep].concat();
        beside::settle(tx, (id, &copies), &known, terms.session)?;
    }
    let mut news = vec![(id.to_owned(), taken.new)];
    let mut tried = 0;
    for copy in taken.copies {
        // Its own is one of them. One that was not settled is not, and costs
        // a try all the same.
        if news.len() > MOST_COPIES || tried == 2 * MOST_COPIES {
            break;
        }
        let made = copy.copy.rows.history();
        let id = made.memory_id().to_owned();
        let is_named = |(_, new): &(String, BTreeSet<String>)| new.contains(made.head());
        if news.iter().any(is_named) {
            continue;
        }
        tried += 1;
        let mut more = Losses::default();
        let done = tx.scope(|tx| {
            let came = (id.as_str(), Came::Copy(Box::new(copy)));
            take_one(tx, devices, key, came, terms, brake, (seen, &mut more))
        });
        match done {
            Ok(taken) => {
                losses.extend(&more);
                news.push((id, taken.new));
            }
            // Where only this message has no more room, nothing would ask
            // for the copy again.
            Err(Stop::Refused(why)) if why != TOO_MUCH => {}
            Err(stop) => return Err(stop),
        }
    }
    brake.charge(&losses).map_err(Stop::Held)?;
    Ok((taken.took, news))
}

/// Take the memory `id` ([`take`]), with what goes when it is, and what will:
/// its `losses`.
fn take_one(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    key: &DeviceKey,
    (id, came): (&str, Came<'_>),
    terms: Terms<'_>,
    brake: &mut Brake,
    (seen, losses): (&Seen, &mut Losses),
) -> Result<Taken, Stop> {
    let id = id.to_owned();
    // What came of it is read as well, and that is as long as the message.
    let versions = match &came {
        Came::Sent(sent) => match sent.get("versions") {
            Some(PyValue::List(versions)) => versions.len(),
            _ => 0,
        },
        Came::Copy(_) => 0,
    };
    read_versions(tx.connection(), brake, &id, versions)?;
    let had = is_held(tx.connection(), &id)?;
    let stood = forgotten_at(tx.connection(), &id)?;
    let before = pending(tx.connection(), brake, &[&id], &stood)?;
    let row = stands(tx.connection(), &id)?;
    let was_active = paired::is_active(tx.connection(), &id)?;
    let taken = take(tx, devices, key, (&id, came), terms, brake, losses)?;
    let (done, new) = (&taken.took, &taken.new);
    // What it said when it came is an earlier text by now.
    let is_written = had && stands(tx.connection(), &id)? != row;
    // Only what is in force has a conflict.
    if !was_active && paired::is_active(tx.connection(), &id)? {
        list_pairs(tx, &id, seen.copies_of(&id), terms.session)?;
    }
    // What names a text names one memory's, or a forget of it reaches both.
    let mut others = new.iter().filter_map(|v| seen.memory_of.get(v));
    if let Some(other) = others.find(|of| **of != id) {
        let why = format!("one of its versions is one of the memory {other}");
        return Err(refused(why));
    }
    let gone = moved_on(tx.connection(), &id, new)?;
    let was = (had, stood.as_slice());
    losses.extend(&erase_moved(tx, brake, &id, &gone, was, terms)?);

    // A memory that came to stand at a forgotten text counts now: when it
    // moves on nobody is asked. What goes with that text goes now, as when it
    // was forgotten: what is written later is not asked about.
    let mut around = BTreeSet::from([id.clone()]);
    let mut made = BTreeSet::new();
    made.extend(done.copies().iter().cloned());
    around.extend(done.copies().iter().cloned());
    if !had {
        made.insert(id.clone());
    }
    if !had && *done == Took::Stored {
        around.extend(seen.copies_of(&id).iter().cloned());
    }
    let (mut moves, mut texts) = (Vec::new(), BTreeSet::new());
    for one in &around {
        if *one != id && !made.contains(one) {
            read_versions(tx.connection(), brake, one, 0)?;
        }
        let stands = forgotten_at(tx.connection(), one)?;
        if !stands.is_empty() {
            moves.push(one);
        }
        texts.extend(stands);
    }
    // All of them at once: a memory can have many copies.
    let texts: Vec<String> = texts.into_iter().collect();
    let after = pending(tx.connection(), brake, &moves, &texts)?;
    let fresh = after.beyond(&before);
    losses.extend(&fresh);
    if is_written {
        losses.raise(&id);
    }
    // Nothing earlier is in one that is new.
    let of: BTreeSet<String> = fresh
        .ids()
        .filter(|id| !made.contains(*id))
        .cloned()
        .collect();
    if !of.is_empty() {
        brake.may(losses).map_err(Stop::Held)?;
        look(tx.connection(), brake, &texts)?;
        losses.extend(&erase_all(tx, &texts, Some(&of), terms.session)?);
        if is_written {
            losses.raise(&id);
        }
    }
    Ok(taken)
}

impl WritableStore {
    /// Is nothing left in the store's files of what it forgot? Asked after
    /// every exchange, and not only after one that forgot something: the
    /// last could have been stopped before it got here, or by a reader of
    /// the old pages.
    pub(super) fn clear_forgotten(&mut self) -> Result<bool, RecordWriteError> {
        Ok(!self.has_residue()? || self.clear_residue().cleared())
    }

    /// What to hold back of `ids`, which another device forgot, until the
    /// owner allows it ([`super::brake`]). Asked of all at once, before any
    /// is sent. A prune made those that are among `pruned`.
    pub fn hold_back(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        pruned: &BTreeSet<String>,
        terms: Terms<'_>,
    ) -> Result<(HeldBack, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        paired_with(&tx, terms.from)?;
        let mut brake = brake_of(&mut tx, terms)?;
        let (forgets, losses) = brake.hold(tx.connection(), ids, pruned)?;
        let losses = losses.shown(tx.connection())?;
        brake.keep(tx.connection())?;
        Ok((HeldBack { forgets, losses }, tx.commit()?))
    }

    /// The owner said yes to `shown`. Those of its memories that stand as they
    /// did then wait for them no more.
    pub fn allow(
        &mut self,
        provider: &mut dyn Provider,
        shown: &Shown,
        terms: Terms<'_>,
    ) -> Result<((), Committed), RecordWriteError> {
        let terms = Terms {
            allowed: Some(shown),
            ..terms
        };
        let mut tx = self.begin(provider)?;
        paired_with(&tx, terms.from)?;
        let mut brake = brake_of(&mut tx, terms)?;
        brake.allow(tx.connection())?;
        brake.keep(tx.connection())?;
        Ok(((), tx.commit()?))
    }

    /// Forget what another device forgot, each `sent` as
    /// [`super::given::forgets`] gives it. The store erases what it has of
    /// each, records one it never had, and keeps the row as it was signed.
    /// Where they take more than other devices may, those that take anything
    /// are held back.
    pub fn take_forgets(
        &mut self,
        provider: &mut dyn Provider,
        sent: &[PyValue],
        terms: Terms<'_>,
    ) -> Result<(Forgotten, Committed), RecordWriteError> {
        let mut done = Forgotten::default();
        let mut tx = self.begin(provider)?;
        let devices = paired_with(&tx, terms.from)?;
        let mut new: BTreeMap<String, Forget> = BTreeMap::new();
        let mut kept: Option<BTreeSet<String>> = None;
        for row in sent {
            match Forget::read(&devices, row) {
                Ok(forget) => {
                    let id = forget.memory_id();
                    if forgotten_of(tx.connection(), [id])?.is_empty() {
                        new.entry(id.to_owned()).or_insert(forget);
                    } else if !forget.is_pruned() {
                        // Its owner names one that a prune took here. That
                        // takes nothing more here, and goes on to the others.
                        let pruned = match &mut kept {
                            Some(kept) => kept,
                            None => kept.insert(super::given::pruned(tx.connection())?),
                        };
                        if pruned.remove(id) {
                            paired::put(&mut tx, "forget", &forget.row(), terms.session)?;
                        }
                    }
                }
                Err(why) => done.refused.push(why.to_string()),
            }
        }
        let mut brake = brake_of(&mut tx, terms)?;
        let ids: Vec<String> = new.keys().cloned().collect();
        let pruned = new.values().filter(|forget| forget.is_pruned());
        let pruned = pruned.map(|forget| forget.memory_id().to_owned()).collect();
        let (held, mut losses) = brake.hold(tx.connection(), &ids, &pruned)?;
        new.retain(|id, _| !held.contains(id));
        done.held_back.forgets = held;
        let new: Vec<Forget> = new.into_values().collect();
        let new = few_reads(tx.connection(), &mut brake, &new, &mut done.refused)?;
        let unseen = try_forgets(&mut tx, &new, &mut brake, terms, &mut done)?;
        brake.wait(&unseen);
        losses.extend(&unseen);
        done.held_back.losses = losses.shown(tx.connection())?;
        done.allowed = brake.allowed(tx.connection())?;
        brake.keep(tx.connection())?;
        let committed = tx.commit()?;
        done.cleared = !terms.in_exchange && self.clear_forgotten()?;
        Ok((done, committed))
    }

    /// Take the memories another device sent, each as
    /// [`super::given::memory`] gives it, in one transaction. One that is
    /// refused leaves nothing behind.
    pub fn take_memories(
        &mut self,
        provider: &mut dyn Provider,
        sent: &[PyValue],
        terms: Terms<'_>,
    ) -> Result<(Received, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let devices = paired_with(&tx, terms.from)?;
        let key = paired::device_key(&mut tx)?;
        let mut memories = Vec::with_capacity(sent.len());
        let mut brake = brake_of(&mut tx, terms)?;
        let mut held_back = Losses::default();
        let mut seen = Seen::of(tx.connection())?;
        let mut came = BTreeSet::new();
        let mut projects = Arriving::of(key.public(), terms.from, terms.projects);
        let mut no_project = BTreeMap::new();
        for one in sent {
            brake.next();
            if !came.insert(text(one.get("memory_id"))) {
                let why = "it is in the message twice".to_owned();
                memories.push(Took::Refused(why));
                continue;
            }
            let id = text(one.get("memory_id")).unwrap_or_default();
            let had = is_held(tx.connection(), &id)?;
            let done = tx.scope(|tx| {
                let came = (id.as_str(), one);
                take_all(tx, &devices, &key, came, terms, &mut brake, &seen)
            });
            memories.push(match done {
                Ok((done, news)) => {
                    let copies = done.copies();
                    for (one, new) in news {
                        let copies = if one == id { copies } else { &[] };
                        seen.add(tx.connection(), &one, new, copies)?;
                    }
                    if done != Took::Forgotten {
                        let is_new = !had;
                        if let Some(why) = projects.home(&mut tx, &id, is_new, terms.session)? {
                            no_project.insert(id.clone(), why);
                        }
                        for copy in copies {
                            home_with(&mut tx, copy, &id, terms.session)?;
                        }
                    }
                    brake.wrote(tx.connection())?;
                    done
                }
                Err(Stop::Refused(why)) => Took::Refused(why),
                Err(Stop::Held(past)) => {
                    held_back.extend(&past.losses);
                    let why = if past.waits { WAITS } else { PAST_THE_DAY };
                    Took::Refused(why.to_owned())
                }
                Err(Stop::Failed(e)) => return Err(e),
            });
        }
        brake.keep(tx.connection())?;
        let held_back = held_back.shown(tx.connection())?;
        let committed = tx.commit()?;
        let cleared = !terms.in_exchange && self.clear_forgotten()?;
        let done = Received {
            memories,
            held_back,
            no_project,
            cleared,
        };
        Ok((done, committed))
    }
}
