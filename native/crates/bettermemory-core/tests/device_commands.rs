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
use common::pairing::{closed, without_keys};
use common::stores::{scratch, Scratch};

const BIN: &str = env!("CARGO_BIN_EXE_bettermemory");

/// Runs a command on a terminal and answers each question it asks there: with
/// the next of the answers between `|`, and with the last from then on. `~` is
/// a line end. `INT` is Ctrl-C while it waits.
const TERMINAL: &str = r#"
import os, pty, signal, sys
answer, command = sys.argv[1], sys.argv[2:]
pid, fd = pty.fork()
if pid == 0:
    # A program that was started in the background ignores it.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    os.execv(command[0], command)
said = b""
answers = answer.split("|")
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
    if answer == "INT" and b"Ctrl-C stops this" in said:
        said = b""
        os.write(fd, b"\x03")
    if said.endswith(b"Type yes: "):
        said = b""
        os.write(fd, answers[0].replace("~", "\n").encode() + b"\n")
        answers = answers[1:] or answers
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
    keys.flatten().any(|file| {
        let is_note = file.path().extension().is_some_and(|of| of == "join");
        is_note && file.metadata().is_ok_and(|note| note.len() > 0)
    })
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

    /// The second device waits.
    fn joins(&self, answer: &str) -> Child {
        let joins = self.sits(1, answer, &["device", "join"]);
        let until = Instant::now() + Duration::from_secs(20);
        while !waits(&self.d[1].c) {
            assert!(Instant::now() < until, "nobody waits");
            std::thread::sleep(Duration::from_millis(20));
        }
        joins
    }

    /// The second device waits, and the first adds it.
    fn pairs(&self, answers: [&str; 2]) -> [(Option<i32>, String); 2] {
        let joins = self.joins(answers[1]);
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
    // Both are told before they say yes.
    for said in [&added.1, &joined.1] {
        let told = said.find("no earlier version of bettermemory can open");
        assert!(
            told.is_some_and(|at| at < said.find("Type yes").expect("asked")),
            "{said}"
        );
    }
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
    assert!(why.contains("which is mac"), "{why}");
    for name in ["nobody", "mac"] {
        let (code, why) = said(two.sits(0, "yes", &["device", "remove", name]));
        assert_eq!(code, Some(1), "{why}");
        assert!(!why.contains("Type yes"), "{why}");
    }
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
        why.contains("to add it, run `bettermemory device join` on it first"),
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
    // Both would have one name.
    let same = ["device", "add", "mac", "hub.local", "--as", "mac"];
    let (code, why) = said(two.sits(0, "yes", &same));
    assert_eq!(code, Some(1));
    assert!(why.contains("give it another name with --as"), "{why}");
    // One that is no name is said to be before anybody is called.
    let (code, why) = said(two.sits(0, "yes", &["device", "add", "My_Hub", "hub.local"]));
    assert_eq!(code, Some(1));
    assert!(why.contains("a device's name is 1 to 32"), "{why}");
    assert!(!why.contains("device join"), "{why}");
}

/// The new device waits on, whoever else calls it: a sync is told so, and it
/// can still be added.
#[test]
fn a_sync_does_not_end_the_wait() {
    let two = Two::new("device-waits");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let joins = two.joins("yes");
    // A second window cannot wait as well.
    let (code, why) = said(two.sits(1, "yes", &["device", "join"]));
    assert_eq!(code, Some(1));
    assert!(why.contains("it waits already"), "{why}");
    let (code, why) = two.runs(0, &["sync", "now", "hub.local"]);
    assert_eq!(code, Some(1));
    assert!(
        why.contains("this device waits to be added, and does not sync now"),
        "{why}"
    );
    let words = ["device", "add", "hub", "hub.local"];
    let added = said(two.sits(0, "yes", &words));
    assert_eq!(added.0, Some(0), "{added:?}");
    let joined = said(joins);
    assert_eq!(joined.0, Some(0), "{joined:?}");
    assert!(joined.1.contains("Still waiting."), "{joined:?}");
}

/// One that was stopped while it waited holds up nobody after it, also where
/// another user has taken the place that it had.
#[test]
fn a_wait_that_was_stopped_leaves_nothing_behind() {
    use std::os::unix::net::UnixListener;

    let two = Two::new("device-stopped");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let sync = ["sync", "now", "hub.local"];
    let stopped = two.sits(1, "INT", &["device", "join"]);
    assert_ne!(said(stopped).0, Some(0));
    let keys = two.d[1].c.join("keys");
    let note = keys.join(format!("{}.join", two.d[1].store.store_id()));
    let socket = fs::read_to_string(&note).expect("what it left");
    assert_eq!(two.runs(0, &sync).0, Some(0));
    // The next one clears its place away, and leaves none.
    let added = two.pairs(["yes", "yes"]);
    assert!(!Path::new(&socket).exists());
    assert!(added[1].1.contains("This device is added."), "{added:?}");
    assert_eq!(fs::read(&note).expect("the note"), b"");

    // A place that others get into is none of this owner's.
    let place = scratch("device-place");
    let taken = place.0.join("s");
    let _listens = UnixListener::bind(&taken).expect("bound");
    fs::set_permissions(&place.0, fs::Permissions::from_mode(0o755)).expect("set");
    fs::write(&note, taken.display().to_string()).expect("written");
    let held = fs::File::open(&note).expect("the note");
    held.lock().expect("locked");
    assert_eq!(two.runs(0, &sync).0, Some(0));
}

/// Memories from before a new key are asked about on their own, after the
/// pairing: a yes that was typed before is not one to that, and the device
/// does not wait to be added any more.
#[test]
fn what_is_from_before_a_key_needs_a_yes_of_its_own() {
    let mut two = Two::new("device-before");
    two.d[1].write(2, "the ladder");
    closed(&mut two.d[1], without_keys);
    let [added, joined] = two.pairs(["yes", "yes~yes|no"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    assert_eq!(joined.0, Some(0), "{joined:?}");
    assert!(joined.1.contains(&format!("  {}\n", m(2))), "{joined:?}");
    assert!(!joined.1.contains("will sync too"), "{joined:?}");
}

/// The one that keeps the list is told what a reset of it means.
#[test]
fn a_reset_says_what_it_does() {
    let two = Two::new("device-reset");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let reset = ["device", "reset"];
    let (code, no) = said(two.sits(0, "no", &reset));
    assert_eq!(code, Some(1));
    assert!(no.contains("nothing was changed"), "{no}");
    let (code, hub) = said(two.sits(1, "yes", &reset));
    assert_eq!(code, Some(0));
    assert!(
        hub.contains("On the device that keeps the list, remove"),
        "{hub}"
    );
    let (code, mac) = said(two.sits(0, "yes", &reset));
    assert_eq!(code, Some(0));
    assert!(mac.contains("This device keeps the list."), "{mac}");
    assert!(!mac.contains("remove its old name"), "{mac}");
    let paired = two.pairs(["yes", "yes"]);
    assert_eq!((paired[0].0, paired[1].0), (Some(0), Some(0)), "{paired:?}");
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
    // What the yes was asked for: each of them, and how many.
    let asked = why.split("Type yes").next().expect("the question");
    assert!(ids.iter().all(|id| asked.contains(id.as_str())), "{asked}");
    assert!(asked.contains("Forget these 30 memories"), "{asked}");
}
