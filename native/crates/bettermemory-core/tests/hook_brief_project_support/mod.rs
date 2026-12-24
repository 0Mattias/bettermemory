//! What the POSIX tests of the brief of a caller in a project share: the
//! seeds written as `gen_hook_brief_project._seeded` writes them (origin,
//! home, category, source, age, times said, standing answer, links), the
//! `outside_input` rows, the log rows and the pending conflict pairs of a
//! case, one call through the body the daemon binds, and the log rows of
//! the brief's kinds a call wrote.

#![allow(dead_code)]

use std::rc::Rc;

use bettermemory_core::brief_hook::HookLog;
use bettermemory_core::daemon_hooks::BriefArgs;
use bettermemory_core::identity::Published;
use bettermemory_core::live::{Call, Deps, LiveTools};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::choose::HookResult;
use bettermemory_core::recall_hook::session_brief;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_settle::{Recorder, RecorderSpec};
use bettermemory_core::records::Memory;
use bettermemory_core::response_write::origin_to_dict;
use bettermemory_core::store::home::{Answer, Home};
use bettermemory_core::store::write::WriteError;
use bettermemory_core::store::writers::{Put, RecordWriteError, WriteArgs};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::Value;

use super::hook_recall_support::{Opened, World};

/// `gen_hook_brief_project._KINDS`.
pub const KINDS: [&str; 5] = [
    "session_brief",
    "recall_suppressed",
    "segment_opened",
    "use",
    "unused",
];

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
    let text = |v: Option<&PyStr>| v.map_or(PyValue::None, |s| PyValue::Str(s.clone()));
    Ok((
        origin_to_dict(Some(&origin.origin)).unwrap().unwrap(),
        Home {
            project: PyValue::Str(home.project),
            checkout: text(home.checkout.as_ref()),
            rule: PyValue::Str(home.rule),
        },
    ))
}

fn strs(items: &Value) -> PyValue {
    PyValue::List(
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|s| PyValue::str(s.as_str().unwrap()))
            .collect(),
    )
}

