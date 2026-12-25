//! The nine served tool methods of `ToolHandlers` (`_handlers.py`
//! 369-648, unit handlers-2b): each is `_refusals_as_tool_errors` over
//! `for_request(ctx)._run` of its per-tool body, with the tool's
//! arguments as the reference's signature lists them.
//!
//! The per-tool bodies are another unit's, so they reach the forwarders
//! as a [`ToolBodies`]. Every argument is the value the method received
//! ([`PyValue`]), passed on unchanged: the served schema's validation is
//! the server's (a later builder unit), and a direct call passes what it
//! is given. An object argument whose default is
//! `Field(default_factory=dict)` (`review`, `relations`, `standing`) is
//! `Option<PyValue>`: None is the `FieldInfo` a call that omits it
//! receives, which the forwarder turns into the empty dict before the
//! body runs; `Some(PyValue::None)` is a `None` given, passed as it is.

use std::any::Any;

use super::{
    refusals_as_tool_errors, Body, BundleStore, Failure, RebindStore, Retryable, ToolHandlers,
};
use crate::pyvalue::PyValue;

/// A parameter's value as a call's arguments read it (None: an omitted
/// `Field(default_factory=dict)`), and as a call by name gives it.
trait Arg {
    fn arg(&self) -> Option<&PyValue>;
    fn put(&mut self, value: PyValue);
}

impl Arg for PyValue {
    fn arg(&self) -> Option<&PyValue> {
        Some(self)
    }
    fn put(&mut self, value: PyValue) {
        *self = value;
    }
}

impl Arg for Option<PyValue> {
    fn arg(&self) -> Option<&PyValue> {
        self.as_ref()
    }
    fn put(&mut self, value: PyValue) {
        *self = Some(value);
    }
}

/// The forwarder's `isinstance(review, FieldInfo)` step: an omitted
/// `Field(default_factory=dict)` becomes the empty dict, in place (the
/// value is moved, never copied, as Python passes it by reference).
fn filled(v: &mut Option<PyValue>) {
    if v.is_none() {
        *v = Some(PyValue::Dict(Vec::new()));
    }
}

fn none() -> PyValue {
    PyValue::None
}

fn no() -> PyValue {
    PyValue::Bool(false)
}

macro_rules! tool_args {
    ($(#[$doc:meta])* $name:ident ($tool:literal) {
        $($req:ident),+ ; $($opt:ident: $ty:ty = $def:expr),* $(,)?
    }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name {
            $(pub $req: PyValue,)+
            $(pub $opt: $ty,)*
        }

        impl $name {
            /// The served tool's name.
            pub const TOOL: &'static str = $tool;
            /// The parameters without a default, in order.
            pub const REQUIRED: &'static [&'static str] = &[$(stringify!($req)),+];

            /// The call that gives the required arguments and leaves
            /// every other at the reference's default.
            pub fn new($($req: PyValue),+) -> Self {
                $name { $($req,)+ $($opt: $def,)* }
            }

            /// Every parameter in the signature's order, by name, with
            /// its value (None: an omitted `Field(default_factory=dict)`).
            pub fn fields(&self) -> Vec<(&'static str, Option<&PyValue>)> {
                vec![
                    $((stringify!($req), Arg::arg(&self.$req)),)+
                    $((stringify!($opt), Arg::arg(&self.$opt)),)*
                ]
            }

            /// Gives the parameter `name` the value `value`, as a call by
            /// keyword does; false when the signature has no such
            /// parameter (`ctx` is not one).
            pub fn set(&mut self, name: &str, value: PyValue) -> bool {
                match name {
                    $(stringify!($req) => Arg::put(&mut self.$req, value),)+
                    $(stringify!($opt) => Arg::put(&mut self.$opt, value),)*
                    _ => return false,
                }
                true
            }
        }
    };
}

tool_args! {
    /// `memory_search`'s arguments.
    SearchArgs ("memory_search") {
        query;
        scopes: PyValue = none(),
        exclude_scopes: PyValue = none(),
        max_results: PyValue = none(),
        expand_top: PyValue = no(),
        auto_scope: PyValue = PyValue::Bool(true),
        since_prior_session: PyValue = no(),
        mode: PyValue = none(),
        client: PyValue = none(),
        model: PyValue = none(),
    }
}

tool_args! {
    /// `memory_show`'s arguments.
    ShowArgs ("memory_show") { id; }
}

tool_args! {
    /// `memory_write`'s arguments.
    WriteArgs ("memory_write") {
        content, scopes;
        confidence: PyValue = PyValue::str("medium"),
        source: PyValue = PyValue::str("inferred"),
        force: PyValue = no(),
        acknowledge_transient: PyValue = no(),
        acknowledge_scope_mismatch: PyValue = no(),
        acknowledge_credential: PyValue = no(),
        acknowledge_user_claim: PyValue = no(),
        category: PyValue = PyValue::str("fact"),
        claims: PyValue = none(),
        supersedes: PyValue = none(),
        review: Option<PyValue> = None,
    }
}

