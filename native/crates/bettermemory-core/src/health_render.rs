//! `health_render.py` whole (unit health_render-1): a [`HealthReport`] as
//! the plain text `bettermemory health` prints ([`render_text`]) and as
//! indented JSON ([`render_json`]), the reference's f-strings byte for
//! byte. Fields pad by code points of the escaped text (Rust's `{:<n}`
//! counts `char`s, as Python counts code points). The reference's final
//! `printable` pass over each line changes only the two fields it does not
//! escape itself (the coverage's reason and the unread causes), since
//! `printable` maps each code point alone and leaves its own output
//! unchanged; those two are escaped where they are written. The text's
//! only errors come from the skipped entries of the cross-repo drift
//! (TypeError, KeyError, and what `str()` raises); the JSON's from
//! `to_dict` and `json.dumps`. Nothing here reads the machine.

use std::fmt::Write as _;

use crate::datetime::DateTime;
use crate::events::truthy;
use crate::float_repr;
use crate::health_model::{
    iso, ActorSlice, CommitDriftRow, HealthModelError, HealthReport, MemoryStats,
};
use crate::json::{self, DumpOptions};
use crate::printable::printable;
use crate::pyvalue::{py_str_limited, PyError, PyStr, PyValue};
use crate::search::num::{int_true_div, round_digits};

/// The rows dead weight and cold memories print before `... and N more`.
const ROW_CAP: usize = 20;

/// Why a render gives no text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthRenderError {
    /// A skipped entry without `repo`, `worktree_root` or `reason`.
    KeyError,
    /// A skipped entry that is not a dict (TypeError), `str()` of one of
    /// its values, or `json.dumps` of the report's dict.
    Py(PyError),
    /// `HealthReport::to_dict`.
    Model(HealthModelError),
}

impl HealthRenderError {
    /// The exception's class name.
    pub fn name(self) -> &'static str {
        match self {
            HealthRenderError::KeyError => "KeyError",
            HealthRenderError::Py(e) => e.name(),
            HealthRenderError::Model(e) => e.name(),
        }
    }
}

