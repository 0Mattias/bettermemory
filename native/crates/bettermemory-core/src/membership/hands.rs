//! `_caller`'s collaborators over the model itself (unit callermodel-6):
//! [`hands`] fills `location_resolve::Hands` for a caller whose model is
//! [`OnMachine`], from the store, the machine, the capture cache, the
//! token's write and the pin store.
//!
//! One model is made for a request: `_model(store, identity, session,
//! token_writer=write_token)` where the machine opens, `Membership(store,
//! NO_MACHINE, session=session)` where it does not. Both take the
//! [`Parts`], which are given once.

use std::cell::RefCell;
use std::rc::Rc;

use super::caller::{writer_of, Halt, Machine, OnMachine, WriteRaised};
use super::{LivenessSeam, Membership, Now, Options};
use crate::capture::Capture;
use crate::checkout_token::Lineage;
use crate::fsdata::Fs;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::gitdir::Ctx;
use crate::location::leaves::PinStore;
use crate::location_early::{earlier_tree, earliest_naming_text, machineless, view_path_live};
use crate::location_hook::NO_MACHINE;
use crate::location_resolve::{Caller, Capturer, Hands, Machineless, Process, TokenWriter};
use crate::machine::MachineIdentity;
use crate::membership_alias::AliasLog;
use crate::membership_resolve::resolve::{HostStop, ResolveError};
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// What a request's one model is made of.
pub struct Parts<S, H> {
    pub store: S,
    pub machine: H,
    /// `liveness=None`: the location's own.
    pub liveness: LivenessSeam,
    pub now: Now,
    /// Whether the capture raised (`OnMachine::halt`): asked before a
    /// model is made and before each of its resolutions.
    pub halt: Halt,
}

/// What `_earlier_tree` and `_machineless` read of the host.
pub struct Early<'a, F: Fs, A: Answers + ?Sized, E> {
    pub ctx: &'a Ctx<'a, F>,
    pub answers: &'a A,
    pub pins: &'a dyn PinStore,
    /// `error.strerror or str(error)` of what `open_machine` raised.
    pub error_text: &'a dyn Fn(&E) -> PyStr,
    pub process: &'a Process,
    /// `config.membership.strict`.
    pub strict: bool,
}

type Model<S, H> = OnMachine<S, H>;
type Failed<S> = ResolveError<<S as super::MembershipStore>::Error>;

fn made<S: AliasLog, H>(
    parts: &RefCell<Option<Parts<S, H>>>,
    machine: PyStr,
    session: Option<&[u32]>,
    token_writer: Option<super::TokenWriter>,
) -> Model<S, H> {
    let parts = parts
        .borrow_mut()
        .take()
        .expect("a request makes one model");
    let options = Options {
        liveness: parts.liveness,
        token_writer,
        now: parts.now,
        session: session.map(<[u32]>::to_vec),
    };
    OnMachine {
        model: Rc::new(RefCell::new(Membership::new(parts.store, machine, options))),
        machine: parts.machine,
        halt: parts.halt,
    }
}

