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
//!    that is not on it is told so and nothing else.
//! 3. Forgets go both ways, and each side has erased what they name before
//!    a memory is sent.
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

use super::create::Provider;
use super::given;
use super::open::WritableStore;
use super::paired::{self, dict};
use super::received::{Limits, Took};
use super::writers::RecordWriteError;
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::PyValue;
use crate::records::is_valid_ulid;
use crate::sync::device::{DeviceKey, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::wire::{self, WireError, PROTOCOL};
use crate::unicode;

/// About how many bytes of memories or forgets one message carries. Each
/// message is taken in one transaction, which holds the store that long.
const BATCH: usize = 1024 * 1024;

/// The most bytes of one memory with its versions: a message has to hold it.
const MOST_MEMORY: usize = wire::MOST_BYTES / 2;

/// The most characters shown of a reason the other device gives.
const MOST_REASON: usize = 300;

/// What a device signs to show it holds its key.
const WHAT: &str = "exchange";

/// Whoever has the store, and gives it for a moment.
pub trait Lend {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T;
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
    /// The memories this device sent, each once however often it went.
    pub sent: BTreeSet<String>,
    /// What came of each memory that arrived, the last time it did. One the
    /// store had already is left out.
    pub took: BTreeMap<String, Took>,
    /// The memories forgotten here on the other device's word.
    pub forgotten: BTreeSet<String>,
    /// What the other device did not take, and why.
    pub refused_there: BTreeMap<String, String>,
    /// What this device cannot send, and why.
    pub kept_here: BTreeMap<String, String>,
    /// Why each forget that was not taken here was not.
    pub forgets_refused: Vec<String>,
    /// Do both hold the same memories and the same forgets now?
    pub same: bool,
    /// Is there nothing left in the store's files of what was erased?
    pub cleared: bool,
}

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

type Answer<T> = Result<T, Stopped>;

fn refused(why: impl ToString) -> Stopped {
    Stopped::Refused(why.to_string())
}

/// What the other device sent is no message of this protocol.
fn astray() -> Stopped {
    refused("the other device sent something this version does not know")
}

/// The other device's words, fit to be shown: one line, and not long.
fn shown(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MOST_REASON)
        .collect()
}

