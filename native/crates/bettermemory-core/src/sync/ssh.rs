//! OpenSSH as the line between two devices: `ssh` started as a child
//! process, with its input and output as the stream an exchange runs over.
//!
//! SSH carries the bytes and encrypts them. Nothing is trusted for having
//! come over it: the exchange has each device show its own key.
//!
//! The program is started without a shell and is told who to call and the
//! one fixed command, so nothing of a store is ever in its arguments. It
//! uses the owner's own ssh configuration, but for what [`OPTIONS`] says:
//! it asks nothing, forwards nothing and takes no host key it does not know.
//! What it writes on its error output is kept for the message of why it
//! failed, and for nothing else.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::Ipv6Addr;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::timed::{Patience, Timed, Waits};

/// What runs on the other device. A key that may run one command only runs
/// that one, whatever is asked for here.
///
/// `ssh` runs it in no login shell, and one of those often knows less places
/// for programs than the owner's terminal: on a Mac neither `~/.local/bin`,
/// where uv, pipx and pip put them, nor Homebrew's. So those are looked in
/// after the ones it knows. `sh` runs it since the owner's own shell can be
/// one with another language.
pub const COMMAND: &str =
    "sh -c 'PATH=\"$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin\"; \
     export PATH; exec bettermemory sync answer'";

/// What is asked for where [`COMMAND`] came to nothing: a machine with Windows
/// has no `sh`. Its `cmd` and its PowerShell run this alike, as does any other
/// shell, and look for the program where the owner's settings say.
pub const PLAIN: &str = "bettermemory sync answer";

/// What a shell ends with that does not find the program it is to run. Those
/// of Windows end with 1 ([`Closed::no_program`]).
pub const NOT_FOUND: i32 = 127;

/// What `ssh` is told before the owner's configuration is read. The first
/// value it finds for an option stands, so none of these can be changed
/// there. They are for the connection to the other device. The `ssh` that a
/// `ProxyJump` starts for the machine between goes by the configuration
/// alone, and what it carries is encrypted to the other device.
pub const OPTIONS: [&str; 20] = [
    // Ask nothing: nobody may be there to answer.
    "BatchMode=yes",
    // A host key that is not known already is refused, as is one that
    // changed, whatever the configuration allows.
    "StrictHostKeyChecking=yes",
    "VerifyHostKeyDNS=no",
    "NoHostAuthenticationForLocalhost=no",
    "UpdateHostKeys=no",
    // Give the other device nothing of this one but the line.
    "ClearAllForwardings=yes",
    "ForwardAgent=no",
    "ForwardX11=no",
    "GSSAPIDelegateCredentials=no",
    "Tunnel=no",
    // Run nothing here, and nothing there but the one command.
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    // A connection of its own: one shared with other sessions would outlive
    // this one, or end with another.
    "ControlMaster=no",
    "ControlPath=none",
    // Notice a machine that is not there. One that went away is noticed by
    // [`super::timed::Patience`], which says so and knows what is still on
    // its way: `ssh` asks behind that, and would take a slow line for dead.
    // It asks to keep the line open, and gives up 25 minutes after it.
    "ConnectTimeout=15",
    "ConnectionAttempts=1",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=100",
    "AddKeysToAgent=no",
    "LogLevel=ERROR",
];

/// How OpenSSH on Windows tells a program of its own what kind of files its
/// input and output are. What `sshd` starts has it too, and an `ssh` started
/// from there takes it for its own: it waits for input and does nothing else.
const FD_STATE: &str = "c28fc6f98a2c44abbbd89d6a3037d0d9_POSIX_FD_STATE";

/// The most bytes kept of what `ssh` writes on its error output. The last
/// ones say why it failed.
const MOST_SAID: usize = 2048;

/// The most characters of it that are shown.
const MOST_SHOWN: usize = 300;

/// How long `ssh` has to end by itself once the exchange is over.
const GRACE: Duration = Duration::from_secs(2);

/// How long what it said last is waited for once it has ended. Only a
/// program it left behind keeps that open any longer.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// The most characters of a user or a host.
const MOST_NAME: usize = 255;

/// Who to call: a host, a user at a host, or a name from the owner's ssh
/// configuration.
///
/// It is held to letters, digits, `.`, `_` and `-` (and `+` in a user), and
/// to an IPv6 address, and starts with none that `ssh` reads as an option.
/// The configuration can put it into a command that a shell runs
/// (`ProxyCommand`, `Match exec`), so no character that means something to
/// a shell gets through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target(String);

/// A text that is no [`Target`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoTarget;

impl fmt::Display for NoTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "that is not a device to call. Give a host, user@host, or a name from your ssh \
             configuration (which is also where a port goes)",
        )
    }
}

