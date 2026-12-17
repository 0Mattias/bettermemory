//! The send side of h11 0.16.0 under uvicorn 0.54.0 (unit h11write): the
//! response events' validation (`Response`, `InformationalResponse`,
//! `Data`, `EndOfMessage`, `h11/_events.py` 128-354, headers through
//! `normalize_and_validate(headers, _parsed=False)`, `h11/_headers.py`
//! 152-206), `set_comma_header` (256-272), the writers of
//! `h11/_writers.py` 22-145 (`write_headers`, `write_any_response`,
//! `ContentLengthWriter`, `ChunkedWriter`, `Http10Writer`, `WRITERS`'
//! body writers) and the reason phrase uvicorn sends
//! (`h11_impl.py` 31-38, `STATUS_PHRASES`).
//!
//! The three header patterns are h11's own text, built by the engine
//! (`pyre::regex::Regex::new_bytes`): the request side skips them where
//! its reader's pattern has matched, the send side runs them. A writer
//! takes the bytes it emits through `write`, as h11's writers do; which
//! writer serves a response is the connection's choice (unit h11conn).
//! A refusal is h11's `LocalProtocolError` ([`LocalProtocolError`]): its
//! text is logged by uvicorn, never sent, and the event is uvicorn's 500.

use std::sync::OnceLock;

use bettermemory_core::pyre::regex::Regex;

/// `h11/_headers.py`'s `_content_length_re`.
pub const CONTENT_LENGTH: &[u8] = b"[0-9]+";
/// `_field_name_re` (`_abnf.field_name`, a token).
pub const FIELD_NAME: &[u8] = b"[-!#$%&'*+.^_`|~0-9a-zA-Z]+";
/// `_field_value_re` (`_abnf.field_value`).
pub const FIELD_VALUE: &[u8] = b"([^\\x00\\s]+(?:[ \\t]+[^\\x00\\s]+)*)?";

/// Every pattern the send side runs, with its flags, as h11 compiles it
/// (the inventory beside `h11::PATTERNS`).
pub const WRITE_PATTERNS: [(&str, &[u8], u32); 3] = [
    ("_content_length_re", CONTENT_LENGTH, 0),
    ("_field_name_re", FIELD_NAME, 0),
    ("_field_value_re", FIELD_VALUE, 0),
];

/// `CONTENT_LENGTH_MAX_DIGITS`.
pub const CONTENT_LENGTH_MAX_DIGITS: usize = 20;

/// The three patterns, built once.
pub struct WritePatterns {
    pub content_length: Regex,
    pub field_name: Regex,
    pub field_value: Regex,
}

/// The patterns. `h11_write.jsonl`'s header pins their text and the
/// golden test builds each: a refusal by the engine is a failing test.
pub fn write_patterns() -> &'static WritePatterns {
    static BUILT: OnceLock<WritePatterns> = OnceLock::new();
    BUILT.get_or_init(|| {
        let [a, b, c] = WRITE_PATTERNS.map(|(name, text, flags)| {
            Regex::new_bytes(text, flags)
                .unwrap_or_else(|e| panic!("the engine refuses h11's {name}: {e:?}"))
        });
        WritePatterns {
            content_length: a,
            field_name: b,
            field_value: c,
        }
    })
}

/// `validate`'s test: `regex.fullmatch(data)`. An error of the engine
/// refuses, as no match does.
fn fullmatch(re: &Regex, data: &[u8]) -> bool {
    matches!(re.fullmatch(data, 0, isize::MAX), Ok(Some(_)))
}

/// h11's `LocalProtocolError` on the send side, one variant per message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalProtocolError {
    /// "Illegal header name {!r}".
    HeaderName(Vec<u8>),
    /// "Illegal header value {!r}".
    HeaderValue(Vec<u8>),
    /// "conflicting Content-Length headers".
    ConflictingContentLength,
    /// "bad Content-Length".
    BadContentLength,
    /// "multiple Transfer-Encoding headers" (hint 501).
    MultipleTransferEncoding,
    /// "Only Transfer-Encoding: chunked is supported" (hint 501).
    NotChunked,
    /// `InformationalResponse`'s status outside [100, 200).
    InformationalStatus(i64),
    /// `Response`'s status outside [200, 1000).
    ResponseStatus(i64),
    /// "I only send HTTP/1.1".
    OnlyHttp11,
    /// "Too much data for declared Content-Length".
    TooMuchData,
    /// "Too little data for declared Content-Length".
    TooLittleData,
    /// "Content-Length and trailers don't mix".
    LengthAndTrailers,
    /// "can't send trailers to HTTP/1.0 client".
    Http10Trailers,
}

