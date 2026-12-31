//! What a plausible wrong forget gets wrong, each held by a test of its
//! own, on every platform (`golden_store_forget.rs` is POSIX only): the
//! memory's words left in the file's bytes, a log that no longer verifies,
//! an erased row accepted with its old payload back in it, a refused call
//! that wrote, a connection still reading the old pages reported as
//! cleared, a store an older build would open and call tampered, a
//! verify in batches reading a row erased between two of them as tampered, a
//! copy of a forgotten memory taken back by one of the writers, and a forget
//! of a memory never held that is lost, or that reads the log for a text
//! that is no id; what another device signed as forgotten taken back, and a
//! version sync signed that outlives its memory; a forgotten memory answered
//! as an id nobody ever had, and an event read before the forget that writes
//! its text again.

mod common;

use std::path::{Path, PathBuf};

use bettermemory_core::cli::log_report::Report;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::bulk::put_plain;
use bettermemory_core::store::create;
use bettermemory_core::store::forget::{is_forgotten, Residue, ERASE_REVISION};
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::record_event::{record_event, EventCall, EventTransaction, Logged};
use bettermemory_core::store::record_reads::load_one;
use bettermemory_core::store::writers::{Put, PutTombstone, Relink};
use bettermemory_core::store::StoreFile;
use bettermemory_core::unicode::cps;
use common::bulk::{self, Replay};
use common::created::{fixed, fixture};
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::{fts_intact, instant, last_seq, loader, native_verify, payload, ulid};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const SETUP: &str = "2001-02-03T04:00:00.500000+00:00";
const WORD: &str = "quaggazephyr";

struct Fresh {
    _dir: Scratch,
    c: PathBuf,
    file: PathBuf,
    id: String,
}

fn fresh(name: &str) -> (Fresh, WritableStore) {
    let dir = scratch(&format!("forget-kills-{name}"));
    let c = dir.0.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    let file = c.join("memory.sqlite");
    let store = open_for_writing(&file, &c.join("keys"), &opened::engine_provider()).expect("open");
    let id = meta(&file, "store_id").expect("a store id");
    (
        Fresh {
            _dir: dir,
            c,
            file,
            id,
        },
        store,
    )
}

fn meta(file: &Path, key: &str) -> Option<String> {
    let conn = Connection::open(file).expect("open");
    conn.query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0))
        .ok()
}

fn record(n: u64, body: &str) -> Value {
    json!({"id": ulid(n, "01M"), "body": body, "scopes": ["global"], "confidence": "high",
           "source": "explicit-statement", "created": "2001-01-01T00:00:00+00:00",
           "updated": "2001-01-01T00:00:00+00:00"})
}

/// Two active records and a removed one, the first and the last holding
/// [`WORD`].
fn three(store: &mut WritableStore) {
    let at = instant(SETUP);
    let active = [
        record(1, &format!("the {WORD} is kept in the shed")),
        record(2, "the ladder is kept in the shed"),
    ];
    bulk::setup(&json!({"edit": "active", "records": active}), store, at);
    let removed = json!([[
        record(3, &format!("an older note on the {WORD}")),
        "2001-01-05T00:00:00+00:00"
    ]]);
    bulk::setup(&json!({"edit": "removed", "records": removed}), store, at);
}

fn provider() -> Replay {
    Replay::setup(instant(SETUP))
}

fn both() -> Vec<String> {
    vec![ulid(1, "01M"), ulid(3, "01M")]
}

fn forget(store: &mut WritableStore, ids: &[String]) -> Residue {
    let (done, _) = store
        .forget(&mut provider(), ids, Relink::default(), Some("s1"))
        .expect("forget");
    assert_eq!(done.ids, ids);
    done.residue
}

/// Whether [`WORD`] is in the bytes of any file of the store.
fn holds_the_word(c: &Path) -> bool {
    std::fs::read_dir(c)
        .expect("the store's folder")
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.is_file())
        .any(|p| {
            let bytes = std::fs::read(&p).expect("read");
            bytes
                .windows(WORD.len())
                .any(|w| w.eq_ignore_ascii_case(WORD.as_bytes()))
        })
}

