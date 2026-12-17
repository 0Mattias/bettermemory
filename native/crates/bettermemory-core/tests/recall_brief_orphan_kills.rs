//! Inputs a plausible wrong port of the orphan notice answers wrongly:
//! the cut at 200 code points and not 199, `(200 - 3) // 2` kept at each
//! end, the newest orphan named and not the first, the home matched only
//! up to a separator, the `~` kept inside the quotes (it is unsafe for
//! `shlex.quote`, so quoting is what keeps it from the shell), the empty
//! text's quote, `\w` read under `re.ASCII`, the home guard, the user
//! table asked only with `HOME` unset, and the Windows flavour's decline.

use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::recall_brief::orphan::{unsafe_for_shell, UNSAFE_PATTERN};
use bettermemory_core::recall_brief::{
    down_command, home_as_tilde, notice_path, shlex_quote, NoticeHost, NOTICE_PATH_CHARS,
};
use bettermemory_core::recall_prompt::PyException;

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn text(v: &[u32]) -> String {
    v.iter()
        .map(|&c| char::from_u32(c).expect("a scalar"))
        .collect()
}

const RE_ASCII: u32 = 256;
const RE_UNICODE: u32 = 32;

#[test]
fn the_cut_starts_past_two_hundred_code_points() {
    assert_eq!(NOTICE_PATH_CHARS, 200);
    let at = "~/".to_owned() + &"a".repeat(198);
    assert_eq!(text(&notice_path(&cps(&at))), at, "200 is kept whole");
    let past = "~/".to_owned() + &"a".repeat(199);
    let cut = notice_path(&cps(&past));
    assert_eq!(cut.len(), 199);
    assert_ne!(text(&cut), past);
}

#[test]
fn the_cut_keeps_ninety_eight_code_points_of_each_end() {
    let path: String = (0..250u32)
        .map(|i| char::from_u32(0x4E00 + i).expect("a letter"))
        .collect();
    let cut = notice_path(&cps(&path));
    let all = cps(&path);
    assert_eq!(&cut[..98], &all[..98]);
    assert_eq!(&cut[98..101], &cps("...")[..]);
    assert_eq!(&cut[101..], &all[250 - 98..]);
}

#[test]
fn the_home_matches_only_up_to_a_separator() {
    let tilde = |shown: &str, home: &str| text(&home_as_tilde(&cps(shown), &cps(home)));
    assert_eq!(tilde("/h/user/s", "/h/u"), "/h/user/s");
    assert_eq!(tilde("/h/u/s", "/h/u"), "~/s");
    assert_eq!(tilde("/h/u", "/h/u"), "~");
    assert_eq!(tilde("/h/u/s", "/h/u/"), "~/s");
    assert_eq!(tilde("/h/us", "/h/u/"), "/h/us");
    // The guard: the root and the empty text leave the path as it is.
    assert_eq!(tilde("/h/u/s", "/"), "/h/u/s");
    assert_eq!(tilde("/h/u/s", ""), "/h/u/s");
    // D2: a home of slashes only is guarded as `/` is (the reference
    // answers `~/h/u/s`, every absolute path under it).
    assert_eq!(tilde("/h/u/s", "//"), "/h/u/s");
    assert_eq!(tilde("/h/u/s", "///"), "/h/u/s");
}

#[test]
fn the_tilde_stays_inside_the_quotes() {
    assert!(unsafe_for_shell(&cps("~")));
    assert_eq!(
        text(&down_command(&cps("~/s"))),
        "BETTERMEMORY_DIR='~/s' bettermemory down"
    );
    assert_eq!(
        text(&down_command(&cps("~"))),
        "BETTERMEMORY_DIR='~' bettermemory down"
    );
    assert_eq!(
        text(&down_command(&cps("/a/s"))),
        "BETTERMEMORY_DIR=/a/s bettermemory down"
    );
}

#[test]
fn the_empty_text_and_quotes_are_quoted() {
    assert_eq!(text(&shlex_quote(&[])), "''");
    assert_eq!(text(&shlex_quote(&cps("'"))), "''\"'\"''");
    assert_eq!(text(&shlex_quote(&cps("it's"))), "'it'\"'\"'s'");
}

/// `\w` under `re.ASCII`: a letter or a digit past ASCII is unsafe.
#[test]
fn word_characters_are_read_under_ascii() {
    for s in ["\u{e9}", "\u{660}", "\u{17f}", "\u{212a}", "\u{ff3f}"] {
        assert!(unsafe_for_shell(&cps(s)), "{s:?}");
    }
    for s in [
        "a", "Z", "0", "_", "@", "%", "+", "=", ":", ",", ".", "/", "-",
    ] {
        assert!(!unsafe_for_shell(&cps(s)), "{s:?}");
    }
}

