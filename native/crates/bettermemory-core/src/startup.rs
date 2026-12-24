//! How a process that serves the store starts: `cli/serve.py`'s
//! `open_for_serve` and the run at open of `run_serve`, on this machine's
//! own files. The config is loaded (and written on a first run), the
//! storage directory resolved, the store refused where the reference
//! refuses it, else opened as its owner opens it or created, and the tools
//! bound over it.
//!
//! A process that holds the store's lock while it serves takes the steps
//! apart: [`open_store`] before the lock, [`OpenedStore::run_at_open`]
//! under it (`daemon._migrate_at_start`), then [`OpenedStore::serve`].
//!
//! POSIX only: the registry's managed config and `ntpath` are not ported.
//!
//! Where this build stops short of the reference, it says so in one line
//! and never serves another store than the one named:
//!
//! - what ends the reference in a traceback (a config that does not load,
//!   a store that cannot be opened) ends here in one line, with the same
//!   exit code 1;
//! - a migration to the membership model that meets a read this build does
//!   not port is rolled back whole and the store served as it is, with a
//!   warning, as the reference serves one it has no machine id for;
//! - a path or a `BETTERMEMORY_DIR` that is not UTF-8 is refused.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use crate::cli::common::read_only_path::resolved;
use crate::cli::common::{
    exit_if_bundle_file, migration_line, open_owner_store, OwnerError, OwnerOpenError,
};
use crate::cli::Exit;
use crate::config::create::{created_notice, load_config_creating, SystemCreate};
use crate::config::posix::{self, expanded, user_config_dir, user_state_dir};
use crate::config::report::resolved_directory;
use crate::config::{
    nul_in_path, Config, ConfigError, Ctx, Env, Flavour, Fs, Guards, Locations, ManagedSource,
    OsFailure, Raised, World, ENV_DIR_OVERRIDE,
};
use crate::fsdata::StdFs;
use crate::handler_host::NOT_PORTED;
use crate::live::host::{open_error_text, Environment, Host};
use crate::live::migrate::Switches;
use crate::live::{LiveTools, LogLines, Setup};
use crate::log::ring::KeyUnreadable;
use crate::membership::{Error as ModelRaised, LivenessSeam, Membership, Options};
use crate::membership_migrate::RECORD_TABLES;
use crate::pyvalue::PyStr;
use crate::session::SessionSource;
use crate::store::create::{self, CreateError, System, STORE_FILENAME};
use crate::store::key_directory::{os_path, resolve_keys_dir};
use crate::store::key_read::{KeyLog, LogLevel};
use crate::store::membership_binding::MembershipBinding;
use crate::store::open::{open_as_owner, OpenError, WritableStore};
use crate::store::respell::Respell;
use crate::store::schema::refuse_unmigrated_v8;
use crate::store::unfinished::{left_half_made, never_imported, unfinished_error};
use crate::store::write::WriteError;
use crate::store::writers::Relink;
use crate::store_refusal::{bundle_refusal, Failure as BundleFailure};
use crate::unicode::cps;

pub const STATE_DIR_ENV: &str = "BETTERMEMORY_STATE_DIR";

/// `managed.managed_config_path()`.
const MANAGED: &str = if cfg!(target_os = "macos") {
    "/Library/Application Support/bettermemory/managed.toml"
} else {
    "/etc/bettermemory/managed.toml"
};

/// `config._SYSTEM_DIR_PREFIXES`.
const SYSTEM_DIRS: [&str; 8] = [
    "/etc", "/usr", "/bin", "/sbin", "/boot", "/dev", "/proc", "/sys",
];

/// Where a line of the process's log goes: its level (`WARNING`, `INFO`),
/// its logger's name and the message.
pub type Log = Arc<dyn Fn(&str, &str, &[u32]) + Send + Sync>;

/// The file system as the loader asks it, through the port's own
/// `os.path.realpath`, `expanduser` and password entries.
pub struct PosixFs;

fn text(path: PathBuf) -> Result<String, Raised> {
    path.into_os_string().into_string().map_err(|raw| Raised {
        class: "NotPorted",
        message: format!(
            "the path {} is not UTF-8, which this native build does not read",
            raw.to_string_lossy()
        ),
    })
}

fn raised(error: ConfigError) -> Raised {
    Raised {
        class: error.class,
        message: crate::json::utf8_text(&error.message),
    }
}

