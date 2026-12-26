//! `bettermemory device` as two people at two terminals use it. Each command
//! runs on a terminal of its own, and a program in the place of `ssh` runs
//! `bettermemory sync answer` over the other store.

mod common;

use std::fs;

use common::devices::{said, waits, Two};
use common::paired::{m, Paired};
use common::pairing::{closed, without_keys};

fn six(said: &str) -> Vec<&str> {
    let line = said
        .lines()
        .find(|line| line.starts_with("    ") && line.split(' ').count() == 10);
    line.expect("six words").split_whitespace().collect()
}

#[test]
fn two_people_pair_their_devices() {
    let mut two = Two::new("device-pair");
    two.d[0].write(1, "the kettle");
    two.d[1].write(2, "the ladder");
    let (code, none) = two.runs(0, &["device", "list"]);
    assert_eq!(code, Some(0));
    assert_eq!(none, "This device is not paired with another.\n");
    let [added, joined] = two.pairs(["yes", "yes"]);
    assert_eq!(
        (added.0, joined.0),
        (Some(0), Some(0)),
        "{added:?} {joined:?}"
    );
    assert_eq!(six(&added.1), six(&joined.1));
    // Both are told before they say yes.
    for said in [&added.1, &joined.1] {
        let told = said.find("no earlier version of bettermemory can open");
        assert!(
            told.is_some_and(|at| at < said.find("Type yes").expect("asked")),
            "{said}"
        );
    }
    assert!(added
        .1
        .ends_with("hub is added. `bettermemory sync now hub.local` syncs with it.\n"));
    assert!(joined
        .1
        .ends_with("This device is added. mac keeps the list.\n"));
    assert!(!waits(&two.d[1].c));
    let list = |at| two.runs(at, &["device", "list"]);
    assert_eq!(
        list(0),
        (
            Some(0),
            "mac (this device, keeps the list)\nhub: never synced with this device\n".to_owned()
        )
    );
    assert_eq!(
        list(1),
        (
            Some(0),
            "mac (keeps the list): never synced with this device\nhub (this device)\n".to_owned()
        )
    );
    let (code, synced) = two.runs(0, &["sync", "now", "hub.local"]);
    assert_eq!(code, Some(0), "{synced}");
    assert!(
        synced.contains("Both devices hold the same now."),
        "{synced}"
    );
    assert_eq!(two.d[0].all(), two.d[1].all());

    // Without a terminal nothing is taken back, and only a whole yes is one.
    let remove = ["device", "remove", "hub"];
    assert_eq!(two.runs(0, &remove).0, Some(2));
    assert_eq!(said(two.sits(0, "y", &remove)).0, Some(1));
    assert_eq!(two.runs(0, &["device", "list"]).1.lines().count(), 2);
    // Nor can the one that does not keep the list.
    let (code, why) = said(two.sits(1, "yes", &["device", "remove", "mac"]));
    assert_eq!(code, Some(1), "{why}");
    assert!(why.contains("which is mac"), "{why}");
    for name in ["nobody", "mac"] {
        let (code, why) = said(two.sits(0, "yes", &["device", "remove", name]));
        assert_eq!(code, Some(1), "{why}");
        assert!(!why.contains("Type yes"), "{why}");
    }
    let (code, why) = said(two.sits(0, "yes", &remove));
    assert_eq!(code, Some(0), "{why}");
    assert_eq!(
        two.runs(0, &["device", "list"]).1,
        "mac (this device, keeps the list)\n1 device was removed.\n"
    );
    assert_eq!(two.runs(0, &["sync", "now", "hub.local"]).0, Some(1));
    // It cannot come back as the one it was, and says so before it waits.
    let (code, why) = said(two.sits(1, "yes", &["device", "join"]));
    assert_eq!(code, Some(1), "{why}");
    assert!(why.contains("Run `bettermemory device reset`"), "{why}");
    let (code, why) = said(two.sits(1, "yes", &["device", "reset"]));
    assert_eq!(code, Some(0), "{why}");
    assert_eq!(two.runs(1, &["device", "list"]).1, none);
    let [added, joined] = two.pairs(["yes", "yes"]);
    assert_eq!(
        (added.0, joined.0),
        (Some(0), Some(0)),
        "{added:?} {joined:?}"
    );
    assert_eq!(two.d[0].all().len(), 2);
    two.d.iter().for_each(Paired::sound);
}

