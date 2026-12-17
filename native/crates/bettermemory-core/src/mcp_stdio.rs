//! How mcp 2.3.0's stdio transport (`mcp.server.stdio.stdio_server`)
//! reads the wire and writes it (see the README's "How the stdio
//! transport reads and writes the wire").
//!
//! Reading: stdin's bytes through `TextIOWrapper(buffer,
//! encoding="utf-8", errors="replace")` with universal newlines, one line
//! at a time ([`LineReader`]), each line through
//! `jsonrpc_message_adapter.validate_json(line, by_name=False)`
//! ([`read_line`]). A line that call refuses is handed to the dispatcher
//! as an exception, which it logs and drops: no reply.
//!
//! `validate_json` reads the line in pydantic-core's JSON mode. Every
//! input compared (the JSON grammar's edges, repeated keys, the strict
//! `id`, `ErrorData.code`'s lax `int`, a byte order mark, a seeded sweep
//! of mutated messages) took the same member and values, or the same
//! refusal, as `validate_python(from_json(line))`, so the line is read by
//! [`crate::jiter::from_json`] and [`crate::mcp_message::validate`], and
//! nothing here is JSON mode's own.
//!
//! Writing: each message's dump (`model_dump_json(by_alias=True,
//! exclude_unset=True)`, an argument here) and `"\n"` through
//! `TextIOWrapper(buffer, encoding="utf-8")`, which writes each line
//! feed as `os.linesep` ([`frame`], [`LINESEP`]).
//!
//! No regular expression is used.

use crate::jiter::from_json;
use crate::mcp_message::{validate, Message, Refused};

/// `os.linesep` on this target, which `TextIOWrapper` writes for each
/// line feed (`newline=None`): `"\r\n"` on Windows.
#[cfg(windows)]
pub const LINESEP: &str = "\r\n";
/// `os.linesep` on this target, which `TextIOWrapper` writes for each
/// line feed (`newline=None`): `"\n"` off Windows.
#[cfg(not(windows))]
pub const LINESEP: &str = "\n";