impl Fs for PosixFs {
    fn read(&self, path: &str) -> Result<Vec<u8>, Option<OsFailure>> {
        std::fs::read(path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => None,
            _ => Some(posix::failure(e)),
        })
    }

    fn present(&self, path: &str) -> Result<bool, Raised> {
        if path.contains('\0') {
            return Err(nul_in_path("lstat"));
        }
        Ok(match std::fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        })
    }

    fn is_symlink(&self, path: &str) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }

    fn is_dir(&self, path: &str) -> bool {
        Path::new(path).is_dir()
    }

    fn resolve(&self, path: &str) -> Result<String, Raised> {
        text(resolved(Path::new(path)).map_err(raised)?)
    }

    fn expanduser(&self, path: &str) -> Result<String, Raised> {
        text(expanded(Path::new(path)).map_err(raised)?)
    }

    fn join(&self, path: &str, name: &str) -> String {
        let joined = Path::new(path).join(name);
        joined.to_str().expect("two texts joined").to_owned()
    }

    fn home(&self) -> Option<String> {
        self.resolve(&self.expanduser("~").ok()?).ok()
    }

    fn cwd(&self) -> Option<String> {
        std::env::current_dir()
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }

    fn under(&self, resolved: &str, prefix: &str) -> bool {
        Path::new(resolved).starts_with(prefix)
    }
}

/// The locations of this machine and account.
fn locations() -> Result<Locations, Raised> {
    let fs = PosixFs;
    Ok(Locations {
        user_config: text(user_config_dir().map_err(raised)?.join("config.toml"))?,
        managed: ManagedSource::File(MANAGED.to_owned()),
        default_keys_dir: text(user_config_dir().map_err(raised)?.join("keys"))?,
        default_state_dir: text(user_state_dir().map_err(raised)?)?,
        system_dirs: SYSTEM_DIRS
            .iter()
            .map(|raw| {
                let real = fs.resolve(raw).unwrap_or_else(|_| (*raw).to_owned());
                ((*raw).to_owned(), real)
            })
            .collect(),
        flavour: Flavour::Posix,
    })
}

/// The variables a load reads. One that is not UTF-8 must not read as
/// unset: that would open the default store in place of the one named.
fn environment() -> Result<Env, Raised> {
    let mut env = Env::new();
    if let Some(value) = std::env::var_os(ENV_DIR_OVERRIDE) {
        env.insert(ENV_DIR_OVERRIDE.to_owned(), text(value.into())?);
    }
    Ok(env)
}

/// `_daemon_client.resolve_state_dir()`.
pub fn resolve_state_dir() -> Result<PathBuf, ConfigError> {
    match std::env::var_os(STATE_DIR_ENV).filter(|v| !v.is_empty()) {
        Some(named) => expanded(Path::new(&named)),
        None => user_state_dir(),
    }
}

/// The store `serve` serves, open, with where it was found.
pub struct Started {
    pub tools: LiveTools,
    /// `config.resolved_directory()`.
    pub directory: PathBuf,
    /// The store file.
    pub store_path: PathBuf,
    pub keys_dir: PathBuf,
    pub state_dir: PathBuf,
}

/// The store opened, before its run at open (`cli.serve.Opened`).
pub struct OpenedStore {
    pub config: Config,
    /// `config.resolved_directory()`.
    pub directory: PathBuf,
    /// The store file.
    pub store_path: PathBuf,
    pub keys_dir: PathBuf,
    pub state_dir: PathBuf,
    store: WritableStore,
    host: Arc<Host>,
    lines: LogLines,
    log: Log,
    version: String,
}

/// Which start the run at open belongs to: its logger, and its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtOpen {
    /// `_common.run_migration_at_open`, as `serve` calls it.
    Serve,
    /// `daemon._migrate_at_start`.
    Daemon,
}

impl AtOpen {
    fn logger(self) -> &'static str {
        match self {
            AtOpen::Serve => "bettermemory",
            AtOpen::Daemon => "bettermemory.daemon",
        }
    }

    fn next(self) -> &'static str {
        match self {
            AtOpen::Serve => "open",
            AtOpen::Daemon => "start",
        }
    }
}

