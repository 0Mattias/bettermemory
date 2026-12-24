//! The daemon in this process (`daemon.py` `serve` and `_serve_locked`,
//! 1443-1803; `cli/daemon_cmd.py` `_run_foreground`): the store opened as
//! the owner's process opens it (`startup::open_store`), the state folder
//! entered, the store's lock held while it serves (`daemon_loop::serve`),
//! the run at open under it (`_migrate_at_start`), the tools bound over
//! the store, each pool's worker keeping a store of the tools' file that
//! it lends to the calls it runs, the port bound, the state file written, the
//! app served on the listener through [`conn`](crate::conn) until the
//! shutdown route, a SIGTERM or the store's removal stops it, and then
//! `_stop_serving`'s order (`daemon_serve::stop_serving`) over the pools,
//! the watch, the orphan's save, the store and the state file.
//!
//! The decisions are the core's: [`Holder`] for the closures, the watch
//! (`daemon_watch`), the orphan's save (`daemon_orphan`), the pools
//! (`daemon_workers`), the optimizer (`daemon_loop::run_optimizer`). This
//! module is their effects: threads, the runtime, the process.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bettermemory_core::cli::Exit;
use bettermemory_core::daemon_guards::{internal_error, Header};
use bettermemory_core::daemon_hooks::{
    AuditArgs, BriefArgs, Heard, HookBodies, HookRoutes, PromptArgs, PyException, RuleArgs,
    StopStep,
};
use bettermemory_core::daemon_lock::{StdClock, StdLockFs};
use bettermemory_core::daemon_loop::{self, run_optimizer, Holder, Orphaning};
use bettermemory_core::daemon_orphan::{save_orphan, Held, Raised, SaveArgs};
use bettermemory_core::daemon_serve::{
    bind, stop_serving, write_daemon_state, Fault, Serving, StdListen, Stopping,
    FORWARDED_ALLOW_IPS, GRACEFUL_SHUTDOWN_SECONDS,
};
use bettermemory_core::daemon_spawn::{enter_state_dir, Paths, StdProcessEnv};
use bettermemory_core::daemon_state::{file_for, remove_state, Host, StateFile, StdStateFs};
use bettermemory_core::daemon_watch::{
    Declined, OnFs, StopFlag, StoreWatch, STOP_JOIN_SECONDS, STORE_WATCH_SECONDS, THREAD_NAME,
};
use bettermemory_core::daemon_workers::{
    Connection, Interrupter, Lifespan, Opener, Workers, WorkersLog, HOOK_BUSY_TIMEOUT_SECONDS,
    HOOK_WORKERS, TOOL_BUSY_TIMEOUT_SECONDS, TOOL_WORKERS,
};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::fsutil::fsdecode;
use bettermemory_core::identity::wire::{
    middleware, RequestId, Roots, RootsChannel, Session, WireContext,
};
use bettermemory_core::identity::Published;
use bettermemory_core::index_check::{optimize, optimize_apart, Logged, Reopen};
use bettermemory_core::json::utf8_text;
use bettermemory_core::live::host::{now, Environment};
use bettermemory_core::live::{publish, LiveTools, WorkerStore};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::{Chain, RpcError};
use bettermemory_core::mcp_http::{Answer, Incoming, JsonBody, Messages};
use bettermemory_core::mcp_message::{self, Message, Refused};
use bettermemory_core::mcp_params::SdkParams;
use bettermemory_core::origin_capture::std_getcwd;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::choose::HookResult;
use bettermemory_core::recall_hook;
use bettermemory_core::recall_hook::prompt::PromptLive;
use bettermemory_core::rule_check::StdLedger;
use bettermemory_core::rule_check_hook;
use bettermemory_core::session::SessionRegistry;
use bettermemory_core::startup::{open_store, AtOpen, Log, OpenedStore, Started};
use bettermemory_core::stop_live::{audit_transcript_in, AuditLive};
use bettermemory_core::store::create::{store_orphans, System};
use bettermemory_core::store::open::{open_as_owner, OpenError, WritableStore};
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::conn::{connection, unless, Served};
use crate::hooks::{hooks, WorkerPool};
use crate::http::{app, HealthSource, Shell, StoreError};
use crate::mcp::{service_on, Offload, Parts, Step};

/// `daemon.py`'s logger.
const LOGGER: &str = "bettermemory.daemon";

/// What `up --foreground` is given.
pub struct Options {
    /// `--port`; None reads `[daemon] port`.
    pub port: Option<i64>,
    pub host: String,
    pub version: String,
}

