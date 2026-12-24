//! `bettermemory device add`, `join`, `list`, `remove` and `reset`: which
//! devices this one syncs with.
//!
//! The reference has no such command, so the binary hands it here before its
//! parser sees the arguments ([`super::sync_cmd`]). `add` and `join` show six
//! words and ask whether the other screen has the same ones, so both need a
//! person at a terminal. So does what cannot be taken back.

use std::io::{self, IsTerminal, Write};

use super::sync_cmd::{counted, ended, failed, memories, open, words, BROKE_OFF, DONE, NOT_SO};
use crate::argparse::Outcome;
use crate::pyvalue::PyStr;
use crate::store::over_ssh::Opened;
use crate::store::pair_over_ssh;
use crate::store::pairing::{self, Added, Ask, Names, Words};
use crate::store::tracked::Unchecked;
use crate::sync::devices::{Devices, Refused, MOST_NAME};
use crate::sync::ssh::{Ssh, Target};

const USAGE: &str = "\
usage: bettermemory device add NAME TARGET [--as OWN]
       bettermemory device join
       bettermemory device list
       bettermemory device remove NAME
       bettermemory device reset

join         Wait to be added by the device that keeps the list. Run this
             first, on the new device.
add          Add the device that waits at TARGET, and call it NAME. TARGET is
             what you would give ssh. The first device that adds another one
             keeps the list from then on. It is called OWN there, or else
             after this machine.
list         Show the devices this one syncs with.
remove NAME  Take a device off the list, for good. It keeps the memories it
             has, and gets no new ones.
reset        Take this device off every list, to pair it anew. Its memories
             stay.

A store that was paired cannot be opened by an earlier version of
bettermemory any more, also not after a reset.
";

/// What pairing does to a store for good
/// ([`crate::store::paired::SYNC_REVISION`]).
const FOR_GOOD: &str = "\
Once it is paired, no earlier version of bettermemory can open this device's
store any more, also not after a reset.
";

/// `bettermemory device` with `argv` after it, for the build `version`.
pub fn run(argv: &[PyStr], version: &str) -> Outcome {
    let words = words(argv);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if words.contains(&"-h") || words.contains(&"--help") {
        return ended(DONE, USAGE, "");
    }
    match words.as_slice() {
        ["add", name, target] => add(name, target, None, version),
        ["add", name, target, "--as", own] | ["add", "--as", own, name, target] => {
            add(name, target, Some(own), version)
        }
        ["join"] => join(version),
        ["list"] => with_store(version, list),
        ["remove", _] | ["reset"] if !is_person() => failed(NOT_SO, NO_PERSON),
        ["remove", name] => with_store(version, |store| remove(store, name)),
        ["reset"] => with_store(version, reset),
        _ => ended(NOT_SO, "", USAGE),
    }
}

/// Do `work` on the store the owner's settings choose, and say what came of
/// it.
fn with_store(version: &str, work: impl FnOnce(&mut Opened) -> Result<String, String>) -> Outcome {
    let mut logged = String::new();
    let mut store = match open(version, &mut logged) {
        Ok(store) => store,
        Err(no) => return ended(no.code, "", &format!("{logged}bettermemory: {}\n", no.why)),
    };
    match work(&mut store) {
        Ok(said) => ended(DONE, &said, &logged),
        Err(why) => ended(BROKE_OFF, "", &format!("{logged}bettermemory: {why}\n")),
    }
}

const NO_PERSON: &str = "this asks a question, so it has to run in a terminal";

fn is_person() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Ask `what` on the terminal. Only the whole word is a yes, and only one
/// that was typed after the question.
pub(super) fn says_yes(what: &str) -> bool {
    let mut out = io::stdout().lock();
    #[cfg(unix)]
    let _ = bettermemory_sys::drop_typed(&io::stdin());
    let asked = write!(out, "{what} Type yes: ").and_then(|()| out.flush());
    drop(out);
    asked.is_ok() && answered().is_ok_and(|line| line.trim().eq_ignore_ascii_case("yes"))
}

