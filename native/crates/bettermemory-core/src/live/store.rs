//! The store and the recorder as the tool bodies hold them for one call:
//! [`LiveStore`], a handle on a [`MembershipBinding`] with the store's
//! path and the policies it was opened under, and [`LiveRecorder`], which
//! builds `events.Recorder` over that handle when a body records.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::event_hook::HookScope;
use crate::event_recorder::{
    ActorKeyObjects, Dispatch, EventActor, EventSink, PyException, Recorder, RecorderWarning,
};
use crate::handler_log::{EventsBackward, HostLog, Visit};
use crate::identity::Published;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::digest_mark::DigestMarkError;
use crate::store::event_reads::EventReadError;
use crate::store::exception::StoreException;
use crate::store::membership_binding::MembershipBinding;
use crate::store::open::WritableStore;
use crate::store::record_event::{EventLogger, Logged};
use crate::store::recorder::{secret_spans, StoreEventSink};
use crate::store::StoreFile;
use crate::store_bind::NativeMark;
use crate::tool_handlers::{BundleStore, RebindStore};
use crate::unicode::cps;
use crate::use_reads::UseReads;
use crate::use_tokens::UseLog;

/// Where the process's loggers write: a logger's name and the line.
pub type LogLines = Arc<dyn Fn(&str, &[u32]) + Send + Sync>;

/// One store as a call holds it: a clone is the same store.
#[derive(Clone)]
pub struct LiveStore {
    pub binding: MembershipBinding,
    /// `str(store.path)`.
    pub path: Rc<PyStr>,
    /// The same file open for reading, for a read that lasts while the
    /// call writes through `binding`: it sees each committed write.
    pub reader: Rc<StoreFile>,
    /// The store's memo of its `use` rows.
    pub uses: Rc<RefCell<UseReads>>,
}

impl NativeMark for LiveStore {
    fn digest_mark(&self, build: bool) -> Result<Option<String>, DigestMarkError> {
        self.binding.with_reader(|open| open.digest_mark(build))
    }
}

impl BundleStore for LiveStore {
    fn commits(&self) -> u64 {
        self.binding.commits()
    }
    fn same_store(a: &Self, b: &Self) -> bool {
        a.binding.same(&b.binding)
    }
}

impl LiveStore {
    /// `Store.has_key`.
    pub fn has_key(&self) -> bool {
        self.binding.with_reader(WritableStore::has_key)
    }
}

/// `bettermemory.store`'s warnings about a row not recorded.
struct StoreLines<'a>(&'a LogLines);

impl EventLogger for StoreLines<'_> {
    fn emit(&mut self, kind: &[u32], entry: Logged) -> Result<(), PyException> {
        (self.0)("bettermemory.store", &line_of(kind, &entry));
        Ok(())
    }
}

/// The line `store_events.py` logs for `entry`.
fn line_of(kind: &[u32], entry: &Logged) -> PyStr {
    let event = |rest: &[&[u32]]| {
        let mut line = cps("event ");
        line.extend_from_slice(kind);
        rest.iter().for_each(|part| line.extend_from_slice(part));
        line
    };
    let again = |reason: &[u32], next: &str, tries: &str| {
        event(&[
            &cps(": the store was busy ("),
            reason,
            &cps(&format!("); try {next} of {tries}")),
        ])
    };
    match entry {
        Logged::Retry {
            reason,
            next,
            tries,
        } => again(reason, &next.to_string(), &tries.to_string()),
        Logged::WideRetry {
            reason,
            next,
            tries,
        } => again(reason, next, tries),
        Logged::NotRecorded(reason) => event(&[&cps(" not recorded: "), reason]),
        Logged::HeadCheckpoint { path, error } => {
            let mut line = cps(&format!(
                "head checkpoint for {} not written: ",
                path.display()
            ));
            line.extend_from_slice(&error.exception.message);
            line
        }
    }
}

/// `Store.record_event` of a [`LiveStore`]: into the held batch, or in a
/// transaction of its own.
pub struct LiveSink {
    store: LiveStore,
    lines: LogLines,
}