/// `_seeded`: the seed written from its folder; its id. `ids` are the
/// seeds written before it, which its links name by number.
pub fn seed(world: &World, tools: &LiveTools, given: &Value, ids: &[String]) -> String {
    std::env::set_current_dir(world.0.join(given["at"].as_str().unwrap())).unwrap();
    let content = PyValue::str(given["content"].as_str().unwrap());
    let scopes = strs(&given["scopes"]);
    let category = given["category"].as_str().map(PyValue::str);
    let source = given["source"].as_str().map(PyValue::str);
    let again = given.get("days").is_some() || given.get("said").is_some();
    let standing = given["standing"].as_f64().map(|p| Answer {
        probability: PyValue::Float(p),
        source: PyValue::str("review"),
        answered_by: PyValue::str("fixture"),
    });
    let links = PyValue::List(
        given
            .get("links")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|l| {
                PyValue::Dict(vec![
                    (PyValue::str("type"), PyValue::str(l[0].as_str().unwrap())),
                    (
                        PyValue::str("target_id"),
                        PyValue::str(&ids[l[1].as_u64().unwrap() as usize]),
                    ),
                ])
            })
            .collect(),
    );
    let written = tools.with_deps(|deps, published| {
        let placed = here(deps, tools, published)?;
        let args = WriteArgs {
            content: &content,
            scopes: &scopes,
            confidence: None,
            source: source.as_ref(),
            origin: Some(&placed.0),
            category: category.as_ref(),
            claims: None,
            links: Some(&links),
            actor: None,
            session: None,
            home: Some(&placed.1),
            standing: standing.as_ref().filter(|_| !again),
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
    if again {
        put_again(tools, given, memory.clone(), standing.as_ref());
    }
    to_string(&memory.fields.id).unwrap()
}

/// The seed put again with its age and the times the user said it, then
/// its answer.
fn put_again(tools: &LiveTools, given: &Value, mut memory: Memory, standing: Option<&Answer>) {
    let days = given["days"].as_i64().unwrap_or(0);
    let at = bettermemory_core::live::host::now()
        .minus_micros(i128::from(days) * 86_400_000_000)
        .unwrap();
    memory.fields.created = at;
    memory.fields.updated = at;
    if let Some(said) = given["said"].as_i64().filter(|said| *said > 1) {
        memory.corroborations = (said - 1).to_string();
        memory.last_corroborated = Some(at);
    }
    let id = to_string(&memory.fields.id).unwrap();
    let raised = |e: String| Failure::Other(cps(&e));
    tools
        .with_deps(|deps, _| {
            deps.store
                .binding
                .in_transaction::<_, RecordWriteError>(
                    |tx| tx.put_memory(&memory, Put::default()),
                    |store, provider| {
                        store
                            .put_memory(provider, &memory, Put::default())
                            .map(|d| (d.value, d.committed))
                    },
                )
                .map_err(|e| raised(format!("{e:?}")))?;
            let Some(answer) = standing else {
                return Ok(());
            };
            deps.store
                .binding
                .in_transaction::<_, WriteError>(
                    |tx| tx.put_standing(&id, answer, None).map(|_| ()),
                    |store, provider| {
                        store
                            .put_standing(&id, answer, None, provider)
                            .map(|(_, c)| ((), c))
                    },
                )
                .map(|_| ())
                .map_err(|e| raised(format!("{e:?}")))
        })
        .expect("the seed is put again");
}

/// The `outside_input` row of `id` (door `commit`, session `seed`).
pub fn outside(tools: &LiveTools, id: &str) {
    let fields = vec![
        (PyValue::str("id"), PyValue::str(id)),
        (PyValue::str("door"), PyValue::str("commit")),
        (
            PyValue::str("tools"),
            PyValue::List(vec![PyValue::str("WebFetch")]),
        ),
    ];
    log_row(tools, "outside_input", fields);
}

/// A case's event `[kind, n, fields]` over the seeds' ids (session `seed`).
pub fn event(tools: &LiveTools, given: &Value, ids: &[String]) {
    let kind = given[0].as_str().unwrap();
    let id = PyValue::str(&ids[given[1].as_u64().unwrap() as usize]);
    let mut fields = vec![if kind == "show" {
        (PyValue::str("id"), id)
    } else {
        (PyValue::str("ids"), PyValue::List(vec![id]))
    }];
    for (key, value) in given[2].as_object().unwrap() {
        let value = match value {
            Value::Bool(b) => PyValue::Bool(*b),
            other => PyValue::str(other.as_str().unwrap()),
        };
        fields.push((PyValue::str(key), value));
    }
    log_row(tools, kind, fields);
}

fn log_row(tools: &LiveTools, kind: &str, fields: Vec<(PyValue, PyValue)>) {
    tools
        .with_deps(|deps, _| {
            let spec = RecorderSpec {
                session_id: &cps("seed"),
                enabled: true,
                worktree_root: None,
                triggered_from: &[],
            };
            let mut log = HookLog::new(&deps.recorder, &spec, &Rc::new(Published::default()));
            log.try_record(kind, fields)
                .map_err(|e| Failure::Other(e.message))
        })
        .expect("the row is written");
}

/// The pending pair `pair` of `a` and `b`, as the generator puts it.
pub fn conflict(tools: &LiveTools, pair: &str, a: &str, b: &str) {
    let s = PyValue::str;
    let record = PyValue::Dict(vec![
        (s("id"), s(pair)),
        (s("a_id"), s(a)),
        (s("b_id"), s(b)),
        (s("summary_a"), s("a")),
        (s("summary_b"), s("b")),
        (s("similarity"), PyValue::Float(0.5)),
        (s("method"), s("fixture")),
        (s("detector"), s("fixture")),
        (s("created"), s("2026-01-01T00:00:00Z")),
        (s("status"), s("pending")),
    ]);
    tools
        .with_deps(|deps, _| {
            deps.store
                .binding
                .in_transaction::<_, WriteError>(
                    |tx| tx.put_conflict(&record, None).map(|_| ()),
                    |store, provider| store.put_conflict(&record, None, provider).map(|c| ((), c)),
                )
                .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
        })
        .expect("the pair is put");
}

/// `MAX(seq)` of the log.
pub fn last_seq(tools: &LiveTools) -> i64 {
    tools
        .with_deps(|deps, _| {
            Ok(deps.store.binding.with_connection(|c| {
                c.query_row("SELECT COALESCE(MAX(seq), 0) FROM log", [], |r| r.get(0))
                    .unwrap()
            }))
        })
        .unwrap()
}

/// The rows after `after` of the brief's kinds: `(kind, session, payload)`.
pub fn rows_after(tools: &LiveTools, after: i64) -> Vec<(String, String, String)> {
    let all: Vec<(String, String, String)> = tools
        .with_deps(|deps, _| {
            Ok(deps.store.binding.with_connection(|c| {
                c.prepare("SELECT kind, session, payload FROM log WHERE seq > ? ORDER BY seq")
                    .unwrap()
                    .query_map([after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            }))
        })
        .unwrap();
    all.into_iter()
        .filter(|(k, _, _)| KINDS.contains(&k.as_str()))
        .collect()
}

/// The owner's prompts as the generator writes them: one user row each.
pub fn transcript(world: &World, words: &Value) -> String {
    let path = world.0.join("t.jsonl");
    let mut text = String::new();
    for w in words.as_array().unwrap() {
        let row = serde_json::json!({"type": "user", "message": {"role": "user", "content": w}});
        text.push_str(&format!("{row}\n"));
    }
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn text(call: &Value, name: &str) -> Option<PyStr> {
    call.get(name).and_then(Value::as_str).map(cps)
}

/// One SessionStart of a case through the body the daemon binds, from
/// `alpha`.
pub fn run_brief(
    world: &World,
    opened: &Opened,
    call: &Value,
    transcript_path: Option<&str>,
) -> Result<HookResult, PyException> {
    let root = world.text();
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let log = |logger: &str, line: &[u32]| {
        let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
        opened.lines.lock().unwrap().push(line);
    };
    let args = BriefArgs {
        session_id: text(call, "session_id").unwrap(),
        source: text(call, "source"),
        harness: text(call, "harness"),
        transcript_path: transcript_path.map(cps),
        agent_id: text(call, "agent_id"),
        agent_type: text(call, "agent_type"),
        cwd: call["cwd"].as_str().map(|c| cps(&format!("{root}/{c}"))),
        posted: PyValue::Dict(Vec::new()),
    };
    session_brief(&opened.tools, &opened.heard, &log, &args)
}
