//! The health proof of `_daemon_client.py` and the client's side of it:
//! the daemon's address and paths (95, 97, 126), the nonce a `/health`
//! request may carry and `health_proof`, the token's MAC over that nonce
//! (110-117, 540-563, unit httpguards); `PROOF_REPLY_CAP` (131), `proves`,
//! `Identified`, `identify` over a [`Probe`] and the texts of
//! `_warn_unreplaceable` and `_warn_foreign` (566-671, unit dc_proof).
//! The probe's machine side (`health`, urllib over the loopback) is unit
//! dc_health; `post` and its connection's proof are unit dc_post.

use std::sync::OnceLock;

use subtle::ConstantTimeEq;

use crate::gitsystem::record::surrogatepass;
use crate::log::hmac_sha256;
use crate::pyre::regex::Regex;
use crate::pyvalue::{py_int, py_str_limited, PyError, PyStr, PyValue};
use crate::unicode;

/// `HOST`: the address the daemon binds and its clients dial.
pub const HOST: &str = "127.0.0.1";
/// `HEALTH_PATH`.
pub const HEALTH_PATH: &str = "/health";
/// `PROOF_STATE_KEY`: the state file's key naming the proof's version.
pub const PROOF_STATE_KEY: &str = "health_proof";
/// `HEALTH_NONCE_PARAM`: the query parameter `/health` reads a nonce from.
pub const HEALTH_NONCE_PARAM: &str = "nonce";
/// `_PROOF_CONTEXT`: what the MAC covers ahead of the nonce.
pub const PROOF_CONTEXT: &[u8] = b"bettermemory-health-v1:";

/// `_NONCE`, built by the engine from the reference's own pattern text.
fn nonce_pattern() -> &'static Regex {
    static BUILT: OnceLock<Regex> = OnceLock::new();
    BUILT
        .get_or_init(|| Regex::new_str("[0-9a-fA-F]{32,128}", 0).expect("the engine builds _NONCE"))
}

/// `valid_nonce(nonce)`: whether `nonce` is a `str` (`None` for any other
/// object) that `_NONCE` matches whole: 32 to 128 ASCII hex digits.
pub fn valid_nonce(nonce: Option<&str>) -> bool {
    let Some(nonce) = nonce else { return false };
    let text: Vec<u32> = nonce.chars().map(u32::from).collect();
    matches!(
        nonce_pattern().fullmatch(&text[..], 0, isize::MAX),
        Ok(Some(_))
    )
}

/// `health_proof(token, nonce)`: the lowercase hex of
/// HMAC-SHA256(token, `_PROOF_CONTEXT` + nonce), the token's code points
/// encoded as UTF-8 with `surrogatepass` (a lone surrogate gives its
/// three-byte form, never an error). `None` where the nonce is not ASCII,
/// where the reference raises UnicodeEncodeError.
pub fn health_proof(token: &[u32], nonce: &str) -> Option<String> {
    if !nonce.is_ascii() {
        return None;
    }
    let mac = hmac_sha256(&surrogatepass(token), &[PROOF_CONTEXT, nonce.as_bytes()]);
    Some(mac.iter().map(|b| format!("{b:02x}")).collect())
}

/// `PROOF_REPLY_CAP`: the most of a `/health` reply a connection's proof
/// reads (`proof_failure`, unit dc_post).
pub const PROOF_REPLY_CAP: usize = 1 << 16;

/// `identify`'s default `timeout`, in seconds.
pub const IDENTIFY_TIMEOUT: f64 = 0.5;

/// What the client's side raises: `KeyError` of a state key the reference
/// reads with `state[key]`, `AttributeError` of `answer.get` over an
/// answer that is not a dict, or another class by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raise {
    KeyError(&'static str),
    AttributeError,
    Py(PyError),
}

/// What `health` raised past its own handler, by class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeRaise(pub PyError);

