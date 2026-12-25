//! Two devices whose owner runs `bettermemory` on each, with a program in the
//! place of `ssh` that runs `bettermemory sync answer` over the other store.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::paired::{unpaired, Paired};
use super::stores::{scratch, Scratch};

pub const BIN: &str = env!("CARGO_BIN_EXE_bettermemory");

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
pub struct Home(pub Scratch);

impl Home {
    pub fn new(name: &str, other: &Path) -> Home {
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

    pub fn command(&self, store: &Path, program: &[&str], words: &[&str]) -> Command {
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
    pub fn runs(&self, store: &Path, words: &[&str]) -> (Option<i32>, String) {
        said(self.command(store, &[BIN], words).spawn().expect("run"))
    }

    /// On one, where every question gets `answer`.
    pub fn sits(&self, store: &Path, answer: &str, words: &[&str]) -> Child {
        let program = ["python3", "-c", TERMINAL, answer, BIN];
        self.command(store, &program, words).spawn().expect("run")
    }
}

pub fn said(child: Child) -> (Option<i32>, String) {
    let output = child.wait_with_output().expect("it ends");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (
        output.status.code(),
        text(&output.stdout) + &text(&output.stderr),
    )
}

/// Does somebody wait to be added there?
pub fn waits(store: &Path) -> bool {
    let keys = fs::read_dir(store.join("keys")).expect("the keys");
    keys.flatten().any(|file| {
        let is_note = file.path().extension().is_some_and(|of| of == "join");
        is_note && file.metadata().is_ok_and(|note| note.len() > 0)
    })
}

pub struct Two {
    pub d: [Paired; 2],
    pub homes: [Home; 2],
}

impl Two {
    pub fn new(name: &str) -> Two {
        let d = ["a", "b"].map(|one| unpaired(&format!("{name}-{one}")));
        let homes = [1, 0].map(|other| Home::new(&format!("{name}-home"), &d[other].c));
        Two { d, homes }
    }

    pub fn runs(&self, at: usize, words: &[&str]) -> (Option<i32>, String) {
        self.homes[at].runs(&self.d[at].c, words)
    }

    pub fn sits(&self, at: usize, answer: &str, words: &[&str]) -> Child {
        self.homes[at].sits(&self.d[at].c, answer, words)
    }

    /// The second device waits.
    pub fn joins(&self, answer: &str) -> Child {
        let joins = self.sits(1, answer, &["device", "join"]);
        let until = Instant::now() + Duration::from_secs(20);
        while !waits(&self.d[1].c) {
            assert!(Instant::now() < until, "nobody waits");
            std::thread::sleep(Duration::from_millis(20));
        }
        joins
    }

    /// The second device waits, and the first adds it.
    pub fn pairs(&self, answers: [&str; 2]) -> [(Option<i32>, String); 2] {
        let joins = self.joins(answers[1]);
        let words = ["device", "add", "hub", "hub.local", "--as", "mac"];
        let added = said(self.sits(0, answers[0], &words));
        [added, said(joins)]
    }
}
