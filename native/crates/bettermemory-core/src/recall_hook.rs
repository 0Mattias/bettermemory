//! The two recall hook bodies over the live tools: `recall.prompt_recall`
//! and `recall.session_brief` as the daemon's hook workers run them, on
//! the store the worker lends (`LiveTools::with_deps`), each under
//! `@hook_body` (`within_hook_budget`).
//!
//! The caller is resolved as `recall_admission._resolve_caller` resolves
//! it: `location.resolve_hook` (`location_hook::resolve_hook`) over what
//! the hook posted, `_hooked` through the live host's resolution
//! (`live::host::Host::hooked`, the tools' own over a hook's cwd), its
//! raise logged and answered as None. `origin.capture_caller(cwd)` is
//! the host's capture (`Host::capture_caller`), and `admission_for` the
//! handle over the worker's store and a model of this machine.
//!
//! What this build binds: the prompt recall through `_prompt_turn` (with
//! `WORDS.remember` filling the daemon's notes), past which it raises
//! `NotImplementedError` naming the step, as an unbound body does; and
//! the session brief past its resolution through the brief of a caller
//! in a project (`brief_hook`), which raises the same way. A
//! posted location this process cannot read itself (the witness
//! exchange, an indeterminate probe) raises the same way.

use std::rc::Rc;
use std::sync::Arc;

use crate::admission_handle::{AdmissionHandle, HomesSource, Sources};
use crate::brief_hook::{brief_past_resolution, opened_by, LiveBrief, Start};
use crate::capture::location::{Location, ObjectKey};
use crate::capture::Key as ObjectKeyText;
use crate::daemon_hooks::{BriefArgs, Heard, PromptArgs};
use crate::daemon_workers::HOOK_BUSY_TIMEOUT_SECONDS;
use crate::event_hook::{BusyTimeout, HookFailure, HookScope, Raised};
use crate::fsdata::StdFs;
use crate::git_read_budget::Scope;
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::record::surrogateescape;
use crate::identity::Published;
use crate::live::host::{Host, LiveModel, Unresolved};
use crate::live::{Deps, LiveTools};
use crate::location::leaves::{object_key, HOST_PLATFORM};
use crate::location_hook::{resolve_hook, HookError, HookHands, HookModel, HookRequest, Hooked};
use crate::location_probe::{hostname, StdHost};
use crate::location_resolve::{CallerModel, Policy, RecordHome, Request, FETCH_BUDGET};
use crate::location_witness::{ExchangeReads, Exchanges, NeedWitnesses};
use crate::machine::MachineIdentity;
use crate::membership::hands::Stop;
use crate::membership::queries::HomeRow;
use crate::membership::sight::Sight;
use crate::membership::Error as ModelRaised;
use crate::membership_resolve::resolve::ResolveError;
use crate::origin_capture::{std_getcwd, std_monotonic};
use crate::origin_model::CapturedOrigin;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::HookResult;
use crate::recall::turn::{
    brief_head, caller_where, prompt_turn, resolution_failed_line, Admitted, BriefFront, Front,
    Resolved, TurnHost,
};
use crate::recall_prompt::PyException;
use crate::recall_settle::DEFAULT_HARNESS;
use crate::recall_state::Subagent;
use crate::search::outer::EffectError;
use crate::store::caller::{Membership, Resolution, Surface};
use crate::store::create::system_now;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::unicode::cps;

pub mod prompt;

/// `recall`'s logger.
pub const LOGGER: &str = "bettermemory.recall";

/// The hook events of `@hook_body`.
pub const PROMPT_EVENT: &str = "prompt";
pub const BRIEF_EVENT: &str = "session-start";

/// Where the bodies log a line: the logger's name and the line.
pub type HookLog<'a> = &'a dyn Fn(&str, &[u32]);

fn exception(class: &str, message: &str) -> PyException {
    PyException {
        class: class.to_owned(),
        message: cps(message),
    }
}

/// The raise of a step this build does not bind.
pub fn not_bound(what: &str) -> PyException {
    exception(
        "NotImplementedError",
        &format!("{what} is not ported to the native daemon"),
    )
}

/// `str(Path(text))` on POSIX: repeated separators one, `.` segments and
/// a trailing separator gone, exactly two leading separators kept.
pub fn posix_path_text(text: &[u32]) -> PyStr {
    let slash = u32::from(b'/');
    let lead = text.iter().take_while(|&&c| c == slash).count();
    let mut out: PyStr = match lead {
        0 => Vec::new(),
        2 => vec![slash, slash],
        _ => vec![slash],
    };
    let parts: Vec<&[u32]> = text
        .split(|&c| c == slash)
        .filter(|p| !p.is_empty() && *p != [u32::from(b'.')])
        .collect();
    out.extend(parts.join(&slash));
    if out.is_empty() {
        out.push(u32::from(b'.'));
    }
    out
}

