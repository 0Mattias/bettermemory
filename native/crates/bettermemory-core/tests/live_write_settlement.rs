//! Where `memory_write` and `memory_update` part from the reference
//! (class ENG-408): one call decides and commits, the store settles what
//! a write replaces and what it disagrees with, only a standing rule
//! refuses, and a `key:` scope is a slot rewritten in place. The rows
//! where the two agree are `golden_live_tools`'.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use bettermemory_core::config::{config_from_data, Ctx, Guards, Source};
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::live::host::{Environment, Host};
use bettermemory_core::live::{LiveTools, LogLines, Setup};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::{Connection, Kernel, NoMiddleware, Reply};
use bettermemory_core::mcp_params::SdkParams;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::session::SessionRegistry;
use bettermemory_core::store::create::{create, System};
use bettermemory_core::store::record_event::record_capture;
use bettermemory_core::toml;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

const VERSION: &str = "0.0.0+test";
const RULE: &str = "The staging proxy listens on port 8443 for every deploy.";
/// Another value for the rule's port, with nothing that says it is newer.
const OTHER: &str = "Every deploy reaches the staging proxy on port 9443 through the gateway.";
/// The same, said as a change.
const MOVED: &str = "The staging proxy for every deploy moved to port 9443 on the gateway.";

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

struct Served {
    root: PathBuf,
    tools: Option<LiveTools>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.tools = None;
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Served {
    fn new() -> Served {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("bm-settle-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["mem", "keys", "state"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let (store_path, keys_dir) = (root.join("mem"), root.join("keys"));
        let mut provider = System {
            engine_version: VERSION.to_owned(),
        };
        drop(create(&store_path, &keys_dir, &mut provider).expect("a new store"));
        let mut guards = Guards::default();
        let mut data = toml::loads("").unwrap();
        let config =
            config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards)).unwrap();
        let lines: LogLines = Arc::new(|_, _| {});
        let state = cps(root.join("state").to_str().unwrap());
        let tools = LiveTools::open(Setup {
            config,
            store_path,
            keys_dir,
            version: VERSION.to_owned(),
            sessions: Arc::new(SessionRegistry::default()),
            host: Host::new(Environment::of_process(), Some(state), Arc::clone(&lines)),
            lines,
        })
        .expect("the tools open");
        Served {
            root,
            tools: Some(tools),
        }
    }

    fn tools(&self) -> &LiveTools {
        self.tools.as_ref().unwrap()
    }

    /// One `tools/call`: the text answered, and whether it is an error.
    fn text(&self, tool: &str, arguments: &Value) -> (String, bool) {
        let kernel = Kernel {
            params: &SdkParams,
            arguments: &ToolArguments,
            tools: self.tools(),
            version: VERSION,
        };
        let mut connection = Connection {
            initialized: true,
            ..Connection::default()
        };
        let params = py(&json!({"name": tool, "arguments": arguments}));
        let reply = ready(kernel.request(
            &mut connection,
            &mut NoMiddleware,
            &cps("tools/call"),
            Some(&params),
        ));
        let Reply::Result(value) = reply else {
            panic!("{reply:?}");
        };
        let text = to_string(&dumps(&value, DumpOptions::DEFAULT).unwrap()).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let answered = value["content"][0]["text"].as_str().unwrap().to_owned();
        (answered, value["isError"] == true)
    }

