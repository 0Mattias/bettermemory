//! The nine tools over a live store: [`LiveTools`] is the kernel's
//! [`Tools`] as `builder.build_server` composes it (config, store,
//! sessions, recorder, response builder), opened once and safe to call
//! from several threads.
//!
//! Each call takes an open store out of the pool, or opens one when every
//! store is in use, binds it with a [`MembershipBinding`] and runs one
//! [`ToolHandlers`] forwarder over it, then puts the store back. A store
//! is one connection and a call has it to itself, as a daemon worker's
//! call has its worker's (`ToolHandlers.offload`), so no offload is needed.
//! A call that panics loses its store, and the next call opens another.
//!
//! A process with workers of its own gives each one a store
//! ([`LiveTools::worker_store`]) and lends it to the calls the worker runs
//! ([`WorkerStore::lend`]), so that what the worker's connection shows
//! (an open transaction, an interrupt) is the call's.
//!
//! The request's caller is not an argument of `Tools::call`, as it is not
//! one of the reference's handlers: the reference publishes it in a
//! context variable, and here [`publish`] sets it for the thread while the
//! middleware's request runs ([`Publishing`]). The kernel is polled in one
//! synchronous step, so the call runs on the thread that published it.

pub mod caller;
pub mod capture;
#[cfg(unix)]
pub mod digest;
pub mod drift;
pub mod failure;
pub mod fault;
pub mod guard;
pub mod health;
pub mod host;
pub mod migrate;
pub mod search;
pub mod show;
pub mod standing;
pub mod store;
pub mod update;
pub mod verify;
pub mod write;

use std::any::Any;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::{fixed_of, Config, Fixed, Setting};
use crate::daemon_hooks::HeardReads;
use crate::git_read_budget::Progresses;
use crate::handler_conflicts::use_token_failure;
use crate::handler_write::WriteLimits;
use crate::handlers;
use crate::health_roots::EstateProgress;
use crate::identity::{registry_key, Published};
use crate::mcp_call::{Call as ToolCall, Forwarders, Tools};
use crate::pyvalue::{PyStr, PyValue};
use crate::response_rows::ResponseBuilder;
use crate::session::{SessionSource, SessionState, System as SystemEffects};
use crate::store::create::System;
use crate::store::membership_binding::MembershipBinding;
use crate::store::open::{open_as_owner, OpenError, WritableStore};
use crate::store::StoreFile;
use crate::tool_handlers::forwarders::{
    AdminArgs, EpisodeArgs, RecordUseArgs, RemoveArgs, SearchArgs, ShowArgs, ToolBodies,
    UpdateArgs, VerifyArgs, WriteArgs,
};
use crate::tool_handlers::{Failure, ToolHandlers};
use crate::unicode::cps;
use crate::use_reads::UseReads;
use crate::use_tokens::{advance_turn, Row};
use host::Host;
pub use store::LogLines;
use store::{LiveRecorder, LiveStore};

/// The bundle every live body runs on.
pub type Deps = ToolHandlers<LiveStore, LiveRecorder, ResponseBuilder>;

thread_local! {
    static CURRENT: RefCell<Published> = RefCell::default();
    static LENT: RefCell<Option<Lent>> = const { RefCell::new(None) };
}

/// The store a worker lends the calls of its thread, and the tools it is a
/// store of. `store` is None while a call has it.
struct Lent {
    tools: usize,
    store: Option<Opened>,
}

/// Restores the caller published before, when dropped.
pub struct Publishing(Option<Published>);

impl Drop for Publishing {
    fn drop(&mut self) {
        let before = self.0.take().unwrap_or_default();
        CURRENT.with(|c| *c.borrow_mut() = before);
    }
}

/// Publishes the request's caller to the tool calls this thread makes
/// until the answer is dropped (`identity.publish` and its reset).
#[must_use = "the caller is published until this is dropped"]
pub fn publish(caller: &Published) -> Publishing {
    Publishing(Some(CURRENT.with(|c| c.replace(caller.clone()))))
}

/// The caller published on this thread.
pub fn published() -> Published {
    CURRENT.with(|c| c.borrow().clone())
}

/// A store of the tools' file kept by one worker for its life
/// (`Store.reopen(busy_timeout=...)`): the connection it writes through and
/// the one it reads through.
pub struct WorkerStore {
    tools: Arc<LiveTools>,
    opened: Option<Opened>,
    busy_timeout: Duration,
}