/// `health(port, timeout=, nonce=)`: GET `/health` at the port. The port
/// is `int(state["port"])` as canonical decimal text, of any width. The
/// answer is the reply dict, or `None` where nothing answered or the
/// reply is not `{"status": "ok", ...}`. The machine's probe is unit
/// dc_health.
pub trait Probe {
    fn health(
        &mut self,
        port: &str,
        timeout: f64,
        nonce: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise>;
}

/// `state[key]`: `KeyError` where a dict lacks the key, `TypeError` where
/// the state is not a dict (every other value refuses a `str` index).
fn key<'a>(state: &'a PyValue, name: &'static str) -> Result<&'a PyValue, Raise> {
    if !matches!(state, PyValue::Dict(_)) {
        return Err(Raise::Py(PyError::TypeError));
    }
    state.get(name).ok_or(Raise::KeyError(name))
}

/// `str(value)`, as `%s` and `str()` spell it.
fn text(value: &PyValue) -> Result<PyStr, Raise> {
    py_str_limited(value).map_err(Raise::Py)
}

/// `proof.encode("utf-8", errors="replace")`: a lone surrogate is `?`.
/// A block of ASCII code points is copied a byte per code point, as
/// CPython copies an ASCII string's bytes; any other block is encoded one
/// character at a time.
fn utf8_replace(text: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for block in text.chunks(64) {
        if block.iter().fold(0, |any, &cp| any | cp) < 0x80 {
            out.extend(block.iter().map(|&cp| cp as u8));
            continue;
        }
        for &cp in block {
            match char::from_u32(cp) {
                Some(c) => out.extend_from_slice(c.encode_utf8(&mut [0u8; 4]).as_bytes()),
                None => out.push(b'?'),
            }
        }
    }
    out
}

/// `hmac.compare_digest` of two byte strings, in constant time over
/// their common length; unequal lengths are unequal.
pub fn digest_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// `proves(state, answer, nonce)` with [`digest_eq`].
pub fn proves(state: &PyValue, answer: &PyValue, nonce: &str) -> Result<bool, Raise> {
    proves_by(state, answer, nonce, &mut digest_eq)
}

/// `proves(state, answer, nonce)`: whether `answer["proof"]` is a `str`
/// whose UTF-8 bytes (`errors="replace"`) equal
/// `health_proof(str(state["token"]), nonce)`, compared once by `eq`
/// (the reference's `hmac.compare_digest`). An answer that is not a dict
/// is AttributeError (`answer.get`), before the state is read. A missing
/// token is KeyError, and a state that is not a dict TypeError, read only
/// once the proof is a `str`; a nonce that is not ASCII is
/// UnicodeEncodeError.
pub fn proves_by(
    state: &PyValue,
    answer: &PyValue,
    nonce: &str,
    eq: &mut dyn FnMut(&[u8], &[u8]) -> bool,
) -> Result<bool, Raise> {
    if !matches!(answer, PyValue::Dict(_)) {
        return Err(Raise::AttributeError);
    }
    let Some(PyValue::Str(proof)) = answer.get("proof") else {
        return Ok(false);
    };
    let token = text(key(state, "token")?)?;
    let expected = health_proof(&token, nonce).ok_or(Raise::Py(PyError::UnicodeEncodeError))?;
    Ok(eq(&utf8_replace(proof), expected.as_bytes()))
}

/// `Identified`: what answered `/health` at a state file's port (`None`
/// where nothing did) and whether it proved itself the daemon the state
/// file names.
#[derive(Debug, PartialEq)]
pub struct Identified {
    pub answer: Option<PyValue>,
    pub ours: bool,
}

impl Identified {
    /// `foreign`: something answers at the port, and it is not ours.
    pub fn foreign(&self) -> bool {
        self.answer.is_some() && !self.ours
    }
}

/// `secrets.token_hex(16)` of the 16 random bytes it reads.
pub fn token_hex(random: &[u8; 16]) -> String {
    random.iter().map(|b| format!("{b:02x}")).collect()
}

/// 16 bytes of the operating system's random source, which
/// `secrets.token_hex(16)` reads (`os.urandom`).
pub fn system_random() -> std::io::Result<[u8; 16]> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes)
}

/// `identify(state, timeout=)`: the nonce is `token_hex` of `random`; the
/// port is `int(state["port"])` (KeyError, or what `int()` raises); one
/// probe, whose raise passes out; then [`proves`] over its answer.
pub fn identify(
    state: &PyValue,
    timeout: f64,
    random: &[u8; 16],
    probe: &mut dyn Probe,
) -> Result<Identified, Raise> {
    let nonce = token_hex(random);
    let port = match py_int(key(state, "port")?).map_err(Raise::Py)? {
        PyValue::Int(ref digits) => digits.clone(),
        _ => unreachable!("int() answers an int"),
    };
    let answer = probe
        .health(&port, timeout, Some(&nonce))
        .map_err(|ProbeRaise(e)| Raise::Py(e))?;
    let Some(answer) = answer else {
        return Ok(Identified {
            answer: None,
            ours: false,
        });
    };
    let ours = proves(state, &answer, &nonce)?;
    Ok(Identified {
        answer: Some(answer),
        ours,
    })
}

/// `msg % args` for a message of `%s` alone.
fn percent(msg: &str, args: &[PyStr]) -> PyStr {
    let mut out = Vec::new();
    let mut args = args.iter();
    for (i, piece) in msg.split("%s").enumerate() {
        if i > 0 {
            out.extend_from_slice(args.next().expect("one argument per %s"));
        }
        out.extend(unicode::cps(piece));
    }
    out
}

/// The line `_warn_unreplaceable(state)` logs at WARNING on the logger
/// `bettermemory._daemon_client`; emitting it is the caller's. Keys are
/// read in the reference's order: `pid`, `store`, `port`.
pub fn warn_unreplaceable(state: &PyValue) -> Result<PyStr, Raise> {
    let pid = key(state, "pid")?;
    let what = if state.get(PROOF_STATE_KEY).is_none() {
        "a bettermemory daemon from before 9.0.0rc12, which offers no proof"
    } else {
        "a process that does not prove itself the daemon its state file names"
    };
    let (store, port) = (key(state, "store")?, key(state, "port")?);
    let pid = text(pid)?;
    let args = [
        text(store)?,
        pid.clone(),
        unicode::cps(HOST),
        text(port)?,
        unicode::cps(what),
        pid.clone(),
        pid.clone(),
        pid,
    ];
    Ok(percent(
        "the store %s is held by pid %s, and what answers at %s:%s is %s: \
         nothing is sent to it, and no daemon of this version can start while \
         it runs. Stop pid %s (`kill %s`, or `taskkill /PID %s` on Windows), \
         or run `bettermemory service install` if a service runs it; the next \
         call starts this version's daemon",
        &args,
    ))
}

/// The line `_warn_foreign(state)` logs, as [`warn_unreplaceable`]'s.
/// Keys are read in the reference's order: `port`, `pid`, `store`.
pub fn warn_foreign(state: &PyValue) -> Result<PyStr, Raise> {
    let (port, pid, store) = (
        key(state, "port")?,
        key(state, "pid")?,
        key(state, "store")?,
    );
    let args = [unicode::cps(HOST), text(port)?, text(pid)?, text(store)?];
    Ok(percent(
        "the process answering at %s:%s is not the bettermemory daemon its \
         state file names (pid %s, store %s): nothing is sent to it",
        &args,
    ))
}
