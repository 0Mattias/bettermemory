//! The MCP tool handlers of `src/bettermemory/handlers`, ported a gate at a
//! time. Each handler's effects (the store, the file system, the checks
//! the handler calls out to) reach it as arguments.

pub mod acknowledge_miss;
pub mod admin;
pub mod capture_relations;
pub mod conflicts;
pub mod episode;
pub mod episode_handoff;
pub mod questions;
pub mod record_use;
pub mod remove;
pub mod rename_scope;
pub mod restore;
pub mod scope_toggle;
pub mod search_request;
pub mod show;
pub mod standing;
pub mod tombstones;
pub mod verify;
