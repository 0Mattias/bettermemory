//! `bettermemory sync now TARGET` and `bettermemory sync answer`: one sync
//! with another device, by hand, and the other end of it. `sync forget` and
//! `sync prune` are in [`super::forget_cmd`].
//!
//! The reference has no such command, so its parser does not know it: the
//! binary hands it here before that parser sees the arguments.
//!
//! Neither command pairs a store. One that is not paired is told so, and
//! nobody is called for it.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IsTerminal};
use std::path::Path;

use super::forget_cmd;
use crate::argparse::Outcome;
use crate::pyvalue::PyStr;
use crate::store::brake::{Loss, Shown, MOST_FORGOTTEN};
use crate::store::exchange::{Allowed, Report, Stopped};
use crate::store::over_ssh::{self, Opened};
use crate::store::pair_over_ssh;
use crate::store::received::Took;
use crate::sync::ssh::{Ssh, Target};
use crate::sync::timed::Patience;
use crate::unicode::{self, cps};

/// It came to its end.
pub const DONE: i32 = 0;
/// It ended before it was done. What it had done by then stays.
pub const BROKE_OFF: i32 = 1;
/// It was not asked for as it has to be.
pub const NOT_SO: i32 = 2;
/// There is no store to sync here, or it does not open.
pub const NO_STORE: i32 = 3;

const USAGE: &str = "\
usage: bettermemory sync now TARGET [--yes]
       bettermemory sync forget ID...
       bettermemory sync prune --older-than DAYS [--dry-run]
       bettermemory sync answer

now TARGET  Sync this device's memories with those of a device it is paired
            with. TARGET is what you would give ssh: a host, user@host, or a
            name from your ssh configuration. Where other devices forgot more
            than they may take from yours in a day, it lists what waits and
            asks. --yes says yes to that list without asking, and to nothing
            that comes later.
forget ID   Forget these memories for good, here and on every device this one
            is paired with. Nothing brings them back.
prune       Forget for good the memories removed more than DAYS days ago, as
            far as every device has heard of the removal.
answer      The other end of `now`. ssh starts this for a paired device; it is
            not for use by hand.
";

/// The most lines of one kind a report has.
const MOST_LINES: usize = 20;

pub(super) fn ended(code: i32, stdout: &str, stderr: &str) -> Outcome {
    Outcome {
        code,
        stdout: cps(stdout),
        stderr: cps(stderr),
    }
}

pub(super) fn failed(code: i32, why: impl std::fmt::Display) -> Outcome {
    ended(code, "", &format!("bettermemory: {why}\n"))
}

pub(super) fn words(argv: &[PyStr]) -> Vec<String> {
    argv.iter()
        .map(|word| unicode::to_string(word).unwrap_or_default())
        .collect()
}

/// `bettermemory sync` with `argv` after it, for the build `version`.
pub fn run(argv: &[PyStr], version: &str) -> Outcome {
    match argv.split_first() {
        Some((word, rest)) if *word == cps("forget") => return forget_cmd::forget(rest, version),
        Some((word, rest)) if *word == cps("prune") => return forget_cmd::prune(rest, version),
        _ => {}
    }
    let words = words(argv);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        // Whatever else it is given: what a caller asks for is not what
        // this does.
        ["answer", ..] => answer(version),
        ["-h" | "--help"] | ["now", "-h" | "--help"] => ended(DONE, USAGE, ""),
        ["now", target, "--yes"] | ["now", "--yes", target] => called(target, true, version),
        ["now", target] if *target != "--yes" => called(target, false, version),
        _ => ended(NOT_SO, "", USAGE),
    }
}

/// Why the store was not opened: for its owner, and for another device.
pub(super) struct Unopened {
    pub(super) code: i32,
    pub(super) why: String,
    there: &'static str,
}

