//! Two paired stores brought to hold the same, over a stream between them.
//!
//! One device calls ([`call`]) and the other answers ([`answer`]). The
//! caller asks, the answer says, and neither speaks out of turn, so a
//! stream that carries one side at a time will do.
//!
//! 1. Each shows that it holds the device key it names, by signing what the
//!    two of them just drew. SSH has checked the machines; this checks the
//!    devices, so one that was removed cannot come back as another.
//! 2. They compare device lists, and the later one stands on both. A device
//!    that is not on it is told so and nothing else, but for the list where
//!    it was removed from it. The store's list is read again before each
//!    message is sent and after each is heard: a device that is removed
//!    while it is connected gets and gives nothing more.
//! 3. Forgets go both ways, and each side has erased what they name before
//!    a memory is sent. Where they would take more of a store's memories
//!    than others may in a day, it holds back all that take one until its
//!    owner allows it ([`Allowed`]), and takes the rest.
//! 4. Memories go both ways. The caller sends those the other is behind on
//!    and asks for those it is behind on itself. Where each has a version
//!    the other does not know, the caller settles the two
//!    ([`super::received`]) and sends the outcome, and the copy with it, in
//!    the next round.
//!
//! 3 and 4 are repeated until neither has anything to say. What one side
//! refuses is said once with its reason, and does not hold up the rest.
//!
//! Nothing is remembered of an exchange that breaks off. What had been
//! taken by then was taken whole, and the next one goes on from there.
//!
//! The store is borrowed for one step at a time ([`Lend`]), never while the
//! other device is waited for.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};

use sha2::{Digest, Sha256};

use super::beside;
use super::brake::{HeldBack, Loss, Shown};
use super::create::Provider;
use super::given;
use super::met;
use super::open::WritableStore;
use super::paired::{self, dict};
use super::projects::{self, Here, Sent};
use super::received::{Limits, Terms, Took};
use super::tx::Committed;
use super::writers::RecordWriteError;
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::PyValue;
use crate::records::is_valid_ulid;
use crate::sync::device::{DeviceKey, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::rows::Forget;
use crate::sync::ssh::unseen;
use crate::sync::timed::TimeUp;
use crate::sync::wire::{self, WireError, PROTOCOL};
use crate::unicode;

/// About how many bytes of memories or forgets one message carries. Each
/// message is taken in one transaction, which holds the store that long.
const BATCH: usize = 1024 * 1024;

/// The most bytes of one memory with its versions: a message has to hold it.
const MOST_MEMORY: usize = wire::MOST_BYTES / 2;

/// The most a caller asks in one exchange, for a device whose answers have
/// no end. What is left goes with the next one.
const MOST_ASKED: usize = 2000;

/// The most memories, and the most forgets, in one message. Taking one can
/// need a pass over the log, and all are taken in one transaction.
const MOST_MEMORIES: usize = 500;
const MOST_FORGETS: usize = 1_000;

/// The most forgets named in one message ([`super::brake`]). Of more, the one
/// that answers judges so many at a time.
const MOST_NAMED: usize = 50_000;

/// The most memories that are held back named to the other device at the end,
/// or allowed there: more would be too many values for one message.
const MOST_SHOWN: usize = 10_000;

/// The most characters shown of a reason the other device gives.
const MOST_REASON: usize = 300;

/// What a device signs to show it holds its key.
const WHAT: &str = "exchange";

pub(super) const A_COPY: &str =
    "the other device has this one's key: one is a copy of the other. Run \
     `bettermemory device reset` on the copy and pair it again";

/// Whoever has the store, and gives it for a moment.
pub trait Lend {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T;

    /// The machine this is, and which of the store's checkouts are there.
    fn here(&self) -> Here {
        Here::default()
    }
}

impl Lend for (&mut WritableStore, &mut dyn Provider) {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T {
        work(self.0, self.1)
    }
}

/// What an exchange did on this device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The other device's name on the list.
    pub with: String,
    /// The memories the other device got from this one, each once however
    /// often it went.
    pub sent: BTreeSet<String>,
    /// What came of each memory that arrived, the last time it did. One the
    /// store had already is left out.
    pub took: BTreeMap<String, Took>,
    /// The memories forgotten here on the other device's word.
    pub forgotten: BTreeSet<String>,
    /// How many forgets the other device got from this one and took.
    pub forgets_sent: usize,
    /// Does this device keep the list? Then its owner's yes counts on the
    /// other as well.
    pub keeps_the_list: bool,
    /// What the other device did not take, and why.
    pub refused_there: BTreeMap<String, String>,
    /// What this device cannot send, and why.
    pub kept_here: BTreeMap<String, String>,
    /// The memories that arrived and are not in the project the other device
    /// says, and why.
    pub no_project: BTreeMap<String, String>,
    /// Why each forget that was not taken here was not.
    pub forgets_refused: Vec<String>,
    /// Why each forget that the other device did not take was not.
    pub forgets_refused_there: Vec<String>,
    /// What this device keeps though the other forgot it, for its owner to
    /// allow. The memories stay as they are here.
    pub held_back: Shown,
    /// The forgets of the other device that are held back for it, also those
    /// that came with them and take nothing here.
    pub forgets_held_back: BTreeSet<String>,
    /// What the other device says it keeps so.
    pub held_back_there: Shown,
    /// Did both hold the same memories and the same forgets when they
    /// compared them? What is written while they talk is for the next time.
    pub same: bool,
    /// Is there nothing left in the store's files of what was erased, by
    /// this exchange or before it?
    pub cleared: bool,
}

/// What the owner said may go of what an earlier exchange held back. A yes
/// covers the memories they were shown, each for what they were shown it
/// would lose, and as long as it stands as it did then: nothing that came
/// under the same forget since, and nothing written since, also by this very
/// exchange.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    /// Of [`Report::held_back`].
    pub here: Shown,
    /// Of [`Report::held_back_there`]. The other device goes by it when the
    /// one that says so is the list's admin.
    pub there: Shown,
}

/// An exchange that ended before it was done, and what it had done here.
#[derive(Debug)]
pub struct Broken {
    pub why: Stopped,
    pub report: Report,
}

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.why.fmt(f)
    }
}

impl std::error::Error for Broken {}