/// The hook pool, for the hook routes' services.
pub type HookPool = Workers<ToolsOpener>;

/// The hook bodies of this build over the process's notes, shared with
/// the tools (`LiveTools::hear`). Every body is bound; a step past a
/// body's cut raises `NotImplementedError` naming it
/// (`daemon_hooks::not_ported`), which the route answers as the reference
/// answers that body's raise.
pub struct DaemonBodies {
    pub heard: Arc<Heard>,
    /// The tools whose store each worker lends the bodies.
    pub tools: Arc<LiveTools>,
    pub log: Log,
}

impl HookBodies for DaemonBodies {
    type Conn = WorkerConn;
    fn store_path(&self, conn: &WorkerConn) -> PyStr {
        // As `LiveStore::path` spells it, so the tools read the same key.
        cps(&conn.path().to_string_lossy())
    }
    fn heard(&self) -> &Heard {
        &self.heard
    }
    fn on_stop(
        &self,
        conn: &mut WorkerConn,
        payload: &PyValue,
    ) -> Result<Option<StopStep>, PyException> {
        lent(conn.lend(|| crate::hook_capture::on_stop(&self.tools, payload)))
    }
    fn rule_check(&self, conn: &mut WorkerConn, args: RuleArgs) -> Result<PyValue, PyException> {
        let log = |logger: &str, line: &[u32]| (self.log)("WARNING", logger, line);
        let sides = rule_check_hook::Sides {
            lookup: &crate::hook_capture::account_home,
            ledger: &StdLedger::default(),
        };
        lent(conn.lend(|| {
            rule_check_hook::pre_tool_check(&self.tools, &self.heard, &log, &args, &sides)
        }))
    }
    fn audit_transcript(
        &self,
        conn: &mut WorkerConn,
        args: AuditArgs,
    ) -> Result<Option<PyValue>, PyException> {
        let log = |logger: &str, line: &[u32]| (self.log)("WARNING", logger, line);
        let live = AuditLive {
            state: &self.heard.recall,
            account_home: &crate::hook_capture::account_home,
            now: &bettermemory_core::live::host::now,
        };
        lent(conn.lend(|| audit_transcript_in(&self.tools, &self.heard, &live, &log, &args)))
    }
    fn close_failed(&self, conn: &mut WorkerConn, batch_id: &[u32]) -> Result<(), PyException> {
        lent(conn.lend(|| crate::hook_capture::close_failed(&self.tools, batch_id)))
    }
    fn session_brief(
        &self,
        conn: &mut WorkerConn,
        args: BriefArgs,
    ) -> Result<HookResult, PyException> {
        let log = |logger: &str, line: &[u32]| (self.log)("WARNING", logger, line);
        lent(conn.lend(|| recall_hook::session_brief(&self.tools, &self.heard, &log, &args)))
    }
    fn prompt_recall(
        &self,
        conn: &mut WorkerConn,
        args: PromptArgs,
    ) -> Result<HookResult, PyException> {
        let log = |logger: &str, line: &[u32]| (self.log)("WARNING", logger, line);
        let live = PromptLive {
            state: &self.heard.recall,
            account_home: &crate::hook_capture::account_home,
            now: &bettermemory_core::live::host::now,
        };
        lent(
            conn.lend(|| {
                recall_hook::prompt_recall_in(&self.tools, &self.heard, &live, &log, &args)
            }),
        )
    }
}

/// A body run on a worker's lent store; a store that would not open
/// raises as the open's error.
fn lent<T>(got: Result<Result<T, PyException>, OpenError>) -> Result<T, PyException> {
    got.map_err(|e| PyException {
        class: e.class().to_owned(),
        message: cps(&e.to_string()),
    })?
}

fn emit(log: &Log, logged: &Logged) {
    if logged.level != "debug" {
        log(&logged.level.to_ascii_uppercase(), LOGGER, &logged.text);
    }
}

/// The log on stderr, as `logging.basicConfig` writes it at INFO, without
/// the time.
pub fn stderr_log() -> Log {
    Arc::new(|level, logger, line| eprintln!("[{level}] {logger}: {}", utf8_text(line)))
}

fn text_of(path: &Path) -> PyStr {
    fsdecode(path.as_os_str())
}

fn bytes_of(text: &[u32]) -> Vec<u8> {
    utf8_text(text).into_bytes()
}

/// The daemon's own store and the optimizer's: `Store.reopen` of the
/// served file, as the event loop's connection of the reference.
#[derive(Clone)]
pub struct StoreOpener {
    pub path: PathBuf,
    pub keys_dir: PathBuf,
    pub version: String,
}

