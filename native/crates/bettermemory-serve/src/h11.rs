//! The request head as h11 0.16.0 reads it under uvicorn 0.54.0
//! (`h11_impl.py` 56-62, 172-279): a sans-IO reader fed bytes as
//! `H11Protocol.data_received` feeds `h11.Connection(h11.SERVER,
//! max_incomplete_event_size=16384)`, answering the `Request` (as a
//! [`Head`], which carries the `http::RawHead` the app reads), `NEED_DATA`,
//! `ConnectionClosed`, or the `RemoteProtocolError` uvicorn answers with
//! its 400 (`http::h11_refusal`). The client's state follows h11's
//! `_state.py` from IDLE: SEND_BODY after a request, CLOSED after the end
//! of input on an empty buffer, ERROR after a refusal, where every later
//! call is refused (`next_event` raises before reading).
//!
//! The four patterns are h11's own text, built by the engine
//! (`pyre::regex::Regex::new_bytes`, flags as h11 compiles them). The
//! body readers, the pause after a switch proposal and the next request
//! on the connection are unit h11body's; writing replies is h11conn's.

mod buffer;
mod head;

use std::sync::OnceLock;

use bettermemory_core::pyre::regex::Regex;

pub use buffer::{too_long, ReceiveBuffer, MAX_INCOMPLETE_EVENT_SIZE};
pub use head::{comma_header, decode_header_lines, Framing, Head, Switch};

/// `h11/_readers.py`'s `request_line_re` (`_abnf.request_line`).
pub const REQUEST_LINE: &[u8] = b"(?P<method>[-!#$%&'*+.^_`|~0-9a-zA-Z]+) (?P<target>[\\x21-\\x7e]+) HTTP/(?P<http_version>[0-9]\\.[0-9])";
/// `header_field_re` (`_abnf.header_field`).
pub const HEADER_FIELD: &[u8] = b"(?P<field_name>[-!#$%&'*+.^_`|~0-9a-zA-Z]+):[ \\t]*(?P<field_value>([^\\x00\\s]+(?:[ \\t]+[^\\x00\\s]+)*)?)[ \\t]*";
/// `obs_fold_re`.
pub const OBS_FOLD: &[u8] = b"[ \\t]+";
/// `h11/_receivebuffer.py`'s `blank_line_regex`, compiled with
/// `re.MULTILINE` (no `^` or `$` in it, so the flag changes nothing).
pub const BLANK_LINE: &[u8] = b"\n\r?\n";
/// `re.MULTILINE`.
pub const MULTILINE: u32 = 8;

/// The four patterns, built once.
pub struct Patterns {
    pub request_line: Regex,
    pub header_field: Regex,
    pub obs_fold: Regex,
    pub blank_line: Regex,
}

/// Every pattern of [`Patterns`] with its flags, as h11 compiles it.
pub const PATTERNS: [(&str, &[u8], u32); 4] = [
    ("request_line_re", REQUEST_LINE, 0),
    ("header_field_re", HEADER_FIELD, 0),
    ("obs_fold_re", OBS_FOLD, 0),
    ("blank_line_regex", BLANK_LINE, MULTILINE),
];

/// The patterns. The engine builds each (`h11_head.jsonl`'s header pins
/// their text, and the golden test builds each): a refusal here is a
/// failing test, never a request read otherwise.
pub fn patterns() -> &'static Patterns {
    static BUILT: OnceLock<Patterns> = OnceLock::new();
    BUILT.get_or_init(|| {
        let [a, b, c, d] = PATTERNS.map(|(name, text, flags)| {
            Regex::new_bytes(text, flags)
                .unwrap_or_else(|e| panic!("the engine refuses h11's {name}: {e:?}"))
        });
        Patterns {
            request_line: a,
            header_field: b,
            obs_fold: c,
            blank_line: d,
        }
    })
}

/// The client's state as the head reader leaves it (`_state.py`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    /// After a request: the body is h11body's to read.
    SendBody,
    Closed,
    Error,
}

