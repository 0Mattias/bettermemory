//! Cases a plausible wrong send side fails: a header value or name
//! pattern skipped (response splitting through a CR or LF), the reason
//! phrase taken from the `http` crate, Content-Length lists not merged or
//! repeats not dropped, a chunk's size written in decimal or upper case,
//! the too-little and too-much errors missed, an empty chunk written as
//! the end, Host not first, Transfer-Encoding's value kept in its case,
//! `title` wrong past a digit, and the version and status checks.

use bettermemory_serve::h11_write::{
    bytes_repr, normalize_and_validate, set_comma_header, status_phrase, title, write_any_response,
    BodyWriter, ChunkedWriter, ContentLengthWriter, EndOfMessage, Framing, Headers, Http10Writer,
    LocalProtocolError, Response,
};

fn collect(f: impl FnOnce(&mut dyn FnMut(&[u8]))) -> Vec<u8> {
    let mut out = Vec::new();
    f(&mut |b: &[u8]| out.extend_from_slice(b));
    out
}

fn nv(headers: &[(&str, &str)]) -> Result<Headers, LocalProtocolError> {
    let pairs: Vec<(&[u8], &[u8])> = headers
        .iter()
        .map(|(n, v)| (n.as_bytes(), v.as_bytes()))
        .collect();
    normalize_and_validate(&pairs)
}

#[test]
fn a_value_with_a_line_end_or_nul_is_refused() {
    for value in [
        "a\r\nX-Evil: 1",
        "a\nb",
        "a\rb",
        "a\x00b",
        "\x0b",
        "a\x0cb",
        " a",
        "a\t",
    ] {
        assert_eq!(
            nv(&[("X-A", value)]),
            Err(LocalProtocolError::HeaderValue(value.as_bytes().to_vec())),
            "{value:?}"
        );
    }
    // What the pattern lets through: inner spaces and tabs, controls that
    // are not whitespace, and every byte past ASCII.
    for value in ["a \t b", "a\x1fb", "\x7f", "\u{e9}"] {
        assert!(nv(&[("X-A", value)]).is_ok(), "{value:?}");
    }
}

#[test]
fn a_name_outside_the_token_characters_is_refused() {
    for name in ["", "X A", "X:A", "X-A ", "X\r\nY", "X\x00"] {
        assert_eq!(
            nv(&[(name, "v")]),
            Err(LocalProtocolError::HeaderName(name.as_bytes().to_vec())),
            "{name:?}"
        );
    }
    assert!(nv(&[("!#$%&'*+-.^_`|~09azAZ", "v")]).is_ok());
}

#[test]
fn the_name_is_checked_before_the_value_and_the_first_header_first() {
    assert!(matches!(
        nv(&[("X A", "\n")]),
        Err(LocalProtocolError::HeaderName(_))
    ));
    assert!(matches!(
        nv(&[("X-A", "\n"), ("X B", "v")]),
        Err(LocalProtocolError::HeaderValue(_))
    ));
}

#[test]
fn the_reason_phrases_are_the_releases_not_the_http_crate_s() {
    for (code, ours) in [
        (413u16, "Content Too Large"),
        (418, "I'm a Teapot"),
        (422, "Unprocessable Content"),
    ] {
        assert_eq!(status_phrase(i64::from(code)), Some(ours.as_bytes()));
        let theirs = http::StatusCode::from_u16(code)
            .unwrap()
            .canonical_reason()
            .unwrap();
        assert_ne!(theirs, ours, "{code}");
    }
    // A code `HTTPStatus` does not name has an empty phrase; outside
    // 100-599 uvicorn's lookup raises.
    assert_eq!(status_phrase(299), Some(&b""[..]));
    assert_eq!(status_phrase(599), Some(&b""[..]));
    assert_eq!(status_phrase(100), Some(&b"Continue"[..]));
    assert_eq!(status_phrase(99), None);
    assert_eq!(status_phrase(600), None);
}

#[test]
fn content_length_lists_are_merged_and_repeats_dropped() {
    let h = nv(&[("Content-Length", "5, 5,5"), ("content-length", "5")]).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h.items()[0].value(), b"5");
    assert_eq!(h.items()[0].raw_name(), b"Content-Length");
    assert_eq!(
        nv(&[("Content-Length", "5"), ("Content-Length", "05")]),
        Err(LocalProtocolError::ConflictingContentLength)
    );
    assert_eq!(
        nv(&[("Content-Length", "5,,5")]),
        Err(LocalProtocolError::ConflictingContentLength)
    );
    assert_eq!(
        nv(&[("Content-Length", "")]),
        Err(LocalProtocolError::BadContentLength)
    );
    assert_eq!(
        nv(&[("Content-Length", "+1")]),
        Err(LocalProtocolError::BadContentLength)
    );
    assert!(nv(&[("Content-Length", "9".repeat(20).as_str())]).is_ok());
    assert_eq!(
        nv(&[("Content-Length", "0".repeat(21).as_str())]),
        Err(LocalProtocolError::BadContentLength)
    );
    // A superscript two is no ASCII digit.
    assert_eq!(
        nv(&[("Content-Length", "\u{b2}")]),
        Err(LocalProtocolError::BadContentLength)
    );
}

