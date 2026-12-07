//! The health proof of `_daemon_client.py` (lines 95-126 and 110-117,
//! 540-563): the daemon's address and paths it names, the nonce a
//! `/health` request may carry, and `health_proof`, the token's MAC over
//! that nonce that tells a client it reached the daemon whose state file
//! it read. The client's side of the proof (`proves`, `identify`) is left
//! for a later unit.

use std::sync::OnceLock;

use crate::gitsystem::record::surrogatepass;
use crate::log::hmac_sha256;
use crate::pyre::regex::Regex;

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
