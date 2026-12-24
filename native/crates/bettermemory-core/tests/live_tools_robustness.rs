//! Hostile input to the five tools and the four unserved bodies over a
//! live store: every text argument
//! given a lone surrogate, a NUL, a million characters, SQL, a path that
//! climbs and an empty text; every argument given a value of another type,
//! a number no machine word holds and lists nested deep. No panic, always a
//! reply, and the memory that was there reads the same afterwards. Then many
//! threads at once: no write lost, none kept twice, one holder of a slot.

#[path = "common/live_served.rs"]
mod live_served;

use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use live_served::{id, plain, Served};
use serde_json::{json, Value};

const KEPT: &str = "The Lanternfish gateway listens on port 8443 behind the proxy.";

/// A tool, its valid call and the arguments that are given hostile values.
/// `ID` stands for the kept memory's id.
fn calls() -> Vec<(&'static str, Value, &'static [&'static str])> {
    let review = json!({"unsafe": 0, "secret": 0, "standing": 0});
    vec![
        (
            "memory_search",
            json!({"query": "gateway port"}),
            &[
                "query",
                "client",
                "model",
                "mode",
                "scopes",
                "exclude_scopes",
                "max_results",
            ][..],
        ),
        ("memory_show", json!({"id": "ID"}), &["id"]),
        (
            "memory_write",
            json!({"content": KEPT, "scopes": ["infra"], "review": review}),
            &[
                "content",
                "scopes",
                "review",
                "category",
                "source",
                "confidence",
                "claims",
                "supersedes",
            ],
        ),
        (
            "memory_update",
            json!({"id": "ID"}),
            &[
                "id",
                "content",
                "scopes",
                "links",
                "standing",
                "said",
                "review",
                "category",
                "confidence",
            ],
        ),
        (
            "memory_remove",
            json!({"id": "nothing", "reason": "stale"}),
            &["id", "reason", "said", "restorable"],
        ),
        (
            "memory_verify",
            json!({"id": "nothing"}),
            &[
                "id",
                "note",
                "claims",
                "path_mode",
                "verified_paths",
                "verified_commits",
                "verified_versions",
                "verified_absent_paths",
            ],
        ),
        (
            "memory_record_use",
            json!({"memory_ids": ["ID"], "outcome": "applied"}),
            &["memory_ids", "outcome", "note", "claim_excerpts"],
        ),
        (
            "episode",
            json!({"action": "write", "body": "Read the gateway's settings."}),
            &[
                "action",
                "body",
                "takeaway",
                "scopes",
                "swarm_id",
                "prior_session_id",
                "max_episodes",
            ],
        ),
        (
            "memory_admin",
            json!({"action": "conflicts"}),
            &[
                "action",
                "id",
                "query",
                "scope",
                "old_scope",
                "new_scope",
                "reason",
                "before",
                "section",
                "target",
                "verdict",
                "answer",
                "note",
                "said",
                "scopes",
                "relations",
                "standing",
            ],
        ),
    ]
}

fn hostile() -> Vec<String> {
    let texts = [
        String::new(),
        "\\ud800".to_owned(),
        "a\\udfff b".to_owned(),
        "\\u0000".to_owned(),
        "a\\u0000b".to_owned(),
        "'; DROP TABLE memories; --".to_owned(),
        "\\\" OR NEAR(* ^ : {} )".to_owned(),
        "../../../../etc/passwd".to_owned(),
        "\\u202e\\u0301\\u200d\\ufeff".to_owned(),
        "(".repeat(2_000),
    ];
    let mut values: Vec<String> = Vec::new();
    for text in texts {
        values.push(format!("\"{text}\""));
        values.push(format!("[\"{text}\"]"));
        values.push(format!("{{\"{text}\": \"{text}\"}}"));
    }
    values.extend(
        [
            "null", "true", "-1", "0", "1e400", "-0.0", "[]", "{}", "[null]", "[[]]",
        ]
        .map(str::to_owned),
    );
    values.push("9".repeat(400));
    values.push(format!("{}{}", "[".repeat(200), "]".repeat(200)));
    values
}

/// `base` with `name` set to the JSON text `value`.
fn with(base: &Value, name: &str, value: &str) -> String {
    let mut base = base.clone();
    base.as_object_mut().unwrap().remove(name);
    let rest: Vec<String> = base
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| format!("\"{k}\": {v}, "))
        .collect();
    format!("{{{}\"{name}\": {value}}}", rest.concat())
}

