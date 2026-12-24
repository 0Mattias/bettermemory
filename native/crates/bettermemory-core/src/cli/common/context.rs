//! The owner's store and the command context of `cli/_common.py`:
//! `open_owner_store` (183-198), `CliContext` (201-212), `cli_context`
//! (215-257) and `cli_recorder` (331-373).
//!
//! Every effect is an argument: the config's world and first-run write,
//! the bundle check, `Store.open_or_create`, the migration's run at open
//! and `store.close()`, and the session id's randomness. Nothing is written
//! to stderr here: each line the reference writes is returned, in the
//! outcome or in an [`Exit`].

use std::path::Path;

use super::{exit_if_bundle_file, exit_if_key_unreadable, s};
use crate::cli::Exit;
use crate::config::create::{created_notice, load_config_creating, Create};
use crate::config::report::resolved_directory;
use crate::config::{Config, Ctx, Guards, Raised, World};
use crate::event_recorder::{Declaration, EventSink, PyException, Recorder};
use crate::identity::Published;
use crate::log::ring::{KeyUnreadable, RingError};
use crate::printable::printable;
use crate::pyvalue::PyStr;
use crate::session::{new_session_id, Effects};
use crate::store::create::STORE_FILENAME;
use crate::store::recorder::secret_spans;
use crate::store_refusal::{self, Failure};
use crate::unicode::cps;

/// The prefix of every line these openers end a command with.
const PREFIX: &str = "bettermemory";

/// How `Store.open_or_create(path)` raised, as `open_owner_store` sorts it.
#[derive(Debug)]
pub enum OwnerOpenError<E> {
    /// `log.KeyUnreadableError`: the key file is there and cannot be read.
    KeyUnreadable(KeyUnreadable),
    /// `store_schema.StoreRefusedError` or
    /// `store_schema.UnmigratedV8DirectoryError`, with its `str(exc)`.
    Refused(PyStr),
    /// Anything else, passed out unchanged.
    Other(E),
}

/// How `open_owner_store` ended other than by returning the store.
#[derive(Debug, PartialEq, Eq)]
pub enum OwnerError<E> {
    /// `SystemExit(1)` after its one line.
    Exit(Exit),
    /// The opener's own exception, unchanged.
    Raised(E),
}

/// `open_owner_store(path)`: `Store.open_or_create(path)` with a key file
/// it cannot read (`exit_if_key_unreadable`, exit 1) and a refused store
/// file (`bettermemory: {exc}` through `printable`, exit 1: stated
/// difference D1) ending the command in one line.
pub fn open_owner_store<T, E>(
    path: &Path,
    open: impl FnOnce(&Path) -> Result<T, OwnerOpenError<E>>,
) -> Result<T, OwnerError<E>> {
    match open(path) {
        Ok(store) => Ok(store),
        Err(OwnerOpenError::KeyUnreadable(exc)) => {
            match exit_if_key_unreadable::<()>(Err(RingError::KeyUnreadable(exc)), 1, &s(PREFIX)) {
                Err(exit) => Err(OwnerError::Exit(exit)),
                Ok(_) => unreachable!("a KeyUnreadable always ends the command"),
            }
        }
        Err(OwnerOpenError::Refused(text)) => {
            // D1: the line goes through `printable`, as the key file's does,
            // so a line break in the refused path keeps it one line.
            let mut line = s("bettermemory: ");
            line.extend(text);
            let mut stderr = printable(&line);
            stderr.extend(s("\n"));
            Err(OwnerError::Exit(Exit { code: 1, stderr }))
        }
        Err(OwnerOpenError::Other(error)) => Err(OwnerError::Raised(error)),
    }
}

/// `CliContext`: the config, the store's directory (`str(directory)` as
/// the world spells it) and the store the owner opened there.
#[derive(Debug)]
pub struct CliContext<T> {
    pub config: Config,
    pub directory: String,
    pub store: T,
}

/// How `cli_context` ended other than by returning the context.
#[derive(Debug, PartialEq, Eq)]
pub enum ContextError<E, M, B = Failure> {
    /// `SystemExit` after its one line: a bundle's store, a key file that
    /// cannot be read, a refused store file.
    Exit(Exit),
    /// What `load_config()` or `resolved_directory()` raised.
    Config(Raised),
    /// What the bundle check raised (or a decline where it is not ported).
    Bundle(B),
    /// What `Store.open_or_create` raised otherwise.
    Open(E),
    /// What the run at open raised; the store was closed first.
    Migrate(M),
}

/// What one `cli_context` call did, the lines it would have written
/// included.
#[derive(Debug)]
pub struct ContextRun<T, E, M, B = Failure> {
    /// The first-run notice `load_config()` printed on stderr, when it
    /// wrote the default file.
    pub created: Option<String>,
    /// The warnings logged on `bettermemory.config`, in order: the
    /// loader's, then `resolved_directory`'s.
    pub warnings: Vec<String>,
    /// The run at open's stderr line, as the hook answered it.
    pub migrated: Option<String>,
    pub result: Result<CliContext<T>, ContextError<E, M, B>>,
}

