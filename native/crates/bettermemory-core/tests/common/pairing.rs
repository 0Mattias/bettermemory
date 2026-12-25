//! Two stores that are paired over a line on this machine, the owner's
//! answers, and a store that lost its key.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;

use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::Stopped;
use bettermemory_core::store::open::open_for_writing_mut;
use bettermemory_core::store::pairing::{self, add, join, Added, Ask, Names, Words};
use bettermemory_core::store::tracked::Unchecked;
use bettermemory_core::store::writers::RecordWriteError;
use bettermemory_core::sync::device::{self, PublicKey};
use bettermemory_core::sync::devices::Devices;
use rusqlite::Connection;

use super::opened;
use super::owner::line;
use super::paired::{provider, unpaired, Paired, AT};
use super::written::instant;

/// An owner who gives these answers, and what they were shown.
#[derive(Default)]
pub struct Says {
    pub same: bool,
    pub vouch: bool,
    pub words: Option<Words>,
    /// The memories they were told of, each time.
    pub told: Vec<BTreeSet<String>>,
}

impl Says {
    pub fn yes() -> Says {
        Says {
            same: true,
            vouch: true,
            ..Says::default()
        }
    }

    pub fn no() -> Says {
        Says::default()
    }
}

impl Ask for Says {
    fn same(&mut self, words: &Words) -> bool {
        self.words = Some(*words);
        self.same
    }

    fn vouch(&mut self, unchecked: &Unchecked) -> bool {
        self.told.push(unchecked.ids().map(str::to_owned).collect());
        self.vouch
    }
}

pub type Ended = Result<Added, Stopped>;

pub fn adds(
    p: &mut Paired,
    end: &mut (impl Read + Write),
    names: Names<'_>,
    ask: &mut impl Ask,
) -> Ended {
    let mut clock = provider();
    add(
        &mut (&mut p.store, &mut clock as &mut dyn Provider),
        end,
        names,
        ask,
    )
}

pub fn joins(p: &mut Paired, end: &mut (impl Read + Write), ask: &mut impl Ask) -> Ended {
    let mut clock = provider();
    join(
        &mut (&mut p.store, &mut clock as &mut dyn Provider),
        end,
        ask,
    )
}

/// `mac` adds `other` as `name`, over a line that breaks after `bytes`.
pub fn pair_over(
    mac: &mut Paired,
    other: &mut Paired,
    name: &str,
    (here, there): (&mut impl Ask, &mut (impl Ask + Send)),
    bytes: usize,
) -> [Ended; 2] {
    let (mut one, mut end) = line(bytes);
    std::thread::scope(|scope| {
        let joined = scope.spawn(move || joins(other, &mut end, there));
        let added = adds(
            mac,
            &mut one,
            Names {
                own: "mac",
                other: name,
            },
            here,
        );
        // The other end hears that this one is gone.
        drop(one);
        [added, joined.join().expect("it joins")]
    })
}

/// The same, and it goes well. What each owner was shown.
pub fn pair(mac: &mut Paired, other: &mut Paired, name: &str) -> [Says; 2] {
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let ends = pair_over(mac, other, name, (&mut here, &mut there), usize::MAX);
    let [added, joined] = ends.map(|end| end.expect("paired"));
    assert_eq!(added.devices, joined.devices);
    assert!(here.words.is_some() && here.words == there.words);
    let vouched = |added: &Added, says: &Says| {
        let told = says.told.first().map_or(0, BTreeSet::len);
        assert_eq!(*added.vouched.as_ref().expect("asked"), told);
    };
    vouched(&added, &here);
    vouched(&joined, &there);
    [here, there]
}

pub fn why(ended: Ended) -> String {
    ended.expect_err("it stops").to_string()
}

pub fn remove(p: &mut Paired, name: &str) -> Result<Devices, String> {
    pairing::remove(
        &mut (&mut p.store, &mut provider() as &mut dyn Provider),
        name,
    )
    .map_err(|e| e.to_string())
}

pub fn reset(p: &mut Paired) -> Result<(), String> {
    pairing::reset(&mut (&mut p.store, &mut provider() as &mut dyn Provider))
        .map_err(|e| e.to_string())
}

pub fn own_again(p: &mut Paired, ask: &mut impl Ask) -> Result<usize, RecordWriteError> {
    pairing::own_again(
        &mut (&mut p.store, &mut provider() as &mut dyn Provider),
        ask,
    )
}

/// The list the store keeps.
pub fn list_of(p: &Paired) -> Option<Devices> {
    bettermemory_core::store::paired::devices(p.store.connection()).expect("read")
}

pub fn names_of(p: &Paired) -> Vec<String> {
    let devices = list_of(p).expect("paired");
    devices.listed().map(|d| d.name.clone()).collect()
}

/// The device key the store's file has now.
pub fn key_of(p: &Paired) -> PublicKey {
    device::load(&p.c.join("keys"), &p.id)
        .expect("read")
        .expect("a key")
        .public()
}

/// A copy of the store's file, as a backup makes one.
pub fn backup(p: &Paired, to: &Path) {
    let conn = Connection::open(&p.file).expect("open");
    conn.execute("VACUUM INTO ?", [to.to_str().expect("a path")])
        .expect("copied");
}

/// Do `change` to the store's files while it is closed, and open it again.
pub fn closed(p: &mut Paired, change: impl FnOnce(&Paired)) {
    let mut aside = unpaired("pairing-aside");
    std::mem::swap(&mut p.store, &mut aside.store);
    drop(aside);
    change(p);
    let keys = p.c.join("keys");
    let mut open = opened::engine_provider();
    open.clock = vec![instant(AT); 50];
    p.store = open_for_writing_mut(&p.file, &keys, &mut open).expect("open");
    p.id = p.store.store_id().to_owned();
}

/// Put `file` in the place of the closed store's own.
pub fn put_back(p: &Paired, file: &Path) {
    for tail in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(p.c.join(format!("memory.sqlite{tail}")));
    }
    std::fs::copy(file, &p.file).expect("put back");
}

/// Delete the keys of the closed store, which gets new ones when it opens.
pub fn without_keys(p: &Paired) {
    let keys = p.c.join("keys");
    std::fs::remove_dir_all(&keys).expect("gone");
    std::fs::create_dir(&keys).expect("a folder");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&keys, mode).expect("its mode");
    }
}

/// A copy of `of` on another machine, without its keys.
pub fn copied(of: &Paired, name: &str) -> Paired {
    let mut copy = unpaired(name);
    let file = copy.c.join("copied.sqlite");
    backup(of, &file);
    closed(&mut copy, |copy| {
        put_back(copy, &file);
        std::fs::remove_file(&file).expect("gone");
        without_keys(copy);
    });
    copy
}

/// Change the store's file and not the log: `sql`, on a connection of its
/// own.
pub fn around(p: &Paired, sql: &str) {
    let conn = Connection::open(&p.file).expect("open");
    conn.execute_batch(sql).expect("changed");
}
