//! How two devices' messages lie on the stream between them.
//!
//! Each side first writes one line that names the protocol and its number,
//! so a device that speaks another number is told apart from something else
//! at the other end. After it, a message is its length in four bytes, the
//! highest first, and that many bytes of JSON.
//!
//! The stream is SSH's, which checks and encrypts it. What is read here is
//! held to a size and to being JSON, and to nothing more.

use std::fmt;
use std::io::{self, Read, Write};

use crate::json;
use crate::pyvalue::PyValue;

/// The number a change to the messages raises.
pub const PROTOCOL: u32 = 1;

const NAME: &str = "bettermemory sync ";

/// The most bytes of one message. A memory has to fit in half of it with
/// its versions, 10,000 of which take 5 MiB.
pub const MOST_BYTES: usize = 16 * 1024 * 1024;

/// The most values of one message. Each takes many times the memory of the
/// few bytes that can stand for it, so [`MOST_BYTES`] alone is no limit on
/// what a message costs to read: with both it is about 300 MiB. The list of
/// what a device holds has the most, one for each memory, and 10,000
/// versions have 120,000.
pub const MOST_VALUES: usize = 300_000;

/// How deep a message's lists and objects go into one another at most. None
/// that is sent goes past 8. One that did could be too deep for the other
/// build, which reads the same store.
const MOST_DEPTH: usize = 32;

/// The most bytes of a message from a device that has not yet shown who it
/// is. A device list is the largest of them.
pub const MOST_GREETING: usize = 256 * 1024;

/// The most bytes read of a first line that is something else.
const MOST_LINE: usize = 64;

#[derive(Debug)]
pub enum WireError {
    /// The other end is no bettermemory, or something printed before it.
    NotSync,
    /// It speaks another number of the protocol.
    Protocol(u32),
    /// A message is over [`MOST_BYTES`].
    TooLong(usize),
    /// A message has more than [`MOST_VALUES`].
    TooMany(usize),
    /// A message is nested past [`MOST_DEPTH`].
    TooDeep,
    /// A message is not JSON.
    NotJson,
    /// The stream ended, or failed.
    Lost(io::Error),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::NotSync => f.write_str(
                "the other end did not answer as bettermemory; if its shell prints something \
                 when it starts, sync cannot read past it",
            ),
            WireError::Protocol(theirs) if *theirs > PROTOCOL => {
                f.write_str("the other device has a newer bettermemory; update this one")
            }
            WireError::Protocol(_) => {
                f.write_str("the other device has an older bettermemory; update it")
            }
            WireError::TooLong(bytes) => write!(f, "a message of {bytes} bytes is too long"),
            WireError::TooMany(values) => {
                write!(f, "a message of {values} values is too much")
            }
            WireError::TooDeep => f.write_str("a message is nested too deep"),
            WireError::NotJson => f.write_str("a message is not JSON"),
            // The other end is gone, by reading or by writing.
            WireError::Lost(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                f.write_str("the connection was lost")
            }
            WireError::Lost(e) => write!(f, "the connection was lost: {e}"),
        }
    }
}

impl std::error::Error for WireError {}

impl From<io::Error> for WireError {
    fn from(e: io::Error) -> Self {
        WireError::Lost(e)
    }
}

/// Write the first line.
pub fn open(to: &mut dyn Write) -> Result<(), WireError> {
    to.write_all(format!("{NAME}{PROTOCOL}\n").as_bytes())?;
    Ok(to.flush()?)
}

/// Read the other side's first line.
pub fn opened(from: &mut dyn Read) -> Result<(), WireError> {
    let mut line = Vec::new();
    let mut byte = [0];
    while line.len() < MOST_LINE {
        // Byte by byte: what follows the line is a message.
        from.read_exact(&mut byte)?;
        if byte == *b"\n" {
            break;
        }
        line.push(byte[0]);
    }
    let theirs = std::str::from_utf8(&line)
        .ok()
        .and_then(|line| line.strip_prefix(NAME))
        .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse().ok())
        .ok_or(WireError::NotSync)?;
    if theirs == PROTOCOL {
        Ok(())
    } else {
        Err(WireError::Protocol(theirs))
    }
}

pub fn send(to: &mut dyn Write, message: &PyValue) -> Result<(), WireError> {
    let text = json::canonical_payload(message).map_err(|_| WireError::NotJson)?;
    let length = u32::try_from(text.len())
        .ok()
        .filter(|_| text.len() <= MOST_BYTES)
        .ok_or(WireError::TooLong(text.len()))?;
    // In one piece: SSH sends each write as a packet of its own.
    let message = [&length.to_be_bytes(), text.as_bytes()].concat();
    to.write_all(&message)?;
    Ok(to.flush()?)
}

/// About how many values the JSON `text` has, without reading them: each
/// follows a comma or opens a list or an object.
pub fn values(text: &str) -> usize {
    let (mut count, mut in_text, mut escaped) = (0, false, false);
    for byte in text.bytes() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if in_text => escaped = true,
            b'"' => in_text = !in_text,
            b',' | b'[' | b'{' if !in_text => count += 1,
            _ => {}
        }
    }
    count
}

/// Do lists and objects of the JSON `text` go more than `most` into one
/// another?
fn is_deeper(text: &str, most: usize) -> bool {
    let (mut depth, mut in_text, mut escaped) = (0_usize, false, false);
    for byte in text.bytes() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if in_text => escaped = true,
            b'"' => in_text = !in_text,
            b'[' | b'{' if !in_text => {
                depth += 1;
                if depth > most {
                    return true;
                }
            }
            b']' | b'}' if !in_text => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Read a message of at most `most` bytes.
pub fn receive(from: &mut dyn Read, most: usize) -> Result<PyValue, WireError> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > most {
        return Err(WireError::TooLong(length));
    }
    // Grown as the bytes come, not to what the other side says will come.
    let mut bytes = Vec::new();
    from.take(length as u64).read_to_end(&mut bytes)?;
    if bytes.len() < length {
        return Err(WireError::Lost(io::ErrorKind::UnexpectedEof.into()));
    }
    let text = String::from_utf8(bytes).map_err(|_| WireError::NotJson)?;
    let values = values(&text);
    if values > MOST_VALUES {
        return Err(WireError::TooMany(values));
    }
    if is_deeper(&text, MOST_DEPTH) {
        return Err(WireError::TooDeep);
    }
    json::loads(&crate::unicode::cps(&text)).map_err(|_| WireError::NotJson)
}
