//! What a device signs about a memory: its versions and its forget.
//!
//! A version's row names the memory, the version, what it was made from and
//! the device, and is signed by it. It holds none of the text, but it must
//! say which text it is, or a device that passes a version on could put
//! another text under it. A plain hash would say too much: whoever keeps
//! the row could test a guess at a text long gone. So the row holds a
//! [`Commitment`]: an HMAC-SHA256 of the text and one of its state, each
//! under a half of a [`Salt`]. The salt travels with the text and is kept and
//! erased with it, and without it the commitment fits every text alike.
//!
//! The text is the words: what the memory says, its claims, where it is from
//! and when it was first written. All else is its state: whether it is
//! removed and labelled, and also its scopes, its links, how sure it is and
//! its kind. So whoever files a memory elsewhere has not written its words
//! again, and nobody else's new words or removal lose to that.
//!
//! A version that changes only the state keeps the half of the salt that is
//! the text's, so its commitment to the text is its parent's. That is how
//! every device sees that a removal is no text of its own
//! ([`Version::restates`]), without a word of the text and without having to
//! believe the device that says so. The other half is drawn anew: a link has
//! a note, and once the link goes a guess at it must have nothing to be
//! tested with ([`Salt::of_text`]).
//!
//! It holds in the clear how often the text was removed or restored, all in
//! all: an even number for one that is active and an odd one for one that is
//! removed. Each removal and each restore adds one to all that its device
//! has heard of, so of two states of one text the one with the higher number
//! is the later one ([`super::merge`]).
//!
//! One change to the text is no edit either: a device that forgets a memory
//! takes the links to it out of the others ([`Rows::unlinked`]). No
//! salt of what it said before may be left, so it gets another one and the
//! version's id says what it is. Here a
//! device is believed. One that says it of an edit only makes its own edit
//! lose to every other.
//!
//! A merge has no text of its own and so no commitment: it carries the one
//! of its first parent. A split keeps a version's text and with it that
//! version's commitment and salt.
//!
//! A forget's row names the memory, the time and the device, and is kept
//! for good.
//!
//! Who may have signed: a device that is or was on the list. A removed
//! device is not spoken to, so what it signed can only come from one that
//! is listed, which vouches that it had it already.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;

use subtle::ConstantTimeEq;

use super::device::{unhex, DeviceKey, PublicKey, FORMAT};
use super::devices::{field, text, Devices};
use super::history::{ends, unlink_id, Fault, History, Version, MOST_CHANGES};
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::json;
use crate::lexicon::hex;
use crate::log::hmac_sha256;
use crate::pyvalue::PyValue;
use crate::records::is_valid_ulid;
use crate::unicode;

const VERSION: &str = "version";
const FORGET: &str = "forget";

/// Why a row from another device is not taken. The rest still sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// Not a row at all.
    Misshapen,
    /// Signed, but with a format or fields this build does not know.
    Newer,
    /// By a device that was never on the list.
    Stranger,
    /// The signature is not that device's over this row.
    NotSigned,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Unread::Misshapen => "not a record a device sends",
            Unread::Newer => "written by a newer bettermemory; update this device",
            Unread::Stranger => "signed by a device that was never on the list",
            Unread::NotSigned => "the signature does not match",
        })
    }
}

impl std::error::Error for Unread {}

/// Random bytes: 32 that belong to a text, and 32 to the state that one
/// version of it says, where that is to be told still.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Salt {
    text: [u8; 32],
    state: Option<[u8; 32]>,
}

impl fmt::Debug for Salt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Salt(..)")
    }
}

fn drawn() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes)
}

impl Salt {
    pub fn draw() -> io::Result<Salt> {
        Ok(Salt {
            text: drawn()?,
            state: Some(drawn()?),
        })
    }

    /// That of another state of the same text.
    pub fn restated(self) -> io::Result<Salt> {
        Ok(Salt {
            state: Some(drawn()?),
            ..self
        })
    }

    /// What is left of it once nothing may be told of the state.
    pub fn of_text(self) -> Salt {
        Salt {
            state: None,
            ..self
        }
    }

    pub fn from_hex(text: &str) -> Option<Salt> {
        let (text, state) = text.split_at_checked(64)?;
        Some(Salt {
            text: unhex(text)?,
            state: match state {
                "" => None,
                state => Some(unhex(state)?),
            },
        })
    }

