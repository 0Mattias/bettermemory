//! Hostile requests to `/mcp`: a body at the cap and one past it, 100,000
//! one-byte chunks, 20,000 headers, header values of every latin-1 byte
//! and very long, Content-Length at and past every integer bound. No
//! panic, and time linear in the input (`timing`).

mod common;
mod timing;

use bettermemory_core::daemon_guards::Header;
use bettermemory_core::mcp_http::{accepts, declared_too_large, era, security, Answer};
use common::mcp_http::{run, Doubles, Request, Step};

const PING: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
const CAP: usize = 4 * 1024 * 1024;

fn base() -> Vec<Header> {
    vec![
        (b"host".to_vec(), b"127.0.0.1:7397".to_vec()),
        (b"content-type".to_vec(), b"application/json".to_vec()),
        (b"accept".to_vec(), b"application/json".to_vec()),
    ]
}

fn status(request: &Request) -> u16 {
    match run(request, &Doubles::default()) {
        Answer::Reply(r) => r.status,
        other => panic!("declined: {other:?}"),
    }
}

fn chunked(n: usize, size: usize) -> Request {
    let mut steps: Vec<Step> = (0..n)
        .map(|_| Step::Chunk(vec![b' '; size], true))
        .collect();
    steps.push(Step::Chunk(PING.to_vec(), false));
    Request {
        method: b"POST".to_vec(),
        headers: base(),
        steps,
    }
}

#[test]
fn a_body_at_the_cap_is_read_and_one_past_it_refused() {
    let mut at = vec![b' '; CAP - PING.len()];
    at.extend_from_slice(PING);
    let request = |body: Vec<u8>| Request {
        method: b"POST".to_vec(),
        headers: base(),
        steps: vec![Step::Chunk(body, false)],
    };
    assert_eq!(status(&request(at.clone())), 200);
    at.insert(0, b' ');
    assert_eq!(status(&request(at)), 413);
}

#[test]
fn one_byte_chunks_are_counted_in_linear_time() {
    assert_eq!(status(&chunked(100_000, 1)), 200);
    timing::grows_within(
        "10,000 and 100,000 one-byte chunks",
        timing::TENFOLD,
        &mut || timing::once(|| status(&chunked(10_000, 1))),
        &mut || timing::once(|| status(&chunked(100_000, 1))),
    );
}

fn many_headers(n: usize) -> Request {
    let mut headers = base();
    for i in 0..n {
        headers.push((format!("x-h{i}").into_bytes(), vec![b'v'; 8]));
    }
    // The headers the checks read, last: each is found past all the rest.
    headers.push((b"origin".to_vec(), b"http://localhost:1".to_vec()));
    headers.push((b"mcp-protocol-version".to_vec(), b"2025-06-18".to_vec()));
    Request {
        method: b"POST".to_vec(),
        headers,
        steps: vec![Step::Chunk(PING.to_vec(), false)],
    }
}

#[test]
fn twenty_thousand_headers_in_linear_time() {
    assert_eq!(status(&many_headers(20_000)), 200);
    timing::grows_within(
        "2,000 and 20,000 headers",
        timing::TENFOLD,
        &mut || timing::once(|| status(&many_headers(2_000))),
        &mut || timing::once(|| status(&many_headers(20_000))),
    );
}

#[test]
fn every_latin1_byte_in_every_header_read() {
    for b in 0..=255u8 {
        for name in [
            "host",
            "origin",
            "content-type",
            "accept",
            "content-length",
            "mcp-protocol-version",
        ] {
            for value in [
                vec![b],
                vec![b; 3],
                [b"application/json".as_slice(), &[b]].concat(),
            ] {
                let headers = vec![(name.as_bytes().to_vec(), value)];
                let _ = (
                    declared_too_large(&headers),
                    era(&headers),
                    accepts(&headers),
                );
                let _ = security(b"POST", &headers);
                let mut h = base();
                h.retain(|(n, _)| n != name.as_bytes());
                h.extend(headers);
                let _ = run(
                    &Request {
                        method: b"POST".to_vec(),
                        headers: h,
                        steps: vec![Step::Chunk(PING.to_vec(), false)],
                    },
                    &Doubles::default(),
                );
            }
        }
    }
}

#[test]
fn content_length_at_and_past_the_integer_bounds() {
    let over = |v: &str| declared_too_large(&[(b"content-length".to_vec(), v.as_bytes().to_vec())]);
    assert!(over(&u64::MAX.to_string()));
    assert!(over(&(u128::from(u64::MAX) + 1).to_string()));
    assert!(over(&u128::MAX.to_string()));
    assert!(over(&"9".repeat(40)));
    assert!(over(&"9".repeat(4300)));
    assert!(!over(&"9".repeat(4301)));
    assert!(!over(&format!("-{}", "9".repeat(4300))));
    assert!(!over(&"0".repeat(10_000)));
    assert!(over(&format!("{}4194305", "0".repeat(4293))));
    assert!(!over(&"_".repeat(100)));
}

#[test]
fn long_header_values_are_read_in_linear_time() {
    let run_one = |n: usize| {
        let mut headers = base();
        headers[2].1 = [b"text/html,".repeat(n), b"application/json".to_vec()].concat();
        headers.push((b"content-type".to_vec(), vec![b'x'; n]));
        let request = Request {
            method: b"POST".to_vec(),
            headers,
            steps: vec![Step::Chunk(PING.to_vec(), false)],
        };
        assert_eq!(status(&request), 200);
    };
    timing::grows_within(
        "Accept of 10,000 and 100,000 types",
        timing::TENFOLD,
        &mut || timing::once(|| run_one(10_000)),
        &mut || timing::once(|| run_one(100_000)),
    );
}
