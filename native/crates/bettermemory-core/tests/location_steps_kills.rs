//! Cases a plausible wrong `location::steps` fails: the peel's strip, its
//! depth and the tag test, a reader's fault and discovery's raises as the
//! capture meets them, the object reads' reader per directory and their
//! names, and (on POSIX) the live capture's own reads: HEAD read as git
//! reads it, a text spelled otherwise than its bytes, the config files
//! carried from the remotes read, a relative cwd, a reader opened anew
//! for each commit read, the ticks' value and the steps a realpath'd
//! capture does not reach (a lone surrogate, a NUL).

mod location_steps_support;

use bettermemory_core::fsdata::{Flavour, MemFs, Node, PyErr};
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::gitobjects::files::reader::Fault;
use bettermemory_core::gitobjects::files::{ObjectReader, Stop};
use bettermemory_core::gitobjects::Raised as ObjectRaised;
use bettermemory_core::location::capture::{Declined, Discovery, ObjectReads};
use bettermemory_core::location::steps::{discovery_of, fault_text, peel, LiveObjects};
use bettermemory_core::location_discovery::{Dies, Raised, DISCOVERY_DIES};

const FACTS: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

/// A zlib stream of one stored block.
fn stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01, 1];
    let n = data.len() as u16;
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(!n).to_le_bytes());
    out.extend_from_slice(data);
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// A loose object's file: its header and body as a zlib stream.
fn loose(kind: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!("{kind} {}\0", body.len()).into_bytes();
    raw.extend_from_slice(body);
    stored(&raw)
}

/// Loose objects named as given (the reader does not check a name
/// against its content), under the common directory `dir`.
fn store_in(fs: &mut MemFs, dir: &str, objects: &[(&str, &str, &[u8])]) {
    fs.insert(format!("{dir}/objects/pack").as_bytes(), Node::Dir);
    for (name, kind, body) in objects {
        let path = format!("{dir}/objects/{}/{}", &name[..2], &name[2..]);
        fs.insert(path.as_bytes(), Node::File(loose(kind, body)));
    }
}

fn store(objects: &[(&str, &str, &[u8])]) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    store_in(&mut fs, "/m/g", objects);
    fs
}

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// A commit body whose tree is `tree`.
fn commit_of(tree: &str) -> Vec<u8> {
    format!("tree {tree}\n\nm\n").into_bytes()
}

/// A tree body of one file entry named `file`.
fn tree_of(file: &str) -> Vec<u8> {
    let mut body = format!("100644 {file}\0").into_bytes();
    body.extend_from_slice(&[0xAB; 20]);
    body
}

fn peeled(objects: &[(&str, &str, &[u8])], target: &str) -> Option<String> {
    let fs = store(objects);
    let mut reader = ObjectReader::new(&fs, Flavour::Posix, b"/", FACTS, b"/m/g");
    peel(&mut reader, target).unwrap()
}

fn name(c: char) -> String {
    std::iter::repeat_n(c, 40).collect()
}

fn tag_of(target: &str, tail: &str) -> Vec<u8> {
    format!("object {target}{tail}\ntype commit\n").into_bytes()
}

#[test]
fn the_peel_strips_what_bytes_strip_strips_and_no_more() {
    let (c, t) = (name('a'), name('b'));
    for (tail, want) in [
        (" \t\x0b\x0c\r", true),
        ("\x1c", false),
        ("\x1f", false),
        ("\u{a0}", false),
    ] {
        let tag = tag_of(&c, tail);
        let objects: [(&str, &str, &[u8]); 2] = [(&c, "commit", b"x"), (&t, "tag", &tag)];
        let got = peeled(&objects, &t);
        assert_eq!(got.is_some(), want, "{tail:?}");
    }
}

