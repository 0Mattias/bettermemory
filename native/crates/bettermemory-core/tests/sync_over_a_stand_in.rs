//! Two paired stores that sync over a program in the place of `ssh`, on every
//! system. The other machine is played by the stand-in (`tests/stand_in`),
//! which does one step after another. `sync_over_ssh` has more of this where
//! there is an `sh`, and the real OpenSSH.

mod common;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
#[cfg(unix)]
use std::process::Command;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{self, Allowed, Lend, Report};
use bettermemory_core::store::open::WritableStore;
use bettermemory_core::store::over_ssh::{call, limits, Failed, Why};
use bettermemory_core::store::pair_over_ssh;
use bettermemory_core::store::pairing::Names;
use bettermemory_core::store::received::Took;
use bettermemory_core::store::writers::Relink;
use bettermemory_core::sync::ssh::{Ssh, Target, COMMAND, PLAIN};
use bettermemory_core::sync::timed::{Patience, TimeUp};
use common::devices::{place, Home, BIN, STAND_IN};
use common::owner::{line, owner, sync, two};
use common::paired::{m, provider, unpaired, Paired};
use common::pairing::Says;
use common::stores::scratch;
use rusqlite::Connection;

const WORD: &str = "quaggazephyr";
const ANSWERS: &str = "run @|sync|answer";

fn hub() -> Target {
    Target::parse("hub").expect("a target")
}

/// The stand-in in the place of `ssh`, which gets its arguments. `there` is
/// the store on the other machine, and `@` in a step the program.
fn plays(there: &Path, steps: &[&str]) -> Ssh {
    let store = place(there).map(|(name, is)| format!("env {name}={}", is.display()));
    let steps = steps.iter().map(|step| step.replace('@', BIN));
    let words = [STAND_IN.to_owned(), "--play".to_owned()].into_iter();
    let words = words.chain(store).chain(steps);
    Ssh {
        command: words
            .chain(["ssh".to_owned()])
            .map(OsString::from)
            .collect(),
        patience: Patience {
            silence: Duration::from_secs(20),
            whole: Duration::from_secs(60),
        },
    }
}

fn calls(store: &mut WritableStore, ssh: &Ssh) -> Result<Report, Box<Failed>> {
    let mut clock = provider();
    let store = &mut (store, &mut clock as &mut dyn Provider);
    call(store, ssh, &hub(), limits(), &Allowed::default())
}

#[cfg(windows)]
fn is_there(pid: &str) -> bool {
    bettermemory_sys::process_still_active(pid.parse().expect("a number"))
}

#[cfg(unix)]
fn is_there(pid: &str) -> bool {
    let words = ["-o", "stat=", "-p", pid];
    let output = Command::new("ps").args(words).output().expect("ps");
    let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    // Whoever has it now may not have noticed that it ended.
    !state.is_empty() && !state.starts_with('Z')
}

