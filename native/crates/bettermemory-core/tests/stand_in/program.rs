//! What the tests of the commands start in the place of `ssh` and of a person
//! at a terminal, on every system: Windows has no `sh` and no pseudo terminal
//! that a line of Python opens.
//!
//! - `stand-in --play STEP... ssh ARGS...` does the steps. Without `--play`
//!   they are the lines of a file beside it, `NAME.play`, so a copy of it can
//!   be called `ssh`.
//! - `stand-in --sit ANSWERS PROGRAM ARGS...` runs a program at a console and
//!   answers its questions (Windows).

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{exit, Child, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

fn main() {
    let words: Vec<OsString> = std::env::args_os().skip(1).collect();
    let is = |at: usize, word: &str| words.get(at).is_some_and(|of| of == word);
    if is(0, "--sit") {
        exit(sits(&words[1..]));
    }
    let (steps, given): (Vec<String>, Vec<String>) = if is(0, "--play") {
        let mut words = words.iter().skip(1).map(text);
        let steps = words.by_ref().take_while(|word| word != "ssh").collect();
        (steps, words.collect())
    } else {
        let beside = std::env::current_exe()
            .expect("a path")
            .with_extension("play");
        let steps = fs::read_to_string(beside).expect("the steps");
        let steps = steps.lines().map(str::to_owned).collect();
        (steps, words.iter().map(text).collect())
    };
    let mut code = 0;
    let mut is_skipped = false;
    for step in &steps {
        let (what, of) = step.split_once(' ').unwrap_or((step, ""));
        // `when TEXT`: what follows, to `end`, only if that is what `ssh` was
        // to run there.
        match what {
            "when" => is_skipped = !given.last().is_some_and(|asked| asked.starts_with(of)),
            "end" => is_skipped = false,
            _ if is_skipped => {}
            _ => plays(what, of, &given, &mut code),
        }
    }
    exit(code);
}

fn text(word: &OsString) -> String {
    word.to_str().expect("text").to_owned()
}

fn number(of: &str) -> u64 {
    of.parse().expect("a number")
}

fn plays(what: &str, of: &str, given: &[String], code: &mut i32) {
    match what {
        "args" => fs::write(of, given.join("\n") + "\n").expect("written"),
        "env" => {
            let (name, is) = of.split_once('=').expect("NAME=VALUE");
            std::env::set_var(name, is);
        }
        "say" => io::stderr().write_all(&bytes(of)).expect("said"),
        "out" => {
            io::stdout().write_all(&bytes(of)).expect("written");
            io::stdout().flush().expect("written");
        }
        // So many bytes of what the caller says.
        "take" => {
            let mut all = vec![0; number(of) as usize];
            io::stdin().read_exact(&mut all).expect("heard");
        }
        "flood" => {
            let some = [b'x'; 4096];
            for _ in 0..number(of) / 4096 {
                io::stderr().write_all(&some).expect("written");
            }
        }
        // For as long as somebody listens.
        "floods" => {
            std::thread::spawn(|| while io::stderr().write_all(&[b'x'; 4096]).is_ok() {});
        }
        "run" => *code = ended(&mut started(of, Stdio::inherit(), Stdio::inherit())),
        // The line breaks after so many bytes, one way or the other.
        "cut-in" => {
            let (most, of) = of.split_once(' ').expect("a number and a program");
            let mut child = started(of, Stdio::piped(), Stdio::inherit());
            let to = child.stdin.take().expect("piped");
            let most = number(most);
            std::thread::spawn(move || passes(io::stdin(), to, most));
            *code = ended(&mut child);
        }
        "cut-out" => {
            let (most, of) = of.split_once(' ').expect("a number and a program");
            let mut child = started(of, Stdio::inherit(), Stdio::piped());
            let from = child.stdout.take().expect("piped");
            passes(from, io::stdout(), number(most));
            // This one's own end closes when it ends, and not before.
            let _ = child.kill();
            *code = ended(&mut child);
        }
        // `TEXT|ASKED|GO|PROGRAM...`: once the caller has said TEXT, it says
        // so in the file ASKED, and passes that on when there is the file GO.
        "hold" => {
            let mut words = of.splitn(4, '|');
            let mut word = || words.next().expect("four words").to_owned();
            let (held, asked, go) = (word(), word(), word());
            let mut child = started(&word(), Stdio::piped(), Stdio::inherit());
            let mut to = child.stdin.take().expect("piped");
            std::thread::spawn(move || {
                let (mut some, mut heard, mut is_held) = ([0; 4096], Vec::new(), false);
                while let Ok(n @ 1..) = io::stdin().read(&mut some) {
                    heard.extend_from_slice(&some[..n]);
                    let is_said =
                        |all: &[u8]| all.windows(held.len()).any(|part| part == held.as_bytes());
                    if !is_held && is_said(&heard) {
                        is_held = true;
                        fs::write(&asked, "").expect("written");
                        awaits(&go);
                    }
                    if to.write_all(&some[..n]).and_then(|()| to.flush()).is_err() {
                        return;
                    }
                }
            });
            *code = ended(&mut child);
        }
        // Another one, that stays.
        "start" => {
            let me = std::env::current_exe().expect("a path");
            let mut command = Command::new(me);
            command.args(["--play", "sleep 300", "ssh"]);
            let mut child = command.spawn().expect("started");
            fs::write(of, child.id().to_string()).expect("written");
            std::thread::spawn(move || child.wait());
        }
        "pid" => fs::write(of, std::process::id().to_string()).expect("written"),
        // Nothing more comes from it, and it stays.
        "shut" => shuts(),
        "sleep" => sleep(Duration::from_secs(number(of))),
        "touch" => fs::write(of, "").expect("written"),
        "until" => awaits(of),
        // Reads a store, and is in the middle of that for as long as its
        // input is open.
        "reads" => {
            let store = rusqlite::Connection::open(of).expect("a store");
            store
                .execute_batch("BEGIN; SELECT count(*) FROM log")
                .expect("read");
            println!("in");
            io::copy(&mut io::stdin(), &mut io::sink()).expect("heard");
        }
        "exit" => exit(i32::try_from(number(of)).expect("a status")),
        _ => panic!("no step: {what} {of}"),
    }
}

/// Close this program's output.
#[cfg(unix)]
fn shuts() {
    use std::os::fd::FromRawFd;
    // SAFETY: nothing is written to it after this.
    drop(unsafe { fs::File::from_raw_fd(1) });
}

#[cfg(windows)]
fn shuts() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    // SAFETY: nothing is written to it after this.
    drop(unsafe { fs::File::from_raw_handle(io::stdout().as_raw_handle()) });
}