/// Why an exchange ended before it was done.
#[derive(Debug)]
pub enum Stopped {
    /// This device will not go on, and why. The other has been told.
    Refused(String),
    /// The other device would not go on, and its reason.
    There(String),
    /// The connection.
    Wire(WireError),
    /// This device's own store.
    Store(RecordWriteError),
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stopped::Refused(why) => f.write_str(why),
            Stopped::There(why) => write!(f, "the other device stopped: {why}"),
            Stopped::Wire(e) => write!(f, "{e}"),
            Stopped::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Stopped {}

impl From<WireError> for Stopped {
    fn from(e: WireError) -> Self {
        Stopped::Wire(e)
    }
}

impl From<RecordWriteError> for Stopped {
    fn from(e: RecordWriteError) -> Self {
        Stopped::Store(e)
    }
}

impl From<rusqlite::Error> for Stopped {
    fn from(e: rusqlite::Error) -> Self {
        Stopped::Store(e.into())
    }
}

pub(super) type Answer<T> = Result<T, Stopped>;

pub(super) fn refused(why: impl ToString) -> Stopped {
    Stopped::Refused(why.to_string())
}

/// What the other device sent is no message of this protocol.
pub(super) fn astray() -> Stopped {
    refused("the other device sent something this version does not know")
}

/// The other device's words, fit to be shown: one line, and not long.
fn shown(text: &str) -> String {
    text.chars()
        .map(|c| if unseen(c) { ' ' } else { c })
        .take(MOST_REASON)
        .collect()
}

pub(super) fn text(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(s)) => unicode::to_string(s),
        _ => None,
    }
}

fn list(value: Option<&PyValue>) -> Answer<&[PyValue]> {
    match value {
        Some(PyValue::List(items)) => Ok(items),
        _ => Err(astray()),
    }
}

fn is_record_id(id: &str) -> bool {
    is_valid_ulid(&unicode::cps(id))
}

/// A list of memory ids, each once.
fn ids(value: &[PyValue]) -> Answer<Vec<String>> {
    let id = |v| text(Some(v)).filter(|id| is_record_id(id));
    let ids: Option<Vec<String>> = value.iter().map(id).collect();
    let ids = ids.ok_or_else(astray)?;
    if ids.iter().collect::<BTreeSet<_>>().len() == ids.len() {
        Ok(ids)
    } else {
        Err(astray())
    }
}

/// The first `most` of [`Shown`], as they are sent.
fn shown_as(of: &Shown, most: usize) -> PyValue {
    let one = |(id, loss, at): (&String, Loss, &String)| {
        let row = [id, loss.name(), at].map(PyValue::str);
        PyValue::List(row.into())
    };
    PyValue::List(of.iter().take(most).map(one).collect())
}

/// Those of `ids` that a prune forgot, by their rows in `forgets`.
fn pruned_of<'a>(
    ids: impl Iterator<Item = &'a String>,
    forgets: &BTreeMap<String, PyValue>,
) -> PyValue {
    let is_pruned = |id: &&String| forgets.get(*id).is_some_and(Forget::says_pruned);
    strings(ids.filter(is_pruned))
}

/// Does a prune's forget stand where `new` is one the owner asked for by the
/// memory's id? That one takes its place, since it goes everywhere.
fn goes_further(new: Option<&PyValue>, is_pruned: bool) -> bool {
    is_pruned && new.is_some_and(|new| !Forget::says_pruned(new))
}

fn too_long() -> Stopped {
    refused("this exchange has gone on for too long; the next one goes on from here")
}

/// `all`, where a message may have so many.
fn few(all: &[PyValue], most: usize) -> Answer<&[PyValue]> {
    if all.len() > most {
        return Err(refused("the other device sent too much in one message"));
    }
    Ok(all)
}

fn shown_of(sent: Option<&PyValue>) -> Answer<Shown> {
    let mut out = Shown::default();
    for one in list(sent)? {
        let PyValue::List(row) = one else {
            return Err(astray());
        };
        let [id, loss, at] = row.as_slice() else {
            return Err(astray());
        };
        let id = text(Some(id)).filter(|id| is_record_id(id));
        let loss = text(Some(loss)).and_then(|name| Loss::named(&name));
        let (id, loss) = id.zip(loss).ok_or_else(astray)?;
        out.insert(id, loss, text(Some(at)).ok_or_else(astray)?);
    }
    Ok(out)
}

/// How many of the `asked` ids the other device looked at: one at least, so
/// that asking ends.
fn looked(answer: &PyValue, asked: usize) -> Answer<usize> {
    let Some(PyValue::Int(n)) = answer.get("looked") else {
        return Err(astray());
    };
    let n: usize = n.parse().map_err(|_| astray())?;
    if n <= asked && (n > 0 || asked == 0) {
        Ok(n)
    } else {
        Err(astray())
    }
}

/// Reasons, as the other device is told them and as it told them.
fn reasons(value: Option<&PyValue>) -> Answer<Vec<String>> {
    let all: Option<Vec<String>> = few(list(value)?, MOST_FORGETS)?
        .iter()
        .map(|v| text(Some(v)))
        .collect();
    Ok(all.ok_or_else(astray)?.iter().map(|w| shown(w)).collect())
}

fn strings<'a>(of: impl IntoIterator<Item = &'a String>) -> PyValue {
    PyValue::List(of.into_iter().map(|s| PyValue::str(s)).collect())
}

/// One text for a set of names, so two devices that hold the same see it
/// without sending them.
fn digest<'a>(of: impl IntoIterator<Item = &'a str>) -> PyValue {
    let mut hash = Sha256::new();
    for one in of {
        hash.update(one.as_bytes());
        hash.update(b"\n");
    }
    PyValue::str(&hex(&hash.finalize()))
}

/// The same for forgets, and which of them a prune made.
fn digest_of_forgets(forgets: &BTreeMap<String, PyValue>) -> PyValue {
    digest(forgets.iter().flat_map(|(id, forget)| {
        let how = if Forget::says_pruned(forget) {
            "prune"
        } else {
            ""
        };
        [id.as_str(), how]
    }))
}

/// The same for what each memory stands at ([`beside::stands`]).
fn digest_of_heads(heads: &BTreeMap<String, String>) -> PyValue {
    digest(
        heads
            .iter()
            .flat_map(|(id, head)| [id.as_str(), head.as_str()]),
    )
}

/// The stream, and whose turn it is not checked: each side reads after it
/// has written.
pub(super) struct Line<'a, S> {
    pub stream: &'a mut S,
    /// The most bytes of a message it reads now.
    pub most: usize,
}