/// The store the owner's settings choose, as `log verify` finds it.
#[cfg(unix)]
pub(super) fn open(version: &str, logged: &mut String) -> Result<Opened, Unopened> {
    use super::common::read_only_path::{PathError, PathGuards, PathWarning, WarningError};
    use super::common::read_only_store_path;
    use crate::json::utf8_text;
    use crate::store::key_directory;

    let no = |why: String| Unopened {
        code: NO_STORE,
        why,
        there: UNOPENED_THERE,
    };
    let mut warn = |warning: PathWarning<'_>| -> Result<(), WarningError<()>> {
        match warning {
            PathWarning::Config(message) => logged.push_str(&utf8_text(message)),
            PathWarning::System { directory, .. } => logged.push_str(&format!(
                "the store is in a system directory: {}",
                directory.display()
            )),
        }
        logged.push('\n');
        Ok(())
    };
    let mut guards = PathGuards::default();
    let path = match read_only_store_path(&Named, Some(NO_STORE), &mut guards, &mut warn) {
        Ok(path) => path,
        Err(PathError::Exit(exit)) => {
            let line = utf8_text(&exit.stderr);
            let line = line.trim_end();
            return Err(no(line.strip_prefix(PROG).unwrap_or(line).to_owned()));
        }
        Err(PathError::Raised(error)) => return Err(no(utf8_text(&error.message))),
        Err(PathError::Logger(())) => return Err(no("the settings were not read".to_owned())),
    };
    let keys = key_directory::resolve_keys_dir(None).map_err(|e| no(utf8_text(&e.message)))?;
    let keys = key_directory::os_path(&keys)
        .map_err(|_| no("the keys directory has no name on this system".to_owned()))?;
    open_at(&path, &keys, version)
}

/// The store at `path`, its keys in `keys`.
pub(super) fn open_at(path: &Path, keys: &Path, version: &str) -> Result<Opened, Unopened> {
    use crate::store::open::{NotPorted, OpenError};

    let no = |why: String| Unopened {
        code: NO_STORE,
        why,
        there: UNOPENED_THERE,
    };
    Opened::at(path, keys, version).map_err(|e| match e {
        OpenError::NotFound(_) => Unopened {
            there: "there is no store on that device where its settings say",
            ..no(format!(
                "there is no store at {}. `bettermemory project list` makes one",
                path.display()
            ))
        },
        OpenError::NotPorted(NotPorted::KeyMissing | NotPorted::KeyForeign) => no(format!(
            "the key of the store at {} is not in {}. If the keys are kept elsewhere, set \
             BETTERMEMORY_KEYS_DIR",
            path.display(),
            keys.display()
        )),
        e => no(e.to_string()),
    })
}

/// What another device is told of a store that does not open.
const UNOPENED_THERE: &str =
    "its store could not be opened; `bettermemory sync now` on that device says why";

/// What the command that starts this program on Windows sets, each time: the
/// store's file and the directory of its keys, as the owner's settings say
/// (`native_program.py`), or why there is no store to open.
#[cfg(not(unix))]
const PLACE: [&str; 2] = ["BETTERMEMORY_SYNC_STORE", "BETTERMEMORY_SYNC_KEYS"];
#[cfg(not(unix))]
const NO_PLACE: &str = "BETTERMEMORY_SYNC_NO_STORE";

/// The store the owner's settings choose, as the command found it that started
/// this program. The settings are read on POSIX alone here.
#[cfg(not(unix))]
pub(super) fn open(version: &str, _: &mut String) -> Result<Opened, Unopened> {
    let set = |name| std::env::var_os(name).filter(|is| !is.is_empty());
    let no = |code, why: String| Unopened {
        code,
        why,
        there: UNOPENED_THERE,
    };
    if let Some(why) = set(NO_PLACE) {
        return Err(no(NO_STORE, why.to_string_lossy().into_owned()));
    }
    match PLACE.map(set) {
        [Some(store), Some(keys)] => open_at(Path::new(&store), Path::new(&keys), version),
        _ => {
            let why = "this program is started by `bettermemory`, which finds the store";
            Err(no(NOT_SO, why.to_owned()))
        }
    }
}

