//! Two devices whose owner runs `bettermemory` on each, with a program in the
//! place of `ssh` that runs `bettermemory sync answer` over the other store.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::paired::{unpaired, Paired};
use super::stores::{scratch, Scratch};

pub const BIN: &str = env!("CARGO_BIN_EXE_bettermemory");
/// Plays `ssh`, and a person at a console (`tests/stand_in`).
pub const STAND_IN: &str = env!("CARGO_BIN_EXE_bettermemory-stand-in");

/// What chooses the store at `store`. The command that starts the program on
/// Windows finds it and says so, and the settings count for that one.
pub fn place(store: &Path) -> [(&'static str, std::path::PathBuf); 2] {
    let keys = store.join("keys");
    if cfg!(windows) {
        let file = store.join("memory.sqlite");
        [
            ("BETTERMEMORY_SYNC_STORE", file),
            ("BETTERMEMORY_SYNC_KEYS", keys),
        ]
    } else {
        let dir = store.to_owned();
        [("BETTERMEMORY_DIR", dir), ("BETTERMEMORY_KEYS_DIR", keys)]
    }
}

/// Runs a command on a terminal and answers each question it asks there: with
/// the next of the answers between `|`, and with the last from then on. `~` is
/// a line end. `INT` is Ctrl-C while it waits.
#[cfg(unix)]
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
        let home = Home(scratch(name));
        home.reaches(other);
        home
    }

    /// From now on `ssh` there runs `sync answer` over the store `other`.
    #[cfg(unix)]
    pub fn reaches(&self, other: &Path) {
        self.has_ssh(&format!(
            "BETTERMEMORY_DIR='{0}' BETTERMEMORY_KEYS_DIR='{0}/keys' exec '{BIN}' sync answer",
            other.display()
        ));
    }

    #[cfg(windows)]
    pub fn reaches(&self, other: &Path) {
        self.plays(other, &[&format!("run {BIN}|sync|answer")]);
    }

    /// From now on `ssh` there does these steps of the stand-in, where the
    /// store is `other`.
    pub fn plays(&self, other: &Path, steps: &[&str]) {
        let store = place(other).map(|(name, is)| format!("env {name}={}", is.display()));
        let all = store.iter().map(String::as_str);
        let all: Vec<&str> = all.chain(steps.iter().copied()).collect();
        if cfg!(windows) {
            self.has_ssh(&all.join("\n"));
        } else {
            let all = all.join("' '");
            self.has_ssh(&format!("exec '{STAND_IN}' --play '{all}' ssh \"$@\""));
        }
    }

    /// From now on `ssh` there says `why` and does not get through.
    #[cfg(unix)]
    pub fn reaches_nobody(&self, why: &str) {
        self.has_ssh(&format!("echo '{why}' >&2\nexit 255"));
    }

    #[cfg(windows)]
    pub fn reaches_nobody(&self, why: &str) {
        self.has_ssh(&format!("say {why}\\x0a\nexit 255"));
    }

    #[cfg(unix)]
    fn has_ssh(&self, script: &str) {
        use std::os::unix::fs::PermissionsExt;

        let ssh = self.0 .0.join("ssh");
        fs::write(&ssh, format!("#!/bin/sh\n{script}\n")).expect("written");
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).expect("set");
    }

    #[cfg(windows)]
    fn has_ssh(&self, steps: &str) {
        let ssh = self.0 .0.join("ssh.exe");
        if !ssh.exists() {
            fs::copy(STAND_IN, &ssh).expect("copied");
        }
        fs::write(ssh.with_extension("play"), steps).expect("written");
    }

    pub fn command(&self, store: &Path, program: &[&str], words: &[&str]) -> Command {
        let home = &self.0 .0;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = [home.clone()]
            .into_iter()
            .chain(std::env::split_paths(&path));
        let mut command = Command::new(program[0]);
        command
            .args(&program[1..])
            .args(words)
            .current_dir(home)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("XDG_CONFIG_HOME", home)
            .env("PATH", std::env::join_paths(path).expect("a path"))
            .env("BETTERMEMORY_STATE_DIR", home.join("state"))
            .envs(place(store))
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
    #[cfg(windows)]
    pub fn sits(&self, store: &Path, answer: &str, words: &[&str]) -> Child {
        use std::os::windows::process::CommandExt;
        // It gets a console of its own, that nobody sees.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let program = [STAND_IN, "--sit", answer, BIN];
        let mut command = self.command(store, &program, words);
        command
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("run")
    }

    #[cfg(unix)]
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
        is_note && file.metadata().is_ok_and(|note| note.len() > 0) && is_held(&file.path())
    })
}

/// Does the one that wrote `note` wait still? What one left who was killed
/// says nothing.
fn is_held(note: &Path) -> bool {
    let locked = match cfg!(windows) {
        true => note.with_extension("join.lock"),
        false => note.to_owned(),
    };
    let file = fs::File::open(locked).expect("the note");
    file.try_lock_shared().is_err()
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
