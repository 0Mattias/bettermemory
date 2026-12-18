//! A caller's resolution (`location.py` 1420-1997), unit locearly: the two
//! closures `location_resolve::caller` takes, `_earlier_tree` (1770-1800)
//! and `_machineless` (1831-1859), and the live `view_path` binding
//! `_machineless` keys its location with.
//!
//! Every collaborator is an argument: the model's `checkouts()` and the
//! model's constructor are closures, `gitfile_rule.earliest_naming` is a
//! closure (the binding passes [`earliest_naming_text`]), the pin record
//! store is a [`PinStore`], and `view_path` is a closure
//! ([`view_path_live`] over the file system for the binding).
//!
//! Paths stay the reference's `str`s (code points) from the store to the
//! record: a view path that does not encode (a lone surrogate outside
//! U+DC80-U+DCFF, which only a stored row can carry) is read as gone, as
//! `_view` reads it, and the next view is followed; a text spelled
//! otherwise than the decoding of its bytes keeps its spelling wherever
//! the reference keeps it (`realpath` over a `str` keeps each part it
//! reads that is no link).

use std::collections::HashMap;

use crate::capture::location::to_location;
use crate::capture::{Capture, State};
use crate::fsdata::{Flavour, Fs, Kind, OsError, PyErr};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::follow::{earliest_naming_at, fsencode};
use crate::gitfile_rule::gitdir::{Ctx, Failure};
use crate::gitfile_rule::hostpath::text;
use crate::gitsystem::record::surrogateescape;
use crate::location::leaves::PinStore;
use crate::location_hook::NO_MACHINE;
use crate::location_probe::{view_path, Declined};
use crate::location_resolve::{resolved, Caller, CallerModel, Machineless, Process, NO_CWD};
use crate::membership_records::records::{Checkout, View};
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// The detail of a machineless caller's location, before the error's text.
pub const MACHINELESS_DETAIL: &str = "this machine's state directory could not be opened: ";

/// `_earlier_tree(model, cap)`: where `cap` made the first record of the
/// working tree of a git directory kept apart, whether this machine's
/// store saw that git directory first at another tree that still names it;
/// then the record is made to name that tree (`gitdir_pin.put`'s answer).
///
/// `checkouts` is `model.checkouts()`, asked only past the guard;
/// `machine` is `model.machine`; `naming` is `earliest_naming(views, tree,
/// git_dir)` over the texts ([`earliest_naming_text`] for the binding).
/// The tree it answers goes to the store as text ([`PinStore::put_text`]).
/// A git directory that does not encode, which no capture spells,
/// declines ([`Failure::NotPorted`]) before the store is asked.
pub fn earlier_tree<E, C, N>(
    checkouts: C,
    machine: &[u32],
    cap: &Capture,
    naming: N,
    pins: &dyn PinStore,
) -> Result<bool, E>
where
    E: From<Failure>,
    C: FnOnce() -> Result<Vec<Checkout>, E>,
    N: FnOnce(&[PyStr], Option<&[u32]>, &[u32]) -> Result<Option<PyStr>, Failure>,
{
    let (true, Some(git_dir), Some((_device, inode, birth))) =
        (cap.tree_recorded, &cap.git_dir, &cap.object_key)
    else {
        return Ok(false);
    };
    let held = checkouts()?;
    let mut views: Vec<&View> = held
        .iter()
        .filter(|k| {
            k.object_key
                .as_ref()
                .is_some_and(|o| o.on_any_device(inode, birth.as_deref()))
        })
        .flat_map(|k| k.views_on(machine))
        .collect();
    // A stable sort, as `sorted` is; `first_seen` by code points.
    views.sort_by(|a, b| (&a.first_seen, a.order).cmp(&(&b.first_seen, b.order)));
    let paths: Vec<PyStr> = views.iter().map(|v| v.path.clone()).collect();
    let Some(tree) = naming(&paths, cap.root.as_deref(), git_dir)? else {
        return Ok(false);
    };
    let encoded = fsencode(git_dir).ok_or(Failure::NotPorted)?;
    let pin = pins.recorded(&encoded)?;
    Ok(pins.put_text(git_dir, &tree, pin.as_ref()))
}

