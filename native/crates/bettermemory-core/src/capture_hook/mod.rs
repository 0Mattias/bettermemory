//! The Stop endpoint's capture half (`capture_hook.py` 99-394): what a
//! turn end does about the capture checkpoint. `on_stop` settles,
//! interrupts or opens a batch on the log (`capture_batch::store`), or
//! does nothing; `close_failed` closes a batch whose instruction never
//! reached the model. `hook_output` and `StopStep` are
//! `daemon_hooks`'. The store, the clock and the files are arguments:
//! [`BatchedCaptures`] (the capture rows with `store.batch()`),
//! [`CaptureEffects`], [`TranscriptFiles`] (the transcript's resolution,
//! size and bytes) and [`StopReads`] (the caller's worktree root and the
//! store's project roots).

pub mod files;

use crate::capture_batch::store::{
    batches, close_batch, closes, daily_count, last_close, open_batch, open_batch_for_session,
    watermark, CaptureEffects, CaptureStore, OpenArgs, StoreError,
};
use crate::capture_batch::{
    in_session_instruction, mint_token, Batch, CaptureBatchError, MODE_CHECKPOINT,
    MODE_CHECKPOINT_COMPACTED, OUTCOME_EXPIRED, OUTCOME_FAILED, OUTCOME_INTERRUPTED,
    OUTCOME_SETTLED,
};
use crate::config::MIN_CHECKPOINT_TOKENS;
use crate::daemon_hooks::{PyException, StopStep};
use crate::datetime::DateTime;
use crate::events::truthy;
use crate::fsdata::Flavour;
use crate::gitfile_rule::hostpath::text::normpath;
use crate::handler_claims::posix_path_text;
use crate::json::{loads_bytes, LoadError};
use crate::owner_prompt::{owner_prompt, text_blocks, Probe};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::{cps, is_space};

/// `CHARS_PER_TOKEN`.
pub const CHARS_PER_TOKEN: i128 = 4;
/// `QUIET_AFTER_INTERRUPT`, in microseconds (one hour).
pub const QUIET_AFTER_INTERRUPT_US: i128 = 3600 * 1_000_000;
/// `ATTENDED`.
pub const ATTENDED: &str = "1";
/// `OPENED`.
pub const OPENED: &str = "opened";
/// `SETTLED`.
pub const SETTLED: &str = "settled";
/// `INTERRUPTED`.
pub const INTERRUPTED: &str = "interrupted";

/// `config.capture`'s three values `on_stop` reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureSettings {
    pub stop_checkpoint: bool,
    pub checkpoint_tokens: i128,
    pub daily_cap: i128,
}

/// `Stretch`: the conversation past the watermark.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stretch {
    /// Code points of owner prompts and assistant text.
    pub chars: usize,
    pub since: Option<PyStr>,
    pub prompt_times: Vec<PyStr>,
    pub compacted: bool,
    pub tail: PyStr,
}

/// The capture rows with `store.batch()`: `body` inside one write
/// transaction, committed when it answers Ok, rolled back when it raises.
pub trait BatchedCaptures: CaptureStore {
    fn batch(
        &mut self,
        body: &mut dyn FnMut(&mut dyn CaptureStore) -> Result<(), StoreError>,
    ) -> Result<(), StoreError>;
    /// Upcast for the writers.
    fn as_store(&mut self) -> &mut dyn CaptureStore;
}

/// The transcript's file, as the reference reaches it.
pub trait TranscriptFiles {
    /// `Path(transcript).expanduser().resolve()` when `os.stat` of it is a
    /// regular file: Ok(None) where stat raised OSError or names another
    /// kind; Err for what escapes `except OSError` (a NUL's ValueError,
    /// `expanduser`'s RuntimeError).
    fn regular_file(&mut self, transcript: &[u32]) -> Result<Option<PyStr>, PyException>;
    /// `path.stat().st_size`.
    fn size(&mut self, path: &[u32]) -> Result<i128, PyException>;
    /// `path.open("rb")`, `seek(offset)`, `read()`.
    fn read_from(&mut self, path: &[u32], offset: i128) -> Result<Vec<u8>, PyException>;
}

