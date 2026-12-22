//! `live_tools.jsonl` against `live`: each case's store made anew in a
//! sandbox as the generator makes it, its seeds written with the store's
//! writer, each `tools/call` answered by the kernel over `LiveTools` for
//! the client the handshake named, and the store's log at the end; every
//! reply and every row equal to the reference's once the values a run
//! mints are written as the generator's placeholders. One test, since a
//! case sets the process's working directory.

mod common;

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use bettermemory_core::config::{config_from_data, Ctx, Guards, Source};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::identity::{Published, Request};
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::live::host::{Environment, Host};
use bettermemory_core::live::{publish, Call, Deps, LiveTools, LogLines, Setup};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::{Connection, Kernel, NoMiddleware, Reply};
use bettermemory_core::mcp_params::SdkParams;
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_write::origin_to_dict;
use bettermemory_core::session::{SessionState, System as SystemEffects};
use bettermemory_core::store::create::{create, System};
use bettermemory_core::store::home::Home;
use bettermemory_core::store::record_event::record_capture;
use bettermemory_core::store::tables::EpisodeArgs;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::store::writers::{RecordWriteError, WriteArgs};
use bettermemory_core::toml;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use common::jsonl;
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "live_tools.jsonl";
const VERSION: &str = "0.0.0+fixture";
/// The generator's `_HOST_KEYS`.
const HOST_KEYS: [&str; 9] = [
    "common_birth",
    "common_device",
    "common_inode",
    "object_birth",
    "object_device",
    "object_inode",
    "hardware",
    "hostname",
    "token",
];

/// The generator's `_KEY`.
const KEY: &str = concat!("AKIA", "IOSFODNN7EXAMPLQ");

/// The generator's `Names`.
struct Names {
    root: String,
    shapes: [(&'static str, Regex); 9],
    seen: HashMap<&'static str, Vec<PyStr>>,
}

impl Names {
    fn new(root: &Path) -> Names {
        let shape = |p: &str| Regex::new_str(p, 0).expect("a shape");
        let after: Vec<String> = HOST_KEYS
            .iter()
            .map(|key| format!("(?<=\"{key}\":)"))
            .collect();
        let host = format!(
            r#"(?:{})(?:"[^"]*"|null)|(?<="id_file":)\[[^\]]*\]|(?<="stamps_json":)\[\[.*?\{{"ticks":(?:true|false)\}}\]"#,
            after.join("|")
        );
        let chars: Vec<String> = ["commit_drift_debt", "cross_repo_drift", "membership"]
            .iter()
            .flat_map(|name| [r#"""#, r#"\\""#].map(|quote| format!("(?<={name}{quote}: )")))
            .collect();
        let chars = format!(r"(?:{})\d+", chars.join("|"));
        Names {
            root: root.to_str().unwrap().to_owned(),
            shapes: [
                ("host", shape(&host)),
                (
                    "ulid",
                    shape("(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z])"),
                ),
                ("session", shape("sess_[0-9a-f]{16}")),
                ("use", shape("use_[0-9a-f]{16}")),
                ("pair", shape("cf-[0-9a-f]{12}")),
                ("digest", shape("(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])")),
                (
                    "stamp",
                    shape(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})"),
                ),
                ("chars", shape(&chars)),
                ("day", shape(r"(?<![\d-])\d{4}-\d{2}-\d{2}(?![\d-])")),
            ],
            seen: HashMap::new(),
        }
    }

    fn write(&mut self, text: &str) -> String {
        let mut text = cps(&text.replace(&self.root, "<root>").replace(KEY, "<key>"));
        for (name, shape) in &self.shapes {
            let mut out = PyStr::new();
            let mut at = 0;
            for m in shape.finditer(&text[..], 0, isize::MAX).unwrap() {
                let (a, b) = m.span(0).unwrap();
                let (a, b) = (a as usize, b as usize);
                out.extend_from_slice(&text[at..a]);
                at = b;
                if !matches!(*name, "ulid" | "session" | "pair") {
                    out.extend(cps(&format!("<{name}>")));
                    continue;
                }
                let seen = self.seen.entry(name).or_default();
                let found = &text[a..b];
                let n = seen.iter().position(|s| s == found).unwrap_or_else(|| {
                    seen.push(found.to_vec());
                    seen.len() - 1
                });
                out.extend(cps(&format!("<{name}:{}>", n + 1)));
            }
            out.extend_from_slice(&text[at..]);
            text = out;
        }
        let text = to_string(&text).unwrap();
        assert!(!text.contains('^'), "{text}");
        text.replace('\\', "^")
    }
}

/// The generator's `_LAST`: what a reply leaves for the arguments after it.
type Last = HashMap<&'static str, String>;
const LAST: [(&str, &str); 2] = [
    ("$P", "\"pending\": [{\"id\": \""),
    ("$W", "\"status\": \"committed\", \"id\": \""),
];

/// `value` with each `$N` written as the N-th seed's id, and each key of
/// `last` as its value.
fn filled(value: &Value, ids: &[String], last: &Last) -> Value {
    match value {
        Value::String(s) if last.contains_key(s.as_str()) => json!(last[s.as_str()]),
        Value::String(s) => match s.strip_prefix('$').and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => json!(ids[n - 1]),
            None => json!(s.replace("<key>", KEY)),
        },
        Value::Array(items) => items.iter().map(|v| filled(v, ids, last)).collect(),
        Value::Object(items) => items
            .iter()
            .map(|(k, v)| {
                let key = filled(&json!(k), ids, last).as_str().unwrap().to_owned();
                (key, filled(v, ids, last))
            })
            .collect(),
        other => other.clone(),
    }
}

/// `filled` over a call's arguments, each object's keys in the fixture's
/// order (the generator sorts them before the ids are written in).
fn arguments(value: PyValue, ids: &[String], last: &Last) -> PyValue {
    match &value {
        PyValue::Str(s) => py(&filled(&json!(to_string(s).unwrap()), ids, last)),
        PyValue::List(items) => {
            let items = items.iter().map(|v| arguments(v.clone(), ids, last));
            PyValue::List(items.collect())
        }
        PyValue::Dict(items) => {
            let of = |v: &PyValue| arguments(v.clone(), ids, last);
            PyValue::Dict(items.iter().map(|(k, v)| (of(k), of(v))).collect())
        }
        _ => value,
    }
}

fn py(value: &Value) -> PyValue {
    loads(&cps(&value.to_string())).unwrap()
}

fn ready<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the kernel awaited"),
    }
}