impl<S: Read + Write> Line<'_, S> {
    /// Say what this is, and hear that the other end is the same. What it
    /// said instead is told even when it hung up after it.
    pub fn open(&mut self) -> Answer<()> {
        let said = wire::open(self.stream);
        wire::opened(self.stream)?;
        Ok(said?)
    }

    pub fn say(&mut self, kind: &str, mut with: Vec<(&str, PyValue)>) -> Answer<()> {
        with.push(("kind", PyValue::str(kind)));
        match wire::send(self.stream, &dict(with)) {
            // The other device can have stopped and hung up meanwhile. Then
            // its reason is here.
            Err(WireError::Lost(e)) if TimeUp::of(&e).is_none() => match self.hear() {
                Err(why @ Stopped::There(_)) => Err(why),
                _ => Err(WireError::Lost(e).into()),
            },
            sent => Ok(sent?),
        }
    }

    pub fn hear(&mut self) -> Answer<(String, PyValue)> {
        let message = wire::receive(self.stream, self.most)?;
        let kind = text(message.get("kind")).ok_or_else(astray)?;
        if kind == "stop" {
            let why = text(message.get("why")).unwrap_or_default();
            return Err(Stopped::There(shown(&why)));
        }
        Ok((kind, message))
    }

    pub fn hear_a(&mut self, kind: &str) -> Answer<PyValue> {
        let (heard, message) = self.hear()?;
        if heard == kind {
            Ok(message)
        } else {
            Err(astray())
        }
    }

    fn ask(&mut self, kind: &str, with: Vec<(&str, PyValue)>) -> Answer<PyValue> {
        self.say(kind, with)?;
        self.hear_a(kind)
    }

    /// Tell the other side that this one stops. Whether it hears it is not
    /// waited for.
    pub fn stop(&mut self, why: &Stopped) {
        let why = match why {
            Stopped::Refused(why) => why.as_str(),
            // What fails here says nothing of this store to the other.
            Stopped::Store(_) => "its store could not be written",
            Stopped::Wire(
                WireError::TooLong(_)
                | WireError::TooMany(_)
                | WireError::TooDeep
                | WireError::NotJson,
            ) => "a message was not read",
            Stopped::There(_) | Stopped::Wire(_) => return,
        };
        let stop = vec![("kind", PyValue::str("stop")), ("why", PyValue::str(why))];
        let _ = wire::send(self.stream, &dict(stop));
    }
}

/// What the two drew and are.
struct Greeting {
    caller: PublicKey,
    answerer: PublicKey,
    caller_nonce: String,
    answerer_nonce: String,
}

impl Greeting {
    /// What `part` signs. The other's number in it was drawn just now, so a
    /// signature from another exchange is none for this one.
    fn body(&self, part: Part) -> PyValue {
        let side = match part {
            Part::Caller => "caller",
            Part::Answerer => "answerer",
        };
        dict(vec![
            ("answerer", PyValue::str(&self.answerer.to_hex())),
            ("answerer_nonce", PyValue::str(&self.answerer_nonce)),
            ("caller", PyValue::str(&self.caller.to_hex())),
            ("caller_nonce", PyValue::str(&self.caller_nonce)),
            ("protocol", PyValue::int(i128::from(PROTOCOL))),
            ("side", PyValue::str(side)),
        ])
    }

    fn proof(&self, part: Part, key: &DeviceKey) -> Answer<PyValue> {
        let signed = key.sign(WHAT, &self.body(part)).ok_or_else(astray)?;
        Ok(PyValue::str(&signed))
    }

    fn proven(&self, part: Part, proof: Option<&PyValue>) -> Answer<()> {
        let key = match part {
            Part::Caller => self.caller,
            Part::Answerer => self.answerer,
        };
        let proof = text(proof).unwrap_or_default();
        if key.signed(WHAT, &self.body(part), &proof) {
            Ok(())
        } else {
            Err(refused("the other device does not hold the key it names"))
        }
    }
}

fn nonce() -> Answer<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| refused(format!("no random numbers: {e}")))?;
    Ok(hex(&bytes))
}

/// The other device's key and number.
fn introduced(message: &PyValue, own: PublicKey) -> Answer<(PublicKey, String)> {
    let key = text(message.get("device"))
        .and_then(|key| PublicKey::from_hex(&key))
        .ok_or_else(astray)?;
    let nonce = text(message.get("nonce"))
        .filter(|n| n.len() == 64)
        .ok_or_else(astray)?;
    if key == own {
        return Err(refused(A_COPY));
    }
    Ok((key, nonce))
}

/// This side of an exchange, once the store has said who it is.
struct Side<'a, L, S> {
    store: &'a mut L,
    line: Line<'a, S>,
    limits: Limits,
    batch: usize,
    key: DeviceKey,
    devices: Devices,
    /// The last row of the store's log that the heads say all of, where they
    /// were last read ([`met::said_to`]).
    seen: i64,
    /// The last row before the changes made here got their versions.
    tracked: i64,
    /// What this exchange is called on the store's log.
    session: String,
    /// The other device's key, once it stands on the list.
    other: Option<PublicKey>,
    asked: usize,
    /// What the owner allowed, each memory as they were shown it, or as it
    /// stood after what they allowed was done to it.
    allowed: Shown,
    /// Why the changes made here have no version, where that failed.
    untracked: Option<RecordWriteError>,
    /// The memories here that would go with a forget that is held back.
    waiting: BTreeSet<String>,
    /// The memories of the last message, until the other device has said
    /// something after it.
    under_way: BTreeSet<String>,
    report: Report,
}

/// A memory to send: its place among those asked, its id and what is sent.
type Sendable = (usize, String, PyValue);

impl<'a, L: Lend, S: Read + Write> Side<'a, L, S> {
    fn new(store: &'a mut L, stream: &'a mut S, limits: Limits, batch: usize) -> Answer<Self> {
        let own = store.lend(|store, provider| -> Answer<_> {
            let mut tx = store.begin(provider).map_err(RecordWriteError::from)?;
            let devices = paired::devices(tx.connection())?.ok_or_else(|| {
                refused(
                    "this device is not paired with another; to add it, run `bettermemory \
                         device join` on it first",
                )
            })?;
            Ok((devices, paired::device_key(&mut tx)?))
        });
        let (devices, key) = own?;
        Ok(Side {
            store,
            line: Line {
                stream,
                most: wire::MOST_GREETING,
            },
            limits,
            batch,
            key,
            devices,
            seen: 0,
            tracked: 0,
            session: String::new(),
            other: None,
            asked: 0,
            allowed: Shown::default(),
            untracked: None,
            waiting: BTreeSet::new(),
            under_way: BTreeSet::new(),
            report: Report::default(),
        })
    }

    /// The list, for a device that is on it or was. Another gets none.
    fn list_for(&self, other: PublicKey) -> PyValue {
        self.devices
            .sent()
            .filter(|_| self.devices.knew(other))
            .map_or(PyValue::None, |list| PyValue::str(&list))
    }

