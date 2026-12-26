//! `recall_brief.py`'s transcript reads behind the compact signal
//! (recall_brief-2): `_marker_near`, `_session_went_on`,
//! `_subagents_folder`, `_subagent_transcript`, `_first_stamp`,
//! `_agent_type` and `_subagent_marker_near`, with their constants.
//! [`TranscriptReads`] implements `recall::compact::TranscriptLeaves`.
//!
//! The file system, the flavour, the home `~` names and the user table
//! `~user` reads are arguments. `Path.is_file` and `Path.is_dir` follow
//! CPython 3.13.13: False on ENOENT, ENOTDIR, EBADF, ELOOP and on a path
//! that cannot be encoded, the OSError raised on any other errno (3.14
//! answers False on every OSError: README). Under the Windows flavour a
//! read of a path declines ([`NOT_PORTED`]).

use std::num::NonZeroUsize;
use std::sync::LazyLock;

use crate::commit_anchors::{expanduser, Failure, PathHost};
use crate::datetime::{self, DateTime};
use crate::fsdata::{Flavour, Fs, Kind, OsError, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::record::surrogateescape;
use crate::health_model;
use crate::pyre::regex::{Regex, RegexError};
use crate::pyvalue::{PyError, PyStr, PyValue};
use crate::recall::compact::TranscriptLeaves;
use crate::recall_prompt::PyException;
use crate::recall_state::{Subagent, AGENT_FROM_TRANSCRIPT};
use crate::transcript::{
    compact_marker, row, CompactMarker, FsOpener, Opener, ReverseLines, CHUNK_BYTES, WALK_BYTES,
};
use crate::verify_anchoring::attest::pure_text;
use crate::verify_candidates::scan::UserLookup;

/// `COMPACT_MARKER_WINDOW_SECONDS` (`recall_brief.py` 64).
pub const COMPACT_MARKER_WINDOW_SECONDS: i64 = 60;
/// `_CONVERSATION_TYPES` (230).
pub const CONVERSATION_TYPES: [&str; 2] = ["user", "assistant"];
/// `_EVER` (235), in days.
pub const EVER_DAYS: i64 = 36_500;
/// `HOOK_TIMEOUT_SECONDS` (239).
pub const HOOK_TIMEOUT_SECONDS: i64 = 600;
/// `_AGENT_ID.pattern` (312), flags 0.
pub const AGENT_ID_PATTERN: &str = "[A-Za-z0-9][A-Za-z0-9_-]{0,127}";
/// `SUBAGENT_WAIT_SECONDS` (360): how long a session's signal waits
/// before its subagents' transcripts are read.
pub const SUBAGENT_WAIT_SECONDS: i64 = 60;
/// `SUBAGENT_TRANSCRIPTS_READ` (365).
pub const SUBAGENT_TRANSCRIPTS_READ: usize = 64;
/// `_HEAD_BYTES` (367).
pub const HEAD_BYTES: usize = 64 * 1024;
/// The class of a decline: what the reference answers here is not ported.
pub const NOT_PORTED: &str = "NotPorted";

const SECOND: i128 = 1_000_000;
const SLASH: u32 = b'/' as u32;

static AGENT_ID: LazyLock<Result<Regex, RegexError>> =
    LazyLock::new(|| Regex::new_str(AGENT_ID_PATTERN, 0));

fn raise(class: &str, message: &str) -> PyException {
    PyException {
        class: class.into(),
        message: message.chars().map(u32::from).collect(),
    }
}

fn py(error: PyError) -> PyException {
    let message = match error {
        PyError::TypeError => "can't compare offset-naive and offset-aware datetimes",
        PyError::RecursionError => "maximum recursion depth exceeded",
        _ => "",
    };
    raise(error.name(), message)
}

fn overflow() -> PyException {
    raise("OverflowError", "date value out of range")
}

/// `at + timedelta(microseconds=us)`, OverflowError past the years 1 to
/// 9999 of its wall clock.
fn plus(at: &DateTime, us: i128) -> Result<DateTime, PyException> {
    at.minus_micros(-us).map_err(|_| overflow())
}

/// The instant of a datetime ordered against an aware one: a naive one
/// is Python's TypeError.
fn instant(dt: &DateTime) -> Result<i128, PyException> {
    dt.instant_us().ok_or_else(|| py(PyError::TypeError))
}

/// `_AGENT_ID.fullmatch(text) is not None`.
pub fn agent_id_ok(text: &[u32]) -> Result<bool, PyException> {
    let built = AGENT_ID
        .as_ref()
        .map_err(|_| raise(NOT_PORTED, "the engine refuses _AGENT_ID"))?;
    match built.fullmatch(text, 0, isize::MAX) {
        Ok(found) => Ok(found.is_some()),
        Err(_) => Err(raise(NOT_PORTED, "the engine stopped on _AGENT_ID")),
    }
}

/// `dict.get(key)` of a `str` key (`json::loads` keeps one entry a key).
fn get<'v>(fields: &'v [(PyValue, PyValue)], key: &str) -> Option<&'v PyValue> {
    fields.iter().find_map(|(k, v)| match k {
        PyValue::Str(s) if s.iter().copied().eq(key.chars().map(u32::from)) => Some(v),
        _ => None,
    })
}

