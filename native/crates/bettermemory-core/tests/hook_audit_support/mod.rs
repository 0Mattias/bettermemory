//! What the POSIX tests of the Stop audit share: the seeds written as
//! `gen_hook_audit._seeded` writes them, the events recorded through the
//! tools' recorder, the transcripts as JSON lines, a call through the
//! body the daemon binds over one `RecallState`, the rows of the audit's
//! kinds a call wrote, and the generator's placeholders (`_Names`).

#![allow(dead_code)]

use bettermemory_core::daemon_hooks::AuditArgs;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::identity::Published;
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::live::{Call, Deps, LiveTools};
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_state::RecallState;
use bettermemory_core::response_write::origin_to_dict;
use bettermemory_core::stop_live::{audit_transcript_in, AuditLive};
use bettermemory_core::store::home::Home;
use bettermemory_core::store::writers::{RecordWriteError, WriteArgs};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use serde_json::Value;

use super::hook_recall_support::{posted_of, Opened, World};

/// `gen_hook_audit._KINDS`.
pub const KINDS: [&str; 5] = [
    "turn_audited",
    "search_miss",
    "use",
    "review_unanswered",
    "segment_opened",
];

/// `gen_hook_audit._LATER`.
pub const LATER_SECONDS: i128 = 120;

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