/// What the transport hands the dispatcher for one line.
#[derive(Clone, Debug, PartialEq)]
pub enum Inbound {
    /// The message the line holds.
    Message(Message),
    /// `validate_json` refused the line: the dispatcher drops it and
    /// nothing is written back.
    Dropped,
    /// A line the port cannot read as the reference does (none is known:
    /// `from_json` gives no value `validate` declines). The caller logs it.
    NotPorted(&'static str),
}

/// `jsonrpc_message_adapter.validate_json(line, by_name=False)`: the
/// message, or the line dropped. The line is as [`LineReader`] hands it
/// on, its `"\n"` included (JSON whitespace).
pub fn read_line(line: &str) -> Inbound {
    let Ok(raw) = from_json(line.as_bytes()) else {
        return Inbound::Dropped;
    };
    match validate(&raw) {
        Ok(message) => Inbound::Message(message),
        Err(Refused::Invalid(_)) => Inbound::Dropped,
        Err(Refused::NotPorted(why)) => Inbound::NotPorted(why),
    }
}

/// `TextIOWrapper(buffer, encoding="utf-8", errors="replace")` read line
/// by line as `async for line in stdin` reads it.
///
/// - UTF-8 is decoded incrementally: a sequence cut between reads is
///   joined, one that cannot be completed becomes U+FFFD (one for each
///   maximal subpart, CPython's rule and Rust's), and a sequence still
///   incomplete at the end of input one U+FFFD. As CPython's stateful
///   decoder does, a read ending in 0xED and a byte of 0xA0 to 0xBF (a
///   surrogate's first two bytes) holds them, though they can only be
///   replaced: the text before them is handed on, and a `"\r"` just
///   before them waits with them.
/// - Universal newlines: `"\r\n"`, a lone `"\r"` and `"\n"` each end a
///   line and are handed on as `"\n"`. A `"\r"` that ends what has been
///   decoded so far is held until the next character or the end of input
///   says which it is (`IncrementalNewlineDecoder`), so the line it ends
///   waits for the next read. No other character ends a line (U+2028,
///   U+0085, a vertical tab: `str.splitlines` breaks, not these).
/// - The last line may lack its newline. A line of any length is read
///   whole.
#[derive(Debug, Default)]
pub struct LineReader {
    /// The bytes of a sequence not yet complete (at most three).
    pending: Vec<u8>,
    /// A `"\r"` decoded last and not yet handed on.
    cr: bool,
    /// The line read so far.
    line: String,
}

impl LineReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// The lines one read completes, in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let text = self.decode(bytes, false);
        let mut out = Vec::new();
        self.translate(&text, false, &mut out);
        out
    }

    /// The lines the end of input hands on: what was held, and the last
    /// line where it lacks a newline.
    pub fn finish(mut self) -> Vec<String> {
        let text = self.decode(&[], true);
        let mut out = Vec::new();
        self.translate(&text, true, &mut out);
        if !self.line.is_empty() {
            out.push(std::mem::take(&mut self.line));
        }
        out
    }

    /// The incremental UTF-8 decoder with `errors="replace"`.
    fn decode(&mut self, bytes: &[u8], last: bool) -> String {
        let joined;
        let mut rest = if self.pending.is_empty() {
            bytes
        } else {
            let mut held = std::mem::take(&mut self.pending);
            held.extend_from_slice(bytes);
            joined = held;
            joined.as_slice()
        };
        let mut out = String::with_capacity(rest.len());
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    return out;
                }
                Err(e) => {
                    let (good, after) = rest.split_at(e.valid_up_to());
                    out.push_str(&String::from_utf8_lossy(good));
                    match e.error_len() {
                        // CPython's stateful decoder holds a lead byte 0xED
                        // and a byte of 0xA0 to 0xBF that end the input (a
                        // surrogate cut short, which `surrogatepass` would
                        // complete): replaced only once more input or the
                        // end shows the sequence.
                        Some(_) if !last && matches!(after, [0xED, 0xA0..=0xBF]) => {
                            self.pending = after.to_vec();
                            return out;
                        }
                        Some(n) => {
                            out.push('\u{FFFD}');
                            rest = &after[n..];
                        }
                        None if last => {
                            out.push('\u{FFFD}');
                            return out;
                        }
                        None => {
                            self.pending = after.to_vec();
                            return out;
                        }
                    }
                }
            }
        }
    }

    /// Universal newlines over decoded text, each line ended handed on.
    /// The text is passed over a run at a time, each run ending at a
    /// `"\r"` or a `"\n"`.
    fn translate(&mut self, text: &str, last: bool, out: &mut Vec<String>) {
        let bytes = text.as_bytes();
        let mut i = 0;
        if self.cr {
            if bytes.is_empty() && !last {
                return;
            }
            if bytes.first() == Some(&b'\n') {
                i = 1;
            }
            self.cr = false;
            self.end_line(out);
        }
        while i < bytes.len() {
            let Some(k) = bytes[i..].iter().position(|&b| b == b'\r' || b == b'\n') else {
                self.line.push_str(&text[i..]);
                return;
            };
            let at = i + k;
            self.line.push_str(&text[i..at]);
            i = at + 1;
            if bytes[at] == b'\r' {
                match bytes.get(i) {
                    None if !last => {
                        self.cr = true;
                        return;
                    }
                    Some(b'\n') => i += 1,
                    _ => {}
                }
            }
            self.end_line(out);
        }
    }

    fn end_line(&mut self, out: &mut Vec<String>) {
        self.line.push('\n');
        out.push(std::mem::take(&mut self.line));
    }
}

/// The lines of a whole stream that arrives in `reads`, each with the
/// index of the read that handed it on (`reads.len()` for the end of
/// input).
pub fn read_lines<'a>(reads: impl IntoIterator<Item = &'a [u8]>) -> Vec<(usize, String)> {
    let mut reader = LineReader::new();
    let mut out = Vec::new();
    let mut at = 0;
    for bytes in reads {
        out.extend(reader.feed(bytes).into_iter().map(|line| (at, line)));
        at += 1;
    }
    out.extend(reader.finish().into_iter().map(|line| (at, line)));
    out
}

/// The bytes `stdout.write(json + "\n")` puts on the wire where the line
/// separator is `linesep`: every line feed written as `linesep`, the text
/// encoded as UTF-8 (a `&str` holds no lone surrogate, which the
/// reference's strict encoder would refuse).
pub fn frame(json: &str, linesep: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(json.len() + linesep.len());
    for (i, piece) in json.split('\n').enumerate() {
        if i > 0 {
            out.extend_from_slice(linesep.as_bytes());
        }
        out.extend_from_slice(piece.as_bytes());
    }
    out.extend_from_slice(linesep.as_bytes());
    out
}

/// [`frame`] with this target's [`LINESEP`].
pub fn frame_here(json: &str) -> Vec<u8> {
    frame(json, LINESEP)
}
