//! Inputs on which a plausible wrong head reader answers otherwise than h11
//! under uvicorn: obs-fold not joined, the size limit read after the
//! blank line, a CR alone taken as a line end, a fragment dropped, the
//! Host rule read off `http::Version`, Content-Length lists not split,
//! `chunked` matched case-sensitively, a refused connection reading on.
//! The answers are h11's (`h11_head.jsonl` holds each beside its
//! neighbours).

mod support;

use axum::body::Body;
use bettermemory_serve::h11::{Event, Framing, Head, Reader, ReceiveBuffer, Refusal, State};
use http::{Method, Version};
use support::{harness, send, FixedHealth, PORT};

fn feed(chunks: &[&[u8]]) -> (Vec<Event>, Reader) {
    let mut reader = Reader::new();
    let mut events = Vec::new();
    for chunk in chunks {
        reader.receive_data(chunk).expect("before the end of input");
        let event = reader.next_event();
        let done = !matches!(event, Event::NeedData);
        events.push(event);
        if done {
            break;
        }
    }
    (events, reader)
}

fn head(data: &[u8]) -> Head {
    match feed(&[data]).0.pop() {
        Some(Event::Request(head)) => *head,
        other => panic!("not a request: {other:?}"),
    }
}

fn refused(data: &[u8]) -> Refusal {
    match feed(&[data]).0.pop() {
        Some(Event::Refused(r)) => r,
        other => panic!("not refused: {other:?}"),
    }
}

fn value<'h>(head: &'h Head, name: &[u8]) -> Option<&'h [u8]> {
    head.headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_slice())
}

#[test]
fn obs_fold_is_joined_with_one_space() {
    let h = head(b"GET / HTTP/1.1\r\nHost: a\r\nAccept: a\r\n  b\r\n\tc\r\n\r\n");
    assert_eq!(value(&h, b"accept"), Some(&b"a b c"[..]));
    assert_eq!(h.raw.headers.len(), 2);
    // A Content-Length folded over two lines is one list, `5, 5`.
    let h = head(b"GET / HTTP/1.1\r\nHost: a\r\nContent-Length: 5,\r\n 5\r\n\r\n");
    assert_eq!(h.framing, Framing::ContentLength(5));
    // The Host rule reads the joined line.
    let h = head(b"GET / HTTP/1.1\r\nHost:\r\n a\r\n\r\n");
    assert_eq!(value(&h, b"host"), Some(&b"a"[..]));
    // A continuation first is refused, not a header of its own.
    assert_eq!(
        refused(b"GET / HTTP/1.1\r\n x: y\r\nHost: a\r\n\r\n"),
        Refusal::ContinuationAtStart
    );
}

fn sized(total: usize) -> Vec<u8> {
    let mut head = b"GET / HTTP/1.1\r\nHost: a\r\nx: ".to_vec();
    head.resize(total - 4, b'a');
    head.extend_from_slice(b"\r\n\r\n");
    head
}

#[test]
fn the_size_limit_holds_for_an_incomplete_head_only() {
    // Whole, a head past 16 KiB is read.
    assert!(matches!(feed(&[&sized(20_000)]).0[0], Event::Request(_)));
    // 16,384 bytes without the blank line wait; one more is refused.
    let at = sized(16_386);
    let (events, _) = feed(&[&at[..16_384], b"\r\n"]);
    assert_eq!(events[0], Event::NeedData);
    assert!(matches!(events[1], Event::Request(_)));
    let past = sized(16_387);
    let (events, reader) = feed(&[&past[..16_385], b"\r\n"]);
    assert_eq!(events, vec![Event::Refused(Refusal::TooLong)]);
    assert_eq!(reader.state(), State::Error);
    // The size is read before the end of input: 16,405 bytes with no
    // blank line, then the end, before the first `next_event` (h11
    // raises "Receive buffer too long", hint 431).
    let mut reader = Reader::new();
    reader
        .receive_data(&sized(16_409)[..16_405])
        .expect("before the end of input");
    reader.receive_data(b"").expect("the end of input");
    assert_eq!(reader.next_event(), Event::Refused(Refusal::TooLong));
    assert_eq!(reader.state(), State::Error);
}