/// `_seeded`: the seed written from its folder, with the origin captured
/// there and the caller's home; its id.
pub fn seed(world: &World, tools: &LiveTools, given: &Value) -> String {
    std::env::set_current_dir(world.0.join(given["at"].as_str().unwrap())).unwrap();
    let content = PyValue::str(given["content"].as_str().unwrap());
    let scopes = PyValue::List(
        given["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| PyValue::str(s.as_str().unwrap()))
            .collect(),
    );
    let written = tools.with_deps(|deps, published| {
        let placed = here(deps, tools, published)?;
        let args = WriteArgs {
            content: &content,
            scopes: &scopes,
            confidence: None,
            source: None,
            origin: Some(&placed.0),
            category: None,
            claims: None,
            links: None,
            actor: None,
            session: None,
            home: Some(&placed.1),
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

fn value_of(given: &Value, names: &Names) -> PyValue {
    match given {
        Value::String(s) => PyValue::str(&names.back(s)),
        Value::Array(items) => PyValue::List(items.iter().map(|v| value_of(v, names)).collect()),
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::int(i128::from(n.as_i64().unwrap())),
        Value::Null => PyValue::None,
        Value::Object(_) => panic!("no mapping field"),
    }
}

/// One of the case's `events`, through `Recorder(store=, session_id=,
/// enabled=True, worktree_root=)`.
pub fn record_event(world: &World, tools: &LiveTools, names: &Names, given: &Value) {
    let root = world.0.join(given["at"].as_str().unwrap());
    let fields: Vec<(PyValue, PyValue)> = given["fields"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (PyValue::str(k), value_of(v, names)))
        .collect();
    let kind = given["kind"].as_str().unwrap();
    tools
        .with_deps(|deps, _| {
            let mut recorder = deps.recorder.clone();
            recorder.session_id = cps(given["session"].as_str().unwrap());
            recorder.enabled = true;
            recorder.worktree_root = Some(cps(root.to_str().unwrap()));
            recorder
                .with_log(|log| log.record(kind, fields))
                .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
        })
        .expect("the event is recorded");
}

/// `_transcript`: the rows as JSON lines, each stamped `ago` seconds
/// before `wall`.
pub fn transcript(path: &std::path::Path, rows: &[Value], wall: &DateTime) {
    let mut text = String::new();
    for r in rows {
        let ago = i128::from(r["ago"].as_i64().unwrap());
        let stamp = wall.minus_micros(ago * 1_000_000).unwrap().isoformat_utc();
        let mut row = match (r.get("user"), r.get("assistant")) {
            (Some(user), _) => serde_json::json!({
                "type": "user",
                "message": {"role": "user", "content": user},
                "timestamp": stamp,
            }),
            (None, Some(reply)) => serde_json::json!({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": reply}]},
                "timestamp": stamp,
            }),
            _ => panic!("a row"),
        };
        if let Some(id) = r.get("prompt_id") {
            row["promptId"] = id.clone();
        }
        text.push_str(&row.to_string());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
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

/// The rows after `after`, of the audit's kinds: `(kind, session, payload)`.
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

/// The generator's `_Names`.
pub struct Names {
    root: String,
    ulid: Regex,
    stamp: Regex,
    pub seen: Vec<String>,
}

impl Names {
    pub fn new(root: &str) -> Names {
        Names {
            root: root.to_owned(),
            ulid: Regex::new_str(r"(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z])", 0)
                .unwrap(),
            stamp: Regex::new_str(
                r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?",
                0,
            )
            .unwrap(),
            seen: Vec::new(),
        }
    }

    /// `back`: a field's `<ulid:N>` as the id it names.
    pub fn back(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (n, id) in self.seen.iter().enumerate().rev() {
            out = out.replace(&format!("<ulid:{}>", n + 1), id);
        }
        out
    }

    pub fn text(&mut self, value: &str) -> String {
        let text = cps(&value.replace(&self.root, "<root>"));
        let mut out = PyStr::new();
        let mut at = 0;
        for m in self.ulid.finditer(&text[..], 0, isize::MAX).unwrap() {
            let (a, b) = m.span(0).unwrap();
            let (a, b) = (a as usize, b as usize);
            out.extend_from_slice(&text[at..a]);
            at = b;
            let found = to_string(&text[a..b]).unwrap();
            let n = self
                .seen
                .iter()
                .position(|s| *s == found)
                .unwrap_or_else(|| {
                    self.seen.push(found);
                    self.seen.len() - 1
                });
            out.extend(cps(&format!("<ulid:{}>", n + 1)));
        }
        out.extend_from_slice(&text[at..]);
        let mut done = PyStr::new();
        let mut at = 0;
        for m in self.stamp.finditer(&out[..], 0, isize::MAX).unwrap() {
            let (a, b) = m.span(0).unwrap();
            done.extend_from_slice(&out[at..a as usize]);
            done.extend(cps("<stamp>"));
            at = b as usize;
        }
        done.extend_from_slice(&out[at..]);
        to_string(&done).unwrap()
    }

    /// `walk` over a value in its own key order, as JSON.
    pub fn walk(&mut self, value: &PyValue) -> Value {
        match value {
            PyValue::Str(s) => Value::String(self.text(&to_string(s).unwrap())),
            PyValue::List(items) | PyValue::Tuple(items) => {
                Value::Array(items.iter().map(|v| self.walk(v)).collect())
            }
            PyValue::Dict(items) => {
                let mut map = serde_json::Map::new();
                for (k, v) in items {
                    let PyValue::Str(k) = k else { panic!("a key") };
                    let k = self.text(&to_string(k).unwrap());
                    let v = self.walk(v);
                    map.insert(k, v);
                }
                Value::Object(map)
            }
            other => {
                let text = dumps(other, DumpOptions::DEFAULT).unwrap();
                serde_json::from_str(&to_string(&text).unwrap()).unwrap()
            }
        }
    }
}

/// One call of a case: what the body answered, with the generator's
/// placeholders, and the rows it wrote.
pub struct Called {
    pub got: Result<Option<PyValue>, PyException>,
    pub reply: Option<Value>,
    pub rows: Vec<Value>,
}

fn text_of(call: &Value, name: &str) -> Option<PyStr> {
    call.get(name).and_then(Value::as_str).map(cps)
}

/// The clock of every call: the wall clock plus `LATER_SECONDS`.
pub fn later() -> DateTime {
    bettermemory_core::live::host::now()
        .minus_micros(-LATER_SECONDS * 1_000_000)
        .unwrap()
}

/// The arguments the Stop route builds for `call`.
pub fn args_of(call: &Value, root: &str) -> AuditArgs {
    AuditArgs {
        transcript_path: cps(&format!(
            "{root}/{}.jsonl",
            call["transcript"].as_str().unwrap()
        )),
        session_id: text_of(call, "session_id").unwrap(),
        cwd: Some(cps(&format!("{root}/{}", call["cwd"].as_str().unwrap()))),
        dry_run: call.get("dry_run") == Some(&Value::Bool(true)),
        assistant_message: text_of(call, "assistant_message"),
        harness: text_of(call, "harness"),
        prompt_id: text_of(call, "prompt_id"),
        posted: posted_of(call, root),
    }
}

/// One call through `audit_transcript_in`, at `now`.
pub fn run_call(
    opened: &Opened,
    state: &RecallState,
    names: &mut Names,
    args: &AuditArgs,
    now: &dyn Fn() -> DateTime,
) -> Called {
    let before = last_seq(&opened.tools);
    let log = |logger: &str, line: &[u32]| {
        let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
        opened.lines.lock().unwrap().push(line);
    };
    let live = AuditLive {
        state,
        account_home: &|_| UserHome::Unknown,
        now,
    };
    let got = audit_transcript_in(&opened.tools, &opened.heard, &live, &log, args);
    let reply = got.as_ref().ok().map(|r| match r {
        Some(dict) => names.walk(dict),
        None => Value::Null,
    });
    let rows = rows_after(&opened.tools, before)
        .into_iter()
        .map(|(kind, session, payload)| {
            let payload = loads(&cps(&payload)).unwrap();
            let session = names.text(&session);
            Value::Array(vec![
                Value::String(kind),
                Value::String(session),
                names.walk(&payload),
            ])
        })
        .collect();
    Called { got, reply, rows }
}

/// A case's logs: the lines `bettermemory.hook` and `bettermemory.recall`
/// warned, placeholders written.
pub fn hook_lines(opened: &Opened, names: &mut Names) -> Vec<String> {
    opened
        .lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("bettermemory.hook: ") || l.starts_with("bettermemory.recall: "))
        .map(|l| names.text(l))
        .collect()
}