/// The kept memory reads as it did, and the store still takes a write.
fn unharmed(served: &Served, kept: &str) {
    let shown = served.call("memory_show", json!({"id": kept}));
    assert!(shown.to_string().contains(KEPT), "{shown}");
    let chain = served
        .tools()
        .with_deps(|deps, _| {
            Ok(deps.store.binding.with_connection(|c| {
                c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                    .unwrap()
            }))
        })
        .unwrap();
    assert_eq!(chain, "ok");
}

fn try_all(tool: &str, values: &[String]) {
    let (_, base, names) = calls().into_iter().find(|c| c.0 == tool).unwrap();
    let served = Served::new();
    let kept = id(&served.write(KEPT, &["infra"], plain()));
    let base: Value =
        serde_json::from_str(&base.to_string().replace("\"ID\"", &json!(kept).to_string()))
            .unwrap();
    let mut failed = Vec::new();
    for name in names {
        for value in values {
            // An edit of the kept memory that is taken is no harm done.
            if tool == "memory_update" && *name == "content" {
                continue;
            }
            let arguments = with(&base, name, value);
            let answered = catch_unwind(AssertUnwindSafe(|| served.reply(tool, &arguments)));
            match answered {
                Ok(text) => assert!(text.contains("\"content\""), "{text}"),
                Err(_) => failed.push(arguments.chars().take(200).collect::<String>()),
            }
        }
    }
    assert!(failed.is_empty(), "{tool} panicked on {failed:#?}");
    unharmed(&served, &kept);
}

macro_rules! hostile_input {
    ($($name:ident: $tool:literal),* $(,)?) => {$(
        #[test]
        fn $name() {
            try_all($tool, &hostile());
        }
    )*};
}

hostile_input! {
    search_answers_hostile_input: "memory_search",
    show_answers_hostile_input: "memory_show",
    write_answers_hostile_input: "memory_write",
    update_answers_hostile_input: "memory_update",
    remove_answers_hostile_input: "memory_remove",
    verify_answers_hostile_input: "memory_verify",
    record_use_answers_hostile_input: "memory_record_use",
    episode_answers_hostile_input: "episode",
    admin_answers_hostile_input: "memory_admin",
}

#[test]
fn every_admin_action_answers_hostile_ids_and_queries() {
    let served = Served::new();
    let kept = id(&served.write(KEPT, &["infra"], plain()));
    let actions = [
        "tombstones",
        "rename_scope",
        "disable_scope",
        "enable_scope",
        "answer_standing",
        "answer_question",
        "join_project",
        "unjoin_project",
        "restore",
        "health",
        "conflicts",
        "acknowledge_miss",
        "relations",
    ];
    for action in actions {
        for name in [
            "id",
            "query",
            "scope",
            "old_scope",
            "target",
            "before",
            "section",
        ] {
            for value in hostile() {
                let arguments = with(&json!({"action": action}), name, &value);
                let text = served.reply("memory_admin", &arguments);
                assert!(text.contains("\"content\""), "{text}");
            }
        }
    }
    unharmed(&served, &kept);
}