fn text(value: Option<&PyValue>) -> Option<String> {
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

/// A list of memory ids.
fn ids(value: Option<&PyValue>) -> Answer<Vec<String>> {
    let id = |v| text(Some(v)).filter(|id| is_record_id(id));
    let ids: Option<_> = list(value)?.iter().map(id).collect();
    ids.ok_or_else(astray)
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

fn digest_of_heads(heads: &BTreeMap<String, String>) -> PyValue {
    digest(
        heads
            .iter()
            .flat_map(|(id, head)| [id.as_str(), head.as_str()]),
    )
}

/// The stream, and whose turn it is not checked: each side reads after it
/// has written.
struct Line<'a, S> {
    stream: &'a mut S,
}

impl<S: Read + Write> Line<'_, S> {
    fn say(&mut self, kind: &str, mut with: Vec<(&str, PyValue)>) -> Answer<()> {
        with.push(("kind", PyValue::str(kind)));
        Ok(wire::send(self.stream, &dict(with))?)
    }

    fn hear(&mut self) -> Answer<(String, PyValue)> {
        let message = wire::receive(self.stream)?;
        let kind = text(message.get("kind")).ok_or_else(astray)?;
        if kind == "stop" {
            let why = text(message.get("why")).unwrap_or_default();
            return Err(Stopped::There(shown(&why)));
        }
        Ok((kind, message))
    }

    fn hear_a(&mut self, kind: &str) -> Answer<PyValue> {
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
    fn stop(&mut self, why: &Stopped) {
        let why = match why {
            Stopped::Refused(why) => why.as_str(),
            // What fails here says nothing of this store to the other.
            Stopped::Store(_) => "its store could not be written",
            Stopped::Wire(WireError::TooLong(_) | WireError::NotJson) => "a message was not read",
            Stopped::There(_) | Stopped::Wire(_) => return,
        };
        let _ = self.say("stop", vec![("why", PyValue::str(why))]);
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
        return Err(refused(
            "the other device has this one's key: one is a copy of the other. Run \
             `bettermemory device reset` on the copy and pair it again",
        ));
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
    /// What this exchange is called on the store's log.
    session: String,
    report: Report,
}

impl<'a, L: Lend, S: Read + Write> Side<'a, L, S> {
    fn new(store: &'a mut L, stream: &'a mut S, limits: Limits, batch: usize) -> Answer<Self> {
        let own = store.lend(|store, provider| -> Answer<_> {
            let mut tx = store.begin(provider).map_err(RecordWriteError::from)?;
            let devices = paired::devices(tx.connection())?
                .ok_or_else(|| refused("this device is not paired with another"))?;
            Ok((devices, paired::device_key(&mut tx)?))
        });
        let (devices, key) = own?;
        Ok(Side {
            store,
            line: Line { stream },
            limits,
            batch,
            key,
            devices,
            session: String::new(),
            report: Report {
                cleared: true,
                ..Report::default()
            },
        })
    }

    /// The list, for a device that is on it or was. Another gets none.
    fn list_for(&self, other: PublicKey) -> PyValue {
        self.devices
            .sent()
            .filter(|_| self.devices.knew(other))
            .map_or(PyValue::None, |list| PyValue::str(&list))
    }

    /// Take the other's list, and see that both are on the one that stands.
    fn meet(&mut self, other: PublicKey, list: Option<&PyValue>) -> Answer<()> {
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
        }
        let named = |key| self.devices.named(key);
        if named(self.key.public()).is_none() {
            return Err(refused("this device is not on the device list any more"));
        }
        let Some(device) = named(other) else {
            return Err(refused(if self.devices.knew(other) {
                "that device was removed from the device list"
            } else {
                "that device is not on the device list"
            }));
        };
        self.report.with.clone_from(&device.name);
        self.session = format!("sync:{}", device.name);
        Ok(())
    }

    /// Say what this is, and hear that the other end is the same. What it
    /// said instead is told even when it hung up after it.
    fn open(&mut self) -> Answer<()> {
        let said = wire::open(self.line.stream);
        wire::opened(self.line.stream)?;
        Ok(said?)
    }

    fn greet_as_caller(&mut self) -> Answer<()> {
        self.open()?;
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
        self.open()?;
        let own = self.key.public();
        let hello = self.line.hear_a("hello")?;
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
        self.meet(caller, answer.get("list"))?;
        let list = self.list_for(caller);
        self.line.say("devices", vec![("list", list)])
    }

    fn forgets(&mut self) -> Answer<BTreeMap<String, PyValue>> {
        Ok(self
            .store
            .lend(|store, _| given::forgets(store.connection()))?)
    }

    fn take_forgets(&mut self, rows: &[PyValue]) -> Answer<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let session = &self.session;
        let (done, _) = self
            .store
            .lend(|store, provider| store.take_forgets(provider, rows, Some(session)))?;
        self.report.forgotten.extend(done.ids);
        let refused = done.refused.iter().map(|why| shown(why));
        self.report.forgets_refused.extend(refused);
        self.report.cleared &= done.cleared;
        Ok(())
    }

    /// Give each change made here since the last exchange its version, and
    /// say what each memory stands at.
    fn track(&mut self) -> Answer<BTreeMap<String, String>> {
        let session = &self.session;
        let (tracked, _) = self
            .store
            .lend(|store, provider| store.track_versions(provider, Some(session)))?;
        self.report.kept_here.extend(tracked.kept_here);
        Ok(tracked.heads)
    }

    fn heads(&mut self) -> Answer<BTreeMap<String, String>> {
        Ok(self
            .store
            .lend(|store, _| given::heads(store.connection()))?)
    }

    /// As many of `ids`, in their order, as one message carries, and how
    /// many of them were looked at to fill it.
    fn memories(&mut self, ids: &[String]) -> Answer<(Vec<PyValue>, usize)> {
        let (mut out, mut bytes) = (Vec::new(), 0);
        for (at, id) in ids.iter().enumerate() {
            let memory = self
                .store
                .lend(|store, _| given::memory(store.connection(), id))?;
            let Some(memory) = memory else { continue };
            let size = json::canonical_payload(&memory).map_or(usize::MAX, |text| text.len());
            if size > MOST_MEMORY {
                let why = "it is too large to send".to_owned();
                self.report.kept_here.insert(id.clone(), why);
                continue;
            }
            if !out.is_empty() && bytes + size > self.batch {
                return Ok((out, at));
            }
            bytes += size;
            self.report.sent.insert(id.clone());
            out.push(memory);
        }
        Ok((out, ids.len()))
    }

    /// Take `memories`, and say what was refused of them.
    fn take_memories(&mut self, memories: &[PyValue]) -> Answer<PyValue> {
        let mut said = Vec::new();
        if memories.is_empty() {
            return Ok(PyValue::List(said));
        }
        let (session, limits) = (&self.session, self.limits);
        let (done, _) = self.store.lend(|store, provider| {
            store.take_memories(provider, memories, limits, Some(session))
        })?;
        self.report.cleared &= done.cleared;
        for (sent, took) in memories.iter().zip(done.memories) {
            // One that does not even name a memory is not worth a line.
            let Some(id) = text(sent.get("memory_id")).filter(|id| is_record_id(id)) else {
                continue;
            };
            if let Took::Refused(why) = &took {
                said.push(PyValue::List(vec![PyValue::str(&id), PyValue::str(why)]));
            }
            if took != Took::Known {
                self.report.took.insert(id, took);
            }
        }
        Ok(PyValue::List(said))
    }

    /// Note what the other device said it refused.
    fn refused_there(&mut self, said: Option<&PyValue>) -> Answer<()> {
        for one in list(said)? {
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
    forgets_sent: BTreeSet<String>,
    forgets_asked: BTreeSet<String>,
    /// Each memory at the version it was sent or asked for.
    sent: BTreeSet<(String, String)>,
    asked: BTreeSet<(String, String)>,
}

/// As many of `rows` as one message carries.
fn batch(rows: impl Iterator<Item = PyValue>, most: usize) -> Vec<PyValue> {
    let mut bytes = 0;
    rows.take_while(|row| {
        let first = bytes == 0;
        bytes += json::canonical_payload(row).map_or(0, |text| text.len());
        first || bytes <= most
    })
    .collect()
}

impl<L: Lend, S: Read + Write> Side<'_, L, S> {
    /// Bring the forgets of both together. Whether they were already.
    fn call_forgets(&mut self, done: &mut Done) -> Answer<bool> {
        let mut same = true;
        loop {
            let mine = self.forgets()?;
            let digest = digest(mine.keys().map(String::as_str));
            let answer = self.line.ask("forgets", vec![("digest", digest)])?;
            if answer.get("ids") == Some(&PyValue::None) {
                return Ok(same);
            }
            let theirs: BTreeSet<String> = ids(answer.get("ids"))?.into_iter().collect();
            let lacking = mine
                .iter()
                .filter(|(id, _)| !theirs.contains(*id) && !done.forgets_sent.contains(*id));
            let rows = batch(lacking.map(|(_, row)| row.clone()), self.batch);
            let want: Vec<String> = theirs
                .into_iter()
                .filter(|id| !mine.contains_key(id) && !done.forgets_asked.contains(id))
                .collect();
            if rows.is_empty() && want.is_empty() {
                return Ok(same);
            }
            same = false;
            done.forgets_sent.extend(rows.iter().filter_map(id_of));
            let ask = vec![("rows", PyValue::List(rows)), ("want", strings(&want))];
            let answer = self.line.ask("forget", ask)?;
            let rows = list(answer.get("rows"))?;
            if rows.is_empty() {
                // It will not say more of these.
                done.forgets_asked.extend(want);
            }
            done.forgets_asked.extend(rows.iter().filter_map(id_of));
            self.take_forgets(rows)?;
        }
    }

    /// One round of memories. `None` when both hold the same, and otherwise
    /// whether anything was sent or asked for.
    fn call_memories(
        &mut self,
        mine: &BTreeMap<String, String>,
        done: &mut Done,
    ) -> Answer<Option<bool>> {
        let ask = vec![("digest", digest_of_heads(mine))];
        let answer = self.line.ask("heads", ask)?;
        let theirs = match answer.get("heads") {
            Some(PyValue::None) => return Ok(None),
            Some(PyValue::Dict(heads)) => heads
                .iter()
                .map(|(id, head)| {
                    let id = text(Some(id)).filter(|id| is_record_id(id))?;
                    Some((id, text(Some(head)).filter(|id| is_record_id(id))?))
                })
                .collect::<Option<BTreeMap<_, _>>>()
                .ok_or_else(astray)?,
            _ => return Err(astray()),
        };
        let mut behind = Vec::new();
        for (id, head) in mine {
            let they_are = match theirs.get(id) {
                None => true,
                Some(their) if their == head => false,
                // Where this side knows their version, they are behind.
                // Where it does not, it asks for theirs first.
                Some(their) => self
                    .store
                    .lend(|store, _| given::knows(store.connection(), id, their))?,
            };
            if they_are && !done.sent.contains(&(id.clone(), head.clone())) {
                behind.push(id.clone());
            }
        }
        // A copy goes before the memory it was split off, whose text it is
        // on the other device until that memory arrives.
        let copies = self
            .store
            .lend(|store, _| given::copies(store.connection()))?;
        behind.sort_by_key(|id| !copies.contains(id));
        let mut want = Vec::new();
        for (id, head) in &theirs {
            let ahead = match mine.get(id) {
                None => true,
                Some(own) if own == head => false,
                Some(_) => !self
                    .store
                    .lend(|store, _| given::knows(store.connection(), id, head))?,
            };
            if ahead && !done.asked.contains(&(id.clone(), head.clone())) {
                want.push(id.clone());
            }
        }
        if behind.is_empty() && want.is_empty() {
            return Ok(Some(false));
        }
        let (memories, looked) = self.memories(&behind)?;
        for id in behind.iter().take(looked) {
            done.sent.insert((id.clone(), mine[id].clone()));
        }
        let ask = vec![
            ("memories", PyValue::List(memories)),
            ("want", strings(&want)),
        ];
        let answer = self.line.ask("memories", ask)?;
        self.refused_there(answer.get("refused"))?;
        let Some(PyValue::Int(looked)) = answer.get("looked") else {
            return Err(astray());
        };
        let looked: usize = looked.parse().map_err(|_| astray())?;
        for id in want.iter().take(looked) {
            done.asked.insert((id.clone(), theirs[id].clone()));
        }
        if looked == 0 && !want.is_empty() {
            return Err(astray());
        }
        let refused = self.take_memories(list(answer.get("memories"))?)?;
        self.line.ask("took", vec![("refused", refused)])?;
        Ok(Some(true))
    }

    fn call(&mut self) -> Answer<()> {
        self.greet_as_caller()?;
        let mut done = Done::default();
        self.call_forgets(&mut done)?;
        let mut mine = self.track()?;
        loop {
            let memories = self.call_memories(&mine, &mut done)?;
            // A memory that arrives can take a forget with it, and one that
            // is new on either side has to reach the other.
            let forgets = self.call_forgets(&mut done)?;
            match (memories, forgets) {
                (None, true) => {
                    self.report.same = true;
                    break;
                }
                (Some(false), true) => break,
                _ => mine = self.heads()?,
            }
        }
        let same = PyValue::Bool(self.report.same);
        self.line.ask("done", vec![("same", same)])?;
        Ok(())
    }

    fn answer(&mut self) -> Answer<()> {
        self.greet_as_answerer()?;
        let mut tracked = false;
        loop {
            let (kind, asked) = self.line.hear()?;
            let answer = match kind.as_str() {
                "forgets" => {
                    let mine = self.forgets()?;
                    let same =
                        asked.get("digest") == Some(&digest(mine.keys().map(String::as_str)));
                    let ids = if same {
                        PyValue::None
                    } else {
                        strings(mine.keys())
                    };
                    vec![("ids", ids)]
                }
                "forget" => {
                    self.take_forgets(list(asked.get("rows"))?)?;
                    let mine = self.forgets()?;
                    let want = ids(asked.get("want"))?;
                    let rows = want.iter().filter_map(|id| mine.get(id).cloned());
                    vec![("rows", PyValue::List(batch(rows, self.batch)))]
                }
                "heads" => {
                    let mine = if tracked {
                        self.heads()?
                    } else {
                        tracked = true;
                        self.track()?
                    };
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
                    let refused = self.take_memories(list(asked.get("memories"))?)?;
                    let (memories, looked) = self.memories(&ids(asked.get("want"))?)?;
                    vec![
                        ("looked", PyValue::int(looked as i128)),
                        ("memories", PyValue::List(memories)),
                        ("refused", refused),
                    ]
                }
                "took" => {
                    self.refused_there(asked.get("refused"))?;
                    Vec::new()
                }
                "done" => {
                    self.report.same = asked.get("same") == Some(&PyValue::Bool(true));
                    return self.line.say("done", Vec::new());
                }
                _ => return Err(astray()),
            };
            self.line.say(&kind, answer)?;
        }
    }
}

fn id_of(row: &PyValue) -> Option<String> {
    text(row.get("body")?.get("memory_id"))
}

/// Exchange with the device that [`answer`]s at the other end of `stream`.
pub fn call(
    store: &mut impl Lend,
    stream: &mut (impl Read + Write),
    limits: Limits,
) -> Result<Report, Stopped> {
    run(store, stream, limits, Part::Caller, BATCH)
}

/// Answer the device that [`call`]s at the other end of `stream`.
pub fn answer(
    store: &mut impl Lend,
    stream: &mut (impl Read + Write),
    limits: Limits,
) -> Result<Report, Stopped> {
    run(store, stream, limits, Part::Answerer, BATCH)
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
    batch: usize,
) -> Result<Report, Stopped> {
    let mut side = Side::new(store, stream, limits, batch)?;
    let done = match part {
        Part::Caller => side.call(),
        Part::Answerer => side.answer(),
    };
    match done {
        Ok(()) => Ok(side.report),
        Err(why) => {
            side.line.stop(&why);
            Err(why)
        }
    }
}