/// A no on either screen pairs nothing, and both are told.
#[test]
fn one_no_is_enough() {
    let two = Two::new("device-no");
    for answers in [["yes", "no"], ["no", "yes"], ["YES!", "yes"]] {
        for (code, said) in two.pairs(answers) {
            assert_eq!(code, Some(1), "{said}");
            assert!(said.contains("nothing was paired"), "{said}");
        }
        for at in 0..2 {
            let list = two.runs(at, &["device", "list"]);
            assert_eq!(list.1, "This device is not paired with another.\n");
        }
    }
}

/// What is wrong is said before anybody compares words, and nobody is asked
/// where there is no terminal.
#[test]
fn what_is_missing_is_said() {
    let two = Two::new("device-missing");
    let add = ["device", "add", "hub", "hub.local"];
    let (code, why) = said(two.sits(0, "yes", &add));
    assert_eq!(code, Some(1));
    assert!(
        why.contains("to add it, run `bettermemory device join` on it first"),
        "{why}"
    );
    for words in [&add[..], &["device", "join"], &["device", "reset"]] {
        let (code, why) = two.runs(0, words);
        assert_eq!(code, Some(2));
        assert_eq!(
            why,
            "bettermemory: this asks a question, so it has to run in a terminal\n"
        );
    }
    for words in [
        &["device"][..],
        &["device", "add", "hub"],
        &["device", "add", "-x", "hub"],
    ] {
        assert_eq!(two.runs(0, words).0, Some(2), "{words:?}");
    }
    let (code, why) = two.runs(0, &["device", "add", "hub", "hub;id"]);
    assert_eq!(code, Some(2));
    assert!(why.contains("not a device to call"), "{why}");
    // Both would have one name.
    let same = ["device", "add", "mac", "hub.local", "--as", "mac"];
    let (code, why) = said(two.sits(0, "yes", &same));
    assert_eq!(code, Some(1));
    assert!(why.contains("give it another name with --as"), "{why}");
    // One that is no name is said to be before anybody is called.
    let (code, why) = said(two.sits(0, "yes", &["device", "add", "My_Hub", "hub.local"]));
    assert_eq!(code, Some(1));
    assert!(why.contains("a device's name is 1 to 32"), "{why}");
    assert!(!why.contains("device join"), "{why}");
}

/// The new device waits on, whoever else calls it: a sync is told so, and it
/// can still be added.
#[test]
fn a_sync_does_not_end_the_wait() {
    let two = Two::new("device-waits");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let joins = two.joins("yes");
    // A second window cannot wait as well.
    let (code, why) = said(two.sits(1, "yes", &["device", "join"]));
    assert_eq!(code, Some(1));
    assert!(why.contains("it waits already"), "{why}");
    let (code, why) = two.runs(0, &["sync", "now", "hub.local"]);
    assert_eq!(code, Some(1));
    assert!(
        why.contains("this device waits to be added, and does not sync now"),
        "{why}"
    );
    let words = ["device", "add", "hub", "hub.local"];
    let added = said(two.sits(0, "yes", &words));
    assert_eq!(added.0, Some(0), "{added:?}");
    let joined = said(joins);
    assert_eq!(joined.0, Some(0), "{joined:?}");
    assert!(joined.1.contains("Still waiting."), "{joined:?}");
}

