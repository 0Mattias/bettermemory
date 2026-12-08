//! `HTTPConnection` (`http/client.py` 839-1475): the host and port, the
//! request's bytes as `request` writes them, and `getresponse`.

use std::sync::OnceLock;
use std::time::Duration;

use super::{int_text, Error, Response, Socket};
use crate::pyre::regex::Regex;

const IDLE: &str = "Idle";
const STARTED: &str = "Request-started";
const SENT: &str = "Request-sent";

/// `_is_legal_header_name`'s pattern, which the engine refuses today
/// (`\s` in a bytes pattern, `Feature::BytesCategory`).
pub const LEGAL_NAME: &[u8] = br"[^:\s][^:\r\n]*";
/// The names whose `_is_legal_header_name` answer `pyhttp.jsonl` pins (all
/// legal): `http.client`'s own and the daemon client's. Another name
/// declines while the engine refuses [`LEGAL_NAME`].
pub const KNOWN_NAMES: [&str; 7] = [
    "Host",
    "Accept-Encoding",
    "Content-Length",
    "Transfer-Encoding",
    "Accept",
    "Content-Type",
    "Authorization",
];

/// The checks of `http/client.py` 144-159, built by the engine: a legal
/// header name (where the engine builds it), an illegal header value, a
/// URL's and a method's control characters.
fn checks() -> &'static (Option<Regex>, [Regex; 3]) {
    static BUILT: OnceLock<(Option<Regex>, [Regex; 3])> = OnceLock::new();
    BUILT.get_or_init(|| {
        let s = |p: &str| Regex::new_str(p, 0).expect("the engine builds http.client's check");
        let value = Regex::new_bytes(br"\n(?![ \t])|\r(?![ \t\n])", 0);
        let value = value.expect("the engine builds _is_illegal_header_value");
        let checks = [value, s("[\x00-\x20\x7f]"), s("[\x00-\x1f]")];
        (Regex::new_bytes(LEGAL_NAME, 0).ok(), checks)
    })
}

fn found(re: &Regex, text: &str) -> bool {
    let cps: Vec<u32> = text.chars().map(u32::from).collect();
    matches!(re.search(&cps[..], 0, isize::MAX), Ok(Some(_)))
}

/// One connection: `HTTPConnection(host, port, timeout)` over `sock`.
pub struct Connection<S: Socket> {
    pub host: String,
    /// The port's decimal text (`_get_hostport` takes any `int`).
    pub port: String,
    pub timeout: Option<Duration>,
    pub sock: S,
    /// `self.sock is not None`.
    pub connected: bool,
    pub auto_open: bool,
    state: &'static str,
    method: String,
    buffer: Vec<Vec<u8>>,
    /// `self.__response`: a reply handed out and not yet closed.
    pub(super) pending: bool,
}