#[cfg(unix)]
const PROG: &str = "bettermemory sync: error: ";

/// What the choice of a store asks of a parser: only a name, for its errors.
#[cfg(unix)]
struct Named;

#[cfg(unix)]
impl super::UsageError for Named {
    fn prog(&self) -> &PyStr {
        static PROG: std::sync::LazyLock<PyStr> =
            std::sync::LazyLock::new(|| cps("bettermemory sync"));
        &PROG
    }

    fn error(&self, message: &PyStr) -> super::Exit {
        super::Exit {
            code: NOT_SO,
            stderr: [cps(PROG), message.clone()].concat(),
        }
    }
}

/// Everything written here but the exchange goes to the other device as an
/// error of `ssh`'s: it says no more than that device may know.
fn answer(version: &str) -> Outcome {
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        return failed(
            NOT_SO,
            "sync answer talks to another device over ssh, and not to a person",
        );
    }
    let mut store = match open(version, &mut String::new()) {
        Ok(store) => store,
        Err(no) => return failed(no.code, no.there),
    };
    let (from, to) = (io::stdin(), io::stdout());
    let (keys, id) = store.place();
    if let Some(waits) = pair_over_ssh::waiting(&keys, &id) {
        // Its own store is what the two pair.
        drop(store);
        return match pair_over_ssh::bridge(waits, from, to) {
            Ok(()) => ended(DONE, "", ""),
            Err(_) => failed(BROKE_OFF, "the line to the one that waits there broke"),
        };
    }
    let limits = over_ssh::limits();
    match over_ssh::answer(&mut store, from, to, Patience::default(), limits) {
        Ok(_) => ended(DONE, "", ""),
        Err(broken) => match broken.why {
            Stopped::Store(_) => failed(BROKE_OFF, "its store could not be written"),
            why => failed(BROKE_OFF, format!("sync ended early on that device: {why}")),
        },
    }
}

fn called(target: &str, yes: bool, version: &str) -> Outcome {
    match Target::parse(target) {
        Ok(target) => now(&target, yes, version),
        Err(why) => failed(NOT_SO, why),
    }
}

/// With `yes` the owner has said it before to what this one sync holds back.
fn now(target: &Target, yes: bool, version: &str) -> Outcome {
    let mut logged = String::new();
    let mut store = match open(version, &mut logged) {
        Ok(store) => store,
        Err(no) => {
            let stderr = format!("{logged}bettermemory: {}\n", no.why);
            return ended(no.code, "", &stderr);
        }
    };
    let (ssh, nobody) = (Ssh::default(), Allowed::default());
    let limits = over_ssh::limits();
    let mut done = over_ssh::call(&mut store, &ssh, target, limits, &nobody);
    if let Ok(report) = &done {
        if let Some(allowed) = allows(report, yes) {
            done = over_ssh::call(&mut store, &ssh, target, limits, &allowed);
        }
    }
    match done {
        Ok(report) => {
            let mut said = told(&report);
            if let Ok(n @ 1..) = store.open_questions() {
                said.push_str(&format!(
                    "{} what belongs to which project: run `bettermemory project pending`.\n",
                    match n {
                        1 => "1 question asks".to_owned(),
                        n => format!("{n} questions ask"),
                    }
                ));
            }
            ended(DONE, &said, &logged)
        }
        Err(failed) => {
            let stderr = format!("{logged}bettermemory: {failed}\n");
            ended(BROKE_OFF, &told_of_part(&failed.report), &stderr)
        }
    }
}

