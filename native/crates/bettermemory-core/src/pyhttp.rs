//! CPython 3.13.13's `http.client` as the daemon client uses it: one
//! connection's requests and the replies read off it (native/README.md,
//! "CPython's HTTP client response reader"). The socket is the
//! [`Socket`] trait; [`StdSocket`] is the machine's.
//!
//! - [`message`]: `_read_headers` and the header block through
//!   `email.feedparser`'s rules (`headerRE`, `NLCRE_crack`, `NLCRE_eol`);
//! - [`response`]: `HTTPResponse`: `begin`, `_read_status`,
//!   `_check_close`, `read`, the chunked reader and `_safe_read`;
//! - [`connection`]: `HTTPConnection`: `_get_hostport`, `connect`,
//!   `putrequest`, `putheader`, `endheaders`, `request`, `getresponse`.

pub mod connection;
pub mod message;
pub mod response;

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub use connection::Connection;
pub use response::Response;

/// `_MAXLINE`: the longest line read, its end included.
pub const MAXLINE: usize = 65536;
/// `_MAXHEADERS`: lines of one header block, its blank line included.
pub const MAXHEADERS: usize = 100;
/// The interim (100) replies and the trailer lines one reply may hold
/// (stated differences D1 and D2; the reference does not bound them).
pub const MAX_INTERIM: usize = 1000;
/// `io.DEFAULT_BUFFER_SIZE`: what one fill of the buffer asks of `recv`.
const BUFFER: usize = 8192;