fn is_text(value: &[u32], text: &str) -> bool {
    value.iter().copied().eq(text.chars().map(u32::from))
}

/// `parse_event_ts(row.get("timestamp"))`.
fn stamp_of(fields: &[(PyValue, PyValue)]) -> Option<DateTime> {
    match get(fields, "timestamp") {
        Some(PyValue::Str(s)) => datetime::parse_event_ts(s),
        _ => None,
    }
}

/// `(str(path.parent), path.name)` of a POSIX path's text as
/// `pure_text` spells it: the root and `.` are their own parents.
fn name_split(path: &[u32]) -> (&[u32], &[u32]) {
    let lead = path.iter().take_while(|&&c| c == SLASH).count();
    match path.iter().rposition(|&c| c == SLASH) {
        Some(i) if i >= lead => (&path[..i], &path[i + 1..]),
        _ if lead > 0 => (&path[..lead], &path[lead..]),
        _ if path == [u32::from(b'.')] => (path, &[]),
        _ => (&[0x2E], path),
    }
}

/// `PurePath.stem` of a final component.
pub fn stem(name: &[u32]) -> &[u32] {
    match name.iter().rposition(|&c| c == u32::from(b'.')) {
        Some(i) if 0 < i && i < name.len() - 1 => &name[..i],
        _ => name,
    }
}

/// `os.path.join(a, b)` of POSIX text, `b` relative.
fn join(a: &[u32], b: &[u32]) -> PyStr {
    let mut out = a.to_vec();
    if !a.is_empty() && a.last() != Some(&SLASH) {
        out.push(SLASH);
    }
    out.extend_from_slice(b);
    out
}

/// `str(Path(text))` of a POSIX text.
fn pure(text: &[u32]) -> PyStr {
    pure_text(Flavour::Posix, text).unwrap_or_else(|_| text.to_vec())
}

/// `_subagents_folder` past its expansion: `path.parent / path.stem /
/// "subagents"` of a path as `str(Path)` spells it.
pub fn subagents_folder(path: &[u32]) -> PyStr {
    let (parent, name) = name_split(path);
    let subagents: PyStr = "subagents".chars().map(u32::from).collect();
    pure(&join(&join(parent, stem(name)), &subagents))
}

/// `Path.stat`'s errnos `Path.is_file` and `Path.is_dir` read as "no"
/// (pathlib's `_IGNORED_ERRNOS`).
fn ignored(error: &OsError) -> bool {
    error.class == PyErr::Value
        || matches!(error.errno, Some("ENOENT" | "ENOTDIR" | "EBADF" | "ELOOP"))
}

