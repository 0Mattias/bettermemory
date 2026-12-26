//! `answer_size.py` whole: how much text of memories one answer carries
//! (`Room`), and what a search hit carries whole.

use crate::pyvalue::PyValue;
use crate::unicode::cps;

/// `ANSWER_TEXT_BYTES`: the UTF-8 bytes of memory text in one answer.
pub const ANSWER_TEXT_BYTES: usize = 40_000;
/// `WHOLE_HIT_CHARS`: the longest text a search hit carries whole.
pub const WHOLE_HIT_CHARS: usize = 600;
/// `WHOLE_TEXTS_CHARS`: the characters of whole texts one search carries.
pub const WHOLE_TEXTS_CHARS: usize = 6_000;

const BACK_TO_A_SPACE: usize = 200;
const LEAST: usize = 1_000;

/// `take`'s refusal: `start` is no place in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfText {
    pub start: i64,
    pub length: usize,
}

impl std::fmt::Display for OutOfText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`start` is {}, and the text has {} characters",
            self.start, self.length
        )
    }
}

/// `Room`: what is left of one answer's limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub left: usize,
}

impl Default for Room {
    fn default() -> Self {
        Room {
            left: ANSWER_TEXT_BYTES,
        }
    }
}

/// The text of one memory an answer carries, and which part it is, None for
/// the whole.
pub type Taken = (Vec<u32>, Option<PyValue>);

impl Room {
    /// `take(memory_id, body, start)`.
    pub fn take(&mut self, id: &[u32], body: &[u32], start: i64) -> Result<Taken, OutOfText> {
        let refused = OutOfText {
            start,
            length: body.len(),
        };
        let from = usize::try_from(start).map_err(|_| refused)?;
        if from > 0 && from >= body.len() {
            return Err(refused);
        }
        let end = end_of(body, from, self.left);
        let text = body[from..end].to_vec();
        self.left -= text.iter().map(|&c| bytes(c)).sum::<usize>();
        if from == 0 && end == body.len() {
            return Ok((text, None));
        }
        let count = |n: usize| PyValue::Int(n.to_string());
        let mut part = vec![
            (PyValue::str("from"), count(from)),
            (PyValue::str("to"), count(end)),
            (PyValue::str("of"), count(body.len())),
        ];
        if end < body.len() {
            let mut call = cps("memory_show(id=\"");
            call.extend_from_slice(id);
            call.extend(cps(&format!("\", start={end})")));
            part.push((PyValue::str("read_on"), PyValue::Str(call)));
        }
        Ok((text, Some(PyValue::Dict(part))))
    }
}

/// The UTF-8 length of one code point; a surrogate takes three, as
/// ``surrogatepass`` writes it.
fn bytes(c: u32) -> usize {
    match c {
        0..=0x7F => 1,
        0x80..=0x7FF => 2,
        0x800..=0xFFFF => 3,
        _ => 4,
    }
}

/// `_end(body, start, room)`.
fn end_of(body: &[u32], start: usize, room: usize) -> usize {
    let mut end = start;
    let mut taken = 0;
    while let Some(&c) = body.get(end) {
        if taken + bytes(c) > room {
            break;
        }
        taken += bytes(c);
        end += 1;
    }
    if end == body.len() {
        return end;
    }
    if room < LEAST {
        return start;
    }
    let least = start.max(end.saturating_sub(BACK_TO_A_SPACE));
    (least + 1..=end)
        .rev()
        .find(|&at| crate::unicode::py_strip(&body[at - 1..at]).is_empty())
        .unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_read_part_by_part_to_its_end() {
        let body = cps(&"\u{65e5} word ".repeat(9_000));
        let (mut from, mut read) = (0i64, Vec::new());
        loop {
            let (text, part) = Room::default().take(&cps("X"), &body, from).unwrap();
            assert!(text.iter().map(|&c| bytes(c)).sum::<usize>() <= ANSWER_TEXT_BYTES);
            from += text.len() as i64;
            read.extend(text);
            if part.expect("a part").get("read_on").is_none() {
                break;
            }
        }
        assert_eq!(read, body);
    }

    #[test]
    fn a_text_that_does_not_fit_what_is_left_is_not_begun() {
        let mut room = Room { left: 900 };
        let (text, part) = room.take(&cps("X"), &cps(&"word ".repeat(300)), 0).unwrap();
        assert!(text.is_empty() && part.is_some() && room.left == 900);
        assert_eq!(room.take(&cps("X"), &cps("short"), 0).unwrap().1, None);
        let past = room.take(&cps("X"), &cps("short"), 5).unwrap_err();
        assert_eq!(
            past.to_string(),
            "`start` is 5, and the text has 5 characters"
        );
        assert!(room.take(&cps("X"), &cps("short"), -1).is_err());
    }
}
