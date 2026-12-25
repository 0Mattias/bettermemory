//! `device add`, `remove` and `reset`, on an open store.
//!
//! [`add`] runs on the device that keeps the list, the admin, and [`join`]
//! on the one that is added, over a stream between them. The two show each
//! other their keys as [`crate::sync::pairing`] has it, and a person compares
//! six words and says yes on both ([`Ask`]).
//!
//! The yes is asked for on both because each has something to lose. Were it
//! asked on the admin alone, someone in between who is turned away there
//! could still give the new device a list of their own. Each yes is signed
//! with the device's key, over the two keys and the numbers just drawn, so
//! nobody in between can say it for a device whose owner said no.
//!
//! 1. the first three messages are those of [`crate::sync::pairing`];
//! 2. `agreed`, from the new device: its yes, and the admin's list where it
//!    has one already. An admin put back to an old backup hears so what it
//!    had removed since;
//! 3. `list`, from the admin: its yes, and the list with the new device on
//!    it, which the admin's store has kept by then;
//! 4. `joined`, from the new device, whose store has kept the list as well.
//!
//! What breaks before 3 leaves both as they were. What breaks after it
//! leaves the new device on a list it does not have, or both paired and one
//! not knowing it. Adding the device again under the same name mends either:
//! its key is on the list already, and the list is sent.
//!
//! The admin keeps the list before it sends it. The other way round, a
//! device could follow a list that its admin does not know of.
//!
//! There is no time limit here, and a person may take minutes to answer.
//! Whoever opens the stream gives it one. The store is not held meanwhile.

use std::io::{Read, Write};

use super::create::Provider;
use super::exchange::{astray, refused, text, Answer, Lend, Line, Stopped, A_COPY};
use super::met;
use super::open::WritableStore;
use super::paired::{self, device_key, dict, drop_lists, keep};
use super::tracked::Unchecked;
use super::tx::Transaction;
use super::writers::RecordWriteError;
use crate::lexicon::hex;
use crate::pyvalue::PyValue;
use crate::sync::device::{self, unhex, DeviceKey, PublicKey};
use crate::sync::devices::{Devices, Refused};
use crate::sync::pairing::{self as words, Answering, Nonce, Opening, Reveal, WORDS};
use crate::sync::wire::{WireError, MOST_GREETING, PROTOCOL};

/// What a device signs to say yes to another.
const WHAT: &str = "pairing";

const NOT_THE_SAME: &str = "the words were not said to be the same, so nothing was paired";

/// The six words both screens show.
pub type Words = [&'static str; WORDS];

/// The owner, at the keyboard of this device.
pub trait Ask {
    /// Does the other screen show the same words?
    fn same(&mut self, words: &Words) -> bool;

    /// These are from before the store got a new key, and stay on this device
    /// as nothing shows that they were not changed. Are they all as their
    /// owner left them? Asked once a pairing is done, where there are any.
    fn vouch(&mut self, unchecked: &Unchecked) -> bool;
}

/// What a device is called on the list, and what this one is called when
/// it starts the list with it.
#[derive(Clone, Copy, Debug)]
pub struct Names<'a> {
    pub own: &'a str,
    pub other: &'a str,
}

/// A pairing that is done on both devices.
#[derive(Debug)]
pub struct Added {
    /// The list both follow now.
    pub devices: Devices,
    /// How many memories from before the store's key its owner vouched for
    /// ([`Ask::vouch`]). An error here is about them alone: the two are
    /// paired, and [`own_again`] asks again.
    pub vouched: Result<usize, RecordWriteError>,
}

/// What both sides know once the words are shown. A yes is signed over it.
struct Talk {
    admin: PublicKey,
    admin_nonce: Nonce,
    other: PublicKey,
    other_nonce: Nonce,
}

impl Talk {
    /// What is signed under the message `kind`, which carries `list`.
    fn body(&self, kind: &str, list: Option<&str>) -> PyValue {
        dict(vec![
            ("admin", PyValue::str(&self.admin.to_hex())),
            ("admin_nonce", PyValue::str(&hex(&self.admin_nonce))),
            ("device", PyValue::str(&self.other.to_hex())),
            ("device_nonce", PyValue::str(&hex(&self.other_nonce))),
            ("kind", PyValue::str(kind)),
            ("list", list.map_or(PyValue::None, PyValue::str)),
            ("protocol", PyValue::int(i128::from(PROTOCOL))),
        ])
    }

    fn say<S: Read + Write>(
        &self,
        line: &mut Line<'_, S>,
        key: &DeviceKey,
        kind: &str,
        list: Option<&str>,
    ) -> Answer<()> {
        let proof = key.sign(WHAT, &self.body(kind, list)).ok_or_else(astray)?;
        let with = vec![
            ("list", list.map_or(PyValue::None, PyValue::str)),
            ("proof", PyValue::str(&proof)),
        ];
        tell(line, kind, with)
    }

