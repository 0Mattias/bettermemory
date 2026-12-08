//! h11's receive buffer (`h11/_receivebuffer.py` 1-153) as the head
//! reader uses it, and the size limit `Connection.next_event` applies to
//! an incomplete event (`h11/_connection.py` 488-494).

use super::patterns;

/// uvicorn's `h11_max_incomplete_event_size` (`h11_impl.py` 56-62:
/// `DEFAULT_MAX_INCOMPLETE_EVENT_SIZE`, 16 KiB).
pub const MAX_INCOMPLETE_EVENT_SIZE: usize = 16 * 1024;

/// `len(self._receive_buffer) > self._max_incomplete_event_size`: read by
/// `next_event` only where the reader of the state answered `NEED_DATA`,
/// so a complete event in a longer buffer is read whole. The body readers
/// (h11body) take the same rule.
pub fn too_long(buffered: usize) -> bool {
    buffered > MAX_INCOMPLETE_EVENT_SIZE
}

/// `ReceiveBuffer`: the bytes received and not yet read, and where the
/// search for a blank line resumes (`_multiple_lines_search`), so one-byte
/// feeds cost linear time in all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceiveBuffer {
    data: Vec<u8>,
    lines_search: usize,
}

impl ReceiveBuffer {
    /// `__iadd__`.
    pub fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// `bytes(buffer)`.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// `_extract`: the first `count` bytes, out of the buffer; the search
    /// starts again at the front.
    pub fn extract(&mut self, count: usize) -> Vec<u8> {
        self.lines_search = 0;
        self.data.drain(..count.min(self.data.len())).collect()
    }

    /// `maybe_extract_lines`: everything up to the first blank line, as
    /// lines without their line ends (`\n`, one `\r` before it dropped);
    /// `[]` where the buffer starts with a line end; `None` where no blank
    /// line has arrived (`blank_line_regex`, `\n\r?\n`, searched from where
    /// the last search could not have found one).
    pub fn extract_lines(&mut self) -> Option<Vec<Vec<u8>>> {
        if self.data.first() == Some(&b'\n') {
            self.extract(1);
            return Some(Vec::new());
        }
        if self.data.starts_with(b"\r\n") {
            self.extract(2);
            return Some(Vec::new());
        }
        let from = isize::try_from(self.lines_search).unwrap_or(isize::MAX);
        let found = patterns()
            .blank_line
            .search(self.data.as_slice(), from, isize::MAX)
            .ok()
            .flatten();
        let Some((_, end)) = found.and_then(|m| m.span(0)) else {
            self.lines_search = self.data.len().saturating_sub(2);
            return None;
        };
        let out = self.extract(usize::try_from(end).unwrap_or(0));
        let mut lines: Vec<Vec<u8>> = out
            .split(|&b| b == b'\n')
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec())
            .collect();
        // The match ends `\n\r?\n`: the last two pieces are empty.
        lines.truncate(lines.len().saturating_sub(2));
        Some(lines)
    }

    /// `is_next_line_obviously_invalid_request_line`: the first byte is
    /// below `0x21` (a control byte, a space, a TLS record's `0x16`).
    pub fn obviously_invalid(&self) -> bool {
        self.data.first().is_some_and(|&b| b < 0x21)
    }
}
