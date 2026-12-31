//! `_absolute_candidates` of `verify_anchoring.py`: the candidate scan with
//! the folders a record's checkout was at read whole where their names hold
//! a space, which the scan cannot tell from the words around the path.

use crate::pyvalue::PyStr;
use crate::unicode;
use crate::verify_candidates::scan::{extract_candidates, Candidate, ScanError, UserLookup};

const SPACE: u32 = ' ' as u32;
const SLASH: u32 = '/' as u32;
const BACKSLASH: u32 = '\\' as u32;

/// `_STAND_IN`.
const STAND_IN: &str = "/__checkout__/";

fn cps(text: &str) -> PyStr {
    text.chars().map(u32::from).collect()
}

fn without_trailing(text: &[u32], cut: &[u32]) -> PyStr {
    let end = text
        .iter()
        .rposition(|c| !cut.contains(c))
        .map_or(0, |i| i + 1);
    text[..end].to_vec()
}

/// `re.subn(re.escape(text) + r"(?![\w-])", mark, body)`: the body, or None
/// where nothing matched.
fn replaced(body: &[u32], text: &[u32], mark: &[u32]) -> Option<PyStr> {
    let mut out = Vec::with_capacity(body.len());
    let mut found = false;
    let mut at = 0;
    while at < body.len() {
        let after = at + text.len();
        let goes_on = |c: &u32| unicode::is_word(*c) || *c == '-' as u32;
        if body[at..].starts_with(text) && !body.get(after).is_some_and(goes_on) {
            out.extend_from_slice(mark);
            found = true;
            at = after;
        } else {
            out.push(body[at]);
            at += 1;
        }
    }
    found.then_some(out)
}

/// The end of the stand-in `path` holds first, and where it starts.
fn marked(path: &[u32]) -> Option<(usize, usize)> {
    let mark = cps(STAND_IN);
    (0..path.len()).find_map(|at| {
        let after = path[at..].strip_prefix(&mark[..])?;
        let digits = after
            .iter()
            .take_while(|&&c| unicode::is_re_digit(c))
            .count();
        (digits > 0).then_some((at, at + mark.len() + digits))
    })
}

/// `_absolute_candidates(body, roots)`.
pub fn absolute_candidates(
    body: &[u32],
    roots: &[PyStr],
    home: Option<&[u32]>,
    lookup: &mut UserLookup<'_>,
) -> Result<Vec<Candidate>, ScanError> {
    let above = home.map(|h| without_trailing(h, &[SLASH]));
    let mut spelled: Vec<(PyStr, PyStr)> = Vec::new();
    let mut spell =
        |text: PyStr, root: &PyStr| match spelled.iter_mut().find(|(known, _)| *known == text) {
            Some(entry) => entry.1.clone_from(root),
            None => spelled.push((text, root.clone())),
        };
    for root in roots.iter().filter(|r| r.contains(&SPACE)) {
        let root = without_trailing(root, &[SLASH, BACKSLASH]);
        spell(root.clone(), &root);
        if let Some(above) = above.as_ref().filter(|h| !h.is_empty()) {
            let below = root.strip_prefix(&above[..]);
            if let Some(below) = below.filter(|b| b.first() == Some(&SLASH)) {
                let mut text = cps("~");
                text.extend_from_slice(below);
                spell(text, &root);
            }
        }
    }
    spelled.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));
    let mut body = body.to_vec();
    let mut stood: Vec<(PyStr, PyStr)> = Vec::new();
    for (text, root) in spelled {
        let mark = cps(&format!("{STAND_IN}{}", stood.len()));
        if let Some(read) = replaced(&body, &text, &mark) {
            body = read;
            stood.push((mark, root));
        }
    }
    let mut out = extract_candidates(&body, home, lookup)?;
    for (path, _, _) in &mut out {
        if let Some((start, end)) = marked(path) {
            if let Some((_, root)) = stood.iter().find(|(mark, _)| path[start..end] == mark[..]) {
                path.splice(start..end, root.iter().copied());
            }
        }
    }
    Ok(out)
}

// The scan is ported for POSIX alone (`verify_candidates::scan`).
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::verify_candidates::scan::UserHome;

    fn read(body: &str, roots: &[&str]) -> Vec<String> {
        let roots: Vec<PyStr> = roots.iter().map(|r| cps(r)).collect();
        let home = cps("/home/me");
        absolute_candidates(&cps(body), &roots, Some(&home), &mut |_| UserHome::Unknown)
            .unwrap()
            .into_iter()
            .map(|(path, _, _)| path.iter().filter_map(|&c| char::from_u32(c)).collect())
            .collect()
    }

    #[test]
    fn a_path_below_a_spaced_root_is_read_whole() {
        let root = "/home/me/code - personal/app";
        let whole = format!("{root}/src/x.py");
        let one = std::slice::from_ref(&whole);
        assert_eq!(read(&format!("See `{whole}`."), &[root]), one);
        assert_eq!(read(&format!("In {whole}, first."), &[root]), one);
        let short = "In ~/code - personal/app/src/x.py now.";
        assert_eq!(read(short, &[root]), one);
        assert_eq!(read(&format!("See {root}."), &[root]), [root.to_owned()]);
    }

    #[test]
    fn another_folder_of_a_longer_name_is_not_taken() {
        let got = read("See `/w/my app-old/x.py` now.", &["/w/my app"]);
        assert_eq!(got, ["/w/my app-old/x.py".to_owned()]);
        let got = read("See /w/plain/x.py now.", &["/w/plain"]);
        assert_eq!(got, ["/w/plain/x.py".to_owned()]);
    }
}