    /// The list in the message `kind` that `from` signed.
    fn hear<S: Read + Write>(
        &self,
        line: &mut Line<'_, S>,
        from: PublicKey,
        kind: &str,
    ) -> Answer<Option<String>> {
        let said = line.hear_a(kind)?;
        let list = match said.get("list") {
            Some(PyValue::None) => None,
            list => Some(text(list).ok_or_else(astray)?),
        };
        let proof = text(said.get("proof")).unwrap_or_default();
        if from.signed(WHAT, &self.body(kind, list.as_deref()), &proof) {
            Ok(list)
        } else {
            Err(refused(
                "what came was not signed by the device the words are of, so it was not taken",
            ))
        }
    }
}

/// Send a message. Where the other side is gone, why it stopped, if it said
/// so before: that is worth more than that the line is lost.
fn tell<S: Read + Write>(
    line: &mut Line<'_, S>,
    kind: &str,
    with: Vec<(&str, PyValue)>,
) -> Answer<()> {
    match line.say(kind, with) {
        Err(Stopped::Wire(WireError::Lost(lost))) => match line.hear() {
            Err(Stopped::There(why)) => Err(Stopped::There(why)),
            _ => Err(WireError::Lost(lost).into()),
        },
        said => said,
    }
}

fn bytes(value: Option<&PyValue>) -> Answer<[u8; 32]> {
    text(value).and_then(|hex| unhex(&hex)).ok_or_else(astray)
}

fn key(value: Option<&PyValue>) -> Answer<PublicKey> {
    PublicKey::from_bytes(bytes(value)?).ok_or_else(astray)
}

fn no_random(e: impl ToString) -> Stopped {
    refused(format!("no random numbers: {}", e.to_string()))
}

fn begin<'s>(
    store: &'s mut WritableStore,
    provider: &'s mut dyn Provider,
) -> Answer<Transaction<'s>> {
    Ok(store.begin(provider).map_err(RecordWriteError::from)?)
}

fn commit(tx: Transaction<'_>) -> Answer<()> {
    tx.commit().map_err(RecordWriteError::from)?;
    Ok(())
}

/// This store's device key, and its list. A store with no list that has no
/// key draws one. One that is on a list and lost its key says so: drawn
/// anew, it would be another device.
fn own(tx: &mut Transaction<'_>) -> Answer<(DeviceKey, Option<Devices>)> {
    let devices = paired::devices(tx.connection())?;
    if devices.is_some() {
        return Ok((device_key(tx)?, devices));
    }
    let store = tx.store_mut();
    let key = device::load_or_create(store.keys_dir(), store.store_id()).map_err(|e| {
        refused(format!(
            "the store's device key: {e}; `bettermemory device reset` makes a new one"
        ))
    })?;
    Ok((key, None))
}

/// The same when the words were compared, in the transaction that goes by
/// them. Another process can have reset the store meanwhile.
fn still_own(tx: &mut Transaction<'_>, was: PublicKey) -> Answer<(DeviceKey, Option<Devices>)> {
    let (key, devices) = own(tx)?;
    if key.public() != was {
        return Err(refused("this device got a new key meanwhile; add it again"));
    }
    Ok((key, devices))
}

/// The list with `key` on it as `name`: as it is when it is there already.
fn with(devices: Devices, admin: &DeviceKey, name: &str, key: PublicKey) -> Answer<Devices> {
    match devices.named(key).map(|device| device.name.clone()) {
        Some(known) if known == name => Ok(devices),
        Some(known) => Err(refused(format!(
            "that device is on the list already, as {known}"
        ))),
        None => devices.with(admin, name, key).map_err(refused),
    }
}

/// The list this device keeps as its admin: `devices`, or a new one with this
/// device on it as `name`.
fn list_of(own: &DeviceKey, devices: Option<Devices>, name: &str) -> Answer<Devices> {
    let devices = match devices {
        Some(devices) => devices,
        None => Devices::started(own, name).map_err(refused)?,
    };
    if devices.admin() != own.public() {
        return Err(refused(Refused::NotTheAdmin));
    }
    Ok(devices)
}

/// Add the device at the other end of `stream`, which [`join`]s, once its
/// owner has said on both that they show the same words. The first device
/// added starts the list, with this one on it as `names.own`; after that
/// this one keeps the name it has.
pub fn add<S: Read + Write>(
    store: &mut impl Lend,
    stream: &mut S,
    names: Names<'_>,
    ask: &mut impl Ask,
) -> Result<Added, Stopped> {
    let (own, devices) = list_to_add_to(store, names)?;
    let mut line = Line {
        stream,
        most: MOST_GREETING,
    };
    let done = add_over(store, &mut line, (&own, devices), names, ask);
    let devices = done.inspect_err(|why| line.stop(why))?;
    Ok(Added {
        devices,
        vouched: own_again(store, ask),
    })
}