#[test]
fn transfer_encoding_is_lowercased_and_only_chunked_once() {
    let h = nv(&[("TRANSFER-ENCODING", "ChUnKeD")]).unwrap();
    assert_eq!(h.items()[0].value(), b"chunked");
    assert_eq!(h.items()[0].raw_name(), b"TRANSFER-ENCODING");
    let twice = nv(&[
        ("Transfer-Encoding", "chunked"),
        ("Transfer-Encoding", "chunked"),
    ]);
    assert_eq!(twice, Err(LocalProtocolError::MultipleTransferEncoding));
    assert_eq!(twice.unwrap_err().status_hint(), 501);
    assert_eq!(
        nv(&[("Transfer-Encoding", "gzip, chunked")]),
        Err(LocalProtocolError::NotChunked)
    );
}

#[test]
fn host_headers_are_written_first() {
    let r = Response::new(
        200,
        &[("A", "1"), ("host", "x"), ("B", "2"), ("HOST", "y")],
        b"OK",
        b"1.1",
    )
    .unwrap();
    let out = collect(|w| write_any_response(&r, w).unwrap());
    assert_eq!(
        out,
        b"HTTP/1.1 200 OK\r\nhost: x\r\nHOST: y\r\nA: 1\r\nB: 2\r\n\r\n"
    );
}

#[test]
fn only_http_1_1_is_written_and_the_status_is_ranged() {
    let r = Response::new(200, &[] as &[(&str, &str)], b"OK", b"1.0").unwrap();
    assert_eq!(
        write_any_response(&r, &mut |_: &[u8]| ()),
        Err(LocalProtocolError::OnlyHttp11)
    );
    let none: &[(&str, &str)] = &[];
    assert_eq!(
        Response::new(199, none, b"", b"1.1"),
        Err(LocalProtocolError::ResponseStatus(199))
    );
    assert!(Response::new(999, none, b"", b"1.1").is_ok());
    assert_eq!(
        Response::new(1000, none, b"", b"1.1"),
        Err(LocalProtocolError::ResponseStatus(1000))
    );
    assert_eq!(
        Response::informational(200, none, b"", b"1.1"),
        Err(LocalProtocolError::InformationalStatus(200))
    );
    // The headers are checked before the status.
    assert!(matches!(
        Response::new(1000, &[("X A", "v")], b"", b"1.1"),
        Err(LocalProtocolError::HeaderName(_))
    ));
    // The reason is written as given (uvicorn's table is its only source).
    let r = Response::new(200, none, b"a\tb", b"1.1").unwrap();
    assert_eq!(
        collect(|w| write_any_response(&r, w).unwrap()),
        b"HTTP/1.1 200 a\tb\r\n\r\n"
    );
}

#[test]
fn a_chunk_s_size_is_lowercase_hex_and_an_empty_chunk_writes_nothing() {
    let mut c = ChunkedWriter;
    assert_eq!(collect(|w| c.send_data(&[b'x'; 16], w))[..4], *b"10\r\n");
    assert_eq!(collect(|w| c.send_data(&[b'x'; 255], w))[..4], *b"ff\r\n");
    assert_eq!(collect(|w| c.send_data(&[b'x'; 10], w))[..3], *b"a\r\n");
    assert_eq!(
        collect(|w| c.send_data(&[b'x'; 65536], w))[..7],
        *b"10000\r\n"
    );
    assert!(collect(|w| c.send_data(b"", w)).is_empty());
    let trailers = EndOfMessage::new(&[("X-T", "1"), ("host", "h")]).unwrap();
    assert_eq!(
        collect(|w| c.send_eom(&trailers.headers, w)),
        b"0\r\nhost: h\r\nX-T: 1\r\n\r\n"
    );
    assert_eq!(
        collect(|w| c.send_eom(&Headers::default(), w)),
        b"0\r\n\r\n"
    );
}