#[test]
fn the_peel_reads_eight_objects_at_most() {
    let names: Vec<String> = (1..=10).map(|i| format!("{i:040}")).collect();
    let tags: Vec<Vec<u8>> = (1..10).map(|i| tag_of(&names[i - 1], "")).collect();
    for depth in 1..10 {
        let mut objects: Vec<(&str, &str, &[u8])> = vec![(&names[0], "commit", b"x")];
        for i in 1..=depth {
            objects.push((&names[i], "tag", &tags[i - 1]));
        }
        let got = peeled(&objects, &names[depth]);
        // `depth` tags and the commit take `depth + 1` reads.
        let want = (depth < 8).then(|| names[0].clone());
        assert_eq!(got, want, "{depth} tags");
    }
}

#[test]
fn only_a_tag_is_followed_and_only_to_a_full_lowercase_name() {
    let (c, t) = (name('a'), name('b'));
    let as_blob = tag_of(&c, "");
    let blob: [(&str, &str, &[u8]); 2] = [(&c, "commit", b"x"), (&t, "blob", &as_blob)];
    assert_eq!(peeled(&blob, &t), None);
    let upper = tag_of(&c.to_uppercase(), "");
    let up: [(&str, &str, &[u8]); 2] = [(&c, "commit", b"x"), (&t, "tag", &upper)];
    assert_eq!(peeled(&up, &t), None);
    let missing: [(&str, &str, &[u8]); 1] = [(&t, "tag", &as_blob)];
    assert_eq!(peeled(&missing, &t), None);
    let tree: [(&str, &str, &[u8]); 1] = [(&c, "tree", b"")];
    assert_eq!(peeled(&tree, &c), None);
}

#[test]
fn a_reader_fault_is_the_reference_class_and_text() {
    let nul = fault_text(Fault::Stop(Stop::Raised(PyErr::Value)));
    assert_eq!(
        nul,
        Declined("ValueError: lstat: embedded null character in path".into())
    );
    assert_eq!(
        fault_text(Fault::Stop(Stop::NotPorted)),
        Declined("NotPorted".into())
    );
    assert_eq!(fault_text(Fault::Key(5)), Declined("KeyError: 5".into()));
    let index = fault_text(Fault::Raised(ObjectRaised::IndexError));
    assert_eq!(index, Declined("IndexError: index out of range".into()));
}

#[test]
fn discovery_raises_as_the_capture_catches_it() {
    let dies = discovery_of(Err(Raised::Dies(Dies::Discovery)));
    let text: Vec<u32> = DISCOVERY_DIES.iter().map(|&b| u32::from(b)).collect();
    assert_eq!(dies, Ok(Discovery::Dies(text)));
    // A format git dies on is the repository-format clause, its bytes
    // read as `os.fsdecode` reads them.
    let format = discovery_of(Err(Raised::Dies(Dies::Git(b"a\xff".to_vec()))));
    assert_eq!(format, Ok(Discovery::Format(vec![0x61, 0xDCFF])));
    for (failure, why) in [
        // The class without its message is no raise of the reference's.
        (Failure::Value, "NotPorted: ValueError without its message"),
        (
            Failure::Raised("RecursionError"),
            "NotPorted: RecursionError without its message",
        ),
        (Failure::Unsettled, "_Unsettled"),
        (Failure::NotPorted, "NotPorted"),
    ] {
        let got = discovery_of(Err(Raised::Failure(failure)));
        assert_eq!(got, Err(Declined(why.into())));
    }
    assert_eq!(discovery_of(Ok(None)), Ok(Discovery::Found(None)));
}

#[test]
fn each_directory_is_read_by_its_own_reader() {
    let (x, t, u) = (name('c'), name('d'), name('e'));
    let mut fs = MemFs::new(Flavour::Posix);
    let commit = commit_of(&t);
    store_in(&mut fs, "/a", &[(&x, "commit", &commit)]);
    let tree = tree_of("f");
    store_in(&mut fs, "/b", &[(&u, "tree", &tree)]);
    let mut reads = LiveObjects::new(&fs, Flavour::Posix, b"/", FACTS);
    assert_eq!(reads.commit(&cps("/a"), &cps(&x)), Ok(Some(cps(&t))));
    // The tree of another common directory is not read through the
    // reader the commit opened.
    let entries = reads.tree(&cps("/b"), &cps(&u)).unwrap().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(reads.tree(&cps("/a"), &cps(&u)), Ok(None));
    assert_eq!(reads.commit(&cps("/b"), &cps(&x)), Ok(None));
    assert_eq!(reads.commit(&cps("/a"), &cps(&x)), Ok(Some(cps(&t))));
}