/// A path's bytes, or None where the reference's call raises ValueError
/// (an unencodable code point, a NUL).
fn encoded(path: &[u32]) -> Option<Vec<u8>> {
    fsencode(path).filter(|b| !b.contains(&0))
}

/// The class an encode-first call (`os.scandir`, `pwd.getpwnam`) raises
/// for a text it refuses: UnicodeEncodeError where `os.fsencode` fails,
/// which it tries before any NUL check, else ValueError (a NUL).
fn refused_class(text: &[u32]) -> &'static str {
    if fsencode(text).is_none() {
        "UnicodeEncodeError"
    } else {
        "ValueError"
    }
}

fn os_raise(error: &OsError) -> PyException {
    raise(error.class.name(), error.errno.unwrap_or(""))
}

/// The reads, over a file system and the process's home and users.
pub struct TranscriptReads<'a, 'l, F: Fs> {
    pub fs: &'a F,
    pub flavour: Flavour,
    /// What `os.path.expanduser("~")` reads: `HOME`, else the user
    /// table's entry for the process's user; None where neither is.
    pub home: Option<&'a [u32]>,
    /// `pwd.getpwnam(name).pw_dir` for `~name`.
    pub lookup: &'a mut UserLookup<'l>,
}

impl<F: Fs> TranscriptReads<'_, '_, F> {
    /// `Path(text).expanduser()` as `str`, for a non-empty text; a
    /// decline under the Windows flavour.
    pub fn path_of(&mut self, text: &[u32]) -> Result<PyStr, PyException> {
        if self.flavour == Flavour::Windows {
            return Err(raise(NOT_PORTED, "Windows paths"));
        }
        let path = pure(text);
        if path.first() != Some(&u32::from(b'~')) {
            return Ok(path);
        }
        let cut = path.iter().position(|&c| c == SLASH);
        let (first, rest) = match cut {
            Some(i) => (&path[..i], &path[i + 1..]),
            None => (&path[..], &[][..]),
        };
        let host = PathHost {
            nt: false,
            cwd: Ok(Vec::new()),
        };
        let home = match expanduser(first, &host, self.home, self.lookup) {
            Ok(home) => home,
            Err(Failure::Value) => return Err(raise(refused_class(&first[1..]), "getpwnam")),
            Err(_) => return Err(raise(NOT_PORTED, "expanduser")),
        };
        if home.first() == Some(&u32::from(b'~')) {
            return Err(raise("RuntimeError", "Could not determine home directory."));
        }
        let home = pure(&home);
        Ok(match (home.as_slice(), rest.is_empty()) {
            (_, true) => home,
            ([0x2E], false) => rest.to_vec(),
            _ => join(&home, rest),
        })
    }

    /// `Path.stat()` of a path's text, links followed.
    fn stat(&self, path: &[u32]) -> Result<crate::fsdata::StatResult, OsError> {
        let bytes = encoded(path).ok_or_else(OsError::value)?;
        self.fs.stat(&bytes)
    }

    /// `Path.is_file()` (`kind` Regular) or `Path.is_dir()` (Directory).
    fn is_kind(&self, path: &[u32], kind: Kind) -> Result<bool, PyException> {
        match self.stat(path) {
            Ok(st) => Ok(st.kind == kind),
            Err(e) if ignored(&e) => Ok(false),
            Err(e) => Err(os_raise(&e)),
        }
    }

    /// `os.scandir(dir)`'s names, decoded: none on an OSError (glob's
    /// `except OSError`); the UnicodeEncodeError of an unencodable path
    /// and the ValueError of a NUL raised.
    fn names(&self, dir: &[u32]) -> Result<Vec<PyStr>, PyException> {
        let bytes = encoded(dir).ok_or_else(|| raise(refused_class(dir), "scandir"))?;
        Ok(self
            .fs
            .listdir(&bytes)
            .map(|names| names.iter().map(|n| surrogateescape(n)).collect())
            .unwrap_or_default())
    }

