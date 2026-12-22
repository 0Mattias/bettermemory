//! Device keys, the signed device list and pairing: what a stranger, a
//! removed device, an old backup or someone in between two devices could
//! get past, each held by a test of its own.

mod common;

use bettermemory_core::json::canonical_payload;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::keys::load_key_ring;
use bettermemory_core::sync::device::{key_path, load, load_or_create, DeviceKey, PublicKey};
use bettermemory_core::sync::devices::{Devices, Refused, MOST_DEVICES, MOST_NAME};
use bettermemory_core::sync::pairing::{Answer, Answering, Opening, Reveal, LIST};
use common::stores::scratch;

const STORE: &str = "0123456789abcdef0123456789abcdef";

fn key(n: u8) -> DeviceKey {
    DeviceKey::from_seed(&[n; 32])
}

fn names(devices: &Devices) -> Vec<&str> {
    devices.listed().map(|d| d.name.as_str()).collect()
}

fn sent(devices: &Devices) -> String {
    devices.sent().expect("a list")
}

/// The Mac's list with the Hub and Flight on it, and the Hub's copy.
fn lab() -> (Devices, Devices) {
    let mac = Devices::started(&key(1), "mac").expect("started");
    let mac = mac.with(&key(1), "hub", key(2).public()).expect("added");
    let mac = mac.with(&key(1), "flight", key(3).public()).expect("added");
    let mut hub = Devices::paired(key(1).public());
    assert_eq!(hub.receive(&sent(&mac)), Ok(true));
    (mac, hub)
}

// -- keys --------------------------------------------------------------------

/// The key and the signature openssl makes for the same seed and text, so
/// the format is Ed25519 over that text and nothing of this build's own.
#[test]
fn a_signature_is_what_another_implementation_makes() {
    let body = PyValue::Dict(vec![(PyValue::str("b"), PyValue::str("caf\u{e9}"))]);
    let signature = key(7).sign("test", &body).expect("signed");
    assert_eq!(
        key(7).public().to_hex(),
        "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
    );
    assert_eq!(signature, "f4ead617064b86c2bd25678d6f34cfb80e8e40a622092ddc4f5d08f00a273104dfbe94d3ca7e09975d503abd15d115d2ed12f0d5e38937ec17d9d08d7f10d90e");
    assert!(key(7).public().signed("test", &body, &signature));
}

#[test]
fn a_signature_is_for_one_body_one_purpose_and_one_key() {
    let body = PyValue::str("text");
    let signature = key(1).sign("test", &body).expect("signed");
    let by = key(1).public();
    assert!(by.signed("test", &body, &signature));
    assert!(!by.signed("test", &PyValue::str("texts"), &signature));
    assert!(!by.signed("other", &body, &signature));
    assert!(!key(2).public().signed("test", &body, &signature));
    let last = if signature.ends_with('0') { "1" } else { "0" };
    for wrong in [
        String::new(),
        signature.to_uppercase(),
        format!("{signature}00"),
        format!("{}{last}", &signature[..127]),
    ] {
        assert!(!by.signed("test", &body, &wrong), "{wrong}");
    }
}

/// The identity point verifies signatures nobody's key made.
#[test]
fn a_key_that_needs_no_private_half_is_none() {
    let mut identity = [0; 32];
    identity[0] = 1;
    assert_eq!(PublicKey::from_bytes(identity), None);
    assert_eq!(PublicKey::from_bytes([0; 32]), None);
    assert_eq!(PublicKey::from_hex("00"), None);
    let own = key(1).public();
    assert_eq!(PublicKey::from_hex(&own.to_hex()), Some(own));
}