impl WorkerStore {
    /// `body`, whose tool calls on this thread run on this store. A call
    /// that panics loses the store, and the next lending opens another.
    pub fn lend<T>(&mut self, body: impl FnOnce() -> T) -> Result<T, OpenError> {
        /// Gives the store back to its worker, a panic's unwinding included.
        struct Lending<'w> {
            opened: &'w mut Option<Opened>,
            before: Option<Lent>,
        }
        impl Drop for Lending<'_> {
            fn drop(&mut self) {
                let lent = LENT.with(|l| l.replace(self.before.take()));
                *self.opened = lent.and_then(|l| l.store);
            }
        }
        let store = match self.opened.take() {
            Some(store) => store,
            None => self.tools.open_waiting(self.busy_timeout)?,
        };
        let lent = Lent {
            tools: Arc::as_ptr(&self.tools) as usize,
            store: Some(store),
        };
        let _lending = Lending {
            before: LENT.with(|l| l.replace(Some(lent))),
            opened: &mut self.opened,
        };
        Ok(body())
    }

    /// Whether a call left a transaction open on it.
    pub fn in_transaction(&self) -> bool {
        self.opened.as_ref().is_some_and(|o| {
            !o.store.connection().is_autocommit() || !o.reader.connection().is_autocommit()
        })
    }

    /// The store file (`Store.path`).
    pub fn path(&self) -> &Path {
        &self.tools.store_path
    }

    /// What interrupts the statement either connection is running, from
    /// any thread. A store opened after a panic has handles of its own.
    pub fn interrupter(&self) -> impl Fn() + Send + Sync + 'static {
        let handles = self.opened.as_ref().map(|o| {
            [
                o.store.connection().get_interrupt_handle(),
                o.reader.connection().get_interrupt_handle(),
            ]
        });
        move || handles.iter().flatten().for_each(|h| h.interrupt())
    }
}

/// What [`LiveTools::open`] is given.
pub struct Setup {
    pub config: Config,
    /// The store file and the directory its key is in.
    pub store_path: PathBuf,
    pub keys_dir: PathBuf,
    /// `bettermemory.__version__`.
    pub version: String,
    /// `get_default_registry()`, or one state for every request.
    pub sessions: Arc<dyn SessionSource + Send + Sync>,
    /// Where the process's loggers write.
    pub lines: LogLines,
    /// The machine the calls read.
    pub host: Arc<Host>,
}

/// The nine tools over one store file.
pub struct LiveTools {
    pub config: Config,
    store_path: PathBuf,
    keys_dir: PathBuf,
    version: String,
    sessions: Arc<dyn SessionSource + Send + Sync>,
    recorder_session: PyStr,
    worktree_root: Option<PyStr>,
    lines: LogLines,
    idle: Mutex<Vec<Opened>>,
    /// The machine the calls read.
    pub host: Arc<Host>,
    /// `git_read_budget._PROGRESS` of this store.
    pub(crate) progresses: Progresses<u8>,
    /// `health_roots.progress_for_store` of this store.
    pub(crate) estate: Mutex<EstateProgress>,
    /// `recall.WORDS` and `outside_input.OUTSIDE` of the daemon's hooks;
    /// None where no hook runs in this process.
    pub(crate) heard: Option<Arc<dyn HeardReads + Send + Sync>>,
}

/// One store of the pool: open for writing and for reading.
/// The reader closes first: the last connection of a store folds its
/// `-wal` into the file and removes it, which a reader's cannot.
struct Opened {
    reader: StoreFile,
    store: WritableStore,
    uses: UseReads,
}

/// A whole-number setting: the release's own value for a fixed one,
/// whatever a managed file says (`config.managed_fixed` only reports it).
pub(crate) fn int_setting(config: &Config, section: &str, key: &str) -> i64 {
    match fixed_of(section, key) {
        Some(Fixed::Int(n)) => return n,
        Some(other) => panic!("{section}.{key} is a whole number, not {other:?}"),
        None => {}
    }
    match config.get(section, key) {
        Setting::Int(n) => n
            .to_i128()
            .and_then(|n| i64::try_from(n).ok())
            .unwrap_or(i64::MAX),
        other => panic!("{section}.{key} is a whole number, not {other:?}"),
    }
}