    /// The store's list as it stands now: another process can have changed
    /// it since it was read.
    fn devices(&mut self) -> Answer<Devices> {
        let devices = self
            .store
            .lend(|store, _| paired::devices(store.connection()))?;
        devices.ok_or_else(|| refused("this device is not paired any more"))
    }

    /// Are both still on the list?
    fn still(&mut self) -> Answer<()> {
        let Some(other) = self.other else {
            return Ok(());
        };
        let devices = self.devices()?;
        if devices == self.devices {
            return Ok(());
        }
        self.devices = devices;
        self.on_the_list(other).map(|_| ())
    }

    fn say(&mut self, kind: &str, with: Vec<(&str, PyValue)>) -> Answer<()> {
        self.still()?;
        self.line.say(kind, with)
    }

    fn hear(&mut self) -> Answer<(String, PyValue)> {
        let heard = self.line.hear()?;
        self.report.sent.append(&mut self.under_way);
        self.still()?;
        Ok(heard)
    }

    fn ask(&mut self, kind: &str, with: Vec<(&str, PyValue)>) -> Answer<PyValue> {
        self.asked += 1;
        if self.asked > MOST_ASKED {
            return Err(too_long());
        }
        self.say(kind, with)?;
        let (heard, message) = self.hear()?;
        if heard == kind {
            Ok(message)
        } else {
            Err(astray())
        }
    }

    /// The other device's name, where both are on the list.
    fn on_the_list(&self, other: PublicKey) -> Answer<String> {
        let named = |key| self.devices.named(key);
        if named(self.key.public()).is_none() {
            return Err(refused(
                "this device is not on the device list any more. To pair it again, run \
                 `bettermemory device reset` on it first",
            ));
        }
        match named(other) {
            Some(device) => Ok(device.name.clone()),
            None if self.devices.knew(other) => {
                Err(refused("that device was removed from the device list"))
            }
            None => Err(refused(
                "that device is not on the device list. If it is one of yours, \
                                 run `bettermemory device reset` on it and pair it again",
            )),
        }
    }

    /// Take the other's list, and see that both are on the one that stands.
    fn meet(&mut self, other: PublicKey, list: Option<&PyValue>) -> Answer<()> {
        self.devices = self.devices()?;
        let before = self.devices.clone();
        match list {
            Some(PyValue::None) => {}
            list => {
                let list = text(list).ok_or_else(astray)?;
                self.devices.receive(&list).map_err(refused)?;
            }
        }
        if self.devices.admin() == self.key.public() {
            if let Some(settled) = self.devices.settled(&self.key).map_err(refused)? {
                self.devices = settled;
            }
        }
        if self.devices != before {
            let devices = &self.devices;
            self.store
                .lend(|store, provider| store.keep_devices(provider, devices, None))?;
            self.devices = self.devices()?;
        }
        let name = self.on_the_list(other)?;
        self.session = format!("sync:{name}");
        self.report.with = name;
        self.report.keeps_the_list = self.devices.admin() == self.key.public();
        self.other = Some(other);
        self.line.most = wire::MOST_BYTES;
        Ok(())
    }

    fn greet_as_caller(&mut self) -> Answer<()> {
        self.line.open()?;
        let own = self.key.public();
        let caller_nonce = nonce()?;
        let hello = vec![
            ("device", PyValue::str(&own.to_hex())),
            ("nonce", PyValue::str(&caller_nonce)),
        ];
        let answer = self.line.ask("hello", hello)?;
        let (answerer, answerer_nonce) = introduced(&answer, own)?;
        let greeting = Greeting {
            caller: own,
            answerer,
            caller_nonce,
            answerer_nonce,
        };
        greeting.proven(Part::Answerer, answer.get("proof"))?;
        let proof = greeting.proof(Part::Caller, &self.key)?;
        let list = self.list_for(answerer);
        let answer = self
            .line
            .ask("devices", vec![("list", list), ("proof", proof)])?;
        self.meet(answerer, answer.get("list"))
    }

    fn greet_as_answerer(&mut self) -> Answer<()> {
        self.line.open()?;
        let own = self.key.public();
        let (kind, hello) = self.line.hear()?;
        match kind.as_str() {
            "hello" => {}
            "pair" => {
                return Err(refused(
                    "it does not wait to be added; run `bettermemory device join` on it first",
                ))
            }
            _ => return Err(astray()),
        }
        let (caller, caller_nonce) = introduced(&hello, own)?;
        let greeting = Greeting {
            caller,
            answerer: own,
            caller_nonce,
            answerer_nonce: nonce()?,
        };
        let hello = vec![
            ("device", PyValue::str(&own.to_hex())),
            ("nonce", PyValue::str(&greeting.answerer_nonce)),
            ("proof", greeting.proof(Part::Answerer, &self.key)?),
        ];
        self.line.say("hello", hello)?;
        let answer = self.line.hear_a("devices")?;
        greeting.proven(Part::Caller, answer.get("proof"))?;
        let met = self.meet(caller, answer.get("list"));
        // One that was removed is given the list that says so.
        if met.is_ok() || self.devices.knew(caller) {
            let list = self.list_for(caller);
            self.line.say("devices", vec![("list", list)])?;
        }
        met
    }

    fn forgets(&mut self) -> Answer<BTreeMap<String, PyValue>> {
        Ok(self
            .store
            .lend(|store, _| given::forgets(store.connection()))?)
    }

    /// Have the store take what the other device sent. Its key is looked for
    /// on the list again in the same transaction.
    fn take<T>(
        &mut self,
        work: impl FnOnce(
            &mut WritableStore,
            &mut dyn Provider,
            Terms<'_>,
        ) -> Result<(T, Committed), RecordWriteError>,
    ) -> Answer<T> {
        let terms = Terms {
            from: self.other,
            allowed: Some(&self.allowed),
            in_exchange: true,
            ..Terms::of(self.limits, Some(&self.session))
        };
        match self
            .store
            .lend(|store, provider| work(store, provider, terms))
        {
            Ok((done, _)) => Ok(done),
            Err(e) => {
                self.still()?;
                Err(e.into())
            }
        }
    }

    /// Take the forgets in `rows`, and say why each that was not taken was
    /// not.
    fn take_forgets(&mut self, rows: &[PyValue]) -> Answer<PyValue> {
        if few(rows, MOST_FORGETS)?.is_empty() {
            return Ok(PyValue::List(Vec::new()));
        }
        let done = self.take(|store, provider, terms| store.take_forgets(provider, rows, terms))?;
        self.report.forgotten.extend(done.ids);
        self.allowed = done.allowed;
        let mut refused: Vec<String> = done.refused.iter().map(|why| shown(why)).collect();
        // Those past what `hold_back` was told of.
        let held = done.held_back.forgets.iter();
        refused.extend(held.map(|id| format!("{id}: held back until its owner allows it")));
        self.held_back(done.held_back);
        let said = strings(&refused);
        self.report.forgets_refused.extend(refused);
        Ok(said)
    }