/// Is a process with the number in `file` gone, or gone within a moment?
fn is_gone(file: &Path) -> bool {
    let pid = fs::read_to_string(file).expect("a number");
    let until = Instant::now() + Duration::from_secs(5);
    while is_there(&pid) {
        if Instant::now() > until {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

/// A whole sync with the command at the other end, given everything `ssh` is
/// given. Both hold the same after it, and a second one has nothing to say.
#[test]
fn two_devices_sync() {
    let mut d = owner("stand-whole", 2);
    d[0].write(1, "the kettle");
    d[1].write(2, &format!("the {WORD}"));
    let home = scratch("stand-args");
    let args = home.0.join("args");
    let ssh = plays(&d[1].c, &[&format!("args {}", args.display()), ANSWERS]);
    let report = calls(&mut d[0].store, &ssh).expect("it ends well");
    assert_eq!(report.with, "d1");
    assert_eq!(report.sent, [m(1)].into());
    assert_eq!(report.took, [(m(2), Took::Stored)].into());
    assert!(report.same && report.cleared);
    let args = fs::read_to_string(args).expect("the arguments");
    assert!(args.starts_with("-T\n-o\nBatchMode=yes\n"), "{args}");
    assert!(args.ends_with(&format!("--\nhub\n{COMMAND}\n")), "{args}");
    for one in &mut d {
        assert_eq!(one.all().len(), 2);
        one.sound();
    }
    let again = calls(&mut d[0].store, &ssh).expect("it ends well");
    assert!(again.same && again.sent.is_empty() && again.took.is_empty());
}

/// The line breaks after any number of bytes, in either direction. The call
/// fails, both stores are sound, and the next one finishes.
#[test]
fn a_line_that_breaks_leaves_both_sound() {
    let mut d = owner("stand-broken", 2);
    let there = plays(&d[1].c, &[ANSWERS]);
    let mut n = 0;
    for at in [0, 1, 19, 20, 24, 300, 700, 1200, 2000] {
        for way in ["out", "in"] {
            let step = format!("cut-{way} {at} @|sync|answer");
            n += 2;
            d[0].write(n, &format!("kettle {n}"));
            d[1].write(n + 1, &format!("ladder {n}"));
            let cut = plays(&d[1].c, &[&step]);
            let failed = calls(&mut d[0].store, &cut).expect_err("it breaks");
            assert!(!failed.report.same, "{step}");
            assert!(!failed.to_string().contains("kettle"), "{failed}");
            // It says of none that it went where it did not arrive.
            let arrived: BTreeSet<String> = d[1].heads().into_keys().collect();
            assert!(failed.report.sent.is_subset(&arrived), "{step}");
            d.iter().for_each(Paired::sound);
            let report = calls(&mut d[0].store, &there).expect("it ends well");
            assert!(report.same, "after {step}");
        }
    }
    assert_eq!(d[0].all().len(), n as usize);
    assert_eq!(d[0].all(), d[1].all());
}

/// Everything that can be at the other end instead of an answer has its own
/// short message, with what was said as an error and nothing else.
#[test]
fn what_is_wrong_is_said() {
    let mut d = owner("stand-wrong", 2);
    d[0].write(1, &format!("the {WORD}"));
    let none = "the other end did not answer as bettermemory; if its shell prints something when \
                it starts, sync cannot read past it";
    // It hears the caller out, which would else find nobody to write to.
    let first = ["out bettermemory sync 1\\x0a", "take 100"];
    let cases: [(Vec<&str>, &str); 9] = [
        (
            vec![
                "say ssh: connect to host hub port 22: Connection refused\\x0a",
                "exit 255",
            ],
            "the other device was not reached. ssh said: ssh: connect to host hub port 22: \
             Connection refused",
        ),
        (vec!["exit 255"], "the other device was not reached"),
        (vec!["exit 0"], "the other device did not answer"),
        (vec!["out Welcome to hub\\x0a", ANSWERS], none),
        (vec!["out \\x0d\\x0a", ANSWERS], none),
        (
            vec!["out bettermemory sync 9\\x0a"],
            "the other device has a newer bettermemory; update this one",
        ),
        (
            [&first[..], &["out zzzzzzzzz"]].concat(),
            "a message of 2054847098 bytes is too long",
        ),
        (
            [&first[..], &["out \\x00\\x00\\x00\\x02zz"]].concat(),
            "a message is not JSON",
        ),
        (
            [&first[..], &["say gone\\x0d\\x0a", "exit 255"]].concat(),
            "the connection was lost. ssh said: gone",
        ),
    ];
    for (steps, why) in cases {
        let ssh = plays(&d[1].c, &steps);
        let failed = calls(&mut d[0].store, &ssh).expect_err("it does not end well");
        assert_eq!(failed.to_string(), why, "{steps:?}");
        assert_eq!(failed.report.took.len(), 0);
    }
    let ssh = plays(&d[1].c, &["flood 5000000", "say  the end\\x0a", "exit 255"]);
    let failed = calls(&mut d[0].store, &ssh).expect_err("it does not end well");
    let Why::Unreached(said) = &failed.why else {
        panic!("{failed}");
    };
    assert!(said.ends_with("xx the end") && said.chars().count() == 300);
    d[0].sound();
}

/// What a shell says that has no `sh`, or does not find bettermemory: that of
/// a machine with Windows, in the languages and the two shells it has.
const NO_SH: [&str; 4] = [
    "say 'sh' is not recognized as an internal or external command,\\x0d\\x0aoperable program or \
     batch file.\\x0d\\x0a",
    "say Der Befehl \"sh\" ist entweder falsch geschrieben oder\\x0d\\x0akonnte nicht gefunden \
     werden.\\x0d\\x0a",
    "say sh : The term 'sh' is not recognized as the name of a cmdlet, function, script file, or \
     operable\\x0d\\x0aprogram.\\x0d\\x0a",
    // PowerShell where Git's `sh` is known. It makes the 127 a 1.
    "say /usr/bin/bash: line 1: exec: bettermemory: not found\\x0a",
];
const NO_PROGRAM: [&str; 4] = [
    "say 'bettermemory' is not recognized as an internal or external command\\x0d\\x0a",
    "say Der Befehl \"bettermemory\" ist entweder falsch geschrieben oder\\x0d\\x0akonnte nicht \
     gefunden werden.\\x0d\\x0a",
    "say + CategoryInfo : ObjectNotFound: (bettermemory:String) [], CommandNotFoundEx\\x0d\\x0a   \
     ception\\x0d\\x0a    + FullyQualifiedErrorId : CommandNotFoundException\\x0d\\x0a",
    // PowerShell 7, which colors it.
    "say \\x1b[31;1mbettermemory: \\x1b[31;1mThe term 'bettermemory' is not recognized as a name \
     of a cmdlet, function, script file, or executable program.\\x1b[0m\\x0d\\x0a",
];

/// A machine that has no `sh` is asked once more with the line that every
/// shell runs, for a sync and to pair the two.
#[test]
fn a_machine_without_sh_is_asked_in_words_it_knows() {
    let mut d = owner("stand-no-sh", 2);
    let home = scratch("stand-no-sh-args");
    for (n, no_sh) in (1..).zip(NO_SH) {
        d[0].write(n, "the kettle");
        let args = home.0.join("args");
        let noted = format!("args {}", args.display());
        let steps = ["when sh ", no_sh, "exit 1", "end", &noted, ANSWERS];
        let ssh = plays(&d[1].c, &steps);
        let report = calls(&mut d[0].store, &ssh).expect("it ends well");
        assert!(report.same && report.sent == [m(n)].into());
        let args = fs::read_to_string(args).expect("the arguments");
        assert!(args.starts_with("-T\n-o\nBatchMode=yes\n"), "{args}");
        assert!(args.ends_with(&format!("--\nhub\n{PLAIN}\n")), "{args}");
    }

    let (mut mac, mut new) = (unpaired("stand-pair-mac"), unpaired("stand-pair-new"));
    let (keys, id) = (new.c.join("keys"), new.store.store_id().to_owned());
    let waits = pair_over_ssh::Waiting::at(&keys, &id).expect("it waits");
    let ssh = plays(&new.c, &["when sh ", NO_SH[0], "exit 1", "end", ANSWERS]);
    let names = Names {
        own: "mac",
        other: "new",
    };
    thread::scope(|scope| {
        let joined = scope.spawn(|| {
            let mut clock = provider();
            let store = &mut (&mut new.store, &mut clock as &mut dyn Provider);
            waits.join(store, pair_over_ssh::A_CALLER, &mut Says::yes(), |_, _| {})
        });
        let mut clock = provider();
        let store = &mut (&mut mac.store, &mut clock as &mut dyn Provider);
        let added = pair_over_ssh::add(store, &ssh, &hub(), names, &mut Says::yes());
        let added = added.expect("added");
        let joined = joined.join().expect("it joins").expect("added");
        assert_eq!(added.devices, joined.devices);
    });
}

/// How often `ssh` was started, each time to do `steps`, and what is said in
/// the end.
fn asked(store: &mut WritableStore, there: &Path, steps: &[&str]) -> (usize, String, Why) {
    let home = scratch("stand-asked");
    let (one, other) = (home.0.join("one"), home.0.join("other"));
    let (first, second) = (
        format!("touch {}", one.display()),
        format!("touch {}", other.display()),
    );
    let noted = [
        "when sh ",
        &first,
        "end",
        "when bettermemory ",
        &second,
        "end",
    ];
    let ssh = plays(there, &[&noted[..], steps].concat());
    let failed = calls(store, &ssh).expect_err("it does not end well");
    let times = [&one, &other].iter().filter(|file| file.exists()).count();
    assert!(one.exists());
    (times, failed.to_string(), failed.why)
}

/// It is asked no second time where the first told something: bettermemory's
/// own reason, that `ssh` failed or that a shell looked for bettermemory.
#[test]
fn a_device_that_said_why_is_asked_once() {
    let mut d = owner("stand-once", 2);
    let alone = unpaired("stand-once-alone");
    let nowhere = scratch("stand-once-none");
    let there = d[1].c.clone();
    let store = &mut d[0].store;

    let (times, said, why) = asked(store, &nowhere.0, &[ANSWERS]);
    assert_eq!(times, 1, "{said}");
    assert!(
        said.contains("there is no store on that device where its settings say"),
        "{said}"
    );
    assert!(matches!(why, Why::NoAnswer(_)));
    let (times, said, _) = asked(store, &alone.c, &[ANSWERS]);
    assert_eq!(times, 1, "{said}");
    assert!(said.contains("not paired with another"), "{said}");
    fs::rename(there.join("keys"), there.join("kept")).expect("moved");
    let (times, said, _) = asked(store, &there, &[ANSWERS]);
    assert_eq!(times, 1, "{said}");
    assert!(said.contains("its store could not be opened"), "{said}");

    for steps in [
        &[
            "say bettermemory: this install has no sync\\x0d\\x0a",
            "exit 2",
        ][..],
        &["say no route\\x0a", "exit 255"],
        &["say sh: 1: exec: bettermemory: not found\\x0a", "exit 127"],
        // A greeting is an answer of a kind.
        &["out Welcome\\x0a", "exit 1"],
    ] {
        let (times, said, _) = asked(store, &there, steps);
        assert_eq!(times, 1, "{steps:?}: {said}");
    }
    // One that is waited for in vain took its time already.
    let mut ssh = plays(&there, &["when bettermemory ", "exit 7", "end", "sleep 60"]);
    ssh.patience.silence = Duration::from_millis(500);
    let failed = calls(store, &ssh).expect_err("it stops");
    assert!(matches!(failed.why, Why::TimeUp(..)), "{failed}");
}

/// Where the second call comes to nothing either, what it heard is said, but
/// not that the program is missing where the first one had a better word.
#[test]
fn the_better_reason_of_two_is_said() {
    let mut d = owner("stand-twice", 2);
    let there = d[1].c.clone();
    let store = &mut d[0].store;
    for (no_sh, no_program) in NO_SH.into_iter().zip(NO_PROGRAM) {
        let steps = ["when sh ", no_sh, "exit 1", "end", no_program, "exit 1"];
        let (times, said, why) = asked(store, &there, &steps);
        assert_eq!(times, 2, "{said}");
        assert!(matches!(why, Why::NoProgram(_)), "{said}");
        assert!(said.contains("found no bettermemory on the other device"));
        assert!(!said.contains("[31"), "{said}");
    }
    // It is there, and does not run.
    let broken = ["say the disk is full\\x0a", "exit 1"];
    let (times, said, _) = asked(
        store,
        &there,
        &[&["when sh ", NO_SH[0], "exit 1", "end"][..], &broken].concat(),
    );
    assert_eq!(times, 2);
    assert_eq!(
        said,
        "the other device did not answer. ssh said: the disk is full"
    );
    // The Python that uv brought is behind a link, which `sshd` does not follow.
    for no_python in [
        "say error: uv trampoline failed to spawn Python child process\\x0d\\x0a  Caused by: entity \
         not found (os error 2)\\x0d\\x0a",
        "say did not find executable at 'C:\\Users\\me\\AppData\\Roaming\\uv\\python\\\
         cpython-3.13-windows-x86_64-none\\python.exe': The path cannot be traversed because it \
         contains an untrusted mount point.\\x0d\\x0a",
    ] {
        for (first, calls) in [(NO_SH[0], 2), (no_python, 1)] {
            let steps = ["when sh ", first, "exit 1", "end", no_python, "exit 1"];
            let (times, said, why) = asked(store, &there, &steps);
            assert_eq!(times, calls, "{said}");
            assert!(matches!(why, Why::NoPython(_)), "{said}");
            assert!(said.contains("did not find its Python on the other device"));
            assert!(said.contains("uv tool install --reinstall --python 3.13.14"));
        }
    }
    // On a machine that has an `sh`, only that one finds it.
    let steps = [
        &["when sh "][..],
        &broken,
        &["end", "say sh: bettermemory: not found\\x0a", "exit 127"],
    ];
    let (times, said, _) = asked(store, &there, &steps.concat());
    assert_eq!(times, 2);
    assert_eq!(
        said,
        "the other device did not answer. ssh said: the disk is full"
    );
    // What the second one says of the store counts.
    let closed = "say bettermemory: its store could not be opened\\x0d\\x0a";
    let steps = ["when sh ", NO_SH[1], "exit 1", "end", closed, "exit 3"];
    let (times, said, _) = asked(store, &there, &steps);
    assert_eq!(times, 2);
    assert!(said.ends_with("its store could not be opened"), "{said}");
}

/// What `sshd` on Windows told the program it started of that one's files is
/// not told to the `ssh` started here, which has others.
#[test]
fn ssh_hears_nothing_of_another_ones_files() {
    const FD_STATE: &str = "c28fc6f98a2c44abbbd89d6a3037d0d9_POSIX_FD_STATE";
    let d = owner("stand-files", 2);
    let home = Home::new("stand-files-home", &d[1].c);
    let names = home.0 .0.join("names");
    let knows = format!("knows {}", names.display());
    home.plays(&d[1].c, &[&knows, "exit 255"]);
    let mut now = home.command(&d[0].c, &[BIN], &["sync", "now", "hub"]);
    let ended = now.env(FD_STATE, "AAAAAAICAgA=").output().expect("run");
    assert_eq!(ended.status.code(), Some(1));
    let names = fs::read_to_string(names).expect("the names");
    assert!(names.lines().any(|name| name == "HOME"), "{names}");
    assert!(!names.contains("POSIX_FD_STATE"), "{names}");
}

/// However much is said as an error, and whether or not it ends, the exchange
/// goes on beside it.
#[test]
fn a_flood_of_errors_does_not_hold_up_the_sync() {
    let mut d = owner("stand-flood", 2);
    d[0].write(1, "the kettle");
    let ssh = plays(&d[1].c, &["floods", ANSWERS]);
    let report = calls(&mut d[0].store, &ssh).expect("it ends well");
    assert!(report.same);
    assert_eq!(d[1].all().len(), 1);
}

/// Whatever goes wrong, the program that was started is gone when the call is
/// over, and so is what it started itself: the `ssh` that a jump host needs.
#[test]
fn nothing_that_was_started_outlives_the_call() {
    let mut d = owner("stand-gone", 2);
    let dir = scratch("stand-pids");
    let (one, other) = (dir.0.join("one"), dir.0.join("other"));
    let (pid, start) = (
        format!("pid {}", one.display()),
        format!("start {}", other.display()),
    );
    for before in ["", "out hello\\x0a", "out bettermemory sync 1\\x0a"] {
        let steps = [&pid, &start, "say slow\\x0a", before, "sleep 300"];
        let steps: Vec<&str> = steps.into_iter().filter(|step| !step.is_empty()).collect();
        let mut ssh = plays(&d[1].c, &steps);
        ssh.patience.silence = Duration::from_millis(3000);
        let failed = calls(&mut d[0].store, &ssh).expect_err("it stops");
        if !before.contains("hello") {
            assert!(
                matches!(failed.why, Why::TimeUp(TimeUp::Silence(_), _)),
                "{failed}"
            );
            assert!(failed.to_string().ends_with(". ssh said: slow"), "{failed}");
        }
        for file in [&one, &other] {
            assert!(is_gone(file), "{before}");
            fs::remove_file(file).expect("removed");
        }
    }
    // One that is done and stays.
    let ssh = plays(&d[1].c, &[&pid, &start, ANSWERS, "sleep 300"]);
    assert!(calls(&mut d[0].store, &ssh).expect("well").same);
    assert!(is_gone(&one) && is_gone(&other));

    /// Lends the store so many times, and then fails.
    struct Panics<'a>(&'a mut WritableStore, usize);
    impl Lend for Panics<'_> {
        fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T {
            self.1 = self.1.checked_sub(1).expect("a panic of the test");
            work(self.0, &mut provider())
        }
    }
    let mut store = Panics(&mut d[0].store, 3);
    let ended = catch_unwind(AssertUnwindSafe(|| {
        call(&mut store, &ssh, &hub(), limits(), &Allowed::default())
    }));
    assert!(ended.is_err());
    assert!(is_gone(&one) && is_gone(&other));

    // Windows ends with it also what one that ended by itself left behind.
    // Elsewhere that may be another's by then, and is let be.
    #[cfg(windows)]
    {
        let ssh = plays(&d[1].c, &[&start, "exit 255"]);
        calls(&mut d[0].store, &ssh).expect_err("it fails");
        assert!(is_gone(&other));
    }
}

/// A stream that looks, before each read, whether the store of its end can be
/// written by someone else at once.
struct Looks<S> {
    line: S,
    other: Connection,
    looked: usize,
}

impl<S> Looks<S> {
    fn at(line: S, file: &Path) -> Looks<S> {
        let other = Connection::open(file).expect("open");
        other.busy_timeout(Duration::ZERO).expect("no waiting");
        let looked = 0;
        Looks {
            line,
            other,
            looked,
        }
    }
}

impl<S: Read> Read for Looks<S> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        self.other
            .execute_batch("BEGIN EXCLUSIVE; COMMIT")
            .expect("the store is free while the other device is waited for");
        self.looked += 1;
        self.line.read(into)
    }
}

