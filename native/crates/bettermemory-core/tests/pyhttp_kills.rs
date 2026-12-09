//! Inputs on which a plausible wrong reading of `http.client` answers
//! otherwise than `pyhttp` (and the reference, whose answer each test
//! states, read under CPython 3.13.13 by `gen_pyhttp`'s rows).

use std::time::{Duration, Instant};

use bettermemory_core::pyhttp::{Connection, Error, Response, Socket};

/// A socket serving `data` in pieces of `chunk` bytes, each `recv` after
/// `delay`, then the end of the stream (or `fail` once the data is out);
/// it records the timeouts it is given.
#[derive(Default)]
struct Script {
    data: Vec<u8>,
    at: usize,
    chunk: usize,
    delay: Duration,
    fail: Option<Error>,
    timeouts: Vec<Option<Duration>>,
    recvs: usize,
    sent: Vec<u8>,
}

impl Script {
    fn new(data: &[u8]) -> Script {
        Script {
            data: data.to_vec(),
            chunk: 8192,
            ..Script::default()
        }
    }
}

impl Socket for Script {
    fn connect(&mut self, _: &str, _: &str, timeout: Option<Duration>) -> Result<(), Error> {
        self.timeouts.push(timeout);
        Ok(())
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.recvs += 1;
        std::thread::sleep(self.delay);
        let n = (self.data.len() - self.at).min(buf.len()).min(self.chunk);
        if n == 0 {
            if let Some(e) = self.fail.clone() {
                return Err(e);
            }
        }
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
    fn sendall(&mut self, data: &[u8]) -> Result<(), Error> {
        self.sent.extend_from_slice(data);
        Ok(())
    }
    fn set_timeout(&mut self, timeout: Option<Duration>) -> Result<(), Error> {
        self.timeouts.push(timeout);
        Ok(())
    }
}

fn conn(sock: Script) -> Connection<Script> {
    let mut c = Connection::new(
        sock,
        "127.0.0.1",
        Some(7397),
        Some(Duration::from_millis(50)),
    )
    .unwrap();
    c.request("GET", "/", &[], None).unwrap();
    c
}

/// The reply to one GET of `reply`, then `f` on it.
fn with<T>(reply: &[u8], f: impl FnOnce(Result<Response<'_, Script>, Error>) -> T) -> T {
    let mut c = conn(Script::new(reply));
    f(c.getresponse())
}

fn body(reply: &[u8]) -> Result<Vec<u8>, Error> {
    with(reply, |r| r?.read(None))
}

fn incomplete(partial: &[u8], expected: Option<&str>) -> Error {
    Error::IncompleteRead(partial.to_vec(), expected.map(str::to_owned))
}

#[test]
fn only_100_is_skipped_and_its_headers_are_dropped() {
    let r = b"HTTP/1.1 101 Switching\r\nContent-Length: 4\r\n\r\nrest";
    with(r, |r| {
        let mut r = r.unwrap();
        assert_eq!(
            (r.status, r.length.clone()),
            (
                101,
                Some(bettermemory_core::pyhttp::response::Left::Count(0))
            )
        );
        assert_eq!(r.read(None).unwrap(), b"");
    });
    let r =
        b"HTTP/1.1 100 Continue\r\nX-A: 1\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    with(r, |r| {
        let r = r.unwrap();
        assert_eq!((r.status, r.headers.get("x-a")), (200, None));
    });
}

#[test]
fn a_line_that_is_no_header_ends_the_block() {
    for stop in ["not a header", "A : b", "\r"] {
        let r = format!(
            "HTTP/1.1 200 OK\r\nX: 1\r\n{stop}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
        );
        with(r.as_bytes(), |r| {
            let mut r = r.unwrap();
            assert_eq!(r.headers.fields.len(), 1, "{stop:?}");
            // No length: the body runs to the end of the stream.
            assert!(r.length.is_none() && r.will_close);
            assert_eq!(r.read(None).unwrap(), b"ok");
        });
    }
    // A line that is CR-ended inside one `readline` line is two fields.
    with(b"HTTP/1.1 200 OK\r\nA: 1\rB: 2\r\n\r\n", |r| {
        assert_eq!(r.unwrap().headers.get("b"), Some(&b"2"[..]));
    });
}

