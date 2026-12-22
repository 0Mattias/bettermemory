//! How a process that serves the store starts: `cli/serve.py`'s
//! `open_for_serve` and the run at open of `run_serve`, on this machine's
//! own files. The config is loaded (and written on a first run), the
//! storage directory resolved, the store refused where the reference
//! refuses it, else opened as its owner opens it or created, and the tools
//! bound over it.
//!
//! POSIX only: the registry's managed config and `ntpath` are not ported.
//!
//! Where this build stops short of the reference, it says so in one line
//! and never serves another store than the one named:
//!
//! - what ends the reference in a traceback (a config that does not load,
//!   a store that cannot be opened) ends here in one line, with the same
//!   exit code 1;
//! - a store the reference would serve for reading only (a later build's
//!   writer revision, a key ring bound to another file) is refused;
//! - `membership_migrate`'s run is not ported: a store holding records an
//!   earlier build left without a home is served as it is, with a warning,
//!   as the reference serves one it has no machine id for;
//! - a path or a `BETTERMEMORY_DIR` that is not UTF-8 is refused.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cli::common::read_only_path::resolved;
use crate::cli::common::{exit_if_bundle_file, open_owner_store, OwnerError, OwnerOpenError};
use crate::cli::Exit;
use crate::config::create::{created_notice, load_config_creating, SystemCreate};
use crate::config::posix::{self, expanded, user_config_dir, user_state_dir};
use crate::config::report::resolved_directory;
use crate::config::{
    nul_in_path, Config, ConfigError, Ctx, Env, Flavour, Fs, Guards, Locations, ManagedSource,
    OsFailure, Raised, World, ENV_DIR_OVERRIDE,
};
use crate::fsdata::StdFs;
use crate::live::host::{open_error_text, Environment, Host};
use crate::live::{LiveTools, LogLines, Setup};
use crate::log::ring::KeyUnreadable;
use crate::membership::{LivenessSeam, Membership, Options};
use crate::pyvalue::PyStr;
use crate::session::SessionSource;
use crate::store::create::{self, CreateError, System, STORE_FILENAME};
use crate::store::key_directory::{os_path, resolve_keys_dir};
use crate::store::membership_binding::MembershipBinding;
use crate::store::open::{open_for_writing_mut, OpenError, WritableStore};
use crate::store::schema::refuse_unmigrated_v8;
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
/// it first has it opened.
fn open_or_create(
    file: &Path,
    keys_dir: &Path,
    provider: &mut System,
) -> Result<WritableStore, OwnerOpenError<PyStr>> {
    if !file.is_file() {
        match create::create(file, keys_dir, provider) {
            Ok(_) => {}
            Err(CreateError::Exists(_)) if file.is_file() => {}
            Err(e) => return Err(OwnerOpenError::Other(cps(&e.to_string()))),
        }
    }
    open_for_writing_mut(file, keys_dir, provider).map_err(|e| match e {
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
    })
}

/// `_common.run_migration_at_open(store, config, level=WARNING)`, as far
/// as it is ported: the backfill an earlier step owes, the settle pass
/// over open legacy questions, and in place of the migration's run a
/// warning where it would have had records to home.
fn run_at_open(
    mut store: WritableStore,
    config: &Config,
    host: &Host,
    version: &str,
    log: &Log,
) -> Result<WritableStore, String> {
    let provider = || System {
        engine_version: version.to_owned(),
    };
    let relink = Relink {
        strict: config.get("security", "strict_provenance").as_bool(),
        unaccounted: &[],
    };
    // The owner's open handed the store back for writing, so it holds its key.
    let ensured = store
        .ensure_backfilled(&mut provider(), true, relink)
        .map_err(|e| format!("the backfill at open: {e:?}"))?;
    for line in ensured.log {
        let message = line.message.unwrap_or_else(|| {
            "returned: the backfill failed and will run at the next open".to_owned()
        });
        log(line.level, "bettermemory.store", &cps(&message));
    }
    let has = |store: &WritableStore, sql: &str, given: &[&str]| {
        store
            .connection()
            .prepare(sql)
            .and_then(|mut s| s.exists(rusqlite::params_from_iter(given)))
            .map_err(|e| e.to_string())
    };
    let asked = has(
        &store,
        "SELECT 1 FROM proposals WHERE state = 'open' LIMIT 1",
        &[],
    )?;
    let mut homeless = false;
    for table in ["memories", "tombstones", "episodes"] {
        homeless = homeless
            || has(
                &store,
                &format!(
                    "SELECT 1 FROM {table} t WHERE NOT EXISTS \
                     (SELECT 1 FROM homes h WHERE h.record_id = t.id) LIMIT 1"
                ),
                &[],
            )?;
    }
    if asked {
        match host.identity() {
            Ok(identity) => {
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
                    model.settle_legacy_questions().map(drop)
                })();
                store = binding
                    .into_parts()
                    .map_err(|_| "the store is still held after the settle pass".to_owned())?
                    .store;
                settled.map_err(|e| format!("the settle pass at open: {e:?}"))?;
            }
            Err(e) => {
                let mut line = cps("membership migration not run: no machine id (");
                line.extend(open_error_text(&e));
                line.extend(cps("); the next open tries again"));
                log("WARNING", "bettermemory", &line);
            }
        }
    }
    if homeless {
        log(
            "WARNING",
            "bettermemory",
            &cps(
                "membership migration not run: this native build does not have it, and the \
                 store holds records an earlier build left without a project; open the store \
                 once with the Python build to migrate it",
            ),
        );
    }
    Ok(store)
}

/// `open_for_serve()` and the run at open: the store this process serves,
/// or the one line it ends in. `print` takes what the reference prints on
/// stderr outside its log (the notice of a config file written).
pub fn open_for_serve(
    version: &str,
    sessions: Arc<dyn SessionSource + Send + Sync>,
    log: &Log,
    print: &mut dyn FnMut(&str),
) -> Result<Started, Exit> {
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
    let store = open_owner_store(&file, |file| open_or_create(file, &keys_dir, &mut provider))
        .map_err(|e| match e {
            OwnerError::Exit(exit) => exit,
            OwnerError::Raised(why) => ended(&crate::json::utf8_text(&why)),
        })?;
    let warned = Arc::clone(log);
    let lines: LogLines = Arc::new(move |logger, line| warned("WARNING", logger, line));
    let host = Host::new(
        Environment::of_process(),
        Some(crate::gitsystem::record::surrogateescape(OsStr::as_bytes(
            state_dir.as_os_str(),
        ))),
        Arc::clone(&lines),
    );
    let store = run_at_open(store, &config, &host, version, log).map_err(|e| ended(&e))?;
    let tools = LiveTools::over(
        Setup {
            config,
            store_path: file.clone(),
            keys_dir: keys_dir.clone(),
            version: version.to_owned(),
            sessions,
            lines,
            host,
        },
        Some(store),
    )
    .map_err(|e| ended(&e.to_string()))?;
    Ok(Started {
        tools,
        directory,
        store_path: file,
        keys_dir,
        state_dir,
    })
}