/// Could a device be added under `names`? Asked before anybody is called.
pub fn can_add(store: &mut impl Lend, names: Names<'_>) -> Result<(), Stopped> {
    list_to_add_to(store, names).map(|_| ())
}

/// The list to add to, once it is clear that `names` can be on it. Nothing
/// is said to the other device before that.
fn list_to_add_to(store: &mut impl Lend, names: Names<'_>) -> Answer<(DeviceKey, Devices)> {
    let (own, devices) = store.lend(|store, provider| own(&mut begin(store, provider)?))?;
    let devices = list_of(&own, devices, names.own)?;
    // The key is a stand-in: no list with it is kept.
    let stand_in = DeviceKey::from_seed(&[1; 32]).public();
    match devices.with(&own, names.other, stand_in) {
        // The one that has the name can be the device itself, added again.
        Ok(_) | Err(Refused::NameTaken) => Ok((own, devices)),
        Err(why) => Err(refused(why)),
    }
}

fn add_over<S: Read + Write>(
    store: &mut impl Lend,
    line: &mut Line<'_, S>,
    (own, devices): (&DeviceKey, Devices),
    names: Names<'_>,
    ask: &mut impl Ask,
) -> Answer<Devices> {
    line.open()?;
    let opening = Opening::new(own.public()).map_err(no_random)?;
    let commitment = PyValue::str(&hex(&opening.commitment()));
    tell(line, "pair", vec![("commitment", commitment)])?;
    let answer = line.hear_a("pair")?;
    let answer = words::Answer {
        key: key(answer.get("device"))?,
        nonce: bytes(answer.get("nonce"))?,
    };
    if answer.key == own.public() {
        return Err(refused(A_COPY));
    }
    // What the list has against this key is told before anyone compares.
    with(devices, own, names.other, answer.key)?;
    let (reveal, words) = opening.reveal(&answer);
    let talk = Talk {
        admin: own.public(),
        admin_nonce: reveal.nonce,
        other: answer.key,
        other_nonce: answer.nonce,
    };
    let shown = vec![
        ("device", PyValue::str(&reveal.key.to_hex())),
        ("nonce", PyValue::str(&hex(&reveal.nonce))),
    ];
    tell(line, "reveal", shown)?;
    if !ask.same(&words) {
        return Err(refused(NOT_THE_SAME));
    }
    let theirs = talk.hear(line, answer.key, "agreed")?;
    let next = store.lend(|store, provider| -> Answer<Devices> {
        let mut tx = begin(store, provider)?;
        let (own, devices) = still_own(&mut tx, own.public())?;
        let devices = match theirs {
            None => list_of(&own, devices, names.own)?,
            Some(theirs) => {
                let devices = heard(&own, devices, &theirs)?;
                // Also where the key is found to be removed by it.
                keep(&mut tx, &devices, None)?;
                devices
            }
        };
        let next = with(devices, &own, names.other, answer.key);
        if let Ok(next) = &next {
            keep(&mut tx, next, None)?;
        }
        commit(tx)?;
        next
    })?;
    let list = next.sent().ok_or_else(astray)?;
    talk.say(line, own, "list", Some(&list))
        .and_then(|()| talk.hear(line, answer.key, "joined"))
        .map_err(|why| unheard(names.other, &why))?;
    Ok(next)
}

/// The admin's list after `theirs`, which the new device had from this admin
/// before. A removal it names stands, also where this store was put back to
/// before it.
fn heard(own: &DeviceKey, devices: Option<Devices>, theirs: &str) -> Answer<Devices> {
    let mut devices = devices.unwrap_or_else(|| Devices::paired(own.public()));
    devices.receive(theirs).map_err(refused)?;
    Ok(devices)
}

/// The list is kept here, and nobody heard whether the other device has it.
fn unheard(name: &str, why: &Stopped) -> Stopped {
    refused(format!(
        "{name} is on the list now, but did not say that it has the list ({why}); add it again \
         under the same name"
    ))
}

/// Be added by the device at the other end of `stream`, which [`add`]s this
/// one, once its owner has said on both that they show the same words. From
/// then on this device follows that one's lists alone.
pub fn join<S: Read + Write>(
    store: &mut impl Lend,
    stream: &mut S,
    ask: &mut impl Ask,
) -> Result<Added, Stopped> {
    let (own, before) = store.lend(|store, provider| own(&mut begin(store, provider)?))?;
    let mut line = Line {
        stream,
        most: MOST_GREETING,
    };
    let done = join_over(store, &mut line, (&own, before), ask);
    let devices = done.inspect_err(|why| line.stop(why))?;
    Ok(Added {
        devices,
        vouched: own_again(store, ask),
    })
}

