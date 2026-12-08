//! `HTTPResponse` (`http/client.py` 257-672): the status line, the 100
//! Continue skip, the framing and the body reads.

use super::message::{self, Message};
use super::{int_text, split_ws, Connection, Error, Fp, Socket, MAXLINE, MAX_INTERIM};
use crate::unicode::py_strip;

/// `_MIN_READ_BUF_SIZE`: the first read of `_safe_read`.
const MIN_READ_BUF_SIZE: u64 = 1 << 20;

/// `self.length`: the body bytes left, exact past `u64` as the decimal
/// text of the `Content-Length` with the bytes taken since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    Count(u64),
    Past(String, u64),
}

impl Left {
    fn take(&mut self, n: usize) {
        match self {
            Left::Count(c) => *c -= n as u64,
            Left::Past(_, t) => *t += n as u64,
        }
    }

    /// The bytes still expected after `got` more arrived.
    fn missing(&self, got: usize) -> String {
        match self {
            Left::Count(c) => (c - got as u64).to_string(),
            Left::Past(text, t) => minus(text, t + got as u64),
        }
    }
}

/// `text - n` for a decimal text above `u64::MAX`.
fn minus(text: &str, n: u64) -> String {
    let mut digits: Vec<u8> = text.bytes().map(|b| b - b'0').collect();
    let mut borrow = u128::from(n);
    for d in digits.iter_mut().rev() {
        let sub = (borrow % 10) as u8;
        borrow /= 10;
        if *d >= sub {
            *d -= sub;
        } else {
            *d += 10 - sub;
            borrow += 1;
        }
    }
    let s: String = digits.iter().map(|d| char::from(b'0' + d)).collect();
    s.trim_start_matches('0').to_owned()
}

/// One reply read off a connection's socket.
pub struct Response<'c, S: Socket> {
    pub(super) conn: &'c mut Connection<S>,
    pub(super) fp: Option<Fp>,
    pub(super) attached: bool,
    head: bool,
    pub status: u16,
    pub reason: Vec<u8>,
    /// 10 or 11.
    pub version: u8,
    pub headers: Message,
    pub chunked: bool,
    pub chunk_left: Option<i128>,
    pub length: Option<Left>,
    pub will_close: bool,
}

impl<S: Socket> Drop for Response<'_, S> {
    fn drop(&mut self) {
        self.conn.pending = self.attached && self.fp.is_some();
        if !self.conn.connected {
            self.conn.sock.close();
        }
    }
}

/// `int(line, 16)` of a chunk-size line's bytes, saturated at 2**100 (no
/// stream reaches it): ASCII spaces around, a sign, `0x`, underscores.
fn int16(line: &[u8]) -> Option<i128> {
    let space = |b: &u8| b" \t\n\x0b\x0c\r".contains(b);
    let start = line.iter().position(|b| !space(b)).unwrap_or(line.len());
    let end = line
        .iter()
        .rposition(|b| !space(b))
        .map_or(start, |e| e + 1);
    let t = &line[start..end];
    let (neg, t) = match t.first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let t = match t {
        [b'0', b'x' | b'X', rest @ ..] => rest.strip_prefix(b"_").unwrap_or(rest),
        _ => t,
    };
    let mut v: i128 = 0;
    for part in t.split(|&b| b == b'_') {
        if part.is_empty() {
            return None;
        }
        for &b in part {
            let d = char::from(b).to_digit(16)?;
            v = (v * 16 + i128::from(d)).min(1 << 100);
        }
    }
    Some(if neg { -v } else { v })
}

impl<'c, S: Socket> Response<'c, S> {
    pub(super) fn new(conn: &'c mut Connection<S>, method: &str) -> Self {
        Response {
            conn,
            fp: Some(Fp::default()),
            attached: false,
            head: method == "HEAD",
            status: 0,
            reason: Vec::new(),
            version: 0,
            headers: Message::default(),
            chunked: false,
            chunk_left: None,
            length: None,
            will_close: false,
        }
    }

    fn fp(&mut self) -> (&mut Fp, &mut dyn Socket) {
        (
            self.fp.as_mut().expect("an open reply"),
            &mut self.conn.sock,
        )
    }

