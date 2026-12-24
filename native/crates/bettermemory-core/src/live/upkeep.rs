//! The bodies no client is served since 9.0.0, over a live store:
//! `memory_verify`, `memory_record_use`, `episode` and `memory_admin`
//! (`tests/_unserved.py`). The reference's command line runs the ones that
//! curate (`bettermemory memory verify`, `review conflicts`, `project
//! answer`), so they stay here for its port, reached by
//! [`LiveTools::upkeep`] and by no request.
//!
//! A call is run as a served tool's is: the bundle of the caller published
//! on this thread, and a refusal worded at the tool boundary. Its
//! arguments are the caller's to check.

use super::{failure, verify, Answer, Bodies, Deps, LiveTools};
use crate::handlers;
use crate::pyvalue::PyValue;
use crate::tool_handlers::forwarders::{filled, no, none, tool_args, Arg, VerifyArgs};

tool_args! {
    /// `memory_record_use`'s arguments.
    RecordUseArgs ("memory_record_use") {
        memory_ids, outcome;
        note: PyValue = none(),
        claim_excerpts: PyValue = none(),
    }
}

tool_args! {
    /// `episode`'s arguments.
    EpisodeArgs ("episode") {
        action;
        body: PyValue = none(),
        takeaway: PyValue = none(),
        scopes: PyValue = none(),
        swarm_id: PyValue = none(),
        prior_session_id: PyValue = none(),
        max_episodes: PyValue = none(),
        include_bodies: PyValue = no(),
    }
}

tool_args! {
    /// `memory_admin`'s arguments.
    AdminArgs ("memory_admin") {
        action;
        id: PyValue = none(),
        scope: PyValue = none(),
        scopes: PyValue = none(),
        old_scope: PyValue = none(),
        new_scope: PyValue = none(),
        scan: PyValue = no(),
        verdict: PyValue = none(),
        note: PyValue = none(),
        reason: PyValue = none(),
        before: PyValue = none(),
        answer: PyValue = none(),
        target: PyValue = none(),
        said: PyValue = none(),
        standing: Option<PyValue> = None,
        section: PyValue = none(),
        query: PyValue = none(),
    }
}

/// One call of a body no client is served.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Upkeep {
    Verify(VerifyArgs),
    RecordUse(RecordUseArgs),
    Episode(EpisodeArgs),
    Admin(AdminArgs),
}

impl LiveTools {
    /// The call's value, or its exception.
    pub fn upkeep(&self, mut call: Upkeep) -> Answer {
        if let Upkeep::Admin(args) = &mut call {
            filled(&mut args.standing);
        }
        self.with_deps(|deps, published| {
            let bodies = Bodies {
                tools: self,
                published,
            };
            let run = |d: &Deps| match &call {
                Upkeep::Verify(a) => verify::memory_verify(bodies.on(d), a),
                Upkeep::RecordUse(a) => handlers::record_use::memory_record_use(bodies.on(d), a),
                Upkeep::Episode(a) => handlers::episode::episode(bodies.on(d), a),
                Upkeep::Admin(a) => handlers::admin::memory_admin(bodies.on(d), a),
            };
            deps.forward(None, &run, &failure::retryable_code)
        })
    }
}