#[test]
fn the_content_length_writer_counts_both_ways() {
    let mut w = ContentLengthWriter::new(5);
    assert_eq!(collect(|s| w.send_data(b"hel", s).unwrap()), b"hel");
    assert_eq!(
        w.send_eom(&Headers::default()),
        Err(LocalProtocolError::TooLittleData)
    );
    let mut w = ContentLengthWriter::new(0);
    assert_eq!(w.send_eom(&Headers::default()), Ok(()));
    let mut w = ContentLengthWriter::new(3);
    let out = collect(|s| {
        assert_eq!(
            w.send_data(b"abcd", s),
            Err(LocalProtocolError::TooMuchData)
        )
    });
    assert!(out.is_empty(), "nothing of a refused piece is written");
    let mut w = ContentLengthWriter::new(3);
    w.send_data(b"abc", &mut |_: &[u8]| ()).unwrap();
    assert_eq!(
        w.send_data(b"d", &mut |_: &[u8]| ()),
        Err(LocalProtocolError::TooMuchData)
    );
    // Too little is checked before trailers.
    let trailers = EndOfMessage::new(&[("X-T", "1")]).unwrap();
    let mut w = ContentLengthWriter::new(2);
    assert_eq!(
        w.send_eom(&trailers.headers),
        Err(LocalProtocolError::TooLittleData)
    );
    let mut w = ContentLengthWriter::new(0);
    assert_eq!(
        w.send_eom(&trailers.headers),
        Err(LocalProtocolError::LengthAndTrailers)
    );
    // Twenty nines, past u64.
    let mut w = BodyWriter::of(Framing::ContentLength(99_999_999_999_999_999_999));
    w.send_data(b"x", &mut |_: &[u8]| ()).unwrap();
    assert_eq!(
        w.send_eom(&Headers::default(), &mut |_: &[u8]| ()),
        Err(LocalProtocolError::TooLittleData)
    );
}

#[test]
fn http_1_0_writes_the_bytes_and_refuses_trailers() {
    let mut w = Http10Writer;
    assert_eq!(collect(|s| w.send_data(b"", s)), b"");
    assert_eq!(collect(|s| w.send_data(b"0\r\n\r\n", s)), b"0\r\n\r\n");
    let trailers = EndOfMessage::new(&[("X-T", "1")]).unwrap();
    assert_eq!(
        w.send_eom(&trailers.headers),
        Err(LocalProtocolError::Http10Trailers)
    );
    assert_eq!(w.send_eom(&Headers::default()), Ok(()));
}

#[test]
fn set_comma_header_replaces_every_same_name_and_titles_the_name() {
    let base = nv(&[
        ("Connection", "keep-alive"),
        ("X-A", "b"),
        ("connection", "upgrade"),
    ])
    .unwrap();
    let got = set_comma_header(&base, b"connection", &[b"close"]).unwrap();
    let raw: Vec<_> = got.raw_items();
    assert_eq!(
        raw,
        vec![
            (&b"X-A"[..], &b"b"[..]),
            (&b"Connection"[..], &b"close"[..])
        ]
    );
    // A name not in lowercase removes nothing.
    let got = set_comma_header(&base, b"Connection", &[b"close"]).unwrap();
    assert_eq!(got.len(), 4);
    // The new list is checked whole.
    assert_eq!(
        set_comma_header(&base, b"connection", &[b"a\r\nb"]),
        Err(LocalProtocolError::HeaderValue(b"a\r\nb".to_vec()))
    );
    assert_eq!(title(b"x-a1b-2c"), b"X-A1B-2C");
    assert_eq!(title(b"content-LENGTH"), b"Content-Length");
    assert_eq!(title(b"x_ab.cd~e"), b"X_Ab.Cd~E");
    assert_eq!(title(b"\xe9a"), b"\xe9A");
}

#[test]
fn the_refusal_texts_carry_python_s_bytes_repr() {
    assert_eq!(bytes_repr(b"a'b"), "b\"a'b\"");
    assert_eq!(bytes_repr(b"a'\"b"), "b'a\\'\"b'");
    assert_eq!(
        bytes_repr(b"\\\t\n\r\x00\x7f\x80\xff"),
        "b'\\\\\\t\\n\\r\\x00\\x7f\\x80\\xff'"
    );
    assert_eq!(
        LocalProtocolError::HeaderValue(b"a\r\n".to_vec()).message(),
        "Illegal header value b'a\\r\\n'"
    );
    assert_eq!(
        LocalProtocolError::ResponseStatus(-1).message(),
        "Response status_code should be in range [200, 1000), not -1"
    );
    let every: Vec<u8> = (0..=255u8).collect();
    let want: String = every
        .iter()
        .map(|&c| match c {
            b'\\' => "\\\\".to_string(),
            b'\t' => "\\t".to_string(),
            b'\n' => "\\n".to_string(),
            b'\r' => "\\r".to_string(),
            b'\'' => "\\'".to_string(),
            0x20..=0x7e => char::from(c).to_string(),
            _ => format!("\\x{c:02x}"),
        })
        .collect();
    assert_eq!(bytes_repr(&every), format!("b'{want}'"));
}