    fn held_back(&mut self, held: HeldBack) {
        self.waiting.extend(held.losses.whole());
        self.report.forgets_held_back.extend(held.forgets);
        self.report.held_back.extend(held.losses);
    }

    /// The owner said yes to `shown`.
    fn allow(&mut self, shown: &Shown) -> Answer<()> {
        if !shown.is_empty() {
            self.take(|store, provider, terms| store.allow(provider, shown, terms))?;
            self.allowed.extend(shown.clone());
        }
        Ok(())
    }

    /// What this device holds back, each memory as it stands now that the
    /// exchange is over. The owner sees it so.
    fn all_held_back(&mut self) -> Answer<PyValue> {
        let held = &self.report.held_back;
        let held = self.store.lend(|store, _| held.now(store.connection()))?;
        self.report.held_back = held;
        Ok(shown_as(&self.report.held_back, MOST_SHOWN))
    }

    /// Of the memories the other device forgot, those this one holds back.
    /// It says that a prune made some of them, `pruned`.
    fn hold_back(
        &mut self,
        forgotten: &[String],
        pruned: Option<&PyValue>,
    ) -> Answer<BTreeSet<String>> {
        let pruned = match pruned {
            Some(pruned) => ids(list(Some(pruned))?)?.into_iter().collect(),
            None => BTreeSet::new(),
        };
        let held = self
            .take(|store, provider, terms| store.hold_back(provider, forgotten, &pruned, terms))?;
        let forgets = held.forgets.clone();
        self.held_back(held);
        Ok(forgets)
    }

    /// Give each change made here since the last exchange its version. Before
    /// any forget is taken: with a version, what goes when a memory moved on
    /// from a forgotten text is this owner's doing, and gone already. Where
    /// it fails the forgets go on.
    fn track(&mut self) {
        let last =
            |store: &mut WritableStore, _: &mut dyn Provider| met::last_row(store.connection());
        self.tracked = self.store.lend(last).unwrap_or(0);
        let session = &self.session;
        let tracked = self
            .store
            .lend(|store, provider| store.track_versions(provider, Some(session)));
        match tracked {
            Ok((tracked, _)) => self.report.kept_here.extend(tracked.kept_here),
            Err(e) => self.untracked = Some(e),
        }
    }

    /// What the other device forgot, and this one holds back, is not offered
    /// to it, nor a copy of it that it has not heard of.
    fn but_waiting(&self, mut heads: BTreeMap<String, String>) -> BTreeMap<String, String> {
        heads.retain(|id, _| !self.waiting.contains(id));
        heads
    }

    /// What each memory stands at, with the short hash of what stands beside
    /// it ([`beside::stands`]).
    fn heads(&mut self) -> Answer<BTreeMap<String, String>> {
        if let Some(e) = self.untracked.take() {
            return Err(e.into());
        }
        let (tracked, session) = (self.tracked, &self.session);
        let (seen, heads) = self.store.lend(|store, _| -> rusqlite::Result<_> {
            let conn = store.connection();
            Ok((met::said_to(conn, tracked, session)?, beside::stands(conn)?))
        })?;
        self.seen = seen;
        Ok(self.but_waiting(heads))
    }