/// The reads past the log.
pub trait StopReads {
    /// `hook._origin_for(Path(cwd)).worktree_root`.
    fn worktree_root(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, PyException>;
    /// `scope_match.project_scopes_and_roots(store)`'s roots, in order.
    fn project_roots(&mut self) -> Result<Vec<(PyStr, PyStr)>, PyException>;
}

/// What a batch operation raised, as the route logs it.
pub fn exception(e: &StoreError) -> PyException {
    PyException {
        class: e.name().to_owned(),
        message: cps(e.message()),
    }
}

fn is_closed(e: &StoreError) -> bool {
    matches!(e, StoreError::Batch(CaptureBatchError::BatchClosed(_)))
}

fn is_str(value: Option<&PyValue>, text: &str) -> bool {
    matches!(value, Some(PyValue::Str(s)) if *s == cps(text))
}

/// A log's `int` as the arithmetic reads it, saturated past `i128`: the
/// comparisons `on_stop` makes answer the same.
fn int_of(value: &PyValue) -> i128 {
    match value {
        PyValue::Int(t) => t.parse().unwrap_or(if t.starts_with('-') {
            i128::MIN
        } else {
            i128::MAX
        }),
        PyValue::Bool(b) => i128::from(*b),
        _ => 0,
    }
}

/// `bytes.splitlines()`: at `\n`, `\r` and `\r\n`, the ends dropped.
fn splitlines(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < data.len() {
        match data[i] {
            b'\n' => {
                out.push(&data[start..i]);
                start = i + 1;
            }
            b'\r' => {
                out.push(&data[start..i]);
                if data.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// `read_stretch(path, offset)` over the bytes past `offset`. A line
/// nested past the decoder's depth raises RecursionError, as `json.loads`
/// lets it out.
pub fn read_stretch(data: &[u8], probe: Probe) -> Result<Stretch, PyException> {
    let mut out = Stretch::default();
    for line in splitlines(data) {
        let blank = line
            .iter()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c));
        if blank || contains(line, b"\"tool_result\"") {
            continue;
        }
        let row = match loads_bytes(line) {
            Ok(row @ PyValue::Dict(_)) => row,
            Ok(_) | Err(LoadError::Decode | LoadError::IntDigits) => continue,
            Err(LoadError::Recursion) => {
                return Err(PyException {
                    class: "RecursionError".to_owned(),
                    message: Vec::new(),
                });
            }
        };
        let stamp = match row.get("timestamp") {
            Some(PyValue::Str(s)) => Some(s.clone()),
            _ => None,
        };
        if out.since.is_none() && stamp.is_some() {
            out.since.clone_from(&stamp);
        }
        if is_str(row.get("type"), "compact_boundary")
            || is_str(row.get("subtype"), "compact_boundary")
        {
            out.compacted = true;
            continue;
        }
        if is_str(row.get("type"), "assistant") {
            let content = match row.get("message") {
                Some(message @ PyValue::Dict(_)) => message.get("content"),
                _ => None,
            };
            let text = text_blocks(content.unwrap_or(&PyValue::None)).unwrap_or_default();
            out.chars += text.len();
            if !text.is_empty() {
                if out.tail.is_empty() {
                    out.tail = text;
                } else {
                    out.tail.push(u32::from('\n'));
                    out.tail.extend(text);
                }
            }
            continue;
        }
        if let Some(prompt) = owner_prompt(&row, false, probe) {
            out.chars += prompt.len();
            out.tail.clear();
            if let Some(stamp) = stamp {
                out.prompt_times.push(stamp);
            }
        }
    }
    Ok(out)
}

/// `" ".join(text.split())`.
fn squeezed(text: &[u32]) -> PyStr {
    let mut out = Vec::with_capacity(text.len());
    for word in text.split(|&c| is_space(c)).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(u32::from(' '));
        }
        out.extend_from_slice(word);
    }
    out
}

/// `needle in hay`, in time linear in both (Knuth, Morris and Pratt).
fn holds(hay: &[u32], needle: &[u32]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut fail = vec![0usize; needle.len()];
    let mut k = 0;
    for i in 1..needle.len() {
        while k > 0 && needle[i] != needle[k] {
            k = fail[k - 1];
        }
        if needle[i] == needle[k] {
            k += 1;
        }
        fail[i] = k;
    }
    k = 0;
    for &c in hay {
        while k > 0 && c != needle[k] {
            k = fail[k - 1];
        }
        if c == needle[k] {
            k += 1;
            if k == needle.len() {
                return true;
            }
        }
    }
    false
}

/// `unflushed_reply(stretch, reply)`.
pub fn unflushed_reply(stretch: &Stretch, reply: &[u32]) -> usize {
    let wanted = squeezed(reply);
    if wanted.is_empty() || holds(&squeezed(&stretch.tail), &wanted) {
        0
    } else {
        reply.len()
    }
}

/// `PurePosixPath(path).stem`: the name without its last suffix, where
/// `0 < name.rfind('.') < len(name) - 1`.
pub fn stem(path: &[u32]) -> &[u32] {
    let name = match path.iter().rposition(|&c| c == u32::from('/')) {
        Some(i) => &path[i + 1..],
        None => path,
    };
    match name.iter().rposition(|&c| c == u32::from('.')) {
        Some(i) if i > 0 && i + 1 < name.len() => &name[..i],
        _ => name,
    }
}

/// `_session_transcript(session_id, transcript)`.
pub fn session_transcript(
    files: &mut dyn TranscriptFiles,
    session_id: Option<&PyValue>,
    transcript: Option<&PyValue>,
) -> Result<Option<PyStr>, PyException> {
    let Some(PyValue::Str(session)) =
        session_id.filter(|s| matches!(s, PyValue::Str(t) if !t.is_empty()))
    else {
        return Ok(None);
    };
    let Some(PyValue::Str(transcript)) =
        transcript.filter(|s| matches!(s, PyValue::Str(t) if !t.is_empty()))
    else {
        return Ok(None);
    };
    let found = files.regular_file(transcript)?;
    Ok(found.filter(|path| stem(path) == session.as_slice()))
}

/// `_close_expired(store, now)`.
fn close_expired(
    store: &mut dyn BatchedCaptures,
    fx: &mut dyn CaptureEffects,
    now: &DateTime,
) -> Result<(), StoreError> {
    let closed: Vec<PyStr> = closes(store.as_rows())?
        .into_iter()
        .map(|c| c.batch)
        .collect();
    for batch in batches(store.as_rows())? {
        if closed.contains(&batch.batch)
            || !batch.expired(now).map_err(|e| StoreError::py(e, ""))?
        {
            continue;
        }
        let done = close_batch(
            store.as_store(),
            fx,
            &batch,
            &cps(OUTCOME_EXPIRED),
            &batch.offset,
            &batch.transcript_bytes,
            Some(now),
        );
        match done {
            Err(e) if !is_closed(&e) => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// `_project_scopes(store, cwd)` past its first line, over the roots.
pub fn project_scopes(roots: &[(PyStr, PyStr)], cwd: &[u32]) -> Vec<PyStr> {
    let slash = u32::from('/');
    let here = normpath(Flavour::Posix, cwd);
    let mut best: Option<&(PyStr, PyStr)> = None;
    for entry in roots {
        let root = normpath(Flavour::Posix, &entry.1);
        let mut prefix = root.clone();
        while prefix.last() == Some(&slash) {
            prefix.pop();
        }
        prefix.push(slash);
        if (here == root || here.starts_with(&prefix))
            && best.is_none_or(|b| entry.1.len() > b.1.len())
        {
            best = Some(entry);
        }
    }
    best.map(|b| vec![b.0.clone()]).unwrap_or_default()
}

fn step(action: &str, batch: &Batch, instruction: Option<PyStr>) -> StopStep {
    StopStep {
        action: cps(action),
        batch: batch.batch.clone(),
        instruction,
    }
}

/// The effects `on_stop` reaches, apart from the log.
pub struct Sides<'a> {
    pub fx: &'a mut dyn CaptureEffects,
    pub files: &'a mut dyn TranscriptFiles,
    pub reads: &'a mut dyn StopReads,
    pub probe: Probe<'a>,
}

/// `on_stop(config, store, payload, now=)`.
pub fn on_stop(
    settings: &CaptureSettings,
    store: &mut dyn BatchedCaptures,
    sides: &mut Sides<'_>,
    payload: &PyValue,
    now: Option<&DateTime>,
) -> Result<Option<StopStep>, PyException> {
    if !settings.stop_checkpoint || !is_str(payload.get("attended"), ATTENDED) {
        return Ok(None);
    }
    if payload.get("dry_run").is_some_and(truthy) {
        return Ok(None);
    }
    let session_id = payload.get("session_id");
    let path = session_transcript(sides.files, session_id, payload.get("transcript_path"))?;
    let (Some(path), Some(PyValue::Str(session))) = (path, session_id) else {
        return Ok(None);
    };
    let when = match now {
        Some(n) => *n,
        None => sides.fx.utcnow(),
    };
    let e = |e: StoreError| exception(&e);
    close_expired(store, sides.fx, &when).map_err(e)?;
    let size = sides.files.size(&path)?;
    let size_v = PyValue::int(size);
    if matches!(payload.get("stop_hook_active"), Some(PyValue::Bool(true))) {
        let Some(mine) =
            open_batch_for_session(store.as_rows(), sides.fx, session, Some(&when)).map_err(e)?
        else {
            return Ok(None);
        };
        let settled = cps(OUTCOME_SETTLED);
        return match close_batch(
            store.as_store(),
            sides.fx,
            &mine,
            &settled,
            &size_v,
            &size_v,
            Some(&when),
        ) {
            Ok(_) => Ok(Some(step(SETTLED, &mine, None))),
            Err(err) if is_closed(&err) => Ok(None),
            Err(err) => Err(e(err)),
        };
    }
    let mut decided: Option<(Batch, bool)> = None;
    {
        let fx = &mut *sides.fx;
        store
            .batch(&mut |inside| {
                let mine = open_batch_for_session(inside.as_rows(), fx, session, Some(&when))?;
                decided = None;
                if let Some(mine) = mine {
                    let same_round = int_of(&mine.transcript_bytes) == size;
                    if !same_round {
                        let interrupted = cps(OUTCOME_INTERRUPTED);
                        close_batch(
                            inside,
                            fx,
                            &mine,
                            &interrupted,
                            &mine.offset,
                            &size_v,
                            Some(&when),
                        )?;
                    }
                    decided = Some((mine, same_round));
                }
                Ok(())
            })
            .map_err(e)?;
    }
    if let Some((mine, same_round)) = decided {
        return Ok((!same_round).then(|| step(INTERRUPTED, &mine, None)));
    }
    if let Some(last) = last_close(store.as_rows(), session).map_err(e)? {
        if last.outcome == cps(OUTCOME_INTERRUPTED) {
            let naive = || PyException {
                class: "TypeError".to_owned(),
                message: Vec::new(),
            };
            let at = when.instant_us().ok_or_else(naive)?;
            let closed = last.closed_at.instant_us().ok_or_else(naive)?;
            if at - closed < QUIET_AFTER_INTERRUPT_US {
                return Ok(None);
            }
        }
    }
    let count = daily_count(store.as_rows(), sides.fx, Some(&when)).map_err(e)?;
    if i128::try_from(count).unwrap_or(i128::MAX) >= settings.daily_cap {
        return Ok(None);
    }
    let mut offset = int_of(&watermark(store.as_rows(), session).map_err(e)?);
    if offset > size {
        offset = 0;
    }
    let tokens = settings.checkpoint_tokens.max(MIN_CHECKPOINT_TOKENS);
    let threshold = tokens.saturating_mul(CHARS_PER_TOKEN);
    let reply = match payload.get("last_assistant_message") {
        Some(PyValue::Str(s)) => s.clone(),
        _ => Vec::new(),
    };
    let reply_len = i128::try_from(reply.len()).unwrap_or(i128::MAX);
    if size.saturating_sub(offset).saturating_add(reply_len) < threshold {
        return Ok(None);
    }
    let stretch = read_stretch(&sides.files.read_from(&path, offset)?, sides.probe)?;
    let unflushed = unflushed_reply(&stretch, &reply);
    if i128::try_from(stretch.chars + unflushed).unwrap_or(i128::MAX) < threshold {
        return Ok(None);
    }
    let cwd = match payload.get("cwd") {
        Some(PyValue::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let worktree_root = match &cwd {
        Some(cwd) => sides.reads.worktree_root(&posix_path_text(cwd))?,
        None => None,
    };
    let token = cps(&mint_token(sides.fx.token_bytes()));
    let scopes = match &cwd {
        Some(cwd) => project_scopes(&sides.reads.project_roots()?, cwd),
        None => Vec::new(),
    };
    let since = if offset == 0 {
        None
    } else {
        stretch.since.as_deref()
    };
    let instruction = in_session_instruction(
        &token,
        since,
        &scopes,
        &stretch.prompt_times,
        stretch.compacted,
    );
    let mode = cps(if stretch.compacted {
        MODE_CHECKPOINT_COMPACTED
    } else {
        MODE_CHECKPOINT
    });
    let offset_v = PyValue::int(offset);
    let args = OpenArgs {
        session_id: session,
        transcript_bytes: &size_v,
        offset: &offset_v,
        transcript_path: Some(&path),
        worktree_root: worktree_root.as_deref(),
        mode: &mode,
        token: Some(&token),
        now: Some(when),
    };
    match open_batch(store.as_store(), sides.fx, &args) {
        Ok(batch) => Ok(Some(step(OPENED, &batch, Some(instruction)))),
        Err(StoreError::Batch(CaptureBatchError::BatchAlreadyOpen(_))) => Ok(None),
        Err(err) => Err(e(err)),
    }
}

/// `close_failed(store, batch_id, now=)`.
pub fn close_failed(
    store: &mut dyn CaptureStore,
    fx: &mut dyn CaptureEffects,
    batch_id: &[u32],
    now: Option<&DateTime>,
) -> Result<(), PyException> {
    let found = batches(store.as_rows())
        .map_err(|e| exception(&e))?
        .into_iter()
        .find(|b| b.batch == batch_id);
    let Some(batch) = found else {
        return Ok(());
    };
    let failed = cps(OUTCOME_FAILED);
    match close_batch(
        store,
        fx,
        &batch,
        &failed,
        &batch.offset,
        &batch.transcript_bytes,
        now,
    ) {
        Ok(_) => Ok(()),
        Err(e) if is_closed(&e) => Ok(()),
        Err(e) => Err(exception(&e)),
    }
}
