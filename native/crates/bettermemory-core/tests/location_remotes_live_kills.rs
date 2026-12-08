//! Cases a plausible wrong live remotes read fails: the sources asked
//! where the reference does not ask them, or more than once; the two asks
//! in the wrong order; a local key's raise dropped; a version part
//! wrapped instead of saturated; a path that does not spell itself read
//! as another; `config_unchanged` asking with no machine file named.

use std::cell::Cell;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitconfig::paths::Machine;
use bettermemory_core::gitconfig::remotes::{
    gather, gather_consulting, repository_paths, Env, Inputs, Sources,
};
use bettermemory_core::gitconfig::tree::{Branch, Consulted};
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::githead;
use bettermemory_core::gitsystem::ask::Declined as AskDeclined;
use bettermemory_core::gitsystem::record::{self, Natural};
use bettermemory_core::gitsystem::sources::Fault;
use bettermemory_core::location::capture::Declined;
use bettermemory_core::location::remotes_live::{
    config_unchanged_live, release, remotes_live, remotes_sources, Given,
};

const REMOTE: &str = "[remote \"origin\"]\n\turl = https://example.invalid/o/r\n";

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn world(files: &[(&str, &str)]) -> (MemFs, githead::MemFs) {
    let mut fs = MemFs::new(Flavour::Posix);
    let mut refs = githead::MemFs::new(githead::Flavour::Posix);
    for dir in ["/w", "/w/repo", "/w/repo/.git", "/w/etc", "/w/home"] {
        fs.insert(dir.as_bytes(), Node::Dir);
        refs.insert(&dir.as_bytes()[1..], githead::fs::Node::Dir);
    }
    for (path, data) in files {
        fs.insert(path.as_bytes(), Node::File(data.as_bytes().to_vec()));
        refs.insert(
            &path.as_bytes()[1..],
            githead::fs::Node::File(data.as_bytes().to_vec()),
        );
    }
    (fs, refs)
}

fn answered() -> record::Sources {
    record::Sources {
        own: Vec::new(),
        system: Some(cps("/w/etc/gitconfig")),
        prefix: Some(cps("/w")),
        hasconfig: Some(true),
        legacy: Some(true),
        resets: Some(true),
        compat_differ: None,
        version: Some(["2", "54", "0"].map(|d| Natural::from_digits(d).unwrap())),
    }
}

fn refused() -> Fault {
    Fault::Declined(AskDeclined::Raised("PermissionError"))
}

/// The read with the asks counted: (answer, sources asked, branch asked).
fn read(
    files: &[(&str, &str)],
    nosystem: bool,
    sources: Result<record::Sources, Fault>,
    branch: Result<Branch, RunRaised>,
    base: &str,
) -> (Result<Vec<Vec<u32>>, Declined>, u32, u32) {
    let (fs, refs) = world(files);
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: Some(b"/w/home".to_vec()),
        profile: None,
        user_home: &none,
    };
    let given = Given {
        machine: &machine,
        env: Env {
            git_config_nosystem: nosystem.then(|| b"1".to_vec()),
            ..Env::default()
        },
        cwd: b"/w".to_vec(),
    };
    let (ns, nb) = (Cell::new(0), Cell::new(0));
    let gd = cps("/w/repo/.git");
    let got = remotes_live(
        &fs,
        &refs,
        &given,
        &gd,
        &gd,
        &cps(base),
        || {
            ns.set(ns.get() + 1);
            sources.clone()
        },
        |_| {
            nb.set(nb.get() + 1);
            branch.clone()
        },
    );
    (got.map(|(r, _)| r.keys), ns.get(), nb.get())
}

fn config(text: &str) -> Vec<(&'static str, String)> {
    vec![("/w/repo/.git/config", text.to_owned())]
}

fn as_refs<'a>(files: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    files.iter().map(|(p, d)| (*p, d.as_str())).collect()
}

#[test]
fn a_remote_under_nosystem_asks_nothing() {
    let files = config(REMOTE);
    let (got, ns, nb) = read(
        &as_refs(&files),
        true,
        Err(refused()),
        Ok(Branch::Elsewhere),
        "/w/repo",
    );
    assert_eq!(got.unwrap(), vec![cps("example.invalid/o/r")]);
    assert_eq!((ns, nb), (0, 0));
}

