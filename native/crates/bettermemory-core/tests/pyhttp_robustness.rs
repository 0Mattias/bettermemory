//! Hostile replies to `pyhttp`: very large bodies and header blocks, a
//! million chunks, endless interim replies and trailers, integer bounds,
//! and a listener that trickles: no panic, memory that follows what
//! arrives, time linear in the reply, each wait bounded by the timeout
//! and the whole reply not (as the reference's).

mod timing;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bettermemory_core::pyhttp::response::Left;
use bettermemory_core::pyhttp::{Connection, Error, Socket, StdSocket};

/// The most bytes of `repeat` an endless reply may be read for: every
/// bound under test stops far below it, and a reader that does not stop
/// fails here at once instead of hanging.
const ENDLESS_BUDGET: usize = 16 << 20;

/// A socket serving `data` and then, where `repeat` is set, that text for
/// ever (up to [`ENDLESS_BUDGET`] bytes, past which the test fails).
struct Endless<'a> {
    data: &'a [u8],
    at: usize,
    repeat: &'a [u8],
    repeated: usize,
}

impl Socket for Endless<'_> {
    fn connect(&mut self, _: &str, _: &str, _: Option<Duration>) -> Result<(), Error> {
        Ok(())
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.at == self.data.len() && !self.repeat.is_empty() {
            self.data = self.repeat;
            self.at = 0;
            self.repeated += self.repeat.len();
            assert!(
                self.repeated <= ENDLESS_BUDGET,
                "read {} bytes of an endless reply: a bound did not stop it",
                self.repeated
            );
        }
        let n = (self.data.len() - self.at).min(buf.len());
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
    fn sendall(&mut self, _: &[u8]) -> Result<(), Error> {
        Ok(())
    }
    fn set_timeout(&mut self, _: Option<Duration>) -> Result<(), Error> {
        Ok(())
    }
}

fn reply(data: &[u8], repeat: &[u8]) -> Result<(u16, Vec<u8>), Error> {
    let mut c = Connection::new(
        Endless {
            data,
            at: 0,
            repeat,
            repeated: 0,
        },
        "127.0.0.1",
        Some(7397),
        None,
    )?;
    c.request("GET", "/", &[], None)?;
    let mut r = c.getresponse()?;
    let status = r.status;
    Ok((status, r.read(None)?))
}

fn sized(n: usize) -> Vec<u8> {
    let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n\r\n").into_bytes();
    r.resize(r.len() + n, b'b');
    r
}

fn chunks(n: usize) -> Vec<u8> {
    let mut r = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    r.extend(b"1\r\nx\r\n".repeat(n));
    r.extend(b"0\r\n\r\n");
    r
}

#[test]
fn a_64_mb_body_is_read_whole_in_linear_time() {
    let (_, body) = reply(&sized(64 << 20), b"").unwrap();
    assert_eq!(body.len(), 64 << 20);
    let (small, large) = (sized(4 << 20), sized(40 << 20));
    timing::grows_within(
        "pyhttp Content-Length body",
        timing::TENFOLD,
        &mut || timing::once(|| reply(&small, b"")),
        &mut || timing::once(|| reply(&large, b"")),
    );
}

#[test]
fn a_length_no_stream_reaches_allocates_only_what_arrives() {
    for len in [
        "18446744073709551615",
        "99999999999999999999999999999999999999999",
    ] {
        let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n").into_bytes();
        r.extend(b"hello");
        let got = reply(&r, b"");
        let Err(Error::IncompleteRead(partial, Some(missing))) = got else {
            panic!("{got:?}")
        };
        assert_eq!(partial, b"hello");
        assert_eq!(missing.len(), len.len());
        assert!(missing.ends_with('0') || missing.ends_with('4'));
    }
}

#[test]
fn a_million_one_byte_chunks_in_linear_time() {
    let (_, body) = reply(&chunks(1_000_000), b"").unwrap();
    assert_eq!(body.len(), 1_000_000);
    let (small, large) = (chunks(50_000), chunks(500_000));
    timing::grows_within(
        "pyhttp chunks",
        timing::TENFOLD,
        &mut || timing::once(|| reply(&small, b"")),
        &mut || timing::once(|| reply(&large, b"")),
    );
}