impl LocalProtocolError {
    /// The exception's text, as `str(exc)` reads it.
    pub fn message(&self) -> String {
        use LocalProtocolError::*;
        match self {
            HeaderName(name) => format!("Illegal header name {}", bytes_repr(name)),
            HeaderValue(value) => format!("Illegal header value {}", bytes_repr(value)),
            ConflictingContentLength => "conflicting Content-Length headers".into(),
            BadContentLength => "bad Content-Length".into(),
            MultipleTransferEncoding => "multiple Transfer-Encoding headers".into(),
            NotChunked => "Only Transfer-Encoding: chunked is supported".into(),
            InformationalStatus(code) => format!(
                "InformationalResponse status_code should be in range [100, 200), not {code}"
            ),
            ResponseStatus(code) => {
                format!("Response status_code should be in range [200, 1000), not {code}")
            }
            OnlyHttp11 => "I only send HTTP/1.1".into(),
            TooMuchData => "Too much data for declared Content-Length".into(),
            TooLittleData => "Too little data for declared Content-Length".into(),
            LengthAndTrailers => "Content-Length and trailers don't mix".into(),
            Http10Trailers => "can't send trailers to HTTP/1.0 client".into(),
        }
    }

    /// `error_status_hint`.
    pub fn status_hint(&self) -> u16 {
        match self {
            LocalProtocolError::MultipleTransferEncoding | LocalProtocolError::NotChunked => 501,
            _ => 400,
        }
    }
}

/// The lowercase hex digits `repr()` writes after `\x`.
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// `repr()` of a `bytes` value, as CPython writes it.
pub fn bytes_repr(data: &[u8]) -> String {
    let quote = if data.contains(&b'\'') && !data.contains(&b'"') {
        b'"'
    } else {
        b'\''
    };
    let mut out = String::with_capacity(data.len() + 3);
    out.push('b');
    out.push(char::from(quote));
    for &c in data {
        match c {
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(char::from(c));
            }
            0x20..=0x7e => out.push(char::from(c)),
            c => {
                out.push_str("\\x");
                out.push(char::from(HEX_DIGITS[usize::from(c >> 4)]));
                out.push(char::from(HEX_DIGITS[usize::from(c & 15)]));
            }
        }
    }
    out.push(char::from(quote));
    out
}

/// `bytes.strip()`: ASCII whitespace (`\t\n\v\f\r` and space) off both ends.
fn strip(data: &[u8]) -> &[u8] {
    let ws = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    let start = data.iter().position(|c| !ws(c)).unwrap_or(data.len());
    let end = data.iter().rposition(|c| !ws(c)).map_or(start, |e| e + 1);
    &data[start..end]
}

/// `bytes.title()`: an ASCII letter after a letter lowercased, any other
/// ASCII letter uppercased.
pub fn title(data: &[u8]) -> Vec<u8> {
    let mut previous_cased = false;
    data.iter()
        .map(|&c| {
            let out = if previous_cased {
                c.to_ascii_lowercase()
            } else {
                c.to_ascii_uppercase()
            };
            previous_cased = c.is_ascii_alphabetic();
            out
        })
        .collect()
}

/// One header as h11 keeps it (`_full_items`): the name as given, its
/// lowercase form, and the value after normalization. The fields are
/// private: a `Header` comes only out of [`normalize_and_validate`] or
/// [`set_comma_header`], so every name and value [`write_headers`] emits
/// has passed the field patterns and holds no CR or LF.
///
/// ```compile_fail
/// use bettermemory_serve::h11_write::Header;
/// let _ = Header { raw_name: b"X".to_vec(), name: b"x".to_vec(), value: b"a\r\n".to_vec() };
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    raw_name: Vec<u8>,
    name: Vec<u8>,
    value: Vec<u8>,
}

impl Header {
    /// The name as given.
    pub fn raw_name(&self) -> &[u8] {
        &self.raw_name
    }

    /// The name lowercased.
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// The value after normalization.
    pub fn value(&self) -> &[u8] {
        &self.value
    }
}

/// h11's `Headers`: the normalized list, in order. The list is private
/// for the reason [`Header`] gives; `Headers::default()` is the empty
/// list (no trailers).
///
/// ```compile_fail
/// use bettermemory_serve::h11_write::Headers;
/// let _ = Headers { items: Vec::new() };
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    items: Vec<Header>,
}

impl Headers {
    /// The headers, in order.
    pub fn items(&self) -> &[Header] {
        &self.items
    }

