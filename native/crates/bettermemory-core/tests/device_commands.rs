//! `bettermemory device` as two people at two terminals use it. Each command
//! runs on a terminal of its own, and a program in the place of `ssh` runs
//! `bettermemory sync answer` over the other store.
//!
//! `sync` finds no store on Windows yet.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::paired::{m, unpaired, Paired};
use common::stores::{scratch, Scratch};

const BIN: &str = env!("CARGO_BIN_EXE_bettermemory");

/// Runs a command on a terminal and answers each question it asks there.
const TERMINAL: &str = r#"
import os, pty, sys
answer, command = sys.argv[1], sys.argv[2:]
pid, fd = pty.fork()
if pid == 0:
    os.execv(command[0], command)
said = b""
while True:
    try:
        read = os.read(fd, 4096)
    except OSError:
        break
    if not read:
        break
    said += read
    sys.stdout.buffer.write(read)
    sys.stdout.buffer.flush()
    if said.endswith(b"Type yes: "):
        said = b""
        os.write(fd, answer.encode() + b"\n")
_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status) & 0xff)
"#;

/// A home whose `ssh` reaches `other`'s store.
struct Home(Scratch);

impl Home {
    fn new(name: &str, other: &Path) -> Home {
        let home = scratch(name);
        let ssh = home.0.join("ssh");
        let script = format!(
            "#!/bin/sh\nBETTERMEMORY_DIR='{0}' BETTERMEMORY_KEYS_DIR='{0}/keys' exec '{BIN}' \
             sync answer\n",
            other.display()
        );
        fs::write(&ssh, script).expect("written");
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).expect("set");
        Home(home)
    }

    fn command(&self, store: &Path, program: &[&str], words: &[&str]) -> Command {
        let home = &self.0 .0;
        let path = std::env::var("PATH").unwrap_or_default();
        let mut command = Command::new(program[0]);
        command
            .args(&program[1..])
            .args(words)
            .current_dir(home)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("PATH", format!("{}:{path}", home.display()))
            .env("BETTERMEMORY_STATE_DIR", home.join("state"))
            .env("BETTERMEMORY_DIR", store)
            .env("BETTERMEMORY_KEYS_DIR", store.join("keys"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Without a terminal: the status, and all it said.
    fn runs(&self, store: &Path, words: &[&str]) -> (Option<i32>, String) {
        said(self.command(store, &[BIN], words).spawn().expect("run"))
    }

    /// On one, where every question gets `answer`.
    fn sits(&self, store: &Path, answer: &str, words: &[&str]) -> Child {
        let program = ["python3", "-c", TERMINAL, answer, BIN];
        self.command(store, &program, words).spawn().expect("run")
    }
}

fn said(child: Child) -> (Option<i32>, String) {
    let output = child.wait_with_output().expect("it ends");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (
        output.status.code(),
        text(&output.stdout) + &text(&output.stderr),
    )
}

/// Does somebody wait to be added there?
fn waits(store: &Path) -> bool {
    let keys = fs::read_dir(store.join("keys")).expect("the keys");
    keys.flatten()
        .any(|file| file.path().extension().is_some_and(|of| of == "join"))
}

struct Two {
    d: [Paired; 2],
    homes: [Home; 2],
}

impl Two {
    fn new(name: &str) -> Two {
        let d = ["a", "b"].map(|one| unpaired(&format!("{name}-{one}")));
        let homes = [1, 0].map(|other| Home::new(&format!("{name}-home"), &d[other].c));
        Two { d, homes }
    }

    fn runs(&self, at: usize, words: &[&str]) -> (Option<i32>, String) {
        self.homes[at].runs(&self.d[at].c, words)
    }

    fn sits(&self, at: usize, answer: &str, words: &[&str]) -> Child {
        self.homes[at].sits(&self.d[at].c, answer, words)
    }

    /// The second device waits, and the first adds it.
    fn pairs(&self, answers: [&str; 2]) -> [(Option<i32>, String); 2] {
        let joins = self.sits(1, answers[1], &["device", "join"]);
        let until = Instant::now() + Duration::from_secs(20);
        while !waits(&self.d[1].c) {
            assert!(Instant::now() < until, "nobody waits");
            std::thread::sleep(Duration::from_millis(20));
        }
        let words = ["device", "add", "hub", "hub.local", "--as", "mac"];
        let added = said(self.sits(0, answers[0], &words));
        [added, said(joins)]
    }
}

fn six(said: &str) -> Vec<&str> {
    let line = said
        .lines()
        .find(|line| line.starts_with("    ") && line.split(' ').count() == 10);
    line.expect("six words").split_whitespace().collect()
}

#[test]
fn two_people_pair_their_devices() {
    let mut two = Two::new("device-pair");
    two.d[0].write(1, "the kettle");
    two.d[1].write(2, "the ladder");
    let (code, none) = two.runs(0, &["device", "list"]);
    assert_eq!(code, Some(0));
    assert_eq!(none, "This device is not paired with another.\n");
    let [added, joined] = two.pairs(["yes", "yes"]);
    assert_eq!(
        (added.0, joined.0),
        (Some(0), Some(0)),
        "{added:?} {joined:?}"
    );
    assert_eq!(six(&added.1), six(&joined.1));
    assert!(added
        .1
        .ends_with("hub is added. `bettermemory sync now hub.local` syncs with it.\n"));
    assert!(joined
        .1
        .ends_with("This device is added. mac keeps the list.\n"));
    assert!(!waits(&two.d[1].c));
    let list = |at| two.runs(at, &["device", "list"]);
    assert_eq!(
        list(0),
        (
            Some(0),
            "mac (this device, keeps the list)\nhub\n".to_owned()
        )
    );
    assert_eq!(
        list(1),
        (
            Some(0),
            "mac (keeps the list)\nhub (this device)\n".to_owned()
        )
    );
    let (code, synced) = two.runs(0, &["sync", "now", "hub.local"]);
    assert_eq!(code, Some(0), "{synced}");
    assert!(
        synced.contains("Both devices hold the same now."),
        "{synced}"
    );
    assert_eq!(two.d[0].all(), two.d[1].all());

    // Without a terminal nothing is taken back, and only a whole yes is one.
    let remove = ["device", "remove", "hub"];
    assert_eq!(two.runs(0, &remove).0, Some(2));
    assert_eq!(said(two.sits(0, "y", &remove)).0, Some(1));
    assert_eq!(two.runs(0, &["device", "list"]).1.lines().count(), 2);
    // Nor can the one that does not keep the list.
    let (code, why) = said(two.sits(1, "yes", &["device", "remove", "mac"]));
    assert_eq!(code, Some(1), "{why}");
    let (code, why) = said(two.sits(0, "yes", &remove));
    assert_eq!(code, Some(0), "{why}");
    assert_eq!(
        two.runs(0, &["device", "list"]).1,
        "mac (this device, keeps the list)\n1 device was removed.\n"
    );
    assert_eq!(two.runs(0, &["sync", "now", "hub.local"]).0, Some(1));
    let (code, why) = said(two.sits(1, "yes", &["device", "reset"]));
    assert_eq!(code, Some(0), "{why}");
    assert_eq!(two.runs(1, &["device", "list"]).1, none);
    let [added, joined] = two.pairs(["yes", "yes"]);
    assert_eq!(
        (added.0, joined.0),
        (Some(0), Some(0)),
        "{added:?} {joined:?}"
    );
    assert_eq!(two.d[0].all().len(), 2);
    two.d.iter().for_each(Paired::sound);
}

/// A no on either screen pairs nothing, and both are told.
#[test]
fn one_no_is_enough() {
    let two = Two::new("device-no");
    for answers in [["yes", "no"], ["no", "yes"], ["YES!", "yes"]] {
        for (code, said) in two.pairs(answers) {
            assert_eq!(code, Some(1), "{said}");
            assert!(said.contains("nothing was paired"), "{said}");
        }
        for at in 0..2 {
            let list = two.runs(at, &["device", "list"]);
            assert_eq!(list.1, "This device is not paired with another.\n");
        }
    }
}

/// What is wrong is said before anybody compares words, and nobody is asked
/// where there is no terminal.
#[test]
fn what_is_missing_is_said() {
    let two = Two::new("device-missing");
    let add = ["device", "add", "hub", "hub.local"];
    let (code, why) = said(two.sits(0, "yes", &add));
    assert_eq!(code, Some(1));
    assert!(
        why.contains("run `bettermemory device join` on it first"),
        "{why}"
    );
    for words in [&add[..], &["device", "join"], &["device", "reset"]] {
        let (code, why) = two.runs(0, words);
        assert_eq!(code, Some(2));
        assert_eq!(
            why,
            "bettermemory: this asks a question, so it has to run in a terminal\n"
        );
    }
    for words in [
        &["device"][..],
        &["device", "add", "hub"],
        &["device", "add", "-x", "hub"],
    ] {
        assert_eq!(two.runs(0, words).0, Some(2), "{words:?}");
    }
    let (code, why) = two.runs(0, &["device", "add", "hub", "hub;id"]);
    assert_eq!(code, Some(2));
    assert!(why.contains("not a device to call"), "{why}");
    // One that was killed while it waited leaves its place to the next, and
    // a sync goes on without it.
    let keys = two.d[1].c.join("keys");
    let id = two.d[1].store.store_id().to_owned();
    fs::write(keys.join(format!("{id}.join")), "/tmp/none/s").expect("left");
    assert_eq!(two.runs(0, &["sync", "now", "hub.local"]).0, Some(1));
    fs::remove_file(keys.join(format!("{id}.join"))).expect("left");
}

/// More was forgotten elsewhere than goes in a day. The owner is asked, and a
/// yes lets it go.
#[test]
fn a_yes_lets_a_mass_forget_go() {
    let mut two = Two::new("device-many");
    for n in 1..=30 {
        two.d[0].write(n, &format!("kettle {n}"));
    }
    let [added, _] = two.pairs(["yes", "yes"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    let now = ["sync", "now", "hub.local"];
    assert_eq!(two.runs(0, &now).0, Some(0));
    assert_eq!(two.d[1].all().len(), 30);
    let ids: Vec<String> = (1..=30).map(m).collect();
    two.d[0].forget_ids(&ids);
    // The one that keeps the list says it for the other.
    let (code, why) = said(two.sits(0, "no", &now));
    assert_eq!(code, Some(0), "{why}");
    assert!(why.contains("Kept on hub for the same reason"), "{why}");
    assert_eq!(two.d[1].all().len(), 30);
    let (code, why) = said(two.sits(0, "yes", &now));
    assert_eq!(code, Some(0), "{why}");
    assert_eq!(two.d[1].all().len(), 0, "{why}");
}