    pub fn to_hex(self) -> String {
        hex(&self.text) + &self.state.map(|state| hex(&state)).unwrap_or_default()
    }

    /// What a row says of `content`, all of the memory that travels, where
    /// its text is new. None for a content JSON does not hold.
    pub fn commit(self, content: &PyValue) -> Option<Commitment> {
        self.commit_as(content, u32::from(is_removed(content)))
    }

    /// The same of a text that was removed or restored `changes` times. None
    /// too where that is no number for a text that stands as `content` does.
    pub fn commit_as(self, content: &PyValue, changes: u32) -> Option<Commitment> {
        if (changes % 2 == 1) != is_removed(content) {
            return None;
        }
        let (text, state) = apart(content);
        Some(Commitment {
            text: mac(&self.text, &text)?,
            state: mac(&self.state?, &state)?,
            changes,
        })
    }

    /// The hash of the text of `content` alone.
    fn commit_text(self, content: &PyValue) -> Option<[u8; 32]> {
        mac(&self.text, &apart(content).0)
    }
}

fn mac(key: &[u8; 32], value: &PyValue) -> Option<[u8; 32]> {
    let text = json::canonical_payload(value).ok()?;
    Some(hmac_sha256(key, &[text.as_bytes()]))
}

fn is_removed(content: &PyValue) -> bool {
    matches!(content.get("removed"), Some(PyValue::Dict(_)))
}

/// The fields that are the state of a memory and not its text.
const STATE: [&str; 8] = [
    "actor",
    "category",
    "confidence",
    "links",
    "outside",
    "removed",
    "scopes",
    "updated",
];

/// `content` as its text, which only an edit of the words changes, and its
/// state.
pub fn apart(content: &PyValue) -> (PyValue, PyValue) {
    let mut text = content.clone();
    let mut state = Vec::new();
    for name in STATE {
        if let Some(value) = content.get(name) {
            state.push(field(name, value.clone()));
            text = with_field(&text, name, PyValue::None);
        }
    }
    (text, PyValue::Dict(state))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commitment {
    text: [u8; 32],
    state: [u8; 32],
    changes: u32,
}

impl Commitment {
    fn is_of(self, salt: Salt, content: &PyValue) -> bool {
        salt.commit(content).is_some_and(|is| {
            self.changes % 2 == is.changes
                && bool::from(self.text.ct_eq(&is.text) & self.state.ct_eq(&is.state))
        })
    }

    fn to_hex(self) -> String {
        hex(&self.text) + &hex(&self.state) + &hex(&self.changes.to_be_bytes())
    }

    fn from_hex(text: &str) -> Option<Commitment> {
        let (text, rest) = text.split_at_checked(64)?;
        let (state, changes) = rest.split_at_checked(64)?;
        Some(Commitment {
            text: unhex(text)?,
            state: unhex(state)?,
            changes: u32::from_be_bytes(unhex(changes)?),
        })
    }
}

/// A version as a device signed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    memory_id: String,
    version: Version,
    commitment: Option<Commitment>,
    device: PublicKey,
    signature: String,
}

fn ids(ids: &[String]) -> PyValue {
    PyValue::List(ids.iter().map(|id| PyValue::str(id)).collect())
}

fn id_list(value: Option<&PyValue>) -> Option<Vec<String>> {
    match value? {
        PyValue::List(items) => items.iter().map(|i| text(Some(i))).collect(),
        _ => None,
    }
}

/// `{"body":…,"format":1,"signature":…}`
fn sealed(body: PyValue, signature: &str) -> PyValue {
    PyValue::Dict(vec![
        field("body", body),
        field("format", PyValue::int(FORMAT)),
        field("signature", PyValue::str(signature)),
    ])
}