/// An exception the reference raises, by its class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// An `OSError` of the socket: its class (`TimeoutError`,
    /// `ConnectionRefusedError`, `gaierror`, ...) and its text.
    Os(String, String),
    RemoteDisconnected,
    /// `BadStatusLine(line)`, the line as latin-1 bytes.
    BadStatusLine(Vec<u8>),
    /// `LineTooLong(line_type)`.
    LineTooLong(&'static str),
    UnknownProtocol(Vec<u8>),
    /// `IncompleteRead(partial, expected)`, `expected` in decimal.
    IncompleteRead(Vec<u8>, Option<String>),
    /// A plain `HTTPException` with this text.
    Http(String),
    ValueError(String),
    InvalidUrl(String),
    UnicodeEncodeError,
    NotConnected,
    CannotSendRequest(&'static str),
    CannotSendHeader,
    ResponseNotReady(&'static str),
    /// An input the port does not read (`idna`, an absolute URL).
    NotPorted(&'static str),
}

impl Error {
    /// The exception's class name.
    pub fn class(&self) -> &str {
        match self {
            Error::Os(class, _) => class,
            Error::RemoteDisconnected => "RemoteDisconnected",
            Error::BadStatusLine(_) => "BadStatusLine",
            Error::LineTooLong(_) => "LineTooLong",
            Error::UnknownProtocol(_) => "UnknownProtocol",
            Error::IncompleteRead(..) => "IncompleteRead",
            Error::Http(_) => "HTTPException",
            Error::ValueError(_) => "ValueError",
            Error::InvalidUrl(_) => "InvalidURL",
            Error::UnicodeEncodeError => "UnicodeEncodeError",
            Error::NotConnected => "NotConnected",
            Error::CannotSendRequest(_) => "CannotSendRequest",
            Error::CannotSendHeader => "CannotSendHeader",
            Error::ResponseNotReady(_) => "ResponseNotReady",
            Error::NotPorted(_) => "NotPorted",
        }
    }

    /// The exception's `args`, each as latin-1 bytes (an `OSError`'s and
    /// the request checks' texts are left out: they hold the host's words
    /// or a `repr`).
    pub fn args(&self) -> Vec<Vec<u8>> {
        let one = |t: &[u8]| vec![t.to_vec()];
        match self {
            Error::RemoteDisconnected => one(b"Remote end closed connection without response"),
            Error::BadStatusLine(t) | Error::UnknownProtocol(t) | Error::IncompleteRead(t, _) => {
                one(t)
            }
            Error::LineTooLong(kind) => {
                one(format!("got more than {MAXLINE} bytes when reading {kind}").as_bytes())
            }
            Error::Http(t) => one(t.as_bytes()),
            Error::CannotSendRequest(s) | Error::ResponseNotReady(s) => one(s.as_bytes()),
            _ => Vec::new(),
        }
    }

    /// Whether the class is a `ConnectionError`, which `getresponse`
    /// answers by closing the connection.
    pub fn is_connection_error(&self) -> bool {
        matches!(self, Error::RemoteDisconnected)
            || matches!(self, Error::Os(c, _) if c.starts_with("Connection") || c == "BrokenPipeError")
    }
}

/// The calls `http.client` makes of a socket. Each timeout is the
/// socket's: it bounds one `connect`, one `recv` or one whole `sendall`
/// (since 3.5 the total time to send all the data), never a whole reply.
pub trait Socket {
    /// `socket.create_connection((host, port), timeout)`, replacing any
    /// connection held; `port` is the decimal text of a Python `int`.
    fn connect(&mut self, host: &str, port: &str, timeout: Option<Duration>) -> Result<(), Error>;
    /// `recv_into`: the bytes read, 0 at the end of the stream.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error>;
    fn sendall(&mut self, data: &[u8]) -> Result<(), Error>;
    fn set_timeout(&mut self, timeout: Option<Duration>) -> Result<(), Error>;
    /// The last reference closed: the connection and its reply's file.
    fn close(&mut self) {}
}

/// The machine's socket: a `std::net::TcpStream`, a name resolved by
/// std's resolver.
#[derive(Debug, Default)]
pub struct StdSocket {
    stream: Option<TcpStream>,
    timeout: Option<Duration>,
}

fn os(e: &std::io::Error) -> Error {
    let class = match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "TimeoutError",
        ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        ErrorKind::ConnectionReset => "ConnectionResetError",
        ErrorKind::ConnectionAborted => "ConnectionAbortedError",
        ErrorKind::BrokenPipe => "BrokenPipeError",
        _ => "OSError",
    };
    Error::Os(class.into(), e.to_string())
}

fn timed_out() -> Error {
    Error::Os("TimeoutError".into(), "timed out".into())
}

/// One socket call as CPython's `sock_call` makes it (PEP 475): `op` is
/// called again after `Interrupted`, each time bounded by what is left
/// before `deadline` (`bound` sets the socket's wait), and `TimeoutError`
/// once nothing is left.
fn sock_call<T>(
    deadline: Option<Instant>,
    mut bound: impl FnMut(Duration) -> std::io::Result<()>,
    mut op: impl FnMut() -> std::io::Result<T>,
) -> Result<T, Error> {
    loop {
        match op() {
            Err(e) if e.kind() == ErrorKind::Interrupted => {
                if let Some(d) = deadline {
                    let left = d.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(timed_out());
                    }
                    bound(left).map_err(|e| os(&e))?;
                }
            }
            got => return got.map_err(|e| os(&e)),
        }
    }
}

/// `sendall`'s loop over a non-blocking `s`: each write sends what fits;
/// where nothing fits, one byte is written blocking, its wait bounded by
/// what is left before `deadline` (the `poll` CPython makes before a
/// `send`).
fn send_by(s: &TcpStream, data: &[u8], deadline: Instant) -> Result<(), Error> {
    let mut rest = data;
    while !rest.is_empty() {
        let n = match (&*s).write(rest) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(timed_out());
                }
                let wait = s
                    .set_nonblocking(false)
                    .and_then(|()| s.set_write_timeout(Some(left)));
                wait.map_err(|e| os(&e))?;
                let bound = |left| s.set_write_timeout(Some(left));
                let one = sock_call(Some(deadline), bound, || (&*s).write(&rest[..1]));
                s.set_nonblocking(true).map_err(|e| os(&e))?;
                one?
            }
            Err(e) => return Err(os(&e)),
        };
        if n == 0 {
            return Err(os(&ErrorKind::WriteZero.into()));
        }
        rest = &rest[n..];
    }
    Ok(())
}

impl StdSocket {
    fn stream(&mut self) -> Result<&mut TcpStream, Error> {
        let closed = || Error::Os("OSError".into(), "Bad file descriptor".into());
        self.stream.as_mut().ok_or_else(closed)
    }
}