#[test]
fn a_store_has_one_device_key_that_is_only_its_owners_to_read() {
    let dir = scratch("device-key");
    let keys = dir.0.join("keys");
    assert!(load(&keys, STORE).expect("read").is_none());
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let keys = keys.clone();
            std::thread::spawn(move || load_or_create(&keys, STORE).expect("a key").public())
        })
        .collect();
    let mut drawn: Vec<_> = threads
        .into_iter()
        .map(|t| t.join().expect("ran"))
        .collect();
    drawn.dedup();
    assert_eq!(drawn.len(), 1, "two keys for one store");
    let held = load(&keys, STORE).expect("read").expect("held");
    assert_eq!(held.public(), drawn[0]);
    assert!(!format!("{held:?}").contains(&"11".repeat(8)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).expect("there").permissions().mode();
        assert_eq!(mode(&key_path(&keys, STORE)) & 0o777, 0o600);
        assert_eq!(mode(&keys) & 0o777, 0o700);
    }
    // The log's key ring does not take it for a key of its own, so neither
    // does a backup, which carries what the ring lists.
    let ring = load_key_ring(&keys, STORE).expect("a ring");
    assert!(ring.current.is_none() && ring.retired.is_empty());
}

#[test]
fn a_damaged_key_file_is_an_error_and_is_kept() {
    let dir = scratch("device-key-damaged");
    let path = key_path(&dir.0, STORE);
    for bytes in [&b""[..], &[1; 31], &[1; 33]] {
        std::fs::write(&path, bytes).expect("write");
        assert!(load_or_create(&dir.0, STORE).is_err());
        assert_eq!(std::fs::read(&path).expect("read"), bytes);
    }
    assert!(load_or_create(&dir.0, "../elsewhere").is_err());
}

// -- the list ----------------------------------------------------------------

#[test]
fn a_list_travels_and_says_the_same_everywhere() {
    let (mac, mut hub) = lab();
    assert_eq!(names(&hub), ["mac", "hub", "flight"]);
    assert_eq!(sent(&hub), sent(&mac));
    assert_eq!(hub.receive(&sent(&mac)), Ok(false));
    // Any device passes on what the admin signed.
    let mut flight = Devices::paired(key(1).public());
    assert_eq!(flight.named(key(1).public()), None);
    assert_eq!(flight.receive(&sent(&hub)), Ok(true));
    assert_eq!(flight, hub);
}

#[test]
fn only_the_admin_changes_the_list() {
    let (_, mut hub) = lab();
    let other = key(9).public();
    assert_eq!(hub.with(&key(2), "new", other), Err(Refused::NotTheAdmin));
    assert_eq!(hub.without(&key(2), "flight"), Err(Refused::NotTheAdmin));
    // A list of the Hub's own, and the admin's with a word changed.
    let own = Devices::started(&key(2), "hub").expect("started");
    assert_eq!(hub.receive(&sent(&own)), Err(Refused::NotSigned));
    let before = hub.clone();
    let changed = sent(&hub).replace("flight", "fright");
    assert_eq!(hub.receive(&changed), Err(Refused::NotSigned));
    for text in ["", "{}", "[]", r#"{"list":{},"signature":"00"}"#] {
        assert!(hub.receive(text).is_err(), "{text}");
    }
    assert_eq!(hub, before);
}

#[test]
fn a_removed_device_stays_removed() {
    let (mac, mut hub) = lab();
    let old = sent(&mac);
    let mac = mac.without(&key(1), "flight").expect("removed");
    assert_eq!(hub.receive(&sent(&mac)), Ok(true));
    let flight = key(3).public();
    // The list from before, which the removed device still has.
    assert_eq!(hub.receive(&old), Ok(false));
    assert_eq!(hub.named(flight), None);
    assert_eq!(names(&hub), ["mac", "hub"]);
    // Nor is it put back under its key, by any name.
    assert_eq!(
        mac.with(&key(1), "flight", flight),
        Err(Refused::KeyRemoved)
    );
    let again = mac
        .with(&key(1), "flight", key(4).public())
        .expect("a new key");
    assert_eq!(hub.receive(&sent(&again)), Ok(true));
    assert_eq!(hub.named(key(4).public()).expect("listed").name, "flight");
}