/// The engine refuses `re.ASCII` by name, which is why `_find_unsafe` is
/// matched by hand; on ASCII the engine built under UNICODE, where the
/// flag changes nothing, agrees with the hand matcher code point by code
/// point, and past ASCII it reads the Unicode `\w` the flag rules out.
#[test]
fn the_hand_matcher_agrees_with_the_engine_on_ascii() {
    assert!(Regex::new_str(UNSAFE_PATTERN, RE_ASCII).is_err());
    let engine = Regex::new_str(UNSAFE_PATTERN, RE_UNICODE).expect("the pattern under UNICODE");
    for c in 0..0x80u32 {
        let found = engine.search(&[c][..], 0, isize::MAX).expect("a search");
        assert_eq!(found.is_some(), unsafe_for_shell(&[c]), "U+{c:04X}");
    }
    let found = engine
        .search(&cps("\u{e9}")[..], 0, isize::MAX)
        .expect("a search");
    assert!(found.is_none() && unsafe_for_shell(&cps("\u{e9}")));
}

fn host_home(
    home: Option<&str>,
    own: Option<&str>,
    flavour: Flavour,
) -> (Result<String, PyException>, usize) {
    let fs = MemFs::new(flavour);
    let home = home.map(cps);
    let own = own.map(cps);
    let mut asked = 0;
    let mut own_home = || {
        asked += 1;
        own.clone()
    };
    let mut host = NoticeHost {
        fs: &fs,
        flavour,
        cwd: b"/",
        home: home.as_deref(),
        own_home: &mut own_home,
    };
    let got = host.path_home().map(|h| text(&h));
    (got, asked)
}

#[test]
fn the_user_table_is_asked_only_without_home() {
    assert_eq!(
        host_home(Some("/h"), Some("/x"), Flavour::Posix),
        (Ok("/h".into()), 0)
    );
    assert_eq!(
        host_home(None, Some("/x//"), Flavour::Posix),
        (Ok("/x".into()), 1)
    );
    assert_eq!(
        host_home(Some(""), None, Flavour::Posix),
        (Ok("/".into()), 0)
    );
    assert_eq!(
        host_home(Some("/a//b/./"), None, Flavour::Posix),
        (Ok("/a/b".into()), 0)
    );
    let (none, asked) = host_home(None, None, Flavour::Posix);
    assert_eq!(asked, 1);
    assert_eq!(none.map_err(|e| e.class), Err("RuntimeError".into()));
}

#[test]
fn the_windows_flavour_declines() {
    let (got, _) = host_home(Some("C:\\h"), None, Flavour::Windows);
    assert_eq!(got.map_err(|e| e.class), Err("NotPorted".into()));
}

/// The newest orphan by `orphan_order` is named, not the first made nor
/// the first listed, and one missing on disk is passed over.
#[cfg(unix)]
#[test]
fn the_newest_orphan_on_disk_is_named() {
    use bettermemory_core::fsdata::StdFs;
    use bettermemory_core::recall_brief::orphan_notice;
    let base = std::env::temp_dir().join(format!("bm-orphan-kills-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("a folder");
    let base = std::fs::canonicalize(&base).expect("resolved");
    let store = base.join("memory.sqlite");
    let names = [
        "memory.sqlite.orphaned-20260101T000000Z-2.sqlite",
        "memory.sqlite.orphaned-20250101T000000Z.sqlite",
        "memory.sqlite.orphaned-20260101T000000Z.sqlite",
        "memory.sqlite.orphaned-20270101T000000Z.sqlite",
    ];
    for name in &names[..3] {
        std::fs::write(base.join(name), b"").expect("an orphan");
    }
    let conn = rusqlite::Connection::open(&store).expect("a store");
    conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)")
        .expect("meta");
    let listed = format!(
        "[\"{}\", \"{}\", \"{}\", \"{}\"]",
        names[3], names[0], names[1], names[2]
    );
    conn.execute(
        "INSERT INTO meta VALUES ('created_after_orphans', ?)",
        [listed],
    )
    .expect("the names");
    let home = cps("/");
    let mut own_home = || None;
    let cwd = base.to_str().expect("UTF-8").as_bytes().to_vec();
    let mut host = NoticeHost {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: &cwd,
        home: Some(&home),
        own_home: &mut own_home,
    };
    let notice = text(&orphan_notice(&conn, &store, &mut host).expect("a notice"));
    // D1: with no home at all the alarm still shows, the path as it is
    // (the reference raises RuntimeError from `Path.home`).
    let mut no_home = || None;
    let mut homeless = NoticeHost {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: &cwd,
        home: None,
        own_home: &mut no_home,
    };
    let without = orphan_notice(&conn, &store, &mut homeless).map(|n| text(&n));
    drop(conn);
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(without.ok().as_deref(), Some(notice.as_str()));
    assert!(
        notice.contains(&format!("saved beside it as {}. ", names[0])),
        "{notice}"
    );
}
