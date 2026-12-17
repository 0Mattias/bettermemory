//! The hooks' and recall's capture and recorder bound to the host:
//! `origin.capture_caller(cwd)` as `hook._origin_for(cwd)` and recall's
//! six `_origin.capture_caller(cwd)` calls make it, for the request's
//! published caller ([`origin_for`], [`capture_root`], [`compact_capture`]);
//! and the recorder a hook and recall build, `Recorder(store=,
//! session_id=, enabled=, worktree_root=, triggered_from=)`, over
//! `event_recorder::Recorder` ([`HookRecorder`]), which implements
//! `recall_settle::Recorder`.
//!
//! The reference lets a failed row's raise out of the hook; the trait's
//! `record` cannot return it, so the recorder keeps the first raise in a
//! slot its builder shares ([`Kept`]), writes nothing after it, and the
//! caller raises it.

use std::cell::RefCell;
use std::rc::Rc;

use crate::event_hook::HookScope;
use crate::event_recorder::{
    Declaration, EventSink, PyException, Recorder, RecorderLogger, RecorderWarning,
};
use crate::fsdata::Fs;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::follow::Records;
use crate::githead::discovery::Owners;
use crate::handler_host::{capture_caller, capture_caller_over, raised, CaptureParts};
use crate::identity::Published;
use crate::origin_capture::CaptureReads;
use crate::origin_model::CapturedOrigin;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall_settle::{self, RecorderSpec};
use crate::store::exception::StoreException;
use crate::unicode::cps;

/// `hook._origin_for(cwd)` over `reads`: `origin.capture_caller(cwd)`
/// through the process's cache, a raise as `handler_host::raised` names
/// it.
pub fn origin_for_over<Rd: CaptureReads + ?Sized>(
    cwd: Option<&[u32]>,
    reads: &mut Rd,
) -> Result<CapturedOrigin, PyException> {
    capture_caller_over(cwd, reads).map_err(|e| raised(&e))
}

/// `origin.capture_caller(cwd).worktree_root` over `reads`.
pub fn capture_root_over<Rd: CaptureReads + ?Sized>(
    cwd: Option<&[u32]>,
    reads: &mut Rd,
) -> Result<Option<PyStr>, PyException> {
    origin_for_over(cwd, reads).map(|found| found.origin.worktree_root)
}

/// `hook._origin_for(cwd)`: `origin.capture_caller(cwd)` for the request
/// whose caller is `published`, over the host, a raise as `raised` names
/// it.
pub fn origin_for<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>(
    cwd: Option<&[u32]>,
    published: &Published,
    parts: &mut CaptureParts<'_, F, A, R, O>,
) -> Result<CapturedOrigin, PyException> {
    capture_caller(cwd, published, parts).map_err(|e| raised(&e))
}

/// `origin.capture_caller(cwd).worktree_root` for `published`, over the
/// host: what recall stamps on `segment_opened` and hands `settle_unused`.
pub fn capture_root<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>(
    cwd: Option<&[u32]>,
    published: &Published,
    parts: &mut CaptureParts<'_, F, A, R, O>,
) -> Result<Option<PyStr>, PyException> {
    origin_for(cwd, published, parts).map(|found| found.origin.worktree_root)
}

/// `recall::compact::Capture` over the host: [`capture_root`] of the cwd
/// it is given, for the request's published caller.
pub fn compact_capture<'a, F, A, R, O>(
    published: &'a Published,
    mut parts: CaptureParts<'a, F, A, R, O>,
) -> impl FnMut(Option<&[u32]>) -> Result<Option<PyStr>, PyException> + 'a
where
    F: Fs + 'a,
    A: Answers + ?Sized + 'a,
    R: Records + ?Sized + 'a,
    O: Owners + ?Sized + 'a,
{
    move |cwd| capture_root(cwd, published, &mut parts)
}

/// The recorder's capture closure over the host:
/// `_handlers.capture_origin().worktree_root`, which is
/// [`capture_root`] of no cwd (`capture_caller(None)` is `capture()`),
/// for the published caller the recorder passes.
pub fn recorder_capture<'a, F, A, R, O>(
    mut parts: CaptureParts<'a, F, A, R, O>,
) -> impl FnMut(&Published) -> Result<Option<PyStr>, PyException> + 'a
where
    F: Fs + 'a,
    A: Answers + ?Sized + 'a,
    R: Records + ?Sized + 'a,
    O: Owners + ?Sized + 'a,
{
    move |published: &Published| capture_root(None, published, &mut parts)
}