    /// As many of `ids`, in their order, as one message carries, with the
    /// projects they are in, and how many of them were looked at to fill it.
    fn memories(&mut self, ids: &[String]) -> Answer<(Vec<(&'static str, PyValue)>, usize)> {
        let (mut memories, mut looked) = self.some_memories(ids)?;
        let own = self.key.public();
        let mut names_only = false;
        let mut said = Vec::new();
        // What they are in has to fit as well. One memory's always does, if
        // no more is said of its project than its name.
        while !memories.is_empty() {
            let sent: Vec<String> = memories.iter().map(|(_, id, _)| id.clone()).collect();
            let of = self
                .store
                .lend(|store, _| projects::describe(store.connection(), own, &sent, names_only))?;
            let all = memories
                .iter()
                .map(|(_, _, memory)| memory.clone())
                .collect();
            said = vec![
                ("memories", PyValue::List(all)),
                ("projects", of.projects),
                ("homes", of.homes),
            ];
            if names_only || (of.is_whole && fits(&said)) {
                break;
            }
            names_only = memories.len() == 1;
            for (at, ..) in memories.drain(memories.len().div_ceil(2)..).rev() {
                looked = at;
            }
        }
        if said.is_empty() {
            said.push(("memories", PyValue::List(Vec::new())));
        }
        self.under_way = memories.into_iter().map(|(_, id, _)| id).collect();
        Ok((said, looked))
    }

    /// Of `ids` those that one message may carry, each with its place among
    /// them, and how many were looked at.
    fn some_memories(&mut self, ids: &[String]) -> Answer<(Vec<Sendable>, usize)> {
        let (mut out, mut bytes) = (Vec::new(), 0);
        for (at, id) in ids.iter().enumerate() {
            let memory = self
                .store
                .lend(|store, _| given::memory(store.connection(), id))?;
            let Some(memory) = memory else { continue };
            let text = json::canonical_payload(&memory).unwrap_or_default();
            let size = text.len();
            if !(1..=MOST_MEMORY).contains(&size) || wire::values(&text) > wire::MOST_VALUES / 2 {
                let why = "it is too large to send".to_owned();
                self.report.kept_here.insert(id.clone(), why);
                continue;
            }
            let full = out.len() == MOST_MEMORIES || bytes + size > self.batch;
            if !out.is_empty() && full {
                return Ok((out, at));
            }
            bytes += size;
            out.push((at, id.clone(), memory));
        }
        Ok((out, ids.len()))
    }

    /// Take the memories of `message`, and say what was refused of them.
    fn take_memories(&mut self, message: &PyValue) -> Answer<PyValue> {
        let mut said = Vec::new();
        let memories = list(message.get("memories"))?;
        if few(memories, MOST_MEMORIES)?.is_empty() {
            return Ok(PyValue::List(said));
        }
        let none = PyValue::Dict(Vec::new());
        let (from, here) = (self.report.with.clone(), self.store.here());
        let sent = Sent {
            projects: message
                .get("projects")
                .map_or(Ok(&[][..]), |of| list(Some(of)))?,
            homes: message.get("homes").unwrap_or(&none),
            from: &from,
            here: &here,
        };
        let done = self.take(|store, provider, terms| {
            let terms = Terms {
                projects: Some(sent),
                ..terms
            };
            store.take_memories(provider, memories, terms)
        })?;
        self.report.no_project.extend(done.no_project);
        self.report.held_back.extend(done.held_back);
        for (sent, took) in memories.iter().zip(done.memories) {
            // One that does not even name a memory is not worth a line.
            let Some(id) = text(sent.get("memory_id")).filter(|id| is_record_id(id)) else {
                continue;
            };
            if let Took::Refused(why) = &took {
                said.push(PyValue::List(vec![PyValue::str(&id), PyValue::str(why)]));
            }
            // What the other device signed of it stands here now.
            if took == Took::Stored {
                self.report.kept_here.remove(&id);
            }
            if took != Took::Known {
                self.report.took.insert(id, took);
            }
        }
        Ok(PyValue::List(said))
    }

    /// Note what the other device said it refused.
    fn refused_there(&mut self, said: Option<&PyValue>) -> Answer<()> {
        for one in few(list(said)?, MOST_MEMORIES)? {
            let PyValue::List(pair) = one else {
                return Err(astray());
            };
            let [id, why] = pair.as_slice() else {
                return Err(astray());
            };
            let id = text(Some(id)).filter(|id| is_record_id(id));
            let (id, why) = id.zip(text(Some(why))).ok_or_else(astray)?;
            self.report.refused_there.insert(id, shown(&why));
        }
        Ok(())
    }
}

/// What the caller has done in this exchange, so that it does nothing
/// twice: what the other side refused would otherwise be sent forever.
#[derive(Default)]
struct Done {
    /// Did both hold the same forgets when they last compared them?
    forgets_same: bool,
    /// Those named to the other device before they are sent.
    forgets_told: BTreeSet<String>,
    forgets_sent: BTreeSet<String>,
    /// Those the other device named, and what they take was looked up.
    forgets_looked: BTreeSet<String>,
    forgets_asked: BTreeSet<String>,
    /// Each memory at what it stood at when it was sent or asked for: its
    /// version, and what stands beside it.
    sent: BTreeSet<(String, String)>,
    asked: BTreeSet<(String, String)>,
    /// How many of those were of another version than the other side's.
    moved: usize,
}

/// Do both stand at one version, and only what stands beside it differs?
///
/// Which of two answers comes last is found where they meet. So who has one
/// sends it, and asks for the other's, which the other says after it took
/// this one.
fn is_one_version(one: &str, other: &str) -> bool {
    let version = |stands| beside::version_of(stands).map(|(version, _)| version);
    version(one) == version(other)
}

/// What the memory of one side was sent at, or asked for, after `moved` others
/// got another version, where the other side stands at `other`. What stands
/// beside a memory can be about another one that comes after it, and is taken
/// when it comes again.
fn known_as(stands: &str, other: Option<&String>, moved: usize) -> String {
    match other {
        Some(other) if is_one_version(stands, other) => format!("{stands} {moved}"),
        _ => stands.to_owned(),
    }
}

fn has_beside(stands: &str) -> bool {
    beside::version_of(stands).is_some_and(|(_, has)| has)
}

/// As many forgets of `rows` as one message carries.
fn batch(rows: impl Iterator<Item = PyValue>, most: usize) -> Vec<PyValue> {
    let mut bytes = 0;
    rows.take_while(|row| {
        let first = bytes == 0;
        bytes += json::canonical_payload(row).map_or(0, |text| text.len());
        first || bytes <= most
    })
    .take(MOST_FORGETS)
    .collect()
}

impl<L: Lend, S: Read + Write> Side<'_, L, S> {
    /// Bring the forgets of both together. Whether any was sent or asked
    /// for.
    fn call_forgets(&mut self, done: &mut Done) -> Answer<bool> {
        let mut moved = false;
        loop {
            let mine = self.forgets()?;
            let answer = self.ask("forgets", vec![("digest", digest_of_forgets(&mine))])?;
            done.forgets_same = answer.get("ids") == Some(&PyValue::None);
            if done.forgets_same {
                return Ok(moved);
            }
            let theirs: BTreeSet<String> = ids(list(answer.get("ids"))?)?.into_iter().collect();
            let pruned = match answer.get("pruned") {
                Some(pruned) => ids(list(Some(pruned))?)?.into_iter().collect(),
                None => BTreeSet::new(),
            };
            let is_lacking = |id: &&String| {
                !theirs.contains(*id) || goes_further(mine.get(*id), pruned.contains(*id))
            };
            let mut lacking: Vec<&String> = mine
                .keys()
                .filter(|id| is_lacking(id) && !done.forgets_sent.contains(*id))
                .collect();
            // All of them at once, so that it can tell a few from many.
            if lacking.iter().any(|id| !done.forgets_told.contains(*id)) {
                let held = self.tell_forgets(&lacking, &mine)?;
                lacking.retain(|id| !held.contains(*id));
                done.forgets_told.extend(lacking.iter().copied().cloned());
                done.forgets_sent.extend(held);
            }
            let rows = batch(lacking.into_iter().map(|id| mine[id].clone()), self.batch);
            let sent = rows.len();
            let mut want: Vec<String> = theirs
                .into_iter()
                .filter(|id| {
                    let kept = mine.get(id);
                    let is_new =
                        kept.is_none_or(|kept| Forget::says_pruned(kept) && !pruned.contains(id));
                    is_new && !done.forgets_asked.contains(id)
                })
                .collect();
            // Here as well: all of them, before it asks for the first.
            if want.iter().any(|id| !done.forgets_looked.contains(id)) {
                let held = self.hold_back(&want, answer.get("pruned"))?;
                want.retain(|id| !held.contains(id));
                done.forgets_looked.extend(want.iter().cloned());
                done.forgets_asked.extend(held);
            }
            want.truncate(MOST_FORGETS);
            if rows.is_empty() && want.is_empty() {
                return Ok(moved);
            }
            moved = true;
            done.forgets_sent.extend(rows.iter().filter_map(id_of));
            let ask = vec![("rows", PyValue::List(rows)), ("want", strings(&want))];
            let answer = self.ask("forget", ask)?;
            let refused = reasons(answer.get("refused"))?;
            self.report.forgets_sent += sent.saturating_sub(refused.len());
            self.report.forgets_refused_there.extend(refused);
            let looked = looked(&answer, want.len())?;
            done.forgets_asked.extend(want.into_iter().take(looked));
            let refused = self.take_forgets(list(answer.get("rows"))?)?;
            if refused != PyValue::List(Vec::new()) {
                self.ask("untaken", vec![("refused", refused)])?;
            }
        }
    }

