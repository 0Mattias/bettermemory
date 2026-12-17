//! `cli_context_posix.jsonl`: `cli_context` over real config, store and
//! bundle files in a scratch root, with the reference's scripted opener and
//! run at open reproduced as closures, and `cli_recorder`'s fields under a
//! fixed draw. POSIX only (`generate.POSIX_ONLY`): the rows' paths are
//! spelled by the host's `Path`; `cli_context_not_posix` records the gap.

#![cfg(unix)]

mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::cli::common::context::{
    cli_context, cli_recorder, CliContext, ContextError, MigrateHook, OwnerOpenError, RecorderHost,
};
use bettermemory_core::config::create::SystemCreate;
use bettermemory_core::config::report::SystemFs;
use bettermemory_core::config::{
    config_from_data, Config, Ctx, Env, Flavour, Guards, Locations, ManagedSource, Source, World,
};
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException};
use bettermemory_core::identity::Published;
use bettermemory_core::log::ring::KeyUnreadable;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::Effects;
use bettermemory_core::toml;
use bettermemory_core::unicode::cps;
use serde_json::{json, Map, Value};

const FILE: &str = "cli_context_posix.jsonl";
static N: AtomicUsize = AtomicUsize::new(0);

/// A scratch root, resolved, removed on drop.
struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn root() -> Root {
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bm-clictx-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Root(std::fs::canonicalize(&dir).unwrap())
}

fn text(p: &Path) -> String {
    p.to_str().expect("a scratch path is text").to_owned()
}

