//! Hostile streams through the head reader: a 16 KiB head fed one byte at
//! a time in linear time (the blank-line search resumes where it stopped,
//! as h11's `_multiple_lines_search` does), 100,000 header lines refused
//! by the size limit as soon as the buffer passes it, the same lines read
//! whole in linear time, the engine's steps over a 16 KiB header line and
//! request line (decision rule 6: no more than `c * len` steps and at most
//! 2.2 times the steps at twice the length), and random streams split at
//! random points without a panic.

mod support;

#[path = "../../bettermemory-core/tests/timing/mod.rs"]
mod timing;

use bettermemory_core::pyre::memo;
use bettermemory_serve::h11::{patterns, Event, Reader, Refusal};

fn head_of(total: usize) -> Vec<u8> {
    let mut head = b"GET / HTTP/1.1\r\nHost: a\r\nx: ".to_vec();
    head.resize(total - 4, b'a');
    head.extend_from_slice(b"\r\n\r\n");
    head
}

fn byte_by_byte(data: &[u8]) -> usize {
    let mut reader = Reader::new();
    let mut calls = 0;
    for b in data {
        reader.receive_data(&[*b]).unwrap();
        calls += 1;
        match reader.next_event() {
            Event::NeedData => {}
            Event::Request(_) => return calls,
            other => panic!("{other:?}"),
        }
    }
    panic!("no request")
}

#[test]
fn one_byte_feeds_of_a_16_kib_head_are_linear() {
    let large = head_of(16_384);
    assert_eq!(byte_by_byte(&large), 16_384);
    let small = head_of(1_638);
    timing::grows_within(
        "a 16,384-byte head fed one byte at a time against 1,638",
        timing::TENFOLD,
        &mut || timing::once(|| byte_by_byte(&small)),
        &mut || timing::once(|| byte_by_byte(&large)),
    );
}

fn lines(n: usize) -> Vec<u8> {
    let mut data = b"GET / HTTP/1.1\r\nHost: a\r\n".to_vec();
    for _ in 0..n {
        data.extend_from_slice(b"x-a: b\r\n");
    }
    data
}

#[test]
fn many_header_lines_are_refused_at_the_limit() {
    let data = lines(100_000);
    let mut reader = Reader::new();
    let mut fed = 0;
    for chunk in data.chunks(8) {
        reader.receive_data(chunk).unwrap();
        fed += chunk.len();
        match reader.next_event() {
            Event::NeedData => assert!(fed <= 16_384),
            Event::Refused(Refusal::TooLong) => break,
            other => panic!("{other:?}"),
        }
    }
    assert!(fed > 16_384 && fed <= 16_384 + 8, "{fed}");
}

fn whole(n: usize) -> usize {
    let mut data = lines(n);
    data.extend_from_slice(b"\r\n");
    let mut reader = Reader::new();
    reader.receive_data(&data).unwrap();
    match reader.next_event() {
        Event::Request(head) => head.headers.len(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn many_header_lines_read_whole_are_linear() {
    assert_eq!(whole(100_000), 100_001);
    timing::grows_within(
        "100,000 header lines read whole against 10,000",
        timing::TENFOLD,
        &mut || timing::once(|| whole(10_000)),
        &mut || timing::once(|| whole(100_000)),
    );
}

/// The steps of one `fullmatch`, checked at `n` and `2n`.
fn steps_claim(name: &str, c: u64, line: &dyn Fn(usize) -> Vec<u8>, full: bool) {
    let p = patterns();
    let re = if name.starts_with("request") {
        &p.request_line
    } else {
        &p.header_field
    };
    let mut seen = Vec::new();
    for n in [8_192, 16_384] {
        let text = line(n);
        let m = re
            .fullmatch(text.as_slice(), 0, isize::MAX)
            .expect("no budget");
        assert_eq!(m.is_some(), full, "{name} at {n}");
        let steps = memo::last_call().steps;
        assert!(
            steps <= c * text.len() as u64,
            "{name}: {steps} steps at {}",
            text.len()
        );
        seen.push(steps);
    }
    assert!(seen[1] * 10 <= seen[0] * 22 + 10, "{name}: {seen:?}");
}

#[test]
fn the_patterns_take_linear_steps_over_16_kib() {
    let value = |unit: &'static [u8], end: &'static [u8]| {
        move |n: usize| {
            let mut line = b"x: ".to_vec();
            while line.len() < n {
                line.extend_from_slice(unit);
            }
            line.extend_from_slice(end);
            line
        }
    };
    steps_claim("field_value of one run", 8, &value(b"a", b""), true);
    steps_claim("field_value of words", 8, &value(b"a ", b"b"), true);
    steps_claim(
        "field_value of tabs and words",
        8,
        &value(b"ab \t", b"c  "),
        true,
    );
    steps_claim(
        "field_value ending in NUL",
        8,
        &value(b"a ", b"\x00"),
        false,
    );
    steps_claim("field_value ending in CR", 8, &value(b"a \t", b"\r"), false);
    let target = |n: usize| {
        let mut line = b"GET /".to_vec();
        line.resize(n, b'a');
        line.extend_from_slice(b" HTTP/1.1");
        line
    };
    steps_claim("request_line", 8, &target, true);
    let broken = |n: usize| {
        let mut line = b"GET /".to_vec();
        line.resize(n, b'a');
        line.extend_from_slice(b" HTTP/1.1 ");
        line
    };
    steps_claim("request_line with a space after", 8, &broken, false);
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn random_streams_never_panic() {
    let alphabet = b"GET /HTP1.0\r\n :\t\x00\x80Hostchunked,5";
    let mut rng = Lcg(7);
    for _ in 0..3_000 {
        let len = (rng.next() % 200) as usize;
        let data: Vec<u8> = (0..len)
            .map(|_| alphabet[(rng.next() % alphabet.len() as u64) as usize])
            .collect();
        let mut reader = Reader::new();
        let mut at = 0;
        while at < data.len() {
            let step = 1 + (rng.next() % 40) as usize;
            let end = (at + step).min(data.len());
            reader.receive_data(&data[at..end]).unwrap();
            at = end;
            if !matches!(reader.next_event(), Event::NeedData) {
                break;
            }
        }
        reader.receive_data(b"").unwrap();
        let _ = reader.next_event();
        let _ = reader.next_event();
    }
}
