//! `daemon_serve` over hostile and huge input: hosts of a megabyte, ports
//! at every integer bound, a state file of long texts, a stop interrupted
//! a hundred thousand times, many listeners at once; none panics, and the
//! address check and the wait grow linearly.

mod common;
mod timing;

use std::net::{Ipv4Addr, SocketAddrV4};

use bettermemory_core::daemon_serve::{
    address_of, bind, stop_serving, write_daemon_state, BindError, Fault, Listen, Serving,
    StdListen, Stopping, KEYBOARD_INTERRUPT,
};
use bettermemory_core::daemon_state::Host;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, MemFs, OsError};
use bettermemory_core::unicode::cps;
use common::daemon_serve::MemState;

/// A [`Listen`] that looks nothing up and binds nothing.
struct Nowhere(usize);

impl Listen for Nowhere {
    type Socket = ();
    fn lookup(&mut self, _name: &str) -> Option<Ipv4Addr> {
        self.0 += 1;
        None
    }
    fn listen(&mut self, _addr: SocketAddrV4) -> Result<(), OsError> {
        Ok(())
    }
}

#[test]
fn hostile_hosts_answer_without_a_panic() {
    let hosts = [
        "1.2.3.4".repeat(150_000),
        "\0".repeat(1 << 20),
        format!("{}\0", "a".repeat(1 << 20)),
        "é".repeat(500_000),
        "255.255.255.256".to_string(),
        "1.2.3.4.5".to_string(),
        "-1.0.0.0".to_string(),
        " 127.0.0.1".to_string(),
        "<broadcast> ".to_string(),
    ];
    for host in &hosts {
        let mut l = Nowhere(0);
        let r = bind(&mut l, host, 7397);
        let expected = if host.contains('\0') {
            Err(BindError::Type)
        } else {
            Err(BindError::Gai)
        };
        assert_eq!(r, expected, "{}", &host[..host.len().min(20)]);
    }
}

#[test]
fn every_integer_bound_of_the_port() {
    for port in [
        i64::MIN,
        i64::from(i32::MIN) - 1,
        i64::from(i32::MIN),
        -1,
        65536,
        i64::from(i32::MAX),
        i64::from(i32::MAX) + 1,
        i64::MAX,
    ] {
        let mut l = Nowhere(0);
        assert_eq!(
            bind(&mut l, "127.0.0.1", port),
            Err(BindError::Overflow),
            "{port}"
        );
        // A port past a C `int` is refused before the name is looked up.
        let looked_up = i32::try_from(port).is_ok();
        let mut l = Nowhere(0);
        let expected = if looked_up {
            BindError::Gai
        } else {
            BindError::Overflow
        };
        assert_eq!(bind(&mut l, "x", port), Err(expected), "{port}");
        assert_eq!(l.0 > 0, looked_up, "{port}");
    }
    for port in [0, 1, 65535] {
        assert_eq!(bind(&mut Nowhere(0), "127.0.0.1", port), Ok(()));
    }
}

#[test]
fn the_address_check_grows_linearly() {
    let run = |n: usize| {
        let host = "1.".repeat(n);
        timing::once(|| address_of(&mut Nowhere(0), &host))
    };
    timing::grows_within(
        "the address of a 200 KB and a 2 MB host",
        timing::TENFOLD,
        &mut || run(100_000),
        &mut || run(1_000_000),
    );
}

#[test]
fn many_listeners_at_once_each_have_their_own_port() {
    let held: Vec<_> = (0..200)
        .map(|_| bind(&mut StdListen, "127.0.0.1", 0).expect("bound"))
        .collect();
    let mut ports: Vec<u16> = held
        .iter()
        .map(|l| l.local_addr().expect("address").port())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 200);
    // Each held port asked for again falls back to a fresh one.
    for &port in ports.iter().take(20) {
        let again = bind(&mut StdListen, "127.0.0.1", i64::from(port)).expect("bound");
        assert_ne!(again.local_addr().expect("address").port(), port);
    }
}

#[test]
fn long_texts_in_the_state_file() {
    let fs = MemFs::new(Flavour::Posix);
    let host = Host {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    };
    let started = DateTime::new(9999, 12, 31, 23, 59, 59, 999_999, Some(0)).expect("a time");
    let token = "f".repeat(1 << 20);
    let version = cps(&"\u{2028}\"\\".repeat(100_000));
    let store = cps(&format!("/nonexistent-bm-fixture/{}", "é".repeat(50_000)));
    let s = Serving {
        pid: u32::MAX,
        port: u16::MAX,
        token: &token,
        version: &version,
        store: &store,
        started: &started,
        host: &cps("127.0.0.1"),
    };
    let mut sfs = MemState::default();
    let r = write_daemon_state(&host, &mut sfs, &cps("/nonexistent-bm-fixture/state"), &s);
    let line = r.expect("written");
    assert_eq!(sfs.files.len(), 1);
    assert!(line.text.len() > store.len());
    let text = sfs.files.values().next().expect("a file");
    // `sort_keys`: the version is the last key.
    assert!(text.ends_with(b"\"}"));
}

/// A stop whose wait for the workers is interrupted `left` times.
struct Interrupted {
    left: usize,
}

impl Stopping for Interrupted {
    fn close_workers(&mut self) -> Result<(), Fault> {
        Err(Fault::Base(KEYBOARD_INTERRUPT.to_string()))
    }
    fn stop_watch(&mut self) -> Result<(), Fault> {
        Ok(())
    }
    fn settled(&self) -> bool {
        false
    }
    fn settle(&mut self) -> Result<(), Fault> {
        Err(Fault::Exception("x".repeat(1 << 16)))
    }
    fn finish_workers(&mut self) -> Result<(), Fault> {
        if self.left == 0 {
            return Ok(());
        }
        self.left -= 1;
        Err(Fault::Base(KEYBOARD_INTERRUPT.to_string()))
    }
    fn optimize_store(&mut self) -> Result<(), Fault> {
        Ok(())
    }
    fn close_store(&mut self) -> Result<(), Fault> {
        Ok(())
    }
    fn remove_state(&mut self) -> Result<(), Fault> {
        Ok(())
    }
    fn close_socket(&mut self) -> Result<(), Fault> {
        Ok(())
    }
}

#[test]
fn a_stop_interrupted_many_times_ends() {
    let store = cps(&"s".repeat(1 << 16));
    let mut stop = Interrupted { left: 100_000 };
    let mut log = Vec::new();
    assert_eq!(stop_serving(&mut stop, &store, &mut log), Ok(()));
    assert_eq!(log.len(), 2 + 100_000);
    let run = |n: usize| {
        timing::once(|| {
            let mut log = Vec::new();
            stop_serving(
                &mut Interrupted { left: n },
                b"s".map(u32::from).as_slice(),
                &mut log,
            )
        })
    };
    timing::grows_within(
        "a stop interrupted 10,000 and 100,000 times",
        timing::TENFOLD,
        &mut || run(10_000),
        &mut || run(100_000),
    );
}
