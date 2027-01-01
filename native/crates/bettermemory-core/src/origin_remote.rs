//! `origin_remote`: the one name a hosted repository's addresses share
//! ([`one_spelling`]), and `urllib.parse.urlparse`, which `identity` reads
//! a workspace address with.
//!
//! Texts are code points ([`PyStr`]), since a record's remote is a Python
//! `str` and may hold a lone surrogate. `urlparse` with its `hostname` is
//! reproduced as CPython 3.13.13 has it ([`urlparse`]), with `ipaddress`'s
//! address grammar for a bracketed host. `str.lower` and NFKC read the
//! crate's Unicode tables.

use crate::pyvalue::PyStr;
use crate::unicode::{lower, nfkc_into};

const SLASH: u32 = '/' as u32;
const COLON: u32 = ':' as u32;
const AT: u32 = '@' as u32;
const NL: u32 = '\n' as u32;

fn cps(text: &str) -> Vec<u32> {
    text.chars().map(u32::from).collect()
}

fn find(text: &[u32], cp: u32, from: usize) -> Option<usize> {
    text[from..].iter().position(|&c| c == cp).map(|i| i + from)
}

fn has(text: &[u32], cp: u32) -> bool {
    text.contains(&cp)
}

fn contains(text: &[u32], part: &[u32]) -> bool {
    part.is_empty() || text.windows(part.len()).any(|w| w == part)
}

fn eq(text: &[u32], ascii: &str) -> bool {
    text.len() == ascii.len() && text.iter().zip(ascii.bytes()).all(|(&c, b)| c == b as u32)
}

fn starts_with(text: &[u32], ascii: &str) -> bool {
    text.len() >= ascii.len() && eq(&text[..ascii.len()], ascii)
}

/// `text.partition(sep)` for one code point: before, found, after.
fn partition(text: &[u32], sep: u32) -> (&[u32], bool, &[u32]) {
    match find(text, sep, 0) {
        Some(i) => (&text[..i], true, &text[i + 1..]),
        None => (text, false, &[]),
    }
}

/// `text.rpartition(sep)[2]`.
fn after_last(text: &[u32], sep: u32) -> &[u32] {
    match text.iter().rposition(|&c| c == sep) {
        Some(i) => &text[i + 1..],
        None => text,
    }
}

fn split(text: &[u32], sep: u32) -> Vec<&[u32]> {
    text.split(|&c| c == sep).collect()
}

/// The `ValueError` `urlparse` raises, by its message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    /// "Invalid IPv6 URL".
    Ipv6,
    /// "IPvFuture address is invalid".
    Future,
    /// "An IPv4 address cannot be in brackets".
    Ipv4,
    /// "... does not appear to be an IPv4 or IPv6 address".
    Address,
    /// "netloc ... contains invalid characters under NFKC normalization".
    Nfkc,
}

/// `urlparse(url)`'s six parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub scheme: PyStr,
    pub netloc: PyStr,
    pub path: PyStr,
    pub params: PyStr,
    pub query: PyStr,
    pub fragment: PyStr,
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";
const USES_PARAMS: [&str; 16] = [
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu",
    "sip", "sips", "mms", "sftp", "tel",
];