/// The command ended in one line on stderr, exit 1.
fn ended(message: &str) -> Exit {
    Exit {
        code: 1,
        stderr: cps(&format!("bettermemory: {message}\n")),
    }
}

fn config_ended(error: Raised) -> Exit {
    ended(&format!("the config does not load: {}", error.message))
}

/// What the config names: itself, and the storage directory it resolves.
fn configured(log: &Log, print: &mut dyn FnMut(&str)) -> Result<(Config, String), Exit> {
    let warn = |lines: &[String]| {
        for line in lines {
            log("WARNING", "bettermemory.config", &cps(line));
        }
    };
    let env = environment().map_err(config_ended)?;
    let locations = locations().map_err(config_ended)?;
    let world = World {
        fs: &PosixFs,
        env: &env,
        locations: &locations,
    };
    let mut guards = Guards::new();
    let mut ctx = Ctx::new(&mut guards);
    let path = &locations.user_config;
    let (made, loaded) = load_config_creating(&world, &SystemCreate, path, &mut ctx);
    if made {
        print(&created_notice(path));
    }
    warn(&ctx.log);
    let config = loaded.map_err(config_ended)?;
    let mut warnings = Vec::new();
    let directory = resolved_directory(&world, &config, &mut warnings);
    warn(&warnings);
    Ok((config, directory.map_err(config_ended)?))
}

/// `Store.open_or_create(path)`. A creator here links the finished file
/// into place, so an opener never meets a store half made; one that made
/// it first has it opened. A file a stopped 8.x import left, half made or
/// empty, is refused (`_open_imported`).
fn open_or_create(
    file: &Path,
    keys_dir: &Path,
    provider: &mut System,
    logged: &mut Vec<KeyLog>,
) -> Result<WritableStore, OwnerOpenError<PyStr>> {
    if !file.is_file() {
        match create::create(file, keys_dir, provider) {
            Ok(_) => {}
            Err(CreateError::Exists(_)) if file.is_file() => {}
            Err(e) => return Err(OwnerOpenError::Other(cps(&e.to_string()))),
        }
    }
    let refused = || OwnerOpenError::Refused(cps(&unfinished_error(file)));
    let store = open_as_owner(file, keys_dir, provider, logged).map_err(|e| match e {
        // The reference's ValueError and DatabaseError.
        OpenError::Sqlite(_)
        | OpenError::Refused(_)
        | OpenError::Version(_)
        | OpenError::Admission(_)
            if left_half_made(file) =>
        {
            refused()
        }
        OpenError::KeyUnreadable { path, error } => OwnerOpenError::KeyUnreadable(KeyUnreadable {
            path,
            errno: error.raw_os_error(),
            reason: error
                .raw_os_error()
                .and_then(bettermemory_sys::strerror)
                .unwrap_or_else(|| error.to_string()),
        }),
        OpenError::Admission(r) => {
            OwnerOpenError::Refused(cps(&format!("{} is not opened: {}", file.display(), r.why)))
        }
        e => OwnerOpenError::Other(cps(&e.to_string())),
    })?;
    match never_imported(store.connection(), file) {
        Ok(false) => Ok(store),
        Ok(true) => Err(refused()),
        Err(e) => Err(OwnerOpenError::Other(cps(&e.to_string()))),
    }
}

/// Whether the migration stopped at something this build does not port.
fn declined(e: &ModelRaised<WriteError>) -> bool {
    match e {
        ModelRaised::Store(e) => matches!(e, WriteError::NotPorted(_)),
        ModelRaised::Raised(r) => r.class == NOT_PORTED,
    }
}

/// What stopped the migration, in words.
fn stopped(e: &ModelRaised<WriteError>) -> String {
    match e {
        ModelRaised::Raised(r) if r.message.is_empty() => r.class.to_owned(),
        ModelRaised::Raised(r) => r.message.clone(),
        ModelRaised::Store(e) => format!("{e:?}"),
    }
}