    /// `folder.glob(f"workflows/*/{last}")`, or with `last` a pattern
    /// `agent-*.jsonl` when `name` is None, as relative parts. A run is a
    /// folder by `DirEntry.is_dir()` (links followed); a literal name is
    /// kept when `lstat` finds it.
    fn workflows(
        &self,
        folder: &[u32],
        name: Option<&[u32]>,
    ) -> Result<Vec<Vec<PyStr>>, PyException> {
        let base: PyStr = join(
            folder,
            &"workflows".chars().map(u32::from).collect::<PyStr>(),
        );
        let mut out = Vec::new();
        for run in self.names(&base)? {
            let dir = join(&base, &run);
            if !matches!(self.stat(&dir), Ok(st) if st.kind == Kind::Directory) {
                continue;
            }
            let wf: PyStr = "workflows".chars().map(u32::from).collect();
            match name {
                Some(name) => {
                    let found = encoded(&join(&dir, name))
                        .is_some_and(|b| self.fs.lstat_result(&b).is_ok());
                    if found {
                        out.push(vec![wf, run, name.to_vec()]);
                    }
                }
                None => {
                    for entry in self.names(&dir)?.into_iter().filter(|n| agent_glob(n)) {
                        out.push(vec![wf.clone(), run.clone(), entry]);
                    }
                }
            }
        }
        Ok(out)
    }

    /// `_subagent_transcript(transcript_path, agent_id)`.
    pub fn subagent_transcript(
        &mut self,
        transcript_path: Option<&[u32]>,
        agent_id: &[u32],
    ) -> Result<Option<PyStr>, PyException> {
        let Some(text) = transcript_path.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let folder = subagents_folder(&self.path_of(text)?);
        if !agent_id_ok(agent_id)? {
            return Ok(None);
        }
        let mut name: PyStr = Vec::new();
        if !agent_id.starts_with(&cps("agent-")) {
            name.extend(cps("agent-"));
        }
        name.extend_from_slice(agent_id);
        name.extend(cps(".jsonl"));
        let direct = join(&folder, &name);
        if self.is_kind(&direct, Kind::Regular)? {
            return Ok(Some(direct));
        }
        let mut nested = self.workflows(&folder, Some(&name))?;
        nested.sort();
        for parts in nested {
            let path = parts.iter().fold(folder.clone(), |p, part| join(&p, part));
            if self.is_kind(&path, Kind::Regular)? {
                return Ok(Some(path));
            }
        }
        Ok(Some(direct))
    }

    /// `_first_stamp(path)`: the first line's stamp, read as
    /// `readline(_HEAD_BYTES)` reads it; None on an OSError or a
    /// ValueError, the RecursionError of a nested line raised.
    fn first_stamp(&self, path: &[u8]) -> Result<Option<DateTime>, PyException> {
        let Some(head) = read_head(self.fs, path, HEAD_BYTES) else {
            return Ok(None);
        };
        let line = match head.iter().position(|&b| b == b'\n') {
            Some(i) => &head[..=i],
            None => &head[..],
        };
        match row(line).map_err(py)? {
            Some(PyValue::Dict(ref fields)) => Ok(stamp_of(fields)),
            _ => Ok(None),
        }
    }

