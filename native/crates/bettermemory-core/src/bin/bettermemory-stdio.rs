//! `bettermemory-stdio`: the MCP server over stdio in this process. A trial
//! entry for the native tools; `bettermemory serve` is the product's.
//!
//! `bettermemory-stdio --store DIR --keys DIR --state DIR` reads no config
//! file and no default location, so that it opens no store it was not
//! given; the store is made when `DIR` holds none.
//!
//! `bettermemory-stdio --user` starts as `bettermemory serve` does: the
//! user's own config file, and the store it names (`startup`).

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use bettermemory_core::config::{config_from_data, Ctx, Guards, Source};
use bettermemory_core::json::utf8_text;
use bettermemory_core::live::host::{Environment, Host};
use bettermemory_core::live::{publish, LiveTools, LogLines, Setup};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::Kernel;
use bettermemory_core::mcp_params::SdkParams;
use bettermemory_core::mcp_serve::{serve, Process};
use bettermemory_core::origin_capture::std_getcwd;
use bettermemory_core::session::SessionRegistry;
#[cfg(unix)]
use bettermemory_core::startup::open_for_serve;
use bettermemory_core::store::create::{create, store_path, System};
use bettermemory_core::toml;
use bettermemory_core::unicode::cps;

const USAGE: &str =
    "usage: bettermemory-stdio --store DIR --keys DIR --state DIR\n       bettermemory-stdio --user";
const VERSION: &str = env!("BETTERMEMORY_VERSION");

struct Places {
    store: PathBuf,
    keys: PathBuf,
    state: PathBuf,
}

fn places() -> Option<Places> {
    let mut given = std::env::args_os().skip(1);
    let (mut store, mut keys, mut state) = (None, None, None);
    while let Some(name) = given.next() {
        let slot = match name.to_str()? {
            "--store" => &mut store,
            "--keys" => &mut keys,
            "--state" => &mut state,
            _ => return None,
        };
        *slot = Some(PathBuf::from(given.next()?));
    }
    Some(Places {
        store: store?,
        keys: keys?,
        state: state?,
    })
}

fn open(places: Places) -> Result<LiveTools, String> {
    let file = store_path(&places.store);
    if !file.exists() {
        for dir in [&places.store, &places.keys, &places.state] {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut provider = System {
            engine_version: VERSION.to_owned(),
        };
        create(&places.store, &places.keys, &mut provider).map_err(|e| format!("{e:?}"))?;
    }
    let mut guards = Guards::default();
    let mut data = toml::loads("").map_err(|e| format!("{e:?}"))?;
    let config = config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards))
        .map_err(|e| e.message)?;
    let lines: LogLines = Arc::new(|logger, line| {
        let _ = writeln!(io::stderr(), "[WARNING] {logger}: {}", utf8_text(line));
    });
    LiveTools::open(Setup {
        config,
        store_path: places.store,
        keys_dir: places.keys,
        version: VERSION.to_owned(),
        sessions: Arc::new(SessionRegistry::default()),
        host: Host::new(
            Environment::of_process(),
            Some(cps(&places.state.to_string_lossy())),
            Arc::clone(&lines),
        ),
        lines,
    })
    .map_err(|e| e.to_string())
}

/// The user's own store, opened as `serve` opens it.
#[cfg(unix)]
fn users() -> Result<LiveTools, ExitCode> {
    let log: bettermemory_core::startup::Log = Arc::new(|level, logger, line| {
        let _ = writeln!(io::stderr(), "[{level}] {logger}: {}", utf8_text(line));
    });
    let started = open_for_serve(
        VERSION,
        Arc::new(SessionRegistry::default()),
        &log,
        &mut |notice| {
            let _ = write!(io::stderr(), "{notice}");
        },
    )
    .map_err(|exit| {
        let _ = write!(io::stderr(), "{}", utf8_text(&exit.stderr));
        ExitCode::from(u8::try_from(exit.code).unwrap_or(1))
    })?;
    let at = format!("memory directory: {}", started.directory.display());
    log("INFO", "bettermemory", &cps(&at));
    Ok(started.tools)
}

#[cfg(not(unix))]
fn users() -> Result<LiveTools, ExitCode> {
    eprintln!("bettermemory-stdio: --user is unavailable in this native build on Windows");
    Err(ExitCode::FAILURE)
}

fn tools() -> Result<LiveTools, ExitCode> {
    if std::env::args_os().skip(1).eq(["--user"]) {
        return users();
    }
    let Some(places) = places() else {
        eprintln!("{USAGE}");
        return Err(ExitCode::from(2));
    };
    open(places).map_err(|why| {
        eprintln!("bettermemory-stdio: {why}");
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let tools = match tools() {
        Ok(tools) => tools,
        Err(code) => return code,
    };
    let kernel = Kernel {
        params: &SdkParams,
        arguments: &ToolArguments,
        tools: &tools,
        version: VERSION,
    };
    let process = Process {
        env: &|name| Environment::of_process().get(name),
        cwd: &std_getcwd,
        publish: &|caller| Box::new(publish(caller)),
        log: &|line| eprintln!("[WARNING] mcp: {line}"),
    };
    match serve(&kernel, &process, io::stdin(), io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("bettermemory-stdio: {why}");
            ExitCode::FAILURE
        }
    }
}