fn py(text: &[u32]) -> String {
    text.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

/// The generator's `_layout`: the case's files and its environment.
fn layout(root: &Path, config: Option<&str>, dir: &str) -> Env {
    std::fs::create_dir(root.join("account")).unwrap();
    std::fs::create_dir(root.join("cwd")).unwrap();
    if let Some(body) = config {
        std::fs::create_dir(root.join("config")).unwrap();
        std::fs::write(
            root.join("config/config.toml"),
            body.replace("<root>", &text(root)),
        )
        .unwrap();
    }
    let mut env = Env::new();
    env.insert("HOME".into(), text(&root.join("account")));
    let mut named = |name: &str| {
        env.insert("BETTERMEMORY_DIR".into(), text(&root.join(name)));
    };
    match dir {
        "env" => {
            std::fs::create_dir(root.join("store")).unwrap();
            named("store");
        }
        "env_missing" => named("nowhere"),
        "bundle" => {
            std::fs::create_dir(root.join("bundle")).unwrap();
            std::fs::write(
                root.join("bundle/manifest.json"),
                r#"{"format": "bettermemory.backup"}"#,
            )
            .unwrap();
            std::fs::write(root.join("bundle/memory.sqlite"), b"snapshot").unwrap();
            named("bundle");
        }
        "linked" => {
            std::fs::create_dir(root.join("linked")).unwrap();
            std::fs::write(root.join("elsewhere.sqlite"), b"snapshot").unwrap();
            std::fs::hard_link(
                root.join("elsewhere.sqlite"),
                root.join("linked/memory.sqlite"),
            )
            .unwrap();
            named("linked");
        }
        "project" => std::fs::create_dir(root.join("cwd/.claude-memory")).unwrap(),
        "config_dir" | "default" => {}
        other => panic!("no directory kind {other}"),
    }
    env
}

/// `_SYSTEM_DIR_PREFIXES`, each as written and as `Path.resolve` reads it.
fn system_dirs() -> Vec<(String, String)> {
    [
        "/etc", "/usr", "/bin", "/sbin", "/boot", "/dev", "/proc", "/sys",
    ]
    .iter()
    .map(|raw| {
        let resolved = std::fs::canonicalize(raw).map_or_else(|_| (*raw).to_owned(), |p| text(&p));
        ((*raw).to_owned(), resolved)
    })
    .collect()
}

/// The stand-in store.
#[derive(Debug, PartialEq)]
struct Stand;

fn run_case(header: &Value, row: &Value) -> Value {
    let config_kind = row["config"].as_str().unwrap();
    let dir = row["dir"].as_str().unwrap();
    let opener = row["opener"].as_str().unwrap();
    let migrate = row["migrate"].as_str().unwrap();
    let body = header["configs"][config_kind].as_str();
    let r = root();
    let root = r.0.as_path();
    let scrub = |t: &str| t.replace(&text(root), "<root>");
    let env = layout(root, body, dir);
    let fs = SystemFs {
        home: Some(text(&root.join("account"))),
        cwd: Some(text(&root.join("cwd"))),
    };
    let locations = Locations {
        user_config: text(&root.join("config/config.toml")),
        managed: ManagedSource::File(text(&root.join("managed.toml"))),
        default_keys_dir: String::new(),
        default_state_dir: String::new(),
        system_dirs: system_dirs(),
        flavour: Flavour::Posix,
    };
    let world = World {
        fs: &fs,
        env: &env,
        locations: &locations,
    };
    let calls = RefCell::new(Vec::<String>::new());
    let why = header["refused_why"].as_str().unwrap();
    let line = header["migrated_line"].as_str().unwrap();
    let open = |path: &Path| {
        calls
            .borrow_mut()
            .push(format!("open {}", scrub(&text(path))));
        match opener {
            "ok" => Ok(Stand),
            "key" => Err(OwnerOpenError::KeyUnreadable(KeyUnreadable {
                path: root.join("keys/current.key"),
                errno: Some(13),
                reason: "Permission denied".into(),
            })),
            "refused" => Err(OwnerOpenError::Refused(cps(&format!(
                "{} is not opened: {why}",
                text(path)
            )))),
            "refused_break" => Err(OwnerOpenError::Refused(cps(&format!(
                "{} is not opened: {}",
                text(path),
                header["refused_break_why"].as_str().unwrap()
            )))),
            _ => Err(OwnerOpenError::Other("_OpenFailed")),
        }
    };
    let mut hook = |store: Stand, _: &Config| {
        calls.borrow_mut().push("migrate".into());
        let answer = match migrate {
            "line" => Ok(Some(line.to_owned())),
            "raise" => Err("_HookFailed"),
            _ => Ok(None),
        };
        (store, answer)
    };
    let hook: MigrateHook<'_, Stand, &str> = &mut hook;
    let mut guards = Guards::new();
    let run = cli_context(
        &world,
        &SystemCreate,
        &mut guards,
        open,
        (migrate != "off").then_some(hook),
        |_: Stand| calls.borrow_mut().push("close".into()),
    );
    let mut got = Map::new();
    for key in ["config", "dir", "opener", "migrate"] {
        got.insert(key.into(), row[key].clone());
    }
    let mut stderr = run.created.clone().unwrap_or_default();
    match &run.result {
        Ok(ctx) => {
            assert_eq!(ctx.store, Stand);
            stderr.push_str(run.migrated.as_deref().unwrap_or(""));
            got.insert(
                "context".into(),
                json!({
                    "directory": scrub(&ctx.directory),
                    "telemetry": ctx.config.get("telemetry", "enabled").as_bool(),
                }),
            );
        }
        Err(ContextError::Exit(exit)) => {
            stderr.push_str(&py(&exit.stderr));
            got.insert("exit".into(), json!(exit.code));
        }
        Err(ContextError::Config(raised)) => {
            got.insert("raised".into(), json!(raised.class));
        }
        Err(ContextError::Open(e) | ContextError::Migrate(e)) => {
            got.insert("raised".into(), json!(e));
        }
        Err(ContextError::Bundle(e)) => panic!("the bundle check raised: {e:?}"),
    }
    assert!(
        run.result.is_ok() || run.migrated.is_none(),
        "a line returned beside an error"
    );
    got.insert("calls".into(), json!(calls.borrow().clone()));
    got.insert("stderr".into(), json!(scrub(&stderr)));
    let warnings: Vec<String> = run.warnings.iter().map(|w| scrub(w)).collect();
    got.insert("warnings".into(), json!(warnings));
    got.insert(
        "config_written".into(),
        json!(body.is_none() && root.join("config/config.toml").is_file()),
    );
    Value::Object(got)
}

/// The row as the generator wrote it, its stderr read through
/// `text_field` (the key is `stderr` only when the text holds no
/// surrogate).
fn expected(row: &Value) -> Value {
    let mut want = row.as_object().unwrap().clone();
    let stderr = if want.contains_key("stderr") || want.contains_key("stderr_cps") {
        py(&common::text_field(row, "stderr"))
    } else {
        String::new()
    };
    want.remove("stderr_cps");
    want.remove("reference");
    want.remove("reference_cps");
    want.remove("difference");
    want.insert("stderr".into(), json!(stderr));
    Value::Object(want)
}

#[test]
fn cli_context_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    let rows: Vec<&Value> = lines[1..]
        .iter()
        .filter(|r| r.get("recorder").is_none())
        .collect();
    assert_eq!(rows.len() as u64, header["cases"].as_u64().unwrap());
    let named = header["stated_differences"].as_object().unwrap();
    let mut checked = 0;
    let mut differing = 0;
    let mut failures = Vec::new();
    for row in rows {
        let got = run_case(header, row);
        let want = expected(row);
        if got != want {
            failures.push(format!("want {want}\n got {got}"));
        }
        if let Some(id) = row.get("difference") {
            assert!(
                named.contains_key(id.as_str().unwrap()),
                "{id} not in the header"
            );
            // The port's answer is the corrected one, never the reference's.
            let reference = py(&common::text_field(row, "reference"));
            assert_ne!(got["stderr"], json!(reference), "{row}");
            differing += 1;
        }
        checked += 1;
    }
    assert!(checked > 0);
    assert!(
        named.is_empty() || differing > 0,
        "the header names a difference no row carries"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

struct NoSink;

impl EventSink for NoSink {
    fn record_event(
        &mut self,
        _: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        _: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        Ok(())
    }
}

/// `secrets.token_hex` patched to the fixed draw, each call's argument kept.
struct Fixed<'a> {
    draw: &'a str,
    draws: Vec<u32>,
}

impl Effects for Fixed<'_> {
    fn time(&mut self) -> f64 {
        panic!("cli_recorder reads no clock")
    }
    fn token_hex8(&mut self) -> String {
        self.draws.push(8);
        self.draw.to_owned()
    }
}