fn erased_rows(f: &Fresh) -> (usize, &'static str) {
    let file = StoreFile::open(&f.file).expect("open");
    let report = file
        .log_verify_loading(&mut loader(f.c.join("keys"), f.id.clone()))
        .expect("verify");
    (report.chain.erased, report.status)
}

/// An event written from what was read before the forget: it keeps its ids
/// and scores and none of its free text, and one about records the store
/// holds keeps it all.
#[test]
fn an_event_read_before_the_forget_brings_no_text_back() {
    let (f, mut store) = fresh("event");
    three(&mut store);
    let record = |store: &mut WritableStore, kind: &str, fields: Value| -> String {
        let PyValue::Dict(ref fields) = payload(&fields.to_string()) else {
            panic!("fields that are no dict")
        };
        let call = EventCall {
            kind: &cps(kind),
            session: None,
            best_effort: false,
            attempts: 1,
            deadline: None,
        };
        let mut at = provider();
        let mut log: Vec<Logged> = Vec::new();
        let target = Ok(EventTransaction::Store(store, &mut at));
        let spans = &mut |_: &[u32]| Vec::new();
        let row = record_event(target, &call, fields, None, spans, &mut log);
        row.expect("a row").expect("a row").payload
    };
    let hits = |n: u64| {
        json!({"top_hits": [{"id": ulid(n, "01M"), "score": 1.5, "snippet": WORD},
                            {"id": ulid(2, "01M"), "snippet": "the ladder"}]})
    };
    assert!(record(&mut store, "prompt_recall", hits(1)).contains(WORD));
    forget(&mut store, &both());
    for n in [1, 3] {
        let left = record(&mut store, "prompt_recall", hits(n));
        let (gone, held) = (ulid(n, "01M"), ulid(2, "01M"));
        let want = format!(r#"{{"top_hits":[{{"id":"{gone}","score":1.5}},{{"id":"{held}"}}]}}"#);
        assert_eq!(left, want);
    }
    let used = json!({"claim_excerpts": [WORD], "used": {ulid(1, "01M"): 1}});
    let left = record(&mut store, "use", used);
    assert_eq!(left, format!(r#"{{"used":{{"{}":1}}}}"#, ulid(1, "01M")));
    // Nothing of one under the forgotten record's own id, but for the word
    // that it was removed.
    let own = json!({"id": ulid(1, "01M"), "verified_paths": [WORD], "scopes": [WORD]});
    assert_eq!(record(&mut store, "verify", own), r#"{"erased":true}"#);
    let gone = json!({"id": ulid(1, "01M"), "forgotten": true, "reason": WORD});
    let left = record(&mut store, "remove", gone);
    assert_eq!(
        left,
        format!(r#"{{"forgotten":true,"id":"{}"}}"#, ulid(1, "01M"))
    );
    let other = json!({"id": ulid(2, "01M"), "note": "the ladder"});
    assert!(record(&mut store, "verify", other).contains("the ladder"));
    // One that names no forgotten record is written as given.
    let held = json!({"claim_excerpts": ["the ladder"], "ids": [ulid(2, "01M")]});
    assert!(record(&mut store, "use", held).contains("the ladder"));
    let part = json!({"note": format!("about {}", ulid(1, "01M"))});
    assert!(record(&mut store, "use", part).contains("about"));
    drop(store);
    assert!(!holds_the_word(&f.c));
}

/// The words are in the file before and in none of its bytes after, and
/// the log, its anchors and the fold still verify.
#[test]
fn no_file_of_the_store_holds_a_forgotten_memorys_words() {
    let (f, mut store) = fresh("bytes");
    three(&mut store);
    drop(store);
    assert!(holds_the_word(&f.c), "the setup never wrote the word");
    let mut store =
        open_for_writing(&f.file, &f.c.join("keys"), &opened::engine_provider()).expect("open");
    assert_eq!(forget(&mut store, &both()), Residue::Cleared);
    drop(store);
    assert!(!holds_the_word(&f.c), "a forgotten memory's word is left");
    assert_eq!(native_verify(&f.c, &f.id), ("ok", 1));
    fts_intact(&f.file).expect("the index");
}

/// The report counts the rows, in the text and in the JSON, and a store
/// that never forgot anything names none.
#[test]
fn the_report_counts_the_erased_rows() {
    let (f, mut store) = fresh("report");
    three(&mut store);
    let shown = |f: &Fresh| {
        let file = StoreFile::open(&f.file).expect("open");
        let verified = file
            .log_verify_loading(&mut loader(f.c.join("keys"), f.id.clone()))
            .expect("verify");
        let report = Report::from_verify(&verified, &cps("memory.sqlite"));
        report.output(true).expect("json").1
    };
    assert!(!shown(&f).contains("\"erased\""));
    forget(&mut store, &both());
    drop(store);
    let text = shown(&f);
    let (count, status) = erased_rows(&f);
    assert_eq!(status, "ok");
    assert!(
        count >= 3,
        "two puts and a removal were erased, not {count}"
    );
    assert!(text.contains(&format!("\"erased\": {count}")), "{text}");
}

/// The erased row keeps its MAC, so its old payload would verify against
/// it: the `erased` row is what says it may not stand.
#[test]
fn an_erased_row_with_its_old_payload_back_is_tampered() {
    let (f, mut store) = fresh("put-back");
    three(&mut store);
    let conn = Connection::open(&f.file).expect("open");
    let (seq, payload): (i64, String) = conn
        .query_row(
            "SELECT seq, payload FROM log WHERE payload LIKE ? ORDER BY seq LIMIT 1",
            [format!("%{WORD}%")],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("the put's row");
    drop(conn);
    forget(&mut store, &both());
    drop(store);
    assert_eq!(erased_rows(&f).1, "ok");
    let conn = Connection::open(&f.file).expect("open");
    conn.execute(
        "UPDATE log SET payload = ? WHERE seq = ?",
        params![payload, seq],
    )
    .expect("put it back");
    drop(conn);
    assert_eq!(erased_rows(&f).1, "tampered");
}

/// One id of three the store holds nothing of: nothing is forgotten.
#[test]
fn an_unknown_id_among_known_ones_writes_nothing() {
    let (f, mut store) = fresh("unknown");
    three(&mut store);
    let before = last_seq(&f.file);
    let mut ids = both();
    ids.push(ulid(9, "01M"));
    store
        .forget(&mut provider(), &ids, Relink::default(), None)
        .expect_err("an unknown id");
    assert_eq!(last_seq(&f.file), before);
    assert_eq!(meta(&f.file, "min_reader_revision").as_deref(), Some("1"));
    drop(store);
    assert_eq!(native_verify(&f.c, &f.id), ("ok", 2));
}

/// Only a store something was forgotten in turns an older build away: that
/// build has no word for an erased row and would call it tampered.
#[test]
fn the_first_forget_raises_the_revisions_the_store_asks_for() {
    let (f, mut store) = fresh("minimums");
    three(&mut store);
    let asked = |f: &Fresh| {
        ["min_reader_revision", "min_writer_revision"].map(|k| {
            meta(&f.file, k)
                .expect("a minimum")
                .parse::<i64>()
                .expect("n")
        })
    };
    let [reader, writer] = asked(&f);
    assert!(reader < ERASE_REVISION && writer < ERASE_REVISION);
    forget(&mut store, &both());
    assert_eq!(asked(&f), [ERASE_REVISION, ERASE_REVISION]);
    drop(store);
    open_for_writing(&f.file, &f.c.join("keys"), &opened::engine_provider())
        .expect("this build still opens it");
}

/// A connection reading the store as it was keeps the write-ahead log from
/// being cut. The memory is forgotten all the same, the answer says the
/// space is not cleared, and the next forget clears it.
#[test]
fn a_reader_of_the_old_pages_holds_the_clearing_and_not_the_forget() {
    let (f, mut store) = fresh("held");
    three(&mut store);
    let reader = Connection::open(&f.file).expect("open");
    reader.execute_batch("BEGIN").expect("begin");
    let n: i64 = reader
        .query_row("SELECT count(*) FROM memories", [], |r| r.get(0))
        .expect("read");
    assert_eq!(n, 2);
    let residue = forget(&mut store, &[ulid(1, "01M")]);
    assert!(!residue.cleared(), "{residue:?}");
    reader.execute_batch("COMMIT").expect("commit");
    drop(reader);
    assert_eq!(forget(&mut store, &[ulid(3, "01M")]), Residue::Cleared);
    drop(store);
    assert!(!holds_the_word(&f.c));
    assert_eq!(native_verify(&f.c, &f.id), ("ok", 1));
}

/// A verify in batches read the rows before the forget and meets the ones
/// after: it reads the log again rather than calling the store tampered.
#[test]
fn a_forget_between_two_batches_is_not_tampering() {
    let (f, mut store) = fresh("batches");
    three(&mut store);
    let file = StoreFile::open(&f.file).expect("open");
    let mut forgot = false;
    let report = file
        .verify_loading_with(
            Some(1),
            &mut loader(f.c.join("keys"), f.id.clone()),
            &mut || {
                if !std::mem::replace(&mut forgot, true) {
                    forget(&mut store, &both());
                }
            },
        )
        .expect("verify");
    assert!(forgot, "one batch held the whole log");
    assert_eq!(report.status, "ok", "{:?}", report.problems);
}

/// Every writer of a record refuses a copy of a forgotten one, in a
/// transaction of its own or a caller's, writes nothing, and still takes a
/// record nobody forgot.
#[test]
fn no_writer_takes_a_forgotten_memory_back() {
    let (f, mut store) = fresh("taken-back");
    three(&mut store);
    forget(&mut store, &both());
    let before = last_seq(&f.file);
    for n in [1, 3] {
        let copy = record(n, &format!("the {WORD} again"));
        let memory = bulk::memory(&copy);
        let dead = bulk::dead(&copy);
        let p = &mut provider();
        let refused = [
            store.put_memory(p, &memory, Put::default()).map(drop),
            store
                .put_tombstone(p, &dead, PutTombstone::default())
                .map(drop),
            store
                .batch(p, None, |tx| put_plain(tx, &memory, None))
                .map(drop),
            store
                .batch(p, None, |tx| tx.put_memory(&memory, Put::default()))
                .map(drop),
        ];
        for got in refused {
            assert_eq!(got.expect_err("refused").class(), "ForgottenError");
        }
    }
    assert_eq!(last_seq(&f.file), before);
    let new = bulk::memory(&record(4, "nobody forgot this one"));
    store
        .put_memory(&mut provider(), &new, Put::default())
        .expect("a new record");
    drop(store);
    assert!(!holds_the_word(&f.c));
    assert_eq!(native_verify(&f.c, &f.id), ("ok", 2));
}

/// A forget made elsewhere reaches this store before its memory does: it is
/// recorded, made again it writes nothing, and the memory is refused.
#[test]
fn a_memory_never_held_is_forgotten_before_it_arrives() {
    let (f, mut store) = fresh("never-held");
    three(&mut store);
    let ids = [ulid(9, "01M"), ulid(1, "01M")];
    let again = |store: &mut WritableStore| {
        store
            .forget_missing_ok(&mut provider(), &ids, Relink::default(), None)
            .expect("forget")
            .0
    };
    assert_eq!(again(&mut store).ids, ids);
    assert!(is_forgotten(store.connection(), &ids[0]).expect("read"));
    let before = last_seq(&f.file);
    assert!(again(&mut store).ids.is_empty());
    assert_eq!(last_seq(&f.file), before);
    let late = bulk::memory(&record(9, "late"));
    let e = store
        .put_memory(&mut provider(), &late, Put::default())
        .expect_err("refused");
    assert_eq!(e.class(), "ForgottenError");
    drop(store);
    assert_eq!(native_verify(&f.c, &f.id), ("ok", 1));
}

/// The log is searched for the ids as text, so one that is no id would
/// blank rows that have nothing to do with it.
#[test]
fn a_text_that_is_no_id_forgets_nothing() {
    let (f, mut store) = fresh("no-id");
    three(&mut store);
    let before = last_seq(&f.file);
    for text in ["", "id", &ulid(1, "01m"), &format!("{}\n", ulid(1, "01M"))] {
        let ids = [ulid(2, "01M"), text.to_owned()];
        let e = store
            .forget_missing_ok(&mut provider(), &ids, Relink::default(), None)
            .expect_err("no id");
        assert_eq!(e.class(), "ValueError", "{text:?}");
    }
    assert_eq!(last_seq(&f.file), before);
    drop(store);
    assert_eq!(native_verify(&f.c, &f.id), ("ok", 2));
}

/// The rows of sync, put as the store's own membership writer puts them.
fn put_signed(store: &mut WritableStore, kind: &str, row: Value) {
    let text = serde_json::to_string(&row).expect("json");
    let PyValue::Dict(ref row) = payload(&text) else {
        panic!("a row is a dict")
    };
    store
        .put_membership(&mut provider(), &cps(kind), row, Some("sync"))
        .expect("put");
}

/// A signed forget alone keeps its memory out, in the lookup and in the
/// writers, and a store that lacks the table still answers from its log.
#[test]
fn what_another_device_forgot_is_refused() {
    let (f, mut store) = fresh("elsewhere");
    three(&mut store);
    let gone = ulid(7, "01M");
    let signed = json!({"memory_id": gone, "at": "2026-12-22T01:02:03Z",
                        "device": "1".repeat(64), "signature": "5".repeat(128)});
    put_signed(&mut store, "forget", signed);
    assert!(is_forgotten(store.connection(), &gone).expect("asked"));
    assert!(!is_forgotten(store.connection(), &ulid(2, "01M")).expect("asked"));
    let late = bulk::memory(&record(7, "late"));
    let refused = store
        .put_memory(&mut provider(), &late, Put::default())
        .expect_err("taken back");
    assert!(format!("{refused:?}").contains("ForgottenError"));

    forget(&mut store, &both());
    let conn = Connection::open(&f.file).expect("open");
    conn.execute_batch("DROP TABLE forgets").expect("drop");
    assert!(is_forgotten(&conn, &both()[0]).expect("asked"));
    assert!(!is_forgotten(&conn, &gone).expect("asked"));
}

/// A read of a forgotten memory says that it was removed for good and when,
/// by the forget's own stamp here or on another device; an id the store
/// never held is only not found.
#[test]
fn a_forgotten_memory_is_not_an_unknown_id() {
    let (f, mut store) = fresh("said");
    three(&mut store);
    let there = ulid(7, "01M");
    let signed = json!({"memory_id": there, "at": "2026-12-22T01:02:03Z",
                        "device": "1".repeat(64), "signature": "5".repeat(128)});
    put_signed(&mut store, "forget", signed);
    forget(&mut store, &both());
    let conn = Connection::open(&f.file).expect("open");
    let here: String = conn
        .query_row("SELECT ts FROM log WHERE kind = 'erased'", [], |r| r.get(0))
        .expect("an erased row");
    let said = |id: &str| {
        let e = load_one(&conn, &cps(id)).expect_err("absent");
        (e.class(), e.to_string())
    };
    let gone = |id: &str, at: &str| {
        let at = at[..16].replace('T', " ");
        (
            "MemoryNotFoundError".to_owned(),
            format!(
                "MemoryNotFoundError: memory {id} was removed for good at {at} UTC. \
                 Save what it said again only if the user asks for it"
            ),
        )
    };
    let id = &both()[0];
    assert_eq!(said(id), gone(id, &here));
    assert_eq!(said(&there), gone(&there, "2026-12-22T01:02:03Z"));
    let never = ulid(8, "01M");
    let unknown = format!("MemoryNotFoundError: no memory with id {never}");
    assert_eq!(said(&never), ("MemoryNotFoundError".to_owned(), unknown));
}

/// A record that links to the forgotten one is put again without the link,
/// but for one whose signed row was changed in the file: nested past the
/// parser's limit too, it is left as it is and stops nothing.
#[test]
fn a_deep_row_of_a_linking_record_stops_no_forget() {
    let (_f, mut store) = fresh("deep");
    three(&mut store);
    let linking = |n: u64| {
        let mut r = record(n, &format!("note {n}"));
        r["links"] = json!([{"type": "extends", "target_id": ulid(1, "01M")}]);
        r
    };
    let records = json!({"edit": "active", "records": [linking(4), linking(5)]});
    bulk::setup(&records, &mut store, instant(SETUP));
    let deep = format!(
        "{{\"memory\": {}1{}}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    store
        .connection()
        .execute(
            "UPDATE log SET payload = ? WHERE mac = (SELECT log_mac FROM memories WHERE id = ?)",
            [deep, ulid(4, "01M")],
        )
        .expect("the deep row");
    let (done, _) = store
        .forget(&mut provider(), &both()[..1], Relink::default(), Some("s1"))
        .expect("forget");
    assert_eq!(done.unlinked, [ulid(5, "01M")]);
}

/// An import row of the log that was changed in the file brought in nothing a
/// fold could put back: a forget of an imported memory passes it over.
#[test]
fn a_damaged_import_row_stops_no_forget_of_an_imported_memory() {
    for (n, payload) in ["'['", "'7'", "CAST(x'ff' AS TEXT)"].iter().enumerate() {
        let (_f, mut store) = fresh(&format!("import-{n}"));
        three(&mut store);
        for source in ["/a.md", "/b.md"] {
            let id = ulid(if source == "/a.md" { 2 } else { 1 }, "01M");
            let text = |t: &str| PyValue::str(t);
            store
                .put_import(
                    &text(source),
                    &text("a"),
                    &text("t"),
                    &text(&id),
                    None,
                    &mut provider(),
                )
                .expect("import");
        }
        let sql = format!(
            "UPDATE log SET payload = {payload} WHERE kind = 'import_put' \
             AND payload LIKE '%/a.md%'"
        );
        store.connection().execute(&sql, []).expect("damaged");
        forget(&mut store, &both()[..1]);
        let left: String = store
            .connection()
            .query_row("SELECT group_concat(source) FROM imports", [], |r| r.get(0))
            .expect("the imports");
        assert_eq!(left, "/a.md", "{payload}");
    }
}

/// The start of a prompt that stated the memory names no memory, and is found
/// by its words, whatever damage the row has and the put of the memory. As
/// the last row of the log it stops neither an open nor a write.
#[test]
fn no_damaged_row_keeps_a_forgotten_memorys_words() {
    let whole = format!(r#"{{"probe_query":{{"preview":"the {WORD} is"}},"top_hits":[]}}"#);
    let torn = &whole[..whole.find(WORD).expect("the word") + WORD.len() + 2];
    for (n, prompt) in [&whole, torn].iter().enumerate() {
        let (f, mut store) = fresh(&format!("damaged-{n}"));
        three(&mut store);
        let conn = store.connection();
        conn.execute(
            "INSERT INTO log (ts, kind, payload, prev_mac, mac) VALUES \
             ('t', 'prompt_recall', CAST(CAST(? AS BLOB) || x'ff' AS TEXT), 'p', 'm')",
            [prompt],
        )
        .expect("the prompt");
        conn.execute(
            "UPDATE log SET payload = CAST(CAST(payload AS BLOB) || x'ff' AS TEXT) \
             WHERE kind = 'memory_put' AND instr(payload, ?)",
            [WORD],
        )
        .expect("the put");
        drop(store);
        let keys = f.c.join("keys");
        let mut store =
            open_for_writing(&f.file, &keys, &opened::engine_provider()).expect("open again");
        forget(&mut store, &both());
        drop(store);
        assert!(!holds_the_word(&f.c), "{prompt}");
    }
}

/// The versions of a forgotten memory leave the table and the log, salt and
/// commitment with them; another memory's stay.
#[test]
fn the_versions_of_a_forgotten_memory_go_with_it() {
    let (f, mut store) = fresh("versions");
    three(&mut store);
    for n in [1, 2] {
        let row = json!({"memory_id": ulid(n, "01M"), "id": ulid(9, "01M"), "parents_json": [],
                         "split_from_json": [], "device": "1".repeat(64),
                         "commitment": format!("{n}").repeat(64), "salt": format!("salt{n}"),
                         "signature": "5".repeat(128)});
        put_signed(&mut store, "version", row);
    }
    forget(&mut store, &[ulid(1, "01M")]);
    let conn = Connection::open(&f.file).expect("open");
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).expect("count") };
    assert_eq!(count("SELECT count(*) FROM versions"), 1);
    assert_eq!(
        count("SELECT count(*) FROM versions WHERE salt = 'salt2'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM log WHERE instr(payload, 'salt1')"),
        0
    );
    assert_eq!(
        count("SELECT count(*) FROM log WHERE instr(payload, 'salt2')"),
        1
    );
}