/// `printable(text)` as Rust text: it escapes every surrogate, so each
/// code point it answers is a `char`.
fn p(text: &[u32]) -> String {
    printable(text)
        .into_iter()
        .map(|cp| char::from_u32(cp).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// `_scopes`: the scopes comma-joined, through `printable`.
fn scopes(scopes: &[PyStr]) -> String {
    p(&scopes.join(&u32::from(b',')))
}

/// `{n:,}`: the digits grouped by three with commas, after any sign.
fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `round(x * 100, 1)` written as an f-string writes a float (`repr`).
fn percent(x: f64) -> String {
    float_repr::repr(round_digits(x * 100.0, 1))
}

/// `_iso(dt) or default`: `_iso` is None only for None.
fn iso_or(dt: Option<&DateTime>, default: &str) -> String {
    iso(dt).unwrap_or_else(|| default.to_owned())
}

/// `''` for exactly one, else `'s'`.
fn plural(n: i64) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// The lines of the text, each without its line break.
#[derive(Default)]
struct Lines(Vec<String>);

impl Lines {
    fn push(&mut self, line: impl Into<String>) {
        self.0.push(line.into());
    }

    /// `(none)`, the empty bucket's line.
    fn none(&mut self) {
        self.push("  (none)");
    }

    /// `... and N more` after `indent`, where `total` passes `shown`.
    fn more(&mut self, indent: &str, total: i128, shown: usize) {
        let shown = shown as i128;
        if total > shown {
            self.push(format!("{indent}... and {} more", total - shown));
        }
    }

    /// `{indent}{id} {tag}{scopes}: {summary}`, `tag` ending in its space.
    fn row(&mut self, indent: &str, id: &[u32], tag: &str, s: (&[PyStr], &[u32])) {
        let (scope_list, summary) = s;
        self.push(format!(
            "{indent}{} {tag}{}: {}",
            p(id),
            scopes(scope_list),
            p(summary)
        ));
    }

    /// A `MemoryStats` row.
    fn memory(&mut self, indent: &str, m: &MemoryStats, tag: &str) {
        self.row(indent, &m.id, tag, (&m.scopes, &m.summary));
    }

    /// A drifted row: `{id} [+N commits, verified=..] {scopes}: {summary}`.
    fn drift(&mut self, row: &CommitDriftRow) {
        let tag = format!(
            "[+{} commits, verified={}] ",
            row.commits_since_verify,
            iso_or(row.last_verified_at.as_ref(), "?")
        );
        self.row("    ", &row.id, &tag, (&row.scopes, &row.summary));
    }
}

/// `_header_lines`.
fn header_lines(r: &HealthReport, out: &mut Lines) {
    out.push(format!(
        "Memory health \u{2014} generated {}, window {} days",
        r.generated_at.isoformat_utc(),
        r.window_days
    ));
    out.push("=".repeat(70));
    out.push(format!("Active memories: {}", r.total_active_memories));
    out.push(format!("Events seen:     {}", r.total_events));
    out.push(format!("Sessions:        {}", r.distinct_sessions));
    if let Some(vol) = &r.episode_volume {
        let mut prunable = String::new();
        if vol.prunable_sessions != 0 {
            prunable = format!(
                " \u{2014} {} session{} past the {}-day TTL, run `bettermemory episodes prune`",
                vol.prunable_sessions,
                plural(vol.prunable_sessions),
                vol.ttl_days
            );
        }
        out.push(format!(
            "Episodes:        {} in {} session{}, {} bytes{prunable}",
            vol.episodes,
            vol.sessions,
            plural(vol.sessions),
            grouped(vol.bytes)
        ));
    }
}

/// `_bucket_lines`.
fn bucket_lines(r: &HealthReport, out: &mut Lines) {
    out.push("");
    out.push(format!(
        "Dead weight ({}) \u{2014} retrieved but never `applied`, older than {} days:",
        r.dead_weight.len(),
        r.window_days
    ));
    if r.dead_weight.is_empty() {
        out.none();
        if let Some(c) = r
            .telemetry_coverage
            .as_ref()
            .filter(|c| c.dead_weight_suppressed)
        {
            let reason = c.reason.as_deref().map_or_else(|| "None".to_owned(), p);
            out.push(format!("  NOT MEASURED: {reason}"));
        }
    }
    for s in r.dead_weight.iter().take(ROW_CAP) {
        out.memory("  ", s, &format!("[retrievals={}] ", s.retrieval_count));
    }
    out.more("  ", r.dead_weight.len() as i128, ROW_CAP);

    out.push("");
    out.push(format!(
        "Cold memories ({}) \u{2014} never retrieved, older than {} days:",
        r.cold_memories.len(),
        r.window_days
    ));
    if r.cold_memories.is_empty() {
        out.none();
    }
    for s in r.cold_memories.iter().take(ROW_CAP) {
        out.memory("  ", s, "");
    }
    out.more("  ", r.cold_memories.len() as i128, ROW_CAP);

    out.push("");
    out.push(format!("Heavily used ({}):", r.heavily_used.len()));
    if r.heavily_used.is_empty() {
        out.none();
    }
    for s in &r.heavily_used {
        let tag = format!(
            "[applied={} (auto={} exp={})] ",
            s.applied_count, s.auto_applied_count, s.explicit_applied_count
        );
        out.memory("  ", s, &tag);
    }

    out.push("");
    out.push(format!("Contradicted ({}):", r.contradicted.len()));
    if r.contradicted.is_empty() {
        out.none();
    }
    for s in &r.contradicted {
        out.memory(
            "  ",
            s,
            &format!("[contradicted={}] ", s.contradicted_count),
        );
    }
}

/// `_marker_and_scope_lines`.
fn marker_and_scope_lines(r: &HealthReport, out: &mut Lines) {
    out.push("");
    out.push(format!("Marker stats ({}):", r.marker_stats.len()));
    if r.marker_stats.is_empty() {
        out.none();
    } else {
        out.push("  rate = overrides / (fires + overrides); a refusal retried counts as two fires");
    }
    for m in &r.marker_stats {
        out.push(format!(
            "  {:<24} fires={}  overrides={}  rate={}%",
            p(&m.marker),
            m.fire_count,
            m.override_count,
            percent(m.override_rate())
        ));
    }

    out.push("");
    out.push(format!("Scope health ({}):", r.scope_health.len()));
    if r.scope_health.is_empty() {
        out.none();
    }
    for sh in &r.scope_health {
        out.push(format!(
            "  {:<28} active={:<3} dead={:<3} cold={:<3} contradicted={:<3} applied={}",
            p(&sh.scope),
            sh.active,
            sh.dead,
            sh.cold,
            sh.contradicted,
            sh.applied_total
        ));
    }
}

/// An actor's census line: the label padded, then its counts.
fn actor_line(label: &str, sl: &ActorSlice) -> String {
    format!(
        "  {label:<20} memories={:<5} in-window={:<5} events={:<6} searches={:<5} applies={}",
        sl.memories, sl.memories_in_window, sl.events, sl.searches, sl.applies
    )
}

/// `','.join(sorted(names))`, by code point, through `printable`.
fn sorted_names(pairs: &[(PyStr, i64)]) -> String {
    let mut names: Vec<&PyStr> = pairs.iter().map(|(name, _)| name).collect();
    names.sort();
    let names: Vec<PyStr> = names.into_iter().cloned().collect();
    p(&names.join(&u32::from(b',')))
}

/// `_actor_lines`.
fn actor_lines(r: &HealthReport, out: &mut Lines) {
    out.push("");
    let slices = &r.actor_slices;
    out.push(format!("Actors ({} declared):", slices.declared.len()));
    if slices.declared.is_empty() {
        out.push("  (none declared)");
    }
    for sl in &slices.declared {
        let mut line = actor_line(&p(sl.client.as_deref().unwrap_or_default()), sl);
        if !sl.models.is_empty() {
            let _ = write!(line, "  models={}", sorted_names(&sl.models));
        }
        if !sl.principals.is_empty() {
            let _ = write!(line, "  principals={}", sorted_names(&sl.principals));
        }
        out.push(line);
    }
    out.push(actor_line("(undeclared)", &slices.undeclared));
}

/// `_verification_debt_lines`.
fn verification_debt_lines(r: &HealthReport, out: &mut Lines) {
    let d = &r.verification_debt;
    out.push("");
    out.push(format!(
        "Verification debt \u{2014} never={} ({} checkable)  stale={} ({} checkable)  \
         fresh={}  (stale after {} days; checkable = declared claims or cited/attested \
         paths a verify pass can check mechanically):",
        d.never_verified_total,
        d.never_verified_checkable,
        d.stale_total,
        d.stale_checkable,
        d.fresh_count,
        d.stale_after_days
    ));
    if d.never_verified_total == 0 && d.stale_total == 0 {
        out.none();
    }
    if !d.never_verified.is_empty() {
        out.push(format!(
            "  never-verified ({}, checkable first, then oldest):",
            d.never_verified_total
        ));
        for s in &d.never_verified {
            out.memory("    ", s, "");
        }
        out.more(
            "    ",
            d.never_verified_total.into(),
            d.never_verified.len(),
        );
    }
    if !d.stale.is_empty() {
        out.push(format!(
            "  stale ({}, checkable first, then oldest verification):",
            d.stale_total
        ));
        for s in &d.stale {
            let verified = iso_or(s.last_verified_at.as_ref(), "?");
            out.memory("    ", s, &format!("[verified={verified}] "));
        }
        out.more("    ", d.stale_total.into(), d.stale.len());
    }
}

/// The cold-endorsement section of `render_text`.
fn cold_endorsement_lines(r: &HealthReport, out: &mut Lines) {
    let ce = &r.cold_endorsement_memories;
    if ce.total <= 0 {
        return;
    }
    out.push("");
    out.push(format!(
        "Cold-endorsement memories ({}) \u{2014} retrieved >= {} times, never explicitly \
         applied (model never deliberately endorsed the memory; every applied event came \
         from the auto-commit pass):",
        ce.total, ce.min_retrievals
    ));
    for s in &ce.rows {
        let tag = format!(
            "[retrievals={} auto_applied={}] ",
            s.retrieval_count, s.auto_applied_count
        );
        out.memory("  ", s, &tag);
    }
    out.more("  ", ce.total.into(), ce.rows.len());
}

/// `_silent_miss_lines`.
fn silent_miss_lines(r: &HealthReport, out: &mut Lines) {
    let sm = &r.silent_misses;
    if !(sm.audited_total > 0 || sm.miss_total > 0 || sm.no_signal_total > 0) {
        return;
    }
    out.push("");
    out.push(format!(
        "Silent misses \u{2014} audited={}  miss={}  no_signal={}  unique_memories={}  \
         (recorded by the Stop hook, `bettermemory hook stop`):",
        sm.audited_total, sm.miss_total, sm.no_signal_total, sm.unique_miss_memories
    ));
    if sm.audited_total == 0 && sm.no_signal_total > 0 {
        out.push(
            "  (no measurable audits \u{2014} every audited turn stopped at the no-signal \
             branch: empty store, empty query, or no hits at all)",
        );
    } else if sm.miss_total == 0 {
        out.push("  (none \u{2014} audit ran and found no misses)");
    } else {
        // Python's int / int: one correctly rounded division, never two
        // conversions to double (which differ past 2**53).
        let rate = if sm.audited_total > 0 {
            let share = int_true_div(sm.miss_total.into(), sm.audited_total.into());
            format!("{}%", percent(share))
        } else {
            "?".to_owned()
        };
        out.push(format!(
            "  {} of {} audited turns flagged a miss (rate={rate}) across {} distinct memor{}",
            sm.miss_total,
            sm.audited_total,
            sm.unique_miss_memories,
            if sm.unique_miss_memories == 1 {
                "y"
            } else {
                "ies"
            }
        ));
    }
}

/// `skip[key]`: TypeError for an entry that is not a dict, KeyError for a
/// missing key.
fn subscript<'a>(skip: &'a PyValue, key: &str) -> Result<&'a PyValue, HealthRenderError> {
    if !matches!(skip, PyValue::Dict(_)) {
        return Err(HealthRenderError::Py(PyError::TypeError));
    }
    skip.get(key).ok_or(HealthRenderError::KeyError)
}