#[test]
fn a_remote_with_the_system_read_asks_once_and_a_raise_passes_out() {
    let files = config(REMOTE);
    let (got, ns, _) = read(
        &as_refs(&files),
        false,
        Err(refused()),
        Ok(Branch::Elsewhere),
        "/w/repo",
    );
    assert_eq!(got.unwrap_err(), Declined("PermissionError".into()));
    assert_eq!(ns, 1);
    let (got, ns, _) = read(
        &as_refs(&files),
        false,
        Ok(answered()),
        Ok(Branch::Elsewhere),
        "/w/repo",
    );
    assert!(got.is_ok());
    assert_eq!(ns, 1);
}

#[test]
fn no_remote_asks_nothing_even_where_the_ask_raises() {
    let files = config("[core]\n\tbare = false\n");
    let (got, ns, nb) = read(
        &as_refs(&files),
        false,
        Err(refused()),
        Err(RunRaised::ReadDeadline),
        "/w/repo",
    );
    assert_eq!(got.unwrap(), Vec::<Vec<u32>>::new());
    assert_eq!((ns, nb), (0, 0));
}

const PREFIXED: &str = "[include]\n\tpath = %(prefix)/etc/inc\n";
const ONBRANCH: &str = "[includeIf \"onbranch:main\"]\n\tpath = inc\n";

fn both(first_prefix: bool) -> Vec<(&'static str, String)> {
    let own = if first_prefix {
        format!("{PREFIXED}{ONBRANCH}")
    } else {
        format!("{ONBRANCH}{PREFIXED}")
    };
    vec![
        ("/w/repo/.git/config", own),
        ("/w/repo/.git/HEAD", "garbage\n".into()),
        ("/w/repo/.git/inc", REMOTE.into()),
        ("/w/etc/inc", "[core]\n\tbare = false\n".into()),
    ]
}

#[test]
fn the_ask_met_first_is_made_first() {
    let files = both(true);
    let (got, ns, nb) = read(
        &as_refs(&files),
        true,
        Err(refused()),
        Err(RunRaised::ReadDeadline),
        "/w/repo",
    );
    assert_eq!(got.unwrap_err(), Declined("PermissionError".into()));
    assert_eq!((ns, nb), (1, 0));
    let files = both(false);
    let (got, ns, nb) = read(
        &as_refs(&files),
        true,
        Err(refused()),
        Err(RunRaised::ReadDeadline),
        "/w/repo",
    );
    assert_eq!(got.unwrap_err(), Declined("ReadDeadline".into()));
    assert_eq!((ns, nb), (0, 1));
}

#[test]
fn both_asks_answer_once_each() {
    for first_prefix in [true, false] {
        let files = both(first_prefix);
        let branch = Ok(Branch::Name(b"main".to_vec()));
        let (got, ns, nb) = read(&as_refs(&files), true, Ok(answered()), branch, "/w/repo");
        assert_eq!(got.unwrap(), vec![cps("example.invalid/o/r")]);
        assert_eq!((ns, nb), (1, 1));
    }
}

#[test]
fn a_local_key_that_raises_is_the_answer() {
    let files = config("[remote \"origin\"]\n\turl = ../up\n");
    let (got, _, _) = read(
        &as_refs(&files),
        true,
        Err(refused()),
        Ok(Branch::Elsewhere),
        "/w/re\0po",
    );
    assert_eq!(got.unwrap_err(), Declined("ValueError".into()));
    let (got, _, _) = read(
        &as_refs(&files),
        true,
        Err(refused()),
        Ok(Branch::Elsewhere),
        "/w/repo",
    );
    assert_eq!(got.unwrap(), vec![cps("local:/w/up")]);
}

#[test]
fn a_version_part_past_u32_saturates() {
    let mut found = answered();
    found.version = Some(["2", "4294967340", "0"].map(|d| Natural::from_digits(d).unwrap()));
    let sources = remotes_sources(Flavour::Posix, &found).unwrap();
    assert_eq!(sources.version, Some((2, u32::MAX, 0)));
    assert_eq!(release(&found), Some((2, u32::MAX)));
    found.version = Some(["4294967296", "0", "0"].map(|d| Natural::from_digits(d).unwrap()));
    assert_eq!(release(&found), Some((u32::MAX, 0)));
}

