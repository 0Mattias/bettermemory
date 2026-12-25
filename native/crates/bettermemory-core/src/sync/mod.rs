//! Sync between one owner's devices: what does not need a store. The Python reference has no counterpart: sync is native only.
//!
//! - [`history`]: the versions of one memory, by id and parents, and the
//!   ids that are derived and not drawn;
//! - [`merge`]: what two devices that hold different versions of a memory
//!   both end up with, and which memories a forget takes;
//! - [`device`]: a device's own signing key, its file, and what it signs;
//! - [`devices`]: the signed list of an owner's devices, and who changes it;
//! - [`content`]: what travels of a memory;
//! - [`filing`]: the scopes and links of a memory that two devices filed
//!   apart;
//! - [`pairing`]: how two devices show each other their keys, and the words
//!   a person compares;
//! - [`rows`]: a memory's versions and its forget as a device signs them;
//! - [`ssh`]: another device called over OpenSSH;
//! - [`timed`]: a stream that gives up on a device that stays silent;
//! - [`wire`]: how the messages of an exchange lie on a stream;
//! - [`words`]: which versions said the words a memory stands at.
//!
//! Only [`ssh`] opens a connection, and nothing here writes a store. The merge answers the
//! same on both devices, whichever of them asks and in whatever order
//! devices meet.

pub mod content;
pub mod device;
pub mod devices;
pub mod filing;
pub mod history;
pub mod merge;
pub mod pairing;
pub mod rows;
pub mod ssh;
pub mod timed;
pub mod wire;
pub mod words;