/// What the owner lets go of what `report` holds back, where there is any, and
/// they said `yes` before or somebody is at a terminal to ask.
fn allows(report: &Report, yes: bool) -> Option<Allowed> {
    // The other device goes by no yes but its own owner's and the one of
    // whoever keeps the list.
    let none = Shown::default();
    let there = match report.keeps_the_list {
        true => &report.held_back_there,
        false => &none,
    };
    let here = &report.held_back;
    let any = !here.is_empty() || !there.is_empty();
    let can_ask = || io::stdin().is_terminal() && io::stdout().is_terminal();
    if !any || !(yes || can_ask()) {
        return None;
    }
    print!("{}", told(report));
    // A yes covers all of them, so the owner sees all of them.
    let lines = waiting(here).chain(waiting(there));
    let some = here.iter().count().max(there.iter().count()) > MOST_LINES;
    if some {
        println!("All that waits:");
        lines.for_each(|line| println!("  {line}"));
    }
    let all: BTreeSet<_> = here.iter().chain(there.iter()).map(|(id, ..)| id).collect();
    let these = match all.len() {
        1 => "this memory".to_owned(),
        n => format!("these {n} memories"),
    };
    if yes {
        println!("\nForgetting {these} for good, as --yes says, and syncing again.\n");
    }
    let asks = || {
        super::device_cmd::says_yes(&format!(
            "\nWhat other devices forgot stays until you allow it. Forget {these} for good, and \
             sync again?"
        ))
    };
    (yes || asks()).then(|| Allowed {
        here: here.clone(),
        there: there.clone(),
    })
}

/// `1 memory` or `n memories`.
pub(super) fn memories(n: usize) -> String {
    counted(n, "memory", "memories")
}

pub(super) fn counted(n: usize, one: &str, more: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {more}"),
    }
}

fn was(n: usize) -> &'static str {
    if n == 1 {
        "was"
    } else {
        "were"
    }
}

/// `head`, and a line for each of `lines`, up to a number of them.
fn listed(out: &mut String, head: &str, lines: impl ExactSizeIterator<Item = String>) {
    if lines.len() == 0 {
        return;
    }
    let more = lines.len().saturating_sub(MOST_LINES);
    out.push_str(head);
    out.push('\n');
    for line in lines.take(MOST_LINES) {
        out.push_str(&format!("  {line}\n"));
    }
    if more > 0 {
        out.push_str(&format!("  and {more} more\n"));
    }
}

fn each_why(why: &BTreeMap<String, String>) -> impl ExactSizeIterator<Item = String> + '_ {
    why.iter().map(|(id, why)| format!("{id}: {why}"))
}

/// What each memory that waits would lose.
fn waiting(held: &Shown) -> impl ExactSizeIterator<Item = String> {
    let lines: Vec<String> = held
        .iter()
        .map(|(id, loss, _)| {
            let loss = match loss {
                Loss::Whole => "all of it would go",
                Loss::Current => "what it says now would go with its next edit",
                Loss::Earlier => "what it said before would go",
            };
            format!("{id}: {loss}")
        })
        .collect();
    lines.into_iter()
}