/// The migration's run at open, `migrate_at_open(store, config)`: it takes
/// the store and hands it back on every path, with the stderr line it
/// would write, or its exception.
pub type MigrateHook<'h, T, M> = &'h mut dyn FnMut(T, &Config) -> (T, Result<Option<String>, M>);

/// `cli_context(migrate=...)` with `backup.bundle_refusal` as the
/// crate's [`store_refusal::bundle_refusal`]. `migrate` is None for
/// `migrate=False`.
pub fn cli_context<T, E, M>(
    world: &World,
    create: &dyn Create,
    guards: &mut Guards,
    open: impl FnOnce(&Path) -> Result<T, OwnerOpenError<E>>,
    migrate: Option<MigrateHook<'_, T, M>>,
    close: impl FnOnce(T),
) -> ContextRun<T, E, M> {
    cli_context_with(
        world,
        create,
        guards,
        store_refusal::bundle_refusal,
        open,
        migrate,
        close,
    )
}

/// `cli_context` with the bundle check an argument: the config loaded
/// (creating its file), the directory resolved, the bundle refused before
/// any open, the owner's open, then the run at open, with the store
/// closed and the error passed on when the run raises.
pub fn cli_context_with<T, E, M, B>(
    world: &World,
    create: &dyn Create,
    guards: &mut Guards,
    bundle: impl FnOnce(&Path) -> Result<Option<PyStr>, B>,
    open: impl FnOnce(&Path) -> Result<T, OwnerOpenError<E>>,
    migrate: Option<MigrateHook<'_, T, M>>,
    close: impl FnOnce(T),
) -> ContextRun<T, E, M, B> {
    let path = &world.locations.user_config;
    let mut ctx = Ctx::new(guards);
    let (made, loaded) = load_config_creating(world, create, path, &mut ctx);
    let mut warnings = ctx.log;
    let mut migrated = None;
    let result = (|| {
        let config = loaded.map_err(ContextError::Config)?;
        let directory =
            resolved_directory(world, &config, &mut warnings).map_err(ContextError::Config)?;
        let store_path = world.fs.join(&directory, STORE_FILENAME);
        let refusal = bundle(Path::new(&store_path)).map_err(ContextError::Bundle)?;
        exit_if_bundle_file(refusal, 1, &s(PREFIX)).map_err(ContextError::Exit)?;
        let mut store = match open_owner_store(Path::new(&store_path), open) {
            Ok(store) => store,
            Err(OwnerError::Exit(exit)) => return Err(ContextError::Exit(exit)),
            Err(OwnerError::Raised(error)) => return Err(ContextError::Open(error)),
        };
        if let Some(hook) = migrate {
            let (back, outcome) = hook(store, &config);
            store = back;
            match outcome {
                Ok(line) => migrated = line,
                Err(error) => {
                    close(store);
                    return Err(ContextError::Migrate(error));
                }
            }
        }
        Ok(CliContext {
            config,
            directory,
            store,
        })
    })();
    ContextRun {
        created: made.then(|| created_notice(path)),
        warnings,
        migrated,
        result,
    }
}

/// What `events.Recorder` reads ambiently in the reference and the
/// recorder holds here: the workspace declaration, the request's capture
/// worktree and the event logger's warning handler.
pub struct RecorderHost<C> {
    pub declaration: Declaration,
    pub capture_worktree: C,
    pub warn: Box<dyn FnMut(PyStr) -> Result<(), PyException>>,
}

/// `cli_recorder(ctx, attribution=, session_id=, triggered_from=)`:
/// `store` is the sink over `ctx.store`, `session_id` the one given when
/// it is not empty (`session_id or ...`), else a fresh draw as
/// `SessionState().session_id` makes it; `enabled` is
/// `[telemetry] enabled`; `worktree_root` None.
pub fn cli_recorder<'c, T, S, C>(
    ctx: &'c CliContext<T>,
    sink: impl FnOnce(&'c T) -> S,
    attribution: &[u32],
    session_id: Option<&[u32]>,
    triggered_from: &[u32],
    fx: &mut dyn Effects,
    host: RecorderHost<C>,
) -> Recorder<S, C>
where
    S: EventSink,
    C: FnMut(&Published) -> Result<Option<PyStr>, PyException>,
{
    let session_id = match session_id {
        Some(id) if !id.is_empty() => id.to_vec(),
        _ => cps(&new_session_id(fx)),
    };
    Recorder {
        store: sink(&ctx.store),
        session_id,
        enabled: ctx.config.get("telemetry", "enabled").as_bool(),
        worktree_root: None,
        attribution: attribution.to_vec(),
        triggered_from: triggered_from.to_vec(),
        secret_spans: Box::new(|text: &[u32]| secret_spans(text)),
        declaration: host.declaration,
        capture_worktree: host.capture_worktree,
        warn: host.warn,
    }
}
