//! What a tool call would write, for the PreToolUse rule check
//! (`_rule_targets.py`, POSIX): the paths a file tool names and the
//! redirect and `tee` targets of a Bash statement that writes typed text
//! (`write_targets`, `bash_authored_targets`, with `shlex.shlex` in the
//! reference's settings), and of those the ones shaped like planning or
//! documentation (`needs_check`, `worktree_of`, `checked_targets`).
//! `_HEREDOC` is built by `pyre` from the reference's spelling. The home
//! and the file system are arguments.

use std::sync::LazyLock;

use crate::anchor_host::expanduser;
use crate::daemon_hooks::PyException;
use crate::fsdata::{Flavour, Fs};
use crate::gitfile_rule::follow::fsencode;
use crate::gitfile_rule::hostpath::text::normpath;
use crate::handler_claims::posix_path_text;
use crate::pyre::regex::{Regex, RegexError};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::{cps, lower, py_strip};
use crate::verify_candidates::scan::UserHome;

/// `PROSE_SUFFIXES`.
pub const PROSE_SUFFIXES: [&str; 7] = [".md", ".markdown", ".mdx", ".txt", ".rst", ".org", ".adoc"];

/// `_HEREDOC`'s pattern.
pub const HEREDOC: &str = concat!(
    r"<<-?\s*(?:'([A-Za-z_][A-Za-z0-9_]*)'",
    r#"|"([A-Za-z_][A-Za-z0-9_]*)""#,
    r"|([A-Za-z_][A-Za-z0-9_]*))"
);

static HEREDOC_RE: LazyLock<Result<Regex, RegexError>> =
    LazyLock::new(|| Regex::new_str(HEREDOC, 0));

const AUTHORING: [&str; 2] = ["echo", "printf"];
const SEPARATORS: [&str; 8] = [";", "&&", "||", "|", "&", "(", ")", "\n"];
const STATEMENT_ENDS: [&str; 5] = [";", "&&", "||", "&", "\n"];
const PUNCTUATION: &str = ";&|()<>";
const WHITESPACE: &str = " \t\r";

fn is_one_of(token: &[u32], set: &[&str]) -> bool {
    set.iter().any(|s| cps(s) == token)
}

fn has(set: &str, c: u32) -> bool {
    set.chars().any(|s| u32::from(s) == c)
}

/// The machine's reads the targets take.
pub struct Host<'a, F: Fs + ?Sized> {
    pub fs: &'a F,
    /// `HOME`.
    pub home: Option<&'a [u32]>,
    pub lookup: &'a dyn Fn(&[u32]) -> UserHome,
}

/// `_strip_heredoc_bodies(command)`.
pub fn strip_heredoc_bodies(command: &[u32]) -> (PyStr, bool) {
    let re = HEREDOC_RE
        .as_ref()
        .expect("the engine builds _rule_targets._HEREDOC");
    let newline = u32::from('\n');
    let mut kept: Vec<&[u32]> = Vec::new();
    let mut pending: std::collections::VecDeque<PyStr> = std::collections::VecDeque::new();
    let mut found = false;
    for line in command.split(|&c| c == newline) {
        if let Some(first) = pending.front() {
            if py_strip(line) == first.as_slice() {
                pending.pop_front();
            }
            continue;
        }
        kept.push(line);
        let matches = re
            .finditer(line, 0, isize::MAX)
            .expect("a str pattern over a str");
        let mut any = false;
        for m in matches {
            let group = (1..=3).find_map(|g| {
                m.group(g)
                    .map(|(a, b)| line[a as usize..b as usize].to_vec())
                    .filter(|t| !t.is_empty())
            });
            if let Some(name) = group {
                pending.push_back(name);
            }
            any = true;
        }
        found |= any;
    }
    (kept.join(&newline), found)
}