/// What an exchange moved, refused and holds back, in plain sentences. No
/// text of a memory is in it.
fn moved(report: &Report) -> String {
    let with = &report.with;
    let mut out = String::new();
    let (mut came, mut copies, mut gone) = (0, 0, 0);
    let mut refused = BTreeMap::new();
    for (id, took) in &report.took {
        match took {
            Took::Known => {}
            Took::Stored => came += 1,
            Took::Settled { copies: kept } => {
                came += 1;
                copies += kept.len();
            }
            Took::Forgotten => gone += 1,
            Took::Refused(why) => {
                refused.insert(id.clone(), why.clone());
            }
        }
    }
    // What the other device refused went there for nothing.
    let went = |id: &&String| !report.refused_there.contains_key(*id);
    let sent = report.sent.iter().filter(went).count();
    if sent > 0 {
        out.push_str(&format!("{} went to {with}.\n", memories(sent)));
    }
    if came > 0 {
        out.push_str(&format!("{} came from {with}.\n", memories(came)));
    }
    if copies > 0 {
        out.push_str(&format!(
            "Where both devices had changed a memory, one text stands and the other is kept \
             beside it: {} {} added for that.\n",
            memories(copies),
            was(copies)
        ));
    }
    if gone > 0 {
        out.push_str(&format!(
            "{} {} not taken, as you forgot {} before.\n",
            memories(gone),
            was(gone),
            if gone == 1 { "it" } else { "them" }
        ));
    }
    let forgotten = report.forgotten.len();
    if forgotten > 0 {
        out.push_str(&format!(
            "{} forgotten elsewhere {} forgotten here too.\n",
            memories(forgotten),
            if forgotten == 1 { "is" } else { "are" }
        ));
    }
    if report.forgets_sent > 0 {
        out.push_str(&format!(
            "{with} was told to forget {}.\n",
            memories(report.forgets_sent)
        ));
    }
    listed(&mut out, "Not taken here:", each_why(&refused));
    let head = format!("Not taken by {with}:");
    listed(&mut out, &head, each_why(&report.refused_there));
    listed(&mut out, "Not sent from here:", each_why(&report.kept_here));
    let head = "Taken here, but not into the project they are in there:";
    listed(&mut out, head, each_why(&report.no_project));
    let head = "Forgotten elsewhere, and not done here:";
    listed(&mut out, head, report.forgets_refused.iter().cloned());
    let head = format!("Forgotten here or elsewhere, and not done on {with}:");
    listed(
        &mut out,
        &head,
        report.forgets_refused_there.iter().cloned(),
    );
    held(&mut out, report);
    out
}

/// What the limit on forgets keeps, here and there.
fn held(out: &mut String, report: &Report) {
    let with = &report.with;
    let limit = memories(MOST_FORGOTTEN as usize);
    let kept_on = |device: &str| {
        format!(
            "Kept on {device}, though forgotten elsewhere. Other devices can take from no more \
             than {limit} a day without your yes, and a prune elsewhere takes none that is still \
             there:"
        )
    };
    listed(out, &kept_on("this device"), waiting(&report.held_back));
    if report.held_back.is_empty() && !report.forgets_held_back.is_empty() {
        let n = report.forgets_held_back.len();
        out.push_str(&format!(
            "{} from {with} {} until you say yes to what came with {}.\n",
            counted(n, "forget", "forgets"),
            if n == 1 { "waits" } else { "wait" },
            if n == 1 { "it" } else { "them" }
        ));
    }
    listed(out, &kept_on(with), waiting(&report.held_back_there));
    if !report.held_back_there.is_empty() && !report.keeps_the_list {
        out.push_str(&format!(
            "Your yes for those counts on {with} itself, or on the device that keeps the list.\n"
        ));
    }
    if !(report.held_back.is_empty() && report.held_back_there.is_empty()) {
        out.push_str(
            "They wait until you say yes. To keep what one says, write it as a new memory \
             first.\n",
        );
    }
}

/// What an exchange that came to its end did.
fn told(report: &Report) -> String {
    let with = &report.with;
    let moved = moved(report);
    let mut out = if moved.is_empty() && report.same {
        format!("Synced with {with}. There was nothing new.\n")
    } else {
        format!("Synced with {with}.\n{moved}")
    };
    out.push_str(if report.same {
        "Both devices hold the same now.\n"
    } else {
        "The two devices do not hold the same yet.\n"
    });
    if !report.cleared {
        out.push_str(
            "Another program is reading this store, so some of what was forgotten is still in \
             its files. The next sync clears it.\n",
        );
    }
    out
}

/// What one that ended early had done. Nothing where that is nothing.
fn told_of_part(report: &Report) -> String {
    let moved = moved(report);
    if moved.is_empty() {
        return moved;
    }
    format!("Before it ended:\n{moved}That stays as it is, and the next sync goes on from there.\n")
}