/// The body of `sent`, its device and its signature, once that device is
/// known to have signed it as a `what`.
fn opened<'a>(
    devices: &Devices,
    what: &str,
    sent: &'a PyValue,
) -> Result<(&'a PyValue, PublicKey, String), Unread> {
    match sent.get("format") {
        Some(format) if *format == PyValue::int(FORMAT) => {}
        Some(PyValue::Int(_)) => return Err(Unread::Newer),
        _ => return Err(Unread::Misshapen),
    }
    let body = sent.get("body").ok_or(Unread::Misshapen)?;
    let signature = text(sent.get("signature")).ok_or(Unread::Misshapen)?;
    let device = text(body.get("device"))
        .and_then(|d| PublicKey::from_hex(&d))
        .ok_or(Unread::Misshapen)?;
    if !devices.knew(device) {
        return Err(Unread::Stranger);
    }
    if !device.signed(what, body, &signature) {
        return Err(Unread::NotSigned);
    }
    Ok((body, device, signature))
}

impl Row {
    /// `version` of `memory_id`, signed here. A merge has no commitment and
    /// every other version has one.
    pub fn signed(
        key: &DeviceKey,
        memory_id: &str,
        version: Version,
        commitment: Option<Commitment>,
    ) -> Result<Row, Fault> {
        let mut row = Row {
            memory_id: memory_id.to_owned(),
            version,
            commitment,
            device: key.public(),
            signature: String::new(),
        };
        if !row.is_whole() {
            return Err(Fault::Misshapen(row.version.id));
        }
        row.signature = key
            .sign(VERSION, &row.body())
            .ok_or_else(|| Fault::Misshapen(row.version.id.clone()))?;
        Ok(row)
    }

    fn is_whole(&self) -> bool {
        (self.version.parents.len() < 2) == self.commitment.is_some()
    }

    fn body(&self) -> PyValue {
        let commitment = self
            .commitment
            .map_or(PyValue::None, |c| PyValue::str(&c.to_hex()));
        PyValue::Dict(vec![
            field("commitment", commitment),
            field("device", PyValue::str(&self.device.to_hex())),
            field("id", PyValue::str(&self.version.id)),
            field("memory_id", PyValue::str(&self.memory_id)),
            field("parents", ids(&self.version.parents)),
            field("split_from", ids(&self.version.split_from)),
        ])
    }

    pub fn sent(&self) -> PyValue {
        sealed(self.body(), &self.signature)
    }

    /// A row as a listed device sent it. Whether the version is one a
    /// device makes is [`Rows::of`]'s to say.
    pub fn read(devices: &Devices, sent: &PyValue) -> Result<Row, Unread> {
        let (body, device, signature) = opened(devices, VERSION, sent)?;
        let parsed = || {
            let commitment = match body.get("commitment")? {
                PyValue::None => None,
                hash => Some(Commitment::from_hex(&text(Some(hash))?)?),
            };
            let row = Row {
                memory_id: text(body.get("memory_id"))?,
                version: Version {
                    id: text(body.get("id"))?,
                    parents: id_list(body.get("parents"))?,
                    split_from: id_list(body.get("split_from"))?,
                    restates: false,
                    changes: 0,
                },
                commitment,
                device,
                signature,
            };
            (row.is_whole() && row.sent() == *sent).then_some(row)
        };
        parsed().ok_or(Unread::Newer)
    }

    /// The row a store keeps of it, with the salt of its text while the
    /// store has the text.
    pub fn row(&self, salt: Option<Salt>) -> PyValue {
        let or_none = |hex: Option<String>| hex.map_or(PyValue::None, |h| PyValue::str(&h));
        PyValue::Dict(vec![
            field("memory_id", PyValue::str(&self.memory_id)),
            field("id", PyValue::str(&self.version.id)),
            field("parents_json", ids(&self.version.parents)),
            field("split_from_json", ids(&self.version.split_from)),
            field("device", PyValue::str(&self.device.to_hex())),
            field(
                "commitment",
                or_none(self.commitment.map(Commitment::to_hex)),
            ),
            field("salt", or_none(salt.map(Salt::to_hex))),
            field("signature", PyValue::str(&self.signature)),
        ])
    }

