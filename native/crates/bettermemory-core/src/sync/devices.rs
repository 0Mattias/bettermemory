//! The list of an owner's devices, and who may change it.
//!
//! One device, the admin, signs the list; the others were shown its key
//! when they were paired ([`crate::sync::pairing`]) and take no list from
//! any other. The list travels with every sync, so any device can pass on
//! what the admin signed.
//!
//! A removal is for good. A list has a revision, and the highest stands,
//! but a device also keeps every key any list of the admin's ever removed
//! ([`Devices::removed`]). So a removed device that sends an older list
//! changes nothing, and neither does an admin whose own list went back to
//! an old backup: what it removes from there on is removed everywhere,
//! whatever its number, and [`Devices::settled`] has it sign a list that
//! says so.

use std::collections::BTreeSet;
use std::fmt;

use super::device::{DeviceKey, PublicKey};
use crate::json;
use crate::pyvalue::PyValue;
use crate::unicode;

/// What a list is signed as.
const WHAT: &str = "device list";
/// The most devices a list holds, and the most keys it says are removed.
pub const MOST_DEVICES: usize = 64;
pub const MOST_REMOVED: usize = 1024;
/// The most lists one device sends another: the one that stands, and those
/// that removed what it does not say is removed.
const MOST_LISTS: usize = 64;
/// The most characters of a device's name.
pub const MOST_NAME: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The key asked to sign is not the admin's.
    NotTheAdmin,
    /// The list is not signed by the admin this device was paired by.
    NotSigned,
    /// The list is not one this build writes.
    Misshapen,
    /// A name is one to [`MOST_NAME`] of `a-z`, `0-9` and `-`.
    Name,
    NameTaken,
    /// The key is listed already.
    KeyTaken,
    /// A removed device is paired again under a new key.
    KeyRemoved,
    /// The admin does not remove itself: another device starts a new list.
    IsTheAdmin,
    Unknown,
    Full,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refused::NotTheAdmin => "only the device that started the list can change it",
            Refused::NotSigned => "the device list is not signed by the device that started it",
            Refused::Misshapen => "the device list is not one this version writes",
            Refused::Name => "a device's name is 1 to 32 of a-z, 0-9 and -",
            Refused::NameTaken => "another device has that name",
            Refused::KeyTaken => "that device is on the list already",
            Refused::KeyRemoved => "that device was removed; reset it and pair it again",
            Refused::IsTheAdmin => "the device that started the list cannot be removed from it",
            Refused::Unknown => "no device on the list has that name",
            Refused::Full => "the device list is full",
        })
    }
}

impl std::error::Error for Refused {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub key: PublicKey,
}

/// A list as the admin signed it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct List {
    revision: u64,
    devices: Vec<Device>,
    removed: BTreeSet<PublicKey>,
    signature: String,
}

/// The devices as this one knows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Devices {
    admin: PublicKey,
    /// None on a device just paired, until the first list reaches it.
    list: Option<List>,
    /// Other lists of the admin's, each of which removed a key that `list`
    /// does not say is removed. An admin put back to an old backup makes
    /// such a pair, and only the signed list tells it what it had removed.
    others: Vec<List>,
    /// Every key `list` or one of `others` says is removed.
    removed: BTreeSet<PublicKey>,
}

pub(super) fn field(name: &str, value: PyValue) -> (PyValue, PyValue) {
    (PyValue::str(name), value)
}

fn keys(of: &BTreeSet<PublicKey>) -> PyValue {
    PyValue::List(of.iter().map(|k| PyValue::str(&k.to_hex())).collect())
}

fn body(
    admin: PublicKey,
    revision: u64,
    devices: &[Device],
    removed: &BTreeSet<PublicKey>,
) -> PyValue {
    let key = |k: &PublicKey| PyValue::str(&k.to_hex());
    PyValue::Dict(vec![
        field("admin", key(&admin)),
        field(
            "devices",
            PyValue::List(
                devices
                    .iter()
                    .map(|d| {
                        PyValue::Dict(vec![
                            field("key", key(&d.key)),
                            field("name", PyValue::str(&d.name)),
                        ])
                    })
                    .collect(),
            ),
        ),
        field("removed", keys(removed)),
        field("revision", PyValue::int(i128::from(revision))),
    ])
}

pub(super) fn text(value: Option<&PyValue>) -> Option<String> {
    match value? {
        PyValue::Str(s) => unicode::to_string(s),
        _ => None,
    }
}

