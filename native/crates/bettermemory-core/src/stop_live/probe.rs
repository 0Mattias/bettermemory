//! The production pool (`handlers.search.resolve_search_pool`) and ranker
//! (`handlers.search.run_search`) the Stop's probe runs
//! (`recall_settle._probe_message` over `audit.probe_for_miss`), over the
//! worker's reading store and the POOL_PREFILTER admission.

use std::cell::RefCell;
use std::rc::Rc;

use super::{debug, strings, Slot};
use crate::admission_handle::AdmissionHandle;
use crate::audit::probe::{probe_for_miss, ProbeAdmission, ProbeError, ProbeHit, ProbeKnobs};
use crate::audit::probe::{ProbeArgs, ProbeSearch};
use crate::audit::report::MissReport;
use crate::datetime::DateTime;
use crate::in_force::RecordView;
use crate::pyvalue::PyStr;
use crate::recall_prompt::PyException;
use crate::recall_settle::interrupted::{ProbeCall, SearchPool, Settings};
use crate::records::Memory;
use crate::search::outer::{self, Effects as SearchEffects, Selection};
use crate::search::snippet::SnippetMemo;
use crate::search::{Mode, Options};
use crate::store::pool::{self, Filters, PoolReader, POOL_SIZE};
use crate::unicode::to_string;

/// The pool's statistics, which the ranker prices a probe's search with.
pub type Stats<'p> = Rc<pool::SearchPool<'p, 'p>>;

/// The pool and the ranker over one store read.
pub struct Probing<'p> {
    pub pools: &'p PoolReader<'p>,
    /// `admission.on(POOL_PREFILTER)`'s pool filter table.
    pub table: &'p pool::Admission,
    /// The scopes the session turned off, as the pool reads them.
    pub excluded: &'p [String],
    pub settings: &'p Settings,
    pub slot: Slot,
}

impl<'p> Probing<'p> {
    /// `resolve_search_pool(store, query, excluded_scopes=, admission=)`.
    pub fn pool(&self, query: &[u32]) -> Result<SearchPool<Memory, Stats<'p>>, PyException> {
        let filters = Filters {
            scopes: None,
            excluded: self.excluded,
            admission: Some(self.table),
            client: None,
            model: None,
        };
        let query = crate::json::utf8_text(query);
        let found = self
            .pools
            .resolve_search_pool(
                &query,
                &filters,
                POOL_SIZE,
                Some(crate::store::digest::fingerprint()),
            )
            .map_err(|e| debug("OperationalError", &e))?;
        Ok(SearchPool {
            memories: found.memories().to_vec(),
            corpus_stats_provider: Rc::new(found),
        })
    }

    /// `probe_for_miss(...)` with the production ranker.
    pub fn probe(
        &self,
        call: ProbeCall<'_, Memory, Stats<'p>, AdmissionHandle>,
    ) -> Result<MissReport, PyException> {
        let stats = call.corpus_stats_provider;
        let mut ranker = Ranker {
            stats: &stats,
            admission: call.admission.clone(),
            settings: self.settings,
            slot: self.slot.clone(),
        };
        let mut seen = Seen(call.admission.clone());
        let mut args = ProbeArgs::new(call.session_id, *call.now);
        args.retrieval_session_id = call.retrieval_session_id.map(<[u32]>::to_vec);
        args.lookback_seconds = call.lookback_seconds;
        args.worktree_root = call.worktree_root.map(<[u32]>::to_vec);
        args.excluded_scopes = Some(call.excluded_scopes.iter().cloned().collect());
        args.mode = call.mode;
        args.half_life_days = call.half_life_days;
        args.conversational = call.conversational;
        args.floor = call.floor;
        args.searched = call.searched;
        let report = probe_for_miss(
            &call.memories,
            call.user_message,
            call.recent_events,
            Some(&mut seen),
            &mut ranker,
            &args,
        );
        self.slot.check()?;
        report.map_err(|e| match e {
            ProbeError::ValueError(m) => PyException {
                class: "ValueError".to_owned(),
                message: m,
            },
            other => debug("TypeError", &other),
        })
    }
}