#[test]
fn a_path_its_bytes_do_not_spell_declines() {
    for text in [
        &[0x2F, 0xD800][..],
        &[0x2F, 0xDCC3, 0xDCA9],
        &[0x2F, 0xDC41],
    ] {
        let mut found = answered();
        found.own = vec![text.to_vec()];
        assert!(remotes_sources(Flavour::Posix, &found).is_err(), "{text:?}");
    }
    let mut found = answered();
    found.own = vec![vec![0x2F, 0xDCFF]];
    found.prefix = Some(cps("/\u{e9}"));
    let sources = remotes_sources(Flavour::Posix, &found).unwrap();
    assert_eq!(sources.own, vec![vec![b'/', 0xFF]]);
    assert_eq!(sources.prefix, Some("/\u{e9}".as_bytes().to_vec()));
    assert!(remotes_sources(Flavour::Windows, &found).is_err());
}

#[test]
fn config_unchanged_asks_only_with_machine_files_and_no_nosystem() {
    let (fs, _) = world(&[("/w/repo/.git/config", REMOTE)]);
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: Some(b"/w/home".to_vec()),
        profile: None,
        user_home: &none,
    };
    let mut given = Given {
        machine: &machine,
        env: Env::default(),
        cwd: b"/w".to_vec(),
    };
    let asked = Cell::new(0);
    let ask = || {
        asked.set(asked.get() + 1);
        Err(refused())
    };
    assert_eq!(
        config_unchanged_live(&fs, &given, &[], &Vec::new(), ask),
        Ok(true)
    );
    let named = vec![b"/w/etc/gitconfig".to_vec()];
    let got = config_unchanged_live(&fs, &given, &named, &Vec::new(), ask);
    assert_eq!(got, Err(Declined("PermissionError".into())));
    given.env.git_config_nosystem = Some(b"true".to_vec());
    assert_eq!(
        config_unchanged_live(&fs, &given, &named, &Vec::new(), ask),
        Ok(false)
    );
    assert_eq!(asked.get(), 1);
}

#[test]
fn the_flag_marks_only_where_the_reference_asks_and_changes_no_answer() {
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: Some(b"/w/home".to_vec()),
        profile: None,
        user_home: &none,
    };
    let inputs = |nosystem: bool| Inputs {
        machine: &machine,
        env: Env {
            git_config_nosystem: nosystem.then(|| b"1".to_vec()),
            ..Env::default()
        },
        sources: Sources::default(),
        git: GitFacts {
            release: Some((2, 54)),
            reads_compat: None,
        },
        cwd: b"/w".to_vec(),
        asked_branch: Some(Branch::Elsewhere),
    };
    let hasconfig = "[includeIf \"hasconfig:remote.*.url:x\"]\n\tpath = inc\n";
    let gitdir = "[includeIf \"gitdir:%(prefix)/x\"]\n\tpath = inc\n";
    let gitdir_plain = "[includeIf \"gitdir:/x\"]\n\tpath = inc\n";
    for (own, nosystem, marked) in [
        (REMOTE, true, false),
        (REMOTE, false, true),
        ("", false, false),
        (hasconfig, true, true),
        (gitdir, true, true),
        (gitdir_plain, true, false),
        (PREFIXED, true, true),
    ] {
        let (fs, refs) = world(&[
            ("/w/repo/.git/config", own),
            ("/w/repo/.git/HEAD", "ref: refs/heads/main\n"),
        ]);
        let flag = Consulted::default();
        let given = inputs(nosystem);
        let gd = b"/w/repo/.git";
        let paths = repository_paths(&fs, Flavour::Posix, gd, gd, &given.git);
        let with = gather_consulting(&fs, &refs, gd, gd, &given, paths, &flag);
        assert_eq!(flag.get(), marked, "{own:?} nosystem {nosystem}");
        assert_eq!(with, gather(&fs, &refs, gd, gd, &given));
    }
}

/// The read with the n-th ask of the sources answered by `answer(n)`
/// (from 1): (answer, sources asked).
fn read_asking(
    files: &[(&str, &str)],
    nosystem: bool,
    answer: impl Fn(u32) -> Result<record::Sources, Fault>,
) -> (Result<Vec<Vec<u32>>, Declined>, u32) {
    let (fs, refs) = world(files);
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: Some(b"/w/home".to_vec()),
        profile: None,
        user_home: &none,
    };
    let given = Given {
        machine: &machine,
        env: Env {
            git_config_nosystem: nosystem.then(|| b"1".to_vec()),
            ..Env::default()
        },
        cwd: b"/w".to_vec(),
    };
    let ns = Cell::new(0);
    let gd = cps("/w/repo/.git");
    let got = remotes_live(
        &fs,
        &refs,
        &given,
        &gd,
        &gd,
        &cps("/w/repo"),
        || {
            ns.set(ns.get() + 1);
            answer(ns.get())
        },
        |_| Ok(Branch::Elsewhere),
    );
    (got.map(|(r, _)| r.keys), ns.get())
}