tool_args! {
    /// `memory_update`'s arguments.
    UpdateArgs ("memory_update") {
        id;
        content: PyValue = none(),
        scopes: PyValue = none(),
        confidence: PyValue = none(),
        category: PyValue = none(),
        links: PyValue = none(),
        acknowledge_credential: PyValue = no(),
        acknowledge_transient: PyValue = no(),
        acknowledge_user_claim: PyValue = no(),
        acknowledge_truncation: PyValue = no(),
        standing: PyValue = none(),
        said: PyValue = none(),
        review: Option<PyValue> = None,
    }
}

tool_args! {
    /// `memory_remove`'s arguments.
    RemoveArgs ("memory_remove") {
        id;
        reason: PyValue = PyValue::str(""),
        said: PyValue = none(),
        acknowledge_credential: PyValue = no(),
        restorable: PyValue = no(),
    }
}

tool_args! {
    /// `memory_verify`'s arguments. The reference's signature puts `ctx`
    /// before `path_mode`; the context is not an argument here.
    VerifyArgs ("memory_verify") {
        id;
        note: PyValue = none(),
        verified_paths: PyValue = none(),
        verified_commits: PyValue = none(),
        verified_versions: PyValue = none(),
        verified_absent_paths: PyValue = none(),
        claims: PyValue = none(),
        path_mode: PyValue = PyValue::str("auto"),
    }
}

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
        relations: Option<PyValue> = None,
        answer: PyValue = none(),
        target: PyValue = none(),
        said: PyValue = none(),
        standing: Option<PyValue> = None,
        section: PyValue = none(),
        query: PyValue = none(),
    }
}

/// The per-tool bodies `handlers.<tool>`: each is given the bundle the
/// call runs on, the arguments and the request's context.
pub trait ToolBodies<S, R, B> {
    fn memory_search(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &SearchArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_show(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &ShowArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_write(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &WriteArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_update(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &UpdateArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_remove(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &RemoveArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_verify(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &VerifyArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_record_use(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &RecordUseArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn episode(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &EpisodeArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
    fn memory_admin(
        &self,
        deps: &ToolHandlers<S, R, B>,
        args: &AdminArgs,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure>;
}

impl<S, R, B> ToolHandlers<S, R, B>
where
    S: BundleStore + 'static,
    R: Clone + RebindStore<S>,
    B: Clone,
{
    /// One forwarder's run: the body over `for_request(ctx)._run`, inside
    /// `_refusals_as_tool_errors`.
    fn forward(
        &self,
        ctx: Option<&dyn Any>,
        body: Body<S, R, B>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        refusals_as_tool_errors(|| self.for_request(ctx).run(body, retryable), retryable)
    }

    /// `ToolHandlers.memory_search`.
    pub fn memory_search(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: SearchArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        self.forward(ctx, &|d| bodies.memory_search(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_show`.
    pub fn memory_show(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: ShowArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        self.forward(ctx, &|d| bodies.memory_show(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_write`: an omitted `review` is the empty dict.
    pub fn memory_write(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: WriteArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        let mut args = args;
        filled(&mut args.review);
        self.forward(ctx, &|d| bodies.memory_write(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_update`: an omitted `review` is the empty
    /// dict.
    pub fn memory_update(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: UpdateArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        let mut args = args;
        filled(&mut args.review);
        self.forward(ctx, &|d| bodies.memory_update(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_remove`.
    pub fn memory_remove(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: RemoveArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        self.forward(ctx, &|d| bodies.memory_remove(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_verify`.
    pub fn memory_verify(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: VerifyArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        self.forward(ctx, &|d| bodies.memory_verify(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_record_use`.
    pub fn memory_record_use(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: RecordUseArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        self.forward(ctx, &|d| bodies.memory_record_use(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.episode`.
    pub fn episode(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: EpisodeArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        self.forward(ctx, &|d| bodies.episode(d, &args, ctx), retryable)
    }

    /// `ToolHandlers.memory_admin`: an omitted `relations` or `standing`
    /// is the empty dict.
    pub fn memory_admin(
        &self,
        bodies: &dyn ToolBodies<S, R, B>,
        args: AdminArgs,
        ctx: Option<&dyn Any>,
        retryable: Retryable,
    ) -> Result<PyValue, Failure> {
        let mut args = args;
        filled(&mut args.relations);
        filled(&mut args.standing);
        self.forward(ctx, &|d| bodies.memory_admin(d, &args, ctx), retryable)
    }
}