/// The next line that is typed, and nothing past it: what a buffer took with
/// it would answer the next question.
#[cfg(unix)]
fn answered() -> io::Result<String> {
    use std::io::Read;
    use std::os::fd::AsFd;

    let mut typed = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let (mut line, mut byte) = (Vec::new(), [0]);
    loop {
        match typed.read(&mut byte) {
            Ok(1) if byte != *b"\n" && byte != *b"\r" => line.push(byte[0]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            read => {
                read?;
                break;
            }
        }
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

#[cfg(not(unix))]
fn answered() -> io::Result<String> {
    let mut line = String::new();
    io::stdin().read_line(&mut line).map(|_| line)
}

/// The owner at the terminal.
struct Owner;

impl Ask for Owner {
    fn same(&mut self, words: &Words) -> bool {
        let is_same = says_yes(&format!(
            "\nBoth screens have to show the same six words:\n\n    {}\n\nDoes the other one \
             show these?",
            words.join(" ")
        ));
        if is_same {
            println!("Waiting for a yes on the other device.");
        }
        is_same
    }

    fn vouch(&mut self, unchecked: &Unchecked) -> bool {
        let (n, it) = (
            unchecked.len(),
            if unchecked.len() == 1 { "it" } else { "them" },
        );
        for id in unchecked.ids() {
            println!("  {id}");
        }
        says_yes(&format!(
            "\n{} written before this store got a new key, so nothing shows whether somebody \
             else changed {it}. Do you trust {it}, so that your other devices get {it} too?",
            counted(n, "memory was", "memories were")
        ))
    }
}

/// What this machine is called, as a device's name can be.
fn own_name() -> String {
    let host = bettermemory_sys::hostname().unwrap_or_default();
    name_from(&String::from_utf8_lossy(&host))
}

fn name_from(host: &str) -> String {
    let first = host.split('.').next().unwrap_or_default();
    let mut name = String::new();
    for c in first.chars().map(|c| c.to_ascii_lowercase()) {
        match c {
            'a'..='z' | '0'..='9' => name.push(c),
            _ if name.ends_with('-') || name.is_empty() => {}
            _ => name.push('-'),
        }
    }
    name.truncate(MOST_NAME);
    match name.trim_end_matches('-') {
        "" => "first".to_owned(),
        name => name.to_owned(),
    }
}

fn add(name: &str, target: &str, own: Option<&str>, version: &str) -> Outcome {
    let target = match Target::parse(target) {
        Ok(target) => target,
        Err(why) => return failed(NOT_SO, why),
    };
    if !is_person() {
        return failed(NOT_SO, NO_PERSON);
    }
    let own = own.map_or_else(own_name, str::to_owned);
    let names = Names {
        own: &own,
        other: name,
    };
    let ssh = Ssh::default();
    with_store(version, |store| {
        let is_first = matches!(store.devices(), Ok((None, _)));
        if is_first && own == name {
            return Err(format!(
                "this device would be called {name} as well; give it another name with --as"
            ));
        }
        if is_first {
            print!("{FOR_GOOD}");
        }
        let added = pair_over_ssh::add(store, &ssh, &target, names, &mut Owner);
        let added = added.map_err(|why| why.to_string())?;
        Ok(format!(
            "{}{name} is added. `bettermemory sync now {target}` syncs with it.\n",
            told_of_old(&added)
        ))
    })
}

/// What became of the memories from before a new key.
fn told_of_old(added: &Added) -> String {
    match &added.vouched {
        Ok(0) => String::new(),
        Ok(n) => format!("{} from before will sync too.\n", memories(*n)),
        Err(why) => format!("Memories from before this store's key stay here: {why}\n"),
    }
}

#[cfg(not(unix))]
fn join(_: &str) -> Outcome {
    failed(NOT_SO, "sync is unavailable in this native build")
}

/// How many calls that came to nothing are told of, with the line that says
/// so. One that the owner was asked about always is.
#[cfg(unix)]
const MOST_MISSED: usize = 20;

#[cfg(unix)]
fn join(version: &str) -> Outcome {
    use crate::store::exchange::Stopped;
    use pair_over_ssh::{Waiting, A_CALLER};

    if !is_person() {
        return failed(NOT_SO, NO_PERSON);
    }
    with_store(version, |store| {
        let (keys, id) = store.place();
        let waiting = Waiting::at(&keys, &id).map_err(|e| format!("this cannot wait: {e}"))?;
        let host = bettermemory_sys::hostname().unwrap_or_default();
        let host = String::from_utf8_lossy(&host);
        println!(
            "Waiting to be added. On the device that keeps the list, or that is to keep it, \
             run:\n\n    bettermemory device add {} {}\n\nwith whatever name for it that ssh \
             takes there. Ctrl-C stops this.",
            name_from(&host),
            Target::parse(&host).map_or("TARGET".to_owned(), |host| host.to_string())
        );
        if matches!(store.devices(), Ok((None, _))) {
            print!("\n{FOR_GOOD}");
        }
        let mut missed = 0;
        let added = waiting
            .join(store, A_CALLER, &mut Owner, |why: &Stopped, asked| {
                missed += 1;
                match why {
                    why if asked => println!("This device was not added: {why}. Still waiting."),
                    _ if missed > MOST_MISSED => {}
                    _ if missed == MOST_MISSED => {
                        println!("More calls that come to nothing are not shown.");
                    }
                    // Nobody knows yet whose words those would be.
                    Stopped::There(_) => {
                        println!("A device called, and stopped by itself. Still waiting.");
                    }
                    why => {
                        println!("A device called and did not add this one: {why}. Still waiting.")
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let admin = added.devices.named(added.devices.admin());
        let admin = admin.map_or("the other device", |admin| admin.name.as_str());
        Ok(format!(
            "{}This device is added. {admin} keeps the list.\n",
            told_of_old(&added)
        ))
    })
}

fn remove(store: &mut Opened, name: &str) -> Result<String, String> {
    let (devices, own) = store.devices()?;
    if let Some(devices) = devices {
        if own.is_some_and(|own| devices.admin() != own) {
            let admin = devices.named(devices.admin());
            return Err(format!(
                "only the device that keeps the list can do this{}",
                admin.map_or(String::new(), |admin| format!(", which is {}", admin.name))
            ));
        }
        if !devices.listed().any(|device| device.name == name) {
            return Err(format!("no device is called {name}"));
        }
        if devices
            .named(devices.admin())
            .is_some_and(|admin| admin.name == name)
        {
            return Err(Refused::IsTheAdmin.to_string());
        }
        let what = format!(
            "{name} will get nothing new from your devices, and can only come back as a new one. \
             Remove it?"
        );
        // One that lost its key hears that below, and is asked nothing.
        if own.is_some() && !says_yes(&what) {
            return Err("nothing was changed".to_owned());
        }
    }
    pairing::remove(store, name).map_err(|e| e.to_string())?;
    Ok(format!(
        "{name} is removed. The others hear of it when they sync.\n"
    ))
}

fn reset(store: &mut Opened) -> Result<String, String> {
    let is = store.devices();
    if let Err(why) = &is {
        // That can be what a reset is for, or a reason not to do it.
        println!("{why}. Where that can be put right, no reset is needed.");
    }
    let is_alone = matches!(is, Ok((None, _)));
    let keeps_the_list = match is {
        Ok((Some(devices), own)) => Some(devices.admin()) == own,
        Ok((None, _)) => false,
        // It could be the one that does, and that is the more to lose.
        Err(_) => true,
    };
    let (what, done) = if is_alone {
        (
            "This device is not paired with another. A reset gives it a new key, and its \
             memories stay. Reset it?",
            "This device has a new key.\n",
        )
    } else if keeps_the_list {
        (
            "This device keeps the list. Once it is reset, no device can be added to that list or \
             taken off it, and this one syncs with none of them until all are paired anew. Its \
             memories stay. Reset it?",
            "This device is on its own again. To pair another one with it, run `bettermemory \
             device reset` there first.\n",
        )
    } else {
        (
            "This device will sync with none of the others until it is added again. Its memories \
             stay. Reset it?",
            "This device is on its own again. On the device that keeps the list, remove its old \
             name.\n",
        )
    };
    if !says_yes(what) {
        return Err("nothing was changed".to_owned());
    }
    pairing::reset(store).map_err(|e| e.to_string())?;
    Ok(done.to_owned())
}

fn list(store: &mut Opened) -> Result<String, String> {
    let (devices, own) = store.devices()?;
    let Some(devices) = devices else {
        return Ok("This device is not paired with another.\n".to_owned());
    };
    Ok(listed(&devices, own))
}

fn listed(devices: &Devices, own: Option<crate::sync::device::PublicKey>) -> String {
    let mut out = String::new();
    for device in devices.listed() {
        let mut marks = Vec::new();
        if Some(device.key) == own {
            marks.push("this device");
        }
        if device.key == devices.admin() {
            marks.push("keeps the list");
        }
        let marks = match marks.as_slice() {
            [] => String::new(),
            marks => format!(" ({})", marks.join(", ")),
        };
        out.push_str(&format!("{}{marks}\n", device.name));
    }
    if own.is_none() {
        out.push_str(
            "This device's key is gone, so it syncs with none of them. `bettermemory device \
             reset` makes a new one.\n",
        );
    } else if own.is_none_or(|own| devices.named(own).is_none()) {
        out.push_str("This device is not on the list any more, so it syncs with none of them.\n");
    }
    let removed = devices.removed().len();
    if removed > 0 {
        out.push_str(&format!(
            "{} removed.\n",
            counted(removed, "device was", "devices were")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::name_from;

    #[test]
    fn a_machine_gives_a_name() {
        for (host, name) in [
            ("Someones-MacBook-Pro.local", "someones-macbook-pro"),
            ("lab_hub", "lab-hub"),
            ("--x--", "x"),
            ("", "first"),
            ("机器", "first"),
            (&"a".repeat(80), &"a".repeat(32)),
        ] {
            assert_eq!(name_from(host), name);
        }
    }
}
