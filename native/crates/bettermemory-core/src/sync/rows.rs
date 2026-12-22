//! What a device signs about a memory: its versions and its forget.
//!
//! A version's row names the memory, the version, what it was made from and
//! the device, and is signed by it. It holds none of the text, but it must
//! say which text it is, or a device that passes a version on could put
//! another text under it. A plain hash would say too much: whoever keeps
//! the row could test a guess at a text long gone. So the row holds a
//! [`Commitment`], an HMAC-SHA256 of the text under a [`Salt`] drawn for
//! that version. The salt travels with the text and is kept and erased with
//! it, and without it the commitment fits every text alike.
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

use std::collections::BTreeMap;
use std::fmt;
use std::io;

use subtle::ConstantTimeEq;

use super::device::{unhex, DeviceKey, PublicKey, FORMAT};
use super::devices::{field, text, Devices};
use super::history::{Fault, History, Version};
use crate::datetime::DateTime;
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

/// 32 random bytes that belong to one version's text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Salt([u8; 32]);

impl fmt::Debug for Salt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Salt(..)")
    }
}

impl Salt {
    pub fn draw() -> io::Result<Salt> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Salt(bytes))
    }

    pub fn from_hex(text: &str) -> Option<Salt> {
        unhex(text).map(Salt)
    }

    pub fn to_hex(self) -> String {
        hex(&self.0)
    }

    /// What a row says of `content`, all of the memory that travels and
    /// whether it is removed. None for a content JSON does not hold.
    pub fn commit(self, content: &PyValue) -> Option<Commitment> {
        let text = json::canonical_payload(content).ok()?;
        Some(Commitment(hmac_sha256(&self.0, &[text.as_bytes()])))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commitment([u8; 32]);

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
            .map_or(PyValue::None, |c| PyValue::str(&hex(&c.0)));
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
                hash => Some(Commitment(unhex(&text(Some(hash))?)?)),
            };
            let row = Row {
                memory_id: text(body.get("memory_id"))?,
                version: Version {
                    id: text(body.get("id"))?,
                    parents: id_list(body.get("parents"))?,
                    split_from: id_list(body.get("split_from"))?,
                },
                commitment,
                device,
                signature,
            };
            (row.is_whole() && row.sent() == *sent).then_some(row)
        };
        parsed().ok_or(Unread::Newer)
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

    /// The same version, whoever signed it: two devices may each have made
    /// a merge or a split, but an edit is one device's.
    fn agrees(&self, other: &Row) -> bool {
        let one_maker = self.version.parents.len() < 2 && self.version.split_from.is_empty();
        self.version == other.version
            && self.commitment == other.commitment
            && (!one_maker || self.device == other.device)
    }
}

/// The signed versions of one memory: a [`History`] and a row for each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rows {
    history: History,
    rows: BTreeMap<String, Row>,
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
        let rows = split
            .versions()
            .map(|v| Row::signed(key, id, v.clone(), self.commitment()))
            .collect::<Result<Vec<_>, _>>()?;
        Rows::of(id, rows)
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.values()
    }

    /// What the head's text was committed to.
    fn commitment(&self) -> Option<Commitment> {
        let edit = self.history.text_of(self.history.head());
        self.rows.get(edit)?.commitment
    }

    /// Is `content`, sent with `salt`, the text the memory stands at?
    pub fn is_text(&self, salt: Salt, content: &PyValue) -> bool {
        self.commitment()
            .zip(salt.commit(content))
            .is_some_and(|(said, is)| bool::from(said.0.ct_eq(&is.0)))
    }
}

/// A forget as a device signed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forget {
    memory_id: String,
    at: String,
    device: PublicKey,
    signature: String,
}

impl Forget {
    pub fn signed(key: &DeviceKey, memory_id: &str, at: &DateTime) -> Result<Forget, Fault> {
        let fault = || Fault::NotAnId(memory_id.to_owned());
        if !is_valid_ulid(&unicode::cps(memory_id)) {
            return Err(fault());
        }
        let mut forget = Forget {
            memory_id: memory_id.to_owned(),
            at: at.isoformat_utc(),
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

    pub fn read(devices: &Devices, sent: &PyValue) -> Result<Forget, Unread> {
        let (body, device, signature) = opened(devices, FORGET, sent)?;
        let parsed = || {
            let forget = Forget {
                memory_id: text(body.get("memory_id"))
                    .filter(|id| is_valid_ulid(&unicode::cps(id)))?,
                at: text(body.get("at")).filter(|at| is_time(at))?,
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

    pub fn at(&self) -> &str {
        &self.at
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