impl std::error::Error for NoTarget {}

impl Target {
    pub fn parse(text: &str) -> Result<Target, NoTarget> {
        let is_name = |name: &str, also: &str| {
            let fits = |c: char| c.is_ascii_alphanumeric() || also.contains(c);
            (1..=MOST_NAME).contains(&name.len())
                && !name.starts_with(['-', '.', '+'])
                && name.chars().all(fits)
        };
        let (user, host) = match text.rsplit_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, text),
        };
        let is_host = is_name(host, "._-") || host.parse::<Ipv6Addr>().is_ok();
        if is_host && user.is_none_or(|user| is_name(user, "._-+")) {
            Ok(Target(text.to_owned()))
        } else {
            Err(NoTarget)
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How to call.
#[derive(Clone, Debug)]
pub struct Ssh {
    /// The program, and what it is given before anything else: `ssh`, or
    /// for example `ssh -F FILE` for a configuration of its own.
    pub command: Vec<OsString>,
    pub patience: Patience,
}

impl Default for Ssh {
    fn default() -> Ssh {
        Ssh {
            command: vec!["ssh".into()],
            patience: Patience::default(),
        }
    }
}

impl Ssh {
    /// All that is started, in order.
    pub fn arguments(&self, target: &Target) -> Vec<OsString> {
        self.arguments_for(target, COMMAND)
    }

    fn arguments_for(&self, target: &Target, command: &str) -> Vec<OsString> {
        let mut all = self.command.clone();
        // No terminal there.
        all.push("-T".into());
        for option in OPTIONS {
            all.extend(["-o".into(), option.into()]);
        }
        // What follows is no option.
        all.extend(["--".into(), OsString::from(&target.0)]);
        all.push(command.into());
        all
    }

    /// Start calling `target`, to run `command` there: [`COMMAND`] or
    /// [`PLAIN`]. Whether it can be reached shows when the line is read.
    pub fn call(&self, target: &Target, command: &'static str) -> io::Result<Link> {
        let all = self.arguments_for(target, command);
        let (program, rest) = all.split_first().ok_or(io::ErrorKind::InvalidInput)?;
        let mut command = Command::new(program);
        command
            .args(rest)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A window that asks for a password is a question too, also one
            // asked by the `ssh` that a jump host needs.
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env_remove("SSH_ASKPASS")
            .env_remove("DISPLAY")
            .env_remove(FD_STATE);
        let (child, others) = started(&mut command)?;
        let mut link = Link {
            child,
            others,
            line: None,
            said: Arc::default(),
            all_said: None,
        };
        // From here on the program ends with `link`, whatever fails.
        let pipes = (
            link.child.stdin.take(),
            link.child.stdout.take(),
            link.child.stderr.take(),
        );
        let (Some(to), Some(from), Some(errors)) = pipes else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let (open, all_said) = sync_channel(0);
        let said = Arc::clone(&link.said);
        thread::Builder::new().spawn(move || listen(errors, &said, open))?;
        link.all_said = Some(all_said);
        link.line = Some(Timed::over(from, to, self.patience)?);
        Ok(link)
    }
}

/// What holds all that `ssh` started, where that is not the session it leads.
#[cfg(not(windows))]
type Others = ();
#[cfg(windows)]
type Others = bettermemory_sys::job::Job;

/// Have the program lead a session of its own. It then has no terminal to
/// ask on, neither has one it starts itself, and all of them can be ended
/// together. It gets no file this process has open.
#[cfg(unix)]
fn started(command: &mut Command) -> io::Result<(Child, Others)> {
    bettermemory_sys::start_new_session(command);
    bettermemory_sys::close_fds_above_stdio(command);
    Ok((command.spawn()?, ()))
}

/// Have the program open no window, and so have no console to ask on. What it
/// starts itself (the `ssh` that a jump host needs) is in one job with it.
#[cfg(windows)]
fn started(command: &mut Command) -> io::Result<(Child, Others)> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    bettermemory_sys::job::spawn_in_job(command, CREATE_NO_WINDOW)
}

#[cfg(not(any(unix, windows)))]
fn started(command: &mut Command) -> io::Result<(Child, Others)> {
    Ok((command.spawn()?, ()))
}

