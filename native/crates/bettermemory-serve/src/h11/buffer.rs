//! h11's receive buffer (`h11/_receivebuffer.py` 1-153) as the head
//! readers use it, and the size limit `Connection.next_event` applies to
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
///
/// Bytes read off the front are skipped (`start`) and dropped when the
/// next bytes arrive past half the storage, as CPython's `bytearray`
/// deletes a prefix without moving the rest: 100,000 pipelined requests in
/// one buffer cost linear time.
#[derive(Clone, Debug, Default)]
pub struct ReceiveBuffer {
    data: Vec<u8>,
    start: usize,
    lines_search: usize,
}

impl PartialEq for ReceiveBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes() && self.lines_search == other.lines_search
    }
}

impl Eq for ReceiveBuffer {}

impl ReceiveBuffer {
    /// `__iadd__`.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start >= self.data.len() / 2 {
            self.data.drain(..self.start);
            self.start = 0;
        }
        self.data.extend_from_slice(bytes);
    }

    pub fn len(&self) -> usize {
        self.data.len() - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `bytes(buffer)`.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data[self.start..]
    }

    /// `_extract`: the first `count` bytes, out of the buffer; the search
    /// starts again at the front.
    pub fn extract(&mut self, count: usize) -> Vec<u8> {
        self.lines_search = 0;
        let end = self.start + count.min(self.len());
        let out = self.data[self.start..end].to_vec();
        self.start = end;
        if self.start == self.data.len() {
            self.data.clear();
            self.start = 0;
        }
        out
    }

    /// `maybe_extract_at_most`: up to `count` bytes, `None` where there are
    /// none.
    pub fn extract_at_most(&mut self, count: u128) -> Option<Vec<u8>> {
        let n = usize::try_from(count).unwrap_or(usize::MAX).min(self.len());
        (n > 0).then(|| self.extract(n))
    }

    /// `maybe_extract_lines`: everything up to the first blank line, as
    /// lines without their line ends (`\n`, one `\r` before it dropped);
    /// `[]` where the buffer starts with a line end; `None` where no blank
    /// line has arrived (`blank_line_regex`, `\n\r?\n`, searched from where
    /// the last search could not have found one).
    pub fn extract_lines(&mut self) -> Option<Vec<Vec<u8>>> {
        if self.as_bytes().first() == Some(&b'\n') {
            self.extract(1);
            return Some(Vec::new());
        }
        if self.as_bytes().starts_with(b"\r\n") {
            self.extract(2);
            return Some(Vec::new());
        }
        let from = isize::try_from(self.lines_search).unwrap_or(isize::MAX);
        let found = patterns()
            .blank_line
            .search(self.as_bytes(), from, isize::MAX)
            .ok()
            .flatten();
        let Some((_, end)) = found.and_then(|m| m.span(0)) else {
            self.lines_search = self.len().saturating_sub(2);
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
        self.as_bytes().first().is_some_and(|&b| b < 0x21)
    }
}

#[cfg(test)]
mod tests {
    use super::ReceiveBuffer;

    /// The read prefix is dropped as bytes arrive, so a keep-alive
    /// connection whose buffer always holds part of the next request keeps
    /// storage of the order of one request, not of all it has received.
    #[test]
    fn the_read_prefix_is_dropped() {
        let request = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        let (n, half) = (request.len(), request.len() / 2);
        let mut b = ReceiveBuffer::default();
        b.push(&request[..half]);
        for _ in 0..1_000 {
            b.push(&request[half..]);
            b.push(&request[..half]);
            assert_eq!(b.extract(n), request);
            assert_eq!(b.as_bytes(), &request[..half]);
            assert!(b.data.len() < 2 * n, "storage {} bytes", b.data.len());
        }
    }
}