impl Socket for StdSocket {
    fn connect(&mut self, host: &str, port: &str, timeout: Option<Duration>) -> Result<(), Error> {
        self.stream = None;
        let gai = |t: String| Error::Os("gaierror".into(), t);
        if timeout == Some(Duration::ZERO) {
            return Err(Error::NotPorted(
                "a timeout of zero (a non-blocking socket)",
            ));
        }
        // A port outside 0-65535 is refused before any connection, on
        // every system (stated difference D3).
        let port: u16 = port
            .parse()
            .map_err(|_| gai(format!("port {port} out of range")))?;
        let addrs = (host, port)
            .to_socket_addrs()
            .map_err(|e| gai(e.to_string()))?;
        let mut last = gai("getaddrinfo returns an empty list".into());
        for addr in addrs {
            let tried = match timeout {
                Some(t) => TcpStream::connect_timeout(&addr, t),
                None => TcpStream::connect(addr),
            };
            match tried {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    self.stream = Some(stream);
                    return self.set_timeout(timeout);
                }
                Err(e) => last = os(&e),
            }
        }
        Err(last)
    }

    /// `sock_recv`: one wait of at most the timeout, an interrupted wait
    /// resumed for what is left of it.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        let (timeout, deadline) = (self.timeout, self.timeout.map(|t| Instant::now() + t));
        let s: &TcpStream = self.stream()?;
        let cut = std::cell::Cell::new(false);
        let bound = |left| {
            cut.set(true);
            s.set_read_timeout(Some(left))
        };
        let got = sock_call(deadline, bound, || (&*s).read(buf));
        if cut.get() {
            s.set_read_timeout(timeout).map_err(|e| os(&e))?;
        }
        got
    }

    /// `sock_sendall`: what fits sent at once, each wait for room bounded
    /// by what is left of one deadline (the whole send takes at most the
    /// timeout, as since 3.5), an interrupted call made again.
    fn sendall(&mut self, data: &[u8]) -> Result<(), Error> {
        let timeout = self.timeout;
        let s: &TcpStream = self.stream()?;
        let Some(t) = timeout else {
            return sock_call(None, |_| Ok(()), || (&*s).write_all(data));
        };
        let deadline = Instant::now() + t;
        s.set_nonblocking(true).map_err(|e| os(&e))?;
        let sent = send_by(s, data, deadline);
        let restored = s
            .set_nonblocking(false)
            .and_then(|()| s.set_write_timeout(timeout))
            .map_err(|e| os(&e));
        sent.and(restored)
    }

    fn set_timeout(&mut self, timeout: Option<Duration>) -> Result<(), Error> {
        self.timeout = timeout;
        let s = self.stream()?;
        s.set_read_timeout(timeout)
            .and_then(|()| s.set_write_timeout(timeout))
            .map_err(|e| os(&e))
    }

    fn close(&mut self) {
        self.stream = None;
    }
}

/// `sock.makefile("rb")`: CPython 3.13.13's C `BufferedReader`
/// (`Modules/_io/bufferedio.c`, a buffer of [`BUFFER`] bytes) over
/// `SocketIO`, asking `recv` for the sizes it asks for, so that the bytes
/// it holds past a reply are the reference's. A read that timed out leaves
/// it refusing every later read, as `SocketIO` does.
#[derive(Debug, Default)]
pub struct Fp {
    /// The buffer, [`BUFFER`] bytes once first filled.
    buf: Vec<u8>,
    pos: usize,
    /// `read_end`, `None` for -1 (no valid buffer).
    read_end: Option<usize>,
    timed_out: bool,
}

/// The most one direct `recv` of `read(n)` asks for (`MINUS_LAST_BLOCK`
/// of what is left, at most this): memory follows what arrives, never `n`
/// alone. A whole number of buffers, so where the direct reads stop is
/// the reference's.
const DIRECT: usize = 128 * BUFFER;

/// `_bufferedreader_raw_read`: `SocketIO.readinto` into `into`.
fn raw_read(sock: &mut dyn Socket, timed_out: &mut bool, into: &mut [u8]) -> Result<usize, Error> {
    if *timed_out {
        return Err(Error::Os(
            "OSError".into(),
            "cannot read from timed out object".into(),
        ));
    }
    let got = sock.recv(into);
    if let Err(Error::Os(c, _)) = &got {
        *timed_out = c == "TimeoutError";
    }
    got
}

impl Fp {
    /// `READAHEAD`: the bytes held and not yet read.
    fn readahead(&self) -> usize {
        self.read_end.map_or(0, |e| e - self.pos)
    }

    /// `_bufferedreader_fill_buffer`: one `recv` of the room after
    /// `read_end` (the whole buffer when it is not valid).
    fn fill(&mut self, sock: &mut dyn Socket) -> Result<usize, Error> {
        self.buf.resize(BUFFER, 0);
        let start = self.read_end.unwrap_or(0);
        let n = raw_read(sock, &mut self.timed_out, &mut self.buf[start..])?;
        if n > 0 {
            self.read_end = Some(start + n);
        }
        Ok(n)
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        self.pos += n;
        self.buf[self.pos - n..self.pos].to_vec()
    }

    /// `readline(limit)` (`_buffered_readline`): through the first `\n`,
    /// at most `limit` bytes. What the buffer holds is taken first; each
    /// later `recv` asks for a whole buffer.
    pub fn readline(&mut self, sock: &mut dyn Socket, mut limit: usize) -> Result<Vec<u8>, Error> {
        let n = self.readahead().min(limit);
        let held = &self.buf[self.pos..self.pos + n];
        if let Some(i) = held.iter().position(|&b| b == b'\n') {
            return Ok(self.take(i + 1));
        }
        if n == limit {
            return Ok(self.take(n));
        }
        let mut line = self.take(n);
        limit -= n;
        loop {
            self.read_end = None;
            let got = self.fill(sock)?;
            if got == 0 {
                return Ok(line);
            }
            let n = got.min(limit);
            if let Some(i) = self.buf[..n].iter().position(|&b| b == b'\n') {
                self.pos = i + 1;
                line.extend_from_slice(&self.buf[..=i]);
                return Ok(line);
            }
            line.extend_from_slice(&self.buf[..n]);
            self.pos = n;
            if n == limit {
                return Ok(line);
            }
            limit -= n;
        }
    }

