//! pydantic-core 2.50.1's `from_json`, as the reference meets it: the MCP
//! SDK's streamable HTTP transport reads a request body with
//! `pydantic_core.from_json(body)` and answers a `ValueError` with
//! `Parse error: {e}`; its OAuth helpers read a registration response the
//! same way.
//!
//! `from_json` with its defaults (`allow_inf_nan=True`, no partial mode,
//! duplicate keys allowed, floats as `float`) is jiter 0.16.0's
//! `PythonParse` over `Parser`, `NumberAny`, `StringDecoder` and
//! `LinePosition`, written out here step for step, so the same bytes are
//! accepted, the same values come out and each refusal carries jiter's
//! message with the same `at line L column C` (counted in bytes, a line
//! ending at each `\n`, as `LinePosition::find` counts them):
//!
//! - nesting: the top value is free and each array item or object value
//!   below it takes one of 200 levels, so 201 nested arrays load and the
//!   202nd, or a scalar inside the 201st, is `recursion limit exceeded`;
//! - integers: of any size, until the integer part (its `-` counted) is
//!   longer than 4,300 bytes, which is `number out of range` at the
//!   4,302nd byte of the number, a float's integer part included;
//! - floats: correctly rounded (jiter's `lexical`, std's parser here), out
//!   of range to an infinity or a zero, `NaN`, `Infinity` and
//!   `-Infinity` read;
//! - strings: UTF-8 checked once the closing quote is found, the position
//!   of a bad byte counted in the decoded bytes after the opening quote
//!   (jiter's tape), so escapes before it pull it left; no lone surrogate
//!   gets through an escape;
//! - an object keeps a repeated key where it first stood with its last
//!   value, as `PyDict_SetItem` does.
//!
//! Nothing here recurses more than 201 levels and nothing is quadratic in
//! the input.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::pyvalue::{PyStr, PyValue};
use crate::unicode;

/// jiter's `DEFAULT_RECURSION_LIMIT`.
const RECURSION_LIMIT: u8 = 200;

/// The longest integer part, in bytes from the number's first, that jiter
/// reads (`IntParse::parse`'s `(new_index - start) > 4300`).
const MAX_INT_LEN: usize = 4300;

/// jiter's `JsonErrorType`, those `from_json` can raise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    EofList,
    EofObject,
    EofString,
    EofValue,
    Colon,
    ListCommaOrEnd,
    ObjectCommaOrEnd,
    Ident,
    Value,
    Escape,
    Number,
    OutOfRange,
    CodePoint,
    Control,
    KeyNotString,
    LoneSurrogate,
    TrailingComma,
    TrailingCharacters,
    HexEnd,
    Recursion,
}

impl Kind {
    /// `JsonErrorType`'s `Display`.
    fn text(self) -> &'static str {
        match self {
            Kind::EofList => "EOF while parsing a list",
            Kind::EofObject => "EOF while parsing an object",
            Kind::EofString => "EOF while parsing a string",
            Kind::EofValue => "EOF while parsing a value",
            Kind::Colon => "expected `:`",
            Kind::ListCommaOrEnd => "expected `,` or `]`",
            Kind::ObjectCommaOrEnd => "expected `,` or `}`",
            Kind::Ident => "expected ident",
            Kind::Value => "expected value",
            Kind::Escape => "invalid escape",
            Kind::Number => "invalid number",
            Kind::OutOfRange => "number out of range",
            Kind::CodePoint => "invalid unicode code point",
            Kind::Control => "control character (\\u0000-\\u001F) found while parsing a string",
            Kind::KeyNotString => "key must be a string",
            Kind::LoneSurrogate => "lone leading surrogate in hex escape",
            Kind::TrailingComma => "trailing comma",
            Kind::TrailingCharacters => "trailing characters",
            Kind::HexEnd => "unexpected end of hex escape",
            Kind::Recursion => "recursion limit exceeded",
        }
    }
}

/// A refusal and the byte index it names.
#[derive(Debug)]
struct Error {
    kind: Kind,
    index: usize,
}

type Res<T> = Result<T, Error>;

fn fail<T>(kind: Kind, index: usize) -> Res<T> {
    Err(Error { kind, index })
}