/// The admin's store went back to an old backup, and it removed a device
/// from there: its list is older than the one the Hub has.
#[test]
fn a_removal_from_an_old_backup_holds_and_loses_no_later_device() {
    let (backup, mut hub) = lab();
    let later = backup
        .with(&key(1), "builder", key(5).public())
        .expect("added");
    let later = later
        .with(&key(1), "spare", key(6).public())
        .expect("added");
    assert_eq!(hub.receive(&sent(&later)), Ok(true));

    let mut mac = backup.without(&key(1), "flight").expect("removed");
    assert!(mac.revision() < hub.revision());
    assert_eq!(hub.receive(&sent(&mac)), Ok(true));
    assert_eq!(names(&hub), ["mac", "hub", "builder", "spare"]);

    // The admin hears of the later list, keeps its own removal, and signs
    // one that says both.
    assert_eq!(mac.receive(&sent(&hub)), Ok(true));
    assert_eq!(names(&mac), names(&hub));
    let settled = mac
        .settled(&key(1))
        .expect("signed")
        .expect("something to say");
    let mut new = Devices::paired(key(1).public());
    assert_eq!(new.receive(&sent(&settled)), Ok(true));
    assert_eq!(names(&new), ["mac", "hub", "builder", "spare"]);
    assert_eq!(settled.settled(&key(1)), Ok(None));
}

/// The admin removed a device, went back to a backup from before that, and
/// added others since. Its list is the later one, and does not know of the
/// removal. The Hub does, and has the list that shows it.
#[test]
fn an_admin_put_back_hears_what_it_removed() {
    let (backup, mut hub) = lab();
    let removed = backup.without(&key(1), "flight").expect("removed");
    assert_eq!(hub.receive(&sent(&removed)), Ok(true));
    let mut mac = backup;
    for (name, seed) in [("builder", 5), ("spare", 6)] {
        mac = mac.with(&key(1), name, key(seed).public()).expect("added");
    }
    assert!(mac.revision() > hub.revision());
    assert_eq!(hub.receive(&sent(&mac)), Ok(true));
    assert_eq!(hub.receive(&sent(&mac)), Ok(false));
    let left = ["mac", "hub", "builder", "spare"];
    assert_eq!(names(&hub), left);
    // It is kept as the store keeps it, and passed on by who has it.
    let row = hub.row();
    let text = |name: &str| canonical_payload(row.get(name).expect("a column")).expect("json");
    let admin = key(1).public().to_hex();
    let list = text("list_json");
    let kept = Devices::stored(&admin, Some(&list), &text("removed_json"));
    assert_eq!(kept.as_ref(), Ok(&hub));
    let mut other = Devices::paired(key(1).public());
    assert_eq!(other.receive(&sent(&hub)), Ok(true));
    assert_eq!(names(&other), left);
    // A key alone, with no list of the admin's that removed it, is nothing.
    let alone = format!("[\"{}\"]", key(5).public().to_hex());
    assert!(Devices::stored(&admin, Some(&list), &alone).is_err());

    assert_eq!(mac.receive(&sent(&other)), Ok(true));
    assert_eq!(names(&mac), left);
    let settled = mac.settled(&key(1)).expect("signed").expect("a list");
    assert!(settled.removed().contains(&key(3).public()));
    // One list says it all now, and takes the place of both.
    for device in [&mut hub, &mut other] {
        assert_eq!(device.receive(&sent(&settled)), Ok(true));
        assert_eq!(device, &settled);
    }
    assert_eq!(settled.settled(&key(1)), Ok(None));
}

/// Two lists of one revision, made from one backup: every device ends on
/// the same, whichever reaches it first.
#[test]
fn two_lists_of_one_number_are_settled_the_same_way() {
    let (mac, _) = lab();
    let a = sent(&mac.with(&key(1), "a", key(5).public()).expect("added"));
    let b = sent(&mac.with(&key(1), "b", key(6).public()).expect("added"));
    let after = |first: &str, second: &str| {
        let mut device = Devices::paired(key(1).public());
        device.receive(first).expect("taken");
        device.receive(second).expect("taken");
        device
    };
    assert_eq!(after(&a, &b), after(&b, &a));
}