#[test]
fn a_name_with_a_lone_surrogate_is_no_object() {
    let (x, t) = (name('c'), name('d'));
    let commit = commit_of(&t);
    let fs = store(&[(&x, "commit", &commit)]);
    let mut reads = LiveObjects::new(&fs, Flavour::Posix, b"/", FACTS);
    let common = cps("/m/g");
    assert_eq!(reads.commit(&common, &cps(&x)), Ok(Some(cps(&t))));
    // `_raw` answers None for a name that is not hex: 41 code points, or
    // 40 with a surrogate among them.
    let mut tail = cps(&x);
    tail.push(0xD800);
    assert_eq!(reads.commit(&common, &tail), Ok(None));
    let mut middle = cps(&x[..20]);
    middle.push(0xDC80);
    middle.extend(cps(&x[20..]));
    assert_eq!(reads.commit(&common, &middle), Ok(None));
    assert_eq!(reads.tree(&common, &tail), Ok(None));
}

#[cfg(unix)]
mod live {
    use super::location_steps_support::{
        build, capture, capture_in, capture_json, cps, stamps_platform, with_live, Labels, Scratch,
    };
    use super::{commit_of, loose, name, FACTS};
    use bettermemory_core::capture::{Stamp, State};
    use bettermemory_core::fsdata::{Flavour, Kind, StatResult, StdFs};
    use bettermemory_core::location::capture::{Declined, ObjectReads, Remotes, Steps};
    use bettermemory_core::location::steps::LiveObjects;
    use bettermemory_core::location_stamps::{device_name, Platform, MOUNTINFO};
    use serde_json::json;
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn repo() -> serde_json::Value {
        json!([
            ["d", "r/.git/objects/pack"],
            ["d", "r/.git/refs/heads"],
            ["t", "r/.git/HEAD", "ref: refs/heads/main\n"],
            ["t", "r/.git/config", "[core]\n"],
        ])
    }

    #[test]
    fn a_head_git_does_not_read_is_no_repository() {
        let top = Scratch::new("kill-head");
        let tree = json!([
            ["d", "x/.git/objects"],
            ["d", "x/.git/refs"],
            ["t", "x/.git/HEAD", "garbage\n"]
        ]);
        build(&top.0, &tree);
        let cwd = cps(&format!("{}/x", top.0.display()));
        let (got, asked) = capture(&top.0, &cwd, false, false, None);
        assert_eq!(got.unwrap().state, State::Outside);
        assert!(asked.is_empty());
    }

    #[test]
    fn a_repository_with_reftables_is_not_told_as_one_with_no_commit() {
        let top = Scratch::new("kill-reftable");
        build(&top.0, &repo());
        build(
            &top.0,
            &json!([["t", "r/.git/HEAD", "ref: refs/heads/.invalid\n"]]),
        );
        let cwd = cps(&format!("{}/r", top.0.display()));
        let (got, _) = capture(&top.0, &cwd, false, false, Some(Remotes::default()));
        let why = "NotPorted: git is asked for the refs of a reftable";
        assert_eq!(got, Err(Declined(why.into())));
    }

    #[test]
    fn a_cwd_spelled_otherwise_than_its_bytes_declines() {
        let top = Scratch::new("kill-spell");
        build(&top.0, &json!([["d", "\u{e9}"]]));
        let mut cwd = cps(&format!("{}/", top.0.display()));
        cwd.extend([0xDCC3, 0xDCA9]);
        let (got, _) = capture(&top.0, &cwd, false, false, None);
        assert_eq!(got, Err(Declined("NotPorted".into())));
    }