#[test]
fn transfer_encoding_is_compared_whole_and_without_case() {
    let te = |v: &str| {
        let r = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {v}\r\n\r\n3\r\nabc\r\n0\r\n\r\n");
        body(r.as_bytes()).unwrap()
    };
    assert_eq!(te("Chunked"), b"abc");
    assert_eq!(te("CHUNKED"), b"abc");
    assert_eq!(te("chunked, gzip"), b"3\r\nabc\r\n0\r\n\r\n");
    assert_eq!(te("chunked "), b"3\r\nabc\r\n0\r\n\r\n");
}

#[test]
fn the_header_cap_counts_the_blank_line() {
    let block = |n: usize| {
        let mut r = b"HTTP/1.1 200 OK\r\n".to_vec();
        r.extend(b"X: y\r\n".repeat(n));
        r.extend(b"\r\n");
        r
    };
    assert!(with(&block(99), |r| r.is_ok()));
    let refused = with(&block(100), |r| r.err());
    assert_eq!(
        refused,
        Some(Error::Http("got more than 100 headers".into()))
    );
}

#[test]
fn the_line_cap_is_65536_bytes_with_the_line_end() {
    for (n, ok) in [(65536, true), (65537, false)] {
        let mut r = b"HTTP/1.1 200 OK\r\nX: ".to_vec();
        r.extend(vec![b'v'; n - 5]);
        r.extend(b"\r\nContent-Length: 0\r\n\r\n");
        let got = with(&r, |r| r.err());
        assert_eq!(
            got,
            (!ok).then_some(Error::LineTooLong("header line")),
            "{n}"
        );
    }
}

#[test]
fn a_line_too_long_stops_reading_at_the_limit() {
    // `readline(65537)` takes whole buffers until it holds 65,537 bytes:
    // nine `recv`s of 8,192, never the rest of a longer line.
    let mut line = b"HTTP/1.1 200 ".to_vec();
    line.resize(200_000, b'K');
    let mut c = conn(Script::new(&line));
    assert_eq!(
        c.getresponse().err(),
        Some(Error::LineTooLong("status line"))
    );
    assert_eq!((c.sock.at, c.sock.recvs), (9 * 8192, 9));
}

#[test]
fn a_port_outside_0_65535_is_refused_on_every_system() {
    // D3: under glibc the reference reads 65,536 + p as p and connects to
    // the listener on p; this build refuses it before any connection.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = i128::from(listener.local_addr().unwrap().port());
    for wrapped in [port + 65536, port + 3 * 65536] {
        let mut c = Connection::new(
            bettermemory_core::pyhttp::StdSocket::default(),
            "127.0.0.1",
            Some(wrapped),
            Some(Duration::from_secs(5)),
        )
        .unwrap();
        let got = c.request("GET", "/", &[], None);
        assert_eq!(
            got.map_err(|e| e.class().to_owned()),
            Err("gaierror".into())
        );
    }
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "no connection was made");
}