/// `printable(str(value))`.
fn shown(value: &PyValue) -> Result<String, HealthRenderError> {
    py_str_limited(value)
        .map(|text| p(&text))
        .map_err(HealthRenderError::Py)
}

/// The caller's commit drift, the first half of `_drift_lines`.
fn commit_drift_lines(r: &HealthReport, out: &mut Lines) {
    let Some(cd) = &r.commit_drift_debt else {
        return;
    };
    out.push("");
    let anchor = match &cd.current_repo {
        Some(repo) if !repo.is_empty() => p(repo),
        _ => "?".to_owned(),
    };
    out.push(format!(
        "Commit drift \u{2014} anchor={anchor}  drifted={}:",
        cd.total_drifted
    ));
    if cd.unread != 0 {
        // Not escaped by the reference until its final pass.
        let causes: Vec<String> = cd
            .unread_causes
            .iter()
            .map(|(why, n)| format!("{} {n}", p(why)))
            .collect();
        let causes = if causes.is_empty() {
            String::new()
        } else {
            format!(": {}", causes.join(", "))
        };
        out.push(format!(
            "  unread ({}{causes}): the commit history was not read; spot-check them",
            cd.unread
        ));
    }
    if cd.rows.is_empty() {
        if cd.unread == 0 {
            out.push("  (none \u{2014} anchored memories are caught up with HEAD)");
        }
    } else {
        out.push(format!(
            "  drifted ({}, most commits-ahead first):",
            cd.total_drifted
        ));
        for row in &cd.rows {
            out.drift(row);
        }
        out.more("    ", cd.total_drifted.into(), cd.rows.len());
    }
}

