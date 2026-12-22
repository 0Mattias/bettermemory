//! Sync between one owner's devices: what does not need a store or a
//! network. The Python reference has no counterpart: sync is native only.
//!
//! - [`history`]: the versions of one memory, by id and parents, and the
//!   ids that are derived and not drawn;
//! - [`merge`]: what two devices that hold different versions of a memory
//!   both end up with, and which memories a forget takes.
//!
//! Every function here is pure and answers the same on both devices,
//! whichever of them asks and in whatever order devices meet.

pub mod history;
pub mod merge;
