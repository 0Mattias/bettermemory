//! What calling another device over SSH rests on, without a program to call:
//! who may be called, what `ssh` is told, the line for `authorized_keys`,
//! and a stream that gives up.

mod common;

use std::ffi::OsString;
use std::io::{pipe, Read, Write};
use std::thread;
use std::time::{Duration, Instant};

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{self, Allowed, Stopped};
use bettermemory_core::store::over_ssh::{answer, call, Why};
use bettermemory_core::sync::ssh::{authorized_key, NoLine, Ssh, Target, COMMAND};
use bettermemory_core::sync::timed::{Patience, TimeUp, Timed};
use bettermemory_core::sync::wire::{self, WireError};
use common::owner::{owner, LIMITS};
use common::paired::{provider, unpaired};

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g";

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn patience(silence: u64, whole: u64) -> Patience {
    Patience {
        silence: ms(silence),
        whole: ms(whole),
    }
}

/// A target is a name and nothing that `ssh`, or a shell that its
/// configuration has run, reads as more.
#[test]
fn only_a_name_is_a_target() {
    let good = [
        "lab-hub.local",
        "hub",
        "me@hub",
        "first.last+x@10.0.0.7",
        "fe80::1",
        "me@::1",
        "_x_",
    ];
    for name in good {
        let target = Target::parse(name).expect(name);
        assert_eq!(target.to_string(), name);
    }
    let long = "h".repeat(256);
    let bad = [
        "",
        "-",
        "-oProxyCommand=touch /tmp/x",
        "-F/tmp/x",
        "--",
        "me@-oProxyCommand=x",
        "-oProxyCommand=x@hub",
        "@hub",
        "me@",
        "a@b@c",
        "hub hub",
        " hub",
        "hub\n",
        "hub\0",
        "hub\u{1b}[2J",
        "hub;id",
        "$(id)@hub",
        "`id`",
        "hub|id",
        "hub&",
        "hub'",
        "hub\"",
        "hub\\",
        "%h",
        "hub:22",
        "ssh://hub",
        "[::1]",
        "höst",
        "hub\u{202e}",
        ".hub",
        "*",
        &long,
    ];
    for name in bad {
        assert!(Target::parse(name).is_err(), "{name:?}");
    }
}

/// Every word that is started, in its order: what the owner's configuration
/// cannot change comes before the end of the options, the target after it,
/// and then one fixed command.
#[test]
fn ssh_is_told_to_ask_nothing_and_forward_nothing() {
    let ssh = Ssh {
        command: ["ssh", "-F", "a file"].map(OsString::from).to_vec(),
        ..Ssh::default()
    };
    let target = Target::parse("me@hub").expect("a target");
    let all: Vec<String> = ssh
        .arguments(&target)
        .into_iter()
        .map(|word| word.into_string().expect("text"))
        .collect();
    assert_eq!(all[..4], ["ssh", "-F", "a file", "-T"]);
    let end = all.iter().position(|w| w == "--").expect("an end");
    assert_eq!(all[end + 1..], ["me@hub", COMMAND]);
    assert!(COMMAND.ends_with("; exec bettermemory sync answer'"));
    let options: Vec<&str> = all[4..end]
        .chunks(2)
        .map(|pair| {
            assert_eq!(pair[0], "-o");
            pair[1].as_str()
        })
        .collect();
    for option in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "VerifyHostKeyDNS=no",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "GSSAPIDelegateCredentials=no",
        "PermitLocalCommand=no",
        "RemoteCommand=none",
        "ControlPath=none",
        "ConnectTimeout=15",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=100",
    ] {
        assert!(options.contains(&option), "{option}");
    }
    assert_eq!(Ssh::default().command, ["ssh"]);
}