const BELOW: &str =
    "[core]\n\trepositoryformatversion = -2\n[extensions]\n\tworktreeConfig = true\n";

#[test]
fn the_format_asks_where_the_reference_does_and_never_early() {
    // worktreeConfig below format -1: one ask, its raise the answer,
    // with or without a remote.
    for own in [BELOW.to_owned(), format!("{BELOW}{REMOTE}")] {
        let files = config(&own);
        let (got, ns) = read_asking(&as_refs(&files), true, |_| Err(refused()));
        assert_eq!(got.unwrap_err(), Declined("PermissionError".into()));
        assert_eq!(ns, 1, "{own:?}");
    }
    // A plain remote under GIT_CONFIG_NOSYSTEM: no ask, so a raising one
    // still answers.
    let files = config(REMOTE);
    let (got, ns) = read_asking(&as_refs(&files), true, |_| Err(refused()));
    assert_eq!(got.unwrap(), vec![cps("example.invalid/o/r")]);
    assert_eq!(ns, 0);
}

#[test]
fn the_format_ask_is_its_own_and_comes_before_sources_once() {
    let files = vec![
        ("/w/repo/.git/config", BELOW.to_owned()),
        ("/w/repo/.git/config.worktree", REMOTE.to_owned()),
    ];
    // Both answer: config.worktree is read, the remote keyed, two asks.
    let (got, ns) = read_asking(&as_refs(&files), false, |_| Ok(answered()));
    assert_eq!(got.unwrap(), vec![cps("example.invalid/o/r")]);
    assert_eq!(ns, 2);
    // The format's ask answers and the second (_sources_once) raises.
    let (got, ns) = read_asking(&as_refs(&files), false, |n| match n {
        1 => Ok(answered()),
        _ => Err(refused()),
    });
    assert_eq!(got.unwrap_err(), Declined("PermissionError".into()));
    assert_eq!(ns, 2);
    // The first answer is the format's: one naming 2.41 has
    // config.worktree unread, whatever the second says.
    let (got, ns) = read_asking(&as_refs(&files), false, |n| {
        let mut found = answered();
        if n == 1 {
            found.version = Some(["2", "41", "0"].map(|d| Natural::from_digits(d).unwrap()));
        }
        Ok(found)
    });
    assert_eq!(got.unwrap(), Vec::<Vec<u32>>::new());
    assert_eq!(ns, 1);
}

#[test]
fn a_compat_format_asks_its_own_answer() {
    // compatObjectFormat under format 1: `_reads_compat` asks, after no
    // release ask; the answer's compat_differ decides.
    let own = format!(
        "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tcompatObjectFormat = sha256\n{REMOTE}"
    );
    let files = config(&own);
    let (got, ns) = read_asking(&as_refs(&files), true, |_| Err(refused()));
    assert_eq!(got.unwrap_err(), Declined("PermissionError".into()));
    assert_eq!(ns, 1);
    let (got, ns) = read_asking(&as_refs(&files), true, |_| {
        let mut found = answered();
        found.compat_differ = Some(true);
        Ok(found)
    });
    assert_eq!(got.unwrap(), vec![cps("example.invalid/o/r")]);
    assert_eq!(ns, 1);
    let (got, _) = read_asking(&as_refs(&files), true, |_| Ok(answered()));
    assert_eq!(got.unwrap(), Vec::<Vec<u32>>::new());
}

#[test]
fn a_nul_in_home_that_realpath_meets_is_a_value_error() {
    // `os.path.realpath` raises ValueError on an embedded NUL; the reads
    // meet one only through a home the Rust inputs give.
    let own = format!("{REMOTE}[includeIf \"gitdir:~/x\"]\n\tpath = inc\n");
    let (fs, refs) = world(&[("/w/repo/.git/config", own.as_str())]);
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: Some(b"/w/ho\0me".to_vec()),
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
    let gd = cps("/w/repo/.git");
    let got = remotes_live(
        &fs,
        &refs,
        &given,
        &gd,
        &gd,
        &cps("/w/repo"),
        || Err(refused()),
        |_| Ok(Branch::Elsewhere),
    );
    assert_eq!(got.unwrap_err(), Declined("ValueError".into()));
}
