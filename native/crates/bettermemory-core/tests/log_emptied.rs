//! A store whose old usage rows `store_usage.empty_old` emptied, read by
//! this build, which writes no such row: every way it reads the log takes a
//! block of them on the word of the `emptied` row, and none that was changed
//! since.

mod common;

use bettermemory_core::history::RowVerifier;
use bettermemory_core::log::erased::{block_sha256, EMPTIED, ERASED_PAYLOAD};
use bettermemory_core::log::{fingerprint, next_row, LogRow, LogSource};
use bettermemory_core::store::keys::load_key_ring;
use bettermemory_core::store::StoreFile;
use common::paired::{unpaired, Paired};
use common::written::{loader, payload};
use rusqlite::{params, Connection};
use serde_json::json;

fn rows(file: &StoreFile) -> Vec<LogRow> {
    let mut out = Vec::new();
    file.each_log_row(&mut |row| {
        out.push(row.clone());
        Ok(())
    })
    .expect("the log")
    .expect("read");
    out
}

/// A store with six shows of a memory, all emptied in two blocks, and a put
/// of it emptied as a repeat.
fn emptied(name: &str) -> Paired {
    let mut p = unpaired(name);
    p.write(1, "the kettle is in the hall");
    p.write(1, "the kettle is in the hall");
    p.write(1, "the kettle is in the hall");
    for n in 0..6 {
        p.event("show", &json!({"id": common::paired::m(1), "n": n}));
    }
    let ring = load_key_ring(&p.c.join("keys"), &p.id).expect("the ring");
    let key = ring.current.expect("a key");
    let log = rows(&StoreFile::open(&p.file).expect("open"));
    let shows: Vec<LogRow> = log.iter().filter(|r| r.kind == "show").cloned().collect();
    let puts: Vec<&LogRow> = log.iter().filter(|r| r.kind == "memory_put").collect();
    let blocks: Vec<_> = shows
        .chunks(3)
        .map(|b| json!([b[0].seq, b[2].seq, block_sha256(b)]))
        .collect();
    let said = json!({"blocks": blocks, "kinds": ["search", "show"],
        "repeats": [[puts[1].seq, puts[1].mac]]});
    let said = payload(&said.to_string());
    let row = next_row(
        log.last(),
        key.bytes(),
        EMPTIED,
        &said,
        None,
        "2001-02-03T04:00:00Z",
    )
    .expect("a row");
    let conn = Connection::open(&p.file).expect("open");
    conn.execute(
        "UPDATE log SET payload = ? WHERE kind = 'show' OR seq = ?",
        params![ERASED_PAYLOAD, puts[1].seq],
    )
    .expect("emptied");
    conn.execute(
        "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) VALUES (?,?,?,?,?,?,?)",
        params![
            row.seq,
            row.ts,
            row.session,
            row.kind,
            row.payload,
            row.prev_mac,
            row.mac
        ],
    )
    .expect("appended");
    p
}

/// What `log verify` says, and the seqs its one pass, its pass in batches
/// and a record's history find changed.
fn verified(p: &Paired) -> (&'static str, usize, [Vec<i64>; 3]) {
    let file = StoreFile::open(&p.file).expect("open");
    let report = file
        .log_verify_loading(&mut loader(p.c.join("keys"), p.id.clone()))
        .expect("verify");
    let ring = load_key_ring(&p.c.join("keys"), &p.id).expect("the ring");
    let name = fingerprint(ring.current.as_ref().expect("a key").bytes());
    let of = |chain: &bettermemory_core::log::ChainReport| -> Vec<i64> {
        let of = |p: &Vec<(&'static str, bettermemory_core::log::ReportValue)>| {
            p.iter().find_map(|(name, value)| match value {
                bettermemory_core::log::ReportValue::Int(seq) if *name == "seq" => Some(*seq),
                _ => None,
            })
        };
        chain.problems.iter().filter_map(of).collect()
    };
    let batched = file
        .verify_chain_in_batches(&ring, &name, 2)
        .expect("in batches");
    assert_eq!(batched.emptied, report.chain.emptied);
    let conn = Connection::open(&p.file).expect("open");
    let rows_of = RowVerifier::new(&conn, &ring, &name).expect("a verifier");
    let fallen = rows(&file)
        .iter()
        .filter(|row| rows_of.verified(row) == Some(false))
        .map(|row| row.seq)
        .collect();
    let found = [of(&report.chain), of(&batched), fallen];
    (report.status, report.chain.emptied, found)
}

#[test]
fn a_log_with_emptied_rows_verifies() {
    let p = emptied("emptied-ok");
    assert_eq!(verified(&p), ("ok", 7, [vec![], vec![], vec![]]));
    let file = StoreFile::open(&p.file).expect("open");
    let said = file.erased().expect("read");
    assert_eq!(said.len(), 1);
    let whole = rows(&file);
    assert_eq!(file.between(3, 5).expect("read"), whole[2..5]);
}

#[test]
fn an_emptied_row_that_was_changed_does_not() {
    let p = emptied("emptied-changed");
    let conn = Connection::open(&p.file).expect("open");
    let shows: Vec<i64> = rows(&StoreFile::open(&p.file).expect("open"))
        .iter()
        .filter(|row| row.kind == "show")
        .map(|row| row.seq)
        .collect();
    conn.execute(
        "UPDATE log SET payload = '{\"n\":9}' WHERE seq = ?",
        [shows[4]],
    )
    .expect("changed");
    let one = vec![shows[4]];
    assert_eq!(
        verified(&p),
        ("tampered", 6, [one.clone(), one.clone(), one])
    );
    conn.execute("UPDATE log SET session = 'x' WHERE seq = ?", [shows[4]])
        .expect("changed");
    let block = shows[3..].to_vec();
    assert_eq!(
        verified(&p),
        ("tampered", 4, [block.clone(), block.clone(), block])
    );
}