/// `urllib.parse.urlparse(url)` (scheme `''`, fragments allowed), as
/// CPython 3.13.13's `urlsplit` and `_splitparams` take it apart.
pub fn urlparse(url: &[u32]) -> Result<Parsed, UrlError> {
    // `url.lstrip(_WHATWG_C0_CONTROL_OR_SPACE)`, then tab, CR and LF removed.
    let lead = url.iter().take_while(|&&c| c <= 0x20).count();
    let mut url: PyStr = url[lead..]
        .iter()
        .copied()
        .filter(|&c| c != 0x09 && c != 0x0D && c != NL)
        .collect();
    let mut scheme = PyStr::new();
    if let Some(i) = find(&url, COLON, 0).filter(|&i| i > 0) {
        let first = url[0];
        if first < 0x80
            && (first as u8).is_ascii_alphabetic()
            && url[..i]
                .iter()
                .all(|&c| c < 0x80 && SCHEME_CHARS.contains(c as u8 as char))
        {
            scheme = url[..i]
                .iter()
                .map(|&c| (c as u8).to_ascii_lowercase() as u32)
                .collect();
            url.drain(..=i);
        }
    }
    let mut netloc = PyStr::new();
    if starts_with(&url, "//") {
        let delim = url[2..]
            .iter()
            .position(|&c| c == SLASH || c == '?' as u32 || c == '#' as u32)
            .map_or(url.len(), |i| i + 2);
        netloc = url[2..delim].to_vec();
        url.drain(..delim);
        let (open, close) = (has(&netloc, '[' as u32), has(&netloc, ']' as u32));
        if open != close {
            return Err(UrlError::Ipv6);
        }
        if open {
            check_bracketed_netloc(&netloc)?;
        }
    }
    let mut fragment = PyStr::new();
    if let Some(i) = find(&url, '#' as u32, 0) {
        fragment = url.split_off(i + 1);
        url.pop();
    }
    let mut query = PyStr::new();
    if let Some(i) = find(&url, '?' as u32, 0) {
        query = url.split_off(i + 1);
        url.pop();
    }
    check_netloc(&netloc)?;
    let semi = ';' as u32;
    let mut params = PyStr::new();
    if USES_PARAMS.iter().any(|s| eq(&scheme, s)) && has(&url, semi) {
        // `_splitparams`: the first ';' after the last '/', else the first.
        let from = url.iter().rposition(|&c| c == SLASH).unwrap_or(0);
        if let Some(i) = find(&url, semi, from) {
            params = url.split_off(i + 1);
            url.pop();
        }
    }
    Ok(Parsed {
        scheme,
        netloc,
        path: url,
        params,
        query,
        fragment,
    })
}

/// `_checknetloc`: a netloc whose NFKC form (without `@`, `:`, `#` and
/// `?`) changes and then holds one of `/?#@:` is refused.
fn check_netloc(netloc: &[u32]) -> Result<(), UrlError> {
    if netloc.iter().all(|&c| c < 0x80) {
        return Ok(());
    }
    let n: PyStr = netloc
        .iter()
        .copied()
        .filter(|&c| !"@:#?".contains_cp(c))
        .collect();
    let mut n2 = Vec::new();
    nfkc_into(&n, &mut n2);
    if n == n2 {
        return Ok(());
    }
    if n2.iter().any(|&c| "/?#@:".contains_cp(c)) {
        return Err(UrlError::Nfkc);
    }
    Ok(())
}

trait ContainsCp {
    fn contains_cp(&self, cp: u32) -> bool;
}

impl ContainsCp for str {
    fn contains_cp(&self, cp: u32) -> bool {
        self.chars().any(|c| u32::from(c) == cp)
    }
}

/// `_check_bracketed_netloc`, which mirrors `_hostinfo`'s split.
fn check_bracketed_netloc(netloc: &[u32]) -> Result<(), UrlError> {
    let host_port = after_last(netloc, AT);
    let (before, open, bracketed) = partition(host_port, '[' as u32);
    let hostname = if open {
        if !before.is_empty() {
            return Err(UrlError::Ipv6);
        }
        let (hostname, _, port) = partition(bracketed, ']' as u32);
        if !port.is_empty() && port[0] != COLON {
            return Err(UrlError::Ipv6);
        }
        hostname
    } else {
        partition(host_port, COLON).0
    };
    check_bracketed_host(hostname)
}