    /// `_read_status`: version, status and reason of one status line.
    fn read_status(&mut self) -> Result<(Vec<u8>, i64, Vec<u8>), Error> {
        let (fp, sock) = self.fp();
        let line = fp.readline(sock, MAXLINE + 1)?;
        if line.len() > MAXLINE {
            return Err(Error::LineTooLong("status line"));
        }
        if line.is_empty() {
            return Err(Error::RemoteDisconnected);
        }
        let parts = split_ws(&line, 2);
        let (version, status, reason) = match parts.len() {
            3 => (parts[0], parts[1], parts[2]),
            2 => (parts[0], split_ws(&line, 1)[1], &b""[..]),
            _ => (&b""[..], &b""[..], &b""[..]),
        };
        let bad = || Error::BadStatusLine(line.clone());
        if !version.starts_with(b"HTTP/") {
            self.fp = None;
            return Err(bad());
        }
        let status = int_text(status.iter().map(|&b| u32::from(b)))
            .and_then(|t| t.parse::<i64>().ok())
            .filter(|s| (100..=999).contains(s));
        Ok((version.to_vec(), status.ok_or_else(bad)?, reason.to_vec()))
    }

    /// `begin`: the status line after any 100 replies (whose headers are
    /// read and dropped; at most [`MAX_INTERIM`], D1), the headers, the
    /// framing and `will_close`.
    pub(super) fn begin(&mut self) -> Result<(), Error> {
        let mut found = None;
        for _ in 0..MAX_INTERIM {
            let got = self.read_status()?;
            if got.1 != 100 {
                found = Some(got);
                break;
            }
            let (fp, sock) = self.fp();
            message::read_headers(fp, sock)?;
        }
        let interim = || Error::Http(format!("got more than {MAX_INTERIM} interim responses"));
        let (version, status, reason) = found.ok_or_else(interim)?;
        self.status = status as u16;
        let reason: Vec<u32> = reason.iter().map(|&b| u32::from(b)).collect();
        self.reason = py_strip(&reason).iter().map(|&c| c as u8).collect();
        self.version = match &version[..] {
            b"HTTP/1.0" | b"HTTP/0.9" => 10,
            v if v.starts_with(b"HTTP/1.") => 11,
            _ => return Err(Error::UnknownProtocol(version)),
        };
        let (fp, sock) = self.fp();
        self.headers = message::parse(&message::read_headers(fp, sock)?);
        let te = self.headers.get("transfer-encoding");
        self.chunked = te.is_some_and(|t| t.eq_ignore_ascii_case(b"chunked"));
        self.will_close = self.check_close();
        self.length = match self.headers.get("content-length") {
            Some(v) if !v.is_empty() && !self.chunked => {
                match int_text(v.iter().map(|&b| u32::from(b))) {
                    Some(t) if !t.starts_with('-') => {
                        Some(t.parse().map_or_else(|_| Left::Past(t, 0), Left::Count))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if matches!(status, 204 | 304 | 100..=199) || self.head {
            self.length = Some(Left::Count(0));
        }
        if !self.will_close && !self.chunked && self.length.is_none() {
            self.will_close = true;
        }
        Ok(())
    }

    /// `_check_close`.
    fn check_close(&self) -> bool {
        let has = |name: &str, word: &[u8]| {
            let v = self
                .headers
                .get(name)
                .unwrap_or_default()
                .to_ascii_lowercase();
            v.windows(word.len()).any(|w| w == word)
        };
        if self.version == 11 {
            return has("connection", b"close");
        }
        let keep_alive = self
            .headers
            .get("keep-alive")
            .is_some_and(|v| !v.is_empty());
        !(keep_alive || has("connection", b"keep-alive") || has("proxy-connection", b"keep-alive"))
    }

    /// `isclosed()`.
    pub fn isclosed(&self) -> bool {
        self.fp.is_none()
    }

    /// `_close_conn`.
    fn close_conn(&mut self) {
        self.fp = None;
    }

    /// `read(amt)`: the whole body with `None`, else at most `amt` bytes.
    pub fn read(&mut self, amt: Option<usize>) -> Result<Vec<u8>, Error> {
        if self.fp.is_none() {
            return Ok(Vec::new());
        }
        if self.head {
            self.close_conn();
            return Ok(Vec::new());
        }
        if self.chunked {
            let mut value = Vec::new();
            return match self.read_chunked(amt.map(|a| a as i128), &mut value) {
                Err(Error::IncompleteRead(..)) => Err(Error::IncompleteRead(value, None)),
                other => other.map(|()| value),
            };
        }
        let Some(mut amt) = amt else {
            let s = match self.length.clone() {
                None => self.read_fp(None)?,
                Some(left) => match self.safe_read(&left) {
                    Ok(s) => {
                        self.length = Some(Left::Count(0));
                        s
                    }
                    Err(e) => {
                        if matches!(e, Error::IncompleteRead(..)) {
                            self.close_conn();
                        }
                        return Err(e);
                    }
                },
            };
            self.close_conn();
            return Ok(s);
        };
        if let Some(Left::Count(n)) = self.length {
            amt = amt.min(usize::try_from(n).unwrap_or(usize::MAX));
        }
        let s = self.read_fp(Some(amt as u64))?;
        if s.is_empty() && amt > 0 {
            self.close_conn();
        } else if let Some(left) = &mut self.length {
            left.take(s.len());
            if *left == Left::Count(0) {
                self.close_conn();
            }
        }
        Ok(s)
    }

    fn read_fp(&mut self, n: Option<u64>) -> Result<Vec<u8>, Error> {
        let (fp, sock) = self.fp();
        fp.read(sock, n)
    }

    /// `_safe_read(amt)`: `amt` bytes, else IncompleteRead. The reads are
    /// the reference's: at most `_MIN_READ_BUF_SIZE` first, then each at
    /// most what has arrived, so that what the buffer holds past `amt` is
    /// the reference's.
    fn safe_read(&mut self, amt: &Left) -> Result<Vec<u8>, Error> {
        let amt_n = match amt {
            Left::Count(n) => *n,
            Left::Past(..) => u64::MAX,
        };
        let short = |data: Vec<u8>| {
            let missing = amt.missing(data.len());
            Err(Error::IncompleteRead(data, Some(missing)))
        };
        let mut cursize = amt_n.min(MIN_READ_BUF_SIZE);
        let mut data = self.read_fp(Some(cursize))?;
        loop {
            let got = data.len() as u64;
            if got >= amt_n {
                return Ok(data);
            }
            if got < cursize {
                return short(data);
            }
            let delta = cursize.min(amt_n - cursize);
            data.extend(self.read_fp(Some(delta))?);
            cursize += delta;
        }
    }

    /// `_safe_read` with a chunk's size, which may be negative: -1 reads
    /// to the end, below that `BufferedReader.read` refuses.
    fn safe_read_signed(&mut self, n: i128) -> Result<Vec<u8>, Error> {
        match n {
            -1 => self.read_fp(None),
            n if n < -1 => Err(Error::ValueError(
                "read length must be non-negative or -1".into(),
            )),
            n => self.safe_read(&Left::Count(u64::try_from(n).unwrap_or(u64::MAX))),
        }
    }

    /// `_read_chunked`'s loop over `_get_chunk_left`, into `value`.
    fn read_chunked(&mut self, mut amt: Option<i128>, value: &mut Vec<u8>) -> Result<(), Error> {
        while let Some(left) = self.chunk_left()? {
            if let Some(a) = amt.filter(|&a| a <= left) {
                value.extend(self.safe_read_signed(a)?);
                self.chunk_left = Some(left - a);
                return Ok(());
            }
            value.extend(self.safe_read_signed(left)?);
            amt = amt.map(|a| a - left);
            self.chunk_left = Some(0);
        }
        Ok(())
    }

    /// `_get_chunk_left`: the current chunk's bytes left, reading the
    /// next size line (and after the last chunk the trailer) when none.
    fn chunk_left(&mut self) -> Result<Option<i128>, Error> {
        let left = self.chunk_left;
        if left.unwrap_or(0) != 0 {
            return Ok(left);
        }
        if left.is_some() {
            self.safe_read_signed(2)?;
        }
        let (fp, sock) = self.fp();
        let line = fp.readline(sock, MAXLINE + 1)?;
        if line.len() > MAXLINE {
            return Err(Error::LineTooLong("chunk size"));
        }
        let cut = line.iter().position(|&b| b == b';').unwrap_or(line.len());
        let Some(size) = int16(&line[..cut]) else {
            self.close_conn();
            return Err(Error::IncompleteRead(Vec::new(), None));
        };
        if size == 0 {
            self.discard_trailer()?;
            self.close_conn();
        }
        self.chunk_left = (size != 0).then_some(size);
        Ok(self.chunk_left)
    }

    /// `_read_and_discard_trailer`, at most [`MAX_INTERIM`] lines (D2).
    fn discard_trailer(&mut self) -> Result<(), Error> {
        let (fp, sock) = self.fp();
        for _ in 0..=MAX_INTERIM {
            let line = fp.readline(sock, MAXLINE + 1)?;
            if line.len() > MAXLINE {
                return Err(Error::LineTooLong("trailer line"));
            }
            if matches!(&line[..], b"\r\n" | b"\n" | b"") {
                return Ok(());
            }
        }
        Err(Error::Http(format!("got more than {MAX_INTERIM} trailers")))
    }
}
