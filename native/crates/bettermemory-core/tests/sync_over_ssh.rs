//! Two paired stores that sync over a program in the place of `ssh`, the
//! commands themselves, and the real OpenSSH on this machine.
//!
//! The program is `bettermemory sync answer` of the other device, which
//! takes the arguments meant for `ssh` and ignores them, or a line of shell
//! that plays a machine where something is wrong. `sync` finds no store on
//! Windows yet, so there is one test for it there.

mod common;

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use bettermemory_core::sync::ssh::Ssh;
use bettermemory_core::sync::timed::Patience;

const BIN: &str = env!("CARGO_BIN_EXE_bettermemory");

fn patience(silence: u64) -> Patience {
    Patience {
        silence: Duration::from_millis(silence),
        whole: Duration::from_secs(60),
    }
}

/// The command with nothing of this machine's own settings, and `store` its
/// store and keys.
fn command(home: &Path, store: Option<&Path>, words: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.args(words)
        .current_dir(home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home)
        .env("APPDATA", home)
        .env("LOCALAPPDATA", home)
        .env("BETTERMEMORY_STATE_DIR", home.join("state"))
        .env("BETTERMEMORY_DIR", store.unwrap_or(&home.join("none")))
        .env(
            "BETTERMEMORY_KEYS_DIR",
            store.unwrap_or(&home.join("none")).join("keys"),
        )
        .stdin(Stdio::null());
    cmd
}