impl LiveTools {
    /// `build_server(config=, store=)`: the store opened for writing (its
    /// errors are the caller's to print), the recorder's session drawn
    /// from the state of a request with no key.
    pub fn open(setup: Setup) -> Result<LiveTools, OpenError> {
        LiveTools::over(setup, None)
    }

    /// [`LiveTools::open`] with the store the caller opened already.
    pub fn over(setup: Setup, opened: Option<WritableStore>) -> Result<LiveTools, OpenError> {
        let Setup {
            config,
            store_path,
            keys_dir,
            version,
            sessions,
            lines,
            host,
        } = setup;
        let store_path = crate::store::create::store_path(&store_path);
        let recorder_session = {
            let state = sessions.for_request(None, &mut SystemEffects);
            let id = cps(&state.lock().session_id);
            id
        };
        let mut tools = LiveTools {
            config,
            store_path,
            keys_dir,
            version,
            sessions,
            recorder_session,
            worktree_root: None,
            lines,
            idle: Mutex::default(),
            host,
            progresses: Progresses::default(),
            estate: Mutex::default(),
            heard: None,
        };
        let first = match opened {
            Some(store) => tools.read_beside(store)?,
            None => tools.open_store()?,
        };
        tools.keep(first, false);
        tools.worktree_root = tools
            .host
            .worktree_root(&Published::default())
            .unwrap_or_default();
        Ok(tools)
    }

    /// The notes the daemon's hooks keep in this process, which the
    /// guard's `WORDS.seen` and `WORDS.holds` read.
    pub fn hear(&mut self, heard: Arc<dyn HeardReads + Send + Sync>) {
        self.heard = Some(heard);
    }

    fn provider(&self) -> System {
        System {
            engine_version: self.version.clone(),
        }
    }

    fn open_store(&self) -> Result<Opened, OpenError> {
        // What a reader's open says was said when the process opened first.
        let mut said = Vec::new();
        let provider = &mut self.provider();
        self.read_beside(open_as_owner(
            &self.store_path,
            &self.keys_dir,
            provider,
            &mut said,
        )?)
    }

    /// A store that waits `busy_timeout` for another connection's lock.
    fn open_waiting(&self, busy_timeout: Duration) -> Result<Opened, OpenError> {
        let opened = self.open_store()?;
        opened.store.connection().busy_timeout(busy_timeout)?;
        opened.reader.connection().busy_timeout(busy_timeout)?;
        Ok(opened)
    }

    /// A store of this file for one worker to keep.
    pub fn worker_store(
        self: &Arc<LiveTools>,
        busy_timeout: Duration,
    ) -> Result<WorkerStore, OpenError> {
        Ok(WorkerStore {
            tools: Arc::clone(self),
            opened: Some(self.open_waiting(busy_timeout)?),
            busy_timeout,
        })
    }

    fn read_beside(&self, store: WritableStore) -> Result<Opened, OpenError> {
        // With the writer open, its `-wal` and `-shm` stand and the reader
        // reads the file itself.
        let reader = StoreFile::open(&self.store_path)?;
        Ok(Opened {
            store,
            reader,
            uses: UseReads::new(),
        })
    }

    /// The store lent to this thread's calls on these tools.
    fn take_lent(&self) -> Option<Opened> {
        LENT.with(|l| match &mut *l.borrow_mut() {
            Some(lent) if lent.tools == std::ptr::from_ref(self) as usize => lent.store.take(),
            _ => None,
        })
    }

    /// Puts a call's store back where it was taken from.
    fn keep(&self, store: Opened, lent: bool) {
        if lent {
            LENT.with(|l| {
                if let Some(l) = &mut *l.borrow_mut() {
                    l.store = Some(store);
                }
            });
            return;
        }
        self.idle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(store);
    }