/// `pydantic_core.from_json(data)`: the value, or the `ValueError`'s
/// message.
pub fn from_json(data: &[u8]) -> Result<PyValue, PyStr> {
    let mut parser = Parser {
        data,
        index: 0,
        limit: RECURSION_LIMIT,
    };
    parser.document().map_err(|e| {
        let (line, column) = line_position(data, e.index);
        unicode::cps(&format!("{} at line {line} column {column}", e.kind.text()))
    })
}

/// `LinePosition::find`: the line and column of byte `find`, both from 1,
/// a `\n` counted on the line it starts (column 0); past the end, the
/// last line and its length.
pub fn line_position(data: &[u8], find: usize) -> (usize, usize) {
    let mut line = 1;
    let mut line_start = 0;
    for (index, &byte) in data.iter().enumerate() {
        if byte == b'\n' {
            line += 1;
            line_start = index + 1;
        }
        if index == find {
            return (line, index + 1 - line_start);
        }
    }
    (line, data.len().saturating_sub(line_start))
}

/// `Peek::is_num`.
fn is_num(first: u8) -> bool {
    first.is_ascii_digit() || matches!(first, b'-' | b'I' | b'N')
}

/// `parse::consume_ident`: `rest` after the byte at `index`; the index
/// past it.
fn consume_ident(data: &[u8], index: usize, rest: &[u8]) -> Res<usize> {
    if data.get(index + 1..=index + rest.len()) == Some(rest) {
        return Ok(index + rest.len() + 1);
    }
    let mut at = index + 1;
    for want in rest {
        match data.get(at) {
            Some(got) if got == want => at += 1,
            Some(_) => return fail(Kind::Ident, at),
            None => break,
        }
    }
    fail(Kind::EofValue, at)
}

/// `consume_exponential`, from the byte after `e`.
fn consume_exponential(data: &[u8], mut index: usize) -> Res<usize> {
    if matches!(data.get(index), Some(b'-' | b'+')) {
        index += 1;
    }
    match data.get(index) {
        Some(d) if d.is_ascii_digit() => {}
        Some(_) => return fail(Kind::Number, index),
        None => return fail(Kind::EofValue, index),
    }
    while data.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    Ok(index)
}

/// `consume_decimal`, from the byte after the point.
fn consume_decimal(data: &[u8], mut index: usize) -> Res<usize> {
    match data.get(index) {
        Some(d) if d.is_ascii_digit() => {}
        Some(_) => return fail(Kind::Number, index),
        None => return fail(Kind::EofValue, index),
    }
    while let Some(next) = data.get(index) {
        match next {
            b'0'..=b'9' => index += 1,
            b'e' | b'E' => return consume_exponential(data, index + 1),
            _ => break,
        }
    }
    Ok(index)
}

/// `parse_u4`: four hex digits after the byte at `index` (the `u`); the
/// value and the index of the last digit.
fn parse_u4(data: &[u8], mut index: usize) -> Res<(u32, usize)> {
    let Some(digits) = data.get(index + 1..index + 5) else {
        return fail(Kind::EofString, data.len());
    };
    let mut n = 0;
    for &c in digits {
        index += 1;
        let hex = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return fail(Kind::Escape, index),
        };
        n = (n << 4) | u32::from(hex);
    }
    Ok((n, index))
}

/// `parse_escape`: the character of a `\u` escape (a surrogate pair read
/// whole) and the index of its last hex digit.
fn parse_escape(data: &[u8], index: usize) -> Res<(char, usize)> {
    let (n, index) = parse_u4(data, index)?;
    match n {
        0xDC00..=0xDFFF => fail(Kind::LoneSurrogate, index),
        0xD800..=0xDBFF => match data.get(index + 1..index + 3) {
            Some(b"\\u") => {
                let (low, index) = parse_u4(data, index + 2)?;
                if !(0xDC00..=0xDFFF).contains(&low) {
                    return fail(Kind::LoneSurrogate, index);
                }
                let c = (((n - 0xD800) << 10) | (low - 0xDC00)) + 0x1_0000;
                match char::from_u32(c) {
                    Some(c) => Ok((c, index)),
                    None => fail(Kind::EofString, index),
                }
            }
            Some([b'\\', _]) => fail(Kind::HexEnd, index + 2),
            Some(_) => fail(Kind::HexEnd, index + 1),
            None => match data.get(index + 1) {
                Some(b'\\') | None => fail(Kind::EofString, data.len()),
                Some(_) => fail(Kind::HexEnd, index + 1),
            },
        },
        _ => match char::from_u32(n) {
            Some(c) => Ok((c, index)),
            None => fail(Kind::Escape, index),
        },
    }
}

