//! Every case of `capture_hook_posix.jsonl` (POSIX only) against
//! `capture_hook`: `stem`, `project_scopes`, `session_transcript` over
//! scratch files, and `on_stop` and `close_failed` over the generator's
//! `_Store`, its patched clock and its scripted reads
//! (`common::capture_hook`).

#![cfg(unix)]

mod common;

use bettermemory_core::capture_hook::files::OnFs;
use bettermemory_core::capture_hook::{
    close_failed, on_stop, project_scopes, session_transcript, stem,
};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::StdFs;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use common::capture_hook::{py, run_stop, scratch, Fx, Store};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "capture_hook_posix.jsonl";

fn text(t: &[u32]) -> Value {
    json!(to_string(t).expect("UTF-8"))
}

fn texts(v: &Value) -> PyStr {
    cps(v.as_str().unwrap())
}

fn file_row(row: &Value) -> Value {
    let dir = scratch("file");
    let root = dir.0.to_str().unwrap().to_owned();
    for d in ["t/dir/s1.jsonl", "t/s1.jsonl.d", "home"] {
        std::fs::create_dir_all(dir.0.join(d)).unwrap();
    }
    for f in [
        "t/s1.jsonl",
        "t/s1",
        "home/s1.jsonl",
        "t/s1.x.jsonl",
        "t/real.jsonl",
    ] {
        std::fs::write(dir.0.join(f), b"{}\n").unwrap();
    }
    std::os::unix::fs::symlink(dir.0.join("t/s1.jsonl"), dir.0.join("t/link.jsonl")).unwrap();
    let home = cps(&format!("{root}/home"));
    let lookup = |_: &[u32]| UserHome::Unknown;
    let mut files = OnFs {
        fs: &StdFs,
        cwd: root.as_bytes(),
        home: Some(&home),
        lookup: &lookup,
    };
    let session = py(&row["session"], &root);
    let transcript = py(&row["transcript"], &root);
    let got = session_transcript(&mut files, Some(&session), Some(&transcript)).unwrap();
    got.map_or(Value::Null, |p| {
        json!(to_string(&p).unwrap().replace(&root, "<root>"))
    })
}

fn failed_row(row: &Value) -> Value {
    let mut store = Store::of(&row["log"]);
    let mut fx = Fx::default();
    let now = row["now"]
        .as_str()
        .map(|n| DateTime::from_isoformat(&cps(n)).unwrap());
    let got = close_failed(&mut store, &mut fx, &texts(&row["batch"]), now.as_ref());
    let e = got.err().map_or(Value::Null, |e| json!(e.class));
    json!([e, store.written_json("\u{0}"), fx.draws])
}

#[test]
fn capture_hook_posix_every_case() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let cases = &rows[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    let mut ledger = Ledger::new("golden_capture_hook_posix", FILE);
    for (i, row) in cases.iter().enumerate() {
        let label = format!("row {i} {} {}", row["k"], row["name"]);
        ledger.case(&label, || match row["k"].as_str().unwrap() {
            "stem" => {
                let p = texts(&row["p"]);
                assert_eq!(text(stem(&p)), row["o"], "{label}");
            }
            "scopes" => {
                let roots: Vec<(PyStr, PyStr)> = row["roots"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| (texts(&p[0]), texts(&p[1])))
                    .collect();
                let got = project_scopes(&roots, &texts(&row["cwd"]));
                let got: Vec<Value> = got.iter().map(|s| text(s)).collect();
                assert_eq!(json!(got), row["o"], "{label}");
            }
            "file" => assert_eq!(file_row(row), row["o"], "{label}"),
            "stop" => {
                let want = json!([row["o"], row["e"], row["w"], row["calls"], row["draws"]]);
                let got = run_stop(row, header, |s, st, sd, p, n| on_stop(s, st, sd, p, n));
                assert_eq!(got, want, "{label}");
            }
            "failed" => {
                let want = json!([row["e"], row["w"], row["draws"]]);
                assert_eq!(failed_row(row), want, "{label}");
            }
            other => panic!("unknown row kind {other}"),
        });
    }
    ledger.finish(cases.len());
}