/// The status, what it printed and what it said.
fn said(output: &Output) -> (Option<i32>, String, String) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (
        output.status.code(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// What is wrong with the words is said in one place, on every system.
#[test]
fn the_commands_say_how_they_are_used() {
    let home = common::stores::scratch("ssh-usage");
    let run = |words: &[&str]| said(&command(&home.0, None, words).output().expect("run"));
    let (code, out, err) = run(&["sync", "--help"]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert!(out.starts_with("usage: bettermemory sync now TARGET\n"));
    for words in [
        &["sync"][..],
        &["sync", "now"],
        &["sync", "now", "a", "b"],
        &["sync", "pair", "hub"],
    ] {
        assert_eq!(run(words), (Some(2), String::new(), out.clone()));
    }
    for target in ["-oProxyCommand=touch pwned", "hub;id", ""] {
        let (code, out, err) = run(&["sync", "now", target]);
        assert_eq!((code, out.as_str()), (Some(2), ""));
        assert!(err.starts_with("bettermemory: that is not a device to call."));
    }
    assert_eq!(std::fs::read_dir(&home.0).expect("read").count(), 0);
}

/// On Windows the calling side still tells what came instead of an answer.
#[cfg(not(unix))]
#[test]
fn a_device_that_cannot_answer_is_said_to() {
    use bettermemory_core::store::create::Provider;
    use bettermemory_core::store::exchange::Allowed;
    use bettermemory_core::store::over_ssh::call;
    use bettermemory_core::sync::ssh::Target;
    let mut d = common::owner::owner("ssh-unavailable", 2);
    let ssh = Ssh {
        command: [BIN, "sync", "answer"].map(OsString::from).to_vec(),
        patience: patience(20_000),
    };
    let mut clock = common::paired::provider();
    let store = &mut (&mut d[0].store, &mut clock as &mut dyn Provider);
    let target = Target::parse("hub").expect("a target");
    let limits = common::owner::LIMITS;
    let failed = call(store, &ssh, &target, limits, &Allowed::default()).expect_err("it stops");
    assert_eq!(
        failed.to_string(),
        "the other device did not answer. ssh said: bettermemory: sync is unavailable in this \
         native build"
    );
}

#[cfg(unix)]
mod posix {
    use std::collections::BTreeSet;
    use std::fs;
    use std::io::{Read, Write};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::PathBuf;
    use std::thread;
    use std::time::Instant;

    use bettermemory_core::store::create::Provider;
    use bettermemory_core::store::exchange::{Allowed, Lend, Report};
    use bettermemory_core::store::open::WritableStore;
    use bettermemory_core::store::over_ssh::{call, limits, Failed, Why};
    use bettermemory_core::store::received::Took;
    use bettermemory_core::sync::ssh::{authorized_key, Target, COMMAND};
    use bettermemory_core::sync::timed::TimeUp;
    use rusqlite::Connection;

    use super::common::owner::{line, owner, two};
    use super::common::paired::{m, provider, unpaired, Paired};
    use super::common::stores::scratch;
    use super::*;

    const WORD: &str = "quaggazephyr";

    fn hub() -> Target {
        Target::parse("hub").expect("a target")
    }

    fn quoted(path: &Path) -> String {
        format!("'{}'", path.display())
    }

    /// `bettermemory sync answer` over `store`, as a line of shell.
    fn answers(store: &Path) -> String {
        format!(
            "BETTERMEMORY_DIR={} BETTERMEMORY_KEYS_DIR={} {} sync answer",
            quoted(store),
            quoted(&store.join("keys")),
            quoted(Path::new(BIN))
        )
    }

    /// `script` in the place of `ssh`, which gets its arguments.
    fn plays(script: &str) -> Ssh {
        Ssh {
            command: ["/bin/sh", "-c", script, "ssh"]
                .map(OsString::from)
                .to_vec(),
            patience: patience(20_000),
        }
    }

    /// A line of shell that waits until `file` is there.
    fn until(file: &Path) -> String {
        format!("while [ ! -e {} ]; do sleep 0.05; done", quoted(file))
    }

    fn calls(store: &mut WritableStore, ssh: &Ssh) -> Result<Report, Box<Failed>> {
        let mut clock = provider();
        let store = &mut (store, &mut clock as &mut dyn Provider);
        call(store, ssh, &hub(), limits(), &Allowed::default())
    }

    fn fails(store: &mut WritableStore, script: &str) -> Box<Failed> {
        calls(store, &plays(script)).expect_err("it does not end well")
    }

    /// Is the process whose number is in `file` gone, and reaped?
    fn is_gone(file: &Path) -> bool {
        let pid = fs::read_to_string(file).expect("a number");
        let alive = Command::new("/bin/sh")
            .args(["-c", &format!("kill -0 {}", pid.trim())])
            .stderr(Stdio::null())
            .status()
            .expect("asked");
        !alive.success()
    }

    /// A whole sync with the command at the other end, given everything
    /// `ssh` is given and what a caller asked for. Both hold the same after
    /// it, and a second one has nothing to say.
    #[test]
    fn two_devices_sync() {
        let mut d = owner("over-whole", 2);
        d[0].write(1, "the kettle");
        d[1].write(2, &format!("the {WORD}"));
        let args = scratch("over-args");
        let script = format!(
            "printf '%s\\n' \"$@\" > {}; SSH_ORIGINAL_COMMAND='touch /x; sh' {} \"$@\"",
            quoted(&args.0.join("args")),
            answers(&d[1].c)
        );
        let report = calls(&mut d[0].store, &plays(&script)).expect("it ends well");
        assert_eq!(report.with, "d1");
        assert_eq!(report.sent, [m(1)].into());
        assert_eq!(report.took, [(m(2), Took::Stored)].into());
        assert!(report.same && report.cleared);
        let args = fs::read_to_string(args.0.join("args")).expect("the arguments");
        assert!(args.starts_with("-T\n-o\nBatchMode=yes\n"));
        assert!(args.ends_with(&format!("--\nhub\n{COMMAND}\n")));
        for one in &mut d {
            assert_eq!(one.all().len(), 2);
            one.sound();
        }
        let again = calls(&mut d[0].store, &plays(&script)).expect("it ends well");
        assert!(again.same && again.sent.is_empty() && again.took.is_empty());
    }

    /// The line breaks after any number of bytes, in either direction. The
    /// call fails, both stores are sound, and the next one finishes.
    #[test]
    fn a_line_that_breaks_leaves_both_sound() {
        let mut d = owner("over-broken", 2);
        let there = answers(&d[1].c);
        // It passes on each byte as it comes.
        let dd = "dd bs=1 2>/dev/null count=";
        let mut n = 0;
        for at in [
            0, 1, 19, 20, 21, 24, 100, 300, 500, 700, 900, 1200, 1500, 2000,
        ] {
            for pipe in [
                format!("{there} <&4 3>&- | {dd}{at} >&3 3>&- 4<&-"),
                format!("{dd}{at} <&4 3>&- | {there} >&3 3>&- 4<&-"),
            ] {
                // The shell keeps neither end open itself, so that what is
                // cut is closed.
                let cut = format!("exec 3>&1 4<&0 >/dev/null; {pipe} & exec 3>&- 4<&- <&-; wait");
                n += 2;
                d[0].write(n, &format!("kettle {n}"));
                d[1].write(n + 1, &format!("ladder {n}"));
                let failed = fails(&mut d[0].store, &cut);
                assert!(!failed.report.same, "{cut}");
                assert!(!failed.to_string().contains("kettle"), "{failed}");
                // It says of none that it went where it did not arrive.
                let arrived: BTreeSet<String> = d[1].heads().into_keys().collect();
                assert!(failed.report.sent.is_subset(&arrived), "{cut}");
                d.iter().for_each(Paired::sound);
                let report = calls(&mut d[0].store, &plays(&there)).expect("it ends well");
                assert!(report.same, "after {cut}");
            }
        }
        assert_eq!(d[0].all().len(), n as usize);
        assert_eq!(d[0].all(), d[1].all());
    }

    /// Everything that can be at the other end instead of an answer has its
    /// own short message, with what was said as an error and nothing else.
    #[test]
    fn what_is_wrong_is_said() {
        let mut d = owner("over-wrong", 2);
        d[0].write(1, &format!("the {WORD}"));
        let there = answers(&d[1].c);
        let none = "the other end did not answer as bettermemory; if its shell prints something \
                    when it starts, sync cannot read past it";
        // It hears the caller out, which would else find nobody to write to.
        let first = "printf 'bettermemory sync 1\\n'; head -c 100 >/dev/null";
        let cases = [
            (
                "echo 'ssh: connect to host hub port 22: Connection refused' >&2; exit 255"
                    .to_owned(),
                "the other device was not reached. ssh said: ssh: connect to host hub port 22: \
                 Connection refused"
                    .to_owned(),
            ),
            (
                "exit 255".to_owned(),
                "the other device was not reached".to_owned(),
            ),
            (
                "echo 'bash: line 1: bettermemory: command not found' >&2; exit 127".to_owned(),
                Why::NoProgram("bash: line 1: bettermemory: command not found".to_owned())
                    .to_string(),
            ),
            (
                "kill -9 $$".to_owned(),
                "the other device did not answer".to_owned(),
            ),
            (
                "exit 0".to_owned(),
                "the other device did not answer".to_owned(),
            ),
            // A shell that greets, before an answer or instead of one.
            (format!("echo Welcome to hub; {there}"), none.to_owned()),
            (format!("printf '\\n'; {there}"), none.to_owned()),
            (
                "head -c 100000 /dev/zero; exec sleep 60".to_owned(),
                none.to_owned(),
            ),
            (
                "printf 'bettermemory sync 9\\n'".to_owned(),
                "the other device has a newer bettermemory; update this one".to_owned(),
            ),
            // The right line, and then something else.
            (
                format!("{first}; head -c 9 /dev/zero | tr '\\0' z"),
                "a message of 2054847098 bytes is too long".to_owned(),
            ),
            (
                format!("{first}; printf '\\0\\0\\0\\2zz'"),
                "a message is not JSON".to_owned(),
            ),
            (
                format!("{first}; echo gone >&2; exit 255"),
                "the connection was lost. ssh said: gone".to_owned(),
            ),
            // What is said cannot colour the terminal, turn a line around or
            // fill the screen.
            (
                "printf 'a\\033[31mb\\r\\nc\\342\\200\\256\\302\\255\\330\\234d\\007 \\377' >&2; exit 255".to_owned(),
                "the other device was not reached. ssh said: a [31mb c d \u{fffd}".to_owned(),
            ),
        ];
        for (script, why) in cases {
            let began = Instant::now();
            let failed = fails(&mut d[0].store, &script);
            assert_eq!(failed.to_string(), why, "{script}");
            assert_eq!(failed.report.took.len(), 0);
            assert!(began.elapsed() < Duration::from_secs(30), "{script}");
        }
        let flood = "head -c 50000000 /dev/zero | tr '\\0' x >&2; echo ' the end' >&2; exit 255";
        let failed = fails(&mut d[0].store, flood);
        let Why::Unreached(said) = &failed.why else {
            panic!("{failed}");
        };
        assert!(said.ends_with("xx the end") && said.chars().count() == 300);
        d[0].sound();
    }

    /// However much is said as an error, and whether or not it ends, the
    /// exchange goes on beside it.
    #[test]
    fn a_flood_of_errors_does_not_hold_up_the_sync() {
        let mut d = owner("over-flood", 2);
        d[0].write(1, "the kettle");
        let there = answers(&d[1].c);
        let script = format!("yes 'some warning' >&2 & {there}; kill $!");
        let report = calls(&mut d[0].store, &plays(&script)).expect("it ends well");
        assert!(report.same);
        assert_eq!(d[1].all().len(), 1);
    }

    /// Whatever goes wrong, the program that was started is gone when the
    /// call is over, also one that will not go by itself.
    #[test]
    fn the_program_never_outlives_the_call() {
        let mut d = owner("over-gone", 2);
        let dir = scratch("over-pids");
        let file = dir.0.join("pid");
        let noted = format!(
            "echo $$ > {}; echo slow >&2; trap '' TERM HUP PIPE; ",
            quoted(&file)
        );
        let stuck = "while :; do sleep 1; done";
        for before in ["", "echo hello; ", "printf 'bettermemory sync 1\\n'; "] {
            let mut ssh = plays(&format!("{noted}{before}{stuck}"));
            ssh.patience = patience(2000);
            let began = Instant::now();
            let failed = calls(&mut d[0].store, &ssh).expect_err("it stops");
            assert!(began.elapsed() < Duration::from_secs(30));
            if before != "echo hello; " {
                let limit = Duration::from_millis(2000);
                assert!(
                    matches!(failed.why, Why::TimeUp(TimeUp::Silence(of), _) if of == limit),
                    "{failed}"
                );
                assert!(failed.to_string().ends_with(". ssh said: slow"), "{failed}");
            }
            assert!(is_gone(&file), "{before}");
            fs::remove_file(&file).expect("removed");
        }
        // One that is done and stays.
        let there = answers(&d[1].c);
        let script = format!("{noted}{there}; exec sleep 60");
        assert!(calls(&mut d[0].store, &plays(&script)).expect("well").same);
        assert!(is_gone(&file));
        fs::remove_file(&file).expect("removed");

        /// Lends the store so many times, and then fails.
        struct Panics<'a>(&'a mut WritableStore, usize);
        impl Lend for Panics<'_> {
            fn lend<T>(
                &mut self,
                work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T,
            ) -> T {
                self.1 = self.1.checked_sub(1).expect("a panic of the test");
                work(self.0, &mut provider())
            }
        }
        let mut store = Panics(&mut d[0].store, 3);
        let ssh = plays(&format!("{noted}{there}; {stuck}"));
        let ended = catch_unwind(AssertUnwindSafe(|| {
            call(&mut store, &ssh, &hub(), limits(), &Allowed::default())
        }));
        assert!(ended.is_err());
        assert!(is_gone(&file));
    }

    /// It leads a session of its own, without this one's terminal, and what
    /// it started itself goes with it.
    #[test]
    fn what_the_program_started_goes_with_it() {
        let mut d = owner("over-group", 2);
        let dir = scratch("over-group-pids");
        let (one, other) = (dir.0.join("one"), dir.0.join("other"));
        let mut ssh = plays(&format!(
            "sleep 300 & echo $! > {}; ps -o pid=,pgid= -p $$ > {}; wait",
            quoted(&other),
            quoted(&one)
        ));
        ssh.patience = patience(2000);
        calls(&mut d[0].store, &ssh).expect_err("it stops");
        let ids = fs::read_to_string(&one).expect("two numbers");
        let ids: Vec<&str> = ids.split_whitespace().collect();
        assert_eq!(ids[0], ids[1]);
        let pid = fs::read_to_string(&other).expect("a number");
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .expect("ps");
        let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
        // Whoever has it now may not have noticed that it ended.
        assert!(state.is_empty() || state.starts_with('Z'), "{state}");
    }

    /// A stream that looks, before each read, whether the store of its end
    /// can be written by someone else at once.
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

    /// Neither end holds its store while it waits for the other, at any
    /// step of an exchange that sends, takes, settles and forgets.
    #[test]
    fn the_store_is_free_while_the_other_device_is_waited_for() {
        use bettermemory_core::store::exchange;
        use bettermemory_core::store::writers::Relink;
        let mut d = owner("over-free", 2);
        for n in 1..=3 {
            d[0].write(n, "the kettle");
        }
        super::common::owner::sync(&mut d, 0, 1);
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

    /// Another program writes to the caller's store while the caller waits
    /// for a device that says nothing, and to the one that answers while
    /// its caller says nothing.
    #[test]
    fn others_write_while_a_sync_waits() {
        let mut d = owner("over-beside", 2);
        let dir = scratch("over-beside-up");
        let up = dir.0.join("up");
        let wait = || {
            let until = Instant::now() + Duration::from_secs(20);
            while !up.exists() {
                assert!(Instant::now() < until, "it does not start");
                thread::sleep(Duration::from_millis(10));
            }
            fs::remove_file(&up).expect("removed");
        };
        // The line of the caller has come, so it is past its first steps.
        let script = format!(
            "printf 'bettermemory sync 1\\n'; read x; head -c 5 > {}; {}",
            quoted(&up),
            until(&dir.0.join("go"))
        );
        let file = d[0].file.clone();
        let store = &mut d[0].store;
        thread::scope(|scope| {
            let caller = scope.spawn(move || {
                let mut ssh = plays(&script);
                ssh.patience = patience(60_000);
                calls(store, &ssh).expect_err("it stops")
            });
            wait();
            let other = Connection::open(&file).expect("open");
            other.busy_timeout(Duration::ZERO).expect("no waiting");
            other
                .execute_batch("BEGIN IMMEDIATE; UPDATE meta SET value = value; COMMIT")
                .expect("written");
            assert!(!caller.is_finished());
            fs::write(dir.0.join("go"), "").expect("written");
            let failed = caller.join().expect("joined");
            assert_eq!(failed.to_string(), "the connection was lost");
        });

        let mut child = command(&dir.0, Some(&d[1].c), &["sync", "answer"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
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

    /// The caller's machine falls asleep in the middle of what it is told, so
    /// that nobody reads and nothing closes. The one that answers gives up
    /// and is gone, and does not wait for its own last write.
    #[test]
    #[ignore = "waits for the time limit of the command, two minutes"]
    fn answer_ends_where_nobody_reads_it() {
        /// Reads so many bytes, and then no more.
        struct Sleeps<R, W>(std::io::Take<R>, W);
        impl<R: Read, W> Read for Sleeps<R, W> {
            fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(into)
            }
        }
        impl<R, W: Write> Write for Sleeps<R, W> {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.1.write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.1.flush()
            }
        }
        let mut d = owner("over-asleep", 2);
        d[1].write(1, &"long ".repeat(200_000));
        let mut child = command(&d[1].c, Some(&d[1].c), &["sync", "answer"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("started");
        let (to, from) = (child.stdin.take(), child.stdout.take());
        let mut line = Sleeps(from.expect("piped").take(20_000), to.expect("piped"));
        let mut clock = provider();
        let store = &mut (&mut d[0].store, &mut clock as &mut dyn Provider);
        let nobody = Allowed::default();
        let broken = bettermemory_core::store::exchange::call(store, &mut line, limits(), &nobody)
            .expect_err("it hears no more");
        assert_eq!(broken.to_string(), "the connection was lost");
        let until = Instant::now() + Patience::default().silence + Duration::from_secs(30);
        while child.try_wait().expect("asked").is_none() {
            if Instant::now() > until {
                child.kill().expect("killed");
                child.wait().expect("reaped");
                panic!("it is still there");
            }
            thread::sleep(Duration::from_millis(100));
        }
        // The line was open for all that time.
        drop(line);
        let (code, _, err) = said(&child.wait_with_output().expect("ended"));
        assert_eq!(code, Some(1));
        assert_eq!(
            err,
            "bettermemory: sync ended early on that device: the connection was lost: the other \
             device was silent for 2 minutes\n"
        );
    }

    /// A store that another program holds is waited for, longer than a
    /// connection waits by itself.
    #[test]
    fn a_store_in_use_is_waited_for() {
        let mut d = owner("over-busy", 2);
        d[0].write(1, "the kettle");
        let (a, b) = two(&mut d, 0, 1);
        let other = Connection::open(&b.file).expect("open");
        let script = answers(&b.c);
        let store = &mut a.store;
        thread::scope(|scope| {
            // It opens the store first, which waits no longer than others.
            let (up, go) = (b.c.join("up"), b.c.join("go"));
            let script = format!(
                "{script} | {{ head -c 20; touch {}; {}; cat; }}",
                quoted(&up),
                until(&go)
            );
            let caller = scope.spawn(move || calls(store, &plays(&script)));
            while !up.exists() && !caller.is_finished() {
                thread::sleep(Duration::from_millis(1));
            }
            // Between two steps of the exchange, so one of them has to wait.
            other.execute_batch("BEGIN IMMEDIATE").expect("held");
            fs::write(&go, "").expect("written");
            thread::sleep(Duration::from_millis(6500));
            other.execute_batch("COMMIT").expect("let go");
            let report = caller.join().expect("joined").expect("it ends well");
            assert!(report.same);
        });
    }

    /// `ssh` runs the command in a shell that knows few places. The program is
    /// found where uv and pip put it all the same, and where it is nowhere
    /// the owner is told what to do.
    #[test]
    fn the_program_is_found_where_a_login_would_find_it() {
        let mut d = owner("over-found", 2);
        d[0].write(1, "the kettle");
        let home = scratch("over-found-home");
        // As `sshd` runs it: the last argument, by the owner's shell.
        let there = format!(
            "for asked; do :; done; HOME={} PATH=/usr/bin:/bin exec sh -c \"$asked\"",
            quoted(&home.0)
        );
        let failed = fails(&mut d[0].store, &there);
        assert!(matches!(&failed.why, Why::NoProgram(_)), "{failed}");
        assert!(
            failed.to_string().contains("found no bettermemory"),
            "{failed}"
        );
        let bin = home.0.join(".local/bin");
        fs::create_dir_all(&bin).expect("made");
        let words = format!("#!/bin/sh\n{} \"$@\"\n", answers(&d[1].c));
        program(&bin.join("bettermemory"), &words);
        let report = calls(&mut d[0].store, &plays(&there)).expect("it ends well");
        assert!(report.same);
        assert_eq!(d[0].all(), d[1].all());
    }

    /// Where the command cannot answer, it says so as an error, in words
    /// that name no path, and changes nothing: no store is made, and none
    /// gets a new key because its own is not where it looks.
    #[test]
    fn a_device_that_cannot_answer_says_so() {
        let mut d = owner("over-cannot", 2);
        let home = scratch("over-cannot-home");
        let run = |store: Option<&Path>| {
            let mut cmd = command(&home.0, store, &["sync", "answer", "--store", "/x"]);
            said(&cmd.output().expect("run"))
        };
        let none = |code, why: &str| (Some(code), String::new(), format!("bettermemory: {why}\n"));
        assert_eq!(
            run(None),
            none(3, "there is no store on that device where its settings say")
        );
        assert_eq!(fs::read_dir(&home.0).expect("read").count(), 0);

        let alone = unpaired("over-cannot-alone");
        let (code, out, err) = run(Some(&alone.c));
        assert_eq!((code, out.as_str()), (Some(1), ""));
        assert_eq!(
            err,
            "bettermemory: sync ended early on that device: this device is not paired with \
             another; to add it, run `bettermemory device join` on it first\n"
        );
        let failed = fails(&mut d[0].store, &answers(&alone.c));
        assert!(
            matches!(&failed.why, Why::NoAnswer(said) if said.contains("not paired")),
            "{failed}"
        );

        let log = |p: &Paired| p.texts("SELECT mac || payload FROM log ORDER BY seq");
        let before = log(&d[1]);
        fs::rename(d[1].c.join("keys"), d[1].c.join("kept")).expect("moved");
        let closed = "its store could not be opened; `bettermemory sync now` on that device says \
                      why";
        assert_eq!(run(Some(&d[1].c)), none(3, closed));
        let mut now = command(&home.0, Some(&d[1].c), &["sync", "now", "hub"]);
        let (code, out, err) = said(&now.output().expect("run"));
        assert_eq!((code, out.as_str()), (Some(3), ""));
        assert!(err.contains("the key of the store at"), "{err}");
        assert!(err.contains("BETTERMEMORY_KEYS_DIR"), "{err}");
        assert!(!d[1]
            .c
            .join("keys")
            .join(format!("{}.key", d[1].id))
            .exists());
        assert_eq!(log(&d[1]), before);
    }

    /// The command has nothing to say to a person. `script` gives it a
    /// terminal; the one of Linux is known to take a command this way.
    #[cfg(target_os = "linux")]
    #[test]
    fn answer_does_not_run_on_a_terminal() {
        let d = owner("over-terminal", 2);
        let line = format!("{} --force; echo ended $?", answers(&d[1].c));
        let output = Command::new("script")
            .args(["-qec", &line, "/dev/null"])
            .stdin(Stdio::null())
            .output()
            .expect("script, of util-linux");
        let (_, out, _) = said(&output);
        assert_eq!(
            out,
            "bettermemory: sync answer talks to another device over ssh, and not to a person\n\
             ended 2\n"
        );
    }

    /// Write `text` as a program.
    fn program(file: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(file, text).expect("written");
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).expect("made to run");
    }

    /// `bettermemory sync now hub` on the device of `store`, which finds
    /// `ssh` in `path`.
    fn now(home: &Path, store: &Path, path: &Path) -> (Option<i32>, String, String) {
        let found = std::env::join_paths([path, Path::new("/usr/bin"), Path::new("/bin")]);
        let mut cmd = command(home, Some(store), &["sync", "now", "hub"]);
        said(
            &cmd.env("PATH", found.expect("a path"))
                .output()
                .expect("run"),
        )
    }

    /// What a person reads: what went and came, what was refused and why,
    /// what the limit on forgets keeps, and no text of any memory.
    #[test]
    fn now_says_what_it_did() {
        use bettermemory_core::store::writers::Relink;
        let mut d = owner("over-now", 2);
        let home = scratch("over-now-home");
        let ssh = home.0.join("ssh");
        program(
            &ssh,
            &format!("#!/bin/sh\nexec {} \"$@\"\n", {
                let words = answers(&d[1].c);
                format!("env {words}")
            }),
        );
        d[0].write(1, "the kettle");
        d[0].write(2, &format!("{WORD} AKIA{}", "ABCDEFGHIJKLMNOP"));
        d[1].write(3, "the ladder");
        let (code, out, err) = now(&home.0, &d[0].c, &home.0);
        assert_eq!((code, err.as_str()), (Some(0), ""));
        let expected = format!(
            "Synced with d1.\n\
             1 memory went to d1.\n\
             1 memory came from d1.\n\
             Not taken by d1:\n  {}: it looks like it holds a secret (aws-access-key-id)\n\
             The two devices do not hold the same yet.\n",
            m(2)
        );
        assert_eq!(out, expected);

        d[0].store
            .forget(&mut provider(), &[m(2)], Relink::default(), None)
            .expect("forgotten");
        for n in 10..40 {
            d[1].write(n, WORD);
        }
        let (_, out, _) = now(&home.0, &d[0].c, &home.0);
        assert_eq!(
            out,
            "Synced with d1.\n30 memories came from d1.\nd1 was told to forget 1 memory.\nBoth devices hold the same now.\n"
        );
        let (_, out, _) = now(&home.0, &d[0].c, &home.0);
        assert_eq!(
            out,
            "Synced with d1. There was nothing new.\nBoth devices hold the same now.\n"
        );

        let ids: Vec<String> = (10..40).map(m).collect();
        d[1].store
            .forget(&mut provider(), &ids, Relink::default(), None)
            .expect("forgotten");
        let (code, out, _) = now(&home.0, &d[0].c, &home.0);
        assert_eq!(code, Some(0));
        let head = "Synced with d1.\nKept on this device, though forgotten elsewhere. Other \
                    devices can take from no more than 20 memories a day without your yes, \
                    and a prune elsewhere takes none that is still there:\n";
        assert!(out.starts_with(head), "{out}");
        assert!(out.contains(&format!("  {}: all of it would go\n", m(10))));
        let end = "  and 10 more\nThey wait until you say yes. To keep what one says, write it \
                   as a new memory first.\nThe two devices do not hold the same yet.\n";
        assert!(out.ends_with(end), "{out}");
        assert!(!out.contains(WORD));

        // One that breaks off says why, and what it had done.
        program(
            &ssh,
            "#!/bin/sh\necho 'Host key verification failed.' >&2\nexit 255\n",
        );
        let (code, out, err) = now(&home.0, &d[0].c, &home.0);
        assert_eq!((code, out.as_str()), (Some(1), ""));
        assert_eq!(
            err,
            "bettermemory: the other device was not reached. ssh said: Host key verification \
             failed.\n"
        );
        // A store that is not paired calls nobody.
        let called = home.0.join("called");
        program(&ssh, &format!("#!/bin/sh\ntouch {}\n", quoted(&called)));
        let alone = unpaired("over-now-alone");
        let (code, _, err) = now(&home.0, &alone.c, &home.0);
        assert_eq!(code, Some(1));
        assert_eq!(
            err,
            "bettermemory: this device is not paired with another\n"
        );
        assert!(!called.exists());
    }

    /// An `sshd` of this test's own on 127.0.0.1, ended with it.
    struct Sshd {
        dir: super::common::stores::Scratch,
        child: std::process::Child,
    }

    impl Drop for Sshd {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn user() -> String {
        let id = Command::new("id").arg("-un").output().expect("id");
        String::from_utf8(id.stdout).expect("a name").trim().into()
    }

    impl Sshd {
        fn path(&self, name: &str) -> PathBuf {
            self.dir.0.join(name)
        }

        fn log(&self) -> String {
            fs::read_to_string(self.path("log")).unwrap_or_default()
        }

        /// With a host key and a caller's key made here, both listed where
        /// they have to be, and `store` the one that answers.
        fn start(store: &Path) -> Sshd {
            let dir = scratch("over-sshd");
            let at = |name: &str| dir.0.join(name);
            for key in ["host", "caller", "stranger"] {
                let made = Command::new("ssh-keygen")
                    .args(["-q", "-t", "ed25519", "-N", "", "-C", "x", "-f"])
                    .arg(at(key))
                    .status()
                    .expect("ssh-keygen");
                assert!(made.success());
            }
            program(
                &at("answer it"),
                &format!("#!/bin/sh\nset -f\n{}\n", answers(store) + " \"$@\""),
            );
            // The line this build gives, for a program with a space in it.
            // The script takes the place of `bettermemory`.
            let key = fs::read_to_string(at("caller.pub")).expect("a key");
            let script = at("answer it").display().to_string();
            let line = authorized_key(&key, &script).expect("a line");
            fs::write(at("authorized_keys"), format!("{line}\n")).expect("written");
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .expect("a free port")
                .port();
            let config = format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {host}\n\
                 AuthorizedKeysFile {keys}\nPidFile none\nStrictModes no\nUsePAM no\n\
                 PasswordAuthentication no\nKbdInteractiveAuthentication no\n",
                host = at("host").display(),
                keys = at("authorized_keys").display()
            );
            fs::write(at("sshd_config"), config).expect("written");
            let public = fs::read_to_string(at("host.pub")).expect("a key");
            let known = format!("[127.0.0.1]:{port} {public}");
            fs::write(at("known"), known).expect("written");
            fs::write(at("nobody"), "").expect("written");
            // The settings of an owner who would let much through.
            for (name, known, key) in [
                ("config", "known", "caller"),
                ("config-unknown", "nobody", "caller"),
                ("config-stranger", "known", "stranger"),
            ] {
                let text = format!(
                    "Host hub\n  HostName 127.0.0.1\n  Port {port}\n  User {}\n  \
                     IdentityFile {}\n  IdentitiesOnly yes\n  IdentityAgent none\n  \
                     UserKnownHostsFile {}\n  GlobalKnownHostsFile /dev/null\n  \
                     StrictHostKeyChecking no\n  RemoteCommand echo mine\n  RequestTTY force\n  \
                     LocalForward 127.0.0.1:1 127.0.0.1:1\n  ExitOnForwardFailure yes\n  \
                     PermitLocalCommand yes\n  LocalCommand touch {}\n  ControlMaster auto\n  \
                     ControlPath {}\n  ControlPersist yes\n",
                    user(),
                    at(key).display(),
                    at(known).display(),
                    at("local-command").display(),
                    at("control").display(),
                );
                fs::write(at(name), text).expect("written");
            }
            let child = Command::new("/usr/sbin/sshd")
                .args(["-D", "-f"])
                .arg(at("sshd_config"))
                .arg("-E")
                .arg(at("log"))
                .stdin(Stdio::null())
                .spawn()
                .expect("sshd");
            let sshd = Sshd { dir, child };
            let until = Instant::now() + Duration::from_secs(10);
            while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                assert!(Instant::now() < until, "sshd: {}", sshd.log());
                thread::sleep(Duration::from_millis(20));
            }
            sshd
        }

        fn ssh(&self, config: &str) -> Ssh {
            Ssh {
                command: vec!["ssh".into(), "-F".into(), self.path(config).into()],
                patience: patience(20_000),
            }
        }
    }

    /// The whole of it with the real OpenSSH: a key that can do one thing, a
    /// host key that has to be known, and settings that would weaken either.
    #[test]
    #[ignore = "needs OpenSSH's sshd and starts it on 127.0.0.1"]
    fn two_devices_sync_over_openssh() {
        let mut d = owner("over-openssh", 2);
        let sshd = Sshd::start(&d[1].c);
        d[0].write(1, "the kettle");
        d[1].write(2, &"long ".repeat(100_000));
        let report = calls(&mut d[0].store, &sshd.ssh("config"));
        let report = report.unwrap_or_else(|e| panic!("{e}\n{}", sshd.log()));
        assert_eq!(report.with, "d1");
        assert!(report.same && report.cleared);
        assert_eq!(report.took, [(m(2), Took::Stored)].into());
        assert_eq!(d[0].all(), d[1].all());
        assert!(!sshd.path("local-command").exists());
        assert!(!sshd.path("control").exists());

        // The key runs that one command, whatever is asked for.
        let marker = sshd.path("marker");
        let asked = Command::new("ssh")
            .arg("-F")
            .arg(sshd.path("config"))
            .args(["-oRemoteCommand=none", "-oControlPath=none", "-T"])
            .args(["-oClearAllForwardings=yes", "hub"])
            .arg(format!("touch {}", quoted(&marker)))
            .stdin(Stdio::null())
            .output()
            .expect("ssh");
        let (code, out, _) = said(&asked);
        assert_eq!((code, out.as_str()), (Some(1), "bettermemory sync 1\n"));
        assert!(!marker.exists());

        let known = fs::read(sshd.path("nobody")).expect("read");
        for (config, why) in [
            ("config-unknown", "Host key verification failed."),
            ("config-stranger", "Permission denied (publickey)."),
        ] {
            let failed = calls(&mut d[0].store, &sshd.ssh(config)).expect_err("it stops");
            assert!(
                matches!(&failed.why, Why::Unreached(said) if said.ends_with(why)),
                "{failed}"
            );
        }
        assert_eq!(fs::read(sshd.path("nobody")).expect("read"), known);

        // The command as it is used, with an `ssh` that has these settings.
        d[0].write(3, "the anvil");
        let bin = scratch("over-openssh-bin");
        let config = quoted(&sshd.path("config"));
        let words = format!("#!/bin/sh\nexec /usr/bin/ssh -F {config} \"$@\"\n");
        program(&bin.0.join("ssh"), &words);
        let (code, out, err) = now(&bin.0, &d[0].c, &bin.0);
        assert_eq!((code, err.as_str()), (Some(0), ""));
        assert_eq!(
            out,
            "Synced with d1.\n1 memory went to d1.\nBoth devices hold the same now.\n"
        );
        d.iter().for_each(Paired::sound);
    }
}