    /// `_agent_type(path)`: the non-empty `str` `agentType` of the
    /// `.meta.json` beside the transcript, read to at most `_HEAD_BYTES`.
    fn agent_type(&self, dir: &[u32], stem: &[u32]) -> Result<Option<PyStr>, PyException> {
        let mut name = stem.to_vec();
        name.extend(cps(".meta.json"));
        let Some(bytes) = encoded(&join(dir, &name)) else {
            return Ok(None);
        };
        let Some(raw) = read_head(self.fs, &bytes, HEAD_BYTES + 1) else {
            return Ok(None);
        };
        if raw.len() > HEAD_BYTES {
            return Ok(None);
        }
        let text: PyStr = String::from_utf8_lossy(&raw)
            .chars()
            .map(u32::from)
            .collect();
        match crate::json::loads(&text) {
            Ok(PyValue::Dict(ref fields)) => Ok(match get(fields, "agentType") {
                Some(PyValue::Str(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            }),
            Ok(_) => Ok(None),
            Err(PyError::RecursionError) => Err(py(PyError::RecursionError)),
            Err(_) => Ok(None),
        }
    }

    /// The transcript reader's bytes of a path that `is_file` answered.
    fn marker(
        &self,
        path: &[u32],
        at: &DateTime,
        window_us: i128,
    ) -> Result<Option<CompactMarker>, PyException> {
        let bytes = encoded(path).unwrap_or_default();
        compact_marker(
            &FsOpener(self.fs),
            &bytes,
            at,
            window_us,
            chunk(),
            WALK_BYTES,
        )
        .map_err(py)
    }

    /// The expanded path of a given, non-empty transcript path that is a
    /// regular file; None otherwise.
    fn transcript(&mut self, path: Option<&[u32]>) -> Result<Option<PyStr>, PyException> {
        let Some(text) = path.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let path = self.path_of(text)?;
        Ok(self.is_kind(&path, Kind::Regular)?.then_some(path))
    }
}

fn cps(text: &str) -> PyStr {
    text.chars().map(u32::from).collect()
}

fn chunk() -> NonZeroUsize {
    NonZeroUsize::new(CHUNK_BYTES).unwrap_or(NonZeroUsize::MIN)
}

/// Whether a name matches `agent-*.jsonl` (case-sensitive, any
/// characters between, dot names too).
fn agent_glob(name: &[u32]) -> bool {
    let (head, tail) = (cps("agent-"), cps(".jsonl"));
    name.len() >= head.len() + tail.len() && name.starts_with(&head) && name.ends_with(&tail)
}

/// `path.open("rb").read(limit)`: at most `limit` bytes from the start;
/// None on any OSError (a folder included).
fn read_head<F: Fs>(fs: &F, path: &[u8], limit: usize) -> Option<Vec<u8>> {
    let opener = FsOpener(fs);
    let mut file = opener.open(path).ok()?;
    opener.read(&mut file, limit).ok()
}

/// `(at - window).timestamp()` for an aware `at`; a naive one is read in
/// local time by the reference, which is not ported.
fn earliest(at: &DateTime) -> Result<f64, PyException> {
    let start = plus(at, -i128::from(COMPACT_MARKER_WINDOW_SECONDS) * SECOND)?;
    health_model::timestamp(&start)
        .map_err(|_| raise(NOT_PORTED, "timestamp() of a naive datetime"))
}

/// CPython's `st_mtime`: `sec + nsec * 1e-9` in doubles.
pub fn st_mtime(mtime_ns: i128) -> f64 {
    let sec = mtime_ns.div_euclid(1_000_000_000);
    let nsec = mtime_ns.rem_euclid(1_000_000_000);
    sec as f64 + nsec as f64 * 1e-9
}

impl<F: Fs> TranscriptLeaves for TranscriptReads<'_, '_, F> {
    fn marker_near(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
    ) -> Result<Option<CompactMarker>, PyException> {
        let Some(path) = self.transcript(path)? else {
            return Ok(None);
        };
        self.marker(
            &path,
            at,
            i128::from(COMPACT_MARKER_WINDOW_SECONDS) * SECOND,
        )
    }

    fn session_went_on(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
        opened_on: Option<&[u32]>,
    ) -> Result<bool, PyException> {
        let Some(path) = self.transcript(path)? else {
            return Ok(false);
        };
        let after = plus(at, i128::from(COMPACT_MARKER_WINDOW_SECONDS) * SECOND)?;
        let bytes = encoded(&path).unwrap_or_default();
        let opener = FsOpener(self.fs);
        let mut went_on = false;
        for line in ReverseLines::new(&opener, &bytes, chunk(), WALK_BYTES, None) {
            let Some(PyValue::Dict(ref fields)) = row(&line).map_err(py)? else {
                continue;
            };
            let conversation = match get(fields, "type") {
                Some(PyValue::List(_)) => {
                    return Err(raise("TypeError", "unhashable type: 'list'"))
                }
                Some(PyValue::Dict(_)) => {
                    return Err(raise("TypeError", "unhashable type: 'dict'"))
                }
                Some(PyValue::Str(s)) => CONVERSATION_TYPES.iter().any(|t| is_text(s, t)),
                _ => false,
            };
            if !conversation
                || matches!(get(fields, "isSidechain"), Some(PyValue::Bool(true)))
                || get(fields, "agentId").is_some_and(crate::events::truthy)
            {
                continue;
            }
            if let Some(stamp) = stamp_of(fields) {
                went_on = instant(&stamp)? > instant(&after)?;
                break;
            }
        }
        if !went_on {
            return Ok(false);
        }
        let ever = i128::from(EVER_DAYS) * 86_400 * SECOND;
        let Some(newest) = self.marker(&path, at, ever)? else {
            return Ok(true);
        };
        if opened_on.is_some_and(|o| newest.key == o) {
            return Ok(true);
        }
        let floor = plus(at, -i128::from(HOOK_TIMEOUT_SECONDS) * SECOND)?;
        Ok(instant(&newest.at)? < instant(&floor)?)
    }

    fn subagent_marker_near(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
    ) -> Result<Option<(Subagent, CompactMarker)>, PyException> {
        let Some(text) = path.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let folder = subagents_folder(&self.path_of(text)?);
        if !self.is_kind(&folder, Kind::Directory)? {
            return Ok(None);
        }
        let window = i128::from(COMPACT_MARKER_WINDOW_SECONDS) * SECOND;
        let earliest = earliest(at)?;
        let mut found: Vec<Vec<PyStr>> = self
            .names(&folder)?
            .into_iter()
            .filter(|n| agent_glob(n))
            .map(|n| vec![n])
            .collect();
        found.extend(self.workflows(&folder, None)?);
        found.sort();
        let mut alive: Vec<(PyStr, PyStr, PyStr, i128)> = Vec::new();
        for parts in found {
            let path = parts.iter().fold(folder.clone(), |p, part| join(&p, part));
            let size = match self.stat(&path) {
                Ok(st) if st.kind == Kind::Regular && st_mtime(st.mtime_ns) >= earliest => {
                    i128::from(st.size)
                }
                _ => continue,
            };
            let bytes = encoded(&path).unwrap_or_default();
            if let Some(begun) = self.first_stamp(&bytes)? {
                if instant(&begun)? > instant(&plus(at, window)?)? {
                    continue;
                }
            }
            let name = parts.last().cloned().unwrap_or_default();
            let dir = path[..path.len() - name.len() - 1].to_vec();
            alive.push((path, dir, name, size));
        }
        // The largest, by name between two of one size: the sort is stable.
        alive.sort_by_key(|(_, _, _, size)| std::cmp::Reverse(*size));
        alive.truncate(SUBAGENT_TRANSCRIPTS_READ);
        let mut best: Option<(i128, usize, CompactMarker)> = None;
        for (i, (path, _, name, _)) in alive.iter().enumerate() {
            if !agent_id_ok(&stem(name)[6..])? {
                continue;
            }
            let Some(marker) = self.marker(path, at, window)? else {
                continue;
            };
            let distance = (instant(&marker.at)? - instant(at)?).abs();
            if best.as_ref().is_none_or(|b| distance < b.0) {
                best = Some((distance, i, marker));
            }
        }
        let Some((_, i, marker)) = best else {
            return Ok(None);
        };
        let (_, dir, name, _) = &alive[i];
        let stem = stem(name);
        let found = Subagent {
            agent_id: stem[6..].to_vec(),
            agent_type: self.agent_type(dir, stem)?,
            found_by: cps(AGENT_FROM_TRANSCRIPT),
        };
        Ok(Some((found, marker)))
    }
}