    /// `bool(headers)` negated.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `len(headers)`.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// `raw_items()`: the names as given with their values.
    pub fn raw_items(&self) -> Vec<(&[u8], &[u8])> {
        self.items
            .iter()
            .map(|h| (h.raw_name.as_slice(), h.value.as_slice()))
            .collect()
    }
}

/// `normalize_and_validate(headers, _parsed=False)`: each name and value
/// through `_field_name_re` and `_field_value_re`, in order; a
/// Content-Length's comma list merged to its one value and checked
/// (digits, at most 20, equal to any earlier one, which is then dropped);
/// a Transfer-Encoding lowercased and held to one `chunked`.
pub fn normalize_and_validate<N, V>(headers: &[(N, V)]) -> Result<Headers, LocalProtocolError>
where
    N: AsRef<[u8]>,
    V: AsRef<[u8]>,
{
    let p = write_patterns();
    let mut items = Vec::with_capacity(headers.len());
    let mut seen_content_length: Option<Vec<u8>> = None;
    let mut saw_transfer_encoding = false;
    for (name, value) in headers {
        let (raw_name, value) = (name.as_ref(), value.as_ref());
        if !fullmatch(&p.field_name, raw_name) {
            return Err(LocalProtocolError::HeaderName(raw_name.to_vec()));
        }
        if !fullmatch(&p.field_value, value) {
            return Err(LocalProtocolError::HeaderValue(value.to_vec()));
        }
        let name = raw_name.to_ascii_lowercase();
        let mut value = value.to_vec();
        if name == b"content-length" {
            let mut lengths = value.split(|&c| c == b',').map(strip);
            let first = lengths.next().unwrap_or_default();
            if lengths.any(|other| other != first) {
                return Err(LocalProtocolError::ConflictingContentLength);
            }
            if !fullmatch(&p.content_length, first) || first.len() > CONTENT_LENGTH_MAX_DIGITS {
                return Err(LocalProtocolError::BadContentLength);
            }
            match &seen_content_length {
                None => seen_content_length = Some(first.to_vec()),
                Some(seen) if seen.as_slice() == first => continue,
                Some(_) => return Err(LocalProtocolError::ConflictingContentLength),
            }
            value = first.to_vec();
        } else if name == b"transfer-encoding" {
            if saw_transfer_encoding {
                return Err(LocalProtocolError::MultipleTransferEncoding);
            }
            value.make_ascii_lowercase();
            if value != b"chunked" {
                return Err(LocalProtocolError::NotChunked);
            }
            saw_transfer_encoding = true;
        }
        items.push(Header {
            raw_name: raw_name.to_vec(),
            name,
            value,
        });
    }
    Ok(Headers { items })
}

/// `set_comma_header`: every header named `name` (lowercase) removed, one
/// header per new value added at the end under `name.title()`, and the
/// whole list through [`normalize_and_validate`] again.
pub fn set_comma_header<V: AsRef<[u8]>>(
    headers: &Headers,
    name: &[u8],
    new_values: &[V],
) -> Result<Headers, LocalProtocolError> {
    let titled = title(name);
    let mut pairs: Vec<(&[u8], &[u8])> = headers
        .items
        .iter()
        .filter(|h| h.name != name)
        .map(|h| (h.raw_name.as_slice(), h.value.as_slice()))
        .collect();
    pairs.extend(new_values.iter().map(|v| (titled.as_slice(), v.as_ref())));
    normalize_and_validate(&pairs)
}

/// `write_headers`: every Host header first, then the others, each as
/// `raw_name: value` and CRLF, and a blank line.
pub fn write_headers(headers: &Headers, write: &mut dyn FnMut(&[u8])) {
    for host_pass in [true, false] {
        for h in headers
            .items
            .iter()
            .filter(|h| (h.name == b"host") == host_pass)
        {
            write(&[h.raw_name.as_slice(), b": ", h.value.as_slice(), b"\r\n"].concat());
        }
    }
    write(b"\r\n");
}

/// `Response` or `InformationalResponse` as the app's side builds it
/// (`_parsed=False`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status_code: i64,
    pub reason: Vec<u8>,
    pub http_version: Vec<u8>,
    pub headers: Headers,
    /// `InformationalResponse` rather than `Response`.
    pub informational: bool,
}

impl Response {
    /// `h11.Response(status_code=, headers=, reason=, http_version=)`: the
    /// headers validated first, then the status held to [200, 1000).
    pub fn new<N, V>(
        status_code: i64,
        headers: &[(N, V)],
        reason: &[u8],
        http_version: &[u8],
    ) -> Result<Response, LocalProtocolError>
    where
        N: AsRef<[u8]>,
        V: AsRef<[u8]>,
    {
        let headers = normalize_and_validate(headers)?;
        Response::with_headers(status_code, headers, reason, http_version, false)
    }