fn config_with_telemetry(enabled: bool) -> Config {
    let mut guards = Guards::new();
    let mut data = toml::loads(&format!("[telemetry]\nenabled = {enabled}\n")).unwrap();
    config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards)).unwrap()
}

fn host() -> RecorderHost<impl FnMut(&Published) -> Result<Option<PyStr>, PyException>> {
    RecorderHost {
        declaration: Box::new(|_: &Published| Ok(None)),
        capture_worktree: |_: &Published| Ok(None),
        warn: Box::new(|_| Ok(())),
    }
}

#[test]
fn cli_recorder_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    let draw = header["draw"].as_str().unwrap();
    let rows: Vec<&Value> = lines[1..]
        .iter()
        .filter_map(|r| r.get("recorder"))
        .collect();
    assert_eq!(rows.len() as u64, header["recorders"].as_u64().unwrap());
    let mut checked = 0;
    for row in rows {
        let telemetry = row["telemetry"].as_bool().unwrap();
        let ctx = CliContext {
            config: config_with_telemetry(telemetry),
            directory: "/fixture".to_owned(),
            store: Stand,
        };
        let given = row["given"].as_str().map(cps);
        let triggered = cps(row["triggered"].as_str().unwrap());
        let mut fx = Fixed {
            draw,
            draws: Vec::new(),
        };
        let mut seen = None;
        let rec = cli_recorder(
            &ctx,
            |store| {
                seen = Some(store as *const Stand);
                NoSink
            },
            &cps("cli_fixture"),
            given.as_deref(),
            &triggered,
            &mut fx,
            host(),
        );
        assert_eq!(
            seen,
            Some(&ctx.store as *const Stand),
            "the sink is over ctx.store"
        );
        let got = json!({
            "telemetry": telemetry,
            "given": row["given"],
            "triggered": row["triggered"],
            "draws": fx.draws,
            "session_id": py(&rec.session_id),
            "enabled": rec.enabled,
            "worktree_root": rec.worktree_root.as_deref().map(py),
            "attribution": py(&rec.attribution),
            "triggered_from": py(&rec.triggered_from),
        });
        assert_eq!(&got, row);
        checked += 1;
    }
    assert!(checked > 0);
}