/// Why a hook's resolution gave no answer.
#[derive(Debug)]
pub enum HookFault {
    /// A branch this build does not bind.
    NotBound(&'static str),
    /// What the live host's resolution stopped with.
    Unresolved(Unresolved),
}

/// The model `resolve_hook` would make for a client whose namespace this
/// process does not read: not bound here, so every call declines.
pub struct Unbound;

const EXCHANGE: &str = "the witness exchange (location.resolve_hook)";

impl CallerModel for Unbound {
    type Error = HookFault;
    fn record_machine(&mut self, _: &MachineIdentity) -> Result<(), HookFault> {
        Err(HookFault::NotBound(EXCHANGE))
    }
    fn resolve(
        &mut self,
        _: &Location,
        _: Option<&[u32]>,
        _: bool,
    ) -> Result<Resolution, HookFault> {
        Err(HookFault::NotBound(EXCHANGE))
    }
    fn session_resolution(
        &mut self,
        _: &Location,
        _: &Resolution,
        _: &[u32],
    ) -> Result<Option<Resolution>, HookFault> {
        Err(HookFault::NotBound(EXCHANGE))
    }
    fn unresolved_home(
        &mut self,
        _: &Location,
        _: Option<&[u32]>,
    ) -> Result<RecordHome, HookFault> {
        Err(HookFault::NotBound(EXCHANGE))
    }
    fn add_witness(
        &mut self,
        _: &[u32],
        _: &[u32],
        _: &[u32],
        _: Option<&[u32]>,
    ) -> Result<(), HookFault> {
        Err(HookFault::NotBound(EXCHANGE))
    }
}

impl HookModel for Unbound {
    fn machine(&self) -> PyStr {
        Vec::new()
    }
    fn is_os_error(_: &HookFault) -> bool {
        false
    }
    fn checkouts_of(&mut self, _: &[u32]) -> Vec<(PyStr, Option<ObjectKey>)> {
        Vec::new()
    }
    fn resolve_declared(
        &mut self,
        _: &Location,
        _: bool,
        _: &mut ExchangeReads,
    ) -> Result<Result<Resolution, NeedWitnesses>, HookFault> {
        Err(HookFault::NotBound(EXCHANGE))
    }
}

/// The class and text of what a resolution raised, for its warning.
fn resolve_raised(e: &ResolveError<WriteError>) -> PyException {
    match e {
        ResolveError::Sight(Sight::Model(ModelRaised::Raised(r))) => exception(r.class, &r.message),
        ResolveError::Sight(Sight::Model(ModelRaised::Store(e))) => PyException {
            class: match e {
                WriteError::Refused { class, .. } => (*class).to_owned(),
                _ => "OperationalError".to_owned(),
            },
            message: e.message_points(),
        },
        other => exception("Exception", &format!("{other:?}")),
    }
}

/// The homes a hook's admission reads, through a model of this machine
/// over the worker's store (`membership_model(store)`), made when first
/// asked.
struct MachineHomes {
    host: Arc<Host>,
    binding: MembershipBinding,
    model: Option<LiveModel>,
}

impl HomesSource for MachineHomes {
    fn homes(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError> {
        if self.model.is_none() {
            let made = self
                .host
                .reading_model(self.binding.clone())
                .map_err(|e| EffectError(format!("{e:?}")))?;
            self.model = Some(made);
        }
        let model = self.model.as_ref().map(|m| Rc::clone(&m.model));
        let model = model.ok_or_else(|| EffectError("no model".to_owned()))?;
        let mut model = model.borrow_mut();
        HomesSource::homes(&mut *model, ids)
    }
}

/// One hook body's call: the tools, the worker's bundle, what the hook
/// posted.
pub struct HookCall<'a> {
    pub tools: &'a LiveTools,
    pub deps: &'a Deps,
    pub heard: &'a Heard,
    pub log: HookLog<'a>,
    /// `str(Path(cwd))`, where the hook posted one.
    pub cwd: Option<PyStr>,
    pub posted: &'a PyValue,
    pub session: PyStr,
}

impl HookCall<'_> {
    fn policy(&self) -> Policy {
        let flag = |key| self.tools.config.get("membership", key).as_bool();
        Policy {
            write_token: flag("write_token"),
            strict: flag("strict"),
        }
    }

    /// `_hooked(store, config, cwd, session)` over the live host.
    fn hooked(&self, cwd: Option<PyStr>) -> Result<Resolution, HookFault> {
        let req = Request {
            store_path: self.deps.store.path.to_vec(),
            policy: self.policy(),
            cwd,
            session: Some(self.session.clone()),
            identity: None,
            budget: FETCH_BUDGET,
        };
        self.tools
            .host
            .hooked(&Scope::default(), self.deps.store.binding.clone(), &req)
            .map(|c| c.resolution)
            .map_err(HookFault::Unresolved)
    }
}

