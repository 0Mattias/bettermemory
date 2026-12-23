//! [`TranscriptFiles`] over a file system ([`Fs`]) on POSIX, the working
//! directory and the home given: `Path(t).expanduser().resolve()` and
//! `os.stat` (3.13.13's `pathlib` and `posixpath`), `Path.stat` and a
//! buffered binary read from an offset.

use super::TranscriptFiles;
use crate::anchor_host::expanduser;
use crate::daemon_hooks::PyException;
use crate::fsdata::realpath::{realpath, Unresolved};
use crate::fsdata::{Flavour, Fs, Kind, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::record::surrogateescape;
use crate::handler_claims::posix_path_text;
use crate::pyvalue::PyStr;
use crate::unicode::cps;
use crate::verify_candidates::scan::UserHome;

const SLASH: u32 = '/' as u32;
const TILDE: u32 = '~' as u32;

/// The transcript reads over `fs`.
pub struct OnFs<'a, F: Fs + ?Sized> {
    pub fs: &'a F,
    /// `os.getcwd()`, absolute.
    pub cwd: &'a [u8],
    /// `HOME`.
    pub home: Option<&'a [u32]>,
    /// `pwd.getpwnam(name).pw_dir`.
    pub lookup: &'a dyn Fn(&[u32]) -> UserHome,
}

fn raised(class: &str) -> PyException {
    PyException {
        class: class.to_owned(),
        message: Vec::new(),
    }
}

fn os(e: PyErr) -> PyException {
    raised(e.name())
}

/// `Path(text).expanduser()`: the first component of a relative path
/// that starts with `~` expanded; RuntimeError where it stays `~...`.
pub fn path_expanduser(
    text: &[u32],
    home: Option<&[u32]>,
    lookup: &dyn Fn(&[u32]) -> UserHome,
) -> Result<PyStr, PyException> {
    let path = posix_path_text(text);
    if path.first() != Some(&TILDE) {
        return Ok(path);
    }
    let end = path.iter().position(|&c| c == SLASH).unwrap_or(path.len());
    let homedir = expanduser(&path[..end], home, lookup).map_err(|_| raised("ValueError"))?;
    if homedir.first() == Some(&TILDE) {
        return Err(PyException {
            class: "RuntimeError".to_owned(),
            message: cps("Could not determine home directory."),
        });
    }
    let mut out = homedir;
    out.extend_from_slice(&path[end..]);
    Ok(posix_path_text(&out))
}

fn encoded(path: &[u32]) -> Result<Vec<u8>, PyException> {
    fsencode(path).ok_or_else(|| raised("UnicodeEncodeError"))
}

impl<F: Fs + ?Sized> TranscriptFiles for OnFs<'_, F> {
    fn regular_file(&mut self, transcript: &[u32]) -> Result<Option<PyStr>, PyException> {
        let expanded = path_expanduser(transcript, self.home, self.lookup)?;
        let bytes = encoded(&expanded)?;
        let resolved = match realpath(self.fs, Flavour::Posix, &bytes, self.cwd) {
            Ok(r) => r,
            Err(Unresolved::Raised(e)) => return Err(os(e)),
            Err(Unresolved::NotPorted) => return Err(raised("NotImplementedError")),
        };
        let path = posix_path_text(&surrogateescape(&resolved));
        match self.fs.stat(&resolved) {
            Ok(st) if st.kind == Kind::Regular => Ok(Some(path)),
            Ok(_) => Ok(None),
            Err(e) if e.class == PyErr::Value => Err(os(e.class)),
            Err(_) => Ok(None),
        }
    }

    fn size(&mut self, path: &[u32]) -> Result<i128, PyException> {
        let st = self.fs.stat(&encoded(path)?).map_err(|e| os(e.class))?;
        Ok(i128::from(st.size))
    }

    fn read_from(&mut self, path: &[u32], offset: i128) -> Result<Vec<u8>, PyException> {
        let mut file = self.fs.open(&encoded(path)?).map_err(os)?;
        // `BufferedReader.seek` of a negative position: OSError (EINVAL).
        let offset = u64::try_from(offset).map_err(|_| raised("OSError"))?;
        self.fs
            .seek(&mut file, offset)
            .map_err(|_| raised("OSError"))?;
        let mut out = Vec::new();
        loop {
            let chunk = self.fs.read(&mut file, 1 << 20).map_err(os)?;
            if chunk.is_empty() {
                return Ok(out);
            }
            out.extend(chunk);
        }
    }
}
