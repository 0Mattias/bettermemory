//! The write side of `gitdir_pin.py` (54-185): where a pin record lives
//! ([`pins_dir`]), its file name ([`name`]) and bytes ([`body`]), the
//! exclusive first record ([`create`], [`create_in_place`]), [`put`] and
//! [`writable`]; and [`Store`], the live record store: a [`Records`] for
//! `gitfile_rule::follow::recorded` and a [`PinStore`] for
//! `location::leaves::record_working_tree`. `recorded` and `_read` are
//! `gitfile_rule::follow`'s.
//!
//! Effects are arguments: the file system a [`PinFs`] (the checkout
//! token's [`TokenFs`] and two calls of `_fsutil`), the state directory a
//! value (None where the reference's `resolve_state_dir` raises), and the
//! six random bytes of each temporary name the caller's. The Windows
//! flavour is declined ([`Failure::NotPorted`]), as `follow` declines it.

use std::cell::RefCell;
use std::collections::HashMap;

use sha2::{Digest, Sha256};

use crate::checkout_token::write::TokenFs;
use crate::fsdata::{Access, Flavour, Fs, Numbered, OsError, PyErr, StatResult, StdFs};
use crate::gitfile_rule::follow::{
    self, fsencode, pin_text, PinPaths, PinText, Records, PIN_MAX_BYTES,
};
use crate::gitfile_rule::gitdir::{Ctx, Failure};
use crate::gitfile_rule::hostpath;
use crate::gitsystem::record::surrogateescape;
use crate::json::{dumps, DumpOptions};
use crate::location::leaves::PinStore;
use crate::pyvalue::PyValue;

/// `PINS_DIR`: the records' folder inside the state directory.
pub const PINS_DIR: &str = "gitdir-pins";
/// `_SUFFIX`.
pub const SUFFIX: &str = ".json";
/// The mode of every file `put` makes.
pub const FILE_MODE: u32 = 0o600;

/// The write-side calls `put` makes besides the checkout token's.
pub trait PinFs: TokenFs {
    /// `ensure_owner_only_dir(path, parents=True)`.
    fn ensure_dir(&self, path: &[u8]) -> Result<(), OsError>;
    /// `atomic_write_bytes(path, data, mode_before_rename=0o600)`.
    fn atomic_write(&self, path: &[u8], data: &[u8]) -> Result<(), OsError>;
}

#[cfg(unix)]
fn host_path(path: &[u8]) -> Result<std::path::PathBuf, OsError> {
    use std::os::unix::ffi::OsStrExt;
    if path.contains(&0) {
        return Err(OsError::value());
    }
    Ok(std::ffi::OsStr::from_bytes(path).into())
}

#[cfg(not(unix))]
fn host_path(path: &[u8]) -> Result<std::path::PathBuf, OsError> {
    match std::str::from_utf8(path) {
        Ok(text) if !text.contains('\0') => Ok(text.into()),
        _ => Err(OsError::value()),
    }
}

impl PinFs for StdFs {
    fn ensure_dir(&self, path: &[u8]) -> Result<(), OsError> {
        crate::store::create::owner_only_dir(&host_path(path)?)
            .map_err(|e| Numbered::of_io(&e).error)
    }

    fn atomic_write(&self, path: &[u8], data: &[u8]) -> Result<(), OsError> {
        crate::store::write::replace_retrying(&host_path(path)?, data)
            .map_err(|e| Numbered::of_io(&e).error)
    }
}

/// A POSIX path as `pathlib` spells it: `//` kept as a root, other
/// repeated and trailing slashes and `.` parts dropped, `.` for nothing.
/// The root and the parts.
fn parse(path: &[u8]) -> (&'static [u8], Vec<&[u8]>) {
    let root: &[u8] = if path.starts_with(b"//") && !path.starts_with(b"///") {
        b"//"
    } else if path.starts_with(b"/") {
        b"/"
    } else {
        b""
    };
    let parts = path
        .split(|&b| b == b'/')
        .filter(|p| !p.is_empty() && *p != b".")
        .collect();
    (root, parts)
}