/// `to_str`'s check: the decoded bytes as UTF-8; a bad byte is named at
/// `start` plus its offset in `bytes` plus one.
fn check_utf8(bytes: &[u8], start: usize) -> Res<()> {
    match std::str::from_utf8(bytes) {
        Ok(_) => Ok(()),
        Err(e) => fail(Kind::CodePoint, start + e.valid_up_to() + 1),
    }
}

/// `to_str`: checked UTF-8 bytes as code points, ASCII widened byte by
/// byte.
fn code_points(bytes: &[u8]) -> PyStr {
    if bytes.is_ascii() {
        return bytes.iter().map(|&b| u32::from(b)).collect();
    }
    unicode::cps(&String::from_utf8_lossy(bytes))
}

/// Each byte of a word set to one.
const ONES: u64 = u64::from_le_bytes([0x01; 8]);
/// Each byte of a word set to its high bit.
const HIGHS: u64 = u64::from_le_bytes([0x80; 8]);

/// Whether some byte of `word` is below `bound` (at most 0x80): the high
/// bit of a byte survives `byte - bound` only when the byte was below it
/// (or a lower byte borrowed, which needs a byte below it first), and
/// `!word` drops the bytes that had it set already.
fn holds_below(word: u64, bound: u8) -> bool {
    word.wrapping_sub(ONES * u64::from(bound)) & !word & HIGHS != 0
}

/// Whether some byte of `word` is `byte`.
fn holds_byte(word: u64, byte: u8) -> bool {
    holds_below(word ^ (ONES * u64::from(byte)), 1)
}

/// `decode_chunk`'s scan: the index of the first quote, backslash or
/// control byte at or after `index`, or the input's length. Eight bytes
/// are passed over at a time while none of them is one of those.
fn plain_run_end(data: &[u8], mut index: usize) -> usize {
    while let Some(chunk) = data.get(index..index + 8) {
        let mut word = [0; 8];
        word.copy_from_slice(chunk);
        let word = u64::from_le_bytes(word);
        if holds_byte(word, b'"') || holds_byte(word, b'\\') || holds_below(word, 0x20) {
            break;
        }
        index += 8;
    }
    while let Some(&c) = data.get(index) {
        if c == b'"' || c == b'\\' || c < 0x20 {
            break;
        }
        index += 1;
    }
    index
}

struct Parser<'j> {
    data: &'j [u8],
    index: usize,
    /// The levels left (`PythonParser::recursion_limit`).
    limit: u8,
}

impl<'j> Parser<'j> {
    /// `PythonParser::parse` with partial mode off.
    fn document(&mut self) -> Res<PyValue> {
        let peek = self.peek()?;
        let value = self.take_value(peek)?;
        match self.eat_whitespace() {
            None => Ok(value),
            Some(_) => fail(Kind::TrailingCharacters, self.index),
        }
    }

    fn eat_whitespace(&mut self) -> Option<u8> {
        while let Some(&next) = self.data.get(self.index) {
            match next {
                b' ' | b'\r' | b'\t' | b'\n' => self.index += 1,
                _ => return Some(next),
            }
        }
        None
    }

    fn peek(&mut self) -> Res<u8> {
        match self.eat_whitespace() {
            Some(next) => Ok(next),
            None => fail(Kind::EofValue, self.index),
        }
    }

    /// `check_take_value`: one level down.
    fn check_take_value(&mut self, peek: u8) -> Res<PyValue> {
        if self.limit == 0 {
            return fail(Kind::Recursion, self.index);
        }
        self.limit -= 1;
        let value = self.take_value(peek);
        self.limit += 1;
        value
    }

    /// `py_take_value`.
    fn take_value(&mut self, peek: u8) -> Res<PyValue> {
        let ident = |p: &mut Self, rest: &[u8], value: PyValue| {
            p.index = consume_ident(p.data, p.index, rest)?;
            Ok(value)
        };
        match peek {
            b'n' => ident(self, b"ull", PyValue::None),
            b't' => ident(self, b"rue", PyValue::Bool(true)),
            b'f' => ident(self, b"alse", PyValue::Bool(false)),
            b'"' => self.string().map(|text| PyValue::Str(code_points(&text))),
            b'[' => self.array(),
            b'{' => self.object(),
            _ => {
                let start = self.index;
                match self.number(start, peek) {
                    Ok((value, end)) => {
                        self.index = end;
                        Ok(value)
                    }
                    Err(e) if is_num(peek) => Err(e),
                    Err(_) => fail(Kind::Value, start),
                }
            }
        }
    }