impl TurnHost for HookCall<'_> {
    type Caller = CapturedOrigin;

    fn resolve(&mut self) -> Result<Resolved, PyException> {
        let host = &self.tools.host;
        let declared = host
            .workspace_declaration(&Published::default())
            .map_err(|e| PyException {
                class: e.class.clone(),
                message: e.message.clone(),
            })?;
        let at = caller_where(self.cwd.as_deref(), None, || declared.map(|d| d.0));
        let store_path = self.deps.store.path.to_vec();
        let mut exchanges = Exchanges::default();
        let req = HookRequest {
            store_path: &store_path,
            policy: self.policy(),
            cwd: at.as_deref(),
            posted: Some(self.posted),
            session: Some(&self.session),
        };
        let hands = HookHands {
            getcwd: std_getcwd,
            object_key: |path: &[u32]| -> Option<ObjectKeyText> {
                let path = fsencode(path)?;
                object_key(&StdFs, &path, None, true, HOST_PLATFORM)
                    .ok()
                    .flatten()
            },
            hostname: || hostname(&StdHost).map(|h| surrogateescape(&h)),
            hooked: |cwd: Option<PyStr>| self.hooked(cwd),
            open_machine: || -> Result<MachineIdentity, HookFault> {
                Err(HookFault::NotBound(EXCHANGE))
            },
            new_model: |_: &MachineIdentity, _: Option<&[u32]>, _| -> Result<Unbound, HookFault> {
                Err(HookFault::NotBound(EXCHANGE))
            },
            no_machine: |_: Option<&[u32]>| -> Result<Unbound, HookFault> {
                Err(HookFault::NotBound(EXCHANGE))
            },
            exchanges: &mut exchanges,
            now: std_monotonic(),
            fresh: [0; 16],
        };
        let raised = match resolve_hook::<Unbound, _, _, _, _, _, _, _>(host.process(), req, hands)
        {
            Ok(Hooked::Resolved(r)) => return Ok(Resolved::Resolution(r)),
            Ok(Hooked::Asked(e)) => return Ok(Resolved::Asked(e)),
            Err(HookError::Raised(e)) => exception(e.name(), ""),
            Err(HookError::Model(HookFault::NotBound(what))) => return Err(not_bound(what)),
            Err(HookError::Model(HookFault::Unresolved(u))) => match u {
                Unresolved::NoCwd => exception("FileNotFoundError", ""),
                Unresolved::Stop(Stop::Resolve(e)) => resolve_raised(&e),
                Unresolved::Stop(Stop::Capture(_) | Stop::NotPorted) => {
                    return Err(not_bound("a read of this caller's location"))
                }
            },
        };
        (self.log)(LOGGER, &resolution_failed_line(&raised));
        Ok(Resolved::Raised)
    }

    fn remember(&mut self, checkout: &[u32], words: &[u32]) {
        self.heard
            .words
            .remember(&self.deps.store.path, checkout, words);
    }

    fn admission(
        &mut self,
        surface: Surface,
        resolution: Option<&Resolution>,
    ) -> Result<Admitted, PyException> {
        let handle = admission_for(self.tools, self.deps, surface, resolution);
        Ok(Admitted {
            nothing: handle.nothing(),
            in_project: handle.in_project(),
        })
    }

    fn capture_caller(&mut self) -> Result<CapturedOrigin, PyException> {
        self.tools
            .host
            .capture_caller(self.cwd.as_deref(), &Published::default())
            .map_err(|e| PyException {
                class: e.class,
                message: e.message,
            })
    }
}

/// `admission_for(surface, store, resolution)`: the handle of the
/// resolution with a model of this machine, or with none (admitted
/// nothing) where the resolution raised.
pub fn admission_for(
    tools: &LiveTools,
    deps: &Deps,
    surface: Surface,
    resolution: Option<&Resolution>,
) -> AdmissionHandle {
    let sources = resolution.map(|_| {
        let binding = deps.store.binding.clone();
        let read = binding.clone();
        Sources::new(
            Box::new(move || read.with_connection(Membership::read)),
            Box::new(MachineHomes {
                host: Arc::clone(&tools.host),
                binding,
                model: None,
            }),
        )
    });
    AdmissionHandle::new(surface, resolution.cloned(), sources)
}

/// A worker's store as `within_hook_budget` reads it: its busy timeout
/// is `HOOK_BUSY_TIMEOUT_SECONDS`, under every hook's budget, so the
/// budget never lowers it.
struct WorkerTimeout;