/// `run_search` as the probe calls it.
struct Ranker<'r, 'p> {
    stats: &'r Stats<'p>,
    admission: AdmissionHandle,
    settings: &'r Settings,
    slot: Slot,
}

/// No hit of the probe is anchored or read for path drift.
struct Unread;

impl crate::verify_anchoring::anchor::AnchorPaths for Unread {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        false
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        None
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        false
    }
}

impl crate::search::hit::Drift for Unread {
    fn detect(
        &mut self,
        _: &[u32],
        _: &crate::attestation_paths::Paths,
        _: &crate::attestation_paths::Paths,
        _: Option<&[u32]>,
        _: Option<&dyn crate::verify_anchoring::passes::ReadAnchor>,
    ) -> Result<
        crate::verify_anchoring::report::PathDriftReport,
        crate::verify_anchoring::detect::DriftError,
    > {
        Ok(crate::verify_anchoring::report::PathDriftReport::default())
    }
}

impl ProbeSearch for Ranker<'_, '_> {
    fn search(
        &mut self,
        pool: &[Memory],
        message: &[u32],
        now: &DateTime,
        knobs: &ProbeKnobs,
    ) -> Result<Vec<ProbeHit>, ProbeError> {
        let mode = to_string(&knobs.mode)
            .and_then(|m| Mode::parse(&m).ok())
            .ok_or_else(|| ProbeError::ValueError(knobs.mode.clone()))?;
        let excluded: Option<Vec<String>> = knobs.excluded_scopes.as_ref().map(|s| strings(s));
        let failed: RefCell<Option<pool::PoolError>> = RefCell::new(None);
        let stats = self.stats;
        let provider = |terms: &[String]| match stats.statistics(terms) {
            Ok(found) => found,
            Err(e) => {
                failed.borrow_mut().get_or_insert(e);
                None
            }
        };
        let opts = Options {
            mode,
            max_results: knobs.max_results as i64,
            half_life_days: self.settings.half_life_days,
            conversational: self.settings.conversational,
            rescue_expansion: knobs.rescue_expansion,
            excluded_scopes: excluded.as_deref(),
            corpus_stats_provider: if stats.priced() {
                Some(&provider)
            } else {
                None
            },
            seeds: Some(stats.seeds()),
            ..Options::default()
        };
        let mut sel = Selection {
            admission: Some(&mut self.admission),
            ..Selection::default()
        };
        let memo = SnippetMemo::default();
        let mut drift = Unread;
        let mut fx = SearchEffects {
            anchoring: None,
            paths: &Unread,
            drift: &mut drift,
            memo: &memo,
            hydrate: None,
            path_drift: false,
        };
        let ranked = outer::search(pool, message, now, &opts, &mut sel, &mut fx, None);
        if let Some(e) = failed.into_inner() {
            self.slot.keep(debug("OperationalError", &e));
        }
        match ranked {
            Ok(hits) => Ok(hits
                .into_iter()
                .map(|h| ProbeHit {
                    matched_unique: h.match_terms.len() as i64,
                    id: h.id,
                    score: h.score,
                    relevance: h.relevance,
                    scopes: h.scopes,
                    snippet: h.snippet,
                    query_unique: h.query_unique,
                })
                .collect()),
            Err(e) => {
                self.slot.keep(debug("OperationalError", &e));
                Ok(Vec::new())
            }
        }
    }
}

/// The admission's two calls the probe makes.
struct Seen(AdmissionHandle);

impl ProbeAdmission for Seen {
    fn prime(&mut self, ids: &[PyStr]) {
        RecordView::prime(&mut self.0, &strings(ids));
    }
    fn same_project(&mut self, id: &[u32]) -> bool {
        self.0
            .same_project(&crate::json::utf8_text(id))
            .unwrap_or(false)
    }
}
