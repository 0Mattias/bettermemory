//! Hostile streams past the head: a 100 MB declared length fed in 64 KiB
//! chunks with the buffer never holding more than one chunk, a 1 MB body
//! in one-byte chunks in linear time, 100,000 pipelined requests in one
//! buffer read in linear time (the buffer drops a read prefix without
//! moving the rest), the largest length a head can declare, and random
//! streams with random server events without a panic.

#[path = "../../bettermemory-core/tests/timing/mod.rs"]
mod timing;

use bettermemory_serve::h11::{Event, Reader, ServerEvent, State};

const CHUNK: usize = 64 * 1024;

#[test]
fn a_100_mb_body_in_64_kib_chunks_holds_one_chunk() {
    let total: usize = 100 * 1024 * 1024;
    let mut r = Reader::new();
    r.receive_data(
        format!("POST / HTTP/1.1\r\nHost: a\r\nContent-Length: {total}\r\n\r\n").as_bytes(),
    )
    .unwrap();
    assert!(matches!(r.next_event(), Event::Request(_)));
    let chunk = vec![b'x'; CHUNK];
    let (mut got, mut ended) = (0, false);
    while !ended {
        r.receive_data(&chunk).unwrap();
        assert!(r.trailing_data().0.len() <= CHUNK);
        loop {
            match r.next_event() {
                Event::Data(d) => got += d.len(),
                Event::NeedData => break,
                Event::EndOfMessage => {
                    ended = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(r.trailing_data().0.is_empty());
    }
    assert_eq!(got, total);
    assert_eq!(r.state(), State::Done);
}

fn one_byte_body(n: usize) -> usize {
    let mut r = Reader::new();
    r.receive_data(format!("POST / HTTP/1.1\r\nHost: a\r\nContent-Length: {n}\r\n\r\n").as_bytes())
        .unwrap();
    assert!(matches!(r.next_event(), Event::Request(_)));
    let mut got = 0;
    for _ in 0..n {
        r.receive_data(b"y").unwrap();
        match r.next_event() {
            Event::Data(d) => got += d.len(),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(r.next_event(), Event::EndOfMessage);
    got
}

#[test]
fn a_1_mb_body_in_one_byte_chunks_is_linear() {
    assert_eq!(one_byte_body(1 << 20), 1 << 20);
    timing::grows_within(
        "a 1 MiB body fed one byte at a time against 100 KiB",
        timing::TENFOLD,
        &mut || timing::once(|| one_byte_body(104_858)),
        &mut || timing::once(|| one_byte_body(1 << 20)),
    );
}

/// `n` pipelined requests with bodies, in one buffer, each answered as
/// uvicorn's cycle answers it; the requests read.
fn pipelined(n: usize) -> usize {
    let one = b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\n\r\nabc";
    let mut r = Reader::new();
    r.receive_data(&one.repeat(n)).unwrap();
    let mut read = 0;
    loop {
        match r.next_event() {
            Event::Request(_) => read += 1,
            Event::Data(d) => assert_eq!(d, b"abc"),
            Event::EndOfMessage => {}
            Event::Paused | Event::NeedData => {
                if r.state() != State::Done {
                    break;
                }
                for event in [
                    ServerEvent::Response {
                        status: 200,
                        keep_alive: true,
                    },
                    ServerEvent::Data,
                    ServerEvent::EndOfMessage,
                ] {
                    r.process_server_event(event).unwrap();
                }
                r.start_next_cycle().unwrap();
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(r.trailing_data().0.is_empty());
    read
}

#[test]
fn pipelined_requests_are_linear() {
    assert_eq!(pipelined(100_000), 100_000);
    timing::grows_within(
        "100,000 pipelined requests against 10,000",
        timing::TENFOLD,
        &mut || timing::once(|| pipelined(10_000)),
        &mut || timing::once(|| pipelined(100_000)),
    );
}

#[test]
fn the_largest_declared_length() {
    let mut r = Reader::new();
    r.receive_data(b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 99999999999999999999\r\n\r\n")
        .unwrap();
    assert!(matches!(r.next_event(), Event::Request(_)));
    r.receive_data(&vec![b'z'; CHUNK]).unwrap();
    assert_eq!(r.next_event(), Event::Data(vec![b'z'; CHUNK]));
    assert_eq!(r.next_event(), Event::NeedData);
    assert_eq!(r.state(), State::SendBody);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[test]
fn random_streams_and_server_events_never_panic() {
    let pieces: [&[u8]; 12] = [
        b"GET / HTTP/1.1\r\nHost: a\r\n\r\n",
        b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 4\r\n\r\n",
        b"POST / HTTP/1.0\r\nContent-Length: 2\r\n\r\n",
        b"CONNECT a:1 HTTP/1.1\r\nHost: a\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: a\r\nUpgrade: x\r\nExpect: 100-continue\r\n\r\n",
        b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n",
        b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 99999999999999999999\r\n\r\n",
        b"abcd",
        b"\r\n",
        b"\x00",
        b"GET / HTTP/1.1\r\n",
        b"",
    ];
    let mut rng = Rng(0x6831_626f_6479);
    for _ in 0..3000 {
        let mut r = Reader::new();
        for _ in 0..rng.next() % 24 {
            match rng.next() % 9 {
                0..=3 => {
                    let p = pieces[(rng.next() % pieces.len() as u64) as usize];
                    let _ = r.receive_data(p);
                }
                4 => {
                    let status = [100, 101, 200, 204, 299, 400][(rng.next() % 6) as usize];
                    let event = if status < 200 {
                        ServerEvent::InformationalResponse { status }
                    } else {
                        ServerEvent::Response {
                            status,
                            keep_alive: rng.next().is_multiple_of(2),
                        }
                    };
                    let _ = r.process_server_event(event);
                }
                5 => {
                    let event = [
                        ServerEvent::Data,
                        ServerEvent::EndOfMessage,
                        ServerEvent::ConnectionClosed,
                    ][(rng.next() % 3) as usize];
                    let _ = r.process_server_event(event);
                }
                6 => {
                    let _ = r.start_next_cycle();
                }
                _ => {
                    for _ in 0..4 {
                        let _ = r.next_event();
                    }
                }
            }
        }
    }
}
