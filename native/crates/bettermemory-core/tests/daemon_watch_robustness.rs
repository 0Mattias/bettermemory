//! The store watch over hostile input: paths of a megabyte, of many
//! `..`, holding bytes that are not UTF-8 or a NUL; file systems that
//! give no number or no identity; stop events waited on with timeouts
//! that are negative, NaN, infinite or past what a `Duration` holds; long
//! runs. None panics, and the path's work grows linearly.

mod common;
mod timing;

use std::sync::Arc;
use std::time::Duration;

use bettermemory_core::daemon_watch::{
    Declined, Identity, OnFs, StopFlag, StoreStat, StoreWatch, Ticker, Unstated,
};
use bettermemory_core::fsdata::{Flavour, MemFs, Node, PyErr, StdFs};

/// Every stat answers the same identity.
struct Same(Identity, usize);

impl StoreStat for Same {
    fn stat(&mut self, _: &[u8]) -> Result<Identity, Unstated> {
        self.1 += 1;
        Ok(self.0)
    }
}

/// Every stat fails with an OSError.
struct Failing;

impl StoreStat for Failing {
    fn stat(&mut self, _: &[u8]) -> Result<Identity, Unstated> {
        Err(Unstated::Failed(
            bettermemory_core::daemon_watch::StatFailure {
                class: PyErr::Os,
                text: vec![0xDC80, 0x41],
            },
        ))
    }
}

/// Never stops before `n` waits.
struct Count(usize);

impl Ticker for Count {
    fn wait(&mut self, _: f64) -> bool {
        if self.0 == 0 {
            return true;
        }
        self.0 -= 1;
        false
    }
}

#[test]
fn hostile_paths_are_made_absolute_without_a_panic() {
    let mut many = Vec::new();
    for _ in 0..100_000 {
        many.extend_from_slice(b"../a/./");
    }
    for path in [
        &b""[..],
        b"\x00",
        b"\xff\xfe/../\xc3",
        b"////",
        &many,
        &vec![b'/'; 1 << 20],
        &vec![b'a'; 1 << 20],
    ] {
        for cwd in [&b"/"[..], b"", b"relative", b"\xff"] {
            for flavour in [Flavour::Posix, Flavour::Windows] {
                let w: StoreWatch<()> = StoreWatch::new(flavour, path, cwd, 1.0);
                if flavour == Flavour::Windows {
                    assert_eq!(w.path(), path);
                }
            }
        }
    }
}

#[test]
fn a_path_not_utf8_is_logged_escaped() {
    let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, b"/s\xff.db", b"/", 1.0);
    let mut logs: Vec<Vec<u32>> = Vec::new();
    assert_eq!(w.start(false, &mut Failing, &mut logs, || ()), Ok(false));
    assert!(logs[0].contains(&0xDCFF), "{:?}", logs[0]);
    w.identity = Some((1, 1));
    assert_eq!(w.moved(&mut Failing, &mut logs), Ok(false));
    assert_eq!(logs.len(), 2);
}

#[test]
fn the_machine_file_system_answers_or_declines() {
    let fs = StdFs;
    let mut logs: Vec<Vec<u32>> = Vec::new();
    // A NUL in the path is ValueError, raised through.
    let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, b"/a\x00b", b"/", 1.0);
    assert_eq!(
        w.start(false, &mut OnFs(&fs), &mut logs, || ()),
        Err(Declined::Raised(PyErr::Value))
    );
    // A megabyte of path fails as the OS answers, logged.
    let long = [b"/".to_vec(), vec![b'a'; 1 << 20]].concat();
    let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, &long, b"/", 1.0);
    let r = w.start(false, &mut OnFs(&fs), &mut logs, || ());
    assert!(matches!(r, Ok(false) | Err(Declined::NotPorted)), "{r:?}");
}

#[test]
fn a_file_system_without_numbers_still_logs() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/f", Node::File(b"x".to_vec()));
    let mut logs: Vec<Vec<u32>> = Vec::new();
    let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, b"/f/s.db", b"/", 1.0);
    assert_eq!(w.start(false, &mut OnFs(&fs), &mut logs, || ()), Ok(false));
    assert_eq!(logs.len(), 1);
    let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, b"/f", b"/", 1.0);
    let r = w.start(false, &mut OnFs(&fs), &mut logs, || ());
    assert!(matches!(r, Ok(true) | Err(Declined::NotPorted)), "{r:?}");
}

#[test]
fn a_long_run_stats_once_a_tick() {
    let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, b"/s.db", b"/", 0.0);
    let mut stat = Same((1, 2), 0);
    let mut logs: Vec<Vec<u32>> = Vec::new();
    assert_eq!(w.start(false, &mut stat, &mut logs, || ()), Ok(true));
    let mut fired = false;
    w.run(&mut stat, &mut Count(200_000), &mut logs, || fired = true)
        .expect("ends");
    assert_eq!((stat.1, fired, logs.len()), (3 + 200_000, false, 0));
}

#[test]
fn the_stop_flag_takes_any_timeout() {
    let flag = StopFlag::new();
    for t in [0.0, -0.0, -1.0, f64::NAN, f64::NEG_INFINITY, 1e-12] {
        assert!(!flag.wait_for(t));
    }
    let took = timing::wall(|| flag.wait_for(0.05));
    assert!(took >= Duration::from_millis(40), "{took:?}");
    let flag = Arc::new(StopFlag::new());
    for t in [f64::INFINITY, 1e300, f64::MAX, 30.0] {
        let other = Arc::clone(&flag);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.set();
        });
        assert!(flag.wait_for(t));
        setter.join().expect("joined");
    }
    assert!(flag.is_set());
    let mut ticker = &*flag;
    assert!(ticker.wait(f64::NAN));
}

#[test]
fn the_path_grows_linearly() {
    let run = |n: usize| {
        let path = b"a/../".repeat(n);
        let mut stat = Same((1, 2), 0);
        timing::once(|| {
            let mut w: StoreWatch<()> = StoreWatch::new(Flavour::Posix, &path, b"/w", 1.0);
            let mut logs: Vec<Vec<u32>> = Vec::new();
            let r = w.start(false, &mut stat, &mut logs, || ());
            (r, w.moved(&mut stat, &mut logs))
        })
    };
    timing::grows_within(
        "a watch over 20,000 and 200,000 parts",
        timing::TENFOLD,
        &mut || run(20_000),
        &mut || run(200_000),
    );
}