#[test]
fn the_timeout_bounds_each_recv_and_never_the_whole_reply() {
    let mut sock =
        Script::new(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n01234567890123456789");
    sock.chunk = 1;
    sock.delay = Duration::from_millis(3);
    let mut c = conn(sock);
    let started = Instant::now();
    let got = c.getresponse().unwrap().read(None).unwrap();
    assert_eq!(got, b"01234567890123456789");
    // Sixty-odd waits each inside the 50 ms timeout: more than it in all.
    assert!(started.elapsed() > Duration::from_millis(50));
    assert_eq!(c.sock.timeouts, [Some(Duration::from_millis(50))]);
}

#[test]
fn http_1_1_keeps_the_connection_unless_told_or_unframed() {
    let wc = |extra: &str, version: &str| {
        let r = format!("{version} 200 OK\r\n{extra}\r\nok");
        with(r.as_bytes(), |r| r.unwrap().will_close)
    };
    assert!(!wc("Content-Length: 2\r\n", "HTTP/1.1"));
    assert!(wc("", "HTTP/1.1"));
    assert!(wc(
        "Connection: Keep-Alive, CLOSE\r\nContent-Length: 2\r\n",
        "HTTP/1.1"
    ));
    assert!(wc("Content-Length: 2\r\n", "HTTP/1.0"));
    assert!(!wc("Keep-Alive: 5\r\nContent-Length: 2\r\n", "HTTP/1.0"));
    assert!(!wc(
        "Proxy-Connection: keep-alive\r\nContent-Length: 2\r\n",
        "HTTP/1.0"
    ));
    assert!(wc("Keep-Alive: \r\nContent-Length: 2\r\n", "HTTP/1.0"));
}

#[test]
fn incomplete_read_counts_what_is_missing() {
    let short = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello";
    assert_eq!(body(short), Err(incomplete(b"hello", Some("4"))));
    with(short, |r| {
        let mut r = r.unwrap();
        assert_eq!(r.read(Some(3)).unwrap(), b"hel");
        assert_eq!(r.read(None), Err(incomplete(b"lo", Some("4"))));
        assert!(r.isclosed());
        assert_eq!(r.read(None).unwrap(), b"");
    });
    let mut huge = b"HTTP/1.1 200 OK\r\nContent-Length: ".to_vec();
    huge.extend(b"99999999999999999999999999999\r\n\r\nhello");
    assert_eq!(
        body(&huge),
        Err(incomplete(b"hello", Some("99999999999999999999999999994")))
    );
    // Chunked: the chunks read before; the broken chunk's bytes are lost.
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\na\r\nhello";
    assert_eq!(body(chunked), Err(incomplete(b"ok", None)));
}

#[test]
fn a_chunk_size_is_int_base_16_of_its_bytes() {
    let size = |s: &str| {
        let r = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{s}\r\nhello\r\n0\r\n\r\n"
        );
        body(r.as_bytes())
    };
    for good in ["5", "0x5", "+5", "0_5", "0x_5", " 5\x0b", "5;x"] {
        assert_eq!(size(good), Ok(b"hello".to_vec()), "{good:?}");
    }
    for bad in ["_5", "5_", "0x", "\u{a0}5", "5\x00", "- 5"] {
        assert_eq!(size(bad), Err(incomplete(b"", None)), "{bad:?}");
    }
    // -1 reads to the end; below it `BufferedReader.read` refuses.
    assert_eq!(size("-1"), Err(incomplete(b"hello\r\n0\r\n\r\n", None)));
    assert!(matches!(size("-2"), Err(Error::ValueError(_))));
}

#[test]
fn content_length_is_int_of_the_latin_1_text() {
    let len = |v: &[u8]| {
        let mut r = b"HTTP/1.1 200 OK\r\nContent-Length: ".to_vec();
        r.extend(v);
        r.extend(b"\r\n\r\nhello");
        with(&r, |r| r.unwrap().length.clone())
    };
    use bettermemory_core::pyhttp::response::Left::Count;
    assert_eq!(len(b"\xa05"), Some(Count(5)));
    assert_eq!(len(b"5_0"), Some(Count(50)));
    assert_eq!(len(b"\x1c5"), None);
    assert_eq!(len(b"-5"), None);
    assert_eq!(len(b"-0"), Some(Count(0)));
    assert_eq!(len(b"5, 5"), None);
}

