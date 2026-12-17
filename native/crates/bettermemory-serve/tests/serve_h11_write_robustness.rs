//! Hostile sends: 10,000 headers normalized and written in linear time,
//! a 1 MB header value through the value pattern in linear time, 10,000
//! repeats of one Content-Length, a 100 MB body in 64 KiB chunks through
//! each writer with nothing held between pieces, the integer edges of the
//! status and of the declared length, and random header lists without a
//! panic.

#[path = "../../bettermemory-core/tests/timing/mod.rs"]
mod timing;

use bettermemory_serve::h11_write::{
    normalize_and_validate, set_comma_header, status_phrase, write_any_response, write_headers,
    BodyWriter, Framing, Headers, LocalProtocolError, Response,
};

const CHUNK: usize = 64 * 1024;

fn many_headers(n: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    (0..n)
        .map(|i| {
            (
                format!("X-Header-{i}").into_bytes(),
                format!("value {i}\tend").into_bytes(),
            )
        })
        .collect()
}

/// Normalizes, sets `Connection`, builds the response and writes it; the
/// bytes written.
fn send_head(headers: &[(Vec<u8>, Vec<u8>)]) -> usize {
    let normal = normalize_and_validate(headers).unwrap();
    let normal = set_comma_header(&normal, b"connection", &[b"close"]).unwrap();
    let r = Response::with_headers(200, normal, b"OK", b"1.1", false).unwrap();
    let mut written = 0;
    write_any_response(&r, &mut |b: &[u8]| written += b.len()).unwrap();
    written
}

#[test]
fn ten_thousand_headers_are_linear() {
    let small = many_headers(1_000);
    let large = many_headers(10_000);
    assert!(send_head(&large) > 10_000 * 20);
    timing::grows_within(
        "10,000 headers against 1,000",
        timing::TENFOLD,
        &mut || timing::once(|| send_head(&small)),
        &mut || timing::once(|| send_head(&large)),
    );
}

fn one_value(len: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut value = b"a b".repeat(len / 3);
    value.push(b'z');
    vec![(b"X-Long".to_vec(), value)]
}

#[test]
fn a_1_mb_value_is_linear_and_a_bad_last_byte_is_found() {
    let small = one_value(100_000);
    let large = one_value(1_000_000);
    assert!(normalize_and_validate(&large).is_ok());
    let mut bad = large.clone();
    bad[0].1.push(b'\n');
    assert!(matches!(
        normalize_and_validate(&bad),
        Err(LocalProtocolError::HeaderValue(_))
    ));
    timing::grows_within(
        "a 1 MB header value against 100 KB",
        timing::TENFOLD,
        &mut || timing::once(|| normalize_and_validate(&small).is_ok()),
        &mut || timing::once(|| normalize_and_validate(&large).is_ok()),
    );
}

#[test]
fn ten_thousand_equal_content_lengths_are_one() {
    let headers: Vec<(&[u8], &[u8])> = (0..10_000)
        .map(|_| (&b"Content-Length"[..], &b"7, 7"[..]))
        .collect();
    let h = normalize_and_validate(&headers).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h.items()[0].value(), b"7");
}

/// A 100 MB body through the writer, 64 KiB at a time; the sink keeps a
/// count and the largest piece it was handed.
fn stream(framing: Framing, total: usize) -> (usize, usize) {
    let chunk = vec![b'x'; CHUNK];
    let mut writer = BodyWriter::of(framing);
    let (mut count, mut largest) = (0usize, 0usize);
    let mut sink = |b: &[u8]| {
        count += b.len();
        largest = largest.max(b.len());
    };
    let mut sent = 0;
    while sent < total {
        let n = CHUNK.min(total - sent);
        writer.send_data(&chunk[..n], &mut sink).unwrap();
        sent += n;
    }
    writer.send_eom(&Headers::default(), &mut sink).unwrap();
    (count, largest)
}

#[test]
fn a_100_mb_body_in_64_kib_chunks_holds_nothing() {
    let total = 100 * 1024 * 1024;
    let pieces = total / CHUNK;
    assert_eq!(
        stream(Framing::ContentLength(total as u128), total),
        (total, CHUNK)
    );
    assert_eq!(stream(Framing::Http10, total), (total, CHUNK));
    // Each chunk adds "10000\r\n" and "\r\n"; the end adds "0\r\n\r\n".
    assert_eq!(
        stream(Framing::Chunked, total),
        (total + pieces * 9 + 5, CHUNK)
    );
    assert!(std::mem::size_of::<BodyWriter>() <= 32);
}

#[test]
fn integer_edges() {
    let none: &[(&str, &str)] = &[];
    for s in [i64::MIN, -1, 0, 99, 1000, i64::MAX] {
        assert!(Response::new(s, none, b"", b"1.1").is_err(), "{s}");
        assert_eq!(status_phrase(s), None, "{s}");
    }
    assert!(Response::informational(i64::MIN, none, b"", b"1.1").is_err());
    let mut w = BodyWriter::of(Framing::ContentLength(u128::MAX));
    w.send_data(b"x", &mut |_: &[u8]| ()).unwrap();
    assert_eq!(
        w.send_eom(&Headers::default(), &mut |_: &[u8]| ()),
        Err(LocalProtocolError::TooLittleData)
    );
    let mut w = BodyWriter::of(Framing::ContentLength(0));
    assert_eq!(
        w.send_data(&[0; CHUNK], &mut |_: &[u8]| ()),
        Err(LocalProtocolError::TooMuchData)
    );
    // A Content-Length of 20 digits is kept, 21 refused.
    let ok = normalize_and_validate(&[(b"Content-Length", b"99999999999999999999")]);
    assert!(ok.is_ok());
    let bad = normalize_and_validate(&[(b"Content-Length", b"100000000000000000000")]);
    assert_eq!(bad, Err(LocalProtocolError::BadContentLength));
}

/// SplitMix64, for the random lists.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[test]
fn random_header_lists_do_not_panic() {
    let alphabet: &[u8] = b"aZ09-_ :,\t\r\n\x00\x7f\x80\xffcontent-lengthtransfer-encodingchunked5";
    let mut state = 0x6831_3177_726F_6275u64;
    for _ in 0..3_000 {
        let count = next(&mut state) % 8;
        let headers: Vec<(Vec<u8>, Vec<u8>)> = (0..count)
            .map(|_| {
                let mut field = |max: u64| -> Vec<u8> {
                    let len = next(&mut state) % max;
                    (0..len)
                        .map(|_| alphabet[(next(&mut state) % alphabet.len() as u64) as usize])
                        .collect()
                };
                (field(20), field(30))
            })
            .collect();
        if let Ok(h) = normalize_and_validate(&headers) {
            let mut out = Vec::new();
            write_headers(&h, &mut |b: &[u8]| out.extend_from_slice(b));
            // Every value written passed the pattern: no line end inside.
            let lines = out.split(|&b| b == b'\n').count();
            assert_eq!(lines, h.len() + 2);
            let _ = set_comma_header(&h, b"connection", &[b"close"]);
        }
    }
}
