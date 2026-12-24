//! What the POSIX tests of `rule_check_hook` share: the recall hooks'
//! sandbox (`hook_recall_support`), the seeds written with the store's
//! writer as `Store.write` writes them (a seed's `provenance` then put
//! as `Store.put_memory` puts it), the outside-input rows, and a
//! call through the body the daemon binds.

#![allow(dead_code)]

use std::path::PathBuf;

use bettermemory_core::daemon_hooks::{cwd_of, posted, RuleArgs};
use bettermemory_core::identity::Published;
use bettermemory_core::json::loads;
use bettermemory_core::live::{Call, Deps, LiveTools};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::response_write::origin_to_dict;
use bettermemory_core::rule_check::StdLedger;
use bettermemory_core::rule_check_hook::{pre_tool_check, Sides};
use bettermemory_core::rule_line::line_sha;
use bettermemory_core::store::home::Home;
use bettermemory_core::store::writers::{Put, RecordWriteError, WriteArgs};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use serde_json::{json, Value};

use crate::hook_recall_support::Opened;

pub fn py(value: &Value) -> PyValue {
    loads(&cps(&value.to_string())).expect("JSON loads")
}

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
    let text = |v: Option<&Vec<u32>>| v.map_or(PyValue::None, |s| PyValue::Str(s.clone()));
    Ok((
        origin_to_dict(Some(&origin.origin)).unwrap().unwrap(),
        Home {
            project: PyValue::Str(home.project),
            checkout: text(home.checkout.as_ref()),
            rule: PyValue::Str(home.rule),
        },
    ))
}

/// `Store.write(**seed)`: the id written.
pub fn seed(tools: &LiveTools, given: &Value, ids: &[String]) -> String {
    let content = py(&given["content"]);
    let scopes = py(&given["scopes"]);
    let category = given.get("category").map(py);
    let links: Vec<Value> = given["links"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| json!({"type": l[0], "target_id": ids[l[1].as_u64().unwrap() as usize]}))
        .collect();
    let links = (!links.is_empty()).then(|| py(&json!(links)));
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
            claims: None,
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
    if let Some(label) = given.get("provenance") {
        let label = py(label);
        let put = Put {
            provenance: Some(&label),
            ..Put::default()
        };
        tools
            .with_deps(|deps, _| {
                deps.store
                    .binding
                    .in_transaction::<_, RecordWriteError>(
                        |tx| tx.put_memory(&memory, put),
                        |store, provider| {
                            store
                                .put_memory(provider, &memory, put)
                                .map(|d| (d.value, d.committed))
                        },
                    )
                    .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
            })
            .expect("a seed's label is put");
    }
    std::thread::sleep(std::time::Duration::from_millis(3));
    to_string(&memory.fields.id).unwrap()
}

/// One outside-input row: `[seed index, kind, tools, owner lines typed]`.
pub fn outside(tools: &LiveTools, row: &Value, ids: &[String]) {
    let id = PyValue::str(&ids[row[0].as_u64().unwrap() as usize]);
    let kind = row[1].as_str().unwrap();
    let mut fields = vec![("id", id)];
    if kind == "outside_input" {
        let shas: Vec<Value> = row[3]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| json!(to_string(&line_sha(&cps(t.as_str().unwrap())).unwrap()).unwrap()))
            .collect();
        fields.push(("door", PyValue::str("write")));
        fields.push(("tools", py(&row[2])));
        fields.push(("owner_lines", py(&json!(shas))));
    }
    let done = tools.with_deps(|deps, published| {
        Call {
            deps,
            tools,
            published,
        }
        .record(kind, fields.clone())
    });
    done.expect("an outside row is recorded");
}

/// The payload of a call, as the route reads it: its `<root>` and `cwd`
/// under the sandbox, `posted` the probe of the folder it names.
pub fn payload(call: &Value, root: &str) -> PyValue {
    let mut given = call.clone();
    let map = given.as_object_mut().unwrap();
    for key in ["posted", "reply", "ledger"] {
        map.remove(key);
    }
    if let Some(Value::String(cwd)) = map.get("cwd") {
        let cwd = format!("{root}/{cwd}");
        map.insert("cwd".to_owned(), json!(cwd));
    }
    let text = serde_json::to_string(&given)
        .unwrap()
        .replace("<root>", root);
    let mut value = py(&serde_json::from_str(&text).unwrap());
    if call.get("posted").is_some() {
        let more = crate::hook_recall_support::posted_of(call, root);
        if let (PyValue::Dict(items), PyValue::Dict(extra)) = (&mut value, &more) {
            items.extend(extra.iter().cloned());
        }
    }
    value
}

fn no_home(_: &[u32]) -> UserHome {
    UserHome::Unknown
}

/// The route's arguments of `payload`, through the body the daemon binds,
/// with the ledger under `temp`.
pub fn call(opened: &Opened, payload: PyValue, temp: PathBuf) -> Result<PyValue, PyException> {
    let args = RuleArgs {
        session_id: payload.get("session_id").cloned().unwrap_or(PyValue::None),
        cwd: cwd_of(&payload),
        posted: posted(&payload),
        payload,
    };
    let log = |logger: &str, line: &[u32]| {
        let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
        opened.lines.lock().unwrap().push(line);
    };
    let ledger = StdLedger { temp: Some(temp) };
    let sides = Sides {
        lookup: &no_home,
        ledger: &ledger,
    };
    pre_tool_check(&opened.tools, &opened.heard, &log, &args, &sides)
}