    /// What a store kept as [`Row::row`]. The signature is not checked
    /// again: whoever this device sends the row to checks it.
    pub fn stored(row: &PyValue) -> Option<(Row, Option<Salt>)> {
        let or_none = |name: &str| match row.get(name)? {
            PyValue::None => Some(None),
            hex => text(Some(hex)).map(Some),
        };
        let commitment = match or_none("commitment")? {
            Some(hex) => Some(Commitment::from_hex(&hex)?),
            None => None,
        };
        let salt = match or_none("salt")? {
            Some(hex) => Some(Salt::from_hex(&hex)?),
            None => None,
        };
        let kept = Row {
            memory_id: text(row.get("memory_id"))?,
            version: Version {
                id: text(row.get("id"))?,
                parents: id_list(row.get("parents_json"))?,
                split_from: id_list(row.get("split_from_json"))?,
                restates: false,
                changes: 0,
            },
            commitment,
            device: PublicKey::from_hex(&text(row.get("device"))?)?,
            signature: text(row.get("signature"))?,
        };
        kept.is_whole().then_some((kept, salt))
    }

    /// The same version under this device's name.
    pub fn signed_again(&self, key: &DeviceKey) -> Result<Row, Fault> {
        Row::signed(key, &self.memory_id, self.version.clone(), self.commitment)
    }

    pub fn memory_id(&self) -> &str {
        &self.memory_id
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn device(&self) -> PublicKey {
        self.device
    }

    /// The same version of the same text, whoever signed it: two devices
    /// may each have made a merge or a split, and one that was paired again
    /// signs for the edits of devices its new list does not know.
    fn agrees(&self, other: &Row) -> bool {
        let of = |row: &Row| (row.version.parents.clone(), row.version.split_from.clone());
        of(self) == of(other) && self.commitment == other.commitment
    }
}

/// The signed versions of one memory: a [`History`] and a row for each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rows {
    history: History,
    rows: BTreeMap<String, Row>,
}

/// Is the text of `row` the one its parent stands at, or that less a link?
/// `said` names for each row the one that says what it stands at.
fn restates(held: &BTreeMap<String, Row>, said: &BTreeMap<&str, &str>, row: &Row) -> bool {
    let [parent] = row.version.parents.as_slice() else {
        return false;
    };
    let at = said.get(parent.as_str()).and_then(|id| held.get(*id));
    let commitment = row.commitment.map(Commitment::to_hex).unwrap_or_default();
    if row.version.id == unlink_id(&row.memory_id, parent, &commitment) {
        return true;
    }
    let said = |row: &Row| row.commitment.map(|c| c.text);
    at.is_some_and(|parent| said(parent).is_some() && said(parent) == said(row))
}

/// The row that says what each of `held` stands at: a merge says nothing.
fn said_by(held: &BTreeMap<String, Row>) -> BTreeMap<&str, &str> {
    ends(held.keys().map(String::as_str), |id| {
        match held.get(id)?.version.parents.as_slice() {
            [kept, _] => Some(kept.as_str()),
            _ => None,
        }
    })
}

/// Does each of `held` say a number of changes that a device can have come
/// to? One that was removed and restored in one version has the number of the
/// second. A device counts on from what was done to the same text in another
/// memory, a copy or the one it was split off, which these do not show.
fn check_changes(held: &BTreeMap<String, Row>) -> Result<(), Fault> {
    let said = said_by(held);
    let versions = u32::try_from(held.len()).unwrap_or(MOST_CHANGES);
    let most = (MOST_CHANGES + 1).saturating_add(versions);
    for row in held.values() {
        let changes = row.version.changes;
        let is_one = match row.version.parents.as_slice() {
            [parent] if row.version.restates => {
                let before = said.get(parent.as_str()).and_then(|id| held.get(*id));
                before.is_some_and(|before| before.version.changes <= changes) && changes <= most
            }
            [] if !row.version.split_from.is_empty() => changes <= MOST_CHANGES + 1,
            [_, _] => true,
            _ => changes <= 1,
        };
        if !is_one {
            return Err(Fault::Misshapen(row.version.id.clone()));
        }
    }
    Ok(())
}

impl Rows {
    pub fn of(memory_id: &str, rows: impl IntoIterator<Item = Row>) -> Result<Rows, Fault> {
        let mut held: BTreeMap<String, Row> = BTreeMap::new();
        for row in rows {
            let id = row.version.id.clone();
            if row.memory_id != memory_id {
                return Err(Fault::Misshapen(id));
            }
            match held.get(&id) {
                Some(one) if !one.agrees(&row) => return Err(Fault::TwoUnderOneId(id)),
                Some(_) => {}
                None => {
                    held.insert(id, row);
                }
            }
        }
        let said = said_by(&held);
        let restating: BTreeSet<String> = held
            .values()
            .filter(|row| restates(&held, &said, row))
            .map(|row| row.version.id.clone())
            .collect();
        for row in held.values_mut() {
            row.version.restates = restating.contains(&row.version.id);
            row.version.changes = row.commitment.map_or(0, |c| c.changes);
        }
        check_changes(&held)?;
        let history = History::of(memory_id, held.values().map(|r| r.version.clone()))?;
        Ok(Rows {
            history,
            rows: held,
        })
    }