impl StoreOpener {
    /// A store of the file waiting `busy_timeout` seconds for a lock; one
    /// open for reading only where its key is withheld, as the start said.
    pub fn open(&self, busy_timeout: f64) -> Result<WritableStore, String> {
        let mut provider = System {
            engine_version: self.version.clone(),
        };
        let store = open_as_owner(&self.path, &self.keys_dir, &mut provider, &mut Vec::new())
            .map_err(|e| e.to_string())?;
        store
            .connection()
            .busy_timeout(Duration::from_secs_f64(busy_timeout))
            .map_err(|e| e.to_string())?;
        Ok(store)
    }
}

/// `Store.reopen(busy_timeout=...)` for a pool's worker: a store of the
/// tools' file that the worker keeps and lends to the calls it runs
/// (`LiveTools::worker_store`).
#[derive(Clone)]
pub struct ToolsOpener {
    pub tools: Arc<LiveTools>,
}

/// One worker's store. The interrupter the pool takes at a job's start
/// reads `running`, which each lending sets to the store the call runs on,
/// so `finish_pools`'s interrupt reaches that call's connections, those of
/// a store opened anew after a panic included.
pub struct WorkerConn {
    store: WorkerStore,
    running: Arc<Mutex<Interrupter>>,
}

impl WorkerConn {
    /// `body`, whose tool calls on this thread run on this worker's store.
    pub fn lend<T>(&mut self, body: impl FnOnce() -> T) -> Result<T, OpenError> {
        // Opens a store where a call's panic lost the last one.
        self.store.lend(|| ())?;
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) =
            Arc::new(self.store.interrupter());
        self.store.lend(body)
    }

    /// The store file.
    pub fn path(&self) -> &Path {
        self.store.path()
    }
}

impl Connection for WorkerConn {
    fn in_transaction(&self) -> bool {
        self.store.in_transaction()
    }
    fn path(&self) -> String {
        self.store.path().display().to_string()
    }
    fn interrupter(&self) -> Interrupter {
        let running = Arc::clone(&self.running);
        Arc::new(move || (running.lock().unwrap_or_else(|e| e.into_inner()))())
    }
    fn close(self) {}
}

impl Opener for ToolsOpener {
    type Conn = WorkerConn;
    type Error = String;
    fn reopen(&self, busy_timeout: f64) -> Result<WorkerConn, String> {
        let store = self
            .tools
            .worker_store(Duration::from_secs_f64(busy_timeout))
            .map_err(|e| e.to_string())?;
        let running: Interrupter = Arc::new(store.interrupter());
        Ok(WorkerConn {
            store,
            running: Arc::new(Mutex::new(running)),
        })
    }
}

struct StderrWorkers(Log);

impl WorkersLog for StderrWorkers {
    fn warning(&self, text: &str) {
        (self.0)("WARNING", LOGGER, &cps(text));
    }
}

/// `pydantic_core.from_json` (unit mcpjson's `jiter`).
struct JiterBody;

impl JsonBody for JiterBody {
    fn from_json(&self, body: &[u8]) -> Result<PyValue, PyStr> {
        bettermemory_core::jiter::from_json(body)
    }
}

fn wire_id(id: mcp_message::RequestId) -> RequestId {
    match id {
        mcp_message::RequestId::Int(d) => RequestId::Int(d),
        mcp_message::RequestId::Str(s) => RequestId::Str(s),
    }
}

/// `jsonrpc_message_adapter.validate_python` (unit mcpmessage).
struct SdkMessages;

impl Messages for SdkMessages {
    fn message(&self, raw: &PyValue) -> Incoming {
        match mcp_message::validate(raw) {
            Ok(Message::Request { id, method, params }) => Incoming::Request {
                id: wire_id(id),
                method,
                params,
            },
            Ok(Message::Notification { method, params }) => {
                Incoming::Notification { method, params }
            }
            Ok(Message::Response { .. } | Message::Error { .. }) => Incoming::Answer,
            Err(Refused::Invalid(text)) => Incoming::Refused(Some(text)),
            Err(Refused::NotPorted(_)) => Incoming::Refused(None),
        }
    }
}

/// One HTTP request as `identity.middleware` reads it: its method, its
/// headers latin-1 decoded, its id, and a stateless session (no client
/// info, no roots).
struct HttpContext {
    method: PyStr,
    headers: Vec<(PyStr, PyStr)>,
    id: Option<RequestId>,
}