/// The first raise of a recorder, shared with the caller that built it:
/// `settle_unused` and `settle_interrupted` build their recorder inside
/// and drop it, so the raise must outlive it.
#[derive(Clone, Debug, Default)]
pub struct Kept(Rc<RefCell<Option<PyException>>>);

impl Kept {
    pub fn new() -> Self {
        Self::default()
    }

    /// The raise kept, once.
    pub fn take(&self) -> Option<PyException> {
        self.0.borrow_mut().take()
    }

    fn keep(&self, error: &PyException) {
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            *slot = Some(error.clone());
        }
    }
}

/// The logger a hook's recorder warns through: `bettermemory.events` at
/// WARNING, given the warning's text.
pub type Warn<'a> = Box<dyn FnMut(PyStr) -> Result<(), PyException> + 'a>;

/// `events.Recorder(store=, session_id=, enabled=, worktree_root=,
/// triggered_from=)` as a hook and recall build it, over the request's
/// scope and published caller.
pub struct HookRecorder<
    'a,
    S: EventSink,
    C: FnMut(&Published) -> Result<Option<PyStr>, PyException>,
> {
    pub recorder: Recorder<S, C>,
    pub scope: HookScope,
    pub published: &'a Published,
    pub warn: Warn<'a>,
    kept: Kept,
    /// The first raise, kept after `take_error`: nothing is written after it.
    failed: Option<PyException>,
}

impl<'a, S: EventSink, C: FnMut(&Published) -> Result<Option<PyStr>, PyException>>
    HookRecorder<'a, S, C>
{
    /// The recorder `spec` names over `store` (attribution empty, the
    /// dataclass's default), with `credentials.secret_spans`, the
    /// declaration and capture closures, the request's scope and
    /// published caller, the events logger and the slot its raise goes to.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        spec: &RecorderSpec<'_>,
        store: S,
        declaration: Declaration,
        capture: C,
        scope: HookScope,
        published: &'a Published,
        warn: Warn<'a>,
        kept: Kept,
    ) -> Self {
        Self {
            recorder: Recorder {
                store,
                session_id: spec.session_id.to_vec(),
                enabled: spec.enabled,
                worktree_root: spec.worktree_root.map(<[u32]>::to_vec),
                attribution: Vec::new(),
                triggered_from: spec.triggered_from.to_vec(),
                secret_spans: Box::new(crate::store::recorder::secret_spans),
                declaration,
                capture_worktree: capture,
                // `record_typed` is given the logger: this one is never read.
                warn: Box::new(|_| Ok(())),
            },
            scope,
            published,
            warn,
            kept,
            failed: None,
        }
    }

    /// The first raise not taken yet.
    pub fn take_error(&mut self) -> Option<PyException> {
        self.kept.take()
    }

    fn write(&mut self, kind: &str, fields: Vec<(PyValue, PyValue)>) -> Result<(), PyException> {
        let mut named = Vec::with_capacity(fields.len());
        for (mut key, value) in fields {
            match &mut key {
                PyValue::Str(k) => named.push((std::mem::take(k), value)),
                _ => {
                    return Err(PyException {
                        class: "TypeError".into(),
                        message: cps("keywords must be strings"),
                    })
                }
            }
        }
        let warn = &mut self.warn;
        let mut logger = |w: RecorderWarning<'_>| -> Result<(), StoreException> {
            warn(w.message()).map_err(StoreException::from)
        };
        let logger: &mut RecorderLogger<'_> = &mut logger;
        self.recorder
            .record_typed(&self.scope, self.published, &cps(kind), named, logger)
            .map_err(|e| e.exception)
    }
}

impl<S: EventSink, C: FnMut(&Published) -> Result<Option<PyStr>, PyException>>
    recall_settle::Recorder for HookRecorder<'_, S, C>
{
    /// `try_record`, its raise kept for the caller and nothing written
    /// after it.
    fn record(&mut self, kind: &str, fields: Vec<(PyValue, PyValue)>) {
        let _ = self.try_record(kind, fields);
    }

    fn suppressed(&self) -> bool {
        self.scope.is_suppressed()
    }

    fn try_record(
        &mut self,
        kind: &str,
        fields: Vec<(PyValue, PyValue)>,
    ) -> Result<(), PyException> {
        if let Some(first) = &self.failed {
            return Err(first.clone());
        }
        let outcome = self.write(kind, fields);
        if let Err(error) = &outcome {
            self.kept.keep(error);
            self.failed = Some(error.clone());
        }
        outcome
    }
}
