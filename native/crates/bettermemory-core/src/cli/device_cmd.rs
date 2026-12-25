//! `bettermemory device add`, `join`, `list`, `remove` and `reset`: which
//! devices this one syncs with.
//!
//! The reference has no such command, so the binary hands it here before its
//! parser sees the arguments ([`super::sync_cmd`]). `add` and `join` show six
//! words and ask whether the other screen has the same ones, so both need a
//! person at a terminal. So does what cannot be taken back.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use super::sync_cmd::{counted, ended, failed, memories, open, words, BROKE_OFF, DONE, NOT_SO};
use crate::argparse::Outcome;
use crate::json;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::met::Met;
use crate::store::over_ssh::Opened;
use crate::store::pair_over_ssh;
use crate::store::pairing::{self, Added, Ask, Names, Words};
use crate::store::tracked::Unchecked;
use crate::sync::devices::{Refused, MOST_NAME};
use crate::sync::ssh::{held_to, Ssh, Target};

const USAGE: &str = "\
usage: bettermemory device add NAME TARGET [--as OWN]
       bettermemory device join
       bettermemory device list [--json]
       bettermemory device remove NAME
       bettermemory device reset

join         Wait to be added by the device that keeps the list. Run this
             first, on the new device.
add          Add the device that waits at TARGET, and call it NAME. TARGET is
             what you would give ssh. The first device that adds another one
             keeps the list from then on. It is called OWN there, or else
             after this machine.
list         Show the devices this one syncs with, when each last did, and
             what waits or went wrong.
remove NAME  Take a device off the list, for good. It keeps the memories it
             has, and gets no new ones.
reset        Forget here what this device was paired with, to pair it anew.
             Its memories stay. The others go on naming it until the device
             that keeps the list removes it.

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
        ["list"] => with_store(version, |store| list(store).map(|known| told(&known))),
        ["list", "--json"] => with_store(version, |store| list(store).map(|known| in_json(&known))),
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
    let _ = bettermemory_sys::drop_typed(&io::stdin());
    let asked = write!(out, "{what} Type yes: ").and_then(|()| out.flush());
    drop(out);
    asked.is_ok() && answered().is_ok_and(|line| line.trim().eq_ignore_ascii_case("yes"))
}

/// The next line that is typed, and nothing past it: what a buffer took with
/// it would answer the next question.
#[cfg(unix)]
fn answered() -> io::Result<String> {
    use std::os::fd::AsFd;

    line_of(io::stdin().as_fd().try_clone_to_owned()?.into())
}

/// The same on Windows, where a console gives one line at a time by itself.
/// The terminal of Git for Windows is a pipe instead.
#[cfg(windows)]
fn answered() -> io::Result<String> {
    use std::os::windows::io::AsHandle;

    if !bettermemory_sys::console::is_console(&io::stdin()) {
        return line_of(io::stdin().as_handle().try_clone_to_owned()?.into());
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line).map(|_| line)
}

fn line_of(mut typed: std::fs::File) -> io::Result<String> {
    use std::io::Read;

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
    name_from(&host())
}

#[cfg(not(windows))]
fn host() -> String {
    let host = bettermemory_sys::hostname().unwrap_or_default();
    String::from_utf8_lossy(&host).into_owned()
}

