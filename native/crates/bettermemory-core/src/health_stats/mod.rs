//! The rollup arithmetic of `health.py` (`health_stats.py`, 1,776 lines),
//! cut into units, leaves first. Built: unit health_stats-1a
//! ([`accumulator`]), the single walk over the event log that
//! `health.compute_health` makes; units 1b and 3 ([`rollups`]), the
//! actor-slice, silent-miss and provenance rollups folded from it and from
//! the store.
//!
//! | reference | lines | unit, status |
//! | --- | --- | --- |
//! | `_AccumulatorRollups` | 66-124 | 1a, built |
//! | `_parse_silent_miss_event` | 127-175 | 1a, built |
//! | `_StatsAccumulator` (every handler, `_note_hook_telemetry`, `_note_actor`, `_append_resolution`, `rollups`, `_HANDLERS`) | 178-681 | 1a, built |
//! | `_build_actor_slices`, `_count_post_cutoff`, `_silent_miss_stats`, `_build_recent_silent_misses` | 684-740, 919-1069 | 1b, built |
//! | `_drift_rows_for_candidates`, `_candidate_drift` | 743-918 | 1c, not built |
//! | `_SIBLING_SUFFIX_RE` through `_tail_candidates` | 1076-1401 | 2a, not built |
//! | `_SegmentWalk` through `_edit_distance_within` | 1402-1700 | 2b, not built |
//! | `find_prior_session_boundary` | 1703-1748 | built in `handlers::search_request::prior` |
//! | `provenance_debt` | 1750-1776 | 3, built |

pub mod accumulator;
pub mod rollups;

pub use accumulator::{
    parse_silent_miss_event, AccumulatorRollups, HealthStatsError, InsertionMap, OrderedCounts,
    SilentMissEvent, StatsAccumulator,
};
pub use rollups::{
    build_actor_slices, count_post_cutoff, provenance_debt, recent_silent_misses,
    silent_miss_stats, ActorCensus, ProvenanceStore,
};