    fn array(&mut self) -> Res<PyValue> {
        self.index += 1;
        let mut items = Vec::new();
        let mut peek = match self.eat_whitespace() {
            None => return fail(Kind::EofList, self.index),
            Some(b']') => {
                self.index += 1;
                return Ok(PyValue::List(items));
            }
            Some(next) => next,
        };
        loop {
            items.push(self.check_take_value(peek)?);
            // `array_step`.
            match self.eat_whitespace() {
                None => return fail(Kind::EofList, self.index),
                Some(b',') => {
                    self.index += 1;
                    peek = match self.eat_whitespace() {
                        None => return fail(Kind::EofValue, self.index),
                        Some(b']') => return fail(Kind::TrailingComma, self.index),
                        Some(next) => next,
                    };
                }
                Some(b']') => {
                    self.index += 1;
                    return Ok(PyValue::List(items));
                }
                Some(_) => return fail(Kind::ListCommaOrEnd, self.index),
            }
        }
    }

    fn object(&mut self) -> Res<PyValue> {
        self.index += 1;
        let mut items: Vec<(PyValue, PyValue)> = Vec::new();
        // Keys are told apart by their decoded UTF-8, borrowed from the
        // input when they hold no escape, so a repeat allocates nothing.
        let mut at: HashMap<Cow<'_, [u8]>, usize> = HashMap::new();
        match self.eat_whitespace() {
            None => return fail(Kind::EofObject, self.index),
            Some(b'"') => {}
            Some(b'}') => {
                self.index += 1;
                return Ok(PyValue::Dict(items));
            }
            Some(_) => return fail(Kind::KeyNotString, self.index),
        }
        loop {
            let key = self.object_key()?;
            let peek = self.peek()?;
            let value = self.check_take_value(peek)?;
            match at.get(&key) {
                Some(&i) => items[i].1 = value,
                None => {
                    items.push((PyValue::Str(code_points(&key)), value));
                    at.insert(key, items.len() - 1);
                }
            }
            // `object_step`.
            match self.eat_whitespace() {
                None => return fail(Kind::EofObject, self.index),
                Some(b',') => {
                    self.index += 1;
                    match self.eat_whitespace() {
                        Some(b'"') => {}
                        Some(b'}') => return fail(Kind::TrailingComma, self.index),
                        Some(_) => return fail(Kind::KeyNotString, self.index),
                        None => return fail(Kind::EofValue, self.index),
                    }
                }
                Some(b'}') => {
                    self.index += 1;
                    return Ok(PyValue::Dict(items));
                }
                Some(_) => return fail(Kind::ObjectCommaOrEnd, self.index),
            }
        }
    }