/// `_check_bracketed_host`: `\Av[a-fA-F0-9]+\..+\Z` for a host that
/// begins with `v`, else `ipaddress.ip_address`, which must be IPv6.
fn check_bracketed_host(host: &[u32]) -> Result<(), UrlError> {
    let hex = |c: u32| c < 0x80 && (c as u8).is_ascii_hexdigit();
    if host.first() == Some(&('v' as u32)) {
        let run = host[1..].iter().take_while(|&&c| hex(c)).count();
        let rest = &host[1 + run..];
        let ok = run > 0
            && rest.first() == Some(&('.' as u32))
            && rest.len() > 1
            && !has(&rest[1..], NL);
        return if ok { Ok(()) } else { Err(UrlError::Future) };
    }
    if !has(host, SLASH) && ipv4(host) {
        return Err(UrlError::Ipv4);
    }
    if ipv6(host) {
        Ok(())
    } else {
        Err(UrlError::Address)
    }
}

/// `IPv4Address._ip_int_from_string` succeeds.
fn ipv4(text: &[u32]) -> bool {
    let octets = split(text, '.' as u32);
    !text.is_empty()
        && octets.len() == 4
        && octets.iter().all(|o| {
            !o.is_empty()
                && o.len() <= 3
                && o.iter().all(|&c| (0x30..=0x39).contains(&c))
                && (o.len() == 1 || o[0] != 0x30)
                && o.iter().fold(0u32, |n, &c| n * 10 + (c - 0x30)) <= 255
        })
}

/// `IPv6Address(text)` succeeds: the scope split, then
/// `_ip_int_from_string` step by step.
fn ipv6(text: &[u32]) -> bool {
    if has(text, SLASH) {
        return false;
    }
    let (addr, sep, scope) = partition(text, '%' as u32);
    if sep && (scope.is_empty() || has(scope, '%' as u32)) {
        return false;
    }
    if addr.is_empty() || addr.len() > 45 {
        return false;
    }
    // `split(':', maxsplit=9)`.
    let mut parts: Vec<&[u32]> = Vec::new();
    let mut rest = addr;
    while parts.len() < 9 {
        match find(rest, COLON, 0) {
            Some(i) => {
                parts.push(&rest[..i]);
                rest = &rest[i + 1..];
            }
            None => break,
        }
    }
    parts.push(rest);
    if parts.len() < 3 {
        return false;
    }
    const ZERO: &[u32] = &[0x30];
    if has(parts[parts.len() - 1], '.' as u32) {
        if !ipv4(parts.pop().unwrap_or_default()) {
            return false;
        }
        parts.extend([ZERO, ZERO]);
    }
    if parts.len() > 9 {
        return false;
    }
    let mut skip = None;
    for (i, part) in parts.iter().enumerate().take(parts.len() - 1).skip(1) {
        if part.is_empty() {
            if skip.is_some() {
                return false;
            }
            skip = Some(i);
        }
    }
    let (hi, lo) = match skip {
        Some(s) => {
            let (mut hi, mut lo) = (s, parts.len() - s - 1);
            if parts[0].is_empty() {
                hi -= 1;
                if hi > 0 {
                    return false;
                }
            }
            if parts[parts.len() - 1].is_empty() {
                lo -= 1;
                if lo > 0 {
                    return false;
                }
            }
            if 8 < hi + lo + 1 {
                return false;
            }
            (hi, lo)
        }
        None => {
            if parts.len() != 8 || parts[0].is_empty() || parts[7].is_empty() {
                return false;
            }
            (8, 0)
        }
    };
    let hextet = |h: &[u32]| {
        !h.is_empty()
            && h.len() <= 4
            && h.iter().all(|&c| c < 0x80 && (c as u8).is_ascii_hexdigit())
    };
    parts[..hi].iter().all(|h| hextet(h)) && parts[parts.len() - lo..].iter().all(|h| hextet(h))
}