impl LiveSink {
    /// `Store.record_event` of `store`, its warnings through the tools'
    /// loggers.
    pub fn of(tools: &super::LiveTools, store: &LiveStore) -> LiveSink {
        LiveSink {
            store: store.clone(),
            lines: Arc::clone(&tools.lines),
        }
    }
}

impl EventSink for LiveSink {
    fn record_event(
        &mut self,
        kind: &[u32],
        session: PyValue,
        actor: EventActor,
        best_effort: Option<bool>,
        attempts: Option<u32>,
        deadline: Option<f64>,
        fields: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        self.record_event_typed(Dispatch {
            actor_keys: ActorKeyObjects::default(),
            kind,
            session,
            actor,
            best_effort,
            attempts,
            deadline,
            fields,
        })
        .map_err(|e| e.exception)
    }

    fn record_event_typed(&mut self, event: Dispatch<'_>) -> Result<(), StoreException> {
        let lines = &self.lines;
        let refusal = self.store.binding.with_reader(|s| s.refusal().cloned());
        self.store.binding.with_events(|mut target| {
            let (mut log, mut spans) = (StoreLines(lines), secret_spans);
            let mut sink = StoreEventSink {
                target: match &refusal {
                    Some(why) => Err(why),
                    None => Ok(target.reborrow()),
                },
                log: &mut log,
                spans: &mut spans,
            };
            sink.record_event_typed(event)
        })
    }
}

impl EventsBackward for LiveSink {
    fn events_backward(&self, visit: &mut Visit<'_>) -> Option<Option<EventReadError>> {
        self.store
            .binding
            .with_connection(|conn| conn.events_backward(visit))
    }
}

/// `_handlers.capture_origin().worktree_root` for a published caller.
pub type WorktreeOf = Rc<dyn Fn(&Published) -> Result<Option<PyStr>, PyException>>;
/// `identity.workspace_declaration()` over a published caller.
pub type DeclaredBy = Rc<dyn Fn(&Published) -> Result<Option<(PyStr, PyStr)>, PyException>>;

/// `Recorder(store=, session_id=, enabled=, worktree_root=)` of
/// `build_server`, for the request whose caller is `published`.
#[derive(Clone)]
pub struct LiveRecorder {
    pub store: LiveStore,
    pub published: Rc<Published>,
    pub session_id: PyStr,
    pub enabled: bool,
    pub worktree_root: Option<PyStr>,
    pub declaration: DeclaredBy,
    pub capture_worktree: WorktreeOf,
    pub lines: LogLines,
}

impl RebindStore<LiveStore> for LiveRecorder {
    fn with_store(&self, store: LiveStore) -> Self {
        LiveRecorder {
            store,
            ..self.clone()
        }
    }
}

impl LiveRecorder {
    /// `body` over the handlers' event log.
    pub fn with_log<T>(&self, body: impl FnOnce(&mut dyn UseLog) -> T) -> T {
        let (declaration, capture) = (self.declaration.clone(), self.capture_worktree.clone());
        let lines = Arc::clone(&self.lines);
        let mut recorder = Recorder {
            store: LiveSink {
                store: self.store.clone(),
                lines: Arc::clone(&self.lines),
            },
            session_id: self.session_id.clone(),
            enabled: self.enabled,
            worktree_root: self.worktree_root.clone(),
            attribution: PyStr::new(),
            triggered_from: PyStr::new(),
            secret_spans: Box::new(secret_spans),
            declaration: Box::new(move |p| declaration(p)),
            capture_worktree: Box::new(move |p: &Published| capture(p)) as Box<_>,
            warn: Box::new(|_| Ok(())),
        };
        let mut warn = |w: RecorderWarning<'_>| {
            lines("bettermemory.events", &w.message());
            Ok(())
        };
        body(&mut HostLog {
            recorder: &mut recorder,
            scope: &HookScope::new(),
            published: &self.published,
            warn: &mut warn,
            keyless: None,
        })
    }
}