#[test]
fn a_reply_left_unread_holds_the_connection() {
    let mut c = conn(Script::new(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
    ));
    assert_eq!(c.getresponse().unwrap().read(Some(3)).unwrap(), b"hel");
    c.request("GET", "/", &[], None).unwrap();
    assert_eq!(
        c.getresponse().err(),
        Some(Error::ResponseNotReady("Request-sent"))
    );
    let mut c = conn(Script::new(b""));
    assert_eq!(
        c.request("GET", "/", &[], None),
        Err(Error::CannotSendRequest("Request-sent"))
    );
}

#[test]
fn the_interim_and_trailer_bounds_are_the_stated_ones() {
    let interim = |n: usize| {
        let mut r = b"HTTP/1.1 100 Continue\r\n\r\n".repeat(n);
        r.extend(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        with(&r, |r| r.map(|r| r.status))
    };
    assert_eq!(interim(999), Ok(200));
    assert_eq!(
        interim(1000),
        Err(Error::Http("got more than 1000 interim responses".into()))
    );
    let trailers = |n: usize| {
        let mut r =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n".to_vec();
        r.extend(b"T: 1\r\n".repeat(n));
        r.extend(b"\r\n");
        body(&r)
    };
    assert_eq!(trailers(1000), Ok(b"ok".to_vec()));
    assert_eq!(
        trailers(1001),
        Err(Error::Http("got more than 1000 trailers".into()))
    );
}

#[test]
fn a_timed_out_reply_refuses_every_later_read() {
    let mut sock = Script::new(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhel");
    sock.fail = Some(Error::Os("TimeoutError".into(), "timed out".into()));
    let mut c = conn(sock);
    let mut r = c.getresponse().unwrap();
    assert!(matches!(r.read(None), Err(Error::Os(c, _)) if c == "TimeoutError"));
    assert!(
        matches!(r.read(None), Err(Error::Os(c, t)) if c == "OSError" && t.contains("timed out object"))
    );
}

#[test]
fn the_request_is_http_client_s_bytes() {
    let mut c = Connection::new(Script::new(b""), "::1", Some(80), None).unwrap();
    let hd = [("Accept", "application/json")];
    c.request("POST", "/p", &hd, Some(b"{}")).unwrap();
    let want = b"POST /p HTTP/1.1\r\nHost: [::1]\r\nAccept-Encoding: identity\r\n\
        Content-Length: 2\r\nAccept: application/json\r\n\r\n{}";
    assert_eq!(c.sock.sent, want);
    // The engine compiles `_is_legal_header_name` (bytes classes since
    // h11head), so any name is checked: a name outside those pinned is
    // sent, and one with a colon is refused as http.client refuses it.
    let mut c = Connection::new(Script::new(b""), "h", None, None).unwrap();
    c.request("GET", "/", &[("X-Other", "1")], None).unwrap();
    assert!(c.sock.sent.ends_with(b"X-Other: 1\r\n\r\n"));
    let mut c = Connection::new(Script::new(b""), "h", None, None).unwrap();
    assert!(matches!(
        c.request("GET", "/", &[("X:Other", "1")], None),
        Err(Error::ValueError(m)) if m == "Invalid header name"
    ));
}

#[test]
fn the_unix_from_line_is_kept_apart_and_a_last_from_ends_the_block() {
    with(b"HTTP/1.1 200 OK\r\nFrom someone\r\nA: 1\r\n\r\n", |r| {
        let r = r.unwrap();
        assert_eq!(r.headers.unixfrom.as_deref(), Some(&b"From someone"[..]));
        assert_eq!(r.headers.fields.len(), 1);
    });
    with(
        b"HTTP/1.1 200 OK\r\nA: 1\r\nFrom x\r\n 2\r\nB: 3\r\n\r\n",
        |r| {
            let r = r.unwrap();
            let names: Vec<&[u8]> = r.headers.fields.iter().map(|(k, _)| &k[..]).collect();
            assert_eq!(names, [&b"A"[..], &b"B"[..]]);
        },
    );
}