/// `ParseResult.hostname`: the host of `_hostinfo`, lowered before any
/// `%` (a zone keeps its case), or None where it is empty.
pub fn hostname(netloc: &[u32]) -> Option<PyStr> {
    let host_port = after_last(netloc, AT);
    let (_, open, bracketed) = partition(host_port, '[' as u32);
    let host = if open {
        partition(bracketed, ']' as u32).0
    } else {
        partition(host_port, COLON).0
    };
    if host.is_empty() {
        return None;
    }
    let (name, percent, zone) = partition(host, '%' as u32);
    let mut out = lower(name);
    if percent {
        out.push('%' as u32);
        out.extend_from_slice(zone);
    }
    Some(out)
}

/// `_VENDOR_ROUTE_PREFIXES`: a routing prefix and the host substring it
/// is stripped on.
fn vendor_hint(first: &[u32]) -> Option<&'static str> {
    if eq(first, "scm") {
        Some("bitbucket")
    } else if eq(first, "a") {
        Some("gerrit")
    } else {
        None
    }
}

/// `HOST_ALIASES`: the other names a hosting service documents for its one
/// host.
const HOST_ALIASES: [(&str, &str); 6] = [
    ("ssh.github.com", "github.com"),
    ("www.github.com", "github.com"),
    ("altssh.gitlab.com", "gitlab.com"),
    ("www.gitlab.com", "gitlab.com"),
    ("altssh.bitbucket.org", "bitbucket.org"),
    ("www.bitbucket.org", "bitbucket.org"),
];

/// The host a lowercase name is another name of ([`HOST_ALIASES`]).
fn alias(host_lower: &[u32]) -> Option<&'static str> {
    HOST_ALIASES
        .iter()
        .find(|(other, _)| eq(host_lower, other))
        .map(|&(_, name)| name)
}

/// `spelled_now(key)`: the key an address has now that the store holds as
/// `key`, from before [`one_spelling`] was read.
pub fn spelled_now(key: &[u32]) -> PyStr {
    let at = key.iter().position(|&c| c == SLASH).unwrap_or(key.len());
    let path = key.get(at + 1..).unwrap_or_default();
    let (mut out, path) = one_spelling(&key[..at], path, true);
    out.push(SLASH);
    out.extend(path);
    out
}

/// `one_spelling(host, path, web=web)`: the one name every address of a
/// hosted repository goes by, both inputs in lower case.
pub fn one_spelling(host: &[u32], path: &[u32], web: bool) -> (PyStr, PyStr) {
    let host = alias(host).map_or_else(|| host.to_vec(), cps);
    let parts = split(path, SLASH);
    if parts.iter().any(|p| p.is_empty()) {
        return (host, path.to_vec());
    }
    if web && parts.len() > 2 && vendor_hint(parts[0]).is_some_and(|v| contains(&host, &cps(v))) {
        return (host, path[parts[0].len() + 1..].to_vec());
    }
    let git = |p: &[u32]| eq(p, "_git");
    // The older host names the organization, and its path a collection or not.
    let old = host
        .strip_suffix(cps(".visualstudio.com").as_slice())
        .filter(|org| !org.is_empty() && !has(org, '.' as u32) && !eq(org, "vs-ssh"));
    let found = match (parts.as_slice(), old) {
        (&[v3, org, project, repo], _)
            if eq(v3, "v3")
                && (eq(&host, "ssh.dev.azure.com") || eq(&host, "vs-ssh.visualstudio.com")) =>
        {
            Some([org, project, repo])
        }
        (&[org, project, mark, repo], _) if git(mark) && eq(&host, "dev.azure.com") => {
            Some([org, project, repo])
        }
        (&[project, mark, repo], Some(org)) if git(mark) && !eq(project, "defaultcollection") => {
            Some([org, project, repo])
        }
        (&[first, project, mark, repo], Some(org))
            if git(mark) && eq(first, "defaultcollection") =>
        {
            Some([org, project, repo])
        }
        _ => None,
    };
    match found {
        Some(names) => (cps("dev.azure.com"), names.join(&SLASH)),
        None => (host, path.to_vec()),
    }
}
