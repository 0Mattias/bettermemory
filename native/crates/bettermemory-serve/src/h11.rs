//! A server connection as h11 0.16.0 reads it under uvicorn 0.54.0
//! (`h11_impl.py` 56-62, 172-279): a sans-IO reader fed bytes as
//! `H11Protocol.data_received` feeds `h11.Connection(h11.SERVER,
//! max_incomplete_event_size=16384)`, answering the `Request` (as a
//! [`Head`], which carries the `http::RawHead` the app reads), its body as
//! `Data` and `EndOfMessage`, `NEED_DATA`, `PAUSED`, `ConnectionClosed`,
//! or the `RemoteProtocolError` uvicorn answers with its 400
//! (`http::h11_refusal`). Both roles' states follow h11's `_state.py`
//! whole ([`ConnectionState`]): the server's events reach it through
//! [`Reader::process_server_event`], and [`Reader::start_next_cycle`]
//! opens the next request on the connection.
//!
//! The four patterns are h11's own text, built by the engine
//! (`pyre::regex::Regex::new_bytes`, flags as h11 compiles them). A
//! chunked body is declined (unit h11chunked); writing replies is
//! h11write's and uvicorn's cycle h11conn's.

mod body;
mod buffer;
mod head;
mod state;

use std::sync::OnceLock;

use bettermemory_core::pyre::regex::Regex;

pub use body::{expect_nothing, Body, Read};
pub use buffer::{too_long, ReceiveBuffer, MAX_INCOMPLETE_EVENT_SIZE};
pub use head::{comma_header, decode_header_lines, Framing, Head, Switch};
pub use state::{ConnectionState, Kind, Misuse, Proposal, Role, State};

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
    /// `ContentLengthReader.read_eof`: the end of input inside a body.
    BodyClosed { received: u128, expected: u128 },
    /// `expect_nothing`'s "Got data when expecting EOF": bytes from a
    /// client in MUST_CLOSE (or DONE or CLOSED where nothing pauses it).
    UnexpectedData,
    /// The state machine refused the client's event. Only a request read
    /// while the server is not IDLE reaches it, where h11 raises
    /// `AttributeError` (not a `RemoteProtocolError`, so uvicorn does not
    /// answer it); uvicorn's cycle never gets there.
    Unhandled(Misuse),
}

/// What [`Reader::next_event`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Request(Box<Head>),
    /// `Data`: body bytes, at most what the Content-Length leaves.
    Data(Vec<u8>),
    EndOfMessage,
    /// `NEED_DATA`.
    NeedData,
    /// `PAUSED`: the client is DONE with bytes buffered (a pipelined
    /// request waits for `start_next_cycle`), or a switch was proposed.
    Paused,
    /// `ConnectionClosed`.
    Closed,
    Refused(Refusal),
    /// A body this build does not read, named by the unit that will: a
    /// chunked request body (`h11chunked`). Nothing more is read.
    Declined(&'static str),
}

/// What the server sends, as the state machine reads it
/// (`Connection._process_event` for the server's role): a response's
/// status and its keep-alive as `_keep_alive` reads the response h11 writes
/// (after `_clean_up_response_headers_for_sending`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    InformationalResponse { status: u16 },
    Response { status: u16, keep_alive: bool },
    Data,
    EndOfMessage,
    ConnectionClosed,
}

/// `receive_data` with bytes after the end of input (h11's RuntimeError).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataAfterClose;

/// A server connection's receive side and joint state: h11's
/// `Connection(SERVER)` without the writers.
#[derive(Clone, Debug)]
pub struct Reader {
    buffer: ReceiveBuffer,
    closed: bool,
    cstate: ConnectionState,
    /// The reader of the client's SEND_BODY, set by its request.
    body: Body,
    their_http_version: Option<Vec<u8>>,
    waiting_for_continue: bool,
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
            cstate: ConnectionState::default(),
            body: Body::of(Framing::ContentLength(0)),
            their_http_version: None,
            waiting_for_continue: false,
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

    /// The client's state (`their_state`).
    pub fn state(&self) -> State {
        self.cstate.state(Role::Client)
    }

    /// The server's state (`our_state`).
    pub fn server_state(&self) -> State {
        self.cstate.state(Role::Server)
    }

    /// The joint state: keep-alive and the pending proposals with both
    /// states.
    pub fn joint(&self) -> &ConnectionState {
        &self.cstate
    }

    /// `they_are_waiting_for_100_continue`.
    pub fn waiting_for_continue(&self) -> bool {
        self.waiting_for_continue
    }

    /// `their_http_version`: the last request's version bytes, kept across
    /// cycles.
    pub fn their_http_version(&self) -> Option<&[u8]> {
        self.their_http_version.as_deref()
    }

    /// `trailing_data`: the bytes received and not read, and whether the
    /// input has ended.
    pub fn trailing_data(&self) -> (&[u8], bool) {
        (self.buffer.as_bytes(), self.closed)
    }

