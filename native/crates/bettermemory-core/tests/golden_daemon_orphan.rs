//! Every case of `daemon_orphan.jsonl` against `daemon_orphan`. Each case
//! is built again in a scratch folder of this machine (`@` stands for it),
//! resolved first, over the machine's file system (`StdFs`,
//! `StdStateFs`) and the bundled SQLite: the daemon's store is a
//! connection on the case's path holding the case's statements, then the
//! case's steps run and `save_orphan` or `tell_successor` is called with
//! its clock reading, `into`, `successor_after` and `own_files`. The row
//! is rebuilt (the answer, the log lines with each exception's text
//! written `<exc>`, the tree, the orphan's digest with the SQLite version
//! at offset 96 zeroed, the successor's meta) and compared whole.
//!
//! The fixture is POSIX only (`daemon_orphan_not_posix`).

#![cfg(unix)]

mod common;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::daemon_orphan::{save_orphan, tell_successor, Held, SaveArgs, Told};
use bettermemory_core::daemon_state::StdStateFs;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const FILE: &str = "daemon_orphan.jsonl";

/// A fresh scratch folder, resolved, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let made = std::env::temp_dir().join(format!(
            "bm-daemon-orphan-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&made);
        std::fs::create_dir_all(&made).expect("scratch");
        Scratch(std::fs::canonicalize(&made).expect("canonical scratch"))
    }

    fn text(&self) -> String {
        self.0.to_str().expect("an ASCII scratch folder").to_owned()
    }

    fn at(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn s(v: &Value) -> &str {
    v.as_str().expect("a string")
}

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat text")
}

fn run_sql(conn: &Connection, statements: &Value) {
    for sql in statements.as_array().expect("statements") {
        conn.execute_batch(s(sql)).expect("a statement");
    }
}

fn step(root: &Scratch, step: &Value) {
    let step = step.as_array().expect("a step");
    let at = root.at(s(&step[1]));
    match s(&step[0]) {
        "rm" => std::fs::remove_file(&at).expect("rm"),
        "rmtree" => std::fs::remove_dir_all(&at).expect("rmtree"),
        "mkdir" => {
            std::fs::create_dir(&at).expect("mkdir");
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        "w" => std::fs::write(&at, s(&step[2])).expect("write"),
        "ln" => std::os::unix::fs::symlink(s(&step[2]).replace('@', &root.text()), &at)
            .expect("symlink"),
        "db" => {
            let conn = Connection::open(&at).expect("open");
            run_sql(&conn, &step[2]);
        }
        "mv" => std::fs::rename(&at, root.at(s(&step[2]))).expect("mv"),
        other => panic!("no step {other}"),
    }
}

fn tree(root: &Path) -> Vec<Value> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<Value>) {
        for entry in std::fs::read_dir(dir).expect("list").flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .expect("under")
                .to_str()
                .expect("ASCII")
                .to_owned();
            let meta = std::fs::symlink_metadata(&path).expect("lstat");
            let mode = format!("{:o}", meta.permissions().mode() & 0o777);
            if meta.file_type().is_symlink() {
                out.push(json!([rel, "l"]));
            } else if meta.is_dir() {
                out.push(json!([rel, "d", mode]));
                walk(root, &path, out);
            } else if entry.file_name().to_string_lossy().contains(".orphaned-") {
                out.push(json!([rel, "f", mode]));
            } else {
                out.push(json!([rel, "f"]));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by_key(|v| v.to_string());
    out.sort_by(|a, b| a[0].as_str().cmp(&b[0].as_str()));
    out
}

fn digest(path: &Path) -> Value {
    if !path.is_file() {
        return Value::Null;
    }
    let mut data = std::fs::read(path).expect("read");
    let version = rusqlite::version_number();
    assert_eq!(
        u32::from_be_bytes(data[96..100].try_into().expect("four bytes")),
        u32::try_from(version).expect("a version"),
        "offset 96 holds the library's version"
    );
    data[96..100].fill(0);
    json!(Sha256::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>())
}

fn meta(path: &Path) -> Value {
    if !path.is_file() {
        return Value::Null;
    }
    let uri = format!("file:{}?mode=ro", path.to_str().expect("ASCII"));
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(uri, flags).expect("open");
    let text = |v: rusqlite::types::ValueRef<'_>| -> Value {
        let bytes = match v {
            rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b) => b,
            _ => panic!("a text or a BLOB"),
        };
        match std::str::from_utf8(bytes) {
            Ok(t) => json!(t),
            Err(_) => json!({"hex": bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()}),
        }
    };
    let mut statement = conn
        .prepare("SELECT key, value FROM meta ORDER BY rowid")
        .expect("prepare");
    let rows = statement
        .query_map([], |r| {
            let key = match r.get_ref(0)? {
                rusqlite::types::ValueRef::Text(b) => String::from_utf8_lossy(b).into_owned(),
                _ => panic!("a text key"),
            };
            Ok(json!([key, text(r.get_ref(1)?)]))
        })
        .expect("query");
    Value::Array(rows.map(|r| r.expect("a row")).collect())
}