/// One that was stopped while it waited holds up nobody after it, also where
/// another user has taken the place that it had.
#[cfg(unix)]
#[test]
fn a_wait_that_was_stopped_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::Path;

    use common::stores::scratch;

    let two = Two::new("device-stopped");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let sync = ["sync", "now", "hub.local"];
    let stopped = two.sits(1, "INT", &["device", "join"]);
    assert_ne!(said(stopped).0, Some(0));
    let keys = two.d[1].c.join("keys");
    let note = keys.join(format!("{}.join", two.d[1].store.store_id()));
    let socket = fs::read_to_string(&note).expect("what it left");
    assert_eq!(two.runs(0, &sync).0, Some(0));
    // The next one clears its place away, and leaves none.
    let added = two.pairs(["yes", "yes"]);
    assert!(!Path::new(&socket).exists());
    assert!(added[1].1.contains("This device is added."), "{added:?}");
    assert_eq!(fs::read(&note).expect("the note"), b"");

    // A place that others get into is none of this owner's.
    let place = scratch("device-place");
    let taken = place.0.join("s");
    let _listens = UnixListener::bind(&taken).expect("bound");
    fs::set_permissions(&place.0, fs::Permissions::from_mode(0o755)).expect("set");
    fs::write(&note, taken.display().to_string()).expect("written");
    let held = fs::File::open(&note).expect("the note");
    held.lock().expect("locked");
    assert_eq!(two.runs(0, &sync).0, Some(0));
}

/// One that was stopped while it waited holds up nobody after it, also where
/// another user has taken the port that it had.
#[cfg(windows)]
#[test]
fn a_wait_that_was_stopped_leaves_nothing_behind() {
    use std::io::Read;
    use std::net::TcpListener;

    let two = Two::new("device-stopped");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let sync = ["sync", "now", "hub.local"];
    let stopped = two.sits(1, "INT", &["device", "join"]);
    assert_ne!(said(stopped).0, Some(0));
    let keys = two.d[1].c.join("keys");
    let note = keys.join(format!("{}.join", two.d[1].store.store_id()));
    let left = fs::read_to_string(&note).expect("what it left");
    assert_ne!(left, "");
    assert_eq!(two.runs(0, &sync).0, Some(0));
    let added = two.pairs(["yes", "yes"]);
    assert!(added[1].1.contains("This device is added."), "{added:?}");
    assert_eq!(fs::read(&note).expect("the note"), b"");

    // Who listens there does not know what the note says, and is told no
    // more than somebody who calls is.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bound");
    let port = listener.local_addr().expect("a port").port();
    let secret = left.split_once(' ').expect("a secret").1;
    fs::write(&note, format!("{port} {secret}")).expect("written");
    let held = fs::File::open(note.with_extension("join.lock")).expect("the lock");
    held.lock().expect("locked");
    let stranger = std::thread::spawn(move || {
        let mut line = listener.accept().expect("a call").0;
        let mut heard = [0; 64];
        line.read_exact(&mut heard).expect("a proof");
        std::io::Write::write_all(&mut line, &heard[..32]).expect("written");
        let mut more = Vec::new();
        let _ = line.read_to_end(&mut more);
        more
    });
    assert_eq!(two.runs(0, &sync).0, Some(0));
    assert_eq!(stranger.join().expect("heard"), b"");
}