fn spell(root: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut out = root.to_vec();
    out.extend(parts.join(&b'/'));
    if out.is_empty() {
        out.push(b'.');
    }
    out
}

/// `pins_dir()`'s text for the state directory `state_dir`:
/// `Path(state_dir) / "gitdir-pins"`.
pub fn pins_dir(state_dir: &[u8]) -> Vec<u8> {
    let (root, mut parts) = parse(state_dir);
    parts.push(PINS_DIR.as_bytes());
    spell(root, &parts)
}

/// `(path, *path.parents)` for a path [`pins_dir`] spelled, made as the
/// walk asks for each.
fn candidates(path: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let (root, parts) = parse(path);
    // `Path("a").parents` ends at `.`, `Path("/a").parents` at `/`.
    (0..=parts.len())
        .rev()
        .map(move |n| spell(root, &parts[..n]))
}

/// `_name(st)`: the first 32 hex digits of SHA-256 of `f"{st_dev}:{st_ino}"`,
/// then `.json`.
pub fn name(dev: u64, ino: u64) -> String {
    let digest = Sha256::digest(format!("{dev}:{ino}").as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}{SUFFIX}", &hex[..32])
}

fn name_of(st: &StatResult) -> Option<String> {
    Some(name(st.dev?, st.ino?))
}

/// `put`'s body: `json.dumps({"format": 1, "git_dir": ..., "tree": ...},
/// ensure_ascii=True)` and a line feed, each path the `str`
/// `os.fsdecode` makes of its bytes.
pub fn body(git_dir: &[u8], tree: &[u8]) -> Vec<u8> {
    body_text(&surrogateescape(git_dir), &surrogateescape(tree))
}

/// `put`'s body for the paths as the reference's `str`s, each written as
/// it is spelled: `/\udcc3\udca9` stays so, where [`body`] over its
/// `fsencode`d bytes writes `/\u00e9`.
pub fn body_text(git_dir: &[u32], tree: &[u32]) -> Vec<u8> {
    let key = |k: &str| PyValue::Str(k.chars().map(u32::from).collect());
    let value = PyValue::Dict(vec![
        (key("format"), PyValue::Int(follow::PIN_FORMAT.to_string())),
        (key("git_dir"), PyValue::Str(git_dir.to_vec())),
        (key("tree"), PyValue::Str(tree.to_vec())),
    ]);
    let text = dumps(&value, DumpOptions::DEFAULT).unwrap_or_default();
    let mut out: Vec<u8> = text.iter().map(|&c| c as u8).collect();
    out.push(b'\n');
    out
}

fn posix<F: Fs + ?Sized>(ctx: &Ctx<'_, F>) -> Result<(), Failure> {
    match ctx.flavour {
        Flavour::Posix => Ok(()),
        Flavour::Windows => Err(Failure::NotPorted),
    }
}

/// One `os.write`, then `fsync_file` (its error swallowed), then the close.
fn write_whole<F: PinFs + ?Sized>(
    fs: &F,
    mut file: F::Created,
    data: &[u8],
) -> Result<(), OsError> {
    let written = fs.write_once(&mut file, data).map(|_| {
        let _ = fs.fsync_file(&mut file);
    });
    let closed = fs.close_created(file);
    written.and(closed)
}

