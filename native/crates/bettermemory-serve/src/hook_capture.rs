//! The Stop's capture half bound to the daemon (`capture_hook.on_stop`
//! and `close_failed` over a worker's store): the core's
//! [`capture_hook`](bettermemory_core::capture_hook) over the store the
//! worker lends (`live::Call`'s capture rows, `store.batch()` as the
//! binding's held transaction), the process's clock, ULIDs and random
//! bytes, the transcript read through the file system, the caller's
//! worktree root by `origin.capture_caller` over the tools' host, and the
//! project roots by `scope_match.project_scopes_and_roots` over the
//! store's active records. The rule check's targets and the Stop audit's
//! front are bound here too, ahead of the bodies they lead to.

use std::rc::Rc;

use bettermemory_core::capture_batch::store::{
    CaptureEffects, CaptureRows, CaptureStore, Guard, StoreError,
};
use bettermemory_core::capture_batch::TOKEN_BYTES;
use bettermemory_core::capture_hook::files::OnFs;
use bettermemory_core::capture_hook::{
    self as hook, BatchedCaptures, CaptureSettings, Sides, StopReads,
};
use bettermemory_core::config::{Config, Setting};
use bettermemory_core::daemon_hooks::{
    not_ported, rule_answer, AuditArgs, PyException, RuleArgs, StopStep,
};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::StdFs;
use bettermemory_core::hook_audit::{audit_front, Front};
use bettermemory_core::identity::Published;
use bettermemory_core::live::capture::Captures;
use bettermemory_core::live::digest::Actives;
use bettermemory_core::live::{host::now, Call, LiveTools};
use bettermemory_core::log::LogRow;
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::owner_probe::probe;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::Memory;
use bettermemory_core::rule_targets::{checked_targets, Host as TargetHost};
use bettermemory_core::scope_match::detect::{
    project_scopes_and_roots, ComputedScopes, ScopeGroup, ScopeMemoKey, ScopeStore,
};
use bettermemory_core::scope_match::volume_probe;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::transcript::reverse::FsOpener;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

fn exception(class: &str, message: &str) -> PyException {
    PyException {
        class: class.to_owned(),
        message: cps(message),
    }
}

/// What a tool call's bundle could not do, as the body's raise.
fn failed(failure: &Failure) -> PyException {
    let (class, message) = match failure {
        Failure::Value(m) => ("ValueError", m.clone()),
        Failure::Sqlite(_) => ("OperationalError", Vec::new()),
        Failure::Other(m) => ("Exception", m.clone()),
        _ => ("Exception", Vec::new()),
    };
    PyException {
        class: class.to_owned(),
        message,
    }
}

/// `config.capture`.
pub fn settings(config: &Config) -> CaptureSettings {
    let int = |key, default| match config.get("capture", key) {
        Setting::Int(n) => n.to_i128().unwrap_or(default),
        _ => default,
    };
    CaptureSettings {
        stop_checkpoint: config.get("capture", "stop_checkpoint").as_bool(),
        checkpoint_tokens: int("checkpoint_tokens", 12_000),
        daily_cap: int("daily_cap", 12),
    }
}

/// The capture rows of the call's store, `store.batch()` its binding's.
struct Log {
    captures: Captures,
    binding: MembershipBinding,
}

impl CaptureRows for Log {
    fn capture_rows(&mut self, kinds: &[&str]) -> Result<Vec<LogRow>, StoreError> {
        self.captures.capture_rows(kinds)
    }
}

impl CaptureStore for Log {
    fn record_capture(
        &mut self,
        kind: &str,
        payload: PyValue,
        session: Option<&[u32]>,
        ts: Option<&str>,
        guard: Option<&mut Guard<'_>>,
    ) -> Result<LogRow, StoreError> {
        self.captures
            .record_capture(kind, payload, session, ts, guard)
    }
    fn events_since(&mut self, since: &DateTime) -> Result<Vec<PyValue>, StoreError> {
        self.captures.events_since(since)
    }
    fn as_rows(&mut self) -> &mut dyn CaptureRows {
        self
    }
}

/// Why the batch did not commit: its body's raise, or the transaction's.
enum Batched {
    Body(StoreError),
    Write(WriteError),
    Raised(Raised),
}

impl From<WriteError> for Batched {
    fn from(e: WriteError) -> Self {
        Batched::Write(e)
    }
}

impl From<Raised> for Batched {
    fn from(e: Raised) -> Self {
        Batched::Raised(e)
    }
}

impl BatchedCaptures for Log {
    fn batch(
        &mut self,
        body: &mut dyn FnMut(&mut dyn CaptureStore) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let captures = &mut self.captures;
        let done = self
            .binding
            .batch_with(&mut || body(captures).map_err(Batched::Body));
        done.map_err(|e| match e {
            Batched::Body(e) => e,
            Batched::Write(e) => StoreError::Store {
                class: e.class().to_owned(),
                message: bettermemory_core::unicode::to_string(&e.message_points())
                    .unwrap_or_default(),
            },
            Batched::Raised(e) => StoreError::Store {
                class: e.class.to_owned(),
                message: e.message,
            },
        })
    }
    fn as_store(&mut self) -> &mut dyn CaptureStore {
        self
    }
}

/// The process's clock, ULIDs and random bytes.
struct System;

