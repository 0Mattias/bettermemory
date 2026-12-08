//! Hostile input to `daemon_state`: very long and odd store paths, wide
//! folders, large and deeply nested state files, integer bounds. Nothing
//! panics, in debug or release, and the walk grows with the folder
//! linearly.

mod timing;

use bettermemory_core::config::{Flavour as ConfigFlavour, Locations, ManagedSource};
use bettermemory_core::daemon_state::{
    canonical_store_path, name_stem, read_state_file, remove_state, resolve_state_dir, Host,
    StateError, StateFs,
};
use bettermemory_core::fsdata::{Flavour, MemFs, Node, OsError, PyErr};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

fn host(fs: &MemFs) -> Host<'_, MemFs> {
    Host {
        fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    }
}

#[test]
fn odd_store_paths_answer_without_a_panic() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/a/b", Node::File(Vec::new()));
    fs.insert(b"/loop", Node::Link(b"/loop".to_vec()));
    let long_name = "n".repeat(10_000);
    let many = "/x".repeat(20_000);
    let inputs: Vec<Vec<u32>> = vec![
        Vec::new(),
        cps("."),
        cps(".."),
        cps("/../../.."),
        cps("////"),
        cps("/loop/x"),
        cps(&format!("/a/{long_name}")),
        cps(&many),
        vec![0],
        vec![0xDFFF],
        vec![0x10_FFFF, 0xDC80],
        (0..2_000)
            .map(|i| if i % 2 == 0 { 47 } else { 0xDC80 + (i % 128) })
            .collect(),
    ];
    for input in inputs {
        let answer = canonical_store_path(&host(&fs), &input);
        if let Ok(path) = answer {
            let _ = name_stem(&path);
        }
    }
}

#[test]
fn the_walk_grows_linearly_with_the_folder() {
    let build = |n: usize| {
        let mut fs = MemFs::new(Flavour::Posix);
        for i in 0..n {
            fs.insert(format!("/d/Entry{i}").as_bytes(), Node::File(Vec::new()));
        }
        fs
    };
    let (small, large) = (build(500), build(5_000));
    let run = |fs: &MemFs| {
        // `entry0` is not listed: the listing is searched, then `os.lstat`
        // finds nothing there on this case-sensitive volume.
        let got = canonical_store_path(&host(fs), &cps("/d/entry0")).unwrap();
        assert_eq!(got, cps("/d/entry0"));
    };
    timing::grows_within(
        "walk: 500 and 5,000 entries",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

struct One(Vec<u8>);

impl StateFs for One {
    type File = ();
    fn owner_only_dir(&mut self, _: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn open_new(&mut self, _: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn write_synced(&mut self, _: (), _: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn unlink(&mut self, _: &[u8]) -> Result<(), OsError> {
        Err(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn replace(&mut self, _: &[u8], _: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn read(&mut self, _: &[u8]) -> Result<Vec<u8>, OsError> {
        Ok(self.0.clone())
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _: f64) {}
}

#[test]
fn large_and_nested_state_files_answer_without_a_panic() {
    let fields = r#""port": 1, "token": "t", "version": 1, "store": 1, "started": 1"#;
    let cases: Vec<(Vec<u8>, bool)> = vec![
        (
            format!("{}{}", "[".repeat(1_000_000), "]".repeat(1_000_000)).into_bytes(),
            false,
        ),
        (
            format!("{}{}", "{\"a\":".repeat(200_000), "}".repeat(200_000)).into_bytes(),
            false,
        ),
        (
            format!(
                "{{\"pid\": 1, {fields}, \"x\": \"{}\"}}",
                "y".repeat(5_000_000)
            )
            .into_bytes(),
            true,
        ),
        (
            format!("{{\"pid\": -{}, {fields}}}", "9".repeat(4_300)).into_bytes(),
            true,
        ),
        (
            format!("{{\"pid\": {}, {fields}}}", "9".repeat(4_301)).into_bytes(),
            false,
        ),
        (vec![0xFF; 100_000], false),
        (b"{\"pid\": 1e999999999, \"port\": 1}".to_vec(), false),
    ];
    for (data, valid) in cases {
        let got = read_state_file(&mut One(data), &cps("/s"));
        match got {
            Ok(answer) => assert_eq!(answer.is_some(), valid),
            Err(error) => assert!(!valid && error == StateError::Recursion),
        }
    }
}

#[test]
fn pid_bounds_answer_without_a_panic() {
    let fs = MemFs::new(Flavour::Posix);
    let fields = r#""port": 1, "token": "t", "version": 1, "store": 1, "started": 1"#;
    for (text, pid, gone) in [
        ("9223372036854775807", i64::MAX, true),
        ("-9223372036854775808", i64::MIN, true),
        ("9223372036854775808", i64::MIN, false),
        ("-9223372036854775809", i64::MAX, false),
    ] {
        let mut sfs = One(format!("{{\"pid\": {text}, {fields}}}").into_bytes());
        // The removal reaches the unlink (answered missing) only where the
        // pids are equal; either way nothing raises.
        assert_eq!(
            remove_state(&host(&fs), &mut sfs, &cps("/st"), &cps("/"), Some(pid)),
            Ok(())
        );
        let read = read_state_file(&mut sfs, &cps("/st/x")).unwrap();
        let Some(PyValue::Dict(items)) = &read else {
            panic!("valid")
        };
        let same = items[0].1 == PyValue::Int(pid.to_string());
        assert_eq!(same, gone, "{text}");
    }
}

#[test]
fn long_state_folders_answer_without_a_panic() {
    let locations = Locations {
        user_config: String::new(),
        managed: ManagedSource::File(String::new()),
        default_keys_dir: String::new(),
        default_state_dir: "/s".to_owned(),
        system_dirs: Vec::new(),
        flavour: ConfigFlavour::Posix,
    };
    let mut lookup = |_: &[u32]| UserHome::Found(cps(&"/h".repeat(10_000)));
    for value in [
        format!("~{}", "/".repeat(1_000_000)),
        format!("~{}", "u".repeat(1_000_000)),
        "./".repeat(500_000),
        "\u{0}~".to_owned(),
    ] {
        let got = resolve_state_dir(Some(&cps(&value)), &locations, Some(&cps("/")), &mut lookup);
        assert!(got.is_ok(), "{}", &value[..10]);
    }
}