    /// `next_event`. A refusal sets the client's state to ERROR (and the
    /// state triggered transitions after it); every later call is refused.
    pub fn next_event(&mut self) -> Event {
        if self.state() == State::Error {
            return Event::Refused(Refusal::AfterError);
        }
        match self.next_or_refusal() {
            Ok(event) => event,
            Err(refusal) => {
                self.cstate.process_error(Role::Client);
                Event::Refused(refusal)
            }
        }
    }

    fn next_or_refusal(&mut self) -> Result<Event, Refusal> {
        let event = self.extract()?;
        let kind = match &event {
            Event::NeedData if too_long(self.buffer.len()) => return Err(Refusal::TooLong),
            Event::NeedData if self.closed => return Err(Refusal::Closed),
            Event::Request(head) => {
                self.process_request(head).map_err(Refusal::Unhandled)?;
                return Ok(event);
            }
            Event::Data(_) => Kind::Data,
            Event::EndOfMessage => Kind::EndOfMessage,
            Event::Closed => Kind::ConnectionClosed,
            _ => return Ok(event),
        };
        self.cstate
            .process_event(Role::Client, kind, None)
            .map_err(Refusal::Unhandled)?;
        if kind != Kind::ConnectionClosed {
            self.waiting_for_continue = false;
        }
        Ok(event)
    }

    /// `_process_event` for the client's `Request`.
    fn process_request(&mut self, head: &Head) -> Result<(), Misuse> {
        if head.switch.connect {
            self.cstate
                .process_client_switch_proposal(Proposal::Connect);
        }
        if head.switch.upgrade {
            self.cstate
                .process_client_switch_proposal(Proposal::Upgrade);
        }
        self.cstate
            .process_event(Role::Client, Kind::Request, None)?;
        self.their_http_version = Some(head.raw.version.clone());
        if !head.keep_alive {
            self.cstate.process_keep_alive_disabled();
        }
        if head.expects_continue {
            self.waiting_for_continue = true;
        }
        self.body = Body::of(head.framing);
        Ok(())
    }

    /// `_extract_next_receive_event`.
    fn extract(&mut self) -> Result<Event, Refusal> {
        let state = self.state();
        if (state == State::Done && !self.buffer.is_empty())
            || matches!(state, State::MightSwitchProtocol | State::SwitchedProtocol)
        {
            return Ok(Event::Paused);
        }
        let read = match state {
            State::Idle => self.read_idle()?.map(|h| Event::Request(Box::new(h))),
            State::SendBody if self.body == Body::Chunked => {
                return Ok(Event::Declined("h11chunked"))
            }
            State::SendBody => self.body.read(&mut self.buffer).map(|r| match r {
                Read::Data(data) => Event::Data(data),
                Read::EndOfMessage => Event::EndOfMessage,
            }),
            _ => {
                expect_nothing(&self.buffer)?;
                None
            }
        };
        match read {
            Some(event) => Ok(event),
            None if self.buffer.is_empty() && self.closed => match state {
                State::SendBody => Err(self.body.read_eof().unwrap_or(Refusal::Closed)),
                _ => Ok(Event::Closed),
            },
            None => Ok(Event::NeedData),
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

    /// `_process_event` for the server's role, as `send` runs it: refused
    /// once the server is in ERROR; a refused event puts it there. A 101
    /// `InformationalResponse` is the upgrade switch, a 2xx `Response` to a
    /// pending CONNECT the connect switch; a response ends the client's
    /// wait for `100-continue`, and one without keep-alive disables it. A
    /// writer's own refusal after this (unit h11write) is
    /// [`Reader::process_error`] of the server.
    pub fn process_server_event(&mut self, event: ServerEvent) -> Result<(), Misuse> {
        if self.server_state() == State::Error {
            return Err(Misuse::AfterError);
        }
        let connect = self.cstate.proposals.connect;
        let (kind, switch) = match event {
            ServerEvent::InformationalResponse { status } => (
                Kind::InformationalResponse,
                (status == 101).then_some(Proposal::Upgrade),
            ),
            ServerEvent::Response { status, .. } => (
                Kind::Response,
                (connect && (200..300).contains(&status)).then_some(Proposal::Connect),
            ),
            ServerEvent::Data => (Kind::Data, None),
            ServerEvent::EndOfMessage => (Kind::EndOfMessage, None),
            ServerEvent::ConnectionClosed => (Kind::ConnectionClosed, None),
        };
        if let Err(misuse) = self.cstate.process_event(Role::Server, kind, switch) {
            self.cstate.process_error(Role::Server);
            return Err(misuse);
        }
        if let ServerEvent::Response {
            keep_alive: false, ..
        } = event
        {
            self.cstate.process_keep_alive_disabled();
        }
        if matches!(kind, Kind::InformationalResponse | Kind::Response) {
            self.waiting_for_continue = false;
        }
        Ok(())
    }

    /// `_process_error`: the role's state to ERROR.
    pub fn process_error(&mut self, role: Role) {
        self.cstate.process_error(role);
    }

    /// `Connection.start_next_cycle`: both roles DONE back to IDLE, the
    /// buffered bytes kept for the next head; refused (nothing changed)
    /// from any other pair, MUST_CLOSE included.
    pub fn start_next_cycle(&mut self) -> Result<(), Misuse> {
        self.cstate.start_next_cycle()
    }
}
