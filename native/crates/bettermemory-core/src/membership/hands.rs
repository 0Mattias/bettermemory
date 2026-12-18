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