fn awaits(file: &str) {
    while !Path::new(file).exists() {
        sleep(Duration::from_millis(10));
    }
}

/// `of` with `\xHH` as that byte.
fn bytes(of: &str) -> Vec<u8> {
    let mut parts = of.split("\\x");
    let mut out = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        out.push(u8::from_str_radix(&part[..2], 16).expect("two digits"));
        out.extend(&part.as_bytes()[2..]);
    }
    out
}

/// `PROGRAM|ARG|ARG`
fn started(of: &str, from: Stdio, to: Stdio) -> Child {
    let mut words = of.split('|');
    let mut command = Command::new(words.next().expect("a program"));
    command.args(words).stdin(from).stdout(to);
    command.spawn().expect("started")
}

fn ended(child: &mut Child) -> i32 {
    child.wait().expect("ended").code().unwrap_or(1)
}

fn passes(mut from: impl Read, mut to: impl Write, mut left: u64) {
    let mut some = [0; 4096];
    while left > 0 {
        let most = some.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let Ok(n @ 1..) = from.read(&mut some[..most]) else {
            return;
        };
        if to.write_all(&some[..n]).and_then(|()| to.flush()).is_err() {
            return;
        }
        left -= n as u64;
    }
}

/// Run a program at this process's console, and answer each question it asks
/// there: with the next of the answers between `|`, and with the last from
/// then on. `~` is a line end. `INT` ends it while it waits, as Ctrl-C does.
/// What stands on the screen in the end goes to stdout.
#[cfg(windows)]
fn sits(words: &[OsString]) -> i32 {
    use bettermemory_sys::console::Console;

    let answers = text(&words[0]);
    let answers: Vec<&str> = answers.split('|').collect();
    let mut questions = 0;
    // No line of a command is longer, and no command says more.
    let console = Console::sized(1200, 900).expect("a console");
    let (input, output) = console.ends().expect("its ends");
    let mut child = Command::new(&words[1])
        .args(&words[2..])
        .stdin(input)
        .stdout(output.try_clone().expect("its end"))
        .stderr(output)
        .spawn()
        .expect("started");
    let mut answered = 0;
    loop {
        let status = child.try_wait().expect("asked");
        let (said, asks) = console.shows("Type yes: ").expect("read");
        if let Some(status) = status {
            print!("{said}");
            return status.code().unwrap_or(1);
        }
        // The question that was answered still stands there for a moment.
        let lines = said.lines().count();
        if asks && lines > answered {
            answered = lines;
            let answer = answers[questions.min(answers.len() - 1)];
            questions += 1;
            let typed = answer.replace('~', "\n") + "\n";
            console.types(&typed).expect("typed");
        } else if answers == ["INT"] && said.contains("Ctrl-C stops this") {
            let _ = child.kill();
        }
        sleep(Duration::from_millis(20));
    }
}

#[cfg(not(windows))]
fn sits(_: &[OsString]) -> i32 {
    panic!("a pseudo terminal is there for this")
}