fn is_name(name: &str) -> bool {
    (1..=MOST_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

impl Devices {
    /// A new list, started and signed on this device: the admin's.
    pub fn started(key: &DeviceKey, name: &str) -> Result<Devices, Refused> {
        if !is_name(name) {
            return Err(Refused::Name);
        }
        let own = Device {
            name: name.to_owned(),
            key: key.public(),
        };
        Devices::paired(key.public()).signed(key, vec![own])
    }

    /// What a device knows when `admin` has just paired it.
    pub fn paired(admin: PublicKey) -> Devices {
        Devices {
            admin,
            list: None,
            others: Vec::new(),
            removed: BTreeSet::new(),
        }
    }

    /// The row a store keeps of them.
    pub fn row(&self) -> PyValue {
        PyValue::Dict(vec![
            field("admin", PyValue::str(&self.admin.to_hex())),
            field(
                "list_json",
                self.list.as_ref().map_or(PyValue::None, |l| self.sealed(l)),
            ),
            field(
                "removed_json",
                PyValue::List(self.others.iter().map(|l| self.sealed(l)).collect()),
            ),
        ])
    }

    /// What a store kept as [`Devices::row`], each list's signature checked
    /// again.
    pub fn stored(admin: &str, list: Option<&str>, others: &str) -> Result<Devices, Refused> {
        let admin = PublicKey::from_hex(admin).ok_or(Refused::Misshapen)?;
        let load = |text: &str| json::loads(&unicode::cps(text)).map_err(|_| Refused::Misshapen);
        let mut lists = match load(others)? {
            PyValue::List(ref lists) => lists.clone(),
            _ => return Err(Refused::Misshapen),
        };
        if let Some(list) = list {
            lists.push(load(list)?);
        }
        let mut devices = Devices::paired(admin);
        devices.take(&lists)?;
        Ok(devices)
    }

    fn signed(mut self, key: &DeviceKey, devices: Vec<Device>) -> Result<Devices, Refused> {
        if key.public() != self.admin {
            return Err(Refused::NotTheAdmin);
        }
        if devices.len() > MOST_DEVICES || self.removed.len() > MOST_REMOVED {
            return Err(Refused::Full);
        }
        let revision = self.revision().checked_add(1).ok_or(Refused::Full)?;
        let body = body(self.admin, revision, &devices, &self.removed);
        self.list = Some(List {
            revision,
            devices,
            removed: self.removed.clone(),
            signature: key.sign(WHAT, &body).ok_or(Refused::Misshapen)?,
        });
        // The new list names every removal, so it needs no other beside it.
        self.others.clear();
        Ok(self)
    }

    /// The list with one more device on it.
    pub fn with(&self, admin: &DeviceKey, name: &str, key: PublicKey) -> Result<Devices, Refused> {
        if !is_name(name) {
            return Err(Refused::Name);
        }
        if self.removed.contains(&key) {
            return Err(Refused::KeyRemoved);
        }
        let mut devices: Vec<Device> = self.listed().cloned().collect();
        if devices.iter().any(|d| d.key == key) {
            return Err(Refused::KeyTaken);
        }
        if devices.iter().any(|d| d.name == name) {
            return Err(Refused::NameTaken);
        }
        devices.push(Device {
            name: name.to_owned(),
            key,
        });
        self.clone().signed(admin, devices)
    }

    /// The list without the device `name`, whose key no list takes again.
    pub fn without(&self, admin: &DeviceKey, name: &str) -> Result<Devices, Refused> {
        let key = self
            .listed()
            .find(|d| d.name == name)
            .ok_or(Refused::Unknown)?
            .key;
        if key == self.admin {
            return Err(Refused::IsTheAdmin);
        }
        let mut next = self.clone();
        next.removed.insert(key);
        let devices = next.listed().cloned().collect();
        next.signed(admin, devices)
    }

    /// What [`Devices::sent`] gave on another device, taken in: its
    /// removals always, its devices when it is the later list. Whether
    /// anything changed. Of two lists of one revision every device takes
    /// the same.
    pub fn receive(&mut self, sent: &str) -> Result<bool, Refused> {
        match json::loads(&unicode::cps(sent)) {
            Ok(PyValue::List(ref lists)) if (1..=MOST_LISTS).contains(&lists.len()) => {
                self.take(lists)
            }
            _ => Err(Refused::Misshapen),
        }
    }

    fn take(&mut self, lists: &[PyValue]) -> Result<bool, Refused> {
        let mut all: Vec<List> = lists
            .iter()
            .map(|list| self.read(list))
            .collect::<Result<_, _>>()?;
        let before = self.clone();
        all.extend(self.list.take());
        all.append(&mut self.others);
        all.sort_by(|a, b| (b.revision, &b.signature).cmp(&(a.revision, &a.signature)));
        let mut all = all.into_iter();
        self.list = all.next();
        if let Some(list) = &self.list {
            self.removed.clone_from(&list.removed);
        }
        for other in all {
            if !other.removed.is_subset(&self.removed) {
                self.removed.extend(&other.removed);
                self.others.push(other);
            }
        }
        Ok(*self != before)
    }

    fn read(&self, sent: &PyValue) -> Result<List, Refused> {
        let signature = text(sent.get("signature")).ok_or(Refused::Misshapen)?;
        let claimed = sent.get("list").ok_or(Refused::Misshapen)?;
        // Nothing of the list is looked at before who signed it is known.
        if !self.admin.signed(WHAT, claimed, &signature) {
            return Err(Refused::NotSigned);
        }
        self.parsed(claimed, signature).ok_or(Refused::Misshapen)
    }

    fn parsed(&self, claimed: &PyValue, signature: String) -> Option<List> {
        let items = |name| match claimed.get(name) {
            Some(PyValue::List(items)) => Some(items),
            _ => None,
        };
        let key = |value| PublicKey::from_hex(&text(value)?);
        let Some(PyValue::Int(revision)) = claimed.get("revision") else {
            return None;
        };
        let list = List {
            revision: revision.parse().ok()?,
            devices: items("devices")?
                .iter()
                .map(|d| {
                    Some(Device {
                        name: text(d.get("name")).filter(|n| is_name(n))?,
                        key: key(d.get("key"))?,
                    })
                })
                .collect::<Option<_>>()?,
            removed: items("removed")?
                .iter()
                .map(|k| key(Some(k)))
                .collect::<Option<_>>()?,
            signature,
        };
        // What this build would sign for it, and nothing beside: a field a
        // later build added is not dropped without a word.
        let same = body(self.admin, list.revision, &list.devices, &list.removed);
        (same == *claimed).then_some(list)
    }

    /// The lists as they are sent, the one that stands first. None on a
    /// device that has none yet.
    pub fn sent(&self) -> Option<String> {
        let list = self.list.as_ref()?;
        let lists = std::iter::once(list).chain(&self.others);
        json::canonical_payload(&PyValue::List(lists.map(|l| self.sealed(l)).collect())).ok()
    }

    fn sealed(&self, list: &List) -> PyValue {
        let body = body(self.admin, list.revision, &list.devices, &list.removed);
        PyValue::Dict(vec![
            field("list", body),
            field("signature", PyValue::str(&list.signature)),
        ])
    }

    /// On the admin, once it has heard from the others: a list that names
    /// every removal it knows of, when the one that stands does not. None
    /// where nothing is to be done.
    pub fn settled(&self, admin: &DeviceKey) -> Result<Option<Devices>, Refused> {
        match &self.list {
            Some(_) if !self.others.is_empty() => {
                let devices = self.listed().cloned().collect();
                self.clone().signed(admin, devices).map(Some)
            }
            _ => Ok(None),
        }
    }

    pub fn admin(&self) -> PublicKey {
        self.admin
    }

    pub fn revision(&self) -> u64 {
        self.list.as_ref().map_or(0, |l| l.revision)
    }

    /// The devices this one syncs with, itself among them.
    pub fn listed(&self) -> impl Iterator<Item = &Device> {
        self.list
            .iter()
            .flat_map(|l| &l.devices)
            .filter(|d| !self.removed.contains(&d.key))
    }

    /// The device `key` is, if it may be spoken to.
    pub fn named(&self, key: PublicKey) -> Option<&Device> {
        self.listed().find(|d| d.key == key)
    }

    /// Is `key` on the list, or was it removed from it?
    pub fn knew(&self, key: PublicKey) -> bool {
        self.removed.contains(&key) || self.named(key).is_some()
    }

    /// Every key a list of the admin's ever removed.
    pub fn removed(&self) -> &BTreeSet<PublicKey> {
        &self.removed
    }
}