impl CaptureEffects for System {
    fn utcnow(&mut self) -> DateTime {
        now()
    }
    fn generate_ulid(&mut self) -> PyStr {
        cps(&bettermemory_core::store::create::system_ulid().expect("the system's random source"))
    }
    fn token_bytes(&mut self) -> [u8; TOKEN_BYTES] {
        let random =
            bettermemory_core::daemon_proof::system_random().expect("the system's random source");
        let mut out = [0; TOKEN_BYTES];
        out.copy_from_slice(&random[..TOKEN_BYTES]);
        out
    }
    fn local_to_utc(&mut self, _: &DateTime) -> Result<DateTime, StoreError> {
        // `on_stop` reads aware times only.
        Err(StoreError::Store {
            class: "NotImplementedError".to_owned(),
            message: "a naive time is not read in the local zone here".to_owned(),
        })
    }
}

/// The active records as the scope detectors read them.
struct Active(Rc<Vec<Memory>>);

impl ScopeStore for Active {
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>> {
        None
    }
    fn digest_memo(
        &mut self,
        _: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes {
        compute(self)
    }
    fn load_all(&mut self) -> Vec<Memory> {
        self.0.to_vec()
    }
}

/// The reads past the log, over the call.
struct Reads<'a> {
    call: Call<'a>,
}

impl StopReads for Reads<'_> {
    fn worktree_root(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, PyException> {
        // A hook has no caller of its own: the request's is the default.
        let found = self
            .call
            .tools
            .host
            .capture_caller(Some(cwd), &Published::default())?;
        Ok(found.origin.worktree_root)
    }

    fn project_roots(&mut self) -> Result<Vec<(PyStr, PyStr)>, PyException> {
        let actives = Actives::new(self.call);
        let records = actives.all().map_err(|f| failed(&f))?.to_vec();
        let home = self.call.tools.host.home.clone();
        let mut probe = volume_probe(&StdFs);
        let mut store = Active(Rc::new(records));
        let (_, roots) = project_scopes_and_roots(&mut store, home.as_deref(), &mut probe)
            .map_err(|e| exception("Exception", &format!("{e:?}")))?;
        Ok(roots)
    }
}

#[cfg(unix)]
pub(crate) fn account_home(name: &[u32]) -> UserHome {
    let Some(text) = bettermemory_core::unicode::to_string(name) else {
        return UserHome::Refused;
    };
    match bettermemory_sys::account_home(Some(text.as_bytes())) {
        Ok(Some(home)) => UserHome::Found(bettermemory_core::fsutil::fsdecode(home.as_os_str())),
        Ok(None) => UserHome::Unknown,
        Err(_) => UserHome::Refused,
    }
}

#[cfg(not(unix))]
pub(crate) fn account_home(_: &[u32]) -> UserHome {
    UserHome::Unknown
}

/// `body` over the call of the store lent to this thread.
fn over<T>(
    tools: &LiveTools,
    body: impl FnOnce(Call<'_>, &mut Log) -> Result<T, PyException>,
) -> Result<T, PyException> {
    let answered = tools.with_deps(|deps, published| {
        let call = Call {
            deps,
            tools,
            published,
        };
        let mut log = Log {
            captures: call.captures(),
            binding: deps.store.binding.clone(),
        };
        Ok(body(call, &mut log))
    });
    answered.map_err(|f| failed(&f))?
}

/// `capture_hook.on_stop(config, store, payload)`.
pub fn on_stop(tools: &LiveTools, payload: &PyValue) -> Result<Option<StopStep>, PyException> {
    let settings = settings(&tools.config);
    let cwd = std::env::current_dir()
        .map(|d| d.into_os_string().into_encoded_bytes())
        .map_err(|_| exception("FileNotFoundError", ""))?;
    over(tools, |call, log| {
        let home = call.tools.host.home.clone();
        let mut files = OnFs {
            fs: &StdFs,
            cwd: &cwd,
            home: home.as_deref(),
            lookup: &account_home,
        };
        let mut reads = Reads { call };
        let mut sides = Sides {
            fx: &mut System,
            files: &mut files,
            reads: &mut reads,
            probe: &probe,
        };
        hook::on_stop(&settings, log, &mut sides, payload, None)
    })
}

/// `hook.audit_transcript(...)`: its front over the file system, then
/// `run_audit`, which is not bound yet.
pub fn audit_transcript(
    tools: &LiveTools,
    args: &AuditArgs,
) -> Result<Option<PyValue>, PyException> {
    let home = tools.host.home.clone();
    let front = Front {
        transcript_path: &args.transcript_path,
        prompt_id: args.prompt_id.as_deref(),
        assistant_message: args.assistant_message.as_deref(),
        home: home.as_deref(),
        lookup: &account_home,
        probe: &probe,
    };
    match audit_front(&FsOpener(&StdFs), &front)? {
        None => Ok(None),
        Some(_) => Err(not_ported("hook.run_audit")),
    }
}

/// `rule_check.pre_tool_check` from `checked_targets` on: a call that
/// authors no planning or documentation file is answered empty; the
/// rules of one that does (`find_rules`) are not bound yet.
pub fn rule_check(tools: &LiveTools, args: &RuleArgs) -> Result<PyValue, PyException> {
    let home = tools.host.home.clone();
    let host = TargetHost {
        fs: &StdFs,
        home: home.as_deref(),
        lookup: &account_home,
    };
    if checked_targets(&host, &args.payload)?.is_empty() {
        return Ok(rule_answer());
    }
    Err(not_ported("rule_check.find_rules"))
}

/// `capture_hook.close_failed(store, batch_id)`.
pub fn close_failed(tools: &LiveTools, batch_id: &[u32]) -> Result<(), PyException> {
    over(tools, |_, log| {
        hook::close_failed(log, &mut System, batch_id, None)
    })
}
