//! `membership_migrate_live_posix.jsonl` against `live::host::Host::migrate`:
//! each case's folders and repositories made anew in a sandbox as
//! `gen_membership_migrate_live` makes them, its records inserted in a
//! store of its own, and every run's report, lines, log rows and homes
//! equal to the reference's once the values a run mints are written as the
//! generator's placeholders. Each run opens the store anew, as a start
//! does. One test, since a case sets the process's working directory.
//! POSIX only; `membership_migrate_live_not_posix.rs` records the gap.
#![cfg(unix)]

mod common;
#[path = "common/live_world.rs"]
mod live_world;

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bettermemory_core::datetime::parse_event_ts;
use bettermemory_core::json::{dumps, utf8_text, DumpOptions};
use bettermemory_core::live::host::Host;
use bettermemory_core::live::migrate::Switches;
use bettermemory_core::machine::{MachineFacts, MachineIdentity};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::{create, System, STORE_FILENAME};
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::open::open_for_writing_mut;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::parity::Ledger;
use live_world::{environment, git, Names, World};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const FILE: &str = "membership_migrate_live_posix.jsonl";
/// The generator's `NOW`, `DAY` and `DAY_ZERO` (as a Unix time).
const NOW: &str = "2099-06-01T00:00:00Z";
const DAY: &str = "2026-01-02T00:00:00Z";
const DAY_ZERO: u64 = 1_699_920_000;

/// The commit `back` before the head at `at`.
fn commit(at: &Path, back: i64) -> String {
    let done = std::process::Command::new("git")
        .args(["rev-parse", &format!("HEAD~{back}")])
        .current_dir(at)
        .output()
        .expect("git runs");
    assert!(done.status.success(), "{done:?}");
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// The generator's `_filled`.
fn filled(value: &Value, root: &Path) -> Value {
    match value {
        Value::Object(of) => match of.get("back").and_then(Value::as_i64) {
            Some(back) => json!(commit(&root.join(of["at"].as_str().unwrap()), back)),
            None => of
                .iter()
                .map(|(k, v)| (k.clone(), filled(v, root)))
                .collect(),
        },
        Value::Array(items) => items.iter().map(|v| filled(v, root)).collect(),
        Value::String(s) => json!(s.replace("<root>", root.to_str().unwrap())),
        other => other.clone(),
    }
}

fn insert(file: &Path, root: &Path, step: &Value) {
    let conn = Connection::open(file).unwrap();
    let day = step["day"].as_i64().unwrap();
    let created: String = conn
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1, 'unixepoch')",
            [DAY_ZERO as i64 + day * 86_400],
            |r| r.get(0),
        )
        .unwrap();
    let origin = filled(&step["origin"], root);
    let origin = (!origin.is_null()).then(|| origin.to_string());
    let head = filled(&step["head"], root);
    let (id, head) = (step["id"].as_str().unwrap(), head.as_str());
    let cited = filled(&step["cited"], root).to_string();
    let table = step["table"].as_str().unwrap();
    if table == "episodes" {
        conn.execute(
            "INSERT INTO episodes(id, session_id, created, body, origin_json) \
             VALUES (?1, 's', ?2, 'b', ?3)",
            params![id, created, origin],
        )
        .unwrap();
        return;
    }
    let (more, values) = if table == "tombstones" {
        ("removed, removed_reason", "'r', 'why'")
    } else {
        ("scopes_text", "'s'")
    };
    conn.execute(
        &format!(
            "INSERT INTO {table}(id, created, updated, confidence, body, scopes_json, \
             provenance, source, origin_json, verified_head, verified_commits_json, {more}) \
             VALUES (?1, ?2, ?2, 'high', 'b', '[]', 'p', 'explicit', ?3, ?4, ?5, {values})"
        ),
        params![id, created, origin, head, cited],
    )
    .unwrap();
}

/// The generator's `_do`.
fn act(root: &Path, config: &Path, step: &Value) {
    let of = |name: &str| step[name].as_str().unwrap();
    let at = root.join(of("at"));
    let run = |args: &[&str]| git(&at, args, DAY, config);
    match of("op") {
        "dir" => std::fs::create_dir_all(&at).unwrap(),
        "file" => {
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(&at, of("text")).unwrap();
        }
        "link" => std::os::unix::fs::symlink(root.join(of("to")), &at).unwrap(),
        "move" => std::fs::rename(&at, root.join(of("to"))).unwrap(),
        "git" => {
            let args = filled(&step["args"], root);
            let args: Vec<&str> = args
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            run(&args);
        }
        "repo" => {
            std::fs::create_dir_all(&at).unwrap();
            run(&["init", "-q", "-b", "main"]);
            for name in step["files"].as_array().unwrap() {
                let name = name.as_str().unwrap();
                std::fs::write(at.join(name), name).unwrap();
                run(&["add", name]);
                run(&["commit", "-q", "-m", name]);
            }
            if let Some(url) = step["remote"].as_str() {
                run(&["remote", "add", "origin", url]);
            }
        }
        "dated" => {
            let day = step["day"].as_u64().unwrap();
            let when = SystemTime::UNIX_EPOCH + Duration::from_secs(DAY_ZERO + day * 86_400);
            for name in ["description", "info/exclude"] {
                let file = std::fs::File::options()
                    .write(true)
                    .open(at.join(".git").join(name))
                    .unwrap();
                file.set_modified(when).unwrap();
            }
        }
        other => panic!("{other}"),
    }
}

