//! Every case of `recall_brief_reads_posix.jsonl` and
//! `recall_brief_reads_posix_python.jsonl` against
//! `recall_brief::TranscriptReads`: each row's tree rebuilt in memory
//! (`common::recall_brief_fs`), the function called, its answer or the
//! class it raised compared. POSIX only: the fixtures' paths are spelled
//! by the host's `Path` (`recall_brief_reads_not_posix` records the gap).

#![cfg(unix)]

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::recall::compact::TranscriptLeaves;
use bettermemory_core::recall_brief::transcript_reads::{AGENT_ID_PATTERN, HEAD_BYTES};
use bettermemory_core::recall_brief::{
    subagents_folder, TranscriptReads, COMPACT_MARKER_WINDOW_SECONDS, HOOK_TIMEOUT_SECONDS,
    SUBAGENT_TRANSCRIPTS_READ, SUBAGENT_WAIT_SECONDS,
};
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::parity::Ledger;
use common::recall_brief_fs::BriefFs;
use common::{jsonl, text_field};
use serde_json::{json, Value};

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn text(v: &[u32]) -> String {
    v.iter()
        .map(|&c| char::from_u32(c).expect("a scalar"))
        .collect()
}

/// A text of the fixture with `@`, the root, read as the empty path.
fn at_root(s: &str) -> Vec<u32> {
    cps(&s.replace('@', ""))
}

fn stamp(row: &Value, header: &Value) -> DateTime {
    let s = row
        .get("at")
        .unwrap_or(&header["at"])
        .as_str()
        .expect("a stamp");
    DateTime::from_isoformat(&cps(s)).expect("a stamp that parses")
}

fn raised(e: PyException) -> Value {
    json!({ "x": e.class })
}

/// The row's tree: `BriefFs::build` over its entries but `["m", rel]`,
/// each of which then sets the folder `rel` to mode 000 (`MemFs::lock`),
/// so a read through it answers PermissionError from `stat` and its
/// listing, as the generator's `chmod(0)` does.
fn tree(row: &Value) -> BriefFs {
    let entries: Vec<Value> = row
        .get("t")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (locks, rest): (Vec<Value>, Vec<Value>) = entries.into_iter().partition(|e| e[0] == "m");
    let mut fs = BriefFs::build(Some(&Value::Array(rest)));
    for e in &locks {
        fs.mem.lock(e[1].as_str().expect("a folder").as_bytes());
    }
    fs
}

/// The row's answer from the native build, in the fixture's shape, `@`
/// already read as the root (so the expected answer is read so too).
fn run(row: &Value, header: &Value) -> Value {
    let fs = tree(row);
    let path: Option<Vec<u32>> = match &row["p"] {
        Value::Null if row.get("p_cps").is_none() => None,
        // As code points: a path may hold a lone surrogate.
        _ => Some(
            text_field(row, "p")
                .into_iter()
                .filter(|&c| c != u32::from(b'@'))
                .collect(),
        ),
    };
    let home: Option<Vec<u32>> = row.get("home").and_then(Value::as_str).map(at_root);
    let users: Vec<(Vec<u32>, Vec<u32>)> = row
        .get("users")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (cps(k), at_root(v.as_str().expect("a home"))))
                .collect()
        })
        .unwrap_or_default();
    let mut lookup = |name: &[u32]| match users.iter().find(|(k, _)| k == name) {
        Some((_, h)) => UserHome::Found(h.clone()),
        None => UserHome::Unknown,
    };
    let mut reads = TranscriptReads {
        fs: &fs,
        flavour: bettermemory_core::fsdata::Flavour::Posix,
        home: home.as_deref(),
        lookup: &mut lookup,
    };
    let at = stamp(row, header);
    let p = path.as_deref();
    let marker =
        |m: &bettermemory_core::transcript::CompactMarker| json!([text(&m.key), m.at.isoformat()]);
    let got = match row["f"].as_str().expect("a function") {
        "folder" => match p.filter(|p| !p.is_empty()) {
            None => Ok(Value::Null),
            Some(p) => reads.path_of(p).map(|e| json!(text(&subagents_folder(&e)))),
        },
        "marker" => reads
            .marker_near(p, &at)
            .map(|m| m.as_ref().map_or(Value::Null, marker)),
        "went" => {
            let o = row.get("o").and_then(Value::as_str).map(cps);
            reads
                .session_went_on(p, &at, o.as_deref())
                .map(|b| json!(b))
        }
        "transcript" => {
            let id = text_field(row, "id");
            reads
                .subagent_transcript(p, &id)
                .map(|t| t.map_or(Value::Null, |t| json!(text(&t))))
        }
        "subagent" => reads.subagent_marker_near(p, &at).map(|found| match found {
            None => Value::Null,
            Some((sub, m)) => json!([
                text(&sub.agent_id),
                sub.agent_type.as_deref().map(text),
                text(&sub.found_by),
                text(&m.key),
                m.at.isoformat(),
            ]),
        }),
        other => panic!("an unknown function {other}"),
    };
    match got {
        Ok(v) => json!({ "r": v }),
        Err(e) => raised(e),
    }
}