impl BusyTimeout<Raise> for WorkerTimeout {
    fn busy_timeout(&self) -> Option<f64> {
        Some(HOOK_BUSY_TIMEOUT_SECONDS)
    }
    fn set_busy_timeout(&mut self, _: f64) -> Result<(), Raise> {
        Err(Raise(not_bound(
            "a hook budget under the workers' busy timeout",
        )))
    }
}

/// A body's raise, as `within_hook_budget` asks it.
struct Raise(PyException);

impl Raised for Raise {
    fn class_name(&self) -> &str {
        &self.0.class
    }
    fn sqlite_code(&self) -> Option<i64> {
        None
    }
}

/// `@hook_body(event)` around `body`: a busy store's raise becomes
/// `StoreBusy`.
pub fn hook_body<T>(
    event: &str,
    body: impl FnOnce() -> Result<T, PyException>,
) -> Result<T, PyException> {
    let mut scope = HookScope::new();
    let mut store = WorkerTimeout;
    let got = scope.hook_body(
        event,
        Some(&mut store as &mut dyn BusyTimeout<Raise>),
        &mut std_monotonic,
        |_, _| body().map_err(Raise),
    );
    got.map_err(|f| match f {
        HookFailure::StoreBusy { message, .. } => exception("StoreBusy", &message),
        HookFailure::Raised(Raise(e)) => e,
    })
}

fn store_failure(f: crate::tool_handlers::Failure) -> PyException {
    exception("OperationalError", &format!("{f:?}"))
}

/// `recall.prompt_recall(...)` as the prompt route calls it, on the
/// worker's store, with a new `RecallState` (`state=None`) and no user
/// table for `~user`.
pub fn prompt_recall(
    tools: &LiveTools,
    heard: &Heard,
    log: HookLog<'_>,
    args: &PromptArgs,
) -> Result<HookResult, PyException> {
    let state = crate::recall_state::RecallState::default();
    let live = prompt::PromptLive {
        state: &state,
        account_home: &|_| crate::verify_candidates::scan::UserHome::Unknown,
        now: &crate::live::host::now,
    };
    prompt_recall_in(tools, heard, &live, log, args)
}

/// `recall.prompt_recall(..., state=)` as the daemon calls it: its
/// `RecallState` and the host's user table in `live`.
pub fn prompt_recall_in(
    tools: &LiveTools,
    heard: &Heard,
    live: &prompt::PromptLive<'_>,
    log: HookLog<'_>,
    args: &PromptArgs,
) -> Result<HookResult, PyException> {
    let answer = tools.with_deps(|deps, _| {
        Ok(hook_body(PROMPT_EVENT, || {
            let mut call = HookCall {
                tools,
                deps,
                heard,
                log,
                cwd: args.cwd.as_deref().map(posix_path_text),
                posted: &args.posted,
                session: args.session_id.clone(),
            };
            let mode = match tools.config.get("behavior", "prompt_recall") {
                crate::config::Setting::Str(s) => Some(cps(s)),
                _ => None,
            };
            match prompt_turn(
                &mut call,
                mode.as_deref(),
                &args.prompt,
                &args.session_id,
                args.harness.as_deref(),
            )? {
                Front::Answer(result) => Ok(result),
                Front::Turn(turn) => prompt::rest(
                    &call,
                    *turn,
                    args.prompt_id.as_deref(),
                    args.transcript_path.as_deref(),
                    live,
                ),
            }
        }))
    });
    answer.map_err(store_failure)?
}

/// `recall.session_brief(...)` past `if not session_id`, on the worker's
/// store.
pub fn session_brief(
    tools: &LiveTools,
    heard: &Heard,
    log: HookLog<'_>,
    args: &BriefArgs,
) -> Result<HookResult, PyException> {
    let answer = tools.with_deps(|deps, _| {
        Ok(hook_body(BRIEF_EVENT, || {
            let mut call = HookCall {
                tools,
                deps,
                heard,
                log,
                cwd: args.cwd.as_deref().map(posix_path_text),
                posted: &args.posted,
                session: args.session_id.clone(),
            };
            let resolution = match brief_head(&mut call)? {
                BriefFront::Answer(result) => return Ok(result),
                BriefFront::Resolved(r) => r,
            };
            let start = Start {
                key: (
                    args.harness.clone().unwrap_or_else(|| cps(DEFAULT_HARNESS)),
                    args.session_id.clone(),
                ),
                opened_by: opened_by(args.source.as_deref()),
                agent: Subagent::from_payload(args.agent_id.as_deref(), args.agent_type.as_deref()),
                transcript_path: args.transcript_path.as_deref(),
                now: system_now(),
            };
            let mut host = LiveBrief {
                tools,
                deps,
                state: &heard.recall,
                cwd: call.cwd.as_deref(),
                published: std::rc::Rc::new(Published::default()),
            };
            brief_past_resolution(&mut host, &start, resolution.as_ref())
        }))
    });
    answer.map_err(store_failure)?
}