/// Memories from before a new key are asked about on their own, after the
/// pairing: a yes that was typed before is not one to that, and the device
/// does not wait to be added any more.
#[test]
fn what_is_from_before_a_key_needs_a_yes_of_its_own() {
    let mut two = Two::new("device-before");
    two.d[1].write(2, "the ladder");
    closed(&mut two.d[1], without_keys);
    let [added, joined] = two.pairs(["yes", "yes~yes|no"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    assert_eq!(joined.0, Some(0), "{joined:?}");
    assert!(joined.1.contains(&format!("  {}\n", m(2))), "{joined:?}");
    assert!(!joined.1.contains("will sync too"), "{joined:?}");
}

/// The one that keeps the list is told what a reset of it means.
#[test]
fn a_reset_says_what_it_does() {
    let two = Two::new("device-reset");
    assert_eq!(two.pairs(["yes", "yes"])[0].0, Some(0));
    let reset = ["device", "reset"];
    let (code, no) = said(two.sits(0, "no", &reset));
    assert_eq!(code, Some(1));
    assert!(no.contains("nothing was changed"), "{no}");
    let (code, hub) = said(two.sits(1, "yes", &reset));
    assert_eq!(code, Some(0));
    assert!(
        hub.contains("On the device that keeps the list, remove"),
        "{hub}"
    );
    let (code, mac) = said(two.sits(0, "yes", &reset));
    assert_eq!(code, Some(0));
    assert!(mac.contains("This device keeps the list."), "{mac}");
    assert!(!mac.contains("remove its old name"), "{mac}");
    let paired = two.pairs(["yes", "yes"]);
    assert_eq!((paired[0].0, paired[1].0), (Some(0), Some(0)), "{paired:?}");
}

/// More was forgotten elsewhere than goes in a day. The owner is asked, and a
/// yes lets it go.
#[test]
fn a_yes_lets_a_mass_forget_go() {
    let mut two = Two::new("device-many");
    for n in 1..=30 {
        two.d[0].write(n, &format!("kettle {n}"));
    }
    let [added, _] = two.pairs(["yes", "yes"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    let now = ["sync", "now", "hub.local"];
    assert_eq!(two.runs(0, &now).0, Some(0));
    assert_eq!(two.d[1].all().len(), 30);
    let ids: Vec<String> = (1..=30).map(m).collect();
    two.d[0].forget_ids(&ids);
    // The one that keeps the list says it for the other.
    let (code, why) = said(two.sits(0, "no", &now));
    assert_eq!(code, Some(0), "{why}");
    assert!(why.contains("Kept on hub, though forgotten"), "{why}");
    assert_eq!(two.d[1].all().len(), 30);
    let (code, why) = said(two.sits(0, "yes", &now));
    assert_eq!(code, Some(0), "{why}");
    assert_eq!(two.d[1].all().len(), 0, "{why}");
    // What the yes was asked for: each of them, and how many.
    let asked = why.split("Type yes").next().expect("the question");
    assert!(ids.iter().all(|id| asked.contains(id.as_str())), "{asked}");
    assert!(asked.contains("Forget these 30 memories"), "{asked}");
}

/// Where nobody is at a terminal, `--yes` is the yes to what this sync lists,
/// and to nothing that is forgotten after it.
#[test]
fn a_yes_can_be_said_with_the_command() {
    let mut two = Two::new("device-yes-before");
    for n in 1..=60 {
        two.d[0].write(n, &format!("kettle {n}"));
    }
    let [added, _] = two.pairs(["yes", "yes"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    let now = ["sync", "now", "hub.local"];
    let yes = ["sync", "now", "--yes", "hub.local"];
    assert_eq!(two.runs(0, &now).0, Some(0));
    // With nothing that waits it changes nothing.
    let (code, said) = two.runs(0, &yes);
    assert_eq!(code, Some(0), "{said}");
    assert!(!said.contains("--yes"), "{said}");
    let ids: Vec<String> = (1..=60).map(m).collect();
    two.d[0].forget_ids(&ids[..30]);
    let (code, said) = two.runs(0, &now);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("They wait until you say yes."), "{said}");
    assert_eq!(two.d[1].all().len(), 60);
    let (code, said) = two.runs(0, &yes);
    assert_eq!(code, Some(0), "{said}");
    let (listed, after) = said
        .split_once("Forgetting these 30 memories for good, as --yes says")
        .expect(&said);
    let is_listed = |id: &String| listed.contains(id.as_str());
    assert!(ids[..30].iter().all(is_listed), "{listed}");
    assert!(!ids[30..].iter().any(is_listed), "{listed}");
    assert!(after.contains("Both devices hold the same now."), "{after}");
    assert!(!said.contains("Type yes"), "{said}");
    assert_eq!(two.d[1].all().len(), 30);
    // The next ones wait again.
    two.d[0].forget_ids(&ids[30..]);
    let (code, said) = two.runs(0, &now);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("Kept on hub, though forgotten"), "{said}");
    assert_eq!(two.d[1].all().len(), 30);
    // Said on the device they wait on, it counts there, whoever has the list.
    let (code, said) = two.runs(1, &["sync", "now", "mac.local", "--yes"]);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("Kept on this device"), "{said}");
    assert_eq!(two.d[1].all().len(), 0, "{said}");
}

/// A yes on a device that does not keep the list counts there alone. So it is
/// not asked about what waits on another one, and says where to answer.
#[test]
fn a_yes_that_would_not_count_is_not_asked_for() {
    let mut two = Two::new("device-other-yes");
    for n in 1..=30 {
        two.d[0].write(n, &format!("kettle {n}"));
    }
    let [added, _] = two.pairs(["yes", "yes"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    assert_eq!(two.runs(0, &["sync", "now", "hub.local"]).0, Some(0));
    let ids: Vec<String> = (1..=30).map(m).collect();
    two.d[1].forget_ids(&ids);
    let (code, why) = said(two.sits(1, "yes", &["sync", "now", "mac.local"]));
    assert_eq!(code, Some(0), "{why}");
    assert!(!why.contains("Type yes"), "{why}");
    assert!(why.contains("Kept on mac, though forgotten"), "{why}");
    assert!(why.contains("counts on mac itself"), "{why}");
    let (code, why) = two.runs(1, &["sync", "now", "mac.local", "--yes"]);
    assert_eq!(code, Some(0), "{why}");
    assert!(!why.contains("Forgetting"), "{why}");
    assert_eq!(two.d[0].all().len(), 30);
    let list = two.runs(1, &["device", "list"]).1;
    assert!(list.contains("Do that on mac"), "{list}");
}

/// When each last synced, and why the last try was none, on both ends of it.
#[test]
fn a_list_says_when_each_last_synced_and_what_went_wrong() {
    let mut two = Two::new("device-when");
    two.d[0].write(1, "the kettle");
    let [added, _] = two.pairs(["yes", "yes"]);
    assert_eq!(added.0, Some(0), "{added:?}");
    let now = ["sync", "now", "hub.local"];
    let list = |two: &Two, at: usize| -> Vec<serde_json::Value> {
        let (code, said) = two.runs(at, &["device", "list", "--json"]);
        assert_eq!(code, Some(0), "{said}");
        let known: serde_json::Value = serde_json::from_str(&said).expect("json");
        known["devices"].as_array().expect("devices").clone()
    };
    // The one that added it knows where, so a first sync that fails is told.
    two.homes[0].reaches_nobody("no route");
    assert_eq!(two.runs(0, &now).0, Some(1));
    let hub = &list(&two, 0)[1];
    assert_eq!(hub["synced_at"], serde_json::Value::Null);
    assert_eq!(hub["target"], "hub.local");
    let told = two.runs(0, &["device", "list"]).1;
    assert!(
        told.contains("hub: never synced with this device. The last try, 2"),
        "{told}"
    );
    assert!(
        told.contains("failed: the other device was not reached. ssh said: no route\n"),
        "{told}"
    );
    // One that works takes the failure away, and both say when it was.
    two.homes[0].reaches(&two.d[1].c);
    assert_eq!(two.runs(0, &now).0, Some(0));
    let (mac, hub) = (&list(&two, 1)[0], &list(&two, 0)[1]);
    for met in [mac, hub] {
        assert_eq!(met["same"], true, "{met}");
        assert_eq!(met["failed_at"], serde_json::Value::Null, "{met}");
        assert!(met["synced_at"].is_string(), "{met}");
    }
    let told = two.runs(0, &["device", "list"]).1;
    assert!(
        told.contains("\nhub: synced 2") && told.contains(" UTC\n"),
        "{told}"
    );
    // A word that is no device is not kept.
    assert_eq!(two.runs(0, &["sync", "now", "elsewhere.local"]).0, Some(0));
    let ids: Vec<String> = (2..=31).map(m).collect();
    for (n, id) in (2..=31).zip(&ids) {
        two.d[1].write(n, &format!("kettle {id}"));
    }
    assert_eq!(two.runs(0, &now).0, Some(0));
    two.d[1].forget_ids(&ids);
    assert_eq!(two.runs(0, &now).0, Some(0));
    let told = two.runs(0, &["device", "list"]).1;
    assert!(told.contains("hold the same then"), "{told}");
    assert!(
        told.contains("30 memories forgotten elsewhere are kept on this device until you say yes"),
        "{told}"
    );
    let told = two.runs(1, &["device", "list"]).1;
    assert!(told.contains("are kept on mac until you say yes"), "{told}");
}