    /// Name to the other device the forgets it lacks. Those it holds back.
    fn tell_forgets(
        &mut self,
        lacking: &[&String],
        mine: &BTreeMap<String, PyValue>,
    ) -> Answer<BTreeSet<String>> {
        let mut held = BTreeSet::new();
        for some in lacking.chunks(MOST_NAMED) {
            let ids_of = strings(some.iter().copied());
            let pruned = pruned_of(some.iter().copied(), mine);
            let answer = self.ask("forgotten", vec![("ids", ids_of), ("pruned", pruned)])?;
            held.extend(ids(list(answer.get("held_back"))?)?);
        }
        let lacking: BTreeSet<&String> = lacking.iter().copied().collect();
        if !held.iter().all(|id| lacking.contains(id)) {
            return Err(astray());
        }
        Ok(held)
    }

    /// Does this store know the version in `stands`, what the memory `id`
    /// stands at there?
    fn knows(&mut self, id: &str, stands: &str) -> Answer<bool> {
        let (version, _) = beside::version_of(stands).ok_or_else(astray)?;
        let known = |store: &mut WritableStore, _: &mut dyn Provider| {
            given::knows(store.connection(), id, version)
        };
        Ok(self.store.lend(known)?)
    }

    /// One round of memories. `None` when both hold the same, and otherwise
    /// whether anything was sent or asked for.
    fn call_memories(
        &mut self,
        mine: &BTreeMap<String, String>,
        done: &mut Done,
    ) -> Answer<Option<bool>> {
        let ask = vec![("digest", digest_of_heads(mine))];
        let answer = self.ask("heads", ask)?;
        let theirs = match answer.get("heads") {
            Some(PyValue::None) => return Ok(None),
            Some(PyValue::Dict(heads)) => heads
                .iter()
                .map(|(id, head)| {
                    let id = text(Some(id)).filter(|id| is_record_id(id))?;
                    let is_one = |head: &String| {
                        beside::version_of(head).is_some_and(|(head, _)| is_record_id(head))
                    };
                    Some((id, text(Some(head)).filter(is_one)?))
                })
                .collect::<Option<BTreeMap<_, _>>>()
                .ok_or_else(astray)?,
            _ => return Err(astray()),
        };
        let moved = done.moved;
        let mut behind = Vec::new();
        for (id, head) in mine {
            let they_are = match theirs.get(id) {
                None => true,
                Some(their) if their == head => false,
                Some(their) if is_one_version(their, head) => has_beside(head),
                // Where this side knows their version, they are behind.
                // Where it does not, it asks for theirs first. It could have
                // been refused here: then they have to settle the two.
                Some(their) => {
                    let asked = done.asked.contains(&(id.clone(), their.clone()));
                    asked || self.knows(id, their)?
                }
            };
            if they_are
                && !done
                    .sent
                    .contains(&(id.clone(), known_as(head, theirs.get(id), moved)))
            {
                behind.push(id.clone());
            }
        }
        // What the other does not have goes before what it is behind on: a
        // text that one of its memories moves on from can be in a copy that
        // is new to it, which it would have to make itself otherwise. The
        // same is so of what this side asks for.
        behind.sort_by_key(|id| theirs.contains_key(id));
        let mut want = Vec::new();
        for (id, head) in &theirs {
            let ahead = match mine.get(id) {
                None => true,
                Some(own) if own == head => false,
                Some(own) if is_one_version(own, head) => has_beside(head),
                Some(_) => !self.knows(id, head)?,
            };
            if ahead
                && !done
                    .asked
                    .contains(&(id.clone(), known_as(head, mine.get(id), moved)))
            {
                want.push(id.clone());
            }
        }
        want.sort_by_key(|id| mine.contains_key(id));
        if behind.is_empty() && want.is_empty() {
            return Ok(Some(false));
        }
        // All that these two lists name, before the lists are made again:
        // they are of every memory, and a large store takes many messages.
        while !(behind.is_empty() && want.is_empty()) {
            let (mut ask, sent) = self.memories(&behind)?;
            for id in behind.drain(..sent) {
                let head = known_as(&mine[&id], theirs.get(&id), moved);
                done.moved += usize::from(head == mine[&id]);
                done.sent.insert((id, head));
            }
            let some = &want[..want.len().min(MOST_MEMORIES)];
            ask.push(("want", strings(some)));
            let answer = self.ask("memories", ask)?;
            self.refused_there(answer.get("refused"))?;
            let looked = looked(&answer, some.len())?;
            for id in want.drain(..looked) {
                let head = known_as(&theirs[&id], mine.get(&id), moved);
                done.moved += usize::from(head == theirs[&id]);
                done.asked.insert((id, head));
            }
            let refused = self.take_memories(&answer)?;
            self.ask("took", vec![("refused", refused)])?;
        }
        Ok(Some(true))
    }

    fn call(&mut self, allowed: &Allowed) -> Answer<()> {
        self.greet_as_caller()?;
        self.track();
        self.allow(&allowed.here)?;
        if !allowed.there.is_empty() {
            let yes = shown_as(&allowed.there, MOST_SHOWN);
            self.ask("allowed", vec![("shown", yes)])?;
        }
        let mut done = Done::default();
        self.call_forgets(&mut done)?;
        let mut mine = self.heads()?;
        loop {
            let memories = self.call_memories(&mine, &mut done)?;
            // A memory that arrives can take a forget with it, and one that
            // is new on either side has to reach the other.
            let forgets = self.call_forgets(&mut done)?;
            match (memories, forgets) {
                (None, false) => {
                    self.report.same = done.forgets_same;
                    break;
                }
                (Some(false), false) => break,
                _ => mine = self.heads()?,
            }
        }
        // An edit that has no version yet is one the other knows nothing of.
        self.report.same &= self.report.kept_here.is_empty();
        let same = PyValue::Bool(self.report.same);
        let held = self.all_held_back()?;
        let answer = self.ask("done", vec![("held_back", held), ("same", same)])?;
        self.report.held_back_there = shown_of(answer.get("held_back"))?;
        self.report.same &= answer.get("same") == Some(&PyValue::Bool(true));
        Ok(())
    }