    /// `h11.InformationalResponse(...)`: the status held to [100, 200).
    pub fn informational<N, V>(
        status_code: i64,
        headers: &[(N, V)],
        reason: &[u8],
        http_version: &[u8],
    ) -> Result<Response, LocalProtocolError>
    where
        N: AsRef<[u8]>,
        V: AsRef<[u8]>,
    {
        let headers = normalize_and_validate(headers)?;
        Response::with_headers(status_code, headers, reason, http_version, true)
    }

    /// Either event over headers already normalized (an instance of
    /// `Headers`, as `dataclasses.replace` passes them): only the status
    /// is checked.
    pub fn with_headers(
        status_code: i64,
        headers: Headers,
        reason: &[u8],
        http_version: &[u8],
        informational: bool,
    ) -> Result<Response, LocalProtocolError> {
        if informational && !(100..200).contains(&status_code) {
            return Err(LocalProtocolError::InformationalStatus(status_code));
        }
        if !informational && !(200..1000).contains(&status_code) {
            return Err(LocalProtocolError::ResponseStatus(status_code));
        }
        Ok(Response {
            status_code,
            reason: reason.to_vec(),
            http_version: http_version.to_vec(),
            headers,
            informational,
        })
    }
}

/// `h11.Data`: body bytes, taken as they are (no validation).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Data(pub Vec<u8>);

/// `h11.EndOfMessage`: its trailers, validated as any headers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EndOfMessage {
    pub headers: Headers,
}

impl EndOfMessage {
    /// `EndOfMessage(headers=...)`.
    pub fn new<N, V>(headers: &[(N, V)]) -> Result<EndOfMessage, LocalProtocolError>
    where
        N: AsRef<[u8]>,
        V: AsRef<[u8]>,
    {
        Ok(EndOfMessage {
            headers: normalize_and_validate(headers)?,
        })
    }
}

/// `write_any_response`: refused unless the version is `1.1`; the status
/// line `HTTP/1.1 <code> <reason>` (the reason as given, unchecked) and
/// the headers.
pub fn write_any_response(
    response: &Response,
    write: &mut dyn FnMut(&[u8]),
) -> Result<(), LocalProtocolError> {
    if response.http_version != b"1.1" {
        return Err(LocalProtocolError::OnlyHttp11);
    }
    let line = format!("HTTP/1.1 {} ", response.status_code);
    write(&[line.as_bytes(), response.reason.as_slice(), b"\r\n"].concat());
    write_headers(&response.headers, write);
    Ok(())
}

/// `ContentLengthWriter`: the bytes as given while the declared length
/// lasts. The count goes down before the check, as h11's does. A length
/// past `i128::MAX` (h11's 20 digits never reach it) is held at it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentLengthWriter {
    remaining: i128,
}

impl ContentLengthWriter {
    pub fn new(length: u128) -> ContentLengthWriter {
        ContentLengthWriter {
            remaining: i128::try_from(length).unwrap_or(i128::MAX),
        }
    }

    pub fn send_data(
        &mut self,
        data: &[u8],
        write: &mut dyn FnMut(&[u8]),
    ) -> Result<(), LocalProtocolError> {
        let len = i128::try_from(data.len()).unwrap_or(i128::MAX);
        self.remaining = self.remaining.saturating_sub(len);
        if self.remaining < 0 {
            return Err(LocalProtocolError::TooMuchData);
        }
        write(data);
        Ok(())
    }

    pub fn send_eom(&mut self, trailers: &Headers) -> Result<(), LocalProtocolError> {
        if self.remaining != 0 {
            return Err(LocalProtocolError::TooLittleData);
        }
        if !trailers.is_empty() {
            return Err(LocalProtocolError::LengthAndTrailers);
        }
        Ok(())
    }
}

/// `ChunkedWriter`: each non-empty piece as its length in lowercase hex,
/// CRLF, the bytes, CRLF (an empty piece writes nothing); the end as
/// `0`, CRLF and the trailers through [`write_headers`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChunkedWriter;

impl ChunkedWriter {
    pub fn send_data(&mut self, data: &[u8], write: &mut dyn FnMut(&[u8])) {
        if data.is_empty() {
            return;
        }
        write(format!("{:x}\r\n", data.len()).as_bytes());
        write(data);
        write(b"\r\n");
    }

    pub fn send_eom(&mut self, trailers: &Headers, write: &mut dyn FnMut(&[u8])) {
        write(b"0\r\n");
        write_headers(trailers, write);
    }
}