fn join_over<S: Read + Write>(
    store: &mut impl Lend,
    line: &mut Line<'_, S>,
    (own, before): (&DeviceKey, Option<Devices>),
    ask: &mut impl Ask,
) -> Answer<Devices> {
    line.open()?;
    let (kind, first) = line.hear()?;
    match kind.as_str() {
        "pair" => {}
        "hello" => {
            return Err(refused(
                "this device waits to be added, and does not sync now",
            ))
        }
        _ => return Err(astray()),
    }
    let answering =
        Answering::new(own.public(), bytes(first.get("commitment"))?).map_err(no_random)?;
    let answer = answering.answer();
    let shown = vec![
        ("device", PyValue::str(&answer.key.to_hex())),
        ("nonce", PyValue::str(&hex(&answer.nonce))),
    ];
    tell(line, "pair", shown)?;
    let reveal = line.hear_a("reveal")?;
    let reveal = Reveal {
        key: key(reveal.get("device"))?,
        nonce: bytes(reveal.get("nonce"))?,
    };
    let (admin, words) = answering
        .check(&reveal)
        .ok_or_else(|| refused("the other device changed its key while pairing"))?;
    if admin == own.public() {
        return Err(refused(A_COPY));
    }
    let before = follows(before, admin)?;
    if !ask.same(&words) {
        return Err(refused(NOT_THE_SAME));
    }
    let talk = Talk {
        admin,
        admin_nonce: reveal.nonce,
        other: own.public(),
        other_nonce: answer.nonce,
    };
    talk.say(line, own, "agreed", before.sent().as_deref())?;
    let list = talk.hear(line, admin, "list")?.ok_or_else(astray)?;
    let devices = store.lend(|store, provider| -> Answer<Devices> {
        let mut tx = begin(store, provider)?;
        let (own, now) = still_own(&mut tx, own.public())?;
        let mut devices = follows(now, admin)?;
        devices.receive(&list).map_err(refused)?;
        if devices.named(own.public()).is_none() {
            return Err(refused("the list that came does not name this device"));
        }
        keep(&mut tx, &devices, None)?;
        commit(tx)?;
        Ok(devices)
    })?;
    // It is paired by now, whether or not the other hears of it.
    let _ = talk.say(line, own, "joined", None);
    Ok(devices)
}

/// What this device has of `admin`'s lists. A device follows one admin.
fn follows(devices: Option<Devices>, admin: PublicKey) -> Answer<Devices> {
    let devices = devices.unwrap_or_else(|| Devices::paired(admin));
    if devices.admin() == admin {
        return Ok(devices);
    }
    Err(refused(
        "the device to add is paired already, under the list of another one; run \
         `bettermemory device reset` on it first",
    ))
}

/// Tell the owner of the memories that are from before this store got a new
/// key, where there are any, and make them this device's own again on their
/// yes. How many that were. Those that were changed in the store's file are
/// not among them, and wait for an edit each.
pub fn own_again(store: &mut impl Lend, ask: &mut impl Ask) -> Result<usize, RecordWriteError> {
    let found = store.lend(|store, provider| store.unchecked(provider))?;
    if found.is_empty() || !ask.vouch(&found) {
        return Ok(0);
    }
    let done = store.lend(|store, provider| store.own_again(provider, &found, None));
    done.map(|(ids, _)| ids.len())
}

/// Take the device `name` off the list, for good: its key is taken by no
/// list again. Only the admin can. The others hear of it at their next
/// exchange, and it keeps what it holds. What the list is now.
pub fn remove(store: &mut impl Lend, name: &str) -> Result<Devices, Stopped> {
    store.lend(|store, provider| {
        let mut tx = begin(store, provider)?;
        let devices = paired::devices(tx.connection())?
            .ok_or_else(|| refused("this device is not paired with another"))?;
        let next = devices
            .without(&device_key(&mut tx)?, name)
            .map_err(refused)?;
        keep(&mut tx, &next, None)?;
        commit(tx)?;
        Ok(next)
    })
}

/// Make this a device of its own again: a new key, and no list. Its
/// memories stay, and what it forgot stays forgotten: the next pairing signs
/// all of it again under the new key. This is for a copy of another device,
/// for one that is to follow another admin, and for one that was removed.
pub fn reset(store: &mut impl Lend) -> Result<(), Stopped> {
    store.lend(|store, provider| {
        let mut tx = begin(store, provider)?;
        // The key first, which no failure takes back. Were the list gone
        // and the key still the old one, a copy could be paired as the
        // device it was copied from. The other way round it is on no list,
        // and another reset ends it.
        let of = tx.store_mut();
        device::renew(of.keys_dir(), of.store_id())
            .map_err(|e| refused(format!("the store's device key: {e}")))?;
        drop_lists(&mut tx, None, None)?;
        met::drop_all(tx.connection())?;
        commit(tx)
    })
}