fn log_rows(file: &Path) -> Vec<(i64, String, String)> {
    let conn = Connection::open(file).unwrap();
    let mut asked = conn
        .prepare("SELECT seq, kind, payload FROM log ORDER BY seq")
        .unwrap();
    let rows = asked
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    rows.map(Result::unwrap).collect()
}

/// The generator's `_migrated`.
fn migrated(world: &World, names: &mut Names, file: &Path, step: &Value) -> Value {
    let last = log_rows(file).last().map_or(0, |r| r.0);
    let mut provider = System {
        engine_version: "0.0.0+fixture".to_owned(),
    };
    let store = open_for_writing_mut(file, &world.0.join("keys"), &mut provider)
        .expect("the store opens for its owner");
    let host = Host::new(
        environment(&world.0),
        Some(cps(world.0.join("state").to_str().unwrap())),
        Arc::new(|logger, line| eprintln!("{logger}: {}", utf8_text(line))),
    );
    let machine = MachineIdentity {
        id: cps("M1"),
        facts: MachineFacts {
            hardware: None,
            hostname: None,
            id_file: None,
        },
        predecessor: None,
        minted: false,
        cloned: false,
        facts_updated: false,
        recorded: None,
    };
    let now = parse_event_ts(&cps(NOW)).unwrap();
    let switch = |name: &str, or: bool| step["switches"][name].as_bool().unwrap_or(or);
    let report = host
        .migrate(
            MembershipBinding::new(store, Box::new(provider)),
            &machine,
            Switches {
                dry_run: switch("dry_run", false),
                write_token: switch("write_token", true),
                strict: switch("strict", false),
                now: Rc::new(move || now),
            },
        )
        .unwrap_or_else(|e| panic!("the run: {e:?}"));
    let text = |v: &PyValue| utf8_text(&dumps(v, DumpOptions::DEFAULT).unwrap());
    // In the generator's order: a placeholder is numbered as it is met.
    let log: Vec<Value> = log_rows(file)
        .into_iter()
        .filter(|r| r.0 > last)
        .map(|(_, kind, payload)| json!([kind, names.write(&payload)]))
        .collect();
    let lines = report.lines().into_iter().map(PyValue::Str).collect();
    let told = names.write(&text(&report.to_dict()));
    let lines = names.write(&text(&PyValue::List(lines)));
    let conn = Connection::open(file).unwrap();
    let mut asked = conn
        .prepare("SELECT record_id, project, checkout, rule FROM homes ORDER BY record_id")
        .unwrap();
    let homes: Vec<[Option<String>; 4]> = asked
        .query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let homes: Vec<Vec<Value>> = homes
        .iter()
        .map(|row| {
            row.iter()
                .map(|v| v.as_ref().map_or(Value::Null, |v| json!(names.write(v))))
                .collect()
        })
        .collect();
    json!({"log": log, "report": told, "lines": lines, "homes": homes})
}

/// Where two texts part, with some of what precedes and follows.
fn apart(got: &str, want: &str) -> String {
    let (got, want): (Vec<char>, Vec<char>) = (got.chars().collect(), want.chars().collect());
    let at = got.iter().zip(&want).take_while(|(g, w)| g == w).count();
    let part =
        |of: &[char]| -> String { of.iter().skip(at.saturating_sub(120)).take(420).collect() };
    format!("  got  {}\n  want {}", part(&got), part(&want))
}

fn run(case: &Value) -> (usize, Vec<String>) {
    let name = case["case"].as_str().unwrap();
    let world = World::new(&format!("migrate-{name}"));
    let root = world.0.join("box");
    std::fs::create_dir(&root).unwrap();
    std::env::set_current_dir(&root).unwrap();
    let mut names = Names::new(&root);
    let mut provider = System {
        engine_version: "0.0.0+fixture".to_owned(),
    };
    let store = world.0.join("mem/store");
    drop(create(&store, &world.0.join("keys"), &mut provider).expect("a new store"));
    let file = store.join(STORE_FILENAME);
    let (mut checked, mut wrong) = (0, Vec::new());
    for (n, step) in case["steps"].as_array().unwrap().iter().enumerate() {
        match step["op"].as_str().unwrap() {
            "record" => insert(&file, &root, step),
            "migrate" => {
                let got = migrated(&world, &mut names, &file, step);
                for part in ["log", "report", "lines", "homes"] {
                    checked += 1;
                    if got[part] != step[part] {
                        let (got, want) = (got[part].to_string(), step[part].to_string());
                        wrong.push(format!("{name} step {n} {part}\n{}", apart(&got, &want)));
                    }
                }
            }
            _ => act(&root, &world.0.join("gitconfig-empty"), step),
        }
    }
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    (checked, wrong)
}

#[test]
fn every_run_reports_logs_and_homes_as_the_reference() {
    let ledger = Ledger::new("golden_membership_migrate_live_posix", FILE);
    let (mut total, mut wrong) = (0, Vec::new());
    for case in jsonl(FILE).iter().filter(|r| r.get("case").is_some()) {
        let (checked, found) = run(case);
        total += checked;
        wrong.extend(found);
    }
    ledger.settle(total, &wrong);
}