fn git(at: &Path, args: &[&str], stamp: &str, config: &Path) {
    let done = std::process::Command::new("git")
        .args(args)
        .current_dir(at)
        .env("GIT_CONFIG_GLOBAL", config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", stamp)
        .env("GIT_COMMITTER_DATE", stamp)
        .output()
        .expect("git runs");
    assert!(done.status.success(), "{args:?}: {done:?}");
}

/// `gen_store_path._repo`.
fn repo(path: &Path, remote: &str, day: u32, config: &Path) {
    let stamp = format!("2026-01-{day:02}T00:00:00Z");
    let day = stamp.as_str();
    std::fs::create_dir(path).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    git(path, &["init", "-q", "-b", "main"], day, config);
    std::fs::write(path.join("README.md"), format!("{name}\n")).unwrap();
    git(path, &["add", "-A"], day, config);
    git(
        path,
        &["commit", "-q", "-m", &format!("{name} initial")],
        day,
        config,
    );
    git(path, &["remote", "add", "origin", remote], day, config);
}

/// The sandbox's folders, removed on drop.
struct World(PathBuf);

impl World {
    fn new(case: &str) -> World {
        let root = std::env::temp_dir().join(format!("bm-live-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        for folder in ["home", "mem", "keys", "state", "plain"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let config = root.join("gitconfig-empty");
        std::fs::write(&config, "[core]\n\tautocrlf = false\n\teol = lf\n").unwrap();
        repo(
            &root.join("alpha"),
            "https://example.invalid/fixture/alpha.git",
            1,
            &config,
        );
        World(root)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The process's environment as the generator's `_sandbox.world` and
/// `gen_store_path._neutral_git` leave it.
fn environment(root: &Path) -> Environment {
    let mut env = Environment::of_process();
    env.vars.retain(|(k, _)| {
        let name = to_string(k).unwrap_or_default();
        !["CLAUDE", "BETTERMEMORY_", "GIT_", "XDG_"]
            .iter()
            .any(|p| name.starts_with(p))
            && name != "HOME"
    });
    let at = |rel: &str| root.join(rel).to_str().unwrap().to_owned();
    for (name, value) in [
        ("HOME", at("home")),
        ("XDG_CONFIG_HOME", at("home/.config")),
        ("XDG_STATE_HOME", at("home/.local/state")),
        ("BETTERMEMORY_DIR", at("mem")),
        ("BETTERMEMORY_KEYS_DIR", at("keys")),
        ("BETTERMEMORY_STATE_DIR", at("state")),
        ("GIT_CONFIG_GLOBAL", at("gitconfig-empty")),
        ("GIT_CONFIG_NOSYSTEM", "1".to_owned()),
        ("GIT_TERMINAL_PROMPT", "0".to_owned()),
    ] {
        env.vars.push((cps(name), cps(&value)));
    }
    env
}

fn config_text(case: &Value) -> String {
    let mut text = String::new();
    for (section, keys) in case["config"].as_object().unwrap() {
        text.push_str(&format!("[{section}]\n"));
        for (key, value) in keys.as_object().unwrap() {
            text.push_str(&format!("{key} = {value}\n"));
        }
    }
    text
}

fn text_value(value: Option<&PyStr>) -> PyValue {
    value.map_or(PyValue::None, |s| PyValue::Str(s.clone()))
}

/// The origin and the home a seed marked `here` is written with.
fn here(deps: &Deps, tools: &LiveTools, published: &Published) -> Result<(PyValue, Home), Failure> {
    let call = Call {
        deps,
        tools,
        published,
    };
    let origin = call.capture_origin()?;
    let mut resolved = call.resolve_caller(&origin)?;
    let home = resolved
        .caller
        .home()
        .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))?;
    Ok((
        origin_to_dict(Some(&origin.origin)).unwrap().unwrap(),
        Home {
            project: PyValue::Str(home.project),
            checkout: text_value(home.checkout.as_ref()),
            rule: PyValue::Str(home.rule),
        },
    ))
}

/// The generator's `_journaled`: an episode of another session.
fn journal(tools: &LiveTools, given: &Value) {
    let of = |name: &str| given.get(name).map_or(PyValue::None, py);
    let now = given.get("now").map(|text| {
        let text = cps(text.as_str().unwrap());
        DateTime::from_isoformat(&text).unwrap()
    });
    let session = of("session");
    let done = tools.with_deps(|deps, published| {
        let (origin, home) = here(deps, tools, published)?;
        let args = EpisodeArgs {
            session_id: session.clone(),
            body: of("body"),
            scopes: of("scopes"),
            takeaway: of("takeaway"),
            swarm_id: of("swarm_id"),
            origin: origin.clone(),
        };
        let written = deps.store.binding.with_owner(|store, clock, _| {
            if args.body == PyValue::None {
                store.write_floor(&session, &origin, now, Some(&home), clock)
            } else {
                store.write_episode(&args, now, Some(&home), clock)
            }
        });
        written.map_err(|e: WriteError| Failure::Other(cps(&format!("{e:?}"))))
    });
    done.expect("an episode is written");
}

fn seed(tools: &LiveTools, given: &Value, ids: &[String]) -> String {
    let given = filled(given, ids, &Last::new());
    let of = |name: &str| given.get(name).map(py);
    let links: Vec<Value> = given["links"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| json!({"type": l[0], "target_id": l[1]}))
        .collect();
    let links = (!links.is_empty()).then(|| py(&json!(links)));
    let (content, scopes) = (of("content").unwrap(), of("scopes").unwrap());
    let (category, claims) = (of("category"), of("claims"));
    let written = tools.with_deps(|deps, published| {
        let placed = match given.get("here") {
            Some(_) => Some(here(deps, tools, published)?),
            None => None,
        };
        let args = WriteArgs {
            content: &content,
            scopes: &scopes,
            confidence: None,
            source: None,
            origin: placed.as_ref().map(|p| &p.0),
            category: category.as_ref(),
            claims: claims.as_ref(),
            links: links.as_ref(),
            actor: None,
            session: None,
            home: placed.as_ref().map(|p| &p.1),
            standing: None,
        };
        deps.store
            .binding
            .in_transaction::<_, RecordWriteError>(
                |tx| tx.write(args),
                |store, provider| store.write(provider, args).map(|d| (d.value, d.committed)),
            )
            .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
    });
    let (memory, _) = written.expect("a seed is written");
    to_string(&memory.fields.id).unwrap()
}

fn log_rows(tools: &LiveTools) -> Vec<(i64, String, String)> {
    tools
        .with_deps(|deps, _| {
            Ok(deps.store.binding.with_connection(|c| {
                c.prepare("SELECT seq, kind, payload FROM log ORDER BY seq")
                    .unwrap()
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            }))
        })
        .unwrap()
}

/// Where two texts part, with some of what precedes and follows.
fn apart(got: &str, want: &str) -> String {
    let (got, want): (Vec<char>, Vec<char>) = (got.chars().collect(), want.chars().collect());
    let at = got.iter().zip(&want).take_while(|(g, w)| g == w).count();
    let part =
        |of: &[char]| -> String { of.iter().skip(at.saturating_sub(120)).take(420).collect() };
    format!("  got  {}\n  want {}", part(&got), part(&want))
}

/// The differences of one case, as text.
fn run(case: &Value) -> Vec<String> {
    let name = case["case"].as_str().unwrap();
    let world = World::new(name);
    let root = &world.0;
    std::env::set_current_dir(root.join(case["where"].as_str().unwrap())).unwrap();
    let mut names = Names::new(root);
    let (store_path, keys_dir) = (root.join("mem").join("store"), root.join("keys"));
    let mut provider = System {
        engine_version: VERSION.to_owned(),
    };
    drop(create(&store_path, &keys_dir, &mut provider).expect("a new store"));
    let mut guards = Guards::default();
    let mut data = toml::loads(&config_text(case)).expect("the case's settings");
    let config = config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards))
        .expect("a config");
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = Arc::clone(&lines);
    let log: LogLines = Arc::new(move |logger, line| {
        let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
        kept.lock().unwrap().push(line);
    });
    let state = root.join("state");
    let tools = LiveTools::open(Setup {
        config,
        store_path,
        keys_dir,
        version: VERSION.to_owned(),
        sessions: Arc::new(Arc::new(SessionState::new(&mut SystemEffects))),
        host: Host::new(
            environment(root),
            Some(cps(state.to_str().unwrap())),
            Arc::clone(&log),
        ),
        lines: log,
    })
    .expect("the tools open");
    let first = log_rows(&tools).last().map_or(0, |r| r.0);
    let mut connection = Connection {
        initialized: true,
        ..Connection::default()
    };
    connection.client_params = Some(PyValue::Dict(vec![]));
    let kernel = Kernel {
        params: &SdkParams,
        arguments: &ToolArguments,
        tools: &tools,
        version: VERSION,
    };
    let mut wrong = Vec::new();
    let mut ids = Vec::new();
    let mut last = Last::new();
    for (n, step) in case["steps"].as_array().unwrap().iter().enumerate() {
        if let Some(given) = step.get("seed") {
            ids.push(seed(&tools, given, &ids));
            continue;
        }
        if let Some(given) = step.get("event") {
            let PyValue::Dict(ref row) = py(&filled(&given["fields"], &ids, &Last::new())) else {
                panic!("an event's fields");
            };
            let kind = given["kind"].as_str().unwrap();
            tools
                .with_deps(|deps, _| {
                    deps.recorder
                        .with_log(|log| log.record(kind, row.clone()))
                        .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
                })
                .expect("an event is recorded");
            continue;
        }
        if let Some(given) = step.get("control") {
            let PyValue::Dict(ref row) = py(&given["fields"]) else {
                panic!("a row's fields");
            };
            let kind = cps(given["kind"].as_str().unwrap());
            tools
                .with_deps(|deps, _| {
                    deps.store
                        .binding
                        .with_owner(|store, clock, _| {
                            store.record_membership(clock, &kind, row, None)
                        })
                        .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
                })
                .expect("a membership row is recorded");
            continue;
        }
        if let Some(given) = step.get("capture") {
            let PyValue::Dict(ref row) = py(&filled(&given["fields"], &ids, &Last::new())) else {
                panic!("a row's fields");
            };
            let kind = cps(given["kind"].as_str().unwrap());
            let ts = given["ts"].as_str().map(cps);
            tools
                .with_deps(|deps, _| {
                    deps.store
                        .binding
                        .with_events(|tx| {
                            record_capture(tx, &kind, row, None, ts.as_deref(), None)
                                .map_err(|e| format!("{e:?}"))
                        })
                        .map_err(|e| Failure::Other(cps(&e)))
                })
                .expect("a capture row is recorded");
            continue;
        }
        if let Some(given) = step.get("journal") {
            journal(&tools, given);
            continue;
        }
        if let Some(gone) = step.get("gone") {
            std::fs::remove_dir_all(root.join(gone.as_str().unwrap())).unwrap();
            continue;
        }
        if let Some(path) = step.get("delete") {
            let here = std::env::current_dir().unwrap();
            std::fs::remove_file(here.join(path.as_str().unwrap())).unwrap();
            continue;
        }
        if let Some(to) = step.get("stand") {
            let at = root.join(to["at"].as_str().unwrap());
            if let Some(url) = to["url"].as_str() {
                let (config, stamp) = (root.join("gitconfig-empty"), "2099-01-01T00:00:00Z");
                let from = format!("file://{}", root.join("alpha").display());
                let into = at.to_str().unwrap();
                git(root, &["clone", "-q", &from, into], stamp, &config);
                git(&at, &["remote", "set-url", "origin", url], stamp, &config);
            }
            std::env::set_current_dir(&at).unwrap();
            continue;
        }
        if let Some(change) = step.get("commit") {
            let path = change["path"].as_str().unwrap();
            let here = std::env::current_dir().unwrap();
            std::fs::write(here.join(path), change["text"].as_str().unwrap()).unwrap();
            let config = root.join("gitconfig-empty");
            let stamp = "2099-01-01T00:00:00Z";
            git(&here, &["add", "-A"], stamp, &config);
            let message = format!("change {path}");
            git(&here, &["commit", "-q", "-m", &message], stamp, &config);
            continue;
        }
        let params = PyValue::Dict(vec![
            (PyValue::str("name"), py(&step["call"])),
            (
                PyValue::str("arguments"),
                arguments(py(&step["arguments"]), &ids, &last),
            ),
        ]);
        let mut caller = Published::default();
        caller.bind(
            Some(&Request {
                client_info: Some((Some(cps("fixture")), Some(cps("0")))),
                request_id: Some(cps(&(n + 2).to_string())),
                ..Request::default()
            }),
            &mut |_| None,
            &mut || Some(cps(std::env::current_dir().unwrap().to_str().unwrap())),
        );
        let _published = publish(&caller);
        let reply = ready(kernel.request(
            &mut connection,
            &mut NoMiddleware,
            &cps("tools/call"),
            Some(&params),
        ));
        let value = match reply {
            Reply::Result(value) => value,
            other => panic!("{name} {n}: {other:?}"),
        };
        let text = to_string(&dumps(&value, DumpOptions::DEFAULT).unwrap()).unwrap();
        for (name, before) in LAST {
            if let Some((_, rest)) = text.split_once(before) {
                last.insert(name, rest.split('"').next().unwrap().to_owned());
            }
        }
        let (got, want) = (names.write(&text), step["reply"].as_str().unwrap());
        if got != want {
            wrong.push(format!(
                "{name} step {n} {} {}\n{}",
                step["call"],
                step["arguments"],
                apart(&got, want)
            ));
        }
    }
    let got: Vec<Value> = log_rows(&tools)
        .into_iter()
        .filter(|r| r.0 > first)
        .map(|(_, kind, payload)| json!([kind, names.write(&payload)]))
        .collect();
    let want = case["log"].as_array().unwrap();
    for i in 0..got.len().max(want.len()) {
        let (g, w) = (got.get(i), want.get(i));
        if g != w {
            let text = |v: Option<&Value>| v.map_or("no row".to_owned(), Value::to_string);
            wrong.push(format!("{name} log row {i}\n{}", apart(&text(g), &text(w))));
            break;
        }
    }
    let lines = lines.lock().unwrap();
    if !lines.is_empty() && !wrong.is_empty() {
        wrong.push(format!("{name} logged {lines:#?}"));
    }
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    wrong
}

#[test]
fn every_case_answers_and_logs_as_the_reference() {
    let ledger = Ledger::new("golden_live_tools", FILE);
    let mut total = 0;
    let only = std::env::var("LIVE_CASE").ok();
    let rows = jsonl(FILE);
    let mut wrong = Vec::new();
    for case in rows.iter().filter(|r| r["kind"] == "case") {
        let name = case["case"].as_str().unwrap();
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        wrong.extend(run(case));
        // Each step, and the log.
        total += case["steps"].as_array().unwrap().len() + 1;
    }
    ledger.settle(total, &wrong);
}