fn run(row: &Value, header: &Value) -> Value {
    let root = Scratch::new();
    let rel = row.get("path").map_or(s(&header["path"]), s);
    let store_path = root.at(rel);
    for parent in Path::new(rel)
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if parent.as_os_str().is_empty() {
            continue;
        }
        let at = root.at(parent.to_str().expect("ASCII"));
        let _ = std::fs::create_dir(&at);
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let conn = Connection::open(&store_path).expect("open the store");
    run_sql(&conn, row.get("src").unwrap_or(&header["src"]));
    for each in row
        .get("pre")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        step(&root, each);
    }
    let mut own = Vec::new();
    for (suffix, at) in row
        .get("own")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = match at.as_str() {
            Some(at) => {
                let m = std::fs::metadata(root.at(at)).expect("stat");
                (m.dev(), m.ino())
            }
            None => (0, 0),
        };
        own.push((suffix.clone(), id));
    }
    let after = row.get("after").map(|a| dt(s(a)));
    let path_text = cps(store_path.to_str().expect("ASCII"));
    let mut log = Vec::new();
    let saving = row.get("do").is_none_or(|d| d == "save");
    let result = if saving {
        let now = dt(row.get("now").map_or(s(&header["now"]), s));
        let into = row
            .get("into")
            .map(|i| cps(root.at(s(i)).to_str().expect("ASCII")));
        let held = Held {
            conn: &conn,
            path: &path_text,
            store_id: row.get("id").map_or("orphan-id", s),
        };
        let args = SaveArgs {
            now: &now,
            into: into.as_deref(),
            successor_after: after.as_ref(),
            own_files: &own,
        };
        save_orphan(
            &StdFs,
            &mut StdStateFs,
            Flavour::Posix,
            &held,
            &args,
            &mut log,
        )
    } else {
        let orphan = cps(root.at(s(&row["orphan"])).to_str().expect("ASCII"));
        let told = Told {
            store_id: row.get("sid").map_or("orphan-id", s),
            created_after: after.as_ref().expect("after"),
            own_files: &own,
        };
        tell_successor(
            &StdFs,
            &mut StdStateFs,
            Flavour::Posix,
            &path_text,
            &orphan,
            &told,
            &mut log,
        )
        .map(|()| Some(orphan))
    };
    let text_of = |text: &[u32]| to_string(text).expect("a text with no lone surrogate");
    let back = |text: &[u32]| text_of(text).replace(&root.text(), "@");
    let (answer, orphan) = match &result {
        Ok(Some(orphan)) => (json!(back(orphan)), Some(PathBuf::from(text_of(orphan)))),
        Ok(None) => (Value::Null, None),
        Err(raised) => (json!({"raised": raised.0}), None),
    };
    let mut got: Map<String, Value> = row.as_object().expect("a row").clone();
    for key in ["r", "logs", "tree", "digest", "meta"] {
        got.remove(key);
    }
    got.insert("r".into(), answer);
    got.insert(
        "logs".into(),
        log.iter()
            .map(|l| json!([l.level(), back(&l.message_with(|_| "<exc>".into()))]))
            .collect(),
    );
    got.insert("tree".into(), Value::Array(tree(&root.0)));
    if let (true, Some(orphan)) = (saving, &orphan) {
        got.insert("digest".into(), digest(orphan));
    }
    if row.get("meta").is_some() {
        got.insert("meta".into(), meta(&store_path));
    }
    drop(conn);
    Value::Object(got)
}

#[test]
fn daemon_orphan_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    let rows = &lines[1..];
    let mut ledger = Ledger::new("daemon_orphan_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            assert_eq!(&run(row, header), row, "case {i}");
        });
    }
    common::assert_count(
        FILE,
        rows.len(),
        header["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}
