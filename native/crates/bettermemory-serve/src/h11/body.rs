//! The readers of a client's state past the head (`h11/_readers.py`
//! 122-146, 224-250): `ContentLengthReader` and `expect_nothing`. A chunked
//! body (`ChunkedReader`) is declined: its `chunk_header_re` holds a
//! capture under a repeat, which the engine refuses (unit h11chunked).

use super::{Framing, ReceiveBuffer, Refusal};

/// The reader `_body_framing` picks for a request's SEND_BODY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    /// `ContentLengthReader`: the declared length and the bytes still to
    /// come.
    ContentLength { length: u128, remaining: u128 },
    /// `ChunkedReader`, not built here.
    Chunked,
}

/// What a body reader reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    Data(Vec<u8>),
    EndOfMessage,
}

impl Body {
    /// `READERS[SEND_BODY][framing](*args)`.
    pub fn of(framing: Framing) -> Body {
        match framing {
            Framing::ContentLength(length) => Body::ContentLength {
                length,
                remaining: length,
            },
            Framing::Chunked => Body::Chunked,
        }
    }

    /// `ContentLengthReader.__call__`: `EndOfMessage` once the length has
    /// been read, else every buffered byte up to what remains (`None` on an
    /// empty buffer). `None` for [`Body::Chunked`], which the caller
    /// declines before reading.
    pub fn read(&mut self, buffer: &mut ReceiveBuffer) -> Option<Read> {
        let Body::ContentLength { remaining, .. } = self else {
            return None;
        };
        if *remaining == 0 {
            return Some(Read::EndOfMessage);
        }
        let data = buffer.extract_at_most(*remaining)?;
        *remaining -= data.len() as u128;
        Some(Read::Data(data))
    }

    /// `ContentLengthReader.read_eof`: "peer closed connection without
    /// sending complete message body (received {} bytes, expected {})".
    /// Reached only through `receive_data(b"")`, which uvicorn never calls.
    pub fn read_eof(&self) -> Option<Refusal> {
        match *self {
            Body::ContentLength { length, remaining } => Some(Refusal::BodyClosed {
                received: length - remaining,
                expected: length,
            }),
            Body::Chunked => None,
        }
    }
}

/// `expect_nothing`, the reader of a client in DONE, MUST_CLOSE or CLOSED:
/// any buffered byte is "Got data when expecting EOF" (a
/// `LocalProtocolError` that `next_event` raises as remote).
pub fn expect_nothing(buffer: &ReceiveBuffer) -> Result<(), Refusal> {
    if buffer.is_empty() {
        Ok(())
    } else {
        Err(Refusal::UnexpectedData)
    }
}