/// The line lets a key run one command, and no text it is made of can add
/// an option, a line or a second command.
#[test]
fn the_authorized_keys_line_is_one_command() {
    assert_eq!(
        authorized_key(&format!("{KEY} me@mac\n"), "/usr/local/bin/bettermemory").expect("a line"),
        format!("restrict,command=\"/usr/local/bin/bettermemory sync answer\" {KEY}")
    );
    let spaced = authorized_key(KEY, "/opt/my tools/$x/bettermemory").expect("a line");
    assert!(spaced.starts_with("restrict,command=\"'/opt/my tools/$x/bettermemory' sync answer\""));
    // `sshd` reads a backslash as itself, but before a quote.
    let of_windows = [
        (
            r"C:\Users\me\.local\bin\bettermemory.exe",
            r#""C:\Users\me\.local\bin\bettermemory.exe sync answer""#,
        ),
        (
            r"D:\my tools\a&b\bettermemory.exe",
            r#""\"D:\my tools\a&b\bettermemory.exe\" sync answer""#,
        ),
    ];
    for (program, command) in of_windows {
        let line = authorized_key(KEY, program).expect("a line");
        assert_eq!(line, format!("restrict,command={command} {KEY}"));
    }

    let other_kind = KEY.replace("ssh-ed25519", "ssh-rsa");
    let two = format!("{KEY}\n{KEY}");
    let after = format!("{KEY} x\nssh-rsa AAAA");
    let option = format!("command=\"sh\" {KEY}");
    let cut = &KEY[..KEY.len() - 1];
    let odd = KEY.replace("AAAC3", "AA!C3");
    let empty = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5";
    let cert = KEY.replace("ssh-ed25519", "ssh-ed25519-cert-v01@openssh.com");
    let keys = [
        "",
        "x",
        "ssh-ed25519",
        &other_kind,
        &two,
        &after,
        &option,
        cut,
        &odd,
        empty,
        &cert,
    ];
    for key in keys {
        let line = authorized_key(key, "/bin/bettermemory");
        assert_eq!(line, Err(NoLine::Key), "{key:?}");
    }
    for program in [
        "",
        "bettermemory",
        "~/bettermemory",
        "/a\"b",
        "/a'b",
        "/a\\b",
        "/a\nb",
        "/a\rb",
        "C:bettermemory.exe",
        "C:/bettermemory.exe",
        "\\\\host\\x\\bettermemory.exe",
        "C:\\a\"b",
        "C:\\%x%\\b",
        "C:\\a\nb",
        "é:\\b",
    ] {
        let line = authorized_key(KEY, program);
        assert_eq!(line, Err(NoLine::Program), "{program:?}");
    }
}

/// How `read` ended, and that it took about as long as it may.
fn gave_up<T: std::fmt::Debug>(
    work: impl FnOnce() -> std::io::Result<T>,
    least: Duration,
) -> TimeUp {
    let began = Instant::now();
    let error = work().expect_err("it gives up");
    let took = began.elapsed();
    assert!(took >= least && took < least + ms(5000), "{took:?}");
    TimeUp::of(&error).expect("a limit")
}

/// Silence ends a read and a write. A device that says a byte now and then
/// is not silent, and the limit on the whole ends it, also where there is
/// always more to read.
#[test]
fn a_silent_line_is_given_up() {
    let (from, _there) = pipe().expect("a pipe");
    let (_kept, to) = pipe().expect("a pipe");
    let mut line = Timed::over(from, to, patience(200, 60_000)).expect("a line");
    let limit = gave_up(|| line.read(&mut [0]), ms(200));
    assert_eq!(limit, TimeUp::Silence(ms(200)));
    assert!(!line.heard());
    // Nobody reads what this writes: a pipe holds only so much.
    let limit = gave_up(|| line.write_all(&vec![0; 1 << 22]), ms(200));
    assert_eq!(limit, TimeUp::Silence(ms(200)));
    assert!(line.write(b"x").is_err());

    for wait in [0, 20] {
        let (from, mut there) = pipe().expect("a pipe");
        let (_kept, to) = pipe().expect("a pipe");
        thread::spawn(move || {
            while there.write_all(&[7; 100]).is_ok() {
                thread::sleep(ms(wait));
            }
        });
        let mut line = Timed::over(from, to, patience(400, 1000)).expect("a line");
        let limit = gave_up(|| line.read_to_end(&mut Vec::new()), ms(900));
        assert_eq!(limit, TimeUp::Whole(ms(1000)));
    }
    // What came in time and was not read is not read later.
    let (from, mut there) = pipe().expect("a pipe");
    let (_kept, to) = pipe().expect("a pipe");
    there.write_all(b"in time").expect("written");
    let mut line = Timed::over(from, to, patience(5000, 100)).expect("a line");
    thread::sleep(ms(500));
    let limit = gave_up(|| line.read(&mut [0]), ms(0));
    assert_eq!(limit, TimeUp::Whole(ms(100)));
}

/// A line that takes a little at a time is slow and not silent, however long
/// the message is that goes over it.
#[test]
fn a_slow_line_is_not_a_silent_one() {
    let (from, _there) = pipe().expect("a pipe");
    let (mut back, to) = pipe().expect("a pipe");
    let slow = thread::spawn(move || {
        let (mut some, mut all) = ([0; 4096], 0);
        loop {
            match back.read(&mut some).expect("read") {
                0 => return all,
                n => all += n,
            }
            thread::sleep(ms(50));
        }
    });
    let mut line = Timed::over(from, to, patience(500, 60_000)).expect("a line");
    line.write_all(&[7; 200_000]).expect("it is taken in time");
    line.hang_up();
    assert_eq!(slow.join().expect("it ends"), 200_000);
}