/// `Http10Writer`: the bytes as given; the end writes nothing and
/// refuses trailers (the connection's close ends the body).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Http10Writer;

impl Http10Writer {
    pub fn send_data(&mut self, data: &[u8], write: &mut dyn FnMut(&[u8])) {
        write(data);
    }

    pub fn send_eom(&mut self, trailers: &Headers) -> Result<(), LocalProtocolError> {
        if trailers.is_empty() {
            Ok(())
        } else {
            Err(LocalProtocolError::Http10Trailers)
        }
    }
}

/// The response's framing as `_body_framing` names it, the key of
/// `WRITERS[SEND_BODY]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Chunked,
    ContentLength(u128),
    Http10,
}

/// `WRITERS[SEND_BODY]`'s writer for a framing, and `BodyWriter.__call__`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodyWriter {
    Chunked(ChunkedWriter),
    ContentLength(ContentLengthWriter),
    Http10(Http10Writer),
}

impl BodyWriter {
    pub fn of(framing: Framing) -> BodyWriter {
        match framing {
            Framing::Chunked => BodyWriter::Chunked(ChunkedWriter),
            Framing::ContentLength(n) => BodyWriter::ContentLength(ContentLengthWriter::new(n)),
            Framing::Http10 => BodyWriter::Http10(Http10Writer),
        }
    }

    /// A `Data` event.
    pub fn send_data(
        &mut self,
        data: &[u8],
        write: &mut dyn FnMut(&[u8]),
    ) -> Result<(), LocalProtocolError> {
        match self {
            BodyWriter::Chunked(w) => w.send_data(data, write),
            BodyWriter::ContentLength(w) => return w.send_data(data, write),
            BodyWriter::Http10(w) => w.send_data(data, write),
        }
        Ok(())
    }

    /// An `EndOfMessage` event with its trailers.
    pub fn send_eom(
        &mut self,
        trailers: &Headers,
        write: &mut dyn FnMut(&[u8]),
    ) -> Result<(), LocalProtocolError> {
        match self {
            BodyWriter::Chunked(w) => w.send_eom(trailers, write),
            BodyWriter::ContentLength(w) => return w.send_eom(trailers),
            BodyWriter::Http10(w) => return w.send_eom(trailers),
        }
        Ok(())
    }
}

/// `http.HTTPStatus`'s phrases under CPython 3.13.13, which uvicorn's
/// `STATUS_PHRASES` encodes (3.11 and 3.12 word 413, 414, 416 and
/// 422 otherwise): `code phrase` entries, each ended by `;`.
pub const PHRASES: &str =
    "100 Continue;101 Switching Protocols;102 Processing;103 Early Hints;200 OK;\
201 Created;202 Accepted;203 Non-Authoritative Information;204 No Content;\
205 Reset Content;206 Partial Content;207 Multi-Status;208 Already Reported;\
226 IM Used;300 Multiple Choices;301 Moved Permanently;302 Found;303 See Other;\
304 Not Modified;305 Use Proxy;307 Temporary Redirect;308 Permanent Redirect;\
400 Bad Request;401 Unauthorized;402 Payment Required;403 Forbidden;404 Not Found;\
405 Method Not Allowed;406 Not Acceptable;407 Proxy Authentication Required;\
408 Request Timeout;409 Conflict;410 Gone;411 Length Required;\
412 Precondition Failed;413 Content Too Large;414 URI Too Long;\
415 Unsupported Media Type;416 Range Not Satisfiable;417 Expectation Failed;\
418 I'm a Teapot;421 Misdirected Request;422 Unprocessable Content;423 Locked;\
424 Failed Dependency;425 Too Early;426 Upgrade Required;428 Precondition Required;\
429 Too Many Requests;431 Request Header Fields Too Large;\
451 Unavailable For Legal Reasons;500 Internal Server Error;501 Not Implemented;\
502 Bad Gateway;503 Service Unavailable;504 Gateway Timeout;\
505 HTTP Version Not Supported;506 Variant Also Negotiates;507 Insufficient Storage;\
508 Loop Detected;510 Not Extended;511 Network Authentication Required;";

/// `STATUS_PHRASES[status]`: the phrase, empty for a code `HTTPStatus`
/// does not name; `None` outside 100-599, where uvicorn's lookup raises
/// `KeyError` (its 500 path).
pub fn status_phrase(status: i64) -> Option<&'static [u8]> {
    if !(100..600).contains(&status) {
        return None;
    }
    let code = status.to_string();
    let phrase = PHRASES
        .split(';')
        .find_map(|entry| entry.strip_prefix(code.as_str())?.strip_prefix(' '));
    Some(phrase.unwrap_or("").as_bytes())
}
