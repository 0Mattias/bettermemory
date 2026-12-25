//! A device's own signing key, and what it signs.
//!
//! The key is Ed25519 (`ed25519-dalek`): one pair to a store on a machine,
//! drawn there, in `<store_id>.device` beside the store's log key and
//! owner-only like it. The private half has no accessor and is wiped when
//! dropped; only [`PublicKey`]s are sent. The log's own secret is another
//! thing and is not touched: it signs and checks alike, so a device that
//! was given it could write this one's history.
//!
//! What is signed is one canonical JSON text ([`crate::json`]) that holds
//! the body beside a format number, the algorithm's name and what the body
//! is, so a signature over one kind of thing is none over another, and a
//! later format is told apart.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use zeroize::Zeroizing;

use crate::fsutil::flock_excl;
use crate::json::canonical_payload;
use crate::lexicon::hex;
use crate::pyvalue::PyValue;
use crate::store::create::owner_only_dir;
use crate::store::keys::is_store_id;
use crate::store::write::replace_retrying;

/// The format of what a device signs.
pub const FORMAT: i128 = 1;
const ALGORITHM: &str = "ed25519";
const SEED_BYTES: usize = 32;

/// A device's public key: what names it to the others.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    /// None for bytes that are no key, or one of the few keys a signature
    /// can be made for without the private half.
    pub fn from_bytes(bytes: [u8; 32]) -> Option<PublicKey> {
        let key = VerifyingKey::from_bytes(&bytes).ok()?;
        (!key.is_weak()).then_some(PublicKey(bytes))
    }

    /// 64 lowercase hex digits.
    pub fn from_hex(text: &str) -> Option<PublicKey> {
        PublicKey::from_bytes(unhex(text)?)
    }

    pub fn to_bytes(self) -> [u8; 32] {
        self.0
    }

    pub fn to_hex(self) -> String {
        hex(&self.0)
    }

    /// Did this key's holder sign `body` as a `what`?
    pub fn signed(self, what: &str, body: &PyValue, signature: &str) -> bool {
        let Some((key, text, bytes)) = VerifyingKey::from_bytes(&self.0)
            .ok()
            .zip(signed_text(what, body))
            .zip(unhex(signature))
            .map(|((key, text), bytes)| (key, text, bytes))
        else {
            return false;
        };
        key.verify_strict(text.as_bytes(), &Signature::from_bytes(&bytes))
            .is_ok()
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.to_hex())
    }
}

/// `N` bytes from exactly that many lowercase hex pairs.
pub(crate) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let text = text.as_bytes();
    if text.len() != 2 * N {
        return None;
    }
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(text.chunks_exact(2)) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(out)
}

/// The text a signature is over. None for a body JSON does not hold.
fn signed_text(what: &str, body: &PyValue) -> Option<String> {
    let item = |name: &str, value| (PyValue::str(name), value);
    canonical_payload(&PyValue::Dict(vec![
        item("algorithm", PyValue::str(ALGORITHM)),
        item("body", body.clone()),
        item("format", PyValue::int(FORMAT)),
        item("what", PyValue::str(what)),
    ]))
    .ok()
}

/// A device's private key.
pub struct DeviceKey(SigningKey);

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceKey(of {})", self.public().to_hex())
    }
}

impl DeviceKey {
    /// A new key from the system's randomness.
    pub fn draw() -> io::Result<DeviceKey> {
        let mut seed = Zeroizing::new([0; SEED_BYTES]);
        getrandom::fill(&mut seed[..]).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(DeviceKey::from_seed(&seed))
    }

    /// The key a seed stands for: a test's, or the key file's.
    #[doc(hidden)]
    pub fn from_seed(seed: &[u8; SEED_BYTES]) -> DeviceKey {
        DeviceKey(SigningKey::from_bytes(seed))
    }

    pub fn public(&self) -> PublicKey {
        PublicKey(self.0.verifying_key().to_bytes())
    }

    /// Sign `body` as a `what`: 128 lowercase hex digits. None for a body
    /// JSON does not hold.
    pub fn sign(&self, what: &str, body: &PyValue) -> Option<String> {
        let text = signed_text(what, body)?;
        Some(hex(&self.0.sign(text.as_bytes()).to_bytes()))
    }
}

/// `<store_id>.device`. No name the key ring reads: it lists the retired
/// log keys as `<store_id>.*.key`, and would take this for one.
pub fn key_path(keys_dir: &Path, store_id: &str) -> PathBuf {
    keys_dir.join(format!("{store_id}.device"))
}

/// This store's device key, or None when it has none. A key file of any
/// other length is an error, and is left as it is.
pub fn load(keys_dir: &Path, store_id: &str) -> io::Result<Option<DeviceKey>> {
    if !is_store_id(store_id) {
        return Err(not_a_store_id());
    }
    let path = key_path(keys_dir, store_id);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut seed = Zeroizing::new([0; SEED_BYTES]);
    if bytes.len() != SEED_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is no device key", path.display()),
        ));
    }
    seed.copy_from_slice(&bytes);
    Ok(Some(DeviceKey::from_seed(&seed)))
}

/// This store's device key, drawn and written if it has none. Two
/// processes that ask at once get one key.
pub fn load_or_create(keys_dir: &Path, store_id: &str) -> io::Result<DeviceKey> {
    match load(keys_dir, store_id)? {
        Some(key) => Ok(key),
        None => draw_unless(keys_dir, store_id, || load(keys_dir, store_id)),
    }
}

/// A new device key in place of the one this store has, if it has one that
/// can be read or not. Nothing the others know of the old one says that this
/// is the same device.
pub fn renew(keys_dir: &Path, store_id: &str) -> io::Result<DeviceKey> {
    draw_unless(keys_dir, store_id, || Ok(None))
}

/// Under the key file's lock, the key `found` there, or a new one.
fn draw_unless(
    keys_dir: &Path,
    store_id: &str,
    found: impl FnOnce() -> io::Result<Option<DeviceKey>>,
) -> io::Result<DeviceKey> {
    if !is_store_id(store_id) {
        return Err(not_a_store_id());
    }
    owner_only_dir(keys_dir)?;
    let path = key_path(keys_dir, store_id);
    let _held = flock_excl(&path, ".lock").map_err(|e| io::Error::other(format!("{e:?}")))?;
    if let Some(key) = found()? {
        return Ok(key);
    }
    let key = DeviceKey::draw()?;
    let seed = Zeroizing::new(key.0.to_bytes());
    // Owner-only from the first byte, and whole or not there.
    replace_retrying(&path, &seed[..])?;
    Ok(key)
}

fn not_a_store_id() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a store id")
}