/// The hands of `_caller` for `store` on `machine`. `remint` is the
/// token's write ([`super::caller::reminter`]) and `raised` the slot it
/// keeps a raise in, which the model's writer gives back
/// ([`writer_of`]).
#[allow(clippy::type_complexity)]
pub fn hands<'a, S, H, C, E, O, F, A>(
    parts: Parts<S, H>,
    capturer: &'a mut C,
    open_machine: O,
    remint: impl FnMut(&[u32], bool, bool, Option<Lineage>) -> (Option<PyStr>, PyStr) + 'static,
    raised: WriteRaised,
    early: Early<'a, F, A, E>,
) -> Hands<
    'a,
    C,
    Model<S, H>,
    O,
    impl FnOnce(
            &MachineIdentity,
            Option<&[u32]>,
            Option<TokenWriter<'static>>,
        ) -> Result<Model<S, H>, Failed<S>>
        + 'a,
    impl FnMut(&[u32], bool, bool, Option<Lineage>) -> (Option<PyStr>, PyStr) + 'static,
    impl FnOnce(&Model<S, H>, &Capture) -> Result<bool, Failed<S>> + 'a,
    impl FnOnce(Machineless<'_, E>) -> Result<Caller<Model<S, H>>, Failed<S>> + 'a,
>
where
    S: AliasLog + 'a,
    H: Machine<S::Error> + 'a,
    C: Capturer,
    O: FnOnce() -> Result<MachineIdentity, E>,
    F: Fs,
    A: Answers + ?Sized,
    E: 'a,
{
    let parts = Rc::new(RefCell::new(Some(parts)));
    let (for_model, for_machineless) = (Rc::clone(&parts), parts);
    let Early {
        ctx,
        answers,
        pins,
        error_text,
        process,
        strict,
    } = early;
    let new_model = move |identity: &MachineIdentity,
                          session: Option<&[u32]>,
                          writer: Option<TokenWriter<'static>>| {
        let stopped = for_model.borrow().as_ref().is_some_and(|p| (p.halt)());
        if stopped {
            return Err(ResolveError::Host(HostStop::Capture));
        }
        let writer = writer.map(|w| writer_of(w, raised));
        Ok(made(&for_model, identity.id.clone(), session, writer))
    };
    let earlier = move |model: &Model<S, H>, cap: &Capture| {
        let m = model.model.borrow();
        earlier_tree(
            || Ok(m.checkouts(None)?),
            &m.machine,
            cap,
            |views, tree, git_dir| earliest_naming_text(ctx, answers, views, tree, git_dir),
            pins,
        )
    };
    let without = move |given: Machineless<'_, E>| {
        let text = error_text(&given.error);
        machineless(
            given,
            &text,
            |path| view_path_live(ctx.fs, ctx.flavour, Some(ctx.cwd), path),
            |session| Ok(made(&for_machineless, cps(NO_MACHINE), session, None)),
            process,
            strict,
        )
    };
    Hands {
        open_machine,
        capturer,
        new_model,
        remint,
        earlier_tree: earlier,
        machineless: without,
        _model: std::marker::PhantomData,
    }
}

// -- one request over one host ----------------------------------------------------------

/// What `resolve_caller` over a host stops with.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop<E> {
    /// The capture raised (the reference raises it before any model).
    Capture(crate::location_host::Stopped<crate::location::capture::Declined>),
    /// The resolution raised.
    Resolve(ResolveError<E>),
    /// A read of the machine this build does not port was asked
    /// (`membership::live::Live::declined`): the answer is not given.
    NotPorted,
}

/// The caller this crate resolves over a live host.
pub type HostCaller<'m, S, F, G> = Caller<OnMachine<S, crate::membership::live::Live<'m, F, G>>>;

/// `resolve_caller(store, config, cwd, session=..., identity=...,
/// budget=...)` over one host: the capture through `capture`
/// (`location_host::capture_on` under [`crate::location_host::Captures`]),
/// the model over `parts` (its `halt` is set here, to the capture's
/// slot), the token written through `token_machine` on the capture's
/// file system, and `_earlier_tree` over `pins`.
///
/// A capture that raised is the answer whatever the resolution gave; a
/// machine read that is not ported declines after it.
#[allow(clippy::too_many_arguments)]
pub fn resolve_caller_on<'m, S, F, A, G, E, O>(
    process: &Process,
    req: &crate::location_resolve::Request,
    capture: &mut crate::location_host::CaptureHost<'_, F, A>,
    parts: Parts<S, crate::membership::live::Live<'m, F, G>>,
    open_machine: O,
    token_machine: Box<dyn crate::checkout_token::write::Machine>,
    pins: &dyn PinStore,
    error_text: &dyn Fn(&E) -> PyStr,
) -> Result<HostCaller<'m, S, F, G>, Stop<S::Error>>
where
    S: AliasLog,
    S::Error: From<crate::repository_history_readers::ReaderDeclined>,
    F: crate::checkout_token::write::TokenFs
        + crate::gitdir_pin::PinFs
        + Clone
        + Send
        + Sync
        + 'static,
    A: Answers + ?Sized,
    G: crate::repository_history::GitRun,
    O: FnOnce() -> Result<MachineIdentity, E>,
{
    let on = On {
        capture,
        parts,
        token_machine,
        pins,
        error_text,
    };
    caller_on(process, req, on, open_machine, false)
}