    /// The rows of `settled`, which [`super::merge::merge`] made of these
    /// and `theirs`: both sides', and the merge version signed here when
    /// neither had it.
    pub fn settled(
        &self,
        theirs: &Rows,
        settled: &History,
        key: &DeviceKey,
    ) -> Result<Rows, Fault> {
        let id = settled.memory_id();
        let mut rows: Vec<Row> = self.rows().chain(theirs.rows()).cloned().collect();
        for version in settled.versions() {
            if !self.rows.contains_key(&version.id) && !theirs.rows.contains_key(&version.id) {
                rows.push(Row::signed(key, id, version.clone(), None)?);
            }
        }
        Rows::of(id, rows)
    }

    /// The rows of `split`, a memory that keeps the text these stand at.
    pub fn split_off(&self, split: &History, key: &DeviceKey) -> Result<Rows, Fault> {
        let id = split.memory_id();
        // A split says a number of changes that is no higher than may be.
        let said = |changes| self.commitment().map(|one| Commitment { changes, ..one });
        let rows = split
            .versions()
            .map(|v| Row::signed(key, id, v.clone(), said(v.changes)))
            .collect::<Result<Vec<_>, _>>()?;
        Rows::of(id, rows)
    }

    /// The row of these with their links to a forgotten memory taken out,
    /// which left `content`. It is under a salt of its own: with the one
    /// before, a guess at the link's note could be tested.
    pub fn unlinked(&self, key: &DeviceKey, salt: Salt, content: &PyValue) -> Result<Row, Fault> {
        let id = self.history.memory_id();
        let head = self.history.head();
        let commitment = salt
            .commit_as(content, self.changes_to(content, 0))
            .ok_or_else(|| Fault::Misshapen(head.to_owned()))?;
        let version = Version {
            id: unlink_id(id, head, &commitment.to_hex()),
            parents: vec![head.to_owned()],
            split_from: Vec::new(),
            restates: false,
            changes: 0,
        };
        Row::signed(key, id, version, Some(commitment))
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.values()
    }

    /// What was said of where the memory stands.
    fn commitment(&self) -> Option<Commitment> {
        let said = self.history.said_by(self.history.head());
        self.rows.get(said)?.commitment
    }

    /// How often the text the memory stands at was removed or restored, once
    /// it stands as `content` does ([`History::changes_to`]).
    pub fn changes_to(&self, content: &PyValue, known: u32) -> u32 {
        self.history.changes_to(is_removed(content), known)
    }

    /// Does `content` have the text that the memory stands at, of which
    /// `salt` is the salt?
    pub fn is_restated(&self, salt: Salt, content: &PyValue) -> bool {
        self.commitment()
            .zip(salt.commit_text(content))
            .is_some_and(|(said, is)| bool::from(said.text.ct_eq(&is)))
    }

    /// Did these do nothing since what `other` holds, but take links to
    /// forgotten memories out?
    pub fn is_only_unlinked_since(&self, other: &History) -> bool {
        let mut since = self
            .rows
            .values()
            .filter(|row| !other.holds(&row.version.id));
        since.all(|row| match row.version.parents.as_slice() {
            [parent] => {
                let said = row.commitment.map(Commitment::to_hex).unwrap_or_default();
                row.version.id == unlink_id(&row.memory_id, parent, &said)
            }
            _ => false,
        })
    }

    /// Is `content`, sent with `salt`, the text the memory stands at?
    pub fn is_text(&self, salt: Salt, content: &PyValue) -> bool {
        self.commitment()
            .is_some_and(|said| said.is_of(salt, content))
    }

