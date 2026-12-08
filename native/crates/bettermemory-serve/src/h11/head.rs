//! One request head as h11 reads it: the request line and the header
//! lines (`h11/_readers.py` 43-91), `Request`'s validation
//! (`h11/_events.py` 41-127, through `http::h11_framing`), and what
//! `Connection._process_event` and `_body_framing` read off the event
//! (`h11/_connection.py` 84-149, 290-327; `h11/_headers.py` 209-282), with
//! uvicorn's `_get_upgrade` (`h11_impl.py` 140-150).

use ::http::{HeaderName, HeaderValue, Method, Request, Uri, Version};
use bettermemory_core::daemon_guards::Header;
use bettermemory_core::pyre::regex::{Match, Regex};

use super::{patterns, Refusal};
use crate::http::{h11_headers, RawHead};

/// The body's framing, `_body_framing` for a request: a Transfer-Encoding
/// (always `chunked` once validated) wins over a Content-Length; without
/// either the body is empty (`ContentLength(0)`). A length has at most 20
/// digits, so it fits a `u128`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    ContentLength(u128),
    Chunked,
}

/// The client's protocol switch proposals (`pending_switch_proposals`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switch {
    /// `_SWITCH_UPGRADE`: an Upgrade header with a member that is not empty.
    pub upgrade: bool,
    /// `_SWITCH_CONNECT`: the method is `CONNECT` (case-sensitive).
    pub connect: bool,
}

/// A request head h11 accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub method: Vec<u8>,
    /// The target with its fragment, the header lines as the reader
    /// decoded them (obs-fold joined, names as sent) and the version bytes.
    pub raw: RawHead,
    /// `event.headers`: what uvicorn's scope holds (names lowercased, one
    /// Content-Length value, `chunked` lowercased).
    pub headers: Vec<Header>,
    pub framing: Framing,
    /// `_keep_alive`: no `close` in Connection and a version from `1.1`.
    pub keep_alive: bool,
    /// `has_expect_100_continue`.
    pub expects_continue: bool,
    pub switch: Switch,
    /// uvicorn's `_get_upgrade`: the last Upgrade value lowercased where the
    /// last Connection header names `upgrade`. With no websocket library
    /// uvicorn warns and serves the request as HTTP.
    pub upgrade: Option<Vec<u8>>,
}

fn group<'t>(m: &Match, text: &'t [u8], g: usize) -> &'t [u8] {
    match m.group(g) {
        Some((a, b)) => &text[usize::try_from(a).unwrap_or(0)..usize::try_from(b).unwrap_or(0)],
        None => &[],
    }
}

fn fullmatch(re: &Regex, text: &[u8]) -> Option<Match> {
    re.fullmatch(text, 0, isize::MAX).ok().flatten()
}

/// `bytes.strip()`: ASCII whitespace off both ends.
fn strip(value: &[u8]) -> &[u8] {
    let ws = |b: &u8| b" \t\n\r\x0b\x0c".contains(b);
    let start = value.iter().position(|b| !ws(b)).unwrap_or(value.len());
    let end = value.iter().rposition(|b| !ws(b)).map_or(start, |e| e + 1);
    &value[start..end]
}

/// `get_comma_header`: every value of `name` (lowercase), lowercased,
/// split at commas, each member stripped, empty members dropped.
pub fn comma_header(headers: &[Header], name: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for (found, value) in headers {
        if found == name {
            for member in value.to_ascii_lowercase().split(|&b| b == b',') {
                let member = strip(member);
                if !member.is_empty() {
                    out.push(member.to_vec());
                }
            }
        }
    }
    out
}

/// `_obsolete_line_fold` and `_decode_header_lines`: a line that starts
/// with spaces or tabs (`obs_fold_re`) joins the line before it with one
/// space; each line then fully matches `header_field_re`.
pub fn decode_header_lines(lines: &[Vec<u8>]) -> Result<Vec<Header>, Refusal> {
    let p = patterns();
    let mut folded: Vec<Vec<u8>> = Vec::with_capacity(lines.len());
    for line in lines {
        let fold = p
            .obs_fold
            .r#match(line.as_slice(), 0, isize::MAX)
            .ok()
            .flatten();
        match (fold.and_then(|m| m.span(0)), folded.last_mut()) {
            (Some(_), None) => return Err(Refusal::ContinuationAtStart),
            (Some((_, end)), Some(last)) => {
                last.push(b' ');
                last.extend_from_slice(&line[usize::try_from(end).unwrap_or(0)..]);
            }
            (None, _) => folded.push(line.clone()),
        }
    }
    folded
        .iter()
        .map(|line| {
            let m = fullmatch(&p.header_field, line).ok_or(Refusal::HeaderLine)?;
            Ok((group(&m, line, 1).to_vec(), group(&m, line, 2).to_vec()))
        })
        .collect()
}