/// `shlex.shlex(text, posix=True, punctuation_chars=";&|()<>")` with
/// `whitespace = " \t\r"` and `whitespace_split = True`, listed; None
/// where it raises ValueError (an unclosed quote, a final escape).
pub fn tokens(text: &[u32]) -> Option<Vec<PyStr>> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Space,
        Word,
        Punct,
        Quote(u32),
        Escape,
        End,
    }
    let (backslash, hash, newline) = (u32::from('\\'), u32::from('#'), u32::from('\n'));
    let is_quote = |c: u32| c == u32::from('\'') || c == u32::from('"');
    let mut at = 0usize;
    let mut back: Vec<u32> = Vec::new();
    let mut state = State::Space;
    let mut out = Vec::new();
    loop {
        let mut token: PyStr = Vec::new();
        let mut quoted = false;
        let mut escaped = State::Word;
        let readline = |at: &mut usize| {
            while *at < text.len() {
                *at += 1;
                if text[*at - 1] == newline {
                    break;
                }
            }
        };
        loop {
            let next = back.pop().or_else(|| {
                let c = text.get(at).copied();
                at += c.is_some() as usize;
                c
            });
            match state {
                State::End => {
                    token.clear();
                    break;
                }
                State::Space => match next {
                    None => {
                        state = State::End;
                        break;
                    }
                    Some(c) if has(WHITESPACE, c) => {
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                    Some(c) if c == hash => readline(&mut at),
                    Some(c) if c == backslash => {
                        escaped = State::Word;
                        state = State::Escape;
                    }
                    Some(c) if has(PUNCTUATION, c) => {
                        token = vec![c];
                        state = State::Punct;
                    }
                    Some(c) if is_quote(c) => state = State::Quote(c),
                    Some(c) => {
                        token = vec![c];
                        state = State::Word;
                    }
                },
                State::Quote(q) => {
                    quoted = true;
                    match next {
                        None => return None,
                        Some(c) if c == q => state = State::Word,
                        Some(c) if c == backslash && q == u32::from('"') => {
                            escaped = state;
                            state = State::Escape;
                        }
                        Some(c) => token.push(c),
                    }
                }
                State::Escape => {
                    let c = next?;
                    if let State::Quote(q) = escaped {
                        if c != backslash && c != q {
                            token.push(backslash);
                        }
                    }
                    token.push(c);
                    state = escaped;
                }
                State::Word | State::Punct => match next {
                    None => {
                        state = State::End;
                        break;
                    }
                    Some(c) if has(WHITESPACE, c) => {
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                    Some(c) if c == hash => {
                        readline(&mut at);
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                    Some(c) if state == State::Punct => {
                        if has(PUNCTUATION, c) {
                            token.push(c);
                        } else {
                            back.push(c);
                            state = State::Space;
                            break;
                        }
                    }
                    Some(c) if is_quote(c) => state = State::Quote(c),
                    Some(c) if c == backslash => {
                        escaped = State::Word;
                        state = State::Escape;
                    }
                    Some(c) if !has(PUNCTUATION, c) => token.push(c),
                    Some(c) => {
                        back.push(c);
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                },
            }
        }
        if token.is_empty() && !quoted {
            return Some(out);
        }
        out.push(token);
    }
}

/// `bash_authored_targets(command)`.
pub fn bash_authored_targets(command: &[u32]) -> Vec<PyStr> {
    let (stripped, _) = strip_heredoc_bodies(command);
    let Some(tokens) = tokens(&stripped) else {
        return Vec::new();
    };
    let mut statements: Vec<Vec<PyStr>> = vec![Vec::new()];
    for token in tokens {
        if is_one_of(&token, &STATEMENT_ENDS) {
            statements.push(Vec::new());
        } else if let Some(last) = statements.last_mut() {
            last.push(token);
        }
    }
    let heredoc = cps("<<");
    let mut out: Vec<PyStr> = Vec::new();
    for statement in statements.iter().filter(|s| !s.is_empty()) {
        let mut authored = false;
        let mut stage_start = true;
        for token in statement {
            if token.starts_with(&heredoc) {
                authored = true;
            }
            if stage_start && is_one_of(token, &AUTHORING) {
                authored = true;
            }
            stage_start = is_one_of(token, &SEPARATORS);
        }
        if !authored {
            continue;
        }
        let mut i = 0;
        while i < statement.len() {
            let token = &statement[i];
            if is_one_of(token, &[">", ">>", ">|"]) && i + 1 < statement.len() {
                let target = &statement[i + 1];
                let marks = target.iter().all(|&c| has("<>&|", c));
                if !is_one_of(target, &SEPARATORS) && !marks {
                    out.push(target.clone());
                }
                i += 2;
                continue;
            }
            if *token == cps("tee") {
                let mut j = i + 1;
                while j < statement.len() && !is_one_of(&statement[j], &SEPARATORS) {
                    let arg = &statement[j];
                    if is_one_of(arg, &[">", ">>", "<", "<<"]) {
                        break;
                    }
                    if arg.first() != Some(&u32::from('-')) {
                        out.push(arg.clone());
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
            i += 1;
        }
    }
    let dev = cps("/dev/");
    out.retain(|t| !t.is_empty() && !t.starts_with(&dev));
    out
}

/// `_absolute(value, cwd)`: what `os.path.expanduser` raises (a name
/// `pwd` refuses) is let through.
pub fn absolute<F: Fs + ?Sized>(
    host: &Host<'_, F>,
    value: &[u32],
    cwd: Option<&[u32]>,
) -> Result<Option<PyStr>, PyException> {
    let expanded = expanduser(value, host.home, host.lookup).map_err(|_| PyException {
        class: "ValueError".to_owned(),
        message: Vec::new(),
    })?;
    let mut path = posix_path_text(&expanded);
    if path.first() != Some(&u32::from('/')) {
        let Some(cwd) = cwd.filter(|c| !c.is_empty()) else {
            return Ok(None);
        };
        let mut joined = cwd.to_vec();
        joined.push(u32::from('/'));
        joined.extend_from_slice(&path);
        path = posix_path_text(&joined);
    }
    Ok(Some(normpath(Flavour::Posix, &path)))
}

/// `write_targets(tool_name, tool_input, cwd)`.
pub fn write_targets<F: Fs + ?Sized>(
    host: &Host<'_, F>,
    tool_name: &[u32],
    tool_input: Option<&PyValue>,
    cwd: Option<&[u32]>,
) -> Result<Vec<PyStr>, PyException> {
    let Some(input @ PyValue::Dict(_)) = tool_input else {
        return Ok(Vec::new());
    };
    let field = match crate::unicode::to_string(tool_name).as_deref() {
        Some("Write" | "Edit" | "MultiEdit") => Some("file_path"),
        Some("NotebookEdit") => Some("notebook_path"),
        _ => None,
    };
    let mut raw = Vec::new();
    if let Some(field) = field {
        if let Some(PyValue::Str(v)) = input.get(field) {
            if !v.is_empty() {
                raw.push(v.clone());
            }
        }
    } else if tool_name == cps("Bash") {
        if let Some(PyValue::Str(command)) = input.get("command") {
            raw.extend(bash_authored_targets(command));
        }
    }
    let mut out: Vec<PyStr> = Vec::new();
    for value in raw {
        if let Some(path) = absolute(host, &value, cwd)? {
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    Ok(out)
}

/// `needs_check(path, worktree)`.
pub fn needs_check(path: &[u32], worktree: Option<&[u32]>) -> bool {
    if path.starts_with(&cps("/dev/")) {
        return false;
    }
    let spelled = posix_path_text(path);
    let name = match spelled.iter().rposition(|&c| c == u32::from('/')) {
        Some(i) => &spelled[i + 1..],
        None => &spelled[..],
    };
    let ext: &[u32] = match name.iter().rposition(|&c| c == u32::from('.')) {
        Some(i) if i > 0 && i + 1 < name.len() => &name[i..],
        _ => &[],
    };
    let ext = lower(ext);
    if PROSE_SUFFIXES.iter().any(|s| cps(s) == ext) {
        return true;
    }
    let Some(worktree) = worktree else {
        return false;
    };
    let target = normpath(Flavour::Posix, path);
    let root = normpath(Flavour::Posix, worktree);
    let mut prefix = root.clone();
    while prefix.last() == Some(&u32::from('/')) {
        prefix.pop();
    }
    prefix.push(u32::from('/'));
    !(target == root || target.starts_with(&prefix))
}

/// `(candidate / ".git").exists()`: links followed, False on any error.
fn git_exists<F: Fs + ?Sized>(fs: &F, candidate: &[u32]) -> bool {
    let mut path = candidate.to_vec();
    if path.last() != Some(&u32::from('/')) {
        path.push(u32::from('/'));
    }
    path.extend(cps(".git"));
    let path = posix_path_text(&path);
    fsencode(&path).is_some_and(|bytes| fs.stat(&bytes).is_ok())
}

/// `worktree_of(cwd)`.
pub fn worktree_of<F: Fs + ?Sized>(fs: &F, cwd: Option<&[u32]>) -> Option<PyStr> {
    let cwd = cwd.filter(|c| !c.is_empty())?;
    let mut here = posix_path_text(cwd);
    loop {
        if git_exists(fs, &here) {
            return Some(here);
        }
        // `PurePosixPath.parent`: the anchor is its own parent; a
        // relative path ends at ".".
        let slash = u32::from('/');
        let parent = match here.iter().rposition(|&c| c == slash) {
            None if here == cps(".") => break,
            None => cps("."),
            Some(i) => {
                let lead = here.iter().take_while(|&&c| c == slash).count();
                if i < lead {
                    if here.len() == lead {
                        break;
                    }
                    here[..lead].to_vec()
                } else {
                    here[..i].to_vec()
                }
            }
        };
        here = parent;
    }
    Some(cwd.to_vec())
}

/// `checked_targets(payload)`.
pub fn checked_targets<F: Fs + ?Sized>(
    host: &Host<'_, F>,
    payload: &PyValue,
) -> Result<Vec<PyStr>, PyException> {
    let Some(PyValue::Str(tool_name)) = payload.get("tool_name") else {
        return Ok(Vec::new());
    };
    let cwd = match payload.get("cwd") {
        Some(PyValue::Str(c)) => Some(c.as_slice()),
        _ => None,
    };
    let targets = write_targets(host, tool_name, payload.get("tool_input"), cwd)?;
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let worktree = worktree_of(host.fs, cwd);
    Ok(targets
        .into_iter()
        .filter(|t| needs_check(t, worktree.as_deref()))
        .collect())
}