    /// Is `content` what the `version` said, of which `salt` is the salt?
    pub fn says(&self, version: &str, salt: Salt, content: &PyValue) -> bool {
        let said = self.rows.get(version).and_then(|row| row.commitment);
        said.is_some_and(|said| said.is_of(salt, content))
    }
}

/// What follows the time of a forget that a prune made.
const PRUNED: &str = " prune";

/// A forget as a device signed it.
///
/// One that a prune made says so behind its time. The memory had been removed
/// for long where it was made, and nobody named it: a device where it stands
/// asks its owner first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forget {
    memory_id: String,
    at: String,
    device: PublicKey,
    signature: String,
}

impl Forget {
    pub fn signed(key: &DeviceKey, memory_id: &str, at: &DateTime) -> Result<Forget, Fault> {
        Forget::signed_as(key, memory_id, at, false)
    }

    /// [`Forget::signed`], for a prune where `is_pruned`.
    pub fn signed_as(
        key: &DeviceKey,
        memory_id: &str,
        at: &DateTime,
        is_pruned: bool,
    ) -> Result<Forget, Fault> {
        let fault = || Fault::NotAnId(memory_id.to_owned());
        if !is_valid_ulid(&unicode::cps(memory_id)) {
            return Err(fault());
        }
        let how = if is_pruned { PRUNED } else { "" };
        let mut forget = Forget {
            memory_id: memory_id.to_owned(),
            at: format!("{}{how}", at.isoformat_utc()),
            device: key.public(),
            signature: String::new(),
        };
        forget.signature = key.sign(FORGET, &forget.body()).ok_or_else(fault)?;
        Ok(forget)
    }

    fn body(&self) -> PyValue {
        PyValue::Dict(vec![
            field("at", PyValue::str(&self.at)),
            field("device", PyValue::str(&self.device.to_hex())),
            field("memory_id", PyValue::str(&self.memory_id)),
        ])
    }

    pub fn sent(&self) -> PyValue {
        sealed(self.body(), &self.signature)
    }

    /// The row a store keeps of it.
    pub fn row(&self) -> PyValue {
        PyValue::Dict(vec![
            field("memory_id", PyValue::str(&self.memory_id)),
            field("at", PyValue::str(&self.at)),
            field("device", PyValue::str(&self.device.to_hex())),
            field("signature", PyValue::str(&self.signature)),
        ])
    }

    /// What a store kept as [`Forget::row`], its signature not checked
    /// again.
    pub fn stored(row: &PyValue) -> Option<Forget> {
        Some(Forget {
            memory_id: text(row.get("memory_id"))?,
            at: text(row.get("at"))?,
            device: PublicKey::from_hex(&text(row.get("device"))?)?,
            signature: text(row.get("signature"))?,
        })
    }

    pub fn read(devices: &Devices, sent: &PyValue) -> Result<Forget, Unread> {
        let (body, device, signature) = opened(devices, FORGET, sent)?;
        let parsed = || {
            let forget = Forget {
                memory_id: text(body.get("memory_id"))
                    .filter(|id| is_valid_ulid(&unicode::cps(id)))?,
                at: text(body.get("at"))
                    .filter(|at| is_time(at.strip_suffix(PRUNED).unwrap_or(at)))?,
                device,
                signature,
            };
            (forget.sent() == *sent).then_some(forget)
        };
        parsed().ok_or(Unread::Newer)
    }

    pub fn memory_id(&self) -> &str {
        &self.memory_id
    }

    /// When it was made.
    pub fn at(&self) -> &str {
        self.at.strip_suffix(PRUNED).unwrap_or(&self.at)
    }

    pub fn is_pruned(&self) -> bool {
        self.at.ends_with(PRUNED)
    }

    /// [`Forget::is_pruned`] of one as it is sent, its signature not checked.
    pub fn says_pruned(sent: &PyValue) -> bool {
        let at = text(sent.get("body").and_then(|body| body.get("at")));
        at.is_some_and(|at| at.ends_with(PRUNED))
    }

    pub fn device(&self) -> PublicKey {
        self.device
    }
}

/// A UTC time as this build writes one, so that what is kept for good
/// holds nothing else.
fn is_time(at: &str) -> bool {
    at.ends_with('Z')
        && DateTime::from_isoformat(&unicode::cps(at)).is_ok_and(|t| t.isoformat_utc() == at)
}