impl<S: Write> Write for Looks<S> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.line.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.line.flush()
    }
}

/// Neither end holds its store while it waits for the other, at any step of
/// an exchange that sends, takes, settles and forgets.
#[test]
fn the_store_is_free_while_the_other_device_is_waited_for() {
    let mut d = owner("stand-free", 2);
    for n in 1..=3 {
        d[0].write(n, "the kettle");
    }
    sync(&mut d, 0, 1);
    d[0].write(1, "the kettle is in the attic");
    d[1].write(1, "the kettle is in the cellar");
    d[0].store
        .forget(&mut provider(), &[m(2)], Relink::default(), None)
        .expect("forgotten");
    d[1].write(4, "the anvil");
    let (a, b) = two(&mut d, 0, 1);
    let (one, other) = line(usize::MAX);
    let (mut one, mut other) = (Looks::at(one, &a.file), Looks::at(other, &b.file));
    thread::scope(|scope| {
        let answers = scope.spawn(move || {
            let mut clock = provider();
            let store = &mut (&mut b.store, &mut clock as &mut dyn Provider);
            let report = exchange::answer(store, &mut other, limits()).expect("well");
            (report, other.looked)
        });
        let mut clock = provider();
        let store = &mut (&mut a.store, &mut clock as &mut dyn Provider);
        let nobody = Allowed::default();
        let report = exchange::call(store, &mut one, limits(), &nobody).expect("well");
        let (there, looked) = answers.join().expect("it answers");
        assert!(report.same && there.same);
        assert!(one.looked > 30 && looked > 30);
    });
}