/// `maybe_read_from_IDLE_client` after the lines are out, and `Request`:
/// the request line, the header lines, then the headers' normalization and
/// the Host rule (`http::h11_headers`, its HTTP/1.1 read as the version
/// bytes `1.1`).
pub fn read(request_line: &[u8], lines: &[Vec<u8>]) -> Result<Head, Refusal> {
    let m = fullmatch(&patterns().request_line, request_line).ok_or(Refusal::RequestLine)?;
    let (method, target, version) = (
        group(&m, request_line, 1).to_vec(),
        group(&m, request_line, 2).to_vec(),
        group(&m, request_line, 3).to_vec(),
    );
    let raw_headers = decode_header_lines(lines)?;
    let headers = h11_headers(version == b"1.1", &raw_headers).map_err(|_| Refusal::Headers)?;
    let framing = if !comma_header(&headers, b"transfer-encoding").is_empty() {
        Framing::Chunked
    } else {
        let length = comma_header(&headers, b"content-length");
        let digits = length.first().map_or(&b"0"[..], Vec::as_slice);
        let n = digits
            .iter()
            .fold(0u128, |n, d| n * 10 + u128::from(d - b'0'));
        Framing::ContentLength(n)
    };
    let from_11 = version.as_slice() >= b"1.1".as_slice();
    let keep_alive = from_11 && !comma_header(&headers, b"connection").contains(&b"close".to_vec());
    let expects_continue =
        from_11 && comma_header(&headers, b"expect").contains(&b"100-continue".to_vec());
    let switch = Switch {
        upgrade: !comma_header(&headers, b"upgrade").is_empty(),
        connect: method == b"CONNECT",
    };
    let (mut connection, mut upgrade) = (Vec::new(), None);
    for (name, value) in &headers {
        match name.as_slice() {
            b"connection" => {
                connection = value
                    .split(|&b| b == b',')
                    .map(|t| strip(&t.to_ascii_lowercase()).to_vec())
                    .collect();
            }
            b"upgrade" => upgrade = Some(value.to_ascii_lowercase()),
            _ => {}
        }
    }
    let upgrade = upgrade.filter(|_| connection.iter().any(|t| t == b"upgrade"));
    Ok(Head {
        method,
        raw: RawHead {
            target,
            headers: raw_headers,
            version,
        },
        headers,
        framing,
        keep_alive,
        expects_continue,
        switch,
        upgrade,
    })
}

impl Head {
    /// The version as `http::Version`, read as h11's keep-alive comparison
    /// reads the bytes: below `1.1` is HTTP/1.0, else HTTP/1.1 (`1.2`,
    /// `2.0` and `9.9` included). The bytes themselves stay on the
    /// `RawHead`, which the Host rule reads.
    pub fn version(&self) -> Version {
        if self.raw.version.as_slice() < b"1.1".as_slice() {
            Version::HTTP_10
        } else {
            Version::HTTP_11
        }
    }

    /// The request the app is handed: the method (every token h11 takes is
    /// a method the http crate holds), the target as a `Uri` where the http
    /// crate takes it and `/` where it does not (the `RawHead`, which
    /// `http::serve` reads first, holds it as sent), [`Head::version`], the
    /// headers h11 passes on that `HeaderValue` can hold (a value with a
    /// control byte is on the `RawHead` only), and the `RawHead`.
    ///
    /// The request is lossy: the uri falls back to `/` for a target the
    /// http crate refuses (`/?<` among them) and drops the fragment, and a
    /// header value with a control byte is dropped. Routing, the guards
    /// and every later reader of the request (the hook routes, `/mcp`)
    /// read the `RawHead`'s target and headers, never `uri()` or
    /// `headers()`.
    pub fn request(&self) -> Request<()> {
        let mut request = Request::new(());
        *request.method_mut() = Method::from_bytes(&self.method).unwrap_or_default();
        *request.uri_mut() =
            Uri::try_from(self.raw.target.as_slice()).unwrap_or_else(|_| Uri::from_static("/"));
        *request.version_mut() = self.version();
        for (name, value) in &self.headers {
            if let (Ok(name), Ok(value)) =
                (HeaderName::from_bytes(name), HeaderValue::from_bytes(value))
            {
                request.headers_mut().append(name, value);
            }
        }
        request.extensions_mut().insert(self.raw.clone());
        request
    }
}
