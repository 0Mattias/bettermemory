//! The connection reader on the daemon's listener: uvicorn's h11 cycle
//! (`h11_impl.py` 172-279, 386-540) as far as the daemon's app needs it,
//! over [`h11::Reader`] and the send side of [`h11_write`], in front of
//! uvicorn's `ProxyHeadersMiddleware` ([`forwarded_scheme`]).
//!
//! One task per connection reads a head as h11 reads it, answers h11's 400
//! (`http::h11_refusal`) to a head h11 refuses and closes, sends `100
//! Continue` to a client waiting for it before its body is read, reads a
//! Content-Length body to its end (at most one byte past the 4 MiB cap
//! every route that reads a body holds, after which the app's 413 is sent
//! and the connection closed), hands the app the request with its
//! [`RawHead`](crate::http::RawHead) and, where a trusted client names one,
//! its [`Scheme`], and writes the reply: the status line and the app's
//! headers, `connection: close` where the connection does not stay open,
//! the body framed by its Content-Length (chunked where it has none), no
//! body for HEAD. A connection stays open for the next request while both
//! sides keep it alive, and closes after `TIMEOUT_KEEP_ALIVE_SECONDS` idle
//! or at the stop. A chunked request body is answered 501 (unit
//! h11chunked).

use std::future::{poll_fn, Future};
use std::net::IpAddr;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use ::http::{Method, Request, Version};
use axum::body::Body;
use axum::Router;
use bettermemory_core::daemon_guards::{Header, Reply, MAX_BODY_BYTES};
use http_body_util::BodyExt;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tower::ServiceExt;

use crate::h11::{comma_header, Event, Framing as ReadFraming, Head, Reader, ServerEvent, State};
use crate::h11_write::{
    normalize_and_validate, set_comma_header, status_phrase, write_any_response, BodyWriter,
    Framing, Headers, Response,
};
use crate::http::{h11_refusal, Scheme};

/// uvicorn's `timeout_keep_alive` default.
pub const TIMEOUT_KEEP_ALIVE_SECONDS: u64 = 5;

/// How much of a body is read before the app answers: one byte past the
/// cap, which every capped route and `/mcp` refuse.
const BODY_READ_LIMIT: usize = MAX_BODY_BYTES as usize + 1;

/// `str.strip()` of a latin-1 text: the code points to 0xFF Python counts
/// as whitespace.
fn py_strip(text: &[u8]) -> &[u8] {
    let ws = |b: &u8| matches!(b, b'\t'..=b'\r' | 0x1c..=0x20 | 0x85 | 0xa0);
    let start = text.iter().position(|b| !ws(b)).unwrap_or(text.len());
    let end = text.iter().rposition(|b| !ws(b)).map_or(start, |e| e + 1);
    &text[start..end]
}

/// `_TrustedHosts.__contains__` over `forwarded_allow_ips`: `*` trusts
/// every client, else an entry (stripped) that names the client's address.
/// A network entry (`10.0.0.0/8`) is not read and trusts nobody.
pub fn trusted(client: IpAddr, forwarded_allow_ips: &str) -> bool {
    forwarded_allow_ips
        .split(',')
        .map(str::trim)
        .any(|entry| entry == "*" || entry.parse::<IpAddr>().is_ok_and(|named| named == client))
}

/// `ProxyHeadersMiddleware`'s scheme for an HTTP scope: where the client
/// is trusted, the last `x-forwarded-proto` value, latin-1 and stripped,
/// when it is `http`, `https`, `ws` or `wss`.
pub fn forwarded_scheme(
    client: IpAddr,
    forwarded_allow_ips: &str,
    headers: &[Header],
) -> Option<String> {
    if !trusted(client, forwarded_allow_ips) {
        return None;
    }
    let (_, value) = headers
        .iter()
        .rev()
        .find(|(n, _)| n == b"x-forwarded-proto")?;
    let proto = py_strip(value);
    let proto = std::str::from_utf8(proto).ok()?;
    ["http", "https", "ws", "wss"]
        .contains(&proto)
        .then(|| proto.to_owned())
}

/// What every connection shares.
#[derive(Clone)]
pub struct Served {
    pub app: Router,
    /// `forwarded_allow_ips`.
    pub forwarded_allow_ips: String,
    /// Set once the daemon stops: idle connections close.
    pub stop: watch::Receiver<bool>,
}