/// The cross-repo drift, the second half of `_drift_lines`.
fn cross_repo_lines(r: &HealthReport, out: &mut Lines) -> Result<(), HealthRenderError> {
    let Some(xr) = &r.cross_repo_drift else {
        return Ok(());
    };
    out.push("");
    let mut header = format!(
        "Cross-repo drift \u{2014} {} drifted across {} checked foreign checkout(s)",
        xr.total_drifted,
        xr.groups.len()
    );
    if !xr.skipped.is_empty() {
        let _ = write!(header, ", {} skipped", xr.skipped.len());
    }
    if xr.unanchorable != 0 {
        let _ = write!(header, ", {} unanchorable", xr.unanchorable);
    }
    out.push(header + ":");
    for g in &xr.groups {
        let state = match (g.unread != 0, g.total_drifted != 0) {
            (true, _) => format!("{} drifted, {} unread", g.total_drifted, g.unread),
            (false, true) => format!("{} drifted", g.total_drifted),
            (false, false) => "clean".to_owned(),
        };
        out.push(format!(
            "  {} [{}]: {state} of {} candidate(s), last checked={}",
            p(&g.repo),
            p(&g.worktree_root),
            g.candidates,
            iso_or(g.last_checked_at.as_ref(), "unknown")
        ));
        for row in &g.rows {
            out.drift(row);
        }
        out.more("    ", g.total_drifted.into(), g.rows.len());
    }
    let unknown = PyValue::str("unknown");
    for skip in &xr.skipped {
        let repo = shown(subscript(skip, "repo")?)?;
        let root = shown(subscript(skip, "worktree_root")?)?;
        let reason = shown(subscript(skip, "reason")?)?;
        let checked = skip.get("last_checked_at").filter(|v| truthy(v));
        let checked = shown(checked.unwrap_or(&unknown))?;
        out.push(format!(
            "  (skipped {repo} [{root}]: {reason}; last checked={checked})"
        ));
    }
    Ok(())
}