fn header_block(n: usize, colon: bool) -> Vec<u8> {
    let mut r = b"HTTP/1.1 200 OK\r\n".to_vec();
    let mut line = vec![b'x'; 65533];
    if colon {
        line[1] = b':';
    }
    for _ in 0..n {
        r.extend(&line);
        r.extend(b"\r\n");
    }
    r.extend(b"Content-Length: 2\r\n\r\nok");
    r
}

#[test]
fn a_hundred_header_lines_of_65_535_bytes() {
    // 98 lines, the length and the blank line: read; one more is refused.
    assert_eq!(
        reply(&header_block(98, true), b"").unwrap(),
        (200, b"ok".to_vec())
    );
    let refused = reply(&header_block(99, true), b"");
    assert_eq!(
        refused,
        Err(Error::Http("got more than 100 headers".into()))
    );
    // Lines with no colon: `headerRE.match` runs over each to its end and
    // fails; the block ends at the first, the length unread, and the body
    // runs to the end of the stream.
    assert_eq!(
        reply(&header_block(98, false), b"").unwrap(),
        (200, b"ok".to_vec())
    );
    let (small, large) = (header_block(9, true), header_block(90, true));
    timing::grows_within(
        "pyhttp header block",
        timing::TENFOLD,
        &mut || timing::once(|| reply(&small, b"")),
        &mut || timing::once(|| reply(&large, b"")),
    );
}

#[test]
fn endless_interim_replies_and_trailers_end() {
    let cont = b"HTTP/1.1 100 Continue\r\n\r\n";
    let got = reply(b"", cont);
    assert_eq!(
        got,
        Err(Error::Http("got more than 1000 interim responses".into()))
    );
    let start = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n".to_vec();
    assert_eq!(
        reply(&start, b"T: 1\r\n"),
        Err(Error::Http("got more than 1000 trailers".into()))
    );
    // An endless body is read for as long as it lasts in the reference:
    // here a body line that never ends is refused at 65,536 bytes.
    let start = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    assert_eq!(reply(&start, b"0"), Err(Error::LineTooLong("chunk size")));
}

#[test]
fn integer_bounds() {
    let size = |s: &str| {
        let r = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{s}\r\nhello");
        reply(r.as_bytes(), b"")
    };
    assert_eq!(
        size(&"f".repeat(40)),
        Err(Error::IncompleteRead(Vec::new(), None))
    );
    assert_eq!(
        size(&format!("-{}", "f".repeat(40))).map_err(|e| e.class().to_owned()),
        Err("ValueError".into())
    );
    let digits = |n: usize| {
        let r = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\nok",
            "9".repeat(n)
        );
        let sock = Endless {
            data: r.as_bytes(),
            at: 0,
            repeat: b"",
            repeated: 0,
        };
        let mut c = Connection::new(sock, "h", None, None).unwrap();
        c.request("GET", "/", &[], None).unwrap();
        let length = c.getresponse().unwrap().length.clone();
        length
    };
    assert!(matches!(digits(4300), Some(Left::Past(t, 0)) if t.len() == 4300));
    assert_eq!(digits(4301), None);
    for port in [i128::MIN, -1, 0, 65535, 65536, i128::MAX] {
        let c = Connection::new(StdSocket::default(), "127.0.0.1", Some(port), None).unwrap();
        assert_eq!(c.port, port.to_string());
    }
    // A port outside 0-65535 is refused before any connection on every
    // system (D3). The reference's answer is the C library's: gaierror on
    // macOS (seen under 3.13.13 and 3.14), a connection to the port modulo
    // 65,536 under glibc on Linux (from glibc's code, not seen here),
    // OverflowError past the C `long` under 3.11 (seen); on Windows it was
    // not seen.
    let mut c = Connection::new(StdSocket::default(), "127.0.0.1", Some(65536), None).unwrap();
    let refused = c
        .request("GET", "/", &[], None)
        .map_err(|e| e.class().to_owned());
    assert_eq!(refused, Err("gaierror".into()));
}