#[test]
fn a_name_and_a_key_are_each_listed_once() {
    let (mac, _) = lab();
    let new = key(9).public();
    let add = |name: &str, key| mac.with(&self::key(1), name, key).map(drop);
    assert_eq!(add("hub", new), Err(Refused::NameTaken));
    assert_eq!(add("hub-2", key(2).public()), Err(Refused::KeyTaken));
    let long = "x".repeat(MOST_NAME + 1);
    for name in ["", "Hub", "a b", "a\n", "caf\u{e9}", long.as_str()] {
        assert_eq!(add(name, new), Err(Refused::Name), "{name:?}");
    }
    assert_eq!(mac.without(&key(1), "mac"), Err(Refused::IsTheAdmin));
    assert_eq!(mac.without(&key(1), "nobody"), Err(Refused::Unknown));
    let mut full = Devices::started(&key(1), "mac").expect("started");
    for n in 1..MOST_DEVICES {
        let other = DeviceKey::from_seed(&[100 + n as u8; 32]).public();
        full = full.with(&key(1), &format!("d{n}"), other).expect("added");
    }
    assert_eq!(full.with(&key(1), "more", new), Err(Refused::Full));
}

// -- pairing -----------------------------------------------------------------

#[test]
fn both_screens_show_the_same_words_and_the_keys_arrive() {
    let (mac, hub) = (key(1).public(), key(2).public());
    let opening = Opening::new(mac).expect("drawn");
    let answering = Answering::new(hub, opening.commitment()).expect("drawn");
    let answer = answering.answer();
    let (reveal, shown) = opening.reveal(&answer);
    let (paired, there) = answering.check(&reveal).expect("as committed");
    assert_eq!((answer.key, paired), (hub, mac));
    assert_eq!(shown, there);
    assert!(shown.iter().all(|w| LIST.contains(w)));
    // Another pairing of the same two shows other words.
    let again = Opening::new(mac).expect("drawn").reveal(&answer).1;
    assert_ne!(shown, again);
}

/// Someone in between gives each device a key of their own. They saw the
/// first commitment only, so the two screens show different words.
#[test]
fn someone_in_between_shows_different_words() {
    let (mac, hub, thief) = (key(1).public(), key(2).public(), key(66).public());
    for n in 0..200 {
        let opening = Opening::new(mac).expect("drawn");
        let theirs = Opening::with(thief, [n; 32]);
        let answering = Answering::new(hub, theirs.commitment()).expect("drawn");
        let hers = answering.answer();
        let to_mac = Answer {
            key: thief,
            nonce: hers.nonce,
        };
        let (_, on_mac) = opening.reveal(&to_mac);
        let (reveal, _) = theirs.reveal(&hers);
        let (_, on_hub) = answering.check(&reveal).expect("their own commitment");
        assert_ne!(on_mac, on_hub);
    }
}

/// Nor can they commit first and choose afterwards.
#[test]
fn what_is_shown_must_be_what_was_committed_to() {
    let opening = Opening::with(key(1).public(), [1; 32]);
    let commitment = opening.commitment();
    let answer = Answering::with(key(2).public(), commitment, [2; 32]).answer();
    let (honest, _) = opening.reveal(&answer);
    let check =
        |reveal: Reveal| Answering::with(key(2).public(), commitment, [2; 32]).check(&reveal);
    assert!(check(honest).is_some());
    let other_key = Reveal {
        key: key(3).public(),
        ..honest
    };
    let other_nonce = Reveal {
        nonce: [3; 32],
        ..honest
    };
    assert!(check(other_key).is_none() && check(other_nonce).is_none());
}

/// The list is part of the format, and its words are told apart when read
/// out: any two are at least three letters from each other.
#[test]
fn the_words_are_these_and_none_is_like_another() {
    let far = |a: &str, b: &str| {
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.bytes().enumerate() {
            let mut last = row[0];
            row[0] = i + 1;
            for (j, y) in b.bytes().enumerate() {
                let here = (last + usize::from(x != y))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                last = std::mem::replace(&mut row[j + 1], here);
            }
        }
        row[b.len()]
    };
    for (i, a) in LIST.iter().enumerate() {
        assert!(a.bytes().all(|b| b.is_ascii_lowercase()));
        for b in &LIST[i + 1..] {
            assert!(far(a, b) >= 3, "{a} {b}");
        }
    }
    let opening = Opening::with(key(1).public(), [1; 32]);
    let answer = Answering::with(key(2).public(), opening.commitment(), [2; 32]).answer();
    assert_eq!(
        opening.reveal(&answer).1,
        ["barrel", "palace", "umbrella", "ladder", "tornado", "mosaic"]
    );
}