/// `render_text`: the report as the plain text `bettermemory health`
/// prints, the lines joined by line breaks with one after the last.
pub fn render_text(report: &HealthReport) -> Result<String, HealthRenderError> {
    let mut out = Lines::default();
    header_lines(report, &mut out);
    bucket_lines(report, &mut out);
    marker_and_scope_lines(report, &mut out);
    actor_lines(report, &mut out);

    out.push("");
    out.push(format!(
        "Rare scopes ({}) \u{2014} singletons within 2 edits of another scope, likely typos:",
        report.rare_scopes.len()
    ));
    if report.rare_scopes.is_empty() {
        out.none();
    }
    for scope in &report.rare_scopes {
        out.push(format!("  {}", p(scope)));
    }

    if report.orphan_use_events != 0 {
        out.push("");
        out.push(format!(
            "Orphan use events: {} \u{2014} memory_record_use events whose ids resolved to \
             neither active nor tombstoned memories. A growing count is the smoke test for \
             fabricated ULIDs.",
            report.orphan_use_events
        ));
    }

    verification_debt_lines(report, &mut out);
    cold_endorsement_lines(report, &mut out);
    silent_miss_lines(report, &mut out);
    commit_drift_lines(report, &mut out);
    cross_repo_lines(report, &mut out)?;

    let mut text = out.0.join("\n");
    text.push('\n');
    Ok(text)
}

/// `render_json`: `json.dumps(report.to_dict(), indent=2) + "\n"`. With
/// an indent and no separators, `json.dumps` separates items by `","`
/// (the line break follows), not `", "`.
pub fn render_json(report: &HealthReport) -> Result<String, HealthRenderError> {
    let value = report.to_dict().map_err(HealthRenderError::Model)?;
    let options = DumpOptions {
        indent: Some(2),
        item_separator: ",",
        ..DumpOptions::DEFAULT
    };
    let text = json::dumps(&value, options).map_err(HealthRenderError::Py)?;
    // ASCII: `ensure_ascii` escapes every other code point.
    let mut out: String = text.into_iter().filter_map(char::from_u32).collect();
    out.push('\n');
    Ok(out)
}