async fn write_all(stream: &TcpStream, mut bytes: &[u8]) -> std::io::Result<()> {
    while !bytes.is_empty() {
        stream.writable().await?;
        match stream.try_write(bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn read_some(stream: &TcpStream, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        stream.readable().await?;
        match stream.try_read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
    }
}

/// The first of two futures to finish; `None` where `other` did.
pub(crate) async fn unless<T>(
    main: impl Future<Output = T>,
    other: impl Future<Output = ()>,
) -> Option<T> {
    let (mut main, mut other) = (pin!(main), pin!(other));
    poll_fn(|cx| {
        if let Poll::Ready(v) = main.as_mut().poll(cx) {
            return Poll::Ready(Some(v));
        }
        other.as_mut().poll(cx).map(|()| None)
    })
    .await
}

async fn stopped(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

/// Feeds the reader the next bytes; false where the connection is done.
async fn feed(stream: &TcpStream, reader: &mut Reader, buf: &mut [u8], served: &Served) -> bool {
    let (idle_bytes, _) = reader.trailing_data();
    let idle = reader.state() == State::Idle && idle_bytes.is_empty();
    if idle && *served.stop.borrow() {
        return false;
    }
    let read = if idle {
        let keep_alive = tokio::time::timeout(
            Duration::from_secs(TIMEOUT_KEEP_ALIVE_SECONDS),
            read_some(stream, buf),
        );
        match unless(keep_alive, stopped(served.stop.clone())).await {
            Some(Ok(read)) => read,
            _ => return false,
        }
    } else {
        read_some(stream, buf).await
    };
    match read {
        Ok(n) => reader.receive_data(&buf[..n]).is_ok(),
        Err(_) => reader.receive_data(b"").is_ok(),
    }
}

/// Serves one connection until it closes.
pub async fn connection(stream: TcpStream, client: IpAddr, served: Served) {
    let mut reader = Reader::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match reader.next_event() {
            Event::NeedData => {
                if !feed(&stream, &mut reader, &mut buf, &served).await {
                    return;
                }
            }
            Event::Request(head) => {
                let keep = cycle(&stream, &mut reader, &mut buf, client, &served, *head).await;
                if !keep || reader.start_next_cycle().is_err() {
                    return;
                }
            }
            Event::Paused => {
                if reader.start_next_cycle().is_err() {
                    return;
                }
            }
            Event::Refused(_) => {
                let _ = write_all(&stream, &reply_bytes(&h11_refusal())).await;
                return;
            }
            Event::Declined(unit) => {
                let reply = bettermemory_core::daemon_guards::plain(
                    501,
                    &format!("Not ported: {unit}"),
                    None,
                );
                let _ = write_all(&stream, &reply_bytes(&reply)).await;
                return;
            }
            Event::Data(_) | Event::EndOfMessage | Event::Closed => return,
        }
    }
}

/// `_clean_up_response_headers_for_sending` over the app's headers: a
/// body without a Content-Length is chunked for a client from HTTP/1.1
/// (`Transfer-Encoding: chunked`), else read to the close (the length and
/// any Transfer-Encoding dropped, the connection closed); a connection
/// that does not stay open says `Connection: close`, its other values
/// kept but `keep-alive`, sorted.
fn cleaned(
    pairs: &[(Vec<u8>, Vec<u8>)],
    http_11: bool,
    keep_alive: bool,
) -> Option<(Headers, Framing, bool)> {
    let mut headers = normalize_and_validate(pairs).ok()?;
    let length = comma_values(&headers, b"content-length");
    let app_closes = comma_values(&headers, b"connection").contains(&b"close".to_vec());
    let (mut framing, mut close) = (Framing::Http10, !keep_alive || app_closes);
    if let [n] = length.as_slice() {
        framing = Framing::ContentLength(std::str::from_utf8(n).ok()?.parse().ok()?);
    } else if http_11 {
        headers = set_comma_header(&headers, b"transfer-encoding", &[b"chunked"]).ok()?;
        framing = Framing::Chunked;
    } else {
        headers = set_comma_header(&headers, b"transfer-encoding", &[] as &[&[u8]]).ok()?;
        close = true;
    }
    if close {
        let mut values = comma_values(&headers, b"connection");
        values.retain(|v| v != b"keep-alive");
        values.push(b"close".to_vec());
        values.sort();
        values.dedup();
        headers = set_comma_header(&headers, b"connection", &values).ok()?;
    }
    Some((headers, framing, !close))
}

/// `get_comma_header`: each value of `name`, lowercased, split at commas
/// and stripped, empty members dropped.
fn comma_values(headers: &Headers, name: &[u8]) -> Vec<Vec<u8>> {
    let pairs: Vec<Header> = headers
        .items()
        .iter()
        .map(|h| (h.name().to_vec(), h.value().to_vec()))
        .collect();
    comma_header(&pairs, name)
}

/// A response written whole: the status line, the headers and the body
/// through its framing's writer (none for HEAD).
fn written(
    status: u16,
    headers: Headers,
    framing: Framing,
    body: &[u8],
    head: bool,
) -> Option<Vec<u8>> {
    let phrase = status_phrase(i64::from(status)).unwrap_or_default();
    let response =
        Response::with_headers(i64::from(status), headers, phrase, b"1.1", false).ok()?;
    let mut out = Vec::new();
    write_any_response(&response, &mut |b| out.extend_from_slice(b)).ok()?;
    if !head {
        let mut writer = BodyWriter::of(framing);
        let mut write = |b: &[u8]| out.extend_from_slice(b);
        if !body.is_empty() {
            writer.send_data(body, &mut write).ok()?;
        }
        writer.send_eom(&Headers::default(), &mut write).ok()?;
    }
    Some(out)
}

/// A reply sent before any app runs: uvicorn's 400 to a head h11 refuses
/// (no request version is known, so the body is read to the close), or
/// this build's 501.
fn reply_bytes(reply: &Reply) -> Vec<u8> {
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = reply
        .headers
        .iter()
        .filter(|(n, _)| *n != "content-length")
        .map(|(n, v)| (n.as_bytes().to_vec(), v.as_bytes().to_vec()))
        .collect();
    cleaned(&pairs, false, false)
        .and_then(|(h, f, _)| written(reply.status, h, f, &reply.body, false))
        .unwrap_or_default()
}

/// One request and its reply; whether the connection stays open.
async fn cycle(
    stream: &TcpStream,
    reader: &mut Reader,
    buf: &mut [u8],
    client: IpAddr,
    served: &Served,
    head: Head,
) -> bool {
    if reader.waiting_for_continue() && head.framing != ReadFraming::ContentLength(0) {
        let continued =
            reader.process_server_event(ServerEvent::InformationalResponse { status: 100 });
        if continued.is_err()
            || write_all(stream, b"HTTP/1.1 100 Continue\r\n\r\n")
                .await
                .is_err()
        {
            return false;
        }
    }
    let (mut body, mut whole) = (Vec::new(), false);
    loop {
        match reader.next_event() {
            Event::Data(data) => {
                body.extend_from_slice(&data);
                if body.len() >= BODY_READ_LIMIT {
                    body.truncate(BODY_READ_LIMIT);
                    break;
                }
            }
            Event::EndOfMessage => {
                whole = true;
                break;
            }
            Event::NeedData => {
                if !feed(stream, reader, buf, served).await {
                    return false;
                }
            }
            // The client went away inside its body, or sent what h11
            // refuses there: nobody reads a reply.
            _ => return false,
        }
    }
    let mut request = head.request().map(|()| Body::from(body));
    if let Some(scheme) = forwarded_scheme(client, &served.forwarded_allow_ips, &head.headers) {
        request.extensions_mut().insert(Scheme(scheme));
    }
    let keep_alive = head.keep_alive && whole && !*served.stop.borrow();
    respond(stream, reader, request, keep_alive, served).await && keep_alive
}

/// The app's reply to `request`, written; false where the write failed.
async fn respond(
    stream: &TcpStream,
    reader: &mut Reader,
    request: Request<Body>,
    keep_alive: bool,
    served: &Served,
) -> bool {
    let is_head = request.method() == Method::HEAD;
    let http_10 = request.version() == Version::HTTP_10;
    let Ok(response) = served.app.clone().oneshot(request).await;
    let (parts, body) = response.into_parts();
    let Ok(collected) = body.collect().await else {
        return false;
    };
    let bytes = collected.to_bytes();
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = parts
        .headers
        .iter()
        .map(|(n, v)| (n.as_str().as_bytes().to_vec(), v.as_bytes().to_vec()))
        .collect();
    // HEAD chooses its headers as GET does.
    let Some((headers, framing, keep_alive)) = cleaned(&pairs, !http_10, keep_alive) else {
        return false;
    };
    let status = parts.status.as_u16();
    if reader
        .process_server_event(ServerEvent::Response { status, keep_alive })
        .is_err()
    {
        return false;
    }
    let Some(out) = written(status, headers, framing, &bytes, is_head) else {
        return false;
    };
    let _ = reader.process_server_event(ServerEvent::Data);
    let _ = reader.process_server_event(ServerEvent::EndOfMessage);
    write_all(stream, &out).await.is_ok()
}
