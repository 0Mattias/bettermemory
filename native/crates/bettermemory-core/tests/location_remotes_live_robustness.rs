//! Hostile inputs to the live remotes read: thousands of remotes behind
//! `%(prefix)/` and `onbranch:` includes (both asks made once, the reads
//! run three times at most, time linear in the remotes), version parts of
//! a thousand digits, ten thousand system files and paths of every kind
//! of surrogate. No panic in debug or release, on a 512 KiB stack.

mod timing;

use std::cell::Cell;
use std::time::Duration;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitconfig::paths::Machine;
use bettermemory_core::gitconfig::remotes::Env;
use bettermemory_core::gitconfig::tree::Branch;
use bettermemory_core::githead;
use bettermemory_core::gitsystem::record::{self, Natural};
use bettermemory_core::location::remotes_live::{release, remotes_live, remotes_sources, Given};

fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(512 << 10)
        .spawn(f)
        .expect("a thread")
        .join()
        .expect("no panic");
}

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn sources() -> record::Sources {
    record::Sources {
        own: Vec::new(),
        system: None,
        prefix: Some(cps("/w")),
        hasconfig: Some(true),
        legacy: Some(true),
        resets: Some(true),
        compat_differ: None,
        version: Some(["2", "54", "0"].map(|d| Natural::from_digits(d).unwrap())),
    }
}

/// `n` remotes in a file `%(prefix)/` names, behind an `onbranch:`
/// include HEAD does not settle: (keys, sources asked, branch asked).
fn many(n: usize) -> (usize, u32, u32) {
    let mut fs = MemFs::new(Flavour::Posix);
    let mut refs = githead::MemFs::new(githead::Flavour::Posix);
    let mut remotes = String::new();
    for i in 0..n {
        remotes.push_str(&format!(
            "[remote \"r{i}\"]\n\turl = https://example.invalid/o/r{i}\n"
        ));
    }
    let own = "[includeIf \"onbranch:main\"]\n\tpath = inc\n";
    let files = [
        ("/w/repo/.git/config", own.to_owned()),
        ("/w/repo/.git/HEAD", "garbage\n".to_owned()),
        (
            "/w/repo/.git/inc",
            "[include]\n\tpath = %(prefix)/remotes\n".to_owned(),
        ),
        ("/w/remotes", remotes),
    ];
    for dir in ["/w", "/w/repo", "/w/repo/.git"] {
        fs.insert(dir.as_bytes(), Node::Dir);
        refs.insert(&dir.as_bytes()[1..], githead::fs::Node::Dir);
    }
    for (path, data) in &files {
        fs.insert(path.as_bytes(), Node::File(data.clone().into_bytes()));
        let node = githead::fs::Node::File(data.clone().into_bytes());
        refs.insert(&path.as_bytes()[1..], node);
    }
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: None,
        profile: None,
        user_home: &none,
    };
    let given = Given {
        machine: &machine,
        env: Env {
            git_config_nosystem: Some(b"1".to_vec()),
            ..Env::default()
        },
        cwd: b"/w".to_vec(),
    };
    let (ns, nb) = (Cell::new(0), Cell::new(0));
    let gd = cps("/w/repo/.git");
    let (found, _) = remotes_live(
        &fs,
        &refs,
        &given,
        &gd,
        &gd,
        &cps("/w/repo"),
        || {
            ns.set(ns.get() + 1);
            Ok(sources())
        },
        |_| {
            nb.set(nb.get() + 1);
            Ok(Branch::Name(b"main".to_vec()))
        },
    )
    .expect("an answer");
    assert_eq!(found.declined, None);
    (found.keys.len(), ns.get(), nb.get())
}

#[test]
fn ten_thousand_remotes_behind_both_asks_ask_each_once() {
    on_small_stack(|| {
        assert_eq!(many(10_000), (10_000, 1, 1));
    });
}

#[test]
fn the_reads_grow_linearly_in_the_remotes() {
    timing::grows_within(
        "remotes_live over 500 and 5,000 remotes",
        timing::TENFOLD,
        &mut || timing::once(|| many(500)),
        &mut || timing::once(|| many(5_000)),
    );
}

#[test]
fn huge_versions_and_many_paths_convert_without_panic() {
    on_small_stack(|| {
        let mut found = sources();
        let huge = "9".repeat(1_000);
        found.version = Some([huge.as_str(), "0", &huge].map(|d| Natural::from_digits(d).unwrap()));
        found.own = (0..10_000)
            .map(|i| cps(&format!("/etc/{i}/gitconfig")))
            .collect();
        let started = std::time::Instant::now();
        let converted = remotes_sources(Flavour::Posix, &found).expect("encodes");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(converted.version, Some((u32::MAX, 0, u32::MAX)));
        assert_eq!(converted.own.len(), 10_000);
        assert_eq!(release(&found), Some((u32::MAX, 0)));
        for bad in [0xD800, 0xDBFF, 0xDC00, 0xDC7F, 0xDFFF] {
            found.prefix = Some(vec![u32::from(b'/'), bad]);
            assert!(remotes_sources(Flavour::Posix, &found).is_err(), "{bad:x}");
        }
        for good in [0xDC80, 0xDCFF] {
            found.prefix = Some(vec![u32::from(b'/'), good]);
            let converted = remotes_sources(Flavour::Posix, &found).expect("an escape");
            assert_eq!(converted.prefix, Some(vec![b'/', (good - 0xDC00) as u8]));
        }
        found.prefix = Some(vec![0x10FFFF, 0x80, 0]);
        assert!(remotes_sources(Flavour::Posix, &found).is_ok());
    });
}