/// Keep the last of what is written on `errors`, however much it is, until
/// it closes. That `open` is dropped then tells so.
fn listen(mut errors: ChildStderr, said: &Mutex<Vec<u8>>, open: SyncSender<()>) {
    let mut buffer = [0; 4096];
    loop {
        match errors.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                said.extend(&buffer[..n]);
                let past = said.len().saturating_sub(MOST_SAID);
                said.drain(..past);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    drop(open);
}

/// `ssh` while it runs. It is ended with this, however that comes about.
pub struct Link {
    child: Child,
    /// Whatever is left of it once `ssh` has ended goes with this.
    #[cfg_attr(not(windows), allow(dead_code))]
    others: Others,
    line: Option<Timed>,
    said: Arc<Mutex<Vec<u8>>>,
    all_said: Option<Receiver<()>>,
}

/// How `ssh` ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Closed {
    /// What it ended with: 255 where it failed itself, and otherwise what
    /// the command on the other device ended with. None where it was ended.
    pub code: Option<i32>,
    /// The last of what it, or the other device, wrote as an error: one
    /// line, and not long.
    pub said: String,
    /// Did anything come from the other device?
    pub heard: bool,
    /// Did bettermemory there say why it does not answer?
    pub is_answer: bool,
    /// Did a shell there say that it found no program of a name that it was
    /// asked for?
    pub no_program: bool,
    /// Was bettermemory found there, and not the Python it runs on?
    pub no_python: bool,
}

impl Closed {
    /// Could another command be run there, where this one was not? `ssh` got
    /// through, the command ended by itself, and there was no word of
    /// bettermemory's.
    pub fn is_worth_another(&self) -> bool {
        let is_ended = self
            .code
            .is_some_and(|code| ![255, NOT_FOUND].contains(&code));
        is_ended && !self.heard && !self.is_answer
    }

    /// Was the program not found there?
    pub fn is_missing(&self) -> bool {
        self.code == Some(NOT_FOUND) || self.no_program
    }
}

/// What `sync answer` ends with where it does not answer
/// ([`crate::cli::sync_cmd`]). It then says why in a line that starts with its
/// name.
const REFUSED: std::ops::RangeInclusive<i32> = 1..=3;

/// Does a shell say in `said` that it found none of the programs in
/// [`COMMAND`] or [`PLAIN`]? One of Windows says so in the owner's language,
/// but puts the name in quotes in all of them. An `sh` ends with
/// [`NOT_FOUND`], but PowerShell passes that on as a 1.
fn finds_none(said: &str) -> bool {
    let is_quote = |c: Option<char>| c.is_some_and(|c| "'\"`‘’‚“”„«»".contains(c));
    let is_quoted = |name: &str| {
        said.match_indices(name).any(|(at, _)| {
            let (before, after) = (&said[..at], &said[at + name.len()..]);
            is_quote(before.chars().next_back()) && is_quote(after.chars().next())
        })
    };
    // PowerShell's own word for it, where the rest was cut off.
    said.contains("CommandNotFoundException")
        || said.contains("exec: bettermemory: ")
        || is_quoted("sh")
        || is_quoted("bettermemory")
}

/// What an install that uv made says on Windows where it does not get to its
/// Python: the `bettermemory.exe` on the `PATH`, and the `python.exe` behind it.
const NO_PYTHON: [&str; 2] = [
    "uv trampoline failed to spawn Python",
    "did not find executable at '",
];

impl Link {
    fn line(&mut self) -> io::Result<&mut Timed> {
        let gone = || io::Error::from(io::ErrorKind::BrokenPipe);
        self.line.as_mut().ok_or_else(gone)
    }

    /// What says how long the other device is waited for.
    pub fn waits(&self) -> Option<Waits> {
        self.line.as_ref().map(Timed::waits)
    }

    /// Close the line and see how `ssh` ends. It is given a moment to.
    pub fn end(mut self) -> Closed {
        let mut heard = false;
        if let Some(line) = &mut self.line {
            line.hang_up();
            heard = line.heard();
        }
        let until = Instant::now() + GRACE;
        let ended = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(5)),
                _ => break None,
            }
        };
        if ended.is_none() {
            self.kill();
        }
        if let Some(all_said) = &self.all_said {
            let _ = all_said.recv_timeout(LAST_WORDS);
        }
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        let code = ended.and_then(|status| status.code());
        let text = String::from_utf8_lossy(&said);
        let mut lines = text.lines();
        Closed {
            code,
            said: shown(&said),
            heard,
            is_answer: code.is_some_and(|code| REFUSED.contains(&code))
                && lines.any(|line| line.starts_with("bettermemory: ")),
            no_program: finds_none(&text),
            no_python: NO_PYTHON.iter().any(|words| text.contains(words)),
        }
    }

    /// End it and all it started, and wait until it is gone. One that ended
    /// before is left as it is.
    fn kill(&mut self) {
        #[cfg(unix)]
        let _ = bettermemory_sys::kill_session(&mut self.child);
        #[cfg(windows)]
        let _ = self.others.end();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Read for Link {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.line()?.read(into)
    }
}