/// `_common.run_migration_at_open(store, config, level=WARNING)` or
/// `daemon._migrate_at_start(store, config)`: the backfill an earlier step
/// owes, the settle pass over open legacy questions, and the migration
/// where a record has no home, its totals in one line.
fn run_at_open(
    mut store: WritableStore,
    config: &Config,
    host: &Arc<Host>,
    version: &str,
    log: &Log,
    at: AtOpen,
) -> Result<WritableStore, String> {
    // Its first write would be refused; the next open that holds the key
    // migrates it.
    if !store.has_key() {
        return Ok(store);
    }
    let provider = || System {
        engine_version: version.to_owned(),
    };
    let relink = Relink {
        strict: config.get("security", "strict_provenance").as_bool(),
        unaccounted: &[],
    };
    let ensured = store
        .ensure_backfilled(&mut provider(), true, relink)
        .map_err(|e| format!("the backfill at open: {e:?}"))?;
    for line in ensured.log {
        let message = line.message.unwrap_or_else(|| {
            "returned: the backfill failed and will run at the next open".to_owned()
        });
        log(line.level, "bettermemory.store", &cps(&message));
    }
    let not_run = format!(
        "membership migration not run for {}: ",
        store.path().display()
    );
    let identity = match host.process_identity() {
        Ok(identity) => identity,
        Err(e) => {
            let mut line = cps(&format!("{not_run}no machine id ("));
            line.extend(open_error_text(&e));
            line.extend(cps(&format!("); the next {} tries again", at.next())));
            log("WARNING", at.logger(), &line);
            return Ok(store);
        }
    };
    let has = |store: &WritableStore, sql: &str| {
        store
            .connection()
            .prepare(sql)
            .and_then(|mut s| s.exists([]))
            .map_err(|e| e.to_string())
    };
    if has(
        &store,
        "SELECT 1 FROM proposals WHERE state = 'open' LIMIT 1",
    )? {
        let binding = MembershipBinding::new(store, Box::new(provider()));
        let settled = (|| {
            let mut model = Membership::new(
                binding.clone(),
                identity.id.clone(),
                Options {
                    liveness: LivenessSeam::Given(Box::new(|_, _| cps("unreachable"))),
                    token_writer: None,
                    now: Box::new(crate::live::host::now),
                    session: None,
                },
            );
            model.record_machine(&identity)?;
            model.settle_legacy_questions()
        })();
        store = binding
            .into_parts()
            .map_err(|_| "the store is still held after the settle pass".to_owned())?
            .store;
        let settled = settled.map_err(|e| format!("the settle pass at open: {e:?}"))?;
        if at == AtOpen::Daemon && !settled.is_empty() {
            let mut line = cps(&format!(
                "membership: {} legacy questions closed as separate (nothing to decide): ",
                settled.len()
            ));
            for (n, question) in settled.iter().enumerate() {
                if n > 0 {
                    line.extend(cps(", "));
                }
                line.extend_from_slice(&question.id);
            }
            log("INFO", at.logger(), &line);
        }
    }
    let mut homeless = false;
    for (table, _) in RECORD_TABLES {
        homeless = homeless
            || has(
                &store,
                &format!(
                    "SELECT 1 FROM {table} t WHERE NOT EXISTS \
                     (SELECT 1 FROM homes h WHERE h.record_id = t.id) LIMIT 1"
                ),
            )?;
    }
    if !homeless {
        return Ok(store);
    }
    let binding = MembershipBinding::new(store, Box::new(provider()));
    let switches = Switches {
        dry_run: false,
        write_token: config.get("membership", "write_token").as_bool(),
        strict: config.get("membership", "strict").as_bool(),
        now: Rc::new(crate::live::host::now),
    };
    let ran = host.migrate(binding.clone(), &identity, switches);
    let store = binding
        .into_parts()
        .map_err(|_| "the store is still held after the migration".to_owned())?
        .store;
    match ran {
        Ok(report) if report.homed() != 0 => {
            let line = migration_line(&report.totals);
            log("INFO", at.logger(), &line);
        }
        Ok(_) => {}
        // Rolled back whole: the reference would have run it.
        Err(e) if declined(&e) => log(
            "WARNING",
            at.logger(),
            &cps(&format!(
                "{not_run}it reads something this native build does not ({}); open the store \
                 once with the Python build to migrate it",
                stopped(&e)
            )),
        ),
        Err(e) => return Err(format!("the membership migration at open: {}", stopped(&e))),
    }
    Ok(store)
}