impl<S: Socket> Connection<S> {
    /// `HTTPConnection.__init__`: `_get_hostport` and `_validate_host`.
    pub fn new(
        sock: S,
        host: &str,
        port: Option<i128>,
        timeout: Option<Duration>,
    ) -> Result<Self, Error> {
        let mut host = host.to_owned();
        let port = match port {
            Some(p) => p.to_string(),
            None => match (host.rfind(':'), host.rfind(']')) {
                (Some(i), j) if j.is_none_or(|j| i > j) => {
                    let tail = &host[i + 1..];
                    let port = match int_text(tail.chars().map(u32::from)) {
                        Some(t) => t,
                        None if tail.is_empty() => "80".into(),
                        _ => {
                            return Err(Error::InvalidUrl(format!(
                                "nonnumeric port: '{}'",
                                &host[i + 1..]
                            )))
                        }
                    };
                    host.truncate(i);
                    port
                }
                _ => "80".into(),
            },
        };
        if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
            host = host[1..host.len() - 1].to_owned();
        }
        if found(&checks().1[1], &host) {
            return Err(Error::InvalidUrl(
                "URL can't contain control characters".into(),
            ));
        }
        let (state, method, buffer) = (IDLE, String::new(), Vec::new());
        let (connected, auto_open, pending) = (false, true, false);
        Ok(Connection {
            host,
            port,
            timeout,
            sock,
            connected,
            auto_open,
            state,
            method,
            buffer,
            pending,
        })
    }

    /// `connect`.
    pub fn connect(&mut self) -> Result<(), Error> {
        self.sock.connect(&self.host, &self.port, self.timeout)?;
        self.connected = true;
        Ok(())
    }

    /// `close`: the reply handed out is closed with it.
    pub fn close(&mut self) {
        self.state = IDLE;
        self.connected = false;
        self.pending = false;
        self.sock.close();
    }

    /// `send`, opening the connection first under `auto_open`.
    pub fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        if !self.connected {
            if !self.auto_open {
                return Err(Error::NotConnected);
            }
            self.connect()?;
        }
        self.sock.sendall(data)
    }

    /// `putrequest(method, url, skip_host, skip_accept_encoding)`.
    pub fn putrequest(
        &mut self,
        method: &str,
        url: &str,
        skip_host: bool,
        skip_ae: bool,
    ) -> Result<(), Error> {
        if self.state != IDLE {
            return Err(Error::CannotSendRequest(self.state));
        }
        self.state = STARTED;
        if found(&checks().1[2], method) {
            return Err(Error::ValueError(
                "method can't contain control characters".into(),
            ));
        }
        self.method = method.to_owned();
        let url = if url.is_empty() { "/" } else { url };
        if found(&checks().1[1], url) {
            return Err(Error::InvalidUrl(
                "URL can't contain control characters".into(),
            ));
        }
        let line = format!("{method} {url} HTTP/1.1");
        if !line.is_ascii() {
            return Err(Error::UnicodeEncodeError);
        }
        self.buffer.push(line.into_bytes());
        if !skip_host {
            if url.starts_with("http") || !self.host.is_ascii() {
                return Err(Error::NotPorted(
                    "a Host from an absolute URL or through idna",
                ));
            }
            let mut host = self.host.clone();
            if host.contains(':') {
                if !host.starts_with('[') {
                    host = format!("[{host}]");
                }
                if let Some(i) = host.find('%') {
                    host.truncate(i);
                    host.push(']');
                }
            }
            if self.port != "80" {
                host = format!("{host}:{}", self.port);
            }
            self.putheader("Host", &host)?;
        }
        if !skip_ae {
            self.putheader("Accept-Encoding", "identity")?;
        }
        Ok(())
    }

    /// `putheader(header, value)` for one `str` value.
    pub fn putheader(&mut self, header: &str, value: &str) -> Result<(), Error> {
        if self.state != STARTED {
            return Err(Error::CannotSendHeader);
        }
        if !header.is_ascii() {
            return Err(Error::UnicodeEncodeError);
        }
        let (legal, [illegal, ..]) = checks();
        let name = header.as_bytes();
        let legal = match legal {
            Some(re) => matches!(re.fullmatch(name, 0, isize::MAX), Ok(Some(_))),
            None if KNOWN_NAMES.contains(&header) => true,
            None => return Err(Error::NotPorted("a header name the engine cannot check")),
        };
        if !legal {
            return Err(Error::ValueError("Invalid header name".into()));
        }
        let value: Vec<u8> = value
            .chars()
            .map(u8::try_from)
            .collect::<Result<_, _>>()
            .map_err(|_| Error::UnicodeEncodeError)?;
        if matches!(illegal.search(&value[..], 0, isize::MAX), Ok(Some(_))) {
            return Err(Error::ValueError("Invalid header value".into()));
        }
        self.buffer.push([name, b": ", &value].concat());
        Ok(())
    }

    /// `endheaders(body)`: the buffered lines, a blank line, then the body.
    pub fn endheaders(&mut self, body: Option<&[u8]>) -> Result<(), Error> {
        if self.state != STARTED {
            return Err(Error::CannotSendHeader);
        }
        self.state = SENT;
        self.buffer.extend([Vec::new(), Vec::new()]);
        let head = std::mem::take(&mut self.buffer).join(&b"\r\n"[..]);
        self.send(&head)?;
        match body {
            Some(b) if !b.is_empty() => self.send(b),
            _ => Ok(()),
        }
    }

    /// `request(method, url, body, headers)` with `bytes` or no body.
    pub fn request(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<(), Error> {
        let named = |n: &str| headers.iter().any(|(k, _)| k.to_ascii_lowercase() == n);
        self.putrequest(method, url, named("host"), named("accept-encoding"))?;
        if !named("content-length") && !named("transfer-encoding") {
            let expects = ["PATCH", "POST", "PUT"].contains(&method.to_ascii_uppercase().as_str());
            match body {
                Some(b) => self.putheader("Content-Length", &b.len().to_string())?,
                None if expects => self.putheader("Content-Length", "0")?,
                None => {}
            }
        }
        for (k, v) in headers {
            self.putheader(k, v)?;
        }
        self.endheaders(body)
    }

    /// `getresponse`: the reply to the request sent, its head read. A
    /// reply that closes the connection closes it here; one that does not
    /// is held until it is read to its end.
    pub fn getresponse(&mut self) -> Result<Response<'_, S>, Error> {
        if self.state != SENT || self.pending {
            return Err(Error::ResponseNotReady(self.state));
        }
        let method = self.method.clone();
        let mut response = Response::new(self, &method);
        if let Err(e) = response.begin() {
            if e.is_connection_error() {
                response.conn.close();
            }
            return Err(e);
        }
        response.conn.state = IDLE;
        if response.will_close {
            // `close()`; the socket stays open for the reply's file.
            response.conn.connected = false;
        } else {
            response.attached = true;
        }
        Ok(response)
    }
}