/// Another program writes to the caller's store while the caller waits for a
/// device that says nothing, and to the one that answers while its caller
/// says nothing.
#[test]
fn others_write_while_a_sync_waits() {
    let mut d = owner("stand-beside", 2);
    let dir = scratch("stand-beside-up");
    let (up, go) = (dir.0.join("up"), dir.0.join("go"));
    // The line of the caller has come, so it is past its first steps.
    let steps = [
        "out bettermemory sync 1\\x0a",
        "take 25",
        &format!("touch {}", up.display()),
        &format!("until {}", go.display()),
    ];
    let ssh = plays(&d[1].c, &steps);
    let file = d[0].file.clone();
    let store = &mut d[0].store;
    thread::scope(|scope| {
        let caller = scope.spawn(move || calls(store, &ssh).expect_err("it stops"));
        let until = Instant::now() + Duration::from_secs(20);
        while !up.exists() {
            assert!(Instant::now() < until, "it does not start");
            thread::sleep(Duration::from_millis(10));
        }
        let other = Connection::open(&file).expect("open");
        other.busy_timeout(Duration::ZERO).expect("no waiting");
        other
            .execute_batch("BEGIN IMMEDIATE; UPDATE meta SET value = value; COMMIT")
            .expect("written");
        assert!(!caller.is_finished());
        fs::write(&go, "").expect("written");
        let failed = caller.join().expect("joined");
        assert_eq!(failed.to_string(), "the connection was lost");
    });

    let home = Home::new("stand-beside-home", &d[0].c);
    let mut child = home
        .command(&d[1].c, &[BIN], &["sync", "answer"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("started");
    let mut first = [0; 20];
    let mut out = child.stdout.take().expect("piped");
    out.read_exact(&mut first).expect("its first line");
    assert_eq!(&first, b"bettermemory sync 1\n");
    d[1].write(7, "the anvil");
    // Its caller hangs up, and it ends.
    drop(child.stdin.take());
    assert_eq!(child.wait().expect("ended").code(), Some(1));
    let mut rest = Vec::new();
    out.read_to_end(&mut rest).expect("read");
    assert_eq!(rest, b"");
}

/// Where the command cannot answer, it says so as an error, in words that
/// name no path, and changes nothing: no store is made, and none gets a new
/// key because its own is not where it looks.
#[test]
fn a_device_that_cannot_answer_says_so() {
    let d = owner("stand-cannot", 2);
    let home = Home::new("stand-cannot-home", &d[0].c);
    let runs = |store: &Path, words: &[&str]| home.runs(store, words);
    let answer = ["sync", "answer", "--store", "/x"];
    let none = |code, why: &str| (Some(code), format!("bettermemory: {why}\n"));
    let nowhere = home.0 .0.join("none");
    assert_eq!(
        runs(&nowhere, &answer),
        none(3, "there is no store on that device where its settings say")
    );
    assert!(!nowhere.exists());
    let (code, why) = runs(&nowhere, &["sync", "now", "hub"]);
    assert_eq!(code, Some(3));
    assert!(
        why.contains("`bettermemory project list` makes one"),
        "{why}"
    );

    let log = |p: &Paired| p.texts("SELECT mac || payload FROM log ORDER BY seq");
    let before = log(&d[1]);
    fs::rename(d[1].c.join("keys"), d[1].c.join("kept")).expect("moved");
    let closed = "its store could not be opened; `bettermemory sync now` on that device says why";
    assert_eq!(runs(&d[1].c, &answer), none(3, closed));
    let (code, why) = runs(&d[1].c, &["sync", "now", "hub"]);
    assert_eq!(code, Some(3));
    assert!(why.contains("the key of the store at"), "{why}");
    assert!(why.contains("BETTERMEMORY_KEYS_DIR"), "{why}");
    let key = format!("{}.key", d[1].id);
    assert!(!d[1].c.join("keys").join(key).exists());
    assert_eq!(log(&d[1]), before);
}

/// On Windows the command that starts the program says where the store is, or
/// why there is none. The program does not guess.
#[cfg(windows)]
#[test]
fn the_program_is_told_where_the_store_is() {
    let d = owner("stand-told", 2);
    let home = Home::new("stand-told-home", &d[1].c);
    let runs = |set: &[(&str, &str)], words: &[&str]| {
        let mut command = home.command(&d[0].c, &[BIN], words);
        for (name, _) in place(&d[0].c) {
            command.env_remove(name);
        }
        command.env("BETTERMEMORY_DIR", &d[0].c);
        command.envs(set.iter().copied());
        common::devices::said(command.spawn().expect("run"))
    };
    let now = ["sync", "now", "hub"];
    let (code, why) = runs(&[], &now);
    assert_eq!(code, Some(2));
    assert_eq!(
        why,
        "bettermemory: this program is started by `bettermemory`, which finds the store\n"
    );
    let file = d[0].file.display().to_string();
    assert_eq!(runs(&[("BETTERMEMORY_SYNC_STORE", &file)], &now).0, Some(2));
    let no = [("BETTERMEMORY_SYNC_NO_STORE", "the config does not load: x")];
    let (code, why) = runs(&no, &["device", "list"]);
    assert_eq!(code, Some(3));
    assert_eq!(why, "bettermemory: the config does not load: x\n");
    // Another device hears no more than it does of any that does not open.
    let (code, why) = runs(&no, &["sync", "answer"]);
    assert_eq!(code, Some(3));
    assert!(
        !why.contains("config") && why.contains("could not be opened"),
        "{why}"
    );
    assert_eq!(runs(&no, &["sync", "--help"]).0, Some(0));
}