    fn answer(&mut self) -> Answer<()> {
        self.greet_as_answerer()?;
        self.track();
        loop {
            let (kind, asked) = self.hear()?;
            self.asked += 1;
            if self.asked > MOST_ASKED {
                return Err(too_long());
            }
            let answer = match kind.as_str() {
                "forgets" => {
                    let mine = self.forgets()?;
                    let same = asked.get("digest") == Some(&digest_of_forgets(&mine));
                    match same {
                        true => vec![("ids", PyValue::None)],
                        false => vec![
                            ("ids", strings(mine.keys())),
                            ("pruned", pruned_of(mine.keys(), &mine)),
                        ],
                    }
                }
                "allowed" => {
                    let yes = shown_of(asked.get("shown"))?;
                    // Only the admin's word is its owner's at this distance.
                    if self.other == Some(self.devices.admin()) {
                        self.allow(&yes)?;
                    }
                    Vec::new()
                }
                "forgotten" => {
                    let forgotten = ids(few(list(asked.get("ids"))?, MOST_NAMED)?)?;
                    let held = self.hold_back(&forgotten, asked.get("pruned"))?;
                    vec![("held_back", strings(&held))]
                }
                "forget" => {
                    let want = ids(few(list(asked.get("want"))?, MOST_FORGETS)?)?;
                    let refused = self.take_forgets(list(asked.get("rows"))?)?;
                    let mine = self.forgets()?;
                    let rows = want.iter().filter_map(|id| mine.get(id).cloned());
                    let rows = batch(rows, self.batch);
                    self.report.forgets_sent += rows.len();
                    let last = rows.last().and_then(id_of);
                    let after_last = want.iter().position(|id| Some(id) == last.as_ref());
                    let more = want.iter().filter(|id| mine.contains_key(*id)).count() > rows.len();
                    let looked = after_last.filter(|_| more).map_or(want.len(), |at| at + 1);
                    vec![
                        ("looked", PyValue::int(looked as i128)),
                        ("refused", refused),
                        ("rows", PyValue::List(rows)),
                    ]
                }
                "untaken" => {
                    let refused = reasons(asked.get("refused"))?;
                    let sent = &mut self.report.forgets_sent;
                    *sent = sent.saturating_sub(refused.len());
                    self.report.forgets_refused_there.extend(refused);
                    Vec::new()
                }
                "heads" => {
                    let mine = self.heads()?;
                    let same = asked.get("digest") == Some(&digest_of_heads(&mine));
                    let heads =
                        |(id, head): (&String, &String)| (PyValue::str(id), PyValue::str(head));
                    let heads = if same {
                        PyValue::None
                    } else {
                        PyValue::Dict(mine.iter().map(heads).collect())
                    };
                    vec![("heads", heads)]
                }
                "memories" => {
                    let refused = self.take_memories(&asked)?;
                    let want = ids(few(list(asked.get("want"))?, MOST_MEMORIES)?)?;
                    let (mut answer, looked) = self.memories(&want)?;
                    answer.push(("looked", PyValue::int(looked as i128)));
                    answer.push(("refused", refused));
                    answer
                }
                "took" => {
                    self.refused_there(asked.get("refused"))?;
                    Vec::new()
                }
                "done" => {
                    self.report.same = asked.get("same") == Some(&PyValue::Bool(true))
                        && self.report.kept_here.is_empty();
                    let same = PyValue::Bool(self.report.same);
                    self.report.held_back_there = shown_of(asked.get("held_back"))?;
                    let held = self.all_held_back()?;
                    return self.say("done", vec![("held_back", held), ("same", same)]);
                }
                _ => return Err(astray()),
            };
            self.say(&kind, answer)?;
        }
    }
}

impl<L: Lend, S: Read + Write> Side<'_, L, S> {
    /// Keep when this exchange was. It is done without that too.
    fn note(&mut self) {
        let Some(other) = self.other else {
            return;
        };
        let (own, report, seen) = (self.key.public(), &self.report, self.seen);
        self.store.lend(|store, provider| {
            if let Ok(now) = provider.wall_now() {
                let _ = met::ended(
                    store.connection(),
                    own,
                    other,
                    report,
                    seen,
                    now.isoformat_utc(),
                );
            }
        });
    }
}

/// Can a message hold `said`, and an answer or a question beside it?
fn fits(said: &[(&'static str, PyValue)]) -> bool {
    let (mut bytes, mut values) = (0, 0);
    for (_, one) in said {
        let text = json::canonical_payload(one).unwrap_or_default();
        bytes += text.len();
        values += wire::values(&text);
    }
    bytes <= wire::MOST_BYTES / 4 * 3 && values <= wire::MOST_VALUES / 4 * 3
}

fn id_of(row: &PyValue) -> Option<String> {
    text(row.get("body")?.get("memory_id"))
}

/// Exchange with the device that [`answer`]s at the other end of `stream`.
pub fn call(
    store: &mut impl Lend,
    stream: &mut (impl Read + Write),
    limits: Limits,
    allowed: &Allowed,
) -> Result<Report, Box<Broken>> {
    run(store, stream, limits, Part::Caller, allowed, BATCH)
}

/// Answer the device that [`call`]s at the other end of `stream`.
pub fn answer(
    store: &mut impl Lend,
    stream: &mut (impl Read + Write),
    limits: Limits,
) -> Result<Report, Box<Broken>> {
    let nobody = Allowed::default();
    run(store, stream, limits, Part::Answerer, &nobody, BATCH)
}

/// Which of the two a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Caller,
    Answerer,
}

/// [`call`] or [`answer`], with about `batch` bytes to a message.
#[doc(hidden)]
pub fn run(
    store: &mut impl Lend,
    stream: &mut (impl Read + Write),
    limits: Limits,
    part: Part,
    allowed: &Allowed,
    batch: usize,
) -> Result<Report, Box<Broken>> {
    let ended = |why, report| Err(Box::new(Broken { why, report }));
    let mut side = match Side::new(store, stream, limits, batch) {
        Ok(side) => side,
        Err(why) => return ended(why, Report::default()),
    };
    let done = match part {
        Part::Caller => side.call(allowed),
        Part::Answerer => side.answer(),
    };
    if let Err(why) = &done {
        side.line.stop(why);
    }
    // After every exchange, once for all of its messages, and also one that
    // broke off or brought nothing: the last one could have been stopped
    // before it got here, or by a reader of the old pages. A stranger has
    // nothing done for it.
    let cleared = match side.other {
        Some(_) => side.store.lend(|store, _| store.clear_forgotten()),
        None => Ok(false),
    };
    let done = done.and(
        cleared
            .map(|cleared| side.report.cleared = cleared)
            .map_err(Stopped::from),
    );
    match done {
        Ok(()) => {
            side.note();
            Ok(side.report)
        }
        Err(why) => ended(why, side.report),
    }
}
