//! Hostile input to the pin record's write side: paths of a megabyte and
//! of every byte, a folder spelled with a hundred thousand parts, a NUL,
//! integer bounds, a name over a file past the read bound and over a
//! record nested past the decoder's limit. No panic; a body in time
//! linear in the input, the walk of a folder's parents in the time the
//! reference's walk takes (a stat of each parent).

mod timing;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitdir_pin::{body, name, pins_dir, writable};
use bettermemory_core::gitfile_rule::gitdir::Ctx;

#[test]
fn every_byte_and_a_megabyte_make_ascii_bodies() {
    let every: Vec<u8> = (0..=255u8).collect();
    let got = body(&every, &every);
    assert!(got.is_ascii());
    assert!(got.ends_with(b"\"}\n"));
    let big = vec![0xffu8; 1 << 20];
    let got = body(&big, b"/t");
    // Each byte past ASCII is a lone surrogate, `\udcff`: six bytes.
    assert!(got.len() > 6 << 20);
    timing::grows_within(
        "body: 100,000 and 1,000,000 bytes",
        timing::TENFOLD,
        &mut || timing::once(|| body(&vec![0xe9u8; 100_000], b"/t")),
        &mut || timing::once(|| body(&vec![0xe9u8; 1_000_000], b"/t")),
    );
}

#[test]
fn integer_bounds_name_files() {
    for (dev, ino) in [(0, 0), (u64::MAX, u64::MAX), (u64::MAX, 0), (0, u64::MAX)] {
        let n = name(dev, ino);
        assert_eq!(n.len(), 37);
        assert!(n.ends_with(".json"));
    }
}

#[test]
fn a_folder_of_many_parts_is_walked_as_the_reference_walks_it() {
    let parts = |n: usize| -> Vec<u8> {
        let mut out = b"/s".to_vec();
        for _ in 0..n {
            out.extend_from_slice(b"//./d");
        }
        out
    };
    let spelled = pins_dir(&parts(100_000));
    assert_eq!(spelled.len(), 2 + 2 * 100_000 + 12);
    // Nothing below `/s` exists: the walk stops there, the first folder
    // that does, after one stat per part.
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/s", Node::Dir);
    fs.path_max = usize::MAX;
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let small = parts(200);
    let large = parts(2_000);
    assert_eq!(writable(&ctx, Some(&large)), Ok(true));
    timing::grows_within(
        "writable: 200 and 2,000 parts",
        // One stat of each candidate's path: quadratic in the parts, as
        // the reference's walk of `Path.parents` is.
        timing::TENFOLD * 10,
        &mut || timing::once(|| writable(&ctx, Some(&small))),
        &mut || timing::once(|| writable(&ctx, Some(&large))),
    );
}

#[test]
fn a_nul_in_the_state_directory_is_no_panic() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/s", Node::Dir);
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    // `/s/a\0b/gitdir-pins` and `/s/a\0b` raise ValueError at the stat,
    // which reads as absent; `/s` answers.
    assert_eq!(writable(&ctx, Some(b"/s/a\0b")), Ok(true));
}

#[cfg(unix)]
mod disk {
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::gitdir_pin::{name, put};
    use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("bm-pin-robust-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("g")).expect("scratch");
        root.canonicalize().expect("scratch")
    }

    fn target(root: &std::path::Path) -> std::path::PathBuf {
        let meta = std::fs::metadata(root.join("g")).expect("git dir");
        root.join("state/gitdir-pins")
            .join(name(meta.dev(), meta.ino()))
    }

    fn run(root: &std::path::Path, git: &[u8], tree: &[u8]) -> Result<bool, Failure> {
        let cwd = root.as_os_str().as_bytes();
        let ctx = Ctx {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd,
        };
        let state = root.join("state");
        put(
            &ctx,
            Some(state.as_os_str().as_bytes()),
            git,
            tree,
            None,
            &mut || [7; 6],
        )
    }

    #[test]
    fn a_file_past_the_read_bound_is_replaced() {
        let root = scratch("bound");
        std::fs::create_dir_all(root.join("state/gitdir-pins")).expect("dir");
        let mut big = br#"{"format": 1, "git_dir": "/g", "tree": "/t", "pad": ""#.to_vec();
        big.extend(vec![b'x'; 1 << 20]);
        big.extend_from_slice(b"\"}");
        std::fs::write(target(&root), &big).expect("big");
        let git = root.join("g");
        assert_eq!(run(&root, git.as_os_str().as_bytes(), b"/t"), Ok(true));
        assert!(std::fs::metadata(target(&root)).unwrap().len() < 1000);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_record_nested_past_the_decoder_raises_as_3_13_does() {
        let root = scratch("nested");
        std::fs::create_dir_all(root.join("state/gitdir-pins")).expect("dir");
        std::fs::write(target(&root), vec![b'['; 60_000]).expect("nested");
        let git = root.join("g");
        let got = run(&root, git.as_os_str().as_bytes(), b"/t");
        assert_eq!(got, Err(Failure::Raised("RecursionError")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_past_the_system_s_bounds_answer_false() {
        let root = scratch("long");
        let git = root.join("g");
        let mut long = root.as_os_str().as_bytes().to_vec();
        long.extend(std::iter::repeat_n(b"/x".as_slice(), 5_000).flatten());
        assert_eq!(run(&root, &long, b"/t"), Ok(false));
        let with_nul = b"/g\0h";
        assert_eq!(run(&root, with_nul, b"/t"), Ok(false));
        // A tree of a megabyte is only data.
        let tree = vec![b'/'; 1 << 20];
        assert_eq!(run(&root, git.as_os_str().as_bytes(), &tree), Ok(true));
        let _ = std::fs::remove_dir_all(&root);
    }
}