impl WireContext for HttpContext {
    type Key = ();
    fn method(&self) -> Option<PyStr> {
        Some(self.method.clone())
    }
    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>> {
        Some(self.headers.clone())
    }
    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)> {
        None
    }
    fn request_id(&self) -> Option<RequestId> {
        self.id.clone()
    }
    fn session(&self) -> Session<()> {
        Session::Absent
    }
}

impl RootsChannel for HttpContext {
    fn declares_roots(&self) -> bool {
        false
    }
    async fn list_roots(&self, _: Duration) -> Option<Vec<Option<PyStr>>> {
        None
    }
}

/// The middleware of one `/mcp` request, run on the tool worker: the
/// caller resolved and published on that thread (`live::publish`) until
/// the reply is built.
struct HttpChain {
    headers: Vec<(PyStr, PyStr)>,
    id: Option<RequestId>,
    roots: Roots<()>,
}

fn http_chain(headers: &[Header], body: Option<&[u8]>) -> HttpChain {
    let latin1 = |b: &[u8]| b.iter().map(|&c| u32::from(c)).collect::<PyStr>();
    let id = body
        .and_then(|b| bettermemory_core::jiter::from_json(b).ok())
        .and_then(|v| match v.get("id") {
            Some(PyValue::Int(d)) => Some(RequestId::Int(d.clone())),
            Some(PyValue::Str(s)) => Some(RequestId::Str(s.clone())),
            _ => None,
        });
    HttpChain {
        headers: headers
            .iter()
            .map(|(n, v)| (latin1(n), latin1(v)))
            .collect(),
        id,
        roots: Roots::default(),
    }
}

impl Chain for HttpChain {
    async fn call<T>(
        &mut self,
        method: &[u32],
        next: impl AsyncFnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let ctx = HttpContext {
            method: method.to_vec(),
            headers: self.headers.clone(),
            id: self.id.clone(),
        };
        let env = Environment::of_process();
        let mut published = Published::default();
        middleware(
            &ctx,
            &self.roots,
            &mut published,
            &mut |name| env.get(name),
            &mut std_getcwd,
            async |caller: &mut Published| {
                let _lent = publish(caller);
                next().await
            },
        )
        .await
    }
}

/// The holder and the effects its closures reach, under one lock: the
/// daemon's own store (the event loop's connection of the reference),
/// the watch, the optimizer's thread.
struct Effects {
    store: Option<WritableStore>,
    store_text: PyStr,
    watch: StoreWatch<DateTime>,
    watch_thread: Option<(Arc<StopFlag>, JoinHandle<()>)>,
    optimizer: Option<(Arc<StopFlag>, JoinHandle<()>)>,
    shutdown: Arc<dyn Fn() + Send + Sync>,
    log: Log,
}

struct Daemon {
    holder: Holder,
    fx: Effects,
}

fn lock(shared: &Mutex<Daemon>) -> MutexGuard<'_, Daemon> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

fn declined(d: Declined) -> Fault {
    match d {
        Declined::Raised(e) => Fault::Exception(e.name().to_owned()),
        Declined::NotPorted => Fault::Exception("NotPorted".to_owned()),
    }
}