    fn take_idle(&self) -> Option<Opened> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop()
    }

    /// `body` over a bundle on the store lent to this thread, or on one of
    /// the pool, for the caller published on this thread.
    pub fn with_deps<T>(
        &self,
        body: impl FnOnce(&Deps, &Published) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let own = self.take_lent();
        let lent = own.is_some();
        let open = match own.or_else(|| self.take_idle()) {
            Some(open) => open,
            None => self
                .open_store()
                .map_err(|e| failure::raised(e.class(), &cps(&e.to_string())))?,
        };
        let Opened {
            store,
            reader,
            uses,
        } = open;
        let binding = MembershipBinding::new(store, Box::new(self.provider()));
        let (reader, uses) = (Rc::new(reader), Rc::new(RefCell::new(uses)));
        let out = {
            let store = LiveStore {
                binding: binding.clone(),
                path: Rc::new(cps(&self.store_path.to_string_lossy())),
                reader: Rc::clone(&reader),
                uses: Rc::clone(&uses),
            };
            let published = Rc::new(published());
            let (declared, captured) = (Arc::clone(&self.host), Arc::clone(&self.host));
            let recorder = LiveRecorder {
                store: store.clone(),
                published: Rc::clone(&published),
                session_id: self.recorder_session.clone(),
                enabled: self.config.get("telemetry", "enabled").as_bool(),
                worktree_root: self.worktree_root.clone(),
                declaration: Rc::new(move |p| declared.workspace_declaration(p)),
                capture_worktree: Rc::new(move |p| captured.worktree_root(p)),
                lines: Arc::clone(&self.lines),
            };
            let sessions: Arc<dyn SessionSource> = Arc::new(Shared(Arc::clone(&self.sessions)));
            let deps = ToolHandlers::new(
                self.config.clone(),
                store,
                sessions,
                recorder,
                ResponseBuilder {
                    stale_after_days: int_setting(
                        &self.config,
                        "behavior",
                        "verification_stale_days",
                    ),
                },
                None,
                None,
            );
            body(&deps, &published)
        };
        if let (Ok(parts), Ok(reader), Ok(uses)) = (
            binding.into_parts(),
            Rc::try_unwrap(reader),
            Rc::try_unwrap(uses),
        ) {
            let store = Opened {
                store: parts.store,
                reader,
                uses: uses.into_inner(),
            };
            self.keep(store, lent);
        }
        out
    }
}

/// A shared session source as the bundle holds one.
struct Shared(Arc<dyn SessionSource + Send + Sync>);

impl SessionSource for Shared {
    fn for_request(
        &self,
        key: Option<PyStr>,
        fx: &mut dyn crate::session::Effects,
    ) -> Arc<SessionState> {
        self.0.for_request(key, fx)
    }
}

impl Tools for LiveTools {
    fn call(&self, call: ToolCall) -> Result<PyValue, Failure> {
        let out = self.with_deps(|deps, published| {
            Forwarders {
                handlers: deps,
                bodies: &Bodies {
                    tools: self,
                    published,
                },
                ctx: None,
                retryable: &failure::retryable_code,
            }
            .call(call)
        });
        // The reply names no reason; the server's log does, as the
        // SDK's traceback does.
        if let Err(failure @ (Failure::Other(_) | Failure::Py(_))) = &out {
            let why = match failure {
                Failure::Other(why) => why.clone(),
                other => cps(&format!("{other:?}")),
            };
            (self.lines)("mcp.server", &why);
        }
        out
    }
}

/// One call as a body meets it: the bundle, the tools it belongs to and
/// the request's caller.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub deps: &'a Deps,
    pub tools: &'a LiveTools,
    pub published: &'a Published,
}

impl Call<'_> {
    /// `deps.sessions.for_request(ctx)`.
    pub fn state(&self) -> Arc<SessionState> {
        let key = self.published.current_actor().and_then(registry_key);
        self.deps.sessions.for_request(key, &mut SystemEffects)
    }

    /// `_advance_turn(state, deps.recorder, override_ids=)`.
    pub fn advance(
        &self,
        state: &SessionState,
        override_ids: Option<&std::collections::BTreeSet<PyStr>>,
    ) -> Result<(), Failure> {
        self.deps
            .recorder
            .with_log(|log| advance_turn(state, log, override_ids, &mut SystemEffects))
            .map_err(use_token_failure)
    }

    /// One line of the logger `name`.
    pub fn log_line(&self, name: &str, line: &[u32]) {
        (self.tools.lines)(name, line);
    }

    /// `config.scopes.allowed` and the `config.behavior` values a write and
    /// an update are held to.
    pub fn limits(&self) -> WriteLimits {
        let config = &self.deps.config;
        let count = |key| int_setting(config, "behavior", key);
        WriteLimits {
            allowed_scopes: match config.get("scopes", "allowed") {
                Setting::List(items) => items.iter().map(|s| cps(s)).collect(),
                _ => Vec::new(),
            },
            max_content_bytes: count("max_content_bytes"),
            min_content_tokens: count("min_content_tokens"),
            max_scopes_per_write: count("max_scopes_per_write"),
        }
    }

    /// `deps.recorder.record(kind, **fields)`.
    pub fn record(&self, kind: &str, fields: Vec<(&str, PyValue)>) -> Result<(), Failure> {
        let fields: Row = fields
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect();
        self.deps
            .recorder
            .with_log(|log| log.record(kind, fields))
            .map_err(crate::handler_log::recorder_failure)
    }
}