    #[test]
    fn the_config_files_come_from_the_remotes_read() {
        let top = Scratch::new("kill-files");
        build(&top.0, &repo());
        let files = vec![
            (b"/x/config".to_vec(), Some([1, 2, 3, 4, 5])),
            (b"/y".to_vec(), None),
        ];
        let remotes = Remotes {
            files: files.clone(),
            ..Remotes::default()
        };
        let cwd = cps(&format!("{}/r", top.0.display()));
        let (got, asked) = capture(&top.0, &cwd, false, false, Some(remotes));
        let got = got.unwrap();
        assert_eq!(got.config_files, files);
        let base = format!("{}/r", top.0.display());
        assert_eq!(
            asked,
            vec![(format!("{base}/.git"), format!("{base}/.git"), base)]
        );
    }

    #[test]
    fn no_token_is_written_where_the_policy_forbids() {
        let top = Scratch::new("kill-token");
        build(&top.0, &repo());
        let cwd = cps(&format!("{}/r", top.0.display()));
        let (got, _) = capture(&top.0, &cwd, false, false, Some(Remotes::default()));
        assert_eq!(got.unwrap().token_status, cps("skipped:policy"));
        assert!(!top.0.join("r/.git/info/bettermemory").exists());
        let (got, _) = capture(&top.0, &cwd, true, false, Some(Remotes::default()));
        assert_eq!(got.unwrap().token_status, cps("written"));
        assert!(top.0.join("r/.git/info/bettermemory").exists());
    }

    fn bytes(p: &Path) -> Vec<u8> {
        p.as_os_str().as_bytes().to_vec()
    }

    fn labelled(
        top: &Path,
        got: Result<bettermemory_core::capture::Capture, Declined>,
    ) -> serde_json::Value {
        let mut lab = Labels {
            base: top.to_str().unwrap().to_owned(),
            keys: HashMap::new(),
        };
        capture_json(&got.unwrap(), &mut lab)
    }

    #[test]
    fn a_relative_cwd_is_resolved_under_the_working_directory() {
        let top = Scratch::new("kill-relative");
        build(&top.0, &repo());
        build(&top.0, &json!([["d", "r/src"]]));
        let absolute = cps(&format!("{}/r/src", top.0.display()));
        let (want, _) = capture(&top.0, &absolute, false, false, Some(Remotes::default()));
        let want = labelled(&top.0, want);
        assert_eq!(want["cwd"], "@/r/src");
        // `os.path.realpath` of a relative cwd joins `os.getcwd()`, here
        // the working directory the steps are given.
        let remotes = Some(Remotes::default());
        let (got, _) = capture_in(&top.0, &bytes(&top.0), &cps("r/src"), false, false, remotes);
        assert_eq!(labelled(&top.0, got), want);
        let here = bytes(&top.0.join("r/src"));
        let (got, _) = capture_in(
            &top.0,
            &here,
            &cps("."),
            false,
            false,
            Some(Remotes::default()),
        );
        assert_eq!(labelled(&top.0, got), want);
    }

    /// A git directory's stat on `dev`, its times `mtime` and `ctime`.
    fn stat(dev: u64, mtime: i128, ctime: i128) -> StatResult {
        StatResult {
            kind: Kind::Directory,
            mode: Some(0o40755),
            ino: Some(7),
            dev: Some(dev),
            size: 64,
            mtime_ns: mtime,
            ctime_ns: Some(ctime),
            flags: 0,
            file_attributes: 0,
            reparse_tag: Some(0),
        }
    }

    fn stamp(numbers: [&str; 4]) -> Stamp {
        Stamp {
            name: cps("description"),
            numbers: numbers.map(str::to_owned),
        }
    }

    /// `capture_ticks` through the live steps, `location_stamps` reading
    /// `platform` and the mount table at `mountinfo`.
    fn ticks(
        platform: Platform,
        mountinfo: &[u8],
        st: &StatResult,
        born: bool,
        stamps: &[Stamp],
    ) -> Result<Option<bool>, Declined> {
        let top = Scratch::new("kill-ticks");
        let key = (cps("1"), cps("7"), born.then(|| cps("5")));
        let read = [Some(st.clone())];
        let (got, _) = with_live(
            &top.0,
            &bytes(&top.0),
            (platform, mountinfo),
            None,
            |live, _, _| live.capture_ticks(Some(st), Some(&key), &read, stamps),
        );
        got
    }