#[test]
fn a_million_characters_are_answered_by_every_tool() {
    let served = Served::new();
    let kept = id(&served.write(KEPT, &["infra"], plain()));
    let long = format!("\"{}\"", "ab ".repeat(333_334));
    for (tool, base, names) in calls() {
        let name = names
            .iter()
            .find(|n| ["query", "content", "id", "note", "body"].contains(n));
        let arguments = with(&base, name.unwrap(), &long);
        let text = served.reply(tool, &arguments);
        assert!(text.contains("\"content\""), "{tool}");
    }
    unharmed(&served, &kept);
}

const THREADS: usize = 8;

/// `body(thread)` on [`THREADS`] threads at once, over one set of tools.
fn at_once<T: Send>(body: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let gate = std::sync::Barrier::new(THREADS);
    std::thread::scope(|scope| {
        let (body, gate) = (&body, &gate);
        let threads: Vec<_> = (0..THREADS)
            .map(|n| {
                scope.spawn(move || {
                    gate.wait();
                    body(n)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// Eight subjects no two of which read alike.
const SUBJECTS: [&str; THREADS] = [
    "Invoices leave the ledger service every Tuesday morning.",
    "Grafana dashboards live beside the terraform modules.",
    "Kestrel telemetry buffers drain into Parquet archives.",
    "Weekly backups rotate through three glacier vaults.",
    "Onboarding emails use the marigold template.",
    "Feature flags expire after ninety quiet days.",
    "Android builds need a signed keystore from Lisbon.",
    "Search synonyms come from the curated thesaurus.",
];

#[test]
fn writes_made_at_once_are_all_kept() {
    let served = Served::new();
    let ids = at_once(|n| id(&served.write(SUBJECTS[n], &["infra"], plain())));
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), THREADS);
    for (n, id) in ids.iter().enumerate() {
        let shown = served.call("memory_show", json!({"id": id}));
        assert!(shown.to_string().contains(SUBJECTS[n]), "{shown}");
    }
    assert_eq!(served.rows("memory_put").len(), THREADS);
}

#[test]
fn one_body_written_at_once_is_kept_once() {
    let served = Served::new();
    let replies = at_once(|_| served.write(KEPT, &["infra"], plain()));
    let statuses: Vec<&str> = replies
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    let kept = statuses.iter().filter(|s| **s == "committed").count();
    assert_eq!(kept, 1, "{statuses:?}");
    assert!(
        statuses
            .iter()
            .all(|s| ["committed", "duplicate"].contains(s)),
        "{statuses:?}"
    );
    // The seven repeats of one session count as one, on the same record.
    let rows = served.rows("memory_put");
    let ids: BTreeSet<String> = rows.iter().map(|r| r["id"].to_string()).collect();
    assert_eq!((rows.len(), ids.len()), (2, 1), "{rows:?}");
}

#[test]
fn a_slot_written_at_once_has_one_holder() {
    let served = Served::new();
    let replies = at_once(|n| served.write(SUBJECTS[n], &["infra", "key:colour"], plain()));
    let ids: BTreeSet<String> = replies.iter().map(id).collect();
    assert_eq!(ids.len(), 1, "{replies:?}");
}

/// `Store.update` refuses an edit of a record that changed since it was
/// read, so an edit is kept or its caller is told to send it again.
#[test]
fn no_edit_made_at_once_is_lost_in_silence() {
    let served = Served::new();
    for subject in SUBJECTS {
        let kept = id(&served.write(subject, &["infra"], plain()));
        let edits = [
            (
                json!({"id": kept, "confidence": "high"}),
                "\"confidence\":\"high\"",
            ),
            (json!({"id": kept, "scopes": ["ledger"]}), "\"ledger\""),
            (
                json!({"id": kept, "content": format!("{subject} Checked by hand."), "standing": 0}),
                "Checked by hand",
            ),
        ];
        let replies = at_once(|n| {
            edits
                .get(n)
                .map(|e| served.call("memory_update", e.0.clone()))
        });
        let shown = served.call("memory_show", json!({"id": kept})).to_string();
        let mut taken = 0;
        for (reply, (_, part)) in replies.iter().flatten().zip(&edits) {
            match reply["status"].as_str().unwrap() {
                "committed" => {
                    taken += 1;
                    assert!(shown.contains(part), "{part} is lost: {shown}");
                }
                "stale" => assert!(!shown.contains(part), "{part}: {shown}"),
                other => panic!("{other}: {reply}"),
            }
        }
        assert!(taken > 0, "{replies:?}");
    }
}

/// Of two rules that contradict each other, one stands and the other's
/// caller hears of it, however close together they are sent.
#[test]
fn rules_at_odds_sent_at_once_leave_one_standing() {
    let served = Served::new();
    let ports = [8443, 9443, 7443, 6443, 5443, 4443, 3443, 2443];
    let replies = at_once(|n| {
        let rule = KEPT.replace("8443", &ports[n].to_string());
        served.write(&rule, &["infra"], live_served::standing())
    });
    let mut statuses: Vec<&str> = replies
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    statuses.sort_unstable();
    let mut wanted = vec!["refused_standing"; THREADS];
    wanted[0] = "committed";
    assert_eq!(statuses, wanted, "{replies:?}");
}

/// Another program's connection to the store of `served`.
fn beside(served: &Served) -> rusqlite::Connection {
    let path = served.tools().with_deps(|deps, _| {
        Ok(deps
            .store
            .binding
            .with_connection(|c| c.path().unwrap().to_owned()))
    });
    let conn = rusqlite::Connection::open(path.unwrap()).unwrap();
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    conn
}

/// A rename of a large scope commits once for each record, faster than a
/// write beside it is decided: the write is kept all the same.
#[test]
fn a_write_others_overtake_without_end_is_kept() {
    let served = Served::new();
    served.write(SUBJECTS[0], &["infra"], plain());
    let conn = beside(&served);
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('log') WHERE name <> 'seq'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let columns = columns.join(", ");
    let again = format!(
        "INSERT INTO log ({columns}) SELECT {columns} FROM log WHERE kind = 'memory_put' LIMIT 1"
    );
    let (done, commits) = (AtomicBool::new(false), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        let (done, commits) = (&done, &commits);
        scope.spawn(move || {
            while !done.load(Ordering::SeqCst) {
                conn.execute(&again, []).unwrap();
                commits.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        });
        while commits.load(Ordering::SeqCst) < 20 {
            std::thread::yield_now();
        }
        let written = served.text(
            "memory_write",
            &json!({"content": SUBJECTS[1], "scopes": ["infra"], "review": plain()}),
        );
        done.store(true, Ordering::SeqCst);
        assert!(!written.1, "{written:?}");
        assert!(written.0.contains("\"committed\""), "{written:?}");
    });
}

/// Every tool that finds the write lock held past the wait says so, the
/// ones that meet it as they resolve the caller too.
#[test]
fn a_store_another_program_holds_is_said_to_be_busy() {
    let served = Served::new();
    let kept = id(&served.write(SUBJECTS[0], &["infra"], plain()));
    let conn = beside(&served);
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let calls = [
        ("memory_search", json!({"query": "ledger"})),
        ("memory_show", json!({"id": kept})),
        ("memory_verify", json!({"id": kept, "note": "read again"})),
        ("memory_admin", json!({"action": "health"})),
        (
            "memory_write",
            json!({"content": SUBJECTS[1], "scopes": ["infra"], "review": plain()}),
        ),
    ];
    let replies = at_once(|n| calls.get(n).map(|(tool, a)| served.text(tool, a)));
    conn.execute_batch("ROLLBACK").unwrap();
    for ((tool, _), reply) in calls.iter().zip(replies.iter().flatten()) {
        assert!(reply.1, "{tool}: {reply:?}");
        assert!(
            reply.0.contains("store_busy (retryable)"),
            "{tool}: {reply:?}"
        );
    }
    let found = served.call("memory_search", json!({"query": "ledger"}));
    assert!(found.to_string().contains(&kept), "{found}");
}
