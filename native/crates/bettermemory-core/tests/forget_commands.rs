//! `bettermemory sync forget` and `sync prune`: a forget and a prune that
//! every paired device hears of, by hand and as the Python build asks for
//! them.
#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::writers::Relink;
use common::brake::meet;
use common::created::{reference_command, reference_python};
use common::devices::{said, Two, BIN};
use common::owner::owner;
use common::paired::{m, provider, Paired, AT};
use common::parity::record;
use serde_json::{json, Value};

const NOW: [&str; 3] = ["sync", "now", "hub.local"];
const WORD: &str = "quaggazephyr";

impl Paired {
    fn removes(&mut self, id: &str) {
        self.store
            .tombstone(&mut provider(), id, "stale", None, None)
            .expect("removed");
    }

    fn restores(&mut self, id: &str) {
        self.store
            .restore(&mut provider(), id, None, Relink::default())
            .expect("restored");
    }

    /// The files that have `word` in them. Another process reads them: this
    /// one has the store open, and would drop its locks with a file it closes.
    fn files_with(&self, word: &str) -> String {
        let output = Command::new("grep")
            .args(["-rlF", word])
            .arg(&self.c)
            .output()
            .expect("run");
        String::from_utf8(output.stdout).expect("names")
    }
}

/// A pair that synced `memories` of the first device.
fn synced(name: &str, memories: u64) -> Two {
    let mut two = Two::new(name);
    for n in 1..=memories {
        two.d[0].write(n, &format!("{WORD} {n}"));
    }
    let [added, joined] = two.pairs(["yes", "yes"]);
    assert_eq!((added.0, joined.0), (Some(0), Some(0)), "{added:?}");
    syncs(&two);
    two
}

fn syncs(two: &Two) -> String {
    let (code, said) = two.runs(0, &NOW);
    assert_eq!(code, Some(0), "{said}");
    said
}

/// What the Python build reads: one line, and nothing beside it.
fn answered(two: &Two, at: usize, code: i32, words: &[&str]) -> Value {
    let store = two.d[at].file.display().to_string();
    let keys = two.d[at].c.join("keys").display().to_string();
    let place = ["--json", "--store", &store, "--keys", &keys];
    // The settings name another store: the one that is asked for counts.
    let nowhere = Path::new("/nonexistent");
    let words = [words, &place].concat();
    let (got, said) = two.homes[at].runs(nowhere, &words);
    assert_eq!(got, Some(code), "{said}");
    assert_eq!(said.matches('\n').count(), 1, "{said}");
    serde_json::from_str(&said).expect("json")
}

#[test]
fn a_forget_on_one_device_is_one_on_the_other() {
    let mut two = synced("forget-one", 4);
    assert!(!two.d[0].files_with(&format!("{WORD} 1")).is_empty());
    let (code, told) = two.runs(1, &["sync", "forget", &m(1)]);
    assert_eq!(code, Some(0), "{told}");
    assert_eq!(
        told,
        "1 memory forgotten for good.\nYour other devices forget it when they sync next.\n"
    );
    let done = answered(
        &two,
        1,
        0,
        &["sync", "forget", &m(2), &m(3), "--session", "s9"],
    );
    assert_eq!(done["forgotten"], json!([m(2), m(3)]));
    assert_eq!(done["cleared"], json!(true));
    let of_session = "SELECT DISTINCT session FROM log WHERE kind = 'forget_put' \
                      AND session IS NOT NULL";
    assert_eq!(two.d[1].texts(of_session), ["s9"]);
    let told = syncs(&two);
    assert!(told.contains("3 memories forgotten elsewhere"), "{told}");
    for d in &mut two.d {
        assert_eq!(d.all().keys().collect::<Vec<_>>(), [&m(4)]);
        for n in 1..=3 {
            assert_eq!(d.files_with(&format!("{WORD} {n}")), "");
        }
        d.sound();
    }
}