/// `_create(target, data)` for `target = dir / name`: written to
/// `.{name}.{token_hex(6)}.tmp` beside it and hard-linked to the name;
/// false where the name is taken; where the link is refused otherwise,
/// [`create_in_place`]. The temporary file is unlinked once it was made.
pub fn create<F: PinFs + ?Sized>(
    fs: &F,
    dir: &[u8],
    name: &str,
    data: &[u8],
    token: [u8; 6],
) -> Result<bool, OsError> {
    let target = hostpath::join(Flavour::Posix, dir, name.as_bytes());
    let hex: String = token.iter().map(|b| format!("{b:02x}")).collect();
    let temp = hostpath::join(Flavour::Posix, dir, format!(".{name}.{hex}.tmp").as_bytes());
    let file = fs.create_excl(&temp, FILE_MODE)?;
    let answer = write_whole(fs, file, data).and_then(|()| match fs.link(&temp, &target) {
        Ok(()) => Ok(true),
        Err(e) if e.class == PyErr::FileExists => Ok(false),
        Err(e) if e.class == PyErr::Value => Err(e),
        Err(_) => create_in_place(fs, &target, data),
    });
    let _ = fs.unlink(&temp);
    answer
}

/// `_create_in_place(target, data)`: an exclusive create of the name
/// itself; false where it is taken.
pub fn create_in_place<F: PinFs + ?Sized>(
    fs: &F,
    target: &[u8],
    data: &[u8],
) -> Result<bool, OsError> {
    match fs.create_excl(target, FILE_MODE) {
        Ok(file) => write_whole(fs, file, data).map(|()| true),
        Err(e) if e.class == PyErr::FileExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// `open(path, "rb").read(_MAX_BYTES + 1)`, None where it raises; opened
/// without waiting (ENG-337): a FIFO, socket or device, on which the
/// reference's open waits or whose read it reads, is no record, as a file
/// that cannot be read is. A regular file reads as the reference reads it.
fn read_file<F: Fs + ?Sized>(fs: &F, path: &[u8]) -> Option<Vec<u8>> {
    let mut file = fs.open(path).ok()?;
    let data = match fs.fstat(&mut file) {
        Ok(st) if st.kind == crate::fsdata::Kind::Regular => {
            fs.read(&mut file, PIN_MAX_BYTES + 1).ok()
        }
        _ => None,
    };
    let _ = fs.close(file);
    data
}

/// `put(git_dir, tree, previous)` with the state directory given:
/// `previous` is the file of the record `recorded` found. Whether this
/// call wrote the record; every OSError and ValueError is false.
pub fn put<F: PinFs + ?Sized>(
    ctx: &Ctx<'_, F>,
    state_dir: Option<&[u8]>,
    git_dir: &[u8],
    tree: &[u8],
    previous: Option<&[u8]>,
    token: &mut dyn FnMut() -> [u8; 6],
) -> Result<bool, Failure> {
    put_data(
        ctx,
        state_dir,
        Some(git_dir),
        &body(git_dir, tree),
        previous,
        token,
    )
}

/// [`put`] with the record's bytes made: `git_dir` None where its text
/// does not encode, so the stat a first record takes raises ValueError
/// (false) once the records' folder is made, as the reference's does.
fn put_data<F: PinFs + ?Sized>(
    ctx: &Ctx<'_, F>,
    state_dir: Option<&[u8]>,
    git_dir: Option<&[u8]>,
    data: &[u8],
    previous: Option<&[u8]>,
    token: &mut dyn FnMut() -> [u8; 6],
) -> Result<bool, Failure> {
    posix(ctx)?;
    let written = (|| -> Result<bool, Failure> {
        let root = ctx.at(&pins_dir(state_dir.ok_or(Failure::Value)?))?;
        ctx.fs.ensure_dir(&root)?;
        if let Some(file) = previous {
            ctx.fs.atomic_write(&ctx.at(file)?, data)?;
            return Ok(true);
        }
        let st = ctx.fs.stat(&ctx.at(git_dir.ok_or(Failure::Value)?)?)?;
        let Some(name) = name_of(&st) else {
            return Ok(false);
        };
        if create(ctx.fs, &root, &name, data, token())? {
            return Ok(true);
        }
        let target = hostpath::join(Flavour::Posix, &root, name.as_bytes());
        match read_file(ctx.fs, &target).map(|d| pin_text(&d)) {
            Some(PinText::Pin(_)) => return Ok(false),
            Some(PinText::Raised(name)) => return Err(Failure::Raised(name)),
            _ => {}
        }
        ctx.fs.atomic_write(&target, data)?;
        Ok(true)
    })();
    match written {
        Err(Failure::Os(_) | Failure::Value) => Ok(false),
        other => other,
    }
}

/// The errors `Path.exists` reads as nothing there under every release
/// (`pathlib._abc._IGNORED_ERRNOS`): ENOENT, ENOTDIR, EBADF and ELOOP.
const ABSENT_ERRNOS: [&str; 4] = ["ENOENT", "ENOTDIR", "EBADF", "ELOOP"];

/// The Windows error codes `Path.exists` reads as nothing there under
/// every release (`pathlib._abc._IGNORED_WINERRORS`): ERROR_NOT_READY
/// (21), ERROR_INVALID_NAME (123) and ERROR_CANT_RESOLVE_FILENAME (1921).
const ABSENT_WINERRORS: [u32; 3] = [21, 123, 1921];

/// Whether a failed stat reads as nothing there: an errno of
/// [`ABSENT_ERRNOS`], on Windows a raw code of [`ABSENT_WINERRORS`], or
/// a ValueError (a NUL in the path).
fn absent(error: &OsError) -> bool {
    match error.errno {
        _ if error.class == PyErr::Value => true,
        _ if cfg!(windows)
            && error
                .winerror
                .is_some_and(|code| ABSENT_WINERRORS.contains(&code)) =>
        {
            true
        }
        Some(name) => ABSENT_ERRNOS.contains(&name),
        None => error.class.missing(),
    }
}

/// `writable()`: the records' folder, or the nearest folder above it
/// that exists (links followed), takes writes and searches
/// (`os.access(W_OK | X_OK)`). False where the state directory is not
/// known. A candidate whose stat fails with ENOENT, ENOTDIR, EBADF, ELOOP,
/// on Windows the codes 21, 123 or 1921, or a ValueError is absent and
/// the walk goes on; any other error
/// (EACCES, ENAMETOOLONG) ends the walk with False, since no record can be
/// written below it (difference D1: CPython 3.11 to 3.13 raise that
/// error, 3.14 walks on and answers from a folder above).
pub fn writable<F: Fs + ?Sized>(
    ctx: &Ctx<'_, F>,
    state_dir: Option<&[u8]>,
) -> Result<bool, Failure> {
    posix(ctx)?;
    let Some(state_dir) = state_dir else {
        return Ok(false);
    };
    let path = pins_dir(state_dir);
    for candidate in candidates(&path) {
        let at = ctx.at(&candidate)?;
        match ctx.fs.stat(&at) {
            Ok(_) => {
                let mode = Access {
                    read: false,
                    write: true,
                    execute: true,
                };
                return ctx.fs.access(&at, mode).map_err(|_| Failure::Value);
            }
            Err(e) if absent(&e) => {}
            Err(_) => return Ok(false),
        }
    }
    Ok(false)
}

/// The live record store over a state directory: records read by the
/// git directory's device and inode, and written by [`put`]. The file
/// each record was read from is kept by the git directory's bytes, so a
/// `put` over that record writes the file the reference's `Pin.file`
/// names.
pub struct Store<'a, F: PinFs + ?Sized, T: FnMut() -> [u8; 6]> {
    pub ctx: Ctx<'a, F>,
    /// None where the reference's `resolve_state_dir` raises.
    pub state_dir: Option<Vec<u8>>,
    token: RefCell<T>,
    files: RefCell<HashMap<Vec<u8>, Vec<u8>>>,
    last: RefCell<Option<Vec<u8>>>,
}

impl<'a, F: PinFs + ?Sized, T: FnMut() -> [u8; 6]> Store<'a, F, T> {
    pub fn new(ctx: Ctx<'a, F>, state_dir: Option<Vec<u8>>, token: T) -> Self {
        Store {
            ctx,
            state_dir,
            token: RefCell::new(token),
            files: RefCell::new(HashMap::new()),
            last: RefCell::new(None),
        }
    }

    /// `pins_dir() / _name(st)`, where the folder can be named.
    fn file_for(&self, st: &StatResult) -> Option<Vec<u8>> {
        let dir = pins_dir(self.state_dir.as_deref()?);
        let at = self.ctx.at(&dir).ok()?;
        Some(hostpath::join(Flavour::Posix, &at, name_of(st)?.as_bytes()))
    }

    /// The file the record for `git_dir` was read from, if `recorded`
    /// found one.
    pub fn file_of(&self, git_dir: &[u8]) -> Option<Vec<u8>> {
        self.files.borrow().get(git_dir).cloned()
    }
}

impl<F: PinFs + ?Sized, T: FnMut() -> [u8; 6]> Records for Store<'_, F, T> {
    fn record(&self, git_dir: &StatResult) -> Option<Vec<u8>> {
        let file = self.file_for(git_dir)?;
        let data = read_file(self.ctx.fs, &file);
        *self.last.borrow_mut() = Some(file);
        data
    }
}

