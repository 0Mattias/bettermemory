//! `hook_brief.jsonl` against `recall_hook::session_brief` past the
//! caller's resolution (`brief_hook`): each case's store made anew in the
//! generator's sandbox, its orphan and its seeds written first, the
//! process standing where the case stood, each call through the body the
//! daemon binds. A reply is the reference's, value for value (an event id
//! as `<ulid>`, a signal's `opened_at` as `<time>`); a call the reference took on to `_select_brief` raises
//! `NotImplementedError` naming it; the event rows each call recorded are
//! the reference's, row for row; and the lines warned are the
//! reference's. One test, since a case sets the process's working
//! directory.

#![cfg(unix)]

mod common;
mod hook_recall_support;

use bettermemory_core::daemon_hooks::{hook_response, BriefArgs};
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall_hook::session_brief;
use bettermemory_core::store::create::system_now;
use bettermemory_core::store::event_reads::iter_events;
use bettermemory_core::store::writers::{RecordWriteError, WriteArgs};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use common::{assert_count, jsonl};
use hook_recall_support::{open, Opened, World};
use serde_json::{json, Value};

const FILE: &str = "hook_brief.jsonl";
const ORPHAN: &str = "memory.sqlite.orphaned-20260101T000000Z.sqlite";

fn json_of(v: &PyValue) -> String {
    to_string(&dumps(v, DumpOptions::DEFAULT).expect("a value dumps")).unwrap()
}

/// Each run of 26 ULID characters standing as a word written `<ulid>`.
pub fn ulids_out(text: &str) -> String {
    let ulid = |c: char| c.is_ascii_digit() || (c.is_ascii_uppercase() && !"ILOU".contains(c));
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let run = chars[i..].iter().take_while(|c| ulid(**c)).count();
        let before = i > 0 && word(chars[i - 1]);
        let after = chars.get(i + run).is_some_and(|c| word(*c));
        if run == 26 && !before && !after {
            out.push_str("<ulid>");
            i += run;
        } else if run > 0 {
            out.extend(&chars[i..i + run]);
            i += run;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn rooted(text: &str, root: &str) -> Value {
    serde_json::from_str(&ulids_out(&text.replace(root, "<root>"))).unwrap()
}

fn events(opened: &Opened) -> Vec<PyValue> {
    opened
        .tools
        .with_deps(|deps, _| {
            Ok(deps
                .store
                .binding
                .with_connection(|c| iter_events(c, 0).items))
        })
        .unwrap()
}

fn seed(opened: &Opened, given: &Value) {
    let py = |v: &Value| bettermemory_core::json::loads(&cps(&v.to_string())).unwrap();
    let (content, scopes) = (py(&given["content"]), py(&given["scopes"]));
    let written = opened.tools.with_deps(|deps, _| {
        let args = WriteArgs {
            content: &content,
            scopes: &scopes,
            confidence: None,
            source: None,
            origin: None,
            category: None,
            claims: None,
            links: None,
            actor: None,
            session: None,
            home: None,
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
    written.expect("a seed is written");
}

fn text(call: &Value, name: &str) -> Option<PyStr> {
    call.get(name).and_then(Value::as_str).map(cps)
}

/// The differences of one case.
fn run(case: &Value) -> Vec<String> {
    let name = case["case"].as_str().unwrap();
    let world = World::new(&format!("brief-{name}"));
    let root = world.text();
    std::env::set_current_dir(world.0.join(case["where"].as_str().unwrap())).unwrap();
    if case["orphan"].as_bool().unwrap() {
        let folder = world.0.join("mem").join("store");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(ORPHAN), b"saved").unwrap();
    }
    let opened = open(&world, &case["config"]);
    for given in case["seeds"].as_array().unwrap() {
        seed(&opened, given);
    }
    let mut wrong = Vec::new();
    for (n, given) in case["calls"].as_array().unwrap().iter().enumerate() {
        let transcript = given["transcript"].as_str().map(|t| format!("{root}/{t}"));
        if let Some(path) = &transcript {
            let row = json!({
                "type": "system",
                "subtype": "compact_boundary",
                "uuid": given["marker"],
                "timestamp": system_now().isoformat_utc(),
            });
            std::fs::write(path, format!("{row}\n")).unwrap();
        }
        let before = events(&opened).len();
        let log = |logger: &str, line: &[u32]| {
            let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
            opened.lines.lock().unwrap().push(line);
        };
        let args = BriefArgs {
            session_id: text(given, "session_id").unwrap(),
            source: text(given, "source"),
            harness: text(given, "harness"),
            transcript_path: transcript.as_deref().map(cps),
            agent_id: text(given, "agent_id"),
            agent_type: text(given, "agent_type"),
            cwd: given["cwd"].as_str().map(|c| cps(&format!("{root}/{c}"))),
            posted: PyValue::Dict(Vec::new()),
        };
        let got = session_brief(&opened.tools, &opened.heard, &log, &args);
        match (&got, given.get("past")) {
            (Ok(result), None) => {
                let mut reply = rooted(&json_of(&hook_response(result)), &root);
                let shown = json_of(&hook_response(result));
                let held = to_string(&result.stdout)
                    .unwrap()
                    .matches(root.as_str())
                    .count();
                let chars = reply["chars"].as_u64().unwrap() as usize;
                reply["chars"] = json!(chars - held * (root.chars().count() - "<root>".len()));
                if reply != given["reply"] {
                    wrong.push(format!("{name}[{n}]: reply {shown} != {}", given["reply"]));
                }
            }
            (Err(e), Some(step)) => {
                let message = to_string(&e.message).unwrap_or_default();
                if e.class != "NotImplementedError" || !message.contains(step.as_str().unwrap()) {
                    wrong.push(format!("{name}[{n}]: raised {e:?}, not past {step}"));
                }
            }
            (got, past) => wrong.push(format!("{name}[{n}]: got {got:?} where past is {past:?}")),
        }
        let rows: Vec<Value> = events(&opened)[before..]
            .iter()
            .map(|e| {
                let mut row = rooted(&json_of(e), &root);
                let fields = row.as_object_mut().unwrap();
                fields.remove("ts");
                if let Some(at) = fields.get_mut("opened_at") {
                    *at = json!("<time>");
                }
                row
            })
            .collect();
        if json!(rows) != given["rows"] {
            wrong.push(format!(
                "{name}[{n}]: rows {} != {}",
                json!(rows),
                given["rows"]
            ));
        }
    }
    let lines: Vec<String> = opened
        .lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| {
            l.strip_prefix("bettermemory.recall: ")
                .map(|l| l.replace(&root, "<root>"))
        })
        .collect();
    if json!(lines) != case["logs"] {
        wrong.push(format!("{name}: logs {lines:?} != {}", case["logs"]));
    }
    drop(opened);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    wrong
}

#[test]
fn every_case_answers_as_the_reference() {
    let rows = jsonl(FILE);
    let cases: Vec<&Value> = rows.iter().skip(1).collect();
    assert_eq!(rows[0]["rows"].as_u64().unwrap() as usize, cases.len());
    let mut wrong = Vec::new();
    let mut checked = 0;
    for case in &cases {
        wrong.extend(run(case));
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_count(FILE, checked, cases.len());
}