/// All of them or none, and why is told to a person and to the Python build.
#[test]
fn a_forget_that_cannot_be_changes_nothing() {
    let mut two = synced("forget-none", 1);
    let (code, why) = two.runs(0, &["sync", "forget", &m(1), &m(9)]);
    assert_eq!(code, Some(1));
    assert_eq!(why, format!("bettermemory: there is no memory {}\n", m(9)));
    let no = answered(&two, 0, 1, &["sync", "forget", &m(9)]);
    assert_eq!(no["refused"], json!("NotFoundError"));
    assert_eq!(two.d[0].all().len(), 1);
    // One it never held is kept out from then on, where that is asked.
    let done = answered(&two, 0, 0, &["sync", "forget", "--missing-ok", &m(9)]);
    assert_eq!(done["forgotten"], json!([m(9)]));
    syncs(&two);
    assert!(two.d[1].forgotten().contains(&m(9)));
    for words in [
        &["sync", "forget"][..],
        &["sync", "forget", "--all"],
        &["sync", "forget", &m(1), "--dry-run"],
        &["sync", "prune"],
        &["sync", "prune", "--older-than", "0"],
        &["sync", "prune", "--older-than", "1", &m(1)],
    ] {
        assert_eq!(two.runs(0, words).0, Some(2), "{words:?}");
    }
    assert_eq!(two.d[0].all().len(), 1);
    let (code, why) = two.homes[0].runs(Path::new("/nonexistent"), &["sync", "forget", &m(1)]);
    assert_eq!(code, Some(3), "{why}");
}

/// A prune takes what every device has heard was removed, and says what it
/// leaves and for whom.
#[test]
fn a_prune_waits_until_every_device_has_heard() {
    let mut two = synced("forget-prune", 5);
    let prune = ["sync", "prune", "--older-than", "30"];
    let none = "No memory was removed more than 30 days ago.\n";
    assert_eq!(two.runs(0, &prune), (Some(0), none.to_owned()));
    for n in [1, 2] {
        two.d[0].removes(&m(n));
    }
    let (code, told) = two.runs(0, &prune);
    assert_eq!(code, Some(0), "{told}");
    assert!(
        told.starts_with("2 memories removed more than 30 days ago stay"),
        "{told}"
    );
    assert!(told.contains("from this one: hub."), "{told}");
    let kept = answered(&two, 0, 0, &prune);
    assert_eq!(kept["unheard"], json!([m(1), m(2)]));
    assert_eq!(kept["waits_for"], json!(["hub"]));
    syncs(&two);
    // One is removed after that, and one is there again.
    two.d[0].removes(&m(3));
    two.d[0].restores(&m(2));
    let would = answered(&two, 0, 0, &[&prune[..], &["--dry-run"]].concat());
    assert_eq!(would["forgotten"], json!([m(1)]));
    let tombstones = "SELECT id FROM tombstones ORDER BY id";
    assert_eq!(two.d[0].texts(tombstones), [m(1), m(3)]);
    let did = answered(&two, 0, 0, &prune);
    assert_eq!(did, would);
    assert_eq!(did["unheard"], json!([m(3)]));
    assert_eq!(two.d[0].texts(tombstones), [m(3)]);
    assert_eq!(two.d[0].files_with(&format!("{WORD} 1")), "");
    syncs(&two);
    assert_eq!(two.d[1].texts(tombstones), [m(3)]);
    assert_eq!(two.d[1].files_with(&format!("{WORD} 1")), "");
    // The other end of that sync has heard as much of this one.
    assert_eq!(answered(&two, 1, 0, &prune)["forgotten"], json!([m(3)]));
    assert_eq!(two.d[1].all().len(), 3);
    // A new device has heard of nothing.
    two.d[0].removes(&m(4));
    syncs(&two);
    for (at, words) in [
        (0, &["device", "remove", "hub"][..]),
        (1, &["device", "reset"]),
    ] {
        let done = said(two.sits(at, "yes", words));
        assert_eq!(done.0, Some(0), "{done:?}");
    }
    let again = two.pairs(["yes", "yes"]);
    assert_eq!(again[0].0, Some(0), "{again:?}");
    let kept = answered(&two, 0, 0, &prune);
    assert_eq!(kept["forgotten"], json!([]));
    assert_eq!(kept["unheard"], json!([m(4)]));
    two.d.iter().for_each(Paired::sound);
}