#[test]
fn a_cr_alone_ends_no_line() {
    let (events, reader) = feed(&[b"GET / HTTP/1.1\rHost: a\r\r"]);
    assert_eq!(events, vec![Event::NeedData]);
    assert_eq!(reader.state(), State::Idle);
    assert_eq!(
        refused(b"GET / HTTP/1.1\r\nHost: a\r\nAccept: a\rb\r\n\r\n"),
        Refusal::HeaderLine
    );
    // LF alone ends a line, and one CR before it is dropped.
    let h = head(b"GET / HTTP/1.1\nHost: a\r\n\n");
    assert_eq!(value(&h, b"host"), Some(&b"a"[..]));
    // A leading CR alone is refused before any line ends; CRLF first is
    // "no request line".
    assert_eq!(refused(b"\r"), Refusal::LeadingByte);
    assert_eq!(
        refused(b"\r\nGET / HTTP/1.1\r\n\r\n"),
        Refusal::NoRequestLine
    );
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
}

fn served(data: &[u8]) -> (u16, String) {
    let request = head(data).request().map(|()| Body::empty());
    let h = harness(Some(PORT), None, FixedHealth::default());
    let got = rt().block_on(send(&h.router, request));
    (got.status, String::from_utf8(got.body).unwrap())
}

#[test]
fn a_fragment_stays_in_the_target() {
    let h = head(b"GET /health#x HTTP/1.1\r\nHost: 127.0.0.1:7397\r\n\r\n");
    assert_eq!(h.raw.target, b"/health#x");
    let request = h.request();
    assert_eq!(
        request
            .extensions()
            .get::<bettermemory_serve::http::RawHead>(),
        Some(&h.raw)
    );
    // `/health#x` is not `/health`: the token is asked for.
    let (status, _) = served(b"GET /health#x HTTP/1.1\r\nHost: 127.0.0.1:7397\r\n\r\n");
    assert_eq!(status, 401);
    let (status, _) = served(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1:7397\r\n\r\n");
    assert_eq!(status, 200);
}

#[test]
fn the_host_rule_reads_the_version_bytes() {
    // HTTP/1.2 needs no Host in h11, though it reads as HTTP/1.1.
    let h = head(b"GET / HTTP/1.2\r\n\r\n");
    assert_eq!(h.raw.version, b"1.2");
    assert_eq!(h.version(), Version::HTTP_11);
    assert!(h.keep_alive);
    let (_, body) = served(b"GET /health HTTP/1.2\r\n\r\n");
    assert_ne!(body, "Invalid HTTP request received.");
    assert_eq!(refused(b"GET / HTTP/1.1\r\n\r\n"), Refusal::Headers);
    let h = head(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n");
    assert_eq!(h.version(), Version::HTTP_11);
    assert_eq!(h.request().version(), Version::HTTP_11);
    assert_eq!(head(b"GET / HTTP/1.0\r\n\r\n").version(), Version::HTTP_10);
    assert_eq!(
        head(b"GET / HTTP/1.0\r\n\r\n").request().version(),
        Version::HTTP_10
    );
    assert_eq!(head(b"GET / HTTP/0.9\r\n\r\n").version(), Version::HTTP_10);
    assert!(!head(b"GET / HTTP/1.0\r\n\r\n").keep_alive);
}

#[test]
fn content_length_lists_are_split() {
    let cl = |v: &str| format!("GET / HTTP/1.1\r\nHost: a\r\nContent-Length: {v}\r\n\r\n");
    assert_eq!(
        head(cl("5, 5").as_bytes()).framing,
        Framing::ContentLength(5)
    );
    assert_eq!(
        head(cl("0005").as_bytes()).framing,
        Framing::ContentLength(5)
    );
    assert_eq!(
        head(cl("99999999999999999999").as_bytes()).framing,
        Framing::ContentLength(99_999_999_999_999_999_999)
    );
    for bad in ["5, 6", "5,", "+5", "100000000000000000000", ""] {
        assert_eq!(refused(cl(bad).as_bytes()), Refusal::Headers, "{bad}");
    }
    assert_eq!(
        head(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n").framing,
        Framing::ContentLength(0)
    );
}

#[test]
fn chunked_is_read_in_any_case() {
    for te in ["chunked", "CHUNKED", "ChUnKeD"] {
        let data = format!(
            "GET / HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nTransfer-Encoding: {te}\r\n\r\n"
        );
        let h = head(data.as_bytes());
        assert_eq!(h.framing, Framing::Chunked, "{te}");
        assert_eq!(value(&h, b"transfer-encoding"), Some(&b"chunked"[..]));
    }
    assert_eq!(
        refused(b"GET / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip, chunked\r\n\r\n"),
        Refusal::Headers
    );
}

#[test]
fn a_refused_connection_reads_nothing_more() {
    let mut reader = Reader::new();
    reader
        .receive_data(b"GET / HTTP/1.1\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n")
        .unwrap();
    assert_eq!(reader.next_event(), Event::Refused(Refusal::Headers));
    for _ in 0..3 {
        assert_eq!(reader.next_event(), Event::Refused(Refusal::AfterError));
    }
    reader
        .receive_data(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n")
        .unwrap();
    assert_eq!(reader.next_event(), Event::Refused(Refusal::AfterError));
    assert_eq!(reader.state(), State::Error);
}

#[test]
fn after_a_head_the_body_is_the_body_readers() {
    let mut reader = Reader::new();
    reader
        .receive_data(b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 4\r\n\r\nabcd")
        .unwrap();
    assert!(matches!(reader.next_event(), Event::Request(_)));
    assert_eq!(reader.state(), State::SendBody);
    assert_eq!(reader.trailing_data(), (&b"abcd"[..], false));
    assert_eq!(reader.next_event(), Event::Data(b"abcd".to_vec()));
}

#[test]
fn an_extraction_starts_the_blank_line_search_again() {
    // h11's `_extract` sets `_multiple_lines_search` back to 0: a second
    // head after an extraction is searched from its first byte.
    let mut b = ReceiveBuffer::default();
    b.push(b"X / HTTP/1.1\r\nHost: aaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n");
    assert!(b.extract_lines().is_none());
    b.push(b"\r\nY\n\n");
    assert_eq!(
        b.extract_lines(),
        Some(vec![
            b"X / HTTP/1.1".to_vec(),
            b"Host: aaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec()
        ])
    );
    assert_eq!(b.extract_lines(), Some(vec![b"Y".to_vec()]));
    assert!(b.is_empty());
}

#[test]
fn the_end_of_input() {
    let mut reader = Reader::new();
    reader.receive_data(b"").unwrap();
    assert_eq!(reader.next_event(), Event::Closed);
    assert_eq!(reader.next_event(), Event::Closed);
    assert!(reader.receive_data(b"x").is_err());
    let (events, _) = feed(&[b"GET / HT", b""]);
    assert_eq!(
        events,
        vec![Event::NeedData, Event::Refused(Refusal::Closed)]
    );
}

#[test]
fn switch_proposals_and_uvicorns_upgrade() {
    let h = head(b"CONNECT a:1 HTTP/1.1\r\nHost: a\r\nUpgrade: h2c\r\n\r\n");
    assert!(h.switch.connect && h.switch.upgrade);
    assert_eq!(h.upgrade, None);
    let h = head(
        b"connect a:1 HTTP/1.1\r\nHost: a\r\nConnection: x, Upgrade\r\nUpgrade: WebSocket\r\n\r\n",
    );
    assert!(!h.switch.connect && h.switch.upgrade);
    assert_eq!(h.upgrade.as_deref(), Some(&b"websocket"[..]));
    // uvicorn reads the last Connection header only.
    let h = head(b"GET / HTTP/1.1\r\nHost: a\r\nConnection: upgrade\r\nConnection: close\r\nUpgrade: x\r\n\r\n");
    assert_eq!(h.upgrade, None);
    assert!(!h.keep_alive);
    let h = head(b"GET / HTTP/1.1\r\nHost: a\r\nExpect: 100-Continue\r\n\r\n");
    assert!(h.expects_continue);
    let h = head(b"GET / HTTP/1.0\r\nExpect: 100-continue\r\n\r\n");
    assert!(!h.expects_continue);
}

#[test]
fn every_token_character_is_a_method() {
    let tchar = b"-!#$%&'*+.^_`|~0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    for &c in tchar {
        let data = [&[c][..], b" / HTTP/1.1\r\nHost: a\r\n\r\n"].concat();
        let request = head(&data).request();
        assert_eq!(request.method(), Method::from_bytes(&[c]).unwrap());
        assert_eq!(request.method().as_str().as_bytes(), [c]);
    }
}