/// `open_for_serve()`: the store this process serves, opened, or the one
/// line it ends in. `print` takes what the reference prints on stderr
/// outside its log (the notice of a config file written).
pub fn open_store(
    version: &str,
    log: &Log,
    print: &mut dyn FnMut(&str),
) -> Result<OpenedStore, Exit> {
    let (config, directory) = configured(log, print)?;
    let directory = PathBuf::from(directory);
    let file = directory.join(STORE_FILENAME);
    let named = file.to_str().expect("a UTF-8 directory's store file");
    if let Some(refusal) = refuse_unmigrated_v8(&StdFs, named) {
        return Err(ended(&refusal));
    }
    let refusal = bundle_refusal(&file).map_err(|e: BundleFailure| {
        ended(&format!(
            "could not tell whether {named} is inside a backup bundle: {e:?}"
        ))
    })?;
    exit_if_bundle_file(refusal, 1, &cps("bettermemory"))?;
    let keys_dir = resolve_keys_dir(None).map_err(|e| config_ended(raised(e)))?;
    let keys_dir = os_path(&keys_dir)
        .map_err(|e| ended(&e.to_string()))?
        .to_path_buf();
    let state_dir = resolve_state_dir().map_err(|e| config_ended(raised(e)))?;
    let mut provider = System {
        engine_version: version.to_owned(),
    };
    let mut logged = Vec::new();
    let store = open_owner_store(&file, |file| {
        open_or_create(file, &keys_dir, &mut provider, &mut logged)
    })
    .map_err(|e| match e {
        OwnerError::Exit(exit) => exit,
        OwnerError::Raised(why) => ended(&crate::json::utf8_text(&why)),
    })?;
    for line in &logged {
        let level = match line.level {
            LogLevel::Warning => "WARNING",
            _ => "INFO",
        };
        log(level, KeyLog::LOGGER, &line.message());
    }
    for line in store.schema_logged() {
        log("INFO", "bettermemory.store", &cps(line));
    }
    for warning in store.upkeep() {
        log("WARNING", warning.logger(), &warning.message(&file));
    }
    let told = match store.respell() {
        Respell::NotRespelled { told, .. } | Respell::Failed { told, .. } => told.as_ref(),
        Respell::Settled | Respell::Rebuilt(_) => None,
    };
    if let Some(line) = told {
        log("WARNING", KeyLog::LOGGER, &line.message());
    }
    let warned = Arc::clone(log);
    let lines: LogLines = Arc::new(move |logger, line| warned("WARNING", logger, line));
    let host = Host::new(
        Environment::of_process(),
        Some(crate::gitsystem::record::surrogateescape(OsStr::as_bytes(
            state_dir.as_os_str(),
        ))),
        Arc::clone(&lines),
    );
    Ok(OpenedStore {
        config,
        directory,
        store_path: file,
        keys_dir,
        state_dir,
        store,
        host,
        lines,
        log: Arc::clone(log),
        version: version.to_owned(),
    })
}

impl OpenedStore {
    /// The run at open, on the store in hand.
    pub fn run_at_open(self, at: AtOpen) -> Result<OpenedStore, Exit> {
        let store = run_at_open(
            self.store,
            &self.config,
            &self.host,
            &self.version,
            &self.log,
            at,
        )
        .map_err(|e| ended(&e))?;
        Ok(OpenedStore { store, ..self })
    }

    /// `build_server(config=, store=)`: the tools bound over the store.
    pub fn serve(self, sessions: Arc<dyn SessionSource + Send + Sync>) -> Result<Started, Exit> {
        let tools = LiveTools::over(
            Setup {
                config: self.config,
                store_path: self.store_path.clone(),
                keys_dir: self.keys_dir.clone(),
                version: self.version,
                sessions,
                lines: self.lines,
                host: self.host,
            },
            Some(self.store),
        )
        .map_err(|e| ended(&e.to_string()))?;
        Ok(Started {
            tools,
            directory: self.directory,
            store_path: self.store_path,
            keys_dir: self.keys_dir,
            state_dir: self.state_dir,
        })
    }
}

/// `open_for_serve()` and `run_serve`'s run at open: the store a stdio
/// process serves, with its tools, or the one line it ends in.
pub fn open_for_serve(
    version: &str,
    sessions: Arc<dyn SessionSource + Send + Sync>,
    log: &Log,
    print: &mut dyn FnMut(&str),
) -> Result<Started, Exit> {
    open_store(version, log, print)?
        .run_at_open(AtOpen::Serve)?
        .serve(sessions)
}
