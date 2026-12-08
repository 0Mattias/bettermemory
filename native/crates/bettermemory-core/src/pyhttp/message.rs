//! A reply's header block: `http.client._read_headers` and what
//! `email.parser.Parser` makes of the block under `compat32`
//! (`feedparser.py` 31-37, 217-240, 474-520; `_policybase.py` 301-311).

use std::sync::OnceLock;

use super::{Error, Fp, Socket, MAXHEADERS, MAXLINE};
use crate::pyre::regex::Regex;

/// The block's lines read off `fp`: each through its `\n`, the last the
/// blank line or what the end of the stream left.
pub fn read_headers(fp: &mut Fp, sock: &mut dyn Socket) -> Result<Vec<u8>, Error> {
    let mut block = Vec::new();
    for n in 1.. {
        let line = fp.readline(sock, MAXLINE + 1)?;
        if line.len() > MAXLINE {
            return Err(Error::LineTooLong("header line"));
        }
        if n > MAXHEADERS {
            return Err(Error::Http(format!("got more than {MAXHEADERS} headers")));
        }
        block.extend_from_slice(&line);
        if matches!(&line[..], b"\r\n" | b"\n" | b"") {
            break;
        }
    }
    Ok(block)
}

/// `headerRE` and `NLCRE_crack`, `NLCRE_eol` as `feedparser.py` writes
/// them, built by the engine.
struct Patterns {
    header: Regex,
    crack: Regex,
    eol: Regex,
}

fn patterns() -> &'static Patterns {
    static BUILT: OnceLock<Patterns> = OnceLock::new();
    BUILT.get_or_init(|| {
        let build = |p: &str| Regex::new_str(p, 0).expect("the engine builds feedparser's pattern");
        Patterns {
            header: build(r"^(From |[\041-\071\073-\176]*:|[\t ])"),
            crack: build(r"(\r\n|\r|\n)"),
            eol: build(r"(\r\n|\r|\n)\Z"),
        }
    })
}

/// `HTTPMessage` as `parse_headers` leaves it: the fields in order, as
/// `items()` gives them, and the unix-from line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub fields: Vec<(Vec<u8>, Vec<u8>)>,
    pub unixfrom: Option<Vec<u8>>,
}

impl Message {
    /// `get(name)`: the first field of that name, any case.
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        let name = name.as_bytes();
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| &v[..])
    }
}

/// `Parser().parsestr(block.decode("iso-8859-1"))`'s header half: the
/// lines up to the first that `headerRE` does not match, then
/// `_parse_headers`. The rest is the payload, which nothing reads.
pub fn parse(block: &[u8]) -> Message {
    let p = patterns();
    let text: Vec<u32> = block.iter().map(|&b| u32::from(b)).collect();
    let mut lines = Vec::new();
    let mut at = 0;
    for m in p
        .crack
        .finditer(&text[..], 0, isize::MAX)
        .expect("a str pattern over a str")
    {
        let end = m.span(0).map_or(at, |(_, e)| e as usize);
        lines.push(&text[at..end]);
        at = end;
    }
    if at < text.len() {
        lines.push(&text[at..]);
    }
    let matched = |l: &[u32]| matches!(p.header.r#match(l, 0, isize::MAX), Ok(Some(_)));
    let headers: Vec<&[u32]> = lines.into_iter().take_while(|l| matched(l)).collect();
    let mut msg = Message::default();
    let bytes = |t: &[u32]| t.iter().map(|&c| c as u8).collect::<Vec<u8>>();
    let mut last: Vec<&[u32]> = Vec::new();
    for (lineno, &line) in headers.iter().enumerate() {
        if line[0] == 0x20 || line[0] == 0x09 {
            // A continuation; as the first line, a defect and dropped.
            if !last.is_empty() {
                last.push(line);
            }
            continue;
        }
        flush(&mut msg, &mut last, bytes);
        if bytes(line).starts_with(b"From ") {
            if lineno == 0 {
                let cut = match p.eol.search(line, 0, isize::MAX) {
                    Ok(Some(m)) => m.span(0).map_or(line.len(), |(s, _)| s as usize),
                    _ => line.len(),
                };
                msg.unixfrom = Some(bytes(&line[..cut]));
            } else if lineno == headers.len() - 1 {
                // Pushed back as the payload's first line.
                return msg;
            }
            continue;
        }
        if line[0] != u32::from(b':') {
            last.push(line);
        }
    }
    flush(&mut msg, &mut last, bytes);
    msg
}

/// `compat32.header_source_parse`: the name before the first `:`, the
/// value the rest joined, `' \t\r\n'` stripped before and `'\r\n'` after.
fn flush(msg: &mut Message, last: &mut Vec<&[u32]>, bytes: impl Fn(&[u32]) -> Vec<u8>) {
    if last.is_empty() {
        return;
    }
    let mut all = Vec::new();
    for l in last.drain(..) {
        all.extend(bytes(l));
    }
    let colon = all
        .iter()
        .position(|&b| b == b':')
        .expect("a field line holds a colon");
    let value = &all[colon + 1..];
    let start = value
        .iter()
        .position(|b| !b" \t\r\n".contains(b))
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|b| !b"\r\n".contains(b))
        .map_or(0, |e| e + 1);
    let value = if start < end {
        value[start..end].to_vec()
    } else {
        Vec::new()
    };
    msg.fields.push((all[..colon].to_vec(), value));
}
