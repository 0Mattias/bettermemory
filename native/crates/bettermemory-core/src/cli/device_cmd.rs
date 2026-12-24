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
use crate::store::pair_over_ssh::{self, patience};
use crate::store::pairing::{self, Added, Ask, Names, Words};
use crate::store::tracked::Unchecked;
use crate::sync::devices::{Devices, MOST_NAME};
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
        ["remove", name] => {
            let what = format!(
                "{name} will get nothing new from your devices, and can only come back as a new \
                 one. Remove it?"
            );
            certain(&what, || {
                with_store(version, |store| {
                    let done = pairing::remove(store, name).map_err(|e| e.to_string());
                    done.map(|_| {
                        format!("{name} is removed. The others hear of it when they sync.\n")
                    })
                })
            })
        }
        ["reset"] => {
            let what = "This device will sync with none of the others until it is added again. \
                        Its memories stay. Reset it?";
            certain(what, || {
                with_store(version, |store| {
                    let done = pairing::reset(store).map_err(|e| e.to_string());
                    done.map(|()| {
                        "This device is on its own again. On the device that keeps the list, \
                         remove its old name.\n"
                            .to_owned()
                    })
                })
            })
        }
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

/// Do `work` once the owner said yes to `what`.
fn certain(what: &str, work: impl FnOnce() -> Outcome) -> Outcome {
    if !is_person() {
        return failed(NOT_SO, NO_PERSON);
    }
    if says_yes(what) {
        work()
    } else {
        ended(BROKE_OFF, "Nothing was changed.\n", "")
    }
}

/// Ask `what` on the terminal. Only the whole word is a yes.
pub(super) fn says_yes(what: &str) -> bool {
    let mut out = io::stdout().lock();
    let asked = write!(out, "{what} Type yes: ").and_then(|()| out.flush());
    drop(out);
    let mut line = String::new();
    asked.is_ok()
        && io::stdin().read_line(&mut line).is_ok()
        && line.trim().eq_ignore_ascii_case("yes")
}

/// The owner at the terminal.
struct Owner;

impl Ask for Owner {
    fn same(&mut self, words: &Words) -> bool {
        says_yes(&format!(
            "\nBoth screens have to show the same six words:\n\n    {}\n\nDoes the other one \
             show these?",
            words.join(" ")
        ))
    }

    fn vouch(&mut self, unchecked: &Unchecked) -> bool {
        let (n, it) = (
            unchecked.len(),
            if unchecked.len() == 1 { "it" } else { "them" },
        );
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
    let ssh = Ssh {
        patience: patience(),
        ..Ssh::default()
    };
    with_store(version, |store| {
        let mut owner = Asked::default();
        let added = pair_over_ssh::add(store, &ssh, &target, names, &mut owner);
        let added = added.map_err(|why| match owner.shown {
            true => why.to_string(),
            false => format!(
                "{why}\nThe new device has to wait for this: run `bettermemory device join` on \
                 it first."
            ),
        })?;
        Ok(format!(
            "{}{name} is added. `bettermemory sync now {target}` syncs with it.\n",
            told_of_old(&added)
        ))
    })
}

/// The owner, and whether they were shown any words.
#[derive(Default)]
struct Asked {
    shown: bool,
}

impl Ask for Asked {
    fn same(&mut self, words: &Words) -> bool {
        self.shown = true;
        Owner.same(words)
    }

    fn vouch(&mut self, unchecked: &Unchecked) -> bool {
        Owner.vouch(unchecked)
    }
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

#[cfg(unix)]
fn join(version: &str) -> Outcome {
    use pair_over_ssh::Waiting;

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
        let added = waiting
            .join(store, patience(), &mut Owner)
            .map_err(|e| e.to_string())?;
        let admin = added.devices.named(added.devices.admin());
        let admin = admin.map_or("the other device", |admin| admin.name.as_str());
        Ok(format!(
            "{}This device is added. {admin} keeps the list.\n",
            told_of_old(&added)
        ))
    })
}

fn list(store: &mut Opened) -> Result<String, String> {
    let (devices, own) = store.devices().map_err(|e| e.to_string())?;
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
    if own.is_none_or(|own| devices.named(own).is_none()) {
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