    /// `object_key`: the key's checked UTF-8 and its colon.
    fn object_key(&mut self) -> Res<Cow<'j, [u8]>> {
        let key = self.string()?;
        match self.eat_whitespace() {
            Some(b':') => {
                self.index += 1;
                Ok(key)
            }
            Some(_) => fail(Kind::Colon, self.index),
            None => fail(Kind::EofObject, self.index),
        }
    }

    /// `StringDecoder::decode` from the opening quote at `self.index`:
    /// the plain runs and the escapes' bytes on one tape, checked as UTF-8
    /// once the closing quote is found. A string without an escape is its
    /// own tape, borrowed from the input.
    fn string(&mut self) -> Res<Cow<'j, [u8]>> {
        let data = self.data;
        let start = self.index + 1;
        let mut tape = Vec::new();
        let mut index = start;
        loop {
            // `decode_chunk`.
            let run = index;
            index = plain_run_end(data, index);
            match data.get(index) {
                None => return fail(Kind::EofString, index),
                Some(b'"' | b'\\') => {}
                Some(_) => return fail(Kind::Control, index),
            }
            if data[index] == b'"' {
                self.index = index + 1;
                let text = if run == start {
                    Cow::Borrowed(&data[start..index])
                } else {
                    tape.extend_from_slice(&data[run..index]);
                    Cow::Owned(tape)
                };
                check_utf8(&text, start)?;
                return Ok(text);
            }
            tape.extend_from_slice(&data[run..index]);
            index += 1;
            let Some(&escaped) = data.get(index) else {
                return fail(Kind::EofString, index);
            };
            match escaped {
                b'"' | b'\\' | b'/' => tape.push(escaped),
                b'b' => tape.push(0x08),
                b'f' => tape.push(0x0C),
                b'n' => tape.push(b'\n'),
                b'r' => tape.push(b'\r'),
                b't' => tape.push(b'\t'),
                b'u' => {
                    let (c, last) = parse_escape(data, index)?;
                    index = last;
                    tape.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                _ => return fail(Kind::Escape, index),
            }
            index += 1;
        }
    }

    /// `NumberAny::decode` from `start`, whose byte is `first`: the value
    /// and the index past it.
    fn number(&self, start: usize, first: u8) -> Res<(PyValue, usize)> {
        let data = self.data;
        if first == b'N' {
            let end = consume_ident(data, start, b"aN")?;
            return Ok((PyValue::Float(f64::NAN), end));
        }
        let negative = first == b'-';
        let index = start + usize::from(negative);
        match data.get(index) {
            None => fail(Kind::EofValue, index),
            Some(b'0') => match data.get(index + 1) {
                Some(b'.' | b'e' | b'E') => float(data, start, index + 1),
                Some(d) if d.is_ascii_digit() => fail(Kind::Number, index + 1),
                _ => Ok((PyValue::Int("0".into()), index + 1)),
            },
            Some(b'I') => {
                let end = consume_ident(data, index, b"nfinity")?;
                let inf = if negative {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                };
                Ok((PyValue::Float(inf), end))
            }
            Some(b'1'..=b'9') => {
                let mut end = index + 1;
                while data.get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1;
                }
                if end - start > MAX_INT_LEN {
                    return fail(Kind::OutOfRange, start + MAX_INT_LEN + 1);
                }
                match data.get(end) {
                    Some(b'.' | b'e' | b'E') => float(data, start, end),
                    _ => {
                        let text = data[start..end].iter().map(|&b| char::from(b)).collect();
                        Ok((PyValue::Int(text), end))
                    }
                }
            }
            Some(_) => fail(Kind::Number, index),
        }
    }
}

/// `NumberFloat::decode` once the integer part ends at `mark` (a point or
/// an `e`): `NumberRange`'s end or its refusal, and the correctly rounded
/// value of the text, as `lexical` reads it.
fn float(data: &[u8], start: usize, mark: usize) -> Res<(PyValue, usize)> {
    let end = if data[mark] == b'.' {
        consume_decimal(data, mark + 1)?
    } else {
        consume_exponential(data, mark + 1)?
    };
    let text: String = data[start..end].iter().map(|&b| char::from(b)).collect();
    // The text is `-?digits(.digits)?([eE][+-]?digits)?`, which std reads.
    let value = text.parse::<f64>().unwrap_or(f64::NAN);
    Ok((PyValue::Float(value), end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(data: &[u8]) -> String {
        match from_json(data) {
            Ok(v) => panic!("{data:?} loaded {v:?}"),
            Err(e) => unicode::to_string(&e).expect("text"),
        }
    }

    #[test]
    fn positions_count_bytes_and_newlines() {
        assert_eq!(line_position(b"", 0), (1, 0));
        assert_eq!(line_position(b"ab", 5), (1, 2));
        assert_eq!(line_position(b"a\nb", 1), (2, 0));
        assert_eq!(line_position(b"a\nb", 2), (2, 1));
    }

    #[test]
    fn refusals_name_their_place() {
        assert_eq!(msg(b""), "EOF while parsing a value at line 1 column 0");
        assert_eq!(msg(b"[1,]"), "trailing comma at line 1 column 4");
        assert_eq!(
            msg(b"\"\\ud800x\""),
            "unexpected end of hex escape at line 1 column 8"
        );
        assert_eq!(
            msg(b"\"\\n\xff\""),
            "invalid unicode code point at line 1 column 4"
        );
    }

    #[test]
    fn values_are_pythons() {
        assert_eq!(from_json(b"-0").ok(), Some(PyValue::Int("0".into())));
        assert_eq!(
            from_json(b"{\"a\":1,\"b\":2,\"a\":3}").ok(),
            Some(PyValue::Dict(vec![
                (PyValue::str("a"), PyValue::Int("3".into())),
                (PyValue::str("b"), PyValue::Int("2".into())),
            ]))
        );
    }
}