#[test]
fn a_slow_reader_bounds_the_whole_sendall_by_the_timeout() {
    // The peer takes 64 KB every 10 ms, so each write makes progress
    // within the timeout but the whole send needs seconds: CPython's
    // `sendall` (3.5 on) gives up at the timeout, counted over all writes.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let handle = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = vec![0u8; 64 << 10];
        let mut read = 0;
        // The reader stops once the send is over, not at the end of what
        // the sender's system still holds queued.
        while !stop.load(Ordering::SeqCst) {
            let Ok(n @ 1..) = s.read(&mut buf) else {
                break;
            };
            read += n;
            thread::sleep(Duration::from_millis(10));
        }
        read
    });
    let timeout = Duration::from_millis(300);
    let mut sock = StdSocket::default();
    sock.connect("127.0.0.1", &port.to_string(), Some(timeout))
        .unwrap();
    let body = vec![b'b'; 64 << 20];
    let mut queued = 0;
    // Winsock takes the whole of a non-blocking send while what it holds
    // is under SO_SNDBUF, however large the send, and CI's runners tune
    // SO_SNDBUF up as the queue grows: a sendall can queue 64 MiB at once
    // more than once before a write waits for the slow peer (as for the
    // reference, whose sendall is the same non-blocking loop). So on
    // Windows the sendall is repeated until one waits, and the bound seen
    // is the bound on that wait; elsewhere the first sendall waits.
    let tries = if cfg!(windows) { 16 } else { 1 };
    let mut got: Result<(), String> = Ok(());
    let mut took = Duration::ZERO;
    for _ in 0..tries {
        let started = Instant::now();
        got = sock.sendall(&body).map_err(|e| e.class().to_owned());
        took = started.elapsed();
        queued += body.len();
        if got.is_err() {
            break;
        }
    }
    done.store(true, Ordering::SeqCst);
    sock.close();
    let read = handle.join().unwrap();
    assert_eq!(got, Err("TimeoutError".into()), "after {took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(read < queued, "{read} of {queued}");
}

/// A listener that answers one byte at a time, `gap` apart.
fn trickle(reply: &'static [u8], gap: Duration) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = s.read(&mut buf);
        for b in reply {
            if s.write_all(&[*b]).is_err() {
                return;
            }
            thread::sleep(gap);
        }
        let _ = s.shutdown(Shutdown::Write);
        while matches!(s.read(&mut buf), Ok(n) if n > 0) {}
    });
    (port, handle)
}

#[test]
fn a_trickling_listener_is_read_past_the_timeout_and_a_stall_is_not() {
    let timeout = Duration::from_millis(200);
    let text: &'static [u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nslow";
    let (port, handle) = trickle(text, Duration::from_millis(20));
    let mut c = Connection::new(
        StdSocket::default(),
        "127.0.0.1",
        Some(i128::from(port)),
        Some(timeout),
    )
    .unwrap();
    c.request("GET", "/", &[], None).unwrap();
    let started = Instant::now();
    let body = c.getresponse().unwrap().read(None).unwrap();
    // Every byte inside the timeout; the whole reply well past it.
    assert_eq!(body, b"slow");
    assert!(started.elapsed() > timeout);
    drop(c);
    handle.join().unwrap();
    // A gap longer than the timeout ends the wait at about the timeout.
    let (port, handle) = trickle(b"HTTP/1.1 200 OK\r\n", Duration::from_millis(600));
    let mut c = Connection::new(
        StdSocket::default(),
        "127.0.0.1",
        Some(i128::from(port)),
        Some(timeout),
    )
    .unwrap();
    c.request("GET", "/", &[], None).unwrap();
    let started = Instant::now();
    let got = c.getresponse().err().map(|e| e.class().to_owned());
    assert_eq!(got.as_deref(), Some("TimeoutError"));
    assert!(started.elapsed() < Duration::from_millis(550));
    drop(c);
    handle.join().unwrap();
}