/// Stands in the place of `ssh` and holds the caller's first question about
/// forgets back until a file is there.
const HOLDS: &str = r#"
import os, subprocess, sys, threading, time
asked, go, store, program = sys.argv[1:5]
env = dict(os.environ, BETTERMEMORY_DIR=store, BETTERMEMORY_KEYS_DIR=store + "/keys")
there = subprocess.Popen(
    [program, "sync", "answer"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env
)
def back():
    while read := os.read(there.stdout.fileno(), 65536):
        os.write(1, read)
    os.close(1)
thread = threading.Thread(target=back)
thread.start()
heard, held = b"", False
while read := os.read(0, 65536):
    heard += read
    if not held and b'"forgets"' in heard:
        held = True
        open(asked, "w").close()
        while not os.path.exists(go):
            time.sleep(0.01)
    there.stdin.write(read)
    there.stdin.flush()
there.stdin.close()
thread.join()
sys.exit(there.wait())
"#;

/// What another program removes while the two talk has no version yet, and is
/// not heard of there, though both compare the same. A prune leaves it, on
/// either end, and what the other device did to the memory since stands.
#[test]
fn a_removal_in_the_middle_of_a_sync_is_not_taken_for_heard() {
    for at in [0, 1] {
        let mut two = synced(&format!("forget-middle-{at}"), 2);
        let home = two.homes[0].0 .0.clone();
        let (asked, go) = (home.join("asked"), home.join("go"));
        let (holds, ssh) = (home.join("holds.py"), home.join("ssh"));
        std::fs::write(&holds, HOLDS).expect("written");
        let script = |path: &Path| format!("'{}'", path.display());
        let words = [&holds, &asked, &go, &two.d[1].c].map(|path| script(path));
        let plain = std::fs::read(&ssh).expect("the script");
        let held = format!("#!/bin/sh\nexec python3 {} '{BIN}'\n", words.join(" "));
        std::fs::write(&ssh, held).expect("written");
        let sync = two.homes[0].command(&two.d[0].c, &[BIN], &NOW).spawn();
        let sync = sync.expect("run");
        let until = Instant::now() + Duration::from_secs(20);
        while !asked.exists() {
            assert!(Instant::now() < until, "nobody asks");
            std::thread::sleep(Duration::from_millis(10));
        }
        two.d[at].removes(&m(1));
        std::fs::write(&go, "").expect("written");
        let (code, told) = said(sync);
        assert_eq!(code, Some(0), "{told}");
        std::fs::write(&ssh, plain).expect("written");
        let other = 1 - at;
        assert!(two.d[other].texts("SELECT id FROM tombstones").is_empty());
        two.d[other].write(1, "the owner's edit");
        let kept = answered(&two, at, 0, &["sync", "prune", "--older-than", "30"]);
        assert_eq!(kept["unheard"], json!([m(1)]), "{at}: {kept}");
        syncs(&two);
        let edit = "SELECT body FROM memories WHERE body LIKE 'the owner%'";
        for d in &two.d {
            assert_eq!(d.texts(edit), ["the owner's edit"], "{at}");
        }
    }
}

/// A prune that cannot go on says what it did, and leaves no word of that.
#[test]
fn a_prune_that_stops_part_way_says_what_it_did() {
    let mut two = synced("forget-part", 101);
    for n in 1..=101 {
        two.d[0].removes(&m(n));
    }
    syncs(&two);
    // The second batch is the last one alone, and it does not go.
    let trigger = format!(
        "CREATE TEMP TRIGGER stops BEFORE DELETE ON tombstones WHEN old.id = '{}' \
         BEGIN SELECT RAISE(ABORT, 'it stops here'); END",
        m(101)
    );
    let conn = two.d[0].store.connection();
    conn.execute_batch(&trigger).expect("made");
    // What was removed a day from now on, by the clock of the test.
    let day = -86_400_000_000;
    let done = two.d[0]
        .store
        .prune_everywhere(&mut provider(), day, false, None);
    let done = done.expect("a part");
    assert_eq!((done.ids.len(), done.residue.cleared()), (100, true));
    let why = done.stopped.expect("why");
    assert_eq!(why, "IntegrityError");
    assert_eq!(two.d[0].files_with(&format!("{WORD} 100")), "");
    // One that did nothing at all is an error. The rewrite of the file took
    // the trigger with it.
    let conn = two.d[0].store.connection();
    let again = trigger.replace("TRIGGER", "TRIGGER IF NOT EXISTS");
    conn.execute_batch(&again).expect("made");
    let none = two.d[0]
        .store
        .prune_everywhere(&mut provider(), day, false, None);
    assert!(none.is_err(), "{none:?}");
    let conn = two.d[0].store.connection();
    conn.execute_batch("DROP TRIGGER stops").expect("dropped");
    let prune = ["sync", "prune", "--older-than", "30"];
    let done = answered(&two, 0, 0, &prune);
    assert_eq!(done["forgotten"], json!([m(101)]));
    assert_eq!(done["stopped"], json!(null));
}

/// A removed memory whose copy of the other side of a conflict was not
/// removed stays, since the copy would go with it.
#[test]
fn a_prune_takes_no_side_of_a_conflict_that_was_not_removed() {
    let mut two = synced("forget-beside", 1);
    two.d[0].write(1, "the kettle is in the attic");
    two.d[1].write(1, "the kettle is in the cellar");
    let told = syncs(&two);
    assert!(told.contains("the other is kept"), "{told}");
    let both: Vec<String> = two.d[0].all().into_keys().collect();
    let [one, copy] = both.as_slice() else {
        panic!("{both:?}")
    };
    assert_eq!(*one, m(1));
    let no = answered(&two, 0, 1, &["sync", "forget", one]);
    assert_eq!(no["refused"], json!("CopiesHeldError"));
    let why = no["why"].as_str().expect("why");
    assert!(
        why.contains(copy.as_str()) && why.contains("forget that one first"),
        "{why}"
    );
    two.d[0].removes(one);
    syncs(&two);
    let prune = ["sync", "prune", "--older-than", "30"];
    let kept = answered(&two, 0, 0, &prune);
    assert_eq!(kept["beside"], json!([one]));
    assert_eq!(kept["forgotten"], json!([]));
    assert_eq!(two.d[0].all().len(), 2);
    // Once both are removed, both go, whichever is met first.
    two.d[0].removes(copy);
    assert_eq!(answered(&two, 0, 0, &prune)["unheard"], json!(both));
    syncs(&two);
    let gone = answered(&two, 0, 0, &prune);
    assert_eq!(
        gone["forgotten"].as_array().expect("ids").len(),
        2,
        "{gone}"
    );
    assert_eq!(gone["beside"], json!([]));
    syncs(&two);
    assert!(two.d[1].all().is_empty());
}

/// The Python build has no key to sign with, and hands the forget over.
const REMOVES: &str = r#"
import asyncio, sys
from datetime import timedelta
from pathlib import Path
from bettermemory import native_program
from bettermemory.doctor_sync import read_sync
from bettermemory.config import BehaviorConfig, Config, StorageConfig
from bettermemory.server import build_server
from bettermemory.store import Store

native_program.PROGRAM = Path(sys.argv[1])
store = Store.open(Path(sys.argv[2]), keys_dir=Path(sys.argv[2]) / "keys")
others = read_sync(store).devices
assert [device.name for device in others] == ["hub"] and others[0].synced_at, others
config = Config(storage=StorageConfig(directory=sys.argv[2]), behavior=BehaviorConfig())
server = build_server(config=config, store=store)
said = asyncio.run(server.call_tool("memory_remove", {"id": sys.argv[3]}))
assert "forgotten" in str(said), said
assert not store.has_memory(sys.argv[3])
kept = store.write(content="written after it", scopes=["global"])
assert store.log_verify()["status"] == "ok", store.log_verify()
store.close()
print(kept.id)
"#;

/// The reference, or None with `test` recorded as not run.
fn python(test: &str) -> Option<PathBuf> {
    match reference_python() {
        Ok(python) => Some(python),
        Err(why) => {
            eprintln!("NOT RUN {test}: {why}");
            record(test, "reference Python", "i", 0, &[test.to_owned()], &[why]);
            None
        }
    }
}

#[test]
fn the_python_build_forgets_on_every_device() {
    let Some(python) = python("the_python_build_forgets_on_every_device") else {
        return;
    };
    let mut two = synced("forget-python", 2);
    let home = two.d[0].c.join("home");
    let output = reference_command(&python, &home)
        .args(["-c", REMOVES, BIN])
        .arg(&two.d[0].c)
        .arg(m(1))
        .output()
        .expect("run");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    let after = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    syncs(&two);
    for d in &mut two.d {
        let mut left = vec![m(2), after.clone()];
        left.sort();
        assert_eq!(d.all().into_keys().collect::<Vec<_>>(), left);
        assert!(d.forgotten().contains(&m(1)));
        assert_eq!(d.files_with(&format!("{WORD} 1")), "");
        d.sound();
    }
}

/// Of the 8.x directory: a plain memory, and the only one claude-code wrote.
const OF_8: [&str; 2] = ["01M3DKQK58CTHCC16KV6S5W7AE", "01M3DKQQ2858CTP6XV72WCCECM"];

/// Both devices took the same 8.x directory in, and one of them forgot a
/// memory of it. An import that runs again leaves it out on both, and a
/// rollback on one is a removal on the other, which can still be forgotten.
#[test]
fn no_import_and_no_rollback_brings_a_forgotten_memory_back() {
    let Some(python) = python("no_import_and_no_rollback_brings_a_forgotten_memory_back") else {
        return;
    };
    let mut two = Two::new("forget-import");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/v8/store");
    let runs = |two: &Two, at: usize, words: &[&str]| -> String {
        let d = &two.d[at];
        let output = reference_command(&python, &d.c.join("home"))
            .env("BETTERMEMORY_DIR", &d.c)
            .env("BETTERMEMORY_KEYS_DIR", d.c.join("keys"))
            .args(["-m", "bettermemory"])
            .args(words)
            .output()
            .expect("run");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{words:?}: {err}");
        String::from_utf8(output.stdout).expect("text")
    };
    let migrate = |two: &Two, at: usize| {
        let from = fixture.display().to_string();
        let to = two.d[at].file.display().to_string();
        runs(two, at, &["migrate", "v8", "--from", &from, "--to", &to]);
    };
    for at in [0, 1] {
        migrate(&two, at);
    }
    let paired = two.pairs(["yes", "yes"]);
    assert_eq!(paired[0].0, Some(0), "{paired:?}");
    let told = syncs(&two);
    assert!(told.contains("Both devices hold the same now."), "{told}");
    let all: Vec<String> = two.d[0].all().into_keys().collect();
    let [gone, rolled] = OF_8.map(str::to_owned);
    assert!(all.contains(&gone) && all.contains(&rolled), "{all:?}");
    let (code, why) = two.runs(1, &["sync", "forget", &gone]);
    assert_eq!(code, Some(0), "{why}");
    // On the one that forgot it, before the other has heard, and then there.
    migrate(&two, 1);
    assert!(!two.d[1].all().contains_key(&gone));
    syncs(&two);
    migrate(&two, 0);
    for d in &mut two.d {
        let left: Vec<String> = d.all().into_keys().collect();
        assert_eq!(left.len(), all.len() - 1, "{left:?}");
        assert!(!left.contains(&gone));
    }
    // A rollback is a removal, which an import leaves as it is.
    let rollback = ["rollback", "--by-actor", "claude-code", "--apply", "--yes"];
    runs(&two, 0, &rollback);
    syncs(&two);
    migrate(&two, 1);
    let removed = "SELECT id FROM tombstones";
    for d in &two.d {
        assert!(d.texts(removed).contains(&rolled));
    }
    let (code, why) = two.runs(1, &["sync", "forget", &rolled]);
    assert_eq!(code, Some(0), "{why}");
    syncs(&two);
    for at in [0, 1] {
        migrate(&two, at);
        assert!(!two.d[at].texts(removed).contains(&rolled));
        assert!(two.d[at].forgotten().contains(&rolled));
    }
    let told = syncs(&two);
    assert!(told.contains("Both devices hold the same now."), "{told}");
    two.d.iter().for_each(Paired::sound);
}

/// A prune takes no memory that stands on another device: one that was
/// restored there after both heard of the removal, that was put back with a
/// backup, or that a device brings which came later. It waits for a yes there
/// alone, and holds up no other. A forget by the memory's id takes it.
#[test]
fn a_prune_takes_nothing_that_stands_elsewhere() {
    let mut two = synced("forget-prune-stands", 3);
    for n in [1, 2] {
        two.d[0].removes(&m(n));
    }
    syncs(&two);
    two.d[1].restores(&m(1));
    let prune = ["sync", "prune", "--older-than", "30"];
    let did = answered(&two, 0, 0, &prune);
    assert_eq!(did["forgotten"], json!([m(1), m(2)]));
    // One that takes nothing there goes as well, also the next time.
    let mut ids: std::collections::BTreeSet<_> = [m(2)].into_iter().collect();
    for n in [8, 9] {
        answered(&two, 0, 0, &["sync", "forget", "--missing-ok", &m(n)]);
        ids.insert(m(n));
        let (code, told) = two.runs(0, &NOW);
        assert_eq!(code, Some(0), "{told}");
        assert!(told.contains("Kept on hub"), "{told}");
        assert!(told.contains("do not hold the same yet"), "{told}");
        assert_eq!(two.d[1].forgotten(), ids, "{told}");
        assert_eq!(two.d[1].texts("SELECT id FROM memories"), [m(1), m(3)]);
    }
    assert_eq!(two.d[0].texts("SELECT id FROM memories"), [m(3)]);
    let (code, told) = said(two.sits(0, "yes", &NOW));
    assert_eq!(code, Some(0), "{told}");
    assert!(told.contains("write it as a new memory first"), "{told}");
    assert_eq!(two.d[1].texts("SELECT id FROM memories"), [m(3)]);
    assert_eq!(two.d[0].all(), two.d[1].all());
    // By its id one goes everywhere, whatever was done to it there.
    two.d[0].removes(&m(3));
    syncs(&two);
    two.d[1].restores(&m(3));
    answered(&two, 0, 0, &["sync", "forget", &m(3)]);
    syncs(&two);
    assert_eq!(two.d[1].texts("SELECT id FROM memories").len(), 0);
}

/// One memory that the other device refuses keeps the two apart, and no prune
/// can take that the rest was heard. It says so. Without this device's key it
/// says that.
#[test]
fn a_prune_says_what_holds_it_up() {
    let mut two = synced("forget-prune-apart", 3);
    let secret = format!(
        "the token is ghp_{}",
        "aB3dE5fG7hI9jK1lM3nO5pQ7rS9tU1vW3xY5"
    );
    two.d[0].write(3, &secret);
    two.d[0].removes(&m(1));
    syncs(&two);
    assert_eq!(two.d[1].texts("SELECT id FROM tombstones"), [m(1)]);
    let prune = ["sync", "prune", "--older-than", "30"];
    let kept = answered(&two, 0, 0, &prune);
    assert_eq!(
        (&kept["unheard"], &kept["apart"]),
        (&json!([m(1)]), &json!(["hub"]))
    );
    let (code, told) = two.runs(0, &prune);
    assert_eq!(code, Some(0), "{told}");
    assert!(
        told.contains("The last sync with hub left the two apart"),
        "{told}"
    );
    two.d[0].write(3, "the token is gone");
    syncs(&two);
    let did = answered(&two, 0, 0, &prune);
    assert_eq!(
        (&did["forgotten"], &did["apart"]),
        (&json!([m(1)]), &json!([]))
    );
    let (code, why) = two.runs(0, &["sync", "prune", "--older-than", "99999999"]);
    assert_eq!(code, Some(1), "{why}");
    assert!(why.contains("no memory is that old"), "{why}");
    let keys = two.d[0].c.join("keys");
    let of_a_device = |name: &str| name.contains("device");
    for entry in std::fs::read_dir(keys).expect("the keys") {
        let path = entry.expect("an entry").path();
        if of_a_device(&path.file_name().expect("a name").to_string_lossy()) {
            std::fs::remove_file(path).expect("gone");
        }
    }
    let (code, why) = two.runs(0, &prune);
    assert_eq!(code, Some(1), "{why}");
    assert!(why.contains("its device key is gone"), "{why}");
}

/// What waits for a yes since a prune would take it goes once it is removed
/// there, or once its owner forgets it by its id, on the device that pruned it
/// too.
#[test]
fn what_a_prune_left_elsewhere_ends_without_a_yes() {
    let prune = ["sync", "prune", "--older-than", "30"];
    for way in ["removed", "named"] {
        let mut two = synced(&format!("forget-prune-ends-{way}"), 2);
        two.d[0].removes(&m(1));
        syncs(&two);
        two.d[1].restores(&m(1));
        answered(&two, 0, 0, &prune);
        assert!(syncs(&two).contains("Kept on hub"));
        if way == "removed" {
            two.d[1].removes(&m(1));
        } else {
            let done = answered(&two, 0, 0, &["sync", "forget", &m(1)]);
            assert_eq!(done["forgotten"], json!([m(1)]));
        }
        let told = syncs(&two);
        assert!(
            told.contains("Both devices hold the same now"),
            "{way}: {told}"
        );
        assert_eq!(two.d[1].texts("SELECT id FROM memories"), [m(2)]);
        assert_eq!(two.d[0].all(), two.d[1].all());
    }
}

/// A prune made before the store was paired takes nothing that another device
/// went on from; a forget by the memory's id does.
#[test]
fn a_prune_from_before_the_pairing_takes_nothing_that_stands() {
    for is_pruned in [true, false] {
        let mut two = Two::new(&format!("forget-before-{is_pruned}"));
        for d in &mut two.d {
            d.write(1, "the kettle");
            d.write(2, "the ladder");
            d.removes(&m(1));
            d.removes(&m(2));
        }
        two.d[1].restores(&m(1));
        let (store, reads) = (&mut two.d[0].store, Relink::default());
        if is_pruned {
            let mut clocks = provider();
            clocks.mono = std::iter::repeat_n(0.0, 50).collect();
            let done = store.prune_tombstones(&mut clocks, -1_000_000, None, reads, None);
            assert_eq!(done.expect("pruned").value.len(), 2);
        } else {
            let ids = [m(1), m(2)];
            store
                .forget(&mut provider(), &ids, reads, None)
                .expect("forgotten");
        }
        let [added, joined] = two.pairs(["yes", "yes"]);
        assert_eq!((added.0, joined.0), (Some(0), Some(0)), "{added:?}");
        let told = syncs(&two);
        assert_eq!(told.contains("Kept on hub"), is_pruned, "{told}");
        let left = two.d[1].texts("SELECT id FROM memories");
        assert_eq!(left.len(), usize::from(is_pruned), "{told}");
        assert!(two.d[1].forgotten().contains(&m(2)));
        assert_eq!(two.d[0].texts("SELECT id FROM memories").len(), 0);
    }
}

/// Also one that every device pruned already can be forgotten by its id. They
/// all stay one, and a device that hears of it later is told by either.
#[test]
fn a_pruned_memory_can_be_forgotten_by_its_id() {
    let mut two = synced("forget-pruned-named", 2);
    two.d[0].removes(&m(1));
    syncs(&two);
    answered(&two, 0, 0, &["sync", "prune", "--older-than", "30"]);
    syncs(&two);
    assert!(two.d[1].forgotten().contains(&m(1)));
    let done = answered(&two, 0, 0, &["sync", "forget", &m(1)]);
    assert_eq!(done["forgotten"], json!([m(1)]));
    for _ in 0..2 {
        let told = syncs(&two);
        assert!(told.contains("Both devices hold the same now"), "{told}");
    }
    let no = answered(&two, 0, 1, &["sync", "forget", &m(1)]);
    assert_eq!(no["refused"], json!("NotFoundError"));
    let again = ["sync", "forget", "--missing-ok", &m(1)];
    assert_eq!(answered(&two, 0, 0, &again)["forgotten"], json!([]));
    for d in &mut two.d {
        assert!(d.forgotten().contains(&m(1)));
        d.sound();
    }
}

/// A forget by the memory's id goes on by way of a device where a prune forgot
/// it before.
#[test]
fn a_forget_by_name_goes_past_one_that_a_prune_made() {
    let mut d = owner("forget-past-prune", 3);
    d[0].write(1, "the kettle");
    d[0].write(2, "the ladder");
    for (a, b) in [(0, 1), (0, 2)] {
        meet(&mut d, a, b, AT, &Allowed::default());
    }
    d[0].removes(&m(1));
    for (a, b) in [(0, 1), (0, 2), (0, 1)] {
        meet(&mut d, a, b, AT, &Allowed::default());
    }
    d[2].restores(&m(1));
    let done = d[0]
        .store
        .prune_everywhere(&mut provider(), -1_000_000, false, None);
    assert_eq!(done.expect("pruned").ids, [m(1)]);
    for (a, b) in [(0, 1), (0, 2)] {
        meet(&mut d, a, b, AT, &Allowed::default());
    }
    assert_eq!(d[2].texts("SELECT id FROM memories"), [m(1), m(2)]);
    let named = [m(1)];
    let done = d[1]
        .store
        .forget(&mut provider(), &named, Relink::default(), None);
    assert_eq!(done.expect("forgotten").0.ids, named);
    // From either side, and nothing is left to tell after.
    for (a, b) in [(0, 1), (2, 0)] {
        meet(&mut d, a, b, AT, &Allowed::default());
    }
    assert_eq!(d[2].texts("SELECT id FROM memories"), [m(2)]);
    for (a, b) in [(1, 0), (0, 2), (2, 1)] {
        let ends = meet(&mut d, a, b, AT, &Allowed::default());
        assert!(ends.iter().all(|end| end.same && end.forgotten.is_empty()));
    }
    for one in &mut d {
        assert!(one.forgotten().contains(&m(1)));
        one.sound();
    }
}

/// Two devices edited a memory apart and synced. What `d[1]` typed is a copy
/// of its own then, by its id.
fn split_at_the_second(name: &str) -> (Two, String) {
    for n in 0..20 {
        let mut two = synced(&format!("{name}-{n}"), 1);
        two.d[0].write(1, "the kettle is in the attic");
        two.d[1].write(1, &format!("{WORD} whispered in cellar {n}"));
        syncs(&two);
        let copy = two.d[1].all().into_keys().find(|id| *id != m(1));
        let body = format!("SELECT id FROM memories WHERE body LIKE '{WORD}%'");
        if two.d[1].texts(&body) == copy.iter().cloned().collect::<Vec<_>>() {
            return (two, copy.expect("a copy"));
        }
    }
    panic!("the first one's text is the copy each time")
}

const FORGETS: &str = r#"
import sys
from pathlib import Path
from bettermemory import native_program
from bettermemory.store import Store

native_program.PROGRAM = Path(sys.argv[1])
store = Store.open(Path(sys.argv[2]), keys_dir=Path(sys.argv[2]) / "keys")
done = store.forget([sys.argv[3]])
assert done.cleared, done
assert store.log_verify()["status"] == "ok", store.log_verify()
store.close()
"#;

/// A store that left the others still holds a copy's text under the id of
/// the memory it was split off, where it was typed. The Python build alone
/// does not look there.
#[test]
fn a_store_that_was_reset_forgets_what_the_syncs_made_too() {
    let Some(python) = python("a_store_that_was_reset_forgets_what_the_syncs_made_too") else {
        return;
    };
    let (mut two, copy) = split_at_the_second("forget-reset");
    let (code, told) = said(two.sits(1, "yes", &["device", "reset"]));
    assert_eq!(code, Some(0), "{told}");
    let output = reference_command(&python, &two.d[1].c.join("home"))
        .args(["-c", FORGETS, BIN])
        .arg(&two.d[1].c)
        .arg(&copy)
        .output()
        .expect("run");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    let d = &mut two.d[1];
    assert_eq!(d.files_with(WORD), "");
    assert_eq!(d.all().into_keys().collect::<Vec<_>>(), [m(1)]);
    d.sound();
}

/// The Python build decides on a memory it read, and another program can put
/// it again before the forget has the lock.
#[test]
fn a_memory_that_was_put_again_is_not_forgotten_unread() {
    let mut two = synced("forget-read-at", 2);
    let at = "SELECT log_mac FROM memories ORDER BY id LIMIT 1";
    let read = two.d[0].texts(at).remove(0);
    two.d[0].write(1, "the owner's edit");
    let words = ["sync", "forget", "--read-at", &read, &m(1)];
    let no = answered(&two, 0, 1, &words);
    assert_eq!(no["refused"], json!("ChangedError"));
    let first = "SELECT id FROM memories ORDER BY id LIMIT 1";
    assert_eq!(two.d[0].texts(first), [m(1)]);
    let read = two.d[0].texts(at).remove(0);
    let words = ["sync", "forget", "--read-at", &read, &m(1)];
    assert_eq!(answered(&two, 0, 0, &words)["forgotten"], json!([m(1)]));
    // It is of one memory.
    for more in [&[&m(2)[..]][..], &["--missing-ok"]] {
        assert_eq!(two.runs(0, &[&words[..], more].concat()).0, Some(2));
    }
    let gone = answered(&two, 0, 1, &words);
    assert_eq!(gone["refused"], json!("NotFoundError"));
    let prune = ["sync", "prune", "--older-than", "3", "--read-at", &read];
    assert_eq!(two.runs(0, &prune).0, Some(2));
}

/// What a reader kept a forget from clearing is still owed, and a prune with
/// nothing to take says so, or does it.
#[test]
fn a_prune_clears_what_a_forget_could_not() {
    let two = synced("forget-owed", 2);
    let mut reader = Command::new("python3")
        .args(["-c", HOLDS_A_READ])
        .arg(&two.d[0].file)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run");
    let mut line = [0; 3];
    std::io::Read::read_exact(reader.stdout.as_mut().expect("out"), &mut line).expect("it reads");
    let gone = answered(&two, 0, 0, &["sync", "forget", &m(1)]);
    assert_eq!(gone["cleared"], json!(false));
    assert_eq!(gone["failed"], json!(null));
    let prune = ["sync", "prune", "--older-than", "30"];
    assert_eq!(answered(&two, 0, 0, &prune)["cleared"], json!(false));
    drop(reader.stdin.take());
    assert!(reader.wait().expect("ended").success());
    assert_eq!(answered(&two, 0, 0, &prune)["cleared"], json!(true));
    assert_eq!(two.d[0].files_with(&format!("{WORD} 1")), "");
}

const HOLDS_A_READ: &str = r#"
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1], isolation_level=None)
conn.execute("BEGIN")
conn.execute("SELECT count(*) FROM log").fetchone()
print("in", flush=True)
sys.stdin.read()
"#;