#[cfg(windows)]
fn host() -> String {
    bettermemory_sys::console::computer_name().unwrap_or_default()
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

/// The command that was installed with `program`, where that is the one in a
/// Python package: an update moves the package to another folder, and leaves
/// the command where it is.
#[cfg(not(windows))]
fn command_of(program: &Path) -> Option<PathBuf> {
    let is_lib = |at: &&Path| at.file_name().is_some_and(|name| name == "lib");
    let command = program
        .parent()
        .filter(|bin| bin.ends_with("site-packages/bettermemory/_bin"))
        .and_then(|bin| bin.ancestors().find(is_lib)?.parent())
        .map(|install| install.join("bin/bettermemory"));
    let command = command.filter(|command| command.is_file());
    command.or_else(|| Some(program.to_owned()))
}

/// The same on Windows, whose installs have `Lib\\site-packages`, or only
/// `site-packages` where pip put it for one user, and `Scripts` beside that.
/// `program` alone finds no store there, so without a command there is none.
#[cfg(windows)]
fn command_of(program: &Path) -> Option<PathBuf> {
    let is = |at: &Path, name: &str| {
        at.file_name()
            .is_some_and(|of| of.eq_ignore_ascii_case(name))
    };
    let mut above = program.ancestors().skip(1);
    for name in ["_bin", "bettermemory", "site-packages"] {
        above.next().filter(|at| is(at, name))?;
    }
    let mut install = above.next()?;
    if is(install, "Lib") {
        install = above.next()?;
    }
    let command = install.join("Scripts").join("bettermemory.exe");
    command.is_file().then_some(command)
}

/// The file that a key's line goes into. What `sshd` reads for an
/// administrator of Windows is another one.
const KEYS: &str = if cfg!(windows) {
    "in .ssh\\authorized_keys in your user folder\nhere, or in \
     C:\\ProgramData\\ssh\\administrators_authorized_keys where your account is\nan \
     administrator's"
} else {
    "in ~/.ssh/authorized_keys here"
};

/// What to do where the device that calls does not find `program`, this one.
fn where_it_is(program: &Path) -> String {
    // What `uvx` runs is in uv's cache, wherever that is, and goes when it is
    // cleared.
    let is_cached = program
        .components()
        .any(|at| at.as_os_str().to_string_lossy().starts_with("archive-v"));
    let missing = "\nIf that device then says that it found no bettermemory on this one, ";
    if is_cached {
        return format!("{missing}install it here for good:\n\n    uv tool install bettermemory\n");
    }
    let held = command_of(program).map(|command| held_to(&command.to_string_lossy()));
    match held {
        Some(Ok(held)) => format!(
            "{missing}write this and a space\nbefore that device's key {KEYS}:\n\n    \
             {held}\n\nIt also lets that key do nothing else here.\n"
        ),
        _ => String::new(),
    }
}

/// How many calls that came to nothing are told of, with the line that says
/// so. One that the owner was asked about always is.
const MOST_MISSED: usize = 20;

fn join(version: &str) -> Outcome {
    use crate::store::exchange::Stopped;
    use pair_over_ssh::{Waiting, A_CALLER};

    if !is_person() {
        return failed(NOT_SO, NO_PERSON);
    }
    with_store(version, |store| {
        match store.devices()? {
            (Some(devices), Some(own)) if devices.named(own).is_some() => println!(
                "This device is on a list already. To pair it with others than those on it, stop \
                 this with Ctrl-C and run `bettermemory device reset` first.\n"
            ),
            (Some(_), None) => {
                return Err(
                    "this device's key is gone, so it can be on no list. Run `bettermemory \
                            device reset`, and then this again"
                        .to_owned(),
                )
            }
            (Some(_), Some(_)) => {
                return Err(
                    "this device was paired before and is not on that list any more. Run \
                            `bettermemory device reset`, and then this again"
                        .to_owned(),
                )
            }
            (None, _) => {}
        }
        let (keys, id) = store.place();
        let waiting = Waiting::at(&keys, &id).map_err(|e| format!("this cannot wait: {e}"))?;
        let host = host();
        println!(
            "Waiting to be added. On the device that keeps the list, or that is to keep it, \
             run:\n\n    bettermemory device add {} {}\n\nwith whatever name for it that ssh \
             takes there. Ctrl-C stops this.",
            name_from(&host),
            Target::parse(&host).map_or("TARGET".to_owned(), |host| host.to_string())
        );
        print!(
            "{}",
            where_it_is(&std::env::current_exe().unwrap_or_default())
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

/// A device on the list, and when this one last synced with it.
struct Known {
    name: String,
    is_this: bool,
    is_admin: bool,
    met: Met,
}

/// What `device list` shows. No devices for a store that is not paired.
struct Standing {
    devices: Option<Vec<Known>>,
    removed: usize,
    has_key: bool,
    /// Is nothing forgotten left in the store's files?
    is_cleared: bool,
}

fn list(store: &mut Opened) -> Result<Standing, String> {
    let (devices, own) = store.devices()?;
    let mut out = Standing {
        devices: None,
        removed: 0,
        has_key: own.is_some(),
        is_cleared: store.is_cleared(),
    };
    let Some(devices) = devices else {
        return Ok(out);
    };
    let mut known = Vec::new();
    for device in devices.listed() {
        known.push(Known {
            name: device.name.clone(),
            is_this: Some(device.key) == own,
            is_admin: device.key == devices.admin(),
            met: store.met(device.key)?,
        });
    }
    out.devices = Some(known);
    out.removed = devices.removed().len();
    Ok(out)
}

/// `2026-12-24T19:40:12.345678+00:00` as `2026-12-24 19:40 UTC`.
fn short(when: &str) -> String {
    match when.get(..16) {
        Some(start) => format!("{} UTC", start.replace('T', " ")),
        None => when.to_owned(),
    }
}

/// When it last synced, and what went wrong since.
fn when(met: &Met) -> String {
    let mut out = match &met.at {
        Some(at) => format!("synced {}", short(at)),
        None => "never synced with this device".to_owned(),
    };
    if met.at.is_some() && !met.same {
        out.push_str(", and the two did not hold the same then");
    }
    if let Some((failed, why)) = &met.failed {
        out.push_str(&format!(
            ". The last try, {}, failed: {}",
            short(failed),
            why.trim_end()
        ));
    }
    out
}

fn told(known: &Standing) -> String {
    let Some(devices) = &known.devices else {
        return "This device is not paired with another.\n".to_owned();
    };
    let mut out = String::new();
    for device in devices {
        let mut marks = Vec::new();
        if device.is_this {
            marks.push("this device");
        }
        if device.is_admin {
            marks.push("keeps the list");
        }
        let marks = match marks.as_slice() {
            [] => String::new(),
            marks => format!(" ({})", marks.join(", ")),
        };
        out.push_str(&format!("{}{marks}", device.name));
        if !device.is_this {
            out.push_str(&format!(": {}", when(&device.met)));
        }
        out.push('\n');
    }
    if !known.has_key {
        out.push_str(
            "This device's key is gone, so it syncs with none of them. `bettermemory device \
             reset` makes a new one.\n",
        );
    } else if !devices.iter().any(|device| device.is_this) {
        out.push_str(
            "This device is not on the list any more, so it syncs with none of them. To pair it \
             again, run `bettermemory device reset` first.\n",
        );
    }
    if known.removed > 0 {
        out.push_str(&format!(
            "{} removed.\n",
            counted(known.removed, "device was", "devices were")
        ));
    }
    let keeps_the_list = devices.iter().any(|one| one.is_this && one.is_admin);
    for device in devices {
        let met = &device.met;
        for (n, on) in [
            (met.held_back, "this device"),
            (met.held_back_there, device.name.as_str()),
        ] {
            if let Ok(n @ 1..) = usize::try_from(n) {
                out.push_str(&format!(
                    "{} forgotten elsewhere {} kept on {on} until you say yes: run `bettermemory \
                     sync now` in a terminal.\n",
                    memories(n),
                    if n == 1 { "is" } else { "are" }
                ));
                if on != "this device" && !keeps_the_list {
                    out.push_str(&format!(
                        "Do that on {on}, or on the device that keeps the list.\n"
                    ));
                }
            }
        }
    }
    if !known.is_cleared {
        out.push_str(
            "Some of what was forgotten is still in this store's files. The next sync or forget \
             clears it.\n",
        );
    }
    out
}

fn in_json(known: &Standing) -> String {
    let text = |of: Option<&String>| of.map_or(PyValue::None, |of| PyValue::str(of));
    let one = |device: &Known| {
        let (met, failed) = (&device.met, device.met.failed.as_ref());
        let fields = [
            ("admin", PyValue::Bool(device.is_admin)),
            ("failed_at", text(failed.map(|(when, _)| when))),
            ("held_back", PyValue::int(met.held_back.into())),
            ("held_back_there", PyValue::int(met.held_back_there.into())),
            ("name", PyValue::str(&device.name)),
            ("same", PyValue::Bool(met.same)),
            ("synced_at", text(met.at.as_ref())),
            ("target", text(met.target.as_ref())),
            ("this", PyValue::Bool(device.is_this)),
            ("why", text(failed.map(|(_, why)| why))),
        ];
        dict(fields.into())
    };
    let devices = known.devices.as_ref().map_or(PyValue::None, |devices| {
        PyValue::List(devices.iter().map(one).collect())
    });
    let all = dict(vec![
        ("cleared", PyValue::Bool(known.is_cleared)),
        ("devices", devices),
        ("has_key", PyValue::Bool(known.has_key)),
        ("removed", PyValue::int(known.removed as i128)),
    ]);
    json::canonical_payload(&all).unwrap_or_default() + "\n"
}

fn dict(fields: Vec<(&'static str, PyValue)>) -> PyValue {
    let fields = fields.into_iter().map(|(name, v)| (PyValue::str(name), v));
    PyValue::Dict(fields.collect())
}

#[cfg(test)]
mod tests {
    use super::name_from;

    /// The line has the command that an update leaves where it is, and never
    /// the program behind it, which finds no store when `sshd` starts it.
    #[cfg(windows)]
    #[test]
    fn a_program_says_where_it_is() {
        use super::where_it_is;

        let at = std::env::temp_dir().join(format!("bm-command-{}", std::process::id()));
        let installs = [
            (r"uv\tools\bettermemory", r"uv\tools\bettermemory\Lib"),
            ("Python312", "Python312"),
            ("my tools", r"my tools\lib"),
        ];
        for (install, lib) in installs {
            let packed = at
                .join(lib)
                .join(r"site-packages\bettermemory\_bin\bettermemory-native.exe");
            assert_eq!(where_it_is(&packed), "");
            let scripts = at.join(install).join("Scripts");
            std::fs::create_dir_all(&scripts).expect("a folder");
            let command = scripts.join("bettermemory.exe");
            std::fs::write(&command, "").expect("a command");
            let said = where_it_is(&packed);
            let quote = if install.contains(' ') { "\\\"" } else { "" };
            let line = format!(
                "    restrict,command=\"{quote}{}{quote} sync answer\"\n",
                command.display()
            );
            assert!(said.contains(&line), "{said}");
            assert!(said.contains("administrators_authorized_keys"), "{said}");
        }
        std::fs::remove_dir_all(&at).expect("removed");
        let cached = r"C:\Users\a\AppData\Local\uv\cache\archive-v0\x1\Lib\site-packages\bettermemory\_bin\bettermemory-native.exe";
        assert!(where_it_is(cached.as_ref()).contains("uv tool install"));
        for alone in ["", r"C:\x\bettermemory-native.exe"] {
            assert_eq!(where_it_is(alone.as_ref()), "");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_says_where_it_is() {
        use super::where_it_is;

        let said = where_it_is("/home/a b/.local/bin/bettermemory".as_ref());
        assert!(
            said.contains(
                "    restrict,command=\"'/home/a b/.local/bin/bettermemory' sync answer\"\n"
            ),
            "{said}"
        );
        let cached = "/home/a/.cache/uv/archive-v0/x1/bin/bettermemory";
        let said = where_it_is(cached.as_ref());
        assert!(
            said.contains("uv tool install") && !said.contains("restrict"),
            "{said}"
        );
        assert_eq!(where_it_is("".as_ref()), "");
        // The command stays where it is when the package behind it moves.
        let at = std::env::temp_dir().join(format!("bm-command-{}", std::process::id()));
        let packed = at.join("lib/python3.12/site-packages/bettermemory/_bin/bettermemory-native");
        std::fs::create_dir_all(at.join("bin")).expect("a folder");
        assert!(where_it_is(&packed).contains("bettermemory-native"));
        std::fs::write(at.join("bin/bettermemory"), "").expect("a command");
        let said = where_it_is(&packed);
        assert!(said.contains("/bin/bettermemory' sync answer"), "{said}");
        std::fs::remove_dir_all(&at).expect("removed");
        assert_eq!(where_it_is("/a\"b".as_ref()), "");
    }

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