/// What goes over arrives as it was, in pieces or not, and the end of the
/// other side is the end of what is read.
#[test]
fn a_line_carries_what_is_written() {
    let (from, mut there) = pipe().expect("a pipe");
    let (mut back, to) = pipe().expect("a pipe");
    let sent: Vec<u8> = (0..1_000_003_u32).map(|n| (n % 251) as u8).collect();
    let expected = sent.clone();
    let echo = thread::spawn(move || {
        let mut all = Vec::new();
        back.read_to_end(&mut all).expect("read");
        there.write_all(&all).expect("written");
    });
    let mut line = Timed::over(from, to, patience(5000, 60_000)).expect("a line");
    line.write_all(&sent).expect("written");
    line.hang_up();
    let mut got = Vec::new();
    line.read_to_end(&mut got).expect("read");
    echo.join().expect("it ends");
    assert!(got == expected && line.heard());
}

/// What was written is gone at once, and the other device has it only when a
/// slow line has carried it. It is waited for that much longer.
#[test]
fn what_a_slow_line_still_carries_is_waited_for() {
    for (bytes, is_heard) in [(3 << 10, true), (100, false)] {
        let (from, mut there) = pipe().expect("a pipe");
        thread::spawn(move || {
            thread::sleep(ms(1000));
            let _ = there.write_all(b"done");
        });
        let mut line = Timed::over(from, std::io::sink(), patience(200, 60_000)).expect("a line");
        line.write_all(&vec![0; bytes]).expect("written");
        let read = line.read(&mut [0]);
        assert_eq!(read.is_ok(), is_heard, "{bytes}: {read:?}");
        if is_heard {
            // It was heard, so what follows is waited for as ever.
            line.read_exact(&mut [0; 3]).expect("the rest");
        }
    }
}

/// A line that takes `left` bytes more, and has `said` to read.
struct Gone<'a> {
    left: usize,
    said: &'a [u8],
}

impl Read for Gone<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        self.said.read(into)
    }
}

impl Write for Gone<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = bytes.len().min(self.left);
        self.left -= n;
        if n == 0 {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A device that stopped and hung up while this one was still writing said
/// why, and that is what its owner is told.
#[test]
fn a_reason_is_heard_when_a_write_fails() {
    let mut d = owner("ssh-reason", 2);
    let mut said = Vec::new();
    wire::open(&mut said).expect("the first line");
    let stop = [("kind", "stop"), ("why", "no room")];
    let stop = stop.map(|(k, v)| (PyValue::str(k), PyValue::str(v)));
    wire::send(&mut said, &PyValue::Dict(stop.to_vec())).expect("written");
    for left in [20, 60] {
        let mut line = Gone { left, said: &said };
        let mut clock = provider();
        let store = &mut (&mut d[0].store, &mut clock as &mut dyn Provider);
        let ended = exchange::call(store, &mut line, LIMITS, &Allowed::default());
        let broken = ended.expect_err("it ends");
        assert_eq!(broken.to_string(), "the other device stopped: no room");
    }
}

/// A caller that says nothing, or stops halfway, does not hold the one that
/// answers, and neither does one that never ends its sentence.
#[test]
fn a_silent_caller_does_not_hold_the_answer() {
    let mut d = owner("ssh-silent", 2);
    let first = b"bettermemory sync 1\n".to_vec();
    let half = [first.clone(), vec![0, 0, 0, 200, b'{']].concat();
    for said in [Vec::new(), first, half] {
        let (from, mut there) = pipe().expect("a pipe");
        let (_kept, to) = pipe().expect("a pipe");
        there.write_all(&said).expect("written");
        let mut clock = provider();
        let store = &mut (&mut d[1].store, &mut clock as &mut dyn Provider);
        let began = Instant::now();
        let ended = answer(store, from, to, patience(300, 60_000), LIMITS);
        let broken = ended.expect_err("it gives up");
        assert!(began.elapsed() < ms(5000));
        let Stopped::Wire(WireError::Lost(e)) = &broken.why else {
            panic!("{broken}");
        };
        assert_eq!(TimeUp::of(e), Some(TimeUp::Silence(ms(300))));
        assert_eq!(
            broken.to_string(),
            "the connection was lost: the other device was silent for 300 milliseconds"
        );
    }
    // What was said is what it takes for the first line.
    wire::opened(&mut &b"bettermemory sync 1\n"[..]).expect("the first line");
}

/// Nobody is called for a store that is not paired, and a program that is
/// not there is said to be so.
#[test]
fn a_store_that_is_not_paired_calls_nobody() {
    let missing = Ssh {
        command: vec!["/no/such/program/ssh".into()],
        ..Ssh::default()
    };
    let target = Target::parse("hub").expect("a target");
    let mut alone = unpaired("ssh-alone");
    let mut d = owner("ssh-missing", 2);
    let expected = [
        (&mut alone.store, "this device is not paired with another"),
        (&mut d[0].store, "ssh was not found on this device"),
    ];
    for (store, why) in expected {
        let mut clock = provider();
        let store = &mut (store, &mut clock as &mut dyn Provider);
        let failed =
            call(store, &missing, &target, LIMITS, &Allowed::default()).expect_err("it stops");
        assert_eq!(failed.to_string(), why);
        assert!(matches!(failed.why, Why::Ended(..) | Why::NoSsh(_)));
    }
}