    /// `read(n)`: `n` bytes or what arrived before the end of the stream
    /// (`_bufferedreader_read_fast`, then `_bufferedreader_read_generic`:
    /// what is held, direct `recv`s of whole buffers, then fills for the
    /// rest); `read()` with `None` (`_bufferedreader_read_all`: what is
    /// held, then `recv`s of a buffer to the end).
    pub fn read(&mut self, sock: &mut dyn Socket, n: Option<u64>) -> Result<Vec<u8>, Error> {
        let held = self.readahead();
        let Some(n) = n else {
            let mut out = self.take(held);
            self.read_end = None;
            let mut chunk = vec![0; BUFFER];
            loop {
                match raw_read(sock, &mut self.timed_out, &mut chunk)? {
                    0 => return Ok(out),
                    k => out.extend_from_slice(&chunk[..k]),
                }
            }
        };
        if n <= held as u64 {
            return Ok(self.take(n as usize));
        }
        let mut out = self.take(held);
        let mut remaining = n - held as u64;
        self.read_end = None;
        loop {
            let whole = remaining & !(BUFFER as u64 - 1);
            if whole == 0 {
                break;
            }
            let ask = usize::try_from(whole).map_or(DIRECT, |w| w.min(DIRECT));
            let at = out.len();
            out.resize(at + ask, 0);
            let k = raw_read(sock, &mut self.timed_out, &mut out[at..]);
            out.truncate(at + *k.as_ref().unwrap_or(&0));
            match k? {
                0 => return Ok(out),
                k => remaining -= k as u64,
            }
        }
        self.pos = 0;
        self.read_end = Some(0);
        while remaining > 0 {
            let got = self.fill(sock)?;
            if got == 0 {
                return Ok(out);
            }
            let k = got.min(remaining as usize);
            out.extend(self.take(k));
            remaining -= k as u64;
        }
        Ok(out)
    }
}

/// `int(text)` of a `str` of these code points, as canonical decimal text.
pub fn int_text(cps: impl IntoIterator<Item = u32>) -> Option<String> {
    let cps: Vec<u32> = cps.into_iter().collect();
    match crate::pyvalue::int_from_str(&cps) {
        Ok(crate::pyvalue::PyValue::Int(ref t)) => Some(t.clone()),
        _ => None,
    }
}

/// `str.split(None, maxsplit)` over latin-1 text, `str.isspace` spaces.
pub fn split_ws(text: &[u8], maxsplit: usize) -> Vec<&[u8]> {
    let space = |b: u8| crate::unicode::is_space(u32::from(b));
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        while i < text.len() && space(text[i]) {
            i += 1;
        }
        if i == text.len() {
            break;
        }
        if out.len() == maxsplit {
            out.push(&text[i..]);
            break;
        }
        let start = i;
        while i < text.len() && !space(text[i]) {
            i += 1;
        }
        out.push(&text[start..i]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interrupted() -> std::io::Error {
        ErrorKind::Interrupted.into()
    }

    #[test]
    fn an_interrupted_call_is_made_again_for_what_is_left_of_its_wait() {
        let mut calls = 0;
        let mut bounds = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        let got = sock_call(
            Some(deadline),
            |left| {
                bounds.push(left);
                Ok(())
            },
            || {
                calls += 1;
                if calls < 3 {
                    Err(interrupted())
                } else {
                    Ok(5)
                }
            },
        );
        assert_eq!((got, calls), (Ok(5), 3));
        assert_eq!(bounds.len(), 2);
        assert!(bounds.iter().all(|b| *b <= Duration::from_secs(60)));
        // Without a timeout nothing bounds the wait; past the deadline the
        // call is TimeoutError.
        let mut calls = 0;
        let got = sock_call(
            None,
            |_| unreachable!(),
            || {
                calls += 1;
                if calls < 2 {
                    Err(interrupted())
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(got, Ok(()));
        let past = Instant::now();
        let got: Result<(), Error> = sock_call(Some(past), |_| Ok(()), || Err(interrupted()));
        assert_eq!(got, Err(timed_out()));
        // Any other error is the call's answer.
        let got: Result<(), Error> =
            sock_call(None, |_| Ok(()), || Err(ErrorKind::ConnectionReset.into()));
        assert!(matches!(got, Err(Error::Os(c, _)) if c == "ConnectionResetError"));
    }
}