impl<F: PinFs + ?Sized, T: FnMut() -> [u8; 6]> PinStore for Store<'_, F, T> {
    fn recorded(&self, git_dir: &[u8]) -> Result<Option<PinPaths>, Failure> {
        posix(&self.ctx)?;
        let at = self.ctx.at(git_dir)?;
        if let Ok(st) = self.ctx.fs.stat(&at) {
            if st.dev.is_none() || st.ino.is_none() {
                return Err(Failure::NotPorted);
            }
        }
        *self.last.borrow_mut() = None;
        let pin = follow::recorded(&self.ctx, self, git_dir)?;
        if pin.is_some() {
            if let Some(file) = self.last.borrow_mut().take() {
                self.files.borrow_mut().insert(git_dir.to_vec(), file);
            }
        }
        Ok(pin)
    }

    /// False for every decline: nothing written, and the next capture
    /// tries again.
    fn put(&self, git_dir: &[u8], tree: &[u8], previous: Option<&PinPaths>) -> bool {
        self.put_data(Some(git_dir), &body(git_dir, tree), previous)
    }

    /// `put` with the paths as the reference's `str`s: the record holds
    /// them as spelled ([`body_text`]), and every file step goes over
    /// `fsencode(git_dir)`. A tree that does not encode is written as the
    /// reference writes it. A git directory that does not encode answers
    /// false: with no previous record after the records' folder is made
    /// (the reference's `os.stat` raises ValueError); over a previous one
    /// because the record's file is known only by the git directory's
    /// bytes (the reference writes that file; `_earlier_tree` never hands
    /// such a git directory here).
    fn put_text(&self, git_dir: &[u32], tree: &[u32], previous: Option<&PinPaths>) -> bool {
        self.put_data(
            fsencode(git_dir).as_deref(),
            &body_text(git_dir, tree),
            previous,
        )
    }
}

impl<F: PinFs + ?Sized, T: FnMut() -> [u8; 6]> Store<'_, F, T> {
    /// `put` with the record's bytes made, over the file of `previous`
    /// where one is given; `git_dir` None where its text does not encode.
    fn put_data(&self, git_dir: Option<&[u8]>, data: &[u8], previous: Option<&PinPaths>) -> bool {
        let file = match (previous, git_dir) {
            (None, _) => None,
            (Some(_), None) => return false,
            (Some(_), Some(git_dir)) => match self.file_of(git_dir).or_else(|| {
                let st = self.ctx.fs.stat(&self.ctx.at(git_dir).ok()?).ok()?;
                self.file_for(&st)
            }) {
                Some(file) => Some(file),
                None => return false,
            },
        };
        let mut token = self.token.borrow_mut();
        put_data(
            &self.ctx,
            self.state_dir.as_deref(),
            git_dir,
            data,
            file.as_deref(),
            &mut *token,
        )
        .unwrap_or(false)
    }
}