/// `gitfile_rule.earliest_naming(views, tree, git_dir)` over the texts the
/// store and the capture hold, as the binding of [`earlier_tree`] asks
/// it: [`earliest_naming_at`] over their encoded paths, the answer as the
/// reference spells it. A view that does not encode is gone (`_view`:
/// `os.lstat` raises a ValueError, which `path_gone` reads so), so it is
/// left out and the next view followed. A tree that does not encode is
/// never the same folder as a view (`_same_folder`'s stat of it raises
/// ValueError: False), as no tree is. A view answered as given is its own
/// text; one whose `.git` names the git directory is its `realpath` over
/// that text ([`realpath_text`], asked again only where the text is
/// spelled otherwise than the decoding of its bytes). A git directory that
/// does not encode, which no capture spells, declines.
pub fn earliest_naming_text<F: Fs, A: Answers + ?Sized>(
    ctx: &Ctx<'_, F>,
    answers: &A,
    views: &[PyStr],
    tree: Option<&[u32]>,
    git_dir: &[u32],
) -> Result<Option<PyStr>, Failure> {
    let git_dir = fsencode(git_dir).ok_or(Failure::NotPorted)?;
    let tree = tree.and_then(fsencode);
    let kept: Vec<(&PyStr, Vec<u8>)> = views
        .iter()
        .filter_map(|v| fsencode(v).map(|b| (v, b)))
        .collect();
    let paths: Vec<Vec<u8>> = kept.iter().map(|(_, b)| b.clone()).collect();
    let Some((i, real)) = earliest_naming_at(ctx, answers, &paths, tree.as_deref(), &git_dir)?
    else {
        return Ok(None);
    };
    let (text, bytes) = &kept[i];
    let Some(real) = real else {
        return Ok(Some(text.to_vec()));
    };
    if surrogateescape(bytes) == **text {
        return Ok(Some(surrogateescape(&real)));
    }
    let cwd = surrogateescape(ctx.cwd);
    realpath_text(ctx.fs, text, Some(&cwd))
        .map(Some)
        .ok_or_else(|| Failure::from(OsError::value()))
}

/// `posixpath.realpath(path)` (non-strict, CPython 3.13.13) over a `str`:
/// each part it reaches is kept as the text spells it, and only a link's
/// target, which `os.readlink` answers decoded, is spelled as its bytes
/// decode. `cwd` is `os.getcwd()` (None where it raises). None where the
/// reference raises: a part that does not encode or holds a NUL
/// (ValueError), or a relative path where the working directory cannot
/// be read (OSError).
pub fn realpath_text<F: Fs + ?Sized>(fs: &F, path: &[u32], cwd: Option<&[u32]>) -> Option<PyStr> {
    let slash = u32::from(b'/');
    let dot = u32::from(b'.');
    // `None` marks a link resolved: the link's path is the entry under it.
    let mut rest: Vec<Option<PyStr>> = path
        .split(|&c| c == slash)
        .rev()
        .map(|p| Some(p.to_vec()))
        .collect();
    let mut part_count = rest.len();
    let mut resolved: PyStr = if path.first() == Some(&slash) {
        vec![slash]
    } else {
        cwd?.to_vec()
    };
    let mut seen: HashMap<PyStr, Option<PyStr>> = HashMap::new();
    while part_count > 0 {
        let Some(name) = rest.pop()? else {
            if let Some(Some(link)) = rest.pop() {
                seen.insert(link, Some(resolved.clone()));
            }
            continue;
        };
        part_count -= 1;
        if name.is_empty() || name == [dot] {
            continue;
        }
        if name == [dot, dot] {
            let i = resolved.iter().rposition(|&c| c == slash).unwrap_or(0);
            resolved.truncate(i);
            if resolved.is_empty() {
                resolved.push(slash);
            }
            continue;
        }
        let mut newpath = resolved.clone();
        if resolved != [slash] {
            newpath.push(slash);
        }
        newpath.extend_from_slice(&name);
        // `os.lstat` of a `str` that does not encode raises ValueError.
        let bytes = fsencode(&newpath)?;
        match fs.lstat(&bytes) {
            Err(PyErr::Value) => return None,
            Ok(Kind::Link) => {}
            // Not a link, or an ignored OSError: the path as reached.
            _ => {
                resolved = newpath;
                continue;
            }
        }
        if let Some(cached) = seen.get(&newpath) {
            // A link still being resolved is a loop: the path stands.
            resolved = cached.clone().unwrap_or(newpath);
            continue;
        }
        let target = match fs.readlink(&bytes) {
            Ok(target) => surrogateescape(&target),
            Err(PyErr::Value) => return None,
            Err(_) => {
                resolved = newpath;
                continue;
            }
        };
        if target.first() == Some(&slash) {
            resolved = vec![slash];
        }
        seen.insert(newpath.clone(), None);
        rest.push(Some(newpath));
        rest.push(None);
        let parts: Vec<PyStr> = target.split(|&c| c == slash).map(<[u32]>::to_vec).collect();
        part_count += parts.len();
        rest.extend(parts.into_iter().rev().map(Some));
    }
    Some(resolved)
}