    #[test]
    fn the_ticks_read_each_stamp_times_and_the_key_birth() {
        let on = stat(0x32, 300, 400);
        // A stamp's numbers are (inode, mtime, ctime, size): its times are
        // the second and the third.
        let stamps = [stamp(["1", "100", "200", "4"])];
        let host = stamps_platform();
        assert_eq!(ticks(host, MOUNTINFO, &on, true, &stamps), Ok(Some(true)));
        let off = [stamp(["100", "101", "200", "4"])];
        assert_eq!(ticks(host, MOUNTINFO, &on, true, &off), Ok(Some(false)));
        let off = [stamp(["100", "100", "201", "400"])];
        assert_eq!(ticks(host, MOUNTINFO, &on, true, &off), Ok(Some(false)));
        // On Linux the mount table is read where the key holds no birth:
        // a drvfs device keeps ticks whatever its times.
        let top = Scratch::new("kill-mountinfo");
        let dev = device_name(Platform::Linux, 0x32).unwrap();
        let line = format!("36 25 {dev} / /mnt/c rw,noatime - 9p C:\\ rw,aname=drvfs;path=C:\\\n");
        let table = top.0.join("mountinfo");
        std::fs::write(&table, line).unwrap();
        let table = bytes(&table);
        let odd = stat(0x32, 301, 401);
        let stamps = [stamp(["1", "100", "200", "4"])];
        let linux = Platform::Linux;
        assert_eq!(ticks(linux, &table, &odd, true, &stamps), Ok(Some(false)));
        assert_eq!(ticks(linux, &table, &odd, false, &stamps), Ok(Some(true)));
    }

    #[test]
    fn the_steps_no_capture_reaches_answer_as_the_reference() {
        let top = Scratch::new("kill-direct");
        let (got, _) = with_live(
            &top.0,
            &bytes(&top.0),
            (stamps_platform(), MOUNTINFO),
            None,
            |live, _, _| {
                // `os.stat` of a text that does not encode raises a ValueError,
                // which `object_key` catches.
                let unencodable = live.object_key(&[0x2F, 0xD800], None);
                // `os.stat` of a NUL raises its ValueError out of the capture.
                let nul = live.stat(&cps("/x\u{0}y"));
                (unencodable, nul)
            },
        );
        assert_eq!(got.0, Ok(None));
        let text = "ValueError: stat: embedded null character in path";
        assert_eq!(got.1, Err(Declined(text.into())));
    }

    #[test]
    fn each_commit_read_opens_a_new_reader() {
        // `_file_tracked` makes an `ObjectReader` per call: alternates
        // written between two captures are read by the second.
        let top = Scratch::new("kill-reader");
        let (x, t) = (name('c'), name('d'));
        let file = |rel: &str, data: &[u8]| {
            let path = top.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        };
        std::fs::create_dir_all(top.0.join("g/objects/pack")).unwrap();
        std::fs::create_dir_all(top.0.join("o/objects/pack")).unwrap();
        let rel = format!("o/objects/{}/{}", &x[..2], &x[2..]);
        file(&rel, &loose("commit", &commit_of(&t)));
        let fs = StdFs;
        let here = bytes(&top.0);
        let mut reads = LiveObjects::new(&fs, Flavour::Posix, &here, FACTS);
        let common = cps(&format!("{}/g", top.0.display()));
        assert_eq!(reads.commit(&common, &cps(&x)), Ok(None));
        let other = format!("{}/o/objects\n", top.0.display());
        file("g/objects/info/alternates", other.as_bytes());
        assert_eq!(reads.commit(&common, &cps(&x)), Ok(Some(cps(&t))));
    }
}