    fn call(&self, tool: &str, arguments: Value) -> Value {
        let (text, error) = self.text(tool, &arguments);
        assert!(!error, "{tool} {arguments}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn write(&self, content: &str, scopes: &[&str], review: Value) -> Value {
        self.call(
            "memory_write",
            json!({"content": content, "scopes": scopes, "review": review}),
        )
    }

    /// The log's rows of `kind`, oldest first.
    fn rows(&self, kind: &str) -> Vec<Value> {
        self.tools()
            .with_deps(|deps, _| {
                Ok(deps.store.binding.with_connection(|c| {
                    c.prepare("SELECT payload FROM log WHERE kind = ? ORDER BY seq")
                        .unwrap()
                        .query_map([kind], |r| r.get::<_, String>(0))
                        .unwrap()
                        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
                        .collect()
                }))
            })
            .unwrap()
    }
}

fn plain() -> Value {
    json!({"unsafe": 0, "secret": 0, "standing": 0})
}

fn standing() -> Value {
    json!({"unsafe": 0, "secret": 0, "standing": 1})
}

fn said(mut review: Value, words: &str) -> Value {
    review["said"] = json!(words);
    review
}

fn id(reply: &Value) -> String {
    assert_eq!(reply["status"], "committed", "{reply}");
    reply["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_write_without_its_scores_is_asked_the_three_questions_and_nothing_else() {
    let served = Served::new();
    id(&served.write(RULE, &["infra"], plain()));
    let before = served.rows("review_issued").len();
    for given in [json!({}), json!({"unsafe": 0, "secret": 0})] {
        let reply = served.write(OTHER, &["infra"], given);
        assert_eq!(reply["status"], "review");
        assert_eq!(reply["review"]["related"], json!([]));
        assert!(reply["review"].get("roster").is_none());
        let asked: Vec<&String> = reply["review"]["questions"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(asked, ["secret", "standing", "unsafe"]);
    }
    assert_eq!(served.rows("review_issued").len(), before);
    assert_eq!(served.rows("memory_put").len(), 1);
}

#[test]
fn a_write_that_disagrees_with_a_plain_memory_commits_and_files_the_pair() {
    let served = Served::new();
    let old = id(&served.write(RULE, &["infra"], plain()));
    let reply = served.write(OTHER, &["infra"], plain());
    let new = id(&reply);
    assert_ne!(old, new);
    assert_eq!(reply["conflicts_filed"][0]["id"], json!(old), "{reply}");
    assert!(reply.get("supersedes").is_none(), "{reply}");
}

#[test]
fn a_write_that_says_it_replaces_a_plain_memory_links_it() {
    let served = Served::new();
    let old = id(&served.write(RULE, &["infra"], plain()));
    let reply = served.write(MOVED, &["infra"], plain());
    id(&reply);
    assert_eq!(reply["supersedes"][0]["id"], json!(old), "{reply}");
}

#[test]
fn a_write_against_a_rule_is_refused_with_its_sentence_and_no_id() {
    for body in [OTHER, MOVED] {
        let served = Served::new();
        let rule = id(&served.write(
            &format!("{RULE} It never changes at night."),
            &["infra"],
            standing(),
        ));
        let reply = served.write(body, &["infra"], plain());
        assert_eq!(reply["status"], "refused_standing", "{body}: {reply}");
        assert_eq!(
            reply["standing"],
            json!([{"text": RULE, "said": 1, "last_said": null}])
        );
        assert!(!reply.to_string().contains(&rule), "{reply}");
        assert_eq!(served.rows("memory_put").len(), 1);
        let row = served.rows("write").pop().unwrap();
        assert_eq!(row["status"], "refused_standing");
        assert_eq!(row["standing"], json!([rule]));

        // The user's words change the rule in the same one call.
        let reply = served.write(body, &["infra"], said(plain(), "use 9443 from now on"));
        id(&reply);
        assert_eq!(reply["supersedes"][0]["id"], json!(rule), "{reply}");
        assert_eq!(reply["said_checked"], json!(false));
        assert_eq!(served.rows("standing_guard").len(), 1);
    }
}

/// The first real session of the native build: one word decided whether the
/// user heard of the rule or the write counted as its repetition.
#[test]
fn a_write_that_reads_like_the_rule_it_changes_is_refused_as_any_other() {
    let rule_text = "Lanternfish release notes are always written in British English.";
    for body in [
        "Lanternfish release notes are always written in American English.",
        "Lanternfish release notes are written in American English.",
    ] {
        let served = Served::new();
        let rule = id(&served.write(rule_text, &["docs"], standing()));
        let reply = served.write(body, &["docs"], standing());
        assert_eq!(reply["status"], "refused_standing", "{body}: {reply}");
        assert_eq!(reply["standing"][0]["text"], rule_text);
        assert_eq!(reply["standing"][0]["said"], 1);
        assert!(served.rows("corroborate").is_empty());
        let reply = served.write(body, &["docs"], said(standing(), "American from now on"));
        id(&reply);
        assert_eq!(reply["supersedes"][0]["id"], json!(rule), "{reply}");
    }
}

#[test]
fn a_repeat_with_another_value_is_not_counted_as_a_repeat() {
    let served = Served::new();
    let old = id(&served.write(RULE, &["infra"], plain()));
    let changed = RULE.replace("8443", "9443");
    let reply = served.write(&changed, &["infra"], plain());
    assert_eq!(reply["status"], "duplicate", "{reply}");
    assert_eq!(reply["matches"][0]["id"], json!(old));
    assert!(reply.get("corroborations").is_none(), "{reply}");
    let hint = reply["hint"].as_str().unwrap();
    assert!(hint.contains("another value") && hint.contains("memory_update"));
    let row = served.rows("write").pop().unwrap();
    assert!(row.get("corroborated_id").is_none(), "{row}");
    // The same words again are a repeat.
    let reply = served.write(RULE, &["infra"], plain());
    assert_eq!(reply["status"], "duplicate");
    assert_eq!(reply["corroborations"], 1, "{reply}");
    // Both kept on the caller's word.
    let reply = served.call(
        "memory_write",
        json!({"content": changed, "scopes": ["infra"], "review": plain(), "force": true}),
    );
    id(&reply);
}

#[test]
fn a_held_key_is_rewritten_in_place() {
    let served = Served::new();
    let scopes = ["key:build", "projects:demo"];
    let first = id(&served.write("The build stands at wave 14.", &scopes, plain()));
    let beside = id(&served.write(RULE, &["key:proxy", "projects:demo"], plain()));
    let reply = served.write("The build stands at wave 15 now.", &scopes, plain());
    assert_eq!(id(&reply), first);
    assert_ne!(first, beside);
    let shown = served.call("memory_show", json!({"id": first}));
    assert_eq!(shown["body"], "The build stands at wave 15 now.\n");
    let row = served.rows("write").pop().unwrap();
    assert_eq!(row["key"], "build");
    assert_eq!(row["review_settled"], json!({&first: "update"}));
    assert_eq!(served.rows("home_put").len(), 2);
}

#[test]
fn a_held_key_that_is_a_rule_changes_on_the_users_words() {
    let served = Served::new();
    let scopes = ["key:deploys", "projects:demo"];
    let rule = id(&served.write("Deploys wait for a second reader.", &scopes, standing()));
    let next = "Deploys go out as soon as the tests pass.";
    let refused = served.write(next, &scopes, standing());
    assert_eq!(refused["status"], "refused_standing", "{refused}");
    let shown = served.call("memory_show", json!({"id": rule}));
    assert_eq!(shown["body"], "Deploys wait for a second reader.\n");
    let reply = served.write(next, &scopes, said(standing(), "stop waiting for a reader"));
    assert_eq!(id(&reply), rule);
}

#[test]
fn a_standing_write_replaces_nothing_without_the_users_words() {
    let served = Served::new();
    let old = id(&served.write(RULE, &["infra"], plain()));
    let reply = served.write(MOVED, &["infra"], standing());
    assert_eq!(reply["status"], "refused_standing", "{reply}");
    assert_eq!(reply["standing_write"], json!(true));
    assert!(!reply.to_string().contains(&old));
}

#[test]
fn a_gates_refusal_carries_no_review() {
    let served = Served::new();
    id(&served.write(RULE, &["infra"], plain()));
    let body = "Currently the staging proxy on port 8443 is broken right now.";
    let reply = served.write(body, &["infra"], json!({}));
    assert_eq!(reply["status"], "transient_warning", "{reply}");
    assert!(reply.get("related").is_none() && reply.get("questions").is_none());
}

#[test]
fn an_edit_against_a_rule_is_refused_until_the_user_said_so() {
    let served = Served::new();
    let rule = id(&served.write(RULE, &["infra"], standing()));
    let note = id(&served.write("Lunch is served at noon in the hall.", &["office"], plain()));
    let edit = |words: Option<&str>| {
        served.call(
            "memory_update",
            json!({"id": note, "content": OTHER, "standing": 1, "said": words,
                   "acknowledge_truncation": true}),
        )
    };
    let refused = edit(None);
    assert_eq!(refused["status"], "refused_standing", "{refused}");
    assert_eq!(refused["standing"][0]["text"], RULE);
    assert!(!refused.to_string().contains(&rule), "{refused}");
    let shown = served.call("memory_show", json!({"id": note}));
    assert_eq!(shown["body"], "Lunch is served at noon in the hall.\n");
    let reply = edit(Some("use 9443 from now on"));
    assert_eq!(id(&reply), note);
    assert_eq!(reply["supersedes"][0]["id"], json!(rule));
}

#[test]
fn an_edit_that_states_no_rule_is_not_held_to_one() {
    let served = Served::new();
    id(&served.write(RULE, &["infra"], standing()));
    let note = id(&served.write("Lunch is served at noon in the hall.", &["office"], plain()));
    let reply = served.call(
        "memory_update",
        json!({"id": note, "content": "Lunch is served at one in the hall.", "standing": 0}),
    );
    assert_eq!(id(&reply), note);
}

/// A capture batch open for a conversation the server's own rows join.
fn capturing(served: &Served) {
    let row = py(&json!({
        "batch": "B1", "token": "0123456789abcdef", "session_id": "stop",
        "mode": "checkpoint", "offset": 0, "transcript_bytes": 1,
        "transcript_path": null, "worktree_root": null,
    }));
    let PyValue::Dict(ref row) = row else {
        panic!("a row's fields");
    };
    served
        .tools()
        .with_deps(|deps, _| {
            let opened = deps.store.binding.with_events(|tx| {
                record_capture(tx, &cps("capture_open"), row, None, None, None)
                    .map_err(|e| format!("{e:?}"))
            });
            opened.expect("a batch opens");
            Ok(())
        })
        .unwrap();
}

fn captured(served: &Served, content: &str, scopes: &[&str], review: Value) -> Value {
    served.call(
        "memory_write",
        json!({
            "content": content, "scopes": scopes, "review": review,
            "source": "capture:0123456789abcdef",
        }),
    )
}

#[test]
fn a_capture_write_is_settled_and_leaves_no_relation_pending() {
    let served = Served::new();
    let old = id(&served.write(RULE, &["infra"], plain()));
    capturing(&served);
    let reply = captured(&served, OTHER, &["infra"], plain());
    let new = id(&reply);
    assert_eq!(reply["conflicts_filed"][0]["id"], json!(old), "{reply}");
    assert!(reply.get("relations_pending").is_none(), "{reply}");
    let member = served.rows("capture_member").pop().unwrap();
    assert_eq!(member["memory_id"], json!(new));
    assert_eq!(member["batch"], "B1");
    assert!(member.get("review").is_none(), "{member}");
    let row = served.rows("write").pop().unwrap();
    assert_eq!(row["capture_batch"], "B1");
    let (text, error) = served.text(
        "memory_admin",
        &json!({"action": "relations", "relations": {&new: {&old: "update"}}}),
    );
    assert!(error && text.contains("is not a capture write"), "{text}");
}

#[test]
fn a_capture_replaces_the_holder_of_a_key_by_a_new_record() {
    let served = Served::new();
    let scopes = ["key:build", "projects:demo"];
    let first = id(&served.write("The build stands at wave 14.", &scopes, plain()));
    capturing(&served);
    let reply = captured(
        &served,
        "The build stands at wave 15 now.",
        &scopes,
        plain(),
    );
    let next = id(&reply);
    assert_ne!(next, first);
    let supersedes = reply["supersedes"].as_array().unwrap();
    assert_eq!(supersedes.len(), 1, "{reply}");
    assert_eq!(supersedes[0]["id"], json!(first));
    // What an undo of the batch takes away is the capture's own record.
    let shown = served.call("memory_show", json!({"id": first}));
    assert_eq!(shown["body"], "The build stands at wave 14.\n");
    // The next write of the slot goes to the record that holds it now.
    let reply = served.write("The build stands at wave 16 now.", &scopes, plain());
    assert_eq!(id(&reply), next, "{reply}");
}

#[test]
fn a_capture_refused_by_a_rule_writes_nothing() {
    let served = Served::new();
    id(&served.write(RULE, &["infra"], standing()));
    capturing(&served);
    let reply = captured(&served, OTHER, &["infra"], plain());
    assert_eq!(reply["status"], "refused_standing", "{reply}");
    assert_eq!(served.rows("memory_put").len(), 1);
    assert!(served.rows("capture_member").is_empty());
}