impl Write for Link {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.line()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.line()?.flush()
    }
}

/// Does `c` show nothing, or change how what is beside it is shown?
pub(crate) fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}'
                | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// `text` without what colors it on a terminal. PowerShell 7 writes its errors
/// with that wherever they go.
fn plain(text: &str) -> String {
    let mut parts = text.split("\u{1b}[");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let rest = part.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        match rest.strip_prefix('m') {
            Some(rest) => out.push_str(rest),
            None => out.extend(["\u{1b}[", part]),
        }
    }
    out
}

/// The end of `said`, fit to be shown: one line, and not long.
fn shown(said: &[u8]) -> String {
    let text = plain(&String::from_utf8_lossy(said));
    let seen: String = text
        .chars()
        .map(|c| if unseen(c) { ' ' } else { c })
        .collect();
    let line = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    let past = line.chars().count().saturating_sub(MOST_SHOWN);
    line.chars().skip(past).collect()
}

/// The kinds of public key OpenSSH has.
const KINDS: [&str; 7] = [
    "ssh-ed25519",
    "sk-ssh-ed25519@openssh.com",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-rsa",
];

/// Why there is no line for `authorized_keys`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoLine {
    /// The text is not one public key.
    Key,
    /// The program's path does not start at the root, or has a character
    /// that cannot be written there.
    Program,
}

impl fmt::Display for NoLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NoLine::Key => "that is not one public key, as a .pub file holds it",
            NoLine::Program => {
                "the path of bettermemory has to start with / and can have no quotes, \
                 backslashes or line breaks (on Windows with a drive, and no quotes, percent \
                 signs or line breaks)"
            }
        })
    }
}

impl std::error::Error for NoLine {}

/// The line for a device's `~/.ssh/authorized_keys` that lets whoever has
/// `key` answer to a sync there, and do nothing else: `restrict` takes away
/// a terminal and every kind of forwarding, and `command` stands for
/// whatever they ask to run.
///
/// `key` is what a `.pub` file holds. Its comment is left out. `program` is
/// the whole path of bettermemory on that device.
pub fn authorized_key(key: &str, program: &str) -> Result<String, NoLine> {
    let mut words = key.trim_end_matches(['\r', '\n']).split(' ');
    let kind = words.next().filter(|kind| KINDS.contains(kind));
    let (kind, blob) = kind.zip(words.next()).ok_or(NoLine::Key)?;
    // Written into another device's file: one line, and a key of the kind
    // it says it is.
    if key.trim_end_matches(['\r', '\n']).contains(['\r', '\n']) || !is_blob(blob, kind) {
        return Err(NoLine::Key);
    }
    Ok(format!("{} {kind} {blob}", held_to(program)?))
}

/// What stands before a key in `authorized_keys` to hold it to the one
/// command, `program` being the whole path of bettermemory there.
pub fn held_to(program: &str) -> Result<String, NoLine> {
    if program.contains(|c| unseen(c) || c == '"') {
        return Err(NoLine::Program);
    }
    // A shell runs it there.
    let is_plain = |also: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || also.contains(c);
        program.chars().all(plain)
    };
    let program = if program.starts_with('/') && !program.contains(['\'', '\\']) {
        match is_plain("/._-+") {
            true => program.to_owned(),
            false => format!("'{program}'"),
        }
    } else if has_drive(program) && !program.contains('%') {
        // `sshd` takes a backslash for itself only before a quote. In quotes
        // `cmd` runs it. PowerShell does not, and where the owner has set that
        // for `sshd` such a path needs a `&` before it.
        match is_plain("\\/:._-+") {
            true => program.to_owned(),
            false => format!("\\\"{program}\\\""),
        }
    } else {
        return Err(NoLine::Program);
    };
    Ok(format!("restrict,command=\"{program} sync answer\""))
}

/// Does `path` start as a whole path of Windows does, `C:\`?
fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
}

/// Is `blob` base64 of a key that names `kind`?
fn is_blob(blob: &str, kind: &str) -> bool {
    let digits = blob.trim_end_matches('=');
    if !blob.len().is_multiple_of(4) || blob.len() - digits.len() > 2 {
        return false;
    }
    let (mut bytes, mut held, mut bits) = (Vec::new(), 0_u32, 0);
    for c in digits.bytes() {
        let digit = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return false,
        };
        held = (held << 6 | u32::from(digit)) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    let length = u32::try_from(kind.len()).unwrap_or_default();
    let named = [&length.to_be_bytes(), kind.as_bytes()].concat();
    bytes.len() > named.len() && bytes.starts_with(&named)
}