/// Which `RemoteProtocolError` h11 raised. uvicorn answers each with the
/// same 400 and closes the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// "illegal request line", before a blank line arrives: the first
    /// byte is below `0x21`.
    LeadingByte,
    /// "illegal request line: ...": `request_line_re` does not match.
    RequestLine,
    /// "no request line received": the buffer starts with a line end.
    NoRequestLine,
    /// "illegal header line: ...".
    HeaderLine,
    /// "continuation line at start of headers".
    ContinuationAtStart,
    /// `Request`'s validation (`http::h11_headers`): Content-Length,
    /// Transfer-Encoding, or the Host rule.
    Headers,
    /// "Receive buffer too long" (hint 431): an incomplete head past
    /// [`MAX_INCOMPLETE_EVENT_SIZE`].
    TooLong,
    /// "peer unexpectedly closed connection": the end of input inside a
    /// head.
    Closed,
    /// "Can't receive data when peer state is ERROR".
    AfterError,
}

/// What [`Reader::next_event`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Request(Box<Head>),
    /// `NEED_DATA`.
    NeedData,
    /// `ConnectionClosed`.
    Closed,
    Refused(Refusal),
    /// The client is in SEND_BODY: the body reader's turn (h11body), which
    /// this reader does not read.
    Body,
}

/// `receive_data` with bytes after the end of input (h11's RuntimeError).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataAfterClose;

/// A connection's reader up to the end of one request head.
#[derive(Clone, Debug)]
pub struct Reader {
    buffer: ReceiveBuffer,
    closed: bool,
    state: State,
}

impl Default for Reader {
    fn default() -> Self {
        Reader::new()
    }
}

impl Reader {
    pub fn new() -> Reader {
        Reader {
            buffer: ReceiveBuffer::default(),
            closed: false,
            state: State::Idle,
        }
    }

    /// `receive_data`: bytes are added to the buffer; empty bytes are the
    /// end of input. Nothing is read until [`Reader::next_event`].
    pub fn receive_data(&mut self, data: &[u8]) -> Result<(), DataAfterClose> {
        if data.is_empty() {
            self.closed = true;
        } else if self.closed {
            return Err(DataAfterClose);
        } else {
            self.buffer.push(data);
        }
        Ok(())
    }

    /// The client's state.
    pub fn state(&self) -> State {
        self.state
    }

    /// `trailing_data`: the bytes received and not read, and whether the
    /// input has ended.
    pub fn trailing_data(&self) -> (&[u8], bool) {
        (self.buffer.as_bytes(), self.closed)
    }

    /// `next_event` in the head's states.
    pub fn next_event(&mut self) -> Event {
        match self.state {
            State::Error => return Event::Refused(Refusal::AfterError),
            State::SendBody => return Event::Body,
            // `expect_nothing` over a buffer that can take no more bytes.
            State::Closed => return Event::Closed,
            State::Idle => {}
        }
        let read = self.read_idle().and_then(|head| match head {
            Some(head) => Ok(Event::Request(Box::new(head))),
            None if self.buffer.is_empty() && self.closed => Ok(Event::Closed),
            None if too_long(self.buffer.len()) => Err(Refusal::TooLong),
            None if self.closed => Err(Refusal::Closed),
            None => Ok(Event::NeedData),
        });
        match read {
            Ok(event) => {
                self.state = match event {
                    Event::Request(_) => State::SendBody,
                    Event::Closed => State::Closed,
                    _ => State::Idle,
                };
                event
            }
            Err(refusal) => {
                self.state = State::Error;
                Event::Refused(refusal)
            }
        }
    }

    /// `maybe_read_from_IDLE_client`.
    fn read_idle(&mut self) -> Result<Option<Head>, Refusal> {
        let Some(lines) = self.buffer.extract_lines() else {
            if self.buffer.obviously_invalid() {
                return Err(Refusal::LeadingByte);
            }
            return Ok(None);
        };
        let (first, rest) = lines.split_first().ok_or(Refusal::NoRequestLine)?;
        head::read(first, rest).map(Some)
    }
}