/// `{key: value, ...}`.
pub(crate) fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

/// A list of texts.
pub(crate) fn texts<'t>(items: impl IntoIterator<Item = &'t PyStr>) -> PyValue {
    PyValue::List(items.into_iter().cloned().map(PyValue::Str).collect())
}

/// `ValueError(text)`.
pub(crate) fn value_error(text: &str) -> Failure {
    Failure::Value(cps(text))
}

/// A validated argument that is a text, or None.
pub(crate) fn text(value: &PyValue) -> Option<&PyStr> {
    match value {
        PyValue::Str(s) => Some(s),
        _ => None,
    }
}

/// A validated flag.
pub(crate) fn flag(value: &PyValue) -> bool {
    matches!(value, PyValue::Bool(true))
}

/// A validated list of texts, or None where the argument is None.
pub(crate) fn text_list(value: &PyValue) -> Option<Vec<PyStr>> {
    match value {
        PyValue::List(items) => Some(items.iter().filter_map(text).cloned().collect()),
        _ => None,
    }
}

/// An id as the store's Rust side spells it. One holding a lone surrogate
/// names no record; it is spelled with U+FFFD, which no id holds.
pub(crate) fn spelled(id: &[u32]) -> String {
    crate::json::utf8_text(id)
}

/// The nine bodies.
struct Bodies<'a> {
    tools: &'a LiveTools,
    published: &'a Published,
}

impl Bodies<'_> {
    fn on<'c>(&'c self, deps: &'c Deps) -> Call<'c> {
        Call {
            deps,
            tools: self.tools,
            published: self.published,
        }
    }
}

/// A body this build does not have yet, by the name of its unit. It
/// raises, so the client reads an error and nothing is written.
pub(crate) fn not_ported(what: &'static str) -> Failure {
    Failure::Tool(crate::tool_handlers::Refusal {
        class: crate::tool_handlers::RefusalClass::ToolError,
        text: cps(&format!("{what} is unavailable in this native build")),
        code: None,
    })
}

type Ctx<'a> = Option<&'a dyn Any>;
type Answer = Result<PyValue, Failure>;

impl ToolBodies<LiveStore, LiveRecorder, ResponseBuilder> for Bodies<'_> {
    fn memory_search(&self, deps: &Deps, args: &SearchArgs, _: Ctx<'_>) -> Answer {
        search::memory_search(self.on(deps), args)
    }
    fn memory_show(&self, deps: &Deps, args: &ShowArgs, _: Ctx<'_>) -> Answer {
        show::memory_show(self.on(deps), args)
    }
    fn memory_write(&self, deps: &Deps, args: &WriteArgs, _: Ctx<'_>) -> Answer {
        write::memory_write(self.on(deps), args)
    }
    fn memory_update(&self, deps: &Deps, args: &UpdateArgs, _: Ctx<'_>) -> Answer {
        update::memory_update(self.on(deps), args)
    }
    fn memory_remove(&self, deps: &Deps, args: &RemoveArgs, _: Ctx<'_>) -> Answer {
        handlers::remove::memory_remove(self.on(deps), args)
    }
    fn memory_verify(&self, deps: &Deps, args: &VerifyArgs, _: Ctx<'_>) -> Answer {
        verify::memory_verify(self.on(deps), args)
    }
    fn memory_record_use(&self, deps: &Deps, args: &RecordUseArgs, _: Ctx<'_>) -> Answer {
        handlers::record_use::memory_record_use(self.on(deps), args)
    }
    fn episode(&self, deps: &Deps, args: &EpisodeArgs, _: Ctx<'_>) -> Answer {
        handlers::episode::episode(self.on(deps), args)
    }
    fn memory_admin(&self, deps: &Deps, args: &AdminArgs, _: Ctx<'_>) -> Answer {
        handlers::admin::memory_admin(self.on(deps), args)
    }
}

const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<LiveTools>();
};