/// `thread.join(timeout)`: the thread joined once it ends within the
/// bound, else left to end on its own (a daemon thread).
fn join_within(flag: &StopFlag, handle: JoinHandle<()>, seconds: f64) {
    flag.set();
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

impl Orphaning for Effects {
    fn save(&mut self, into: Option<&[u32]>) -> Result<Option<PyStr>, Fault> {
        let Some(store) = &self.store else {
            return Err(Fault::Exception("ProgrammingError".to_owned()));
        };
        let held = Held {
            conn: store.connection(),
            path: &self.store_text,
            store_id: store.store_id(),
        };
        let own: Vec<(String, (u64, u64))> = self
            .watch
            .files
            .iter()
            .map(|(suffix, id)| ((*suffix).to_owned(), *id))
            .collect();
        let (at, mut logs) = (now(), Vec::new());
        let args = SaveArgs {
            now: &at,
            into,
            successor_after: self.watch.started_at.as_ref(),
            own_files: &own,
        };
        let saved = save_orphan(
            &StdFs,
            &mut StdStateFs,
            Flavour::Posix,
            &held,
            &args,
            &mut logs,
        );
        for line in logs {
            (self.log)(line.level(), LOGGER, &line.message());
        }
        saved.map_err(|Raised(class)| Fault::Exception(class.to_owned()))
    }

    fn moved(&mut self) -> Result<bool, Fault> {
        let mut warned: Vec<PyStr> = Vec::new();
        let moved = self.watch.moved(&mut OnFs(&StdFs), &mut warned);
        for text in warned {
            (self.log)("WARNING", LOGGER, &text);
        }
        moved.map_err(declined)
    }

    fn shutdown(&mut self) {
        (self.shutdown)();
    }

    fn stop_optimizer(&mut self) {
        if let Some((flag, handle)) = self.optimizer.take() {
            flag.set();
            let _ = handle.join();
        }
    }

    fn stop_watch(&mut self) -> Result<(), Fault> {
        if let Some((flag, handle)) = self.watch_thread.take() {
            join_within(&flag, handle, STOP_JOIN_SECONDS);
        }
        Ok(())
    }
}

/// `_add_health_route`'s reads.
struct DaemonHealth {
    shared: Arc<Mutex<Daemon>>,
    path: PathBuf,
    text: PyStr,
    version: PyStr,
}

impl HealthSource for DaemonHealth {
    fn store_orphans(&self) -> Result<Vec<PyStr>, StoreError> {
        let daemon = lock(&self.shared);
        let store = daemon.fx.store.as_ref().ok_or(StoreError)?;
        let found = store_orphans(store.connection(), &self.path).map_err(|_| StoreError)?;
        Ok(found.iter().map(|p| text_of(p)).collect())
    }
    fn store_path(&self) -> PyStr {
        self.text.clone()
    }
    fn pid(&self) -> u32 {
        std::process::id()
    }
    fn served_version(&self) -> PyStr {
        self.version.clone()
    }
}

/// The tool pool as the `/mcp` route's offload: each step a job, its
/// answer sent back to the request's task; a pool that refuses or a step
/// that panics answers Starlette's 500.
fn offload_to(pool: Workers<ToolsOpener>) -> Offload {
    Arc::new(move |step: Step| {
        let (send, answer) = tokio::sync::oneshot::channel();
        // The step publishes the caller inside the lending, so the call
        // runs on the worker's store with its caller.
        let sent = pool.run_then(
            move |conn: &mut WorkerConn| {
                conn.lend(step)
                    .unwrap_or_else(|_| Answer::Reply(internal_error()))
            },
            move |outcome| {
                let _ = send.send(outcome);
            },
        );
        Box::pin(async move {
            if sent.is_err() {
                return Answer::Reply(internal_error());
            }
            match answer.await {
                Ok(Ok(answered)) => answered,
                _ => Answer::Reply(internal_error()),
            }
        })
    })
}

/// `_run_foreground(port)`: the store opened, the state folder entered,
/// then `serve`. Answers the exit status.
pub fn run(options: &Options) -> i32 {
    let log = stderr_log();
    // The run at open waits for the lock (`_migrate_at_start`).
    let opened = match open_store(&options.version, &log, &mut |notice| eprint!("{notice}")) {
        Ok(opened) => opened,
        Err(exit) => return ended(&exit),
    };
    let store_text = text_of(&opened.store_path);
    let fail = |what: &str| {
        log("ERROR", LOGGER, &cps(what));
        1
    };
    let cwd = std::env::current_dir().map(|d| d.into_os_string().into_encoded_bytes());
    let Ok(cwd) = cwd else {
        return fail("the working directory cannot be read");
    };
    let home = std::env::var_os("HOME").map(|h| fsdecode(&h));
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut paths = Paths {
        host: Host {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: &cwd,
            cached: true,
        },
        home: home.as_deref(),
        lookup: &mut lookup,
    };
    let state_dir = match enter_state_dir(
        &mut paths,
        &mut StdStateFs,
        &mut StdProcessEnv,
        &text_of(&opened.state_dir),
        &store_text,
    ) {
        Ok(dir) => dir,
        Err(e) => return fail(&format!("the state folder: {}", e.name())),
    };
    let cwd = bytes_of(&state_dir);
    let host = Host {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: &cwd,
        cached: true,
    };
    let lock_path = match file_for(&host, &state_dir, &store_text, StateFile::Lock) {
        Ok(path) => path,
        Err(e) => return fail(&format!("the lock file: {}", e.name())),
    };
    let mut said = Vec::new();
    let served = daemon_loop::serve(
        &mut StdLockFs,
        &mut StdClock::default(),
        &lock_path,
        &store_text,
        &mut said,
        || serve_locked(options, opened, &state_dir, &log),
    );
    for line in &said {
        emit(&log, line);
    }
    match served {
        Ok(served) => served.status(),
        Err(e) => fail(&format!("the store's lock: {}", e.name())),
    }
}

/// The status a start's refusal ends in, its text on stderr.
fn ended(exit: &Exit) -> i32 {
    eprint!("{}", utf8_text(&exit.stderr));
    exit.code
}

/// `[daemon] port`.
fn configured_port(tools: &LiveTools) -> i64 {
    match tools.config.get("daemon", "port") {
        bettermemory_core::config::Setting::Int(n) => n
            .to_i128()
            .and_then(|n| i64::try_from(n).ok())
            .unwrap_or(i64::MAX),
        _ => 7397,
    }
}

/// `_serve_locked`: `_migrate_at_start` first, then the tools bound over
/// the store (`build_server`) and the serving.
fn serve_locked(options: &Options, opened: OpenedStore, state_dir: &[u32], log: &Log) -> i32 {
    let started = opened
        .run_at_open(AtOpen::Daemon)
        .and_then(|opened| opened.serve(Arc::new(SessionRegistry::default())));
    let Started {
        mut tools,
        store_path,
        keys_dir,
        ..
    } = match started {
        Ok(started) => started,
        Err(exit) => return ended(&exit),
    };
    let (store_path, keys_dir) = (store_path.as_path(), keys_dir.as_path());
    let store_text = text_of(store_path);
    let fail = |what: String| {
        log("ERROR", LOGGER, &cps(&what));
        1
    };
    let requested = options.port.unwrap_or_else(|| configured_port(&tools));
    let listener: TcpListener = match bind(&mut StdListen, &options.host, requested) {
        Ok(listener) => listener,
        Err(e) => return fail(format!("bind failed: {}", e.name())),
    };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else {
        return fail("the bound port cannot be read".to_owned());
    };
    let Ok(token) = daemon_loop::system_token() else {
        return fail("the random source failed".to_owned());
    };
    let opener = StoreOpener {
        path: store_path.to_path_buf(),
        keys_dir: keys_dir.to_path_buf(),
        version: options.version.clone(),
    };
    let own = match opener.open(TOOL_BUSY_TIMEOUT_SECONDS) {
        Ok(own) => own,
        Err(e) => {
            return fail(format!(
                "the store {} cannot be opened: {e}",
                store_path.display()
            ))
        }
    };
    let wlog: Arc<dyn WorkersLog> = Arc::new(StderrWorkers(Arc::clone(log)));
    // `recall.WORDS` and `outside_input.OUTSIDE`: the hooks fill them, the
    // tools read them.
    let heard = Arc::new(Heard::new());
    tools.hear(Arc::clone(&heard) as _);
    let tools = Arc::new(tools);
    let hook_tools = Arc::clone(&tools);
    let workers = ToolsOpener {
        tools: Arc::clone(&tools),
    };
    let hook_pool: HookPool = Workers::new(
        workers.clone(),
        HOOK_WORKERS,
        "hook",
        HOOK_BUSY_TIMEOUT_SECONDS,
        Arc::clone(&wlog),
    );
    let tool_pool = Workers::new(
        workers,
        TOOL_WORKERS,
        "tool",
        TOOL_BUSY_TIMEOUT_SECONDS,
        Arc::clone(&wlog),
    );
    let lifespan = Lifespan {
        pools: vec![Arc::new(hook_pool.clone()), Arc::new(tool_pool.clone())],
        log: Arc::clone(&wlog),
    };
    let (stop_tx, stop_rx) = watch::channel(false);
    let stop_tx = Arc::new(stop_tx);
    let shutdown: Arc<dyn Fn() + Send + Sync> = {
        let stop_tx = Arc::clone(&stop_tx);
        Arc::new(move || {
            stop_tx.send_replace(true);
        })
    };
    let cwd = bytes_of(state_dir);
    let shared = Arc::new(Mutex::new(Daemon {
        holder: Holder::default(),
        fx: Effects {
            store: Some(own),
            store_text: store_text.clone(),
            watch: StoreWatch::new(
                Flavour::Posix,
                store_path.as_os_str().as_encoded_bytes(),
                &cwd,
                STORE_WATCH_SECONDS,
            ),
            watch_thread: None,
            optimizer: None,
            shutdown: Arc::clone(&shutdown),
            log: Arc::clone(log),
        },
    }));
    let parts = Parts {
        params: Arc::new(SdkParams),
        arguments: Arc::new(ToolArguments),
        tools,
        parser: Arc::new(JiterBody),
        messages: Arc::new(SdkMessages),
        version: options.version.clone(),
    };
    let hooks = hooks(
        HookRoutes::new(
            Arc::new(DaemonBodies {
                heard,
                tools: hook_tools,
                log: Arc::clone(log),
            }),
            Arc::clone(&wlog),
        ),
        Arc::new(WorkerPool {
            workers: Arc::new(hook_pool.clone()),
            // A worker's failed `Store.reopen`: sqlite3's error.
            open_failure: Arc::new(|e: &String| PyException {
                class: "OperationalError".to_owned(),
                message: cps(e),
            }),
        }),
    );
    let shell = Shell {
        token: token.clone(),
        port: Some(port),
        server: Some((options.host.clone(), port)),
        health: Arc::new(DaemonHealth {
            shared: Arc::clone(&shared),
            path: store_path.to_path_buf(),
            text: store_text.clone(),
            version: cps(&options.version),
        }),
        shutdown: Arc::clone(&shutdown),
        hooks,
        mcp: service_on(parts, http_chain, offload_to(tool_pool)),
    };
    let host = Host {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: &cwd,
        cached: true,
    };
    let (started, version, host_text) = (now(), cps(&options.version), cps(&options.host));
    let serving = Serving {
        pid: std::process::id(),
        port,
        token: &token,
        version: &version,
        store: &store_text,
        started: &started,
        host: &host_text,
    };
    match write_daemon_state(&host, &mut StdStateFs, state_dir, &serving) {
        Ok(line) => emit(log, &line),
        Err(e) => return fail(format!("the state file: {}", e.name())),
    }
    sigterm(&shutdown);
    lifespan_start(&shared, &opener);
    let forwarded =
        std::env::var("FORWARDED_ALLOW_IPS").unwrap_or_else(|_| FORWARDED_ALLOW_IPS.to_owned());
    let served = Served {
        app: app(shell),
        forwarded_allow_ips: forwarded,
        stop: stop_rx,
    };
    if let Err(e) = run_server(listener, served) {
        log("ERROR", LOGGER, &cps(&format!("the server failed: {e}")));
    }
    lifespan.close_workers();
    {
        let mut daemon = lock(&shared);
        let Daemon { holder, fx } = &mut *daemon;
        let mut said = Vec::new();
        if holder.lifespan_end(fx, &store_text, &mut said).is_err() {
            log(
                "ERROR",
                "uvicorn.error",
                &cps("Exception in 'lifespan' protocol"),
            );
        }
        for line in &said {
            emit(log, line);
        }
    }
    let mut down = Down {
        shared: &shared,
        lifespan: &lifespan,
        state_dir,
        store_text: &store_text,
        cwd: &cwd,
    };
    let mut said = Vec::new();
    let stopped = stop_serving(&mut down, &store_text, &mut said);
    for line in &said {
        emit(log, line);
    }
    match stopped {
        Ok(()) => 0,
        Err(fault) => fail(format!("the stop raised {}", fault.name())),
    }
}

/// uvicorn installs nothing here: a SIGTERM taken by a thread of its own
/// asks the server to exit, as the reference's handler does.
#[cfg(unix)]
fn sigterm(shutdown: &Arc<dyn Fn() + Send + Sync>) {
    let shutdown = Arc::clone(shutdown);
    let _ = std::thread::Builder::new()
        .name("bettermemory-sigterm".to_owned())
        .spawn(move || {
            if bettermemory_sys::wait_sigterm().is_ok() {
                shutdown();
            }
        });
}

#[cfg(not(unix))]
fn sigterm(_: &Arc<dyn Fn() + Send + Sync>) {}

/// `_watch_lifespan`'s start: the watch started and its thread spawned
/// where it answers true, then the optimizer's first run scheduled.
fn lifespan_start(shared: &Arc<Mutex<Daemon>>, opener: &StoreOpener) {
    let mut daemon = lock(shared);
    let fx = &mut daemon.fx;
    let mut warned: Vec<PyStr> = Vec::new();
    let started = fx
        .watch
        .start(cfg!(windows), &mut OnFs(&StdFs), &mut warned, now);
    for text in warned {
        (fx.log)("WARNING", LOGGER, &text);
    }
    if started == Ok(true) {
        let (flag, watch, on_shared) = (
            Arc::new(StopFlag::new()),
            fx.watch.clone(),
            Arc::clone(shared),
        );
        let (theirs, log) = (Arc::clone(&flag), Arc::clone(&fx.log));
        let spawned = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                let mut warned: Vec<PyStr> = Vec::new();
                let _ = watch.run(&mut OnFs(&StdFs), &mut &*theirs, &mut warned, || {
                    let mut daemon = lock(&on_shared);
                    let Daemon { holder, fx } = &mut *daemon;
                    let mut said = Vec::new();
                    let store = fx.store_text.clone();
                    let _ = holder.orphaned(fx, &store, &mut said);
                    for line in &said {
                        emit(&fx.log, line);
                    }
                });
                for text in warned {
                    log("WARNING", LOGGER, &text);
                }
            });
        if let Ok(handle) = spawned {
            fx.watch_thread = Some((flag, handle));
        }
    }
    let flag = Arc::new(StopFlag::new());
    let (theirs, opener, log, store) = (
        Arc::clone(&flag),
        opener.clone(),
        Arc::clone(&fx.log),
        fx.store_text.clone(),
    );
    let spawned = std::thread::Builder::new()
        .name("bettermemory-optimize".to_owned())
        .spawn(move || {
            let clock = Instant::now();
            let mut monotonic = || clock.elapsed().as_secs_f64();
            run_optimizer(
                &mut &*theirs,
                &store,
                || {
                    let reopen = || opener.open(0.0).map_err(Reopen::Skipped);
                    match optimize_apart(
                        &opener.path,
                        "schedule",
                        reopen,
                        |_| Ok(()),
                        &mut monotonic,
                    ) {
                        Ok((_, line)) => {
                            emit(&log, &line);
                            Ok(())
                        }
                        Err(e) => Err(cps(&format!("{e:?}"))),
                    }
                },
                |line| emit(&log, &line),
            );
        });
    if let Ok(handle) = spawned {
        fx.optimizer = Some((flag, handle));
    }
}