/// The row's expected answer with `@` read as the root.
fn want(row: &Value) -> Value {
    if let Some(x) = row.get("x") {
        return json!({ "x": x });
    }
    let r = if row.get("r_cps").is_some() {
        json!(text(&text_field(row, "r")))
    } else {
        row["r"].clone()
    };
    let r = match r {
        Value::String(s) => json!(s.replace('@', "")),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|v| match v {
                    Value::String(s) => json!(s.replace('@', "")),
                    other => other,
                })
                .collect(),
        ),
        other => other,
    };
    json!({ "r": r })
}

fn file(test: &str, name: &str) {
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    assert_eq!(header["window"], json!(COMPACT_MARKER_WINDOW_SECONDS));
    assert_eq!(header["hook"], json!(HOOK_TIMEOUT_SECONDS));
    assert_eq!(header["read"], json!(SUBAGENT_TRANSCRIPTS_READ));
    assert_eq!(header["head"], json!(HEAD_BYTES));
    assert_eq!(header["wait"], json!(SUBAGENT_WAIT_SECONDS));
    assert_eq!(header["agent_id"], json!(AGENT_ID_PATTERN));
    let ledger = Ledger::new(test, name);
    let mut failures = Vec::new();
    for (i, row) in lines.iter().enumerate() {
        let got = run(row, &header);
        let want = want(row);
        if got != want {
            let mut shown = row.clone();
            shown.as_object_mut().map(|o| o.remove("t"));
            failures.push(format!("#{i} {shown}: native {got}, reference {want}"));
        }
    }
    assert!(!lines.is_empty(), "{name}: no case checked");
    ledger.settle(lines.len(), &failures);
}

#[test]
fn recall_brief_reads_every_case() {
    file(
        "golden_recall_brief_reads_posix",
        "recall_brief_reads_posix.jsonl",
    );
}

#[test]
fn recall_brief_reads_nested_lines_by_release() {
    file(
        "golden_recall_brief_reads_posix_python",
        "recall_brief_reads_posix_python.jsonl",
    );
}

/// The rows of a mode-000 folder and of a name past `NAME_MAX` pin
/// CPython 3.13.13's raise from `is_file` and `is_dir` (3.14 answers
/// False there): PermissionError for each locked tree, OSError for the
/// name, which the file holds as written.
#[test]
fn recall_brief_reads_raise_outside_the_ignored_errnos() {
    let lines = jsonl("recall_brief_reads_posix_python.jsonl");
    let header = &lines[0];
    let mut seen = (0, 0);
    for row in &lines[1..] {
        let locked = row["t"]
            .as_array()
            .is_some_and(|t| t.iter().any(|e| e[0] == "m"));
        let long = row["p"]
            .as_str()
            .is_some_and(|p| p.split('/').any(|n| n.len() > 255));
        if locked {
            assert_eq!(row["x"], "PermissionError", "{}", row["f"]);
            assert_eq!(run(row, header), json!({ "x": "PermissionError" }));
            seen.0 += 1;
        } else if long {
            assert_eq!(row["x"], "OSError", "{}", row["f"]);
            assert_eq!(run(row, header), json!({ "x": "OSError" }));
            seen.1 += 1;
        }
    }
    assert_eq!(seen, (2, 2), "the locked and the long-name rows");
}