/// `view_path(os.fspath(path))` as `_machineless` asks it, over the file
/// system. A text that is the decoding of its bytes (every text the OS
/// gives) is `location_probe::view_path` over those bytes, decoded. Any
/// other is the reference's own walk over the text: [`realpath_text`],
/// which keeps a part spelled otherwise than its bytes decode as it is
/// spelled; where that raises (a part that does not encode), it is
/// `normpath(abspath(path))` over the text (the working directory, `cwd`,
/// joined where it is relative; the path itself where there is none).
/// Then without its trailing separators unless nothing would be left.
/// The Windows flavour declines.
pub fn view_path_live<F: Fs + ?Sized>(
    fs: &F,
    flavour: Flavour,
    cwd: Option<&[u8]>,
    path: &[u32],
) -> Result<PyStr, Declined> {
    if flavour == Flavour::Windows {
        return Err(Declined::NotPorted);
    }
    if let Some(bytes) = fsencode(path) {
        if surrogateescape(&bytes) == path {
            return Ok(surrogateescape(&view_path(fs, flavour, &bytes, cwd)?));
        }
    }
    let cwd = cwd.map(surrogateescape);
    let real = realpath_text(fs, path, cwd.as_deref())
        .or_else(|| text::abspath(Flavour::Posix, path, &Cwd(cwd.clone())).ok())
        .unwrap_or_else(|| path.to_vec());
    let slash = u32::from(b'/');
    let end = real.iter().rposition(|&u| u != slash).map_or(0, |i| i + 1);
    if end == 0 {
        return Ok(real);
    }
    Ok(real[..end].to_vec())
}

/// `os.getcwd()` for [`text::abspath`]: the text, or an OSError where the
/// working directory cannot be read.
struct Cwd(Option<PyStr>);

impl text::Process for Cwd {
    fn getcwd(&self) -> Result<PyStr, crate::fsdata::PyErr> {
        self.0.clone().ok_or(crate::fsdata::PyErr::FileNotFound)
    }
}

/// `_machineless(store, config, cwd, session, error, stand)`: the caller of
/// a process that could not open this machine's state directory, its
/// location indeterminate at [`NO_MACHINE`] and the cwd as a view spells
/// it ([`NO_CWD`] where it has none), resolved by `Membership(store,
/// NO_MACHINE, session=session)` (`new`) under the location's lock.
///
/// `error` is `error.strerror or str(error)`, as the caller reads it;
/// `view_path` is `view_path` (its decline leaves as the model's error).
pub fn machineless<M, E, V, N>(
    given: Machineless<'_, E>,
    error: &[u32],
    mut view_path: V,
    new: N,
    process: &Process,
    strict: bool,
) -> Result<Caller<M>, M::Error>
where
    M: CallerModel,
    M::Error: From<Declined>,
    V: FnMut(&[u32]) -> Result<PyStr, Declined>,
    N: FnOnce(Option<&[u32]>) -> Result<M, M::Error>,
{
    let cwd = match given.cwd {
        None => cps(NO_CWD),
        Some(cwd) => view_path(cwd)?,
    };
    let mut cap = Capture::new(cwd, State::Indeterminate);
    cap.detail = [cps(MACHINELESS_DETAIL).as_slice(), error].concat();
    let location = to_location(&cap, &cps(NO_MACHINE), given.session);
    let mut model = new(given.session)?;
    let resolution = process.locks.with_location_lock(&location, || {
        resolved(&mut model, &location, None, strict, given.stand)
    })?;
    Ok(Caller {
        location,
        history: None,
        resolution,
        model,
    })
}