/// The server's run: connections accepted until the stop, then the
/// listener closed and the connections in flight given
/// `GRACEFUL_SHUTDOWN_SECONDS` before they are cut.
fn run_server(listener: TcpListener, served: Served) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let mut tasks = JoinSet::new();
        let mut stop = served.stop.clone();
        loop {
            let stopping = async {
                let _ = stop.wait_for(|s| *s).await;
            };
            match unless(listener.accept(), stopping).await {
                Some(Ok((stream, peer))) => {
                    tasks.spawn(connection(stream, peer.ip(), served.clone()));
                }
                Some(Err(_)) => tokio::time::sleep(Duration::from_millis(10)).await,
                None => break,
            }
            while tasks.try_join_next().is_some() {}
        }
        drop(listener);
        let graceful = Duration::from_secs(u64::from(GRACEFUL_SHUTDOWN_SECONDS));
        let _ = tokio::time::timeout(graceful, async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    })
}

/// `_stop_serving`'s effects.
struct Down<'a> {
    shared: &'a Arc<Mutex<Daemon>>,
    lifespan: &'a Lifespan,
    state_dir: &'a [u32],
    store_text: &'a [u32],
    cwd: &'a [u8],
}

impl Stopping for Down<'_> {
    fn close_workers(&mut self) -> Result<(), Fault> {
        self.lifespan.close_workers();
        Ok(())
    }
    fn stop_watch(&mut self) -> Result<(), Fault> {
        lock(self.shared).fx.stop_watch()
    }
    fn settled(&self) -> bool {
        lock(self.shared).holder.settled
    }
    fn settle(&mut self) -> Result<(), Fault> {
        let mut daemon = lock(self.shared);
        let Daemon { holder, fx } = &mut *daemon;
        let mut said = Vec::new();
        let settled = holder.settle(fx, self.store_text, &mut said);
        for line in &said {
            emit(&fx.log, line);
        }
        settled
    }
    fn finish_workers(&mut self) -> Result<(), Fault> {
        self.lifespan.finish_workers();
        Ok(())
    }
    fn optimize_store(&mut self) -> Result<(), Fault> {
        let mut daemon = lock(self.shared);
        let fx = &mut daemon.fx;
        let Some(store) = fx.store.as_mut() else {
            return Ok(());
        };
        let clock = Instant::now();
        match optimize(store, "shutdown", &mut || clock.elapsed().as_secs_f64()) {
            Ok((_, line)) => {
                emit(&fx.log, &line);
                Ok(())
            }
            Err(_) => Err(Fault::Exception("Error".to_owned())),
        }
    }
    fn close_store(&mut self) -> Result<(), Fault> {
        lock(self.shared).fx.store = None;
        Ok(())
    }
    fn remove_state(&mut self) -> Result<(), Fault> {
        let host = Host {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: self.cwd,
            cached: true,
        };
        let pid = i64::from(std::process::id());
        remove_state(
            &host,
            &mut StdStateFs,
            self.state_dir,
            self.store_text,
            Some(pid),
        )
        .map_err(|e| Fault::Exception(e.name().to_owned()))
    }
    fn close_socket(&mut self) -> Result<(), Fault> {
        // The listener closed when the server stopped serving.
        Ok(())
    }
}