/// `_hooked(store, config, cwd, session)` over one host, as
/// [`resolve_caller_on`] runs `resolve_caller`: `_caller` with no stand,
/// its resolution kept as the session's stand once it is answered.
pub fn hooked_on<'m, S, F, A, G, E, O>(
    process: &Process,
    req: &crate::location_resolve::Request,
    on: On<'_, '_, 'm, S, F, A, G, E>,
    open_machine: O,
) -> Result<HostCaller<'m, S, F, G>, Stop<S::Error>>
where
    S: AliasLog,
    S::Error: From<crate::repository_history_readers::ReaderDeclined>,
    F: crate::checkout_token::write::TokenFs
        + crate::gitdir_pin::PinFs
        + Clone
        + Send
        + Sync
        + 'static,
    A: Answers + ?Sized,
    G: crate::repository_history::GitRun,
    O: FnOnce() -> Result<MachineIdentity, E>,
{
    let caller = caller_on(process, req, on, open_machine, true)?;
    process.stands.keep_stand(
        &req.store_path,
        req.session.as_deref(),
        &caller.location,
        &caller.resolution,
    );
    Ok(caller)
}

/// What a resolution over one host is given beside the request and the
/// machine's open.
pub struct On<'c, 'h, 'm, S, F, A, G, E>
where
    F: crate::checkout_token::write::TokenFs + crate::gitdir_pin::PinFs + Clone + Send + 'static,
    A: Answers + ?Sized,
{
    pub capture: &'c mut crate::location_host::CaptureHost<'h, F, A>,
    pub parts: Parts<S, crate::membership::live::Live<'m, F, G>>,
    pub token_machine: Box<dyn crate::checkout_token::write::Machine>,
    pub pins: &'c dyn PinStore,
    pub error_text: &'c dyn Fn(&E) -> PyStr,
}

fn caller_on<'m, S, F, A, G, E, O>(
    process: &Process,
    req: &crate::location_resolve::Request,
    on: On<'_, '_, 'm, S, F, A, G, E>,
    open_machine: O,
    hook: bool,
) -> Result<HostCaller<'m, S, F, G>, Stop<S::Error>>
where
    S: AliasLog,
    S::Error: From<crate::repository_history_readers::ReaderDeclined>,
    F: crate::checkout_token::write::TokenFs
        + crate::gitdir_pin::PinFs
        + Clone
        + Send
        + Sync
        + 'static,
    A: Answers + ?Sized,
    G: crate::repository_history::GitRun,
    O: FnOnce() -> Result<MachineIdentity, E>,
{
    let On {
        capture,
        mut parts,
        token_machine,
        pins,
        error_text,
    } = on;
    let (ctx, answers, cache) = (capture.ctx, capture.answers, capture.cache);
    let slot = crate::location_host::StopSlot::default();
    let seen = Rc::clone(&slot);
    parts.halt = Rc::new(move || seen.borrow().is_some());
    let raised = WriteRaised::default();
    let remint = super::caller::reminter(
        ctx.fs.clone(),
        ctx.flavour,
        ctx.cwd.to_vec(),
        token_machine,
        Rc::clone(&raised),
    );
    let mut at = |cwd: &[u8], asked| crate::location_host::capture_on(capture, cwd, asked);
    let mut captures = crate::location_host::Captures {
        cache,
        at: &mut at,
        raised: Rc::clone(&slot),
    };
    let early = Early {
        ctx,
        answers,
        pins,
        error_text,
        process,
        strict: req.policy.strict,
    };
    let hands = hands(parts, &mut captures, open_machine, remint, raised, early);
    let got = if hook {
        crate::location_resolve::caller(process, req, None, hands)
    } else {
        crate::location_resolve::resolve_caller(process, req, hands)
    };
    if let Some(stopped) = slot.borrow_mut().take() {
        return Err(Stop::Capture(stopped));
    }
    let caller = got.map_err(Stop::Resolve)?;
    if caller.model.machine.declined.get() {
        return Err(Stop::NotPorted);
    }
    Ok(caller)
}
